//! Message layouts of docs/protocol.md.

use crate::Measurement;

/// The first value of every message. 2 moved poses to WPILib 2027's field coordinates.
pub const VERSION: f64 = 2.0;

/// WPILib's Pose2d struct layout: x, y (m), heading (rad), little-endian doubles.
/// AdvantageScope and `getStructTopic(name, Pose2d.struct)` read it as is.
pub const POSE2D_SCHEMAS: [(&str, &str); 3] = [
    ("struct:Rotation2d", "double value"),
    ("struct:Translation2d", "double x;double y"),
    (
        "struct:Pose2d",
        "Translation2d translation;Rotation2d rotation",
    ),
];

/// The `measurement` topic. `capture_us` is in server time.
pub fn measurement(seq: u64, capture_us: f64, m: &Measurement) -> [f64; 11] {
    let [std_x, std_y, std_theta] = m.std_devs;
    [
        VERSION,
        seq as f64,
        capture_us,
        m.x,
        m.y,
        m.theta,
        std_x,
        std_y,
        std_theta,
        f64::from(m.tag_count),
        f64::from(m.frames),
    ]
}

pub fn pose2d(m: &Measurement) -> [u8; 24] {
    let mut out = [0; 24];
    put_doubles(&mut out, &[m.x, m.y, m.theta]);
    out
}

fn put_doubles(out: &mut [u8], values: &[f64]) {
    for (b, v) in out.as_chunks_mut().0.iter_mut().zip(values) {
        *b = v.to_le_bytes();
    }
}

pub const MAX_UDP_NAME: usize = 32;

/// The UDP copy of a measurement. The header is written once.
pub struct Packet {
    buf: [u8; 6 + MAX_UDP_NAME + 88],
    head: usize,
}

impl Packet {
    /// None if the camera name is not 1 to 32 bytes long.
    pub fn new(name: &str) -> Option<Self> {
        let n = name.len();
        if !(1..=MAX_UDP_NAME).contains(&n) {
            return None;
        }
        let mut buf = [0; _];
        buf[..4].copy_from_slice(b"LDST");
        buf[4] = VERSION as u8;
        buf[5] = n as u8;
        buf[6..6 + n].copy_from_slice(name.as_bytes());
        Some(Self { buf, head: 6 + n })
    }

    pub fn fill(&mut self, values: &[f64; 11]) -> &[u8] {
        let end = self.head + 88;
        put_doubles(&mut self.buf[self.head..end], values);
        &self.buf[..end]
    }
}

/// The values in a UDP copy, if that's what it is.
pub fn read_packet(packet: &[u8]) -> Option<[f64; 11]> {
    let (head, values) = packet.split_last_chunk::<88>()?;
    if !head.starts_with(&[b'L', b'D', b'S', b'T', VERSION as u8])
        || head.get(5) != Some(&((head.len().wrapping_sub(6)) as u8))
    {
        return None;
    }
    let mut out = [0.0; 11];
    for (v, b) in out.iter_mut().zip(values.as_chunks().0) {
        *v = f64::from_le_bytes(*b);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Measurement = Measurement {
        x: 1.25,
        y: -2.5,
        theta: 0.1,
        std_devs: [0.01, 0.02, 0.03],
        tag_count: 2,
        frames: 1,
    };

    #[test]
    fn packets_read_back() {
        let values = measurement(7, 5.0, &M);
        let mut p = Packet::new("cam").unwrap();
        let bytes = p.fill(&values);
        assert_eq!(read_packet(bytes), Some(values));
        assert_eq!(read_packet(&bytes[1..]), None);
        assert_eq!(read_packet(b"LDST"), None);
    }

    #[test]
    fn measurement_layout() {
        assert_eq!(
            measurement(7, 123456789.5, &M),
            [
                2.0,
                7.0,
                123456789.5,
                1.25,
                -2.5,
                0.1,
                0.01,
                0.02,
                0.03,
                2.0,
                1.0
            ]
        );
    }

    #[test]
    fn packets_match_python() {
        // b"LDST" + bytes([2, 7]) + b"cam-one" + struct.pack("<11d", 2, 7, 123456789.5, 1.25,
        // -2.5, 0.1, 0.01, 0.02, 0.03, 2, 1), as Python builds it
        let python = concat!(
            "4c445354020763616d2d6f6e6500000000000000400000000000001c4000000056346f9d41000000",
            "000000f43f00000000000004c09a9999999999b93f7b14ae47e17a843f7b14ae47e17a943fb81e85",
            "eb51b89e3f0000000000000040000000000000f03f",
        );
        let mut p = Packet::new("cam-one").unwrap();
        let hex = |b: &[u8]| -> String { b.iter().map(|b| format!("{b:02x}")).collect() };
        assert_eq!(hex(p.fill(&measurement(7, 123456789.5, &M))), python);
        // the Pose2d is the same x, y, theta
        assert_eq!(hex(&pose2d(&M)), python[2 * (13 + 24)..2 * (13 + 48)]);
    }

    #[test]
    fn udp_name_limits() {
        assert!(Packet::new("").is_none());
        assert!(Packet::new(&"n".repeat(33)).is_none());
        let mut p = Packet::new(&"n".repeat(32)).unwrap();
        assert_eq!(p.fill(&[0.0; 11]).len(), 126);
    }
}
