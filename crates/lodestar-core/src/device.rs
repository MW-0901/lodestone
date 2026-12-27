//! Adding a device, putting the Lodestone program on it, and asking how it's doing.
use crate::Result;
use crate::control;
use crate::mounts::Mount;
use crate::ssh::{Login, Session};
use crate::store::{Store, load_key};
use crate::update::{OURS, is_newer};
use lodestone_common::settings::Settings;
use russh::keys::PrivateKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;

/// Where Lodestar keeps the Lodestone program on a device, relative to the home folder.
pub const PROGRAM: &str = ".lodestar/lodestone";
/// Port of the page the camera hosts.
pub const PAGE_PORT: u16 = 5800;
const SHORT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    /// What Lodestar files it under, which never changes. People see [`Device::title`].
    pub name: String,
    /// The camera's own name, when it was last seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Fingerprint seen when the device was added.
    pub host_key: String,
    /// A key the user picked, if this was added before Lodestar always left its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_path: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
pub struct NewDevice {
    /// What to file it under. Its address if empty.
    #[serde(default)]
    pub name: String,
    pub host: String,
    #[serde(default = "ssh_port")]
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub password: String,
    /// To sign in with instead of a password.
    #[serde(default)]
    pub key_path: Option<PathBuf>,
}

fn ssh_port() -> u16 {
    22
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Status {
    pub board: String,
    /// The camera's name, if someone gave it one.
    pub camera: Option<String>,
    /// Version of the Lodestone program, if it's installed.
    pub version: Option<String>,
    /// The pipeline that sends poses is running.
    pub running: bool,
    /// It's running in bench mode.
    pub bench: bool,
    /// Why bench mode ended by itself: "match" or "alone".
    pub bench_ended: Option<String>,
    /// Which [`Package`] is installed, if the install finished.
    pub package: Option<String>,
    /// The camera's own page answers.
    pub page: bool,
    pub setup: Setup,
}

/// What someone has set up on a camera, for the setup guide.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Setup {
    /// Team number, or the robot's address.
    pub team: Option<String>,
    /// The field layout, if it isn't the one they all start with.
    pub field: Option<String>,
    pub frame_measured: bool,
    /// It isn't on the floor, where they all start.
    pub mounted: bool,
    pub lens_calibrated: bool,
    /// What the mount chooser doesn't have to ask for. Only what someone measured.
    ///
    /// The frame's length and width, in m.
    pub frame: Option<[f64; 2]>,
    pub mount: Option<Mount>,
    /// The degrees that the picture covers, across and up and down.
    pub lens: Option<[f64; 2]>,
}

impl Device {
    pub fn key(&self, store: &Store) -> Result<PrivateKey> {
        match &self.key_path {
            Some(p) => load_key(p)
                .map_err(|e| format!("{e} Put it back, or remove this device and add it again.")),
            None => store.key(),
        }
    }

    pub async fn connect(&self, store: &Store) -> Result<Session> {
        let key = self.key(store)?;
        let known = Some(self.host_key.as_str());
        Session::connect(&self.host, self.port, &self.user, Login::Key(&key), known).await
    }

    /// What to call it: the camera's own name, or its address until it has one.
    pub fn title(&self) -> &str {
        self.camera.as_deref().unwrap_or(&self.host)
    }

    pub fn page_url(&self) -> String {
        format!("http://{}:{PAGE_PORT}/", self.host)
    }

    pub async fn status(&self, store: &Store) -> Result<Status> {
        let ssh = self.connect(store).await?;
        let out = ssh.run(&status_command(), b"", SHORT).await;
        ssh.close().await;
        let mut status = parse_status(&out?.ok("Asking for its status")?);
        let page = tokio::net::TcpStream::connect((self.host.as_str(), PAGE_PORT));
        let page = tokio::time::timeout(Duration::from_secs(2), page).await;
        status.page = matches!(page, Ok(Ok(_)));
        store.set_camera(&self.name, status.camera.as_deref())?;
        Ok(status)
    }
}

