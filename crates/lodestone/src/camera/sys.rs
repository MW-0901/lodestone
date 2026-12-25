//! Kernel structs and ioctl numbers for the media controller and V4L2.
//! Layouts follow linux/media.h, linux/videodev2.h and linux/v4l2-subdev.h (64-bit).
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

const fn iowr<T>(ty: u8, nr: u8) -> u32 {
    (3 << 30) | ((size_of::<T>() as u32) << 16) | ((ty as u32) << 8) | nr as u32
}
const fn iow<T>(ty: u8, nr: u8) -> u32 {
    (1 << 30) | ((size_of::<T>() as u32) << 16) | ((ty as u32) << 8) | nr as u32
}

/// A struct the kernel fills in or reads: plain integers, valid when zeroed.
///
/// # Safety
/// `REQUEST` must be the ioctl that takes exactly this layout, and any pointers inside
/// must be valid for what the kernel does with them.
pub unsafe trait Ioctl: Sized {
    const REQUEST: u32;
}

pub fn open(path: &str, nonblock: bool) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(if nonblock { libc::O_NONBLOCK } else { 0 })
        .open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))
}

fn raw_ioctl<T>(fd: &File, request: u32, arg: &mut T) -> io::Result<()> {
    loop {
        // SAFETY: `arg` is a live, exclusive reference to the struct `request` expects.
        let r = unsafe { libc::ioctl(fd.as_raw_fd(), request as _, arg as *mut T) };
        if r >= 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

pub fn ioctl<T: Ioctl>(fd: &File, arg: &mut T) -> io::Result<()> {
    raw_ioctl(fd, T::REQUEST, arg)
}

macro_rules! zeroed_default {
    ($($t:ty),*) => {$(
        impl Default for $t {
            fn default() -> Self {
                // SAFETY: only integers, arrays and raw pointers; all-zero is valid.
                unsafe { std::mem::zeroed() }
            }
        }
    )*};
}

// ---- media controller ----
#[repr(C)]
pub struct MediaEntity {
    pub id: u32,
    pub name: [u8; 32],
    pub kind: u32,
    pub revision: u32,
    pub flags: u32,
    pub group_id: u32,
    pub pads: u16,
    pub links: u16,
    pub reserved: [u32; 4],
    pub major: u32,
    pub minor: u32,
    pub raw: [u8; 176],
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MediaPad {
    pub entity: u32,
    pub index: u16,
    pub flags: u32,
    pub reserved: [u32; 2],
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MediaLink {
    pub source: MediaPad,
    pub sink: MediaPad,
    pub flags: u32,
    pub reserved: [u32; 2],
}
#[repr(C)]
pub struct MediaLinksEnum {
    pub entity: u32,
    pub pads: *mut MediaPad,
    pub links: *mut MediaLink,
    pub reserved: [u32; 4],
}
pub const ENTITY_ID_NEXT: u32 = 1 << 31;
pub const LINK_ENABLED: u32 = 1;
pub const LINK_IMMUTABLE: u32 = 2;

// ---- V4L2 ----
#[repr(C)]
pub struct SubdevFormat {
    pub which: u32,
    pub pad: u32,
    pub width: u32,
    pub height: u32,
    pub code: u32,
    pub field: u32,
    pub colorspace: u32,
    pub encodings: [u16; 4],
    pub reserved_fmt: [u16; 10],
    pub stream: u32,
    pub reserved: [u32; 7],
}
#[repr(C, align(8))]
pub struct Format {
    pub kind: u32,
    pub _align: u32,
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub rest: [u32; 44],
}
#[repr(C)]
pub struct RequestBuffers {
    pub count: u32,
    pub kind: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    pub reserved: [u8; 3],
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Buffer {
    pub index: u32,
    pub kind: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub sec: i64,
    pub usec: i64,
    pub timecode: [u32; 4],
    pub sequence: u32,
    pub memory: u32,
    /// Union in C; for mmap buffers the low 32 bits are the offset to map.
    pub offset: u64,
    pub length: u32,
    pub reserved2: u32,
    pub request_fd: i32,
}
#[repr(C)]
#[derive(Default)]
pub struct Control {
    pub id: u32,
    pub value: i32,
}

zeroed_default!(
    MediaEntity,
    MediaPad,
    MediaLink,
    MediaLinksEnum,
    SubdevFormat,
    Format,
    RequestBuffers,
    Buffer
);

/// Newtypes for ioctls that share a struct with another one.
#[repr(transparent)]
#[derive(Default)]
pub struct GetControl(pub Control);
#[repr(transparent)]
pub struct QueueBuf(pub Buffer);
#[repr(transparent)]
pub struct DequeueBuf(pub Buffer);

macro_rules! ioctls {
    ($($t:ty = $ty:literal, $nr:literal;)*) => {$(
        // SAFETY: number and layout are from the kernel headers; sizes are tested below.
        unsafe impl Ioctl for $t {
            const REQUEST: u32 = iowr::<$t>($ty, $nr);
        }
    )*};
}
ioctls! {
    MediaEntity = b'|', 1;
    MediaLinksEnum = b'|', 2;
    MediaLink = b'|', 3;
    SubdevFormat = b'V', 5;
    Format = b'V', 5;
    RequestBuffers = b'V', 8;
    Buffer = b'V', 9;
    QueueBuf = b'V', 15;
    DequeueBuf = b'V', 17;
    GetControl = b'V', 27;
    Control = b'V', 28;
}

pub const CAPTURE: u32 = 1;
pub const MMAP: u32 = 1;
pub const FIELD_NONE: u32 = 1;
pub const FMT_GREY: u32 = u32::from_le_bytes(*b"GREY");
pub const MBUS_Y8: u32 = 0x2001;
pub const BUF_FLAG_ERROR: u32 = 0x40;

pub fn stream(fd: &File, on: bool) -> io::Result<()> {
    let mut kind = CAPTURE as i32;
    raw_ioctl(fd, iow::<i32>(b'V', if on { 18 } else { 19 }), &mut kind)
}

pub fn c_str(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The request number encodes the struct size, so these match the kernel headers
    /// only if every layout has the right size.
    #[test]
    fn ioctl_numbers() {
        assert_eq!(MediaEntity::REQUEST, 0xc100_7c01);
        assert_eq!(MediaLinksEnum::REQUEST, 0xc028_7c02);
        assert_eq!(MediaLink::REQUEST, 0xc034_7c03);
        assert_eq!(SubdevFormat::REQUEST, 0xc058_5605);
        assert_eq!(Format::REQUEST, 0xc0d0_5605);
        assert_eq!(RequestBuffers::REQUEST, 0xc014_5608);
        assert_eq!(Buffer::REQUEST, 0xc058_5609);
        assert_eq!(QueueBuf::REQUEST, 0xc058_560f);
        assert_eq!(DequeueBuf::REQUEST, 0xc058_5611);
        assert_eq!(GetControl::REQUEST, 0xc008_561b);
        assert_eq!(Control::REQUEST, 0xc008_561c);
        assert_eq!(std::mem::offset_of!(Buffer, sequence), 56);
        assert_eq!(std::mem::offset_of!(Buffer, offset), 64);
        assert_eq!(std::mem::offset_of!(MediaEntity, major), 72);
        assert_eq!(std::mem::offset_of!(SubdevFormat, stream), 56);
    }
}
