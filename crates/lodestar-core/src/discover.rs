//! Finding devices on the local network, from what machines announce about themselves (mDNS).
//!
//! It only listens and asks who's there. Nothing here connects to a machine.
use crate::Result;
use crate::device::Device;
use mdns_sd::{Receiver, ServiceDaemon, ServiceEvent, instance_name_unescaped};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const CAMERA: &str = "_lodestone._tcp.local.";
const WORKSTATION: &str = "_workstation._tcp.local.";
/// Stock Pi OS announces a workstation, not SSH. The last one comes from desktop images.
const SERVICES: [&str; 4] = [
    CAMERA,
    WORKSTATION,
    "_ssh._tcp.local.",
    "_udisks-ssh._tcp.local.",
];
/// How MAC addresses assigned to Raspberry Pi begin, from the public IEEE assignments.
const PI_MACS: [&str; 8] = [
    "28:cd:c1", "2c:cf:67", "88:a2:9e", "98:fe:54", "b8:27:eb", "d8:3a:dd", "dc:a6:32", "e4:5f:01",
];
/// How long to wait for answers before saying nothing was found.
const FIRST_LOOK: Duration = Duration::from_secs(5);
/// Stops a noisy network from growing the list forever.
const MOST: usize = 500;

/// One service on one machine, as it came from the network.
#[derive(Clone, Debug)]
pub struct Announcement {
    pub service: String,
    pub instance: String,
    pub host: String,
    pub addresses: Vec<IpAddr>,
}

