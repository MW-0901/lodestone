//! OV9281 on the Pi 5 / CM5 camera receiver (rp1-cfe): setup and capture, straight
//! through the kernel interfaces, without libcamera.
pub mod media;
pub mod sys;

use media::{MediaDevice, set_pad_format};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::time::Duration;
use sys::*;

pub const SENSOR_W: u32 = 1280;
pub const SENSOR_H: u32 = 800;
pub const STRIP_H: u32 = 300;
pub const STRIP_Y_MAX: i32 = (SENSOR_H - STRIP_H) as i32;

pub const CID_EXPOSURE: u32 = 0x0098_0911;
pub const CID_VFLIP: u32 = 0x0098_0915;
pub const CID_VBLANK: u32 = 0x009e_0901;
pub const CID_HBLANK: u32 = 0x009e_0902;
pub const CID_GAIN: u32 = 0x009e_0903;
/// Strip position; only our patched driver has it.
pub const CID_STRIP_Y: u32 = 0x0098_19f0;
/// How the driver applies strip moves (0 to 2); also ours.
pub const CID_HOLD: u32 = 0x0098_19f1;

/// hblank isn't reset when the mode changes: after the binned 640x400 mode it stays at
/// 890, and the strip runs at 250 fps instead of 354.
const HBLANK: i32 = 250;

pub fn set_control(sd: &File, id: u32, value: i32) -> io::Result<()> {
    ioctl(sd, &mut Control { id, value })
        .map_err(|e| io::Error::new(e.kind(), format!("control {id:#x} = {value}: {e}")))
}

pub fn get_control(sd: &File, id: u32) -> io::Result<i32> {
    let mut c = GetControl(Control { id, value: 0 });
    ioctl(sd, &mut c)?;
    Ok(c.0.value)
}

/// Put the strip's top at image row `y`. Returns after the I2C write.
///
/// With vertical flip on (the driver's default) the image is read bottom-up, so strip
/// register 0 is the bottom of the image.
pub fn write_strip(sensor: &File, y: i32) -> io::Result<()> {
    write_strip_flipped(sensor, y, is_flipped(sensor))
}

fn is_flipped(sensor: &File) -> bool {
    get_control(sensor, CID_VFLIP).unwrap_or(0) != 0
}

fn write_strip_flipped(sensor: &File, y: i32, flipped: bool) -> io::Result<()> {
    let y = y.clamp(0, STRIP_Y_MAX);
    set_control(
        sensor,
        CID_STRIP_Y,
        if flipped { STRIP_Y_MAX - y } else { y },
    )
}

#[derive(Clone, Debug)]
pub struct Nodes {
    pub sensor: String,
    pub subdev: String,
    pub video: String,
}

/// Find the sensor and its receiver without changing anything.
pub fn find() -> io::Result<(MediaDevice, Nodes)> {
    let missing = |s: String| io::Error::new(io::ErrorKind::NotFound, s);
    let dev = MediaDevice::all()
        .into_iter()
        .find(|d| d.sensor().is_some())
        .ok_or_else(|| missing("no OV9281 found: is the camera driver loaded? After a reboot, run: sudo lodestone-driver".into()))?;
    let sensor = dev.sensor().expect("checked above");
    let node = |e: &media::Entity| {
        e.node
            .clone()
            .ok_or_else(|| missing(format!("'{}' has no /dev node", e.name)))
    };
    let nodes = Nodes {
        sensor: sensor.name.clone(),
        subdev: node(sensor)?,
        video: node(dev.entity("rp1-cfe-csi2_ch0")?)?,
    };
    Ok((dev, nodes))
}

/// Configure raw 8-bit 1280 x `height` capture: STRIP_H for the strip, SENSOR_H for the
/// full frame. The stream must be off.
///
/// The 300-row strip needs vblank >= 51 or the sensor crushes the image to black.
pub fn setup(height: u32, vblank: i32, exposure: i32) -> io::Result<Nodes> {
    let (dev, nodes) = find()?;
    dev.set_link(("csi2", 4), ("rp1-cfe-csi2_ch0", 0), true)?;
    // libcamera leaves the ISP front end linked. rp1-cfe only starts once every video node
    // with an enabled link is streaming, so anything left on means EPIPE or no frames.
    for (from, to) in [
        (("csi2", 4), ("pisp-fe", 0)),
        (("rp1-cfe-fe_config", 0), ("pisp-fe", 1)),
        (("pisp-fe", 2), ("rp1-cfe-fe_image0", 0)),
        (("pisp-fe", 3), ("rp1-cfe-fe_image1", 0)),
        (("pisp-fe", 4), ("rp1-cfe-fe_stats", 0)),
        (("csi2", 5), ("rp1-cfe-embedded", 0)),
    ] {
        dev.set_link(from, to, false)?;
    }
    set_pad_format(dev.entity(&nodes.sensor)?, 0, SENSOR_W, height)?;
    let csi2 = dev.entity("csi2")?;
    set_pad_format(csi2, 0, SENSOR_W, height)?;
    set_pad_format(csi2, 4, SENSOR_W, height)?;

    let sd = open(&nodes.subdev, false)?;
    set_control(&sd, CID_HBLANK, HBLANK)?;
    set_control(&sd, CID_VBLANK, vblank)?; // before exposure: it sets the exposure range
    set_control(&sd, CID_EXPOSURE, exposure)?;
    Ok(nodes)
}

