//! The media graph: finding the sensor, linking pads, setting pad formats.
use super::sys::*;
use std::fs::File;
use std::io;

pub struct Entity {
    pub id: u32,
    pub name: String,
    /// Its /dev node, if it has one.
    pub node: Option<String>,
    links: Vec<MediaLink>,
}

pub struct MediaDevice {
    fd: File,
    pub path: String,
    pub entities: Vec<Entity>,
}

fn dev_node(major: u32, minor: u32) -> Option<String> {
    if major == 0 {
        return None;
    }
    let ue = std::fs::read_to_string(format!("/sys/dev/char/{major}:{minor}/uevent")).ok()?;
    ue.lines()
        .find_map(|l| l.strip_prefix("DEVNAME="))
        .map(|n| format!("/dev/{n}"))
}

impl MediaDevice {
    pub fn open(path: &str) -> io::Result<Self> {
        let fd = open(path, false)?;
        let mut entities = Vec::new();
        let mut id = 0;
        loop {
            let mut e = MediaEntity {
                id: id | ENTITY_ID_NEXT,
                ..Default::default()
            };
            match ioctl(&fd, &mut e) {
                Err(err) if err.raw_os_error() == Some(libc::EINVAL) => break, // past the last one
                r => r?,
            }
            id = e.id;
            let mut pads = vec![MediaPad::default(); e.pads as usize];
            let mut links = vec![MediaLink::default(); e.links as usize];
            // The kernel writes `pads` pads and `links` outbound links, the counts above.
            let mut le = MediaLinksEnum {
                entity: id,
                pads: pads.as_mut_ptr(),
                links: links.as_mut_ptr(),
                ..Default::default()
            };
            ioctl(&fd, &mut le)?;
            entities.push(Entity {
                id,
                name: c_str(&e.name),
                node: dev_node(e.major, e.minor),
                links,
            });
        }
        Ok(Self {
            fd,
            path: path.into(),
            entities,
        })
    }

    /// All media devices that can be opened.
    pub fn all() -> Vec<Self> {
        let mut paths: Vec<String> = std::fs::read_dir("/dev")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path().to_string_lossy().into_owned())
            .filter(|p| p.starts_with("/dev/media"))
            .collect();
        paths.sort();
        paths.iter().filter_map(|p| Self::open(p).ok()).collect()
    }

    pub fn entity(&self, name: &str) -> io::Result<&Entity> {
        self.entities
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{}: no entity '{name}'", self.path),
                )
            })
    }

    /// The image sensor: named "ov9281 10-0060" or "ov9282 ..." after its device tree node.
    pub fn sensor(&self) -> Option<&Entity> {
        self.entities
            .iter()
            .find(|e| e.name.starts_with("ov9281 ") || e.name.starts_with("ov9282 "))
    }

    /// Enable or disable one link. Already in that state, or immutable and enabled: no-op.
    pub fn set_link(&self, from: (&str, u16), to: (&str, u16), on: bool) -> io::Result<()> {
        let what = || format!("link {}:{} -> {}:{}", from.0, from.1, to.0, to.1);
        let sink = self.entity(to.0)?.id;
        let mut l = *self
            .entity(from.0)?
            .links
            .iter()
            .find(|l| l.source.index == from.1 && l.sink.entity == sink && l.sink.index == to.1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no {}", what())))?;
        if l.flags & LINK_IMMUTABLE != 0 {
            return Ok(());
        }
        l.flags = if on {
            l.flags | LINK_ENABLED
        } else {
            l.flags & !LINK_ENABLED
        };
        ioctl(&self.fd, &mut l).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", what())))
    }
}

/// Set an 8-bit gray format on one pad of a subdevice; error if the driver changed it.
pub fn set_pad_format(e: &Entity, pad: u32, width: u32, height: u32) -> io::Result<()> {
    let node = e.node.as_deref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("'{}' has no /dev node", e.name),
        )
    })?;
    let fd = open(node, false)?;
    let mut f = SubdevFormat {
        which: 1, // active format
        pad,
        width,
        height,
        code: MBUS_Y8,
        field: FIELD_NONE,
        ..Default::default()
    };
    ioctl(&fd, &mut f)?;
    if (f.width, f.height, f.code) != (width, height, MBUS_Y8) {
        return Err(io::Error::other(format!(
            "'{}' pad {pad}: asked for {width}x{height} Y8, got {}x{} code {:#x}",
            e.name, f.width, f.height, f.code
        )));
    }
    Ok(())
}