fn status_command() -> String {
    // [l] keeps the search from finding itself.
    format!(
        "tr -d '\\0' < /proc/device-tree/model 2>/dev/null; echo; \
         \"$HOME/{PROGRAM}\" version 2>/dev/null || echo; \
         ps -eo args | grep -cE '[l]odestone\\.main|[l]odestone run' || true; \
         cat \"$HOME/.lodestar/package\" 2>/dev/null || echo; \
         curl -s -m 2 http://127.0.0.1:{PAGE_PORT}/api/pipeline || true; echo; \
         cat \"$HOME/.config/lodestone/settings.json\" 2>/dev/null || true"
    )
}

/// A camera's name, unless it's the one they all start with.
pub fn own_name(name: &str) -> Option<String> {
    let unset = Settings::default().device_name;
    (!name.is_empty() && name != unset).then(|| name.to_string())
}

fn parse_status(out: &str) -> Status {
    let mut lines = out.lines().map(str::trim);
    let board = lines.next().unwrap_or_default().to_string();
    let version = lines.next().filter(|v| !v.is_empty()).map(str::to_string);
    let some = |n: Option<&str>| n.and_then(|n| n.parse::<u32>().ok()).unwrap_or(0) > 0;
    let running = some(lines.next());
    let package = lines.next().filter(|p| !p.is_empty()).map(str::to_string);
    let said: control::Pipeline = lines
        .next()
        .and_then(|p| serde_json::from_str(p).ok())
        .unwrap_or_default();
    // The rest is its settings, over many lines. The name is left out while it's the default.
    let settings: String = lines.collect();
    let settings: serde_json::Value = serde_json::from_str(&settings).unwrap_or_default();
    let camera = settings["device_name"].as_str().and_then(own_name);
    let text = |key: &str| {
        let value = settings[key].as_str().filter(|v| !v.is_empty());
        value.map(str::to_string)
    };
    // Settings that are still what they all start with can be left out
    let start = Settings::default();
    let number = |key: &str, start: f64| settings[key].as_f64().unwrap_or(start);
    let frame_measured = settings["robot_size_measured"] == true;
    let mounted = settings["mount_up"].as_f64().is_some_and(|up| up > 0.0);
    let lens_calibrated = settings["intrinsics_calibrated"] == true;
    // To the closer side, since the middle of a lens is never exactly in the middle of the picture
    let covers = |size: f64, middle: f64, focal: f64| {
        let side = middle.min(size - middle);
        2.0 * (side / focal).atan().to_degrees()
    };
    let setup = Setup {
        frame: frame_measured.then(|| {
            [
                number("robot_length_m", start.robot_length_m),
                number("robot_width_m", start.robot_width_m),
            ]
        }),
        mount: mounted.then(|| Mount {
            from_front: number("mount_from_front", start.mount_from_front),
            from_left: number("mount_from_left", start.mount_from_left),
            up: number("mount_up", start.mount_up),
            roll: number("mount_roll", start.mount_roll),
            pitch: number("mount_pitch", start.mount_pitch),
            yaw: number("mount_yaw", start.mount_yaw),
        }),
        lens: lens_calibrated.then(|| {
            [
                covers(1280.0, number("cx", start.cx), number("fx", start.fx)),
                covers(800.0, number("cy", start.cy), number("fy", start.fy)),
            ]
        }),
        team: text("team"),
        field: text("field_layout"),
        frame_measured,
        mounted,
        lens_calibrated,
    };
    Status {
        board,
        camera,
        version,
        running,
        bench: running && said.bench,
        bench_ended: said.bench_ended,
        package,
        page: false,
        setup,
    }
}