struct Mapping {
    ptr: *mut u8,
    len: usize,
}

impl Mapping {
    fn new(fd: &File, len: usize, offset: u64) -> io::Result<Self> {
        // SAFETY: a fresh shared mapping of a buffer the driver just described.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                offset as libc::off_t,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            ptr: ptr.cast(),
            len,
        })
    }

    /// Only call while the buffer is dequeued: otherwise the camera is writing to it.
    fn bytes(&self) -> &[u8] {
        // SAFETY: mapped for `len` bytes until drop; not being written while dequeued.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: exactly the mapping made in `new`.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

/// One captured frame's metadata; the pixels are in the buffer passed to `next_frame`.
#[derive(Clone, Copy, Debug)]
pub struct FrameInfo {
    /// Start of frame, CLOCK_MONOTONIC seconds.
    pub ts: f64,
    /// Frames missed since the previous one returned.
    pub skipped: u32,
    /// The receiver flagged this frame as damaged; the pixels weren't copied.
    pub error: bool,
}

pub struct Capture {
    // Field order matters: buffers are unmapped before the device closes.
    bufs: Vec<Mapping>,
    video: File,
    pub sensor: File,
    pub height: u32,
    stride: usize,
    vflip: bool,
    last_seq: Option<u32>,
}

impl Capture {
    /// Start streaming. Run `setup` with the same height first.
    pub fn start(nodes: &Nodes, height: u32) -> io::Result<Self> {
        let video = open(&nodes.video, true)?;
        let sensor = open(&nodes.subdev, false)?;
        let vflip = is_flipped(&sensor);
        let mut f = Format {
            kind: CAPTURE,
            width: SENSOR_W,
            height,
            pixelformat: FMT_GREY,
            field: FIELD_NONE,
            ..Default::default()
        };
        ioctl(&video, &mut f)?;
        if (f.width, f.height, f.pixelformat) != (SENSOR_W, height, FMT_GREY) {
            return Err(io::Error::other(format!(
                "capture format is {}x{}",
                f.width, f.height
            )));
        }
        let stride = f.bytesperline as usize;
        let mut req = RequestBuffers {
            count: 4,
            kind: CAPTURE,
            memory: MMAP,
            ..Default::default()
        };
        ioctl(&video, &mut req)?;
        let mut bufs = Vec::new();
        for index in 0..req.count {
            let mut b = Buffer {
                index,
                kind: CAPTURE,
                memory: MMAP,
                ..Default::default()
            };
            ioctl(&video, &mut b)?;
            let len = b.length as usize;
            if len < stride * height as usize {
                return Err(io::Error::other("capture buffer smaller than a frame"));
            }
            bufs.push(Mapping::new(&video, len, b.offset & 0xffff_ffff)?);
            ioctl(&video, &mut QueueBuf(b))?;
        }
        stream(&video, true)?;
        Ok(Self {
            bufs,
            video,
            sensor,
            height,
            stride,
            vflip,
            last_seq: None,
        })
    }

    /// Move the strip so its top is at image row `y`. Returns after the I2C write.
    pub fn set_strip(&self, y: i32) -> io::Result<()> {
        write_strip_flipped(&self.sensor, y, self.vflip)
    }

    fn dequeue(&self) -> io::Result<Option<Buffer>> {
        let mut b = DequeueBuf(Buffer {
            kind: CAPTURE,
            memory: MMAP,
            ..Default::default()
        });
        match ioctl(&self.video, &mut b) {
            Ok(()) => Ok(Some(b.0)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Wait for a frame, skip to the newest, and copy it into `out` (width x height).
    /// Copying matters: capture buffers are slow uncached memory. None on timeout.
    pub fn next_frame(
        &mut self,
        out: &mut [u8],
        timeout: Duration,
    ) -> io::Result<Option<FrameInfo>> {
        let w = SENSOR_W as usize;
        assert_eq!(out.len(), w * self.height as usize);
        let mut p = libc::pollfd {
            fd: self.video.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        if unsafe { libc::poll(&mut p, 1, timeout.as_millis() as i32) } < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted {
                Ok(None)
            } else {
                Err(e)
            };
        }
        let mut newest: Option<Buffer> = None;
        while let Some(b) = self.dequeue()? {
            if let Some(old) = newest.replace(b) {
                ioctl(&self.video, &mut QueueBuf(old))?;
            }
        }
        let Some(b) = newest else { return Ok(None) };
        let error = b.flags & BUF_FLAG_ERROR != 0;
        if !error {
            let src = self.bufs[b.index as usize].bytes();
            for (d, s) in out.chunks_exact_mut(w).zip(src.chunks(self.stride)) {
                d.copy_from_slice(&s[..w]);
            }
        }
        ioctl(&self.video, &mut QueueBuf(b))?;
        let skipped = self
            .last_seq
            .map_or(0, |l| b.sequence.wrapping_sub(l).saturating_sub(1));
        self.last_seq = Some(b.sequence);
        Ok(Some(FrameInfo {
            ts: b.sec as f64 + b.usec as f64 * 1e-6,
            skipped,
            error,
        }))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = stream(&self.video, false);
    }
}