/// In the order they're listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Camera,
    Pi,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Machine {
    pub kind: Kind,
    /// What to connect to, such as `pi.local`.
    pub address: String,
    /// A name for it that no added device has.
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct Nearby {
    /// The search just started, so an empty list doesn't mean much yet.
    pub looking: bool,
    pub machines: Vec<Machine>,
}

/// Turns announcements into the machines to offer: each one once, cameras and Pis first,
/// without the devices already added.
pub fn machines(heard: &[Announcement], added: &[Device]) -> Vec<Machine> {
    let mut hosts = BTreeMap::<String, (Kind, bool)>::new();
    for a in heard {
        let Some(host) = local_host(&a.host) else {
            continue;
        };
        let known = added.iter().any(|d| is_at(d, &host, &a.addresses));
        let kind = kind(a, &host);
        let entry = hosts.entry(host).or_insert((kind, known));
        *entry = (entry.0.min(kind), entry.1 || known);
    }
    let new = hosts.into_iter().filter(|(_, (_, known))| !known);
    let mut list: Vec<Machine> = new
        .map(|(address, (kind, _))| Machine {
            kind,
            name: free_name(stem(&address), added),
            address,
        })
        .collect();
    list.sort();
    list
}

fn plain(host: &str) -> String {
    let host = host.trim();
    host.strip_suffix('.').unwrap_or(host).to_lowercase()
}

/// The host name if it's an ordinary `.local` one. Anything on the network can announce any
/// text, so everything else is dropped.
fn local_host(host: &str) -> Option<String> {
    let host = plain(host);
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let ok = host.len() <= 253 && host.strip_suffix(".local")?.split('.').all(label);
    ok.then_some(host)
}

fn stem(host: &str) -> &str {
    host.split('.').next().unwrap_or(host)
}

fn is_at(device: &Device, host: &str, addresses: &[IpAddr]) -> bool {
    let at = plain(&device.host);
    at == host || at.parse().is_ok_and(|ip| addresses.contains(&ip))
}

fn kind(a: &Announcement, host: &str) -> Kind {
    if a.service.eq_ignore_ascii_case(CAMERA) {
        return Kind::Camera;
    }
    // A workstation is announced as "name [mac address]".
    let mac = a
        .instance
        .strip_suffix(']')
        .and_then(|i| i.rsplit_once('['));
    let mac = mac.filter(|_| a.service.eq_ignore_ascii_case(WORKSTATION));
    let vendor = mac.and_then(|(_, mac)| mac.get(..8));
    let pi_mac = vendor.is_some_and(|v| PI_MACS.iter().any(|p| p.eq_ignore_ascii_case(v)));
    // The host name of Pi OS or of Lodestone's own image, with the number added when two on a
    // network share it. Over USB, the MAC address doesn't tell.
    let name = stem(host);
    let rest = name
        .strip_prefix("raspberrypi")
        .or_else(|| name.strip_prefix("lodestone"));
    let pi_name = rest.is_some_and(|r| {
        let number = r.strip_prefix('-').unwrap_or(r);
        number.bytes().all(|b| b.is_ascii_digit())
    });
    if pi_mac || pi_name {
        Kind::Pi
    } else {
        Kind::Other
    }
}

fn free_name(stem: &str, added: &[Device]) -> String {
    let taken = |n: &str| added.iter().any(|d| d.name == n);
    let mut name = stem.to_string();
    let mut n = 2;
    while taken(&name) {
        name = format!("{stem}-{n}");
        n += 1;
    }
    name
}

/// Looks while someone keeps asking, and until told to stop.
#[derive(Default)]
pub struct Finder(Mutex<Option<Search>>);

struct Search {
    mdns: ServiceDaemon,
    events: Vec<(&'static str, Receiver<ServiceEvent>)>,
    /// By full service name.
    heard: HashMap<String, Announcement>,
    since: Instant,
}

impl Finder {
    /// What has been found so far. The first call starts the search; none of them wait for it.
    pub fn nearby(&self, added: &[Device]) -> Result<Nearby> {
        let mut search = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let result = (|| {
            if search.is_none() {
                *search = Some(Search::start()?);
            }
            let s = search.as_mut().expect("just started");
            s.listen()?;
            let heard: Vec<_> = s.heard.values().cloned().collect();
            Ok(Nearby {
                looking: s.since.elapsed() < FIRST_LOOK,
                machines: machines(&heard, added),
            })
        })();
        result.map_err(|e: mdns_sd::Error| {
            *search = None; // The next call starts over.
            format!("Can't look for devices on your network: {e}.")
        })
    }

    pub fn stop(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Search {
    fn start() -> mdns_sd::Result<Self> {
        let mut search = Self {
            mdns: ServiceDaemon::new()?,
            events: Vec::new(),
            heard: HashMap::new(),
            since: Instant::now(),
        };
        for service in SERVICES {
            let events = search.mdns.browse(service)?;
            search.events.push((service, events));
        }
        Ok(search)
    }

    /// Takes in what arrived since the last time.
    fn listen(&mut self) -> mdns_sd::Result<()> {
        for (service, events) in &mut self.events {
            for event in events.try_iter() {
                match event {
                    ServiceEvent::ServiceResolved(s) => {
                        if self.heard.len() < MOST || self.heard.contains_key(&s.fullname) {
                            let a = Announcement {
                                service: s.ty_domain,
                                instance: instance_name_unescaped(&s.fullname),
                                host: s.host,
                                addresses: s.addresses.iter().map(|a| a.to_ip_addr()).collect(),
                            };
                            self.heard.insert(s.fullname, a);
                        }
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => {
                        self.heard.remove(&fullname);
                    }
                    _ => {}
                }
            }
            // The library gives up on a listener that fell too far behind.
            if events.is_disconnected() {
                *events = self.mdns.browse(service)?;
            }
        }
        Ok(())
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        // Ends the library's thread, which closes its sockets.
        let _ = self.mdns.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(service: &str, instance: &str, host: &str, ip: &str) -> Announcement {
        Announcement {
            service: service.into(),
            instance: instance.into(),
            host: host.into(),
            addresses: vec![ip.parse().unwrap()],
        }
    }

    fn added(name: &str, host: &str) -> Device {
        Device {
            name: name.into(),
            camera: None,
            host: host.into(),
            port: 22,
            user: "u".into(),
            host_key: "k".into(),
            key_path: None,
        }
    }

    const SSH: &str = "_ssh._tcp.local.";

    fn pi() -> Announcement {
        let name = "pi [2c:cf:67:00:00:01]";
        heard(WORKSTATION, name, "pi.local.", "192.0.2.5")
    }

    fn shown(heard: &[Announcement], added: &[Device]) -> Vec<(Kind, String)> {
        let all = machines(heard, added).into_iter();
        all.map(|m| (m.kind, m.address)).collect()
    }

    #[test]
    fn a_pi_is_known_by_its_mac() {
        let m = &machines(&[pi()], &[])[0];
        assert_eq!(
            (m.kind, &*m.address, &*m.name),
            (Kind::Pi, "pi.local", "pi")
        );
        let mut upper = pi();
        upper.instance = "pi [2C:CF:67:00:00:01]".into();
        assert_eq!(machines(&[upper], &[])[0].kind, Kind::Pi);
        // Not the workstation service, so the brackets are just part of a name.
        let ssh = heard(SSH, "x [2c:cf:67:00:00:01]", "x.local.", "192.0.2.6");
        assert_eq!(machines(&[ssh], &[])[0].kind, Kind::Other);
    }

    #[test]
    fn a_pi_is_known_by_its_stock_host_name() {
        for (host, kind) in [
            ("raspberrypi.local.", Kind::Pi),
            ("raspberrypi-2.local.", Kind::Pi),
            ("lodestone.local.", Kind::Pi),
            ("lodestone-2.local.", Kind::Pi),
            ("lodestone-fan.local.", Kind::Other),
            ("raspberrypie-shop.local.", Kind::Other),
        ] {
            let a = heard(SSH, "x", host, "192.0.2.6");
            assert_eq!(machines(&[a], &[])[0].kind, kind, "{host}");
        }
    }

    #[test]
    fn one_machine_is_listed_once() {
        let wifi = "pi [2c:cf:67:00:00:02]";
        let all = [
            heard(SSH, "pi", "PI.local", "192.0.2.5"),
            pi(),
            heard(WORKSTATION, wifi, "pi.local.", "192.0.2.6"),
            // A USB network adapter has some other maker's address.
            heard(
                WORKSTATION,
                "pi [02:00:00:00:00:03]",
                "pi.local.",
                "192.0.2.7",
            ),
        ];
        assert_eq!(shown(&all, &[]), [(Kind::Pi, "pi.local".into())]);
    }

    #[test]
    fn cameras_then_pis_then_the_rest() {
        let all = [
            heard(
                WORKSTATION,
                "a [02:00:00:00:00:01]",
                "a.local.",
                "192.0.2.1",
            ),
            pi(),
            heard(SSH, "b", "b.local.", "192.0.2.2"),
            heard(CAMERA, "z", "z.local.", "192.0.2.3"),
        ];
        let want = [
            (Kind::Camera, "z.local"),
            (Kind::Pi, "pi.local"),
            (Kind::Other, "a.local"),
            (Kind::Other, "b.local"),
        ];
        assert_eq!(shown(&all, &[]), want.map(|(k, a)| (k, a.to_string())));
    }

    #[test]
    fn added_devices_are_left_out() {
        for host in ["pi.local", "Pi.Local.", " pi.local ", "192.0.2.5"] {
            assert_eq!(shown(&[pi()], &[added("front", host)]), [], "{host}");
        }
        // Added by the address of one interface, announced on two.
        let mut other = pi();
        other.addresses = vec!["192.0.2.6".parse().unwrap()];
        for all in [[pi(), other.clone()], [other, pi()]] {
            assert_eq!(shown(&all, &[added("front", "192.0.2.5")]), []);
        }
        let others = [added("pi", "192.0.2.50"), added("pi-2", "pi2.local")];
        assert_eq!(machines(&[pi()], &others)[0].name, "pi-3");
    }

    #[test]
    fn odd_names_are_dropped_or_harmless() {
        let long = format!("{}.local.", "a".repeat(64));
        let longer = format!("{}local.", "a.".repeat(200));
        let bad = [
            "",
            ".",
            "local.",
            ".local.",
            "a..local.",
            "-oProxy.local.",
            "a b.local.",
            "a\n.local.",
            "a\u{202e}.local.",
            "<b>.local.",
            "é.local.",
            "example.com.",
            &long,
            &longer,
        ];
        for host in bad {
            assert_eq!(
                shown(&[heard(SSH, "x", host, "192.0.2.9")], &[]),
                [],
                "{host:?}"
            );
        }
        let endless = "[".repeat(100_000);
        for instance in ["", "]", "[]", "x [", "x [é€é€]", "\0\u{1b}[2J]", &endless] {
            let a = heard(WORKSTATION, instance, "ok.local.", "192.0.2.9");
            let m = &machines(&[a], &[])[0];
            assert_eq!((m.kind, &*m.name), (Kind::Other, "ok"));
        }
    }
}