/// Signs in, leaves Lodestar's key behind so the password or key file isn't needed again, and
/// remembers the device. Installs nothing: Lodestone may already be there.
pub async fn add(store: &Store, new: NewDevice) -> Result<Device> {
    let (host, user) = (new.host.trim(), new.user.trim());
    let name = Some(new.name.trim()).filter(|n| !n.is_empty());
    let name = name.unwrap_or(host);
    for (value, what) in [(host, "an address"), (user, "a username")] {
        if value.is_empty() {
            return Err(format!("Give the device {what}."));
        }
    }
    if store.devices()?.iter().any(|d| d.name == name) {
        return Err(format!("You already added {name}."));
    }
    let mut device = Device {
        name: name.into(),
        camera: None,
        host: host.into(),
        port: new.port,
        user: user.into(),
        host_key: String::new(),
        key_path: None,
    };
    let key = store.key()?;
    let picked = new.key_path.as_deref().map(load_key).transpose()?;
    let login = if new.password.is_empty() {
        Login::Key(picked.as_ref().unwrap_or(&key))
    } else {
        Login::Password(&new.password)
    };
    let ssh = Session::connect(host, device.port, user, login, None).await?;
    device.host_key = ssh.host_key.clone();
    let result = async {
        let line = key.public_key().to_openssh().map_err(|e| e.to_string())?;
            let add = "umask 077; mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && IFS= read -r k \
                       && { grep -qxF \"$k\" ~/.ssh/authorized_keys || \
                       { [ -z \"$(tail -c1 ~/.ssh/authorized_keys)\" ] || echo >> ~/.ssh/authorized_keys; \
                       echo \"$k\" >> ~/.ssh/authorized_keys; }; }";
            let out = ssh.run(add, format!("{line}\n").as_bytes(), SHORT).await?;
            out.ok("Saving Lodestar's key on the device")?;
        check_processor(&ssh).await
    }
    .await;
    ssh.close().await;
    result?;
    // Prove the key works before the password or key file is forgotten.
    device.connect(store).await?.close().await;
    store.add_device(device.clone())?;
    Ok(device)
}

/// What Lodestar installs on a device.
pub struct Package {
    program: Vec<u8>,
    /// Tells one build from another.
    pub id: String,
}

impl Package {
    pub fn new(program: Vec<u8>) -> Self {
        let id = sha256(&program);
        Self { program, id }
    }
}

