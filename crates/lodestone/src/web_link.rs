//! What the web page shows, handed over without ever blocking the pipeline.
//!
//! Status goes out as JSON datagrams on a Unix socket; if the page's program isn't running
//! they just fail. The latest strip goes into a file guarded by a counter, which is odd while
//! it is being written: a reader tries again if the counter was odd or changed.
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::path::PathBuf;

const HEADER: u64 = 64;
/// The reader maps this much, enough for a full 1280 x 800 frame.
const PREVIEW_BYTES: u64 = HEADER + 1280 * 800;

const SOCKET: [&str; 2] = ["LODESTONE_WEB_SOCK", "/tmp/lodestone-web.sock"];
const PREVIEW: [&str; 2] = ["LODESTONE_PREVIEW", "/tmp/lodestone-preview"];

/// Not in /dev/shm: logging out of SSH deletes the user's files there.
fn path([variable, default]: [&str; 2]) -> PathBuf {
    std::env::var_os(variable).map_or_else(|| default.into(), PathBuf::from)
}

pub struct StatusSender {
    socket: UnixDatagram,
    path: PathBuf,
}

impl StatusSender {
    pub fn new() -> io::Result<Self> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        let path = path(SOCKET);
        Ok(Self { socket, path })
    }

    pub fn send(&self, message: &Value) {
        let _ = self
            .socket
            .send_to(message.to_string().as_bytes(), &self.path);
    }
}

/// The page's end of [`StatusSender`].
pub struct StatusReceiver(UnixDatagram);

impl StatusReceiver {
    /// Takes over from an earlier one.
    pub fn new() -> io::Result<Self> {
        let path = path(SOCKET);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => UnixDatagram::bind(path).map(Self),
        }
    }

    /// Waits for the next message.
    pub fn receive(&self) -> io::Result<Value> {
        let mut message = vec![0; 1 << 17];
        let n = self.0.recv(&mut message)?;
        Ok(serde_json::from_slice(&message[..n])?)
    }
}

pub struct PreviewWriter {
    file: File,
    path: PathBuf,
    counter: u64,
}

impl PreviewWriter {
    pub fn new() -> io::Result<Self> {
        Self::at(path(PREVIEW))
    }

    fn at(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o644)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        if file.metadata()?.len() < PREVIEW_BYTES {
            file.set_len(PREVIEW_BYTES)?;
        }
        let mut counter = [0; 8];
        file.read_exact_at(&mut counter, 0)?;
        Ok(Self {
            file,
            path,
            counter: u64::from_le_bytes(counter) & !1,
        })
    }

    pub fn write(&mut self, image: &[u8], width: u32, strip_y: i32, seq: u64) -> io::Result<()> {
        // Deleted, or replaced by another run?
        let ours = self.file.metadata()?.ino();
        if std::fs::metadata(&self.path).map(|m| m.ino()).ok() != Some(ours) {
            *self = Self::at(self.path.clone())?;
        }
        let height = image.len() as u32 / width;
        self.count()?;
        self.file.write_all_at(image, HEADER)?;
        let mut about = [0; 16];
        about[..4].copy_from_slice(&width.to_le_bytes());
        about[4..8].copy_from_slice(&height.to_le_bytes());
        about[8..12].copy_from_slice(&strip_y.to_le_bytes());
        about[12..].copy_from_slice(&(seq as u32).to_le_bytes());
        self.file.write_all_at(&about, 8)?;
        self.count()
    }

    fn count(&mut self) -> io::Result<()> {
        self.counter += 1;
        self.file.write_all_at(&self.counter.to_le_bytes(), 0)
    }
}

/// The page's end of [`PreviewWriter`]: one strip.
pub struct PreviewReader {
    /// Tells one strip from the next.
    pub counter: u64,
    pub width: u32,
    pub strip_y: i32,
    pub seq: u32,
    pub pixels: Vec<u8>,
}

impl PreviewReader {
    /// The newest strip, unless it's still the one with counter `last`.
    pub fn read(last: Option<u64>) -> Option<Self> {
        Self::read_from(&path(PREVIEW), last)
    }

    fn read_from(path: &Path, last: Option<u64>) -> Option<Self> {
        // Opened every time, because a new run may have replaced it
        let file = File::open(path).ok()?;
        let counter = || {
            let mut b = [0; 8];
            file.read_exact_at(&mut b, 0).ok()?;
            Some(u64::from_le_bytes(b))
        };
        for _ in 0..5 {
            let before = counter()?;
            if last == Some(before) {
                return None;
            }
            if before % 2 == 1 {
                continue;
            }
            let mut about = [0; 16];
            file.read_exact_at(&mut about, 8).ok()?;
            let word = |i: usize| <[u8; 4]>::try_from(&about[i * 4..][..4]).unwrap_or_default();
            let (width, height) = (u32::from_le_bytes(word(0)), u32::from_le_bytes(word(1)));
            if !(1..=1280).contains(&width) || !(1..=800).contains(&height) {
                return None;
            }
            let mut pixels = vec![0; (width * height) as usize];
            file.read_exact_at(&mut pixels, HEADER).ok()?;
            if counter()? == before {
                return Some(Self {
                    counter: before,
                    width,
                    strip_y: i32::from_le_bytes(word(2)),
                    seq: u32::from_le_bytes(word(3)),
                    pixels,
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_arrive_even_after_the_file_is_deleted() {
        let path = std::env::temp_dir().join(format!("lodestone-preview-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert!(PreviewReader::read_from(&path, None).is_none());
        let mut w = PreviewWriter::at(path.clone()).unwrap();
        assert!(
            PreviewReader::read_from(&path, None).is_none(),
            "nothing written yet"
        );
        w.write(&[7; 1280 * 300], 1280, 100, 1).unwrap();
        let p = PreviewReader::read_from(&path, None).unwrap();
        assert_eq!(
            (p.width, p.strip_y, p.seq, p.pixels.len()),
            (1280, 100, 1, 1280 * 300)
        );
        assert!(PreviewReader::read_from(&path, Some(p.counter)).is_none());
        // Logging out can delete it while the pipeline runs
        std::fs::remove_file(&path).unwrap();
        w.write(&[8; 1280 * 300], 1280, 200, 2).unwrap();
        let p = PreviewReader::read_from(&path, None).unwrap();
        assert_eq!((p.strip_y, p.pixels[0]), (200, 8));
        std::fs::remove_file(&path).unwrap();
    }
}