fn sha256(data: &[u8]) -> String {
    let sum = Sha256::digest(data);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

/// Replaces the Lodestone program on the device, but never with an older version. The old one stays until the new one has arrived whole and has run. If Lodestar had Lodestone running, it's
/// started again.
pub async fn install(store: &Store, device: &Device, package: &Package) -> Result<String> {
    let ssh = device.connect(store).await?;
    let result = async {
        let has = format!("\"$HOME/{PROGRAM}\" version 2>/dev/null || true");
        let has = ssh.run(&has, b"", SHORT).await?.stdout;
        if is_newer(&has, OURS) {
            return Err(format!(
                "{} has Lodestone {}, which is newer than this Lodestar's {OURS}. Update Lodestar instead.",
                device.title(),
                has.trim()
            ));
        }
        let version = install_on(&ssh, &package.program).await?;
        let was_running = control::shut_down(&ssh).await?;
        let note = format!(
            "p=\"$HOME/.lodestar/package\"; echo {} > \"$p\"; sync -f \"$p\"",
            package.id
        );
        ssh.run(&note, b"", SHORT)
            .await?
            .ok("Installing Lodestone")?;
        if let Some(bench) = was_running {
            control::start_on(&ssh, bench).await?;
        }
        Ok(version)
    }
    .await;
    ssh.close().await;
    result
}

async fn check_processor(ssh: &Session) -> Result<()> {
    let arch = ssh
        .run("uname -m", b"", SHORT)
        .await?
        .ok("Checking the device")?;
    if arch.trim() != "aarch64" {
        let arch = arch.trim();
        return Err(format!(
            "Lodestone needs a 64-bit Raspberry Pi 5 or CM5; this is {arch}."
        ));
    }
    Ok(())
}

async fn install_on(ssh: &Session, program: &[u8]) -> Result<String> {
    check_processor(ssh).await?;
    let sum = sha256(program);
    let command = format!(
        "set -e; p=\"$HOME/{PROGRAM}\"; mkdir -p \"$(dirname \"$p\")\"; cat > \"$p.new\"; \
         echo '{sum}  '\"$p.new\" | sha256sum -c - >/dev/null; chmod 755 \"$p.new\"; \
         \"$p.new\" version; rm -f \"$HOME/.lodestar/package\"; sync -f \"$p.new\"; \
         mv \"$p.new\" \"$p\"; sync -f \"$p\""
    );
    let out = ssh.run(&command, program, Duration::from_secs(120)).await?;
    Ok(out.ok("Installing Lodestone")?.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_what_was_measured() {
        let with =
            |settings: &str| parse_status(&format!("Pi\n0.5.0\n0\n\n{{}}\n{settings}")).setup;
        let none = with("{\"mount_yaw\": 5.0, \"fx\": 900.0}");
        assert!(none.frame.is_none() && none.mount.is_none() && none.lens.is_none());
        let all = with(
            "{\"robot_size_measured\": true, \"robot_length_m\": 0.8,\n\"mount_up\": 0.3, \"mount_yaw\": 90,
             \"intrinsics_calibrated\": true, \"fx\": 951.7, \"fy\": 951.7, \"cx\": 640, \"cy\": 390}",
        );
        assert_eq!(all.frame, Some([0.8, Settings::default().robot_width_m]));
        let mount = all.mount.unwrap();
        assert_eq!((mount.up, mount.yaw, mount.pitch), (0.3, 90.0, 0.0));
        let [across, up_down] = all.lens.unwrap();
        assert!(
            (across - 67.84).abs() < 0.05 && (up_down - 44.56).abs() < 0.1,
            "{across} {up_down}"
        );
    }

    #[test]
    fn status_lines() {
        let s =
            parse_status("Raspberry Pi 5 Model B Rev 1.0\n0.5.0-dev\n1\nabc\n{\"bench\":true}\n");
        assert_eq!((s.package.as_deref(), s.bench), (Some("abc"), true));
        assert_eq!(s.board, "Raspberry Pi 5 Model B Rev 1.0");
        assert_eq!((s.version.as_deref(), s.running), (Some("0.5.0-dev"), true));
        let s = parse_status("Raspberry Pi 5\n\n0\n\n");
        assert_eq!(
            (s.version, s.running, s.package, s.bench),
            (None, false, None, false)
        );
        assert_eq!(parse_status(""), Status::default());
        let named =
            |settings: &str| parse_status(&format!("Pi\n1\n0\nabc\n{{}}\n{settings}")).camera;
        let front = "{\n  \"analog_gain\": 16,\n  \"device_name\": \"front\"\n}\n";
        assert_eq!(named(front).as_deref(), Some("front"));
        // The page is off, so its line is empty
        let off = parse_status(&format!("Pi\n1\n0\nabc\n\n{front}"));
        assert_eq!(off.camera.as_deref(), Some("front"));
        let set = "{\"team\": \"9999\", \"mount_up\": 0.2,\n\"intrinsics_calibrated\": true}";
        let ready = parse_status(&format!("Pi\n1\n0\nabc\n\n{set}")).setup;
        assert_eq!(ready.team.as_deref(), Some("9999"));
        assert!(ready.mounted && ready.lens_calibrated && !ready.frame_measured);
        assert_eq!(off.setup, Setup::default());
        for unnamed in [
            "",
            "{}",
            "{\"device_name\": \"lodestone\"}",
            "{\"device_name",
        ] {
            assert_eq!(named(unnamed), None);
        }
    }
}
