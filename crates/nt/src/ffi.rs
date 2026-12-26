//! Hand-written declarations for the few ntcore C functions used, behind safe wrappers. The
//! only unsafe code in this crate.
//!
//! ntcore looks every handle up in its own tables and ignores ones that no longer exist, so a
//! stale handle can't cause undefined behavior and the wrappers taking one are safe.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::marker::PhantomData;
use std::net::{IpAddr, UdpSocket};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::{io, ptr, slice, str};

type NtBool = c_int;
pub type Handle = c_uint;

/// NT_Type values.
const NT_RAW: c_int = 0x08;
const NT_DOUBLE_ARRAY: c_int = 0x20;

#[repr(C)]
#[derive(Clone, Copy)]
struct WpiString {
    str: *const c_char,
    len: usize,
}

#[repr(C)]
pub struct PubSubOptions {
    pub struct_size: c_uint,
    pub poll_storage: c_uint,
    pub periodic: f64,
    pub exclude_publisher: Handle,
    pub send_all: NtBool,
    pub topics_only: NtBool,
    pub prefix_match: NtBool,
    pub keep_duplicates: NtBool,
    pub disable_remote: NtBool,
    pub disable_local: NtBool,
    pub exclude_self: NtBool,
    pub hidden: NtBool,
}

impl PubSubOptions {
    /// ntcore's own defaults (100 ms period, latest value only).
    pub const DEFAULT: Self = Self {
        struct_size: size_of::<Self>() as c_uint,
        poll_storage: 0,
        periodic: 0.1,
        exclude_publisher: 0,
        send_all: 0,
        topics_only: 0,
        prefix_match: 0,
        keep_duplicates: 0,
        disable_remote: 0,
        disable_local: 0,
        exclude_self: 0,
        hidden: 0,
    };
}

#[repr(C)]
struct ConnectionInfo {
    remote_id: WpiString,
    remote_ip: WpiString,
    remote_port: c_uint,
    last_update: u64,
    protocol_version: c_uint,
}

/// NT_TimestampedDoubleArray and NT_TimestampedRaw.
#[repr(C)]
struct Timestamped<T> {
    time: i64,
    server_time: i64,
    value: *const T,
    len: usize,
}

// Sizes and offsets from the 2026.2.2 headers, measured with a C compiler on x86-64. Both
// targets are 64-bit little-endian Linux, where these C types have the same layout.
const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<WpiString>() == 16 && offset_of!(WpiString, len) == 8);
    assert!(size_of::<PubSubOptions>() == 56);
    assert!(offset_of!(LogEvent, level) == 8 && offset_of!(LogEvent, message) == 40);
    assert!(offset_of!(PubSubOptions, poll_storage) == 4);
    assert!(offset_of!(PubSubOptions, periodic) == 8);
    assert!(offset_of!(PubSubOptions, exclude_publisher) == 16);
    assert!(offset_of!(PubSubOptions, send_all) == 20);
    assert!(offset_of!(PubSubOptions, keep_duplicates) == 32);
    assert!(offset_of!(PubSubOptions, hidden) == 48);
    assert!(size_of::<ConnectionInfo>() == 56);
    assert!(offset_of!(ConnectionInfo, remote_ip) == 16);
    assert!(offset_of!(ConnectionInfo, remote_port) == 32);
    assert!(offset_of!(ConnectionInfo, last_update) == 40);
    assert!(offset_of!(ConnectionInfo, protocol_version) == 48);
    assert!(size_of::<Timestamped<f64>>() == 32);
    assert!(offset_of!(Timestamped<f64>, server_time) == 8);
    assert!(offset_of!(Timestamped<f64>, value) == 16);
    assert!(offset_of!(Timestamped<f64>, len) == 24);
};

#[allow(non_snake_case)]
unsafe extern "C" {
    fn NT_CreateInstance() -> Handle;
    fn NT_DestroyInstance(inst: Handle);
    fn NT_StartClient4(inst: Handle, identity: *const WpiString);
    fn NT_SetServer(inst: Handle, server_name: *const WpiString, port: c_uint);
    fn NT_SetServerTeam(inst: Handle, team: c_uint, port: c_uint);
    fn NT_AddSchema(
        inst: Handle,
        name: *const WpiString,
        type_: *const WpiString,
        schema: *const u8,
        schema_size: usize,
    );
    fn NT_IsConnected(inst: Handle) -> NtBool;
    fn NT_GetServerTimeOffset(inst: Handle, valid: *mut NtBool) -> i64;
    fn NT_GetConnections(inst: Handle, count: *mut usize) -> *mut ConnectionInfo;
    fn NT_DisposeConnectionInfoArray(arr: *mut ConnectionInfo, count: usize);
    fn NT_Flush(inst: Handle);
    fn NT_Now() -> i64;

    fn NT_GetTopic(inst: Handle, name: *const WpiString) -> Handle;
    fn NT_Publish(
        topic: Handle,
        type_: c_int,
        type_str: *const WpiString,
        options: *const PubSubOptions,
    ) -> Handle;
    fn NT_Unpublish(pubentry: Handle);
    fn NT_Subscribe(
        topic: Handle,
        type_: c_int,
        type_str: *const WpiString,
        options: *const PubSubOptions,
    ) -> Handle;
    fn NT_SetDoubleArray(pubentry: Handle, time: i64, value: *const f64, len: usize) -> NtBool;
    fn NT_SetRaw(pubentry: Handle, time: i64, value: *const u8, len: usize) -> NtBool;
    fn NT_ReadQueueDoubleArray(subentry: Handle, len: *mut usize) -> *mut Timestamped<f64>;
    fn NT_FreeQueueDoubleArray(arr: *mut Timestamped<f64>, len: usize);

    fn NT_StartServer(
        inst: Handle,
        persist_filename: *const WpiString,
        listen_address: *const WpiString,
        port3: c_uint,
        port4: c_uint,
    );
    fn NT_AddLogger(
        inst: Handle,
        min_level: c_uint,
        max_level: c_uint,
        data: *mut c_void,
        func: unsafe extern "C" fn(*mut c_void, *const LogEvent),
    ) -> Handle;
    fn NT_ReadQueueRaw(subentry: Handle, len: *mut usize) -> *mut Timestamped<u8>;
    fn NT_FreeQueueRaw(arr: *mut Timestamped<u8>, len: usize);
    fn NT_GetAtomicRaw(
        subentry: Handle,
        default: *const u8,
        default_len: usize,
        value: *mut Timestamped<u8>,
    );
    fn NT_DisposeTimestampedRaw(value: *mut Timestamped<u8>);
    fn NT_GetEntry(inst: Handle, name: *const WpiString) -> Handle;
    fn NT_GetDouble(subentry: Handle, default: f64) -> f64;
    fn NT_GetBoolean(subentry: Handle, default: NtBool) -> NtBool;
    fn NT_GetString(subentry: Handle, default: *const WpiString, value: *mut WpiString);
    fn WPI_FreeString(s: *const WpiString);
}

/// The start of NT_Event, as it is for a log message.
#[repr(C)]
struct LogEvent {
    listener: Handle,
    flags: c_uint,
    level: c_uint,
    filename: WpiString,
    line: c_uint,
    message: WpiString,
}

const LOG_EVENT: c_uint = 0x100;
const LOG_INFO: c_uint = 20;
const LOG_ERROR: c_uint = 40;

/// ntcore logs some failures as mere info, such as a port that's taken. It also reports an
/// "operation canceled" error whenever it stops, which is nothing.
pub fn is_error(level: c_uint, message: &str) -> bool {
    level >= LOG_ERROR || (message.contains("error") && !message.contains("operation canceled"))
}

/// # Safety
/// ntcore calls it with an event that is valid for the call.
unsafe extern "C" fn print_error(_: *mut c_void, event: *const LogEvent) {
    // SAFETY: every event starts with these fields.
    if unsafe { (*event).flags } & LOG_EVENT == 0 {
        return;
    }
    // SAFETY: it is a log message, so the rest is there too.
    let (level, message) = unsafe { ((*event).level, &(*event).message) };
    // SAFETY: the string is valid for the call.
    let bytes = unsafe { c_slice(message.str.cast::<u8>(), message.len) };
    let text = String::from_utf8_lossy(bytes);
    if is_error(level, &text) {
        eprintln!("NetworkTables: {text}");
    }
}

/// A borrowed `WPI_String` argument.
struct Str<'a>(WpiString, PhantomData<&'a str>);

impl<'a> Str<'a> {
    fn new(s: &'a str) -> Self {
        Self(
            WpiString {
                str: s.as_ptr().cast(),
                len: s.len(),
            },
            PhantomData,
        )
    }

    fn ptr(&self) -> *const WpiString {
        &self.0
    }
}

/// A slice from a pointer that C may leave null when `len` is 0.
///
/// # Safety
/// If `ptr` is not null, it points to `len` initialized values that outlive `'a`.
unsafe fn c_slice<'a, T>(ptr: *const T, len: usize) -> &'a [T] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: the caller's promise.
    unsafe { slice::from_raw_parts(ptr, len) }
}

/// One ntcore instance, with its own connection and threads.
pub struct Instance(Handle);

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: a plain call. It stops and joins the instance's threads.
        unsafe { NT_DestroyInstance(self.0) }
    }
}

impl Instance {
    pub fn new() -> Self {
        // SAFETY: a plain call.
        Self(unsafe { NT_CreateInstance() })
    }

    /// Prints errors only. Without this, ntcore also prints each connection and more.
    pub fn log_errors_only(&self) {
        // SAFETY: the callback uses no data, and lives as long as the program.
        unsafe { NT_AddLogger(self.0, LOG_INFO, c_uint::MAX, ptr::null_mut(), print_error) };
    }

    /// Listens on `address`, or on every address if it is empty.
    pub fn start_server(&self, persist_file: &str, address: &str, port: u16) {
        let (file, addr) = (Str::new(persist_file), Str::new(address));
        // SAFETY: ntcore copies the strings.
        unsafe { NT_StartServer(self.0, file.ptr(), addr.ptr(), 0, port.into()) }
    }

    pub fn start_client(&self, identity: &str) {
        // SAFETY: ntcore copies the string.
        unsafe { NT_StartClient4(self.0, Str::new(identity).ptr()) }
    }

    /// `port` 0 is the default, 5810.
    pub fn set_server(&self, host: &str, port: u16) {
        // SAFETY: ntcore copies the string.
        unsafe { NT_SetServer(self.0, Str::new(host).ptr(), port.into()) }
    }

    pub fn set_server_team(&self, team: u32) {
        // SAFETY: a plain call.
        unsafe { NT_SetServerTeam(self.0, team, 0) }
    }

    pub fn add_schema(&self, name: &str, type_: &str, schema: &str) {
        let (name, type_) = (Str::new(name), Str::new(type_));
        // SAFETY: ntcore copies the strings and the schema.
        unsafe {
            NT_AddSchema(
                self.0,
                name.ptr(),
                type_.ptr(),
                schema.as_ptr(),
                schema.len(),
            )
        }
    }

    pub fn connected(&self) -> bool {
        // SAFETY: a plain call.
        unsafe { NT_IsConnected(self.0) != 0 }
    }

    /// Server time minus local time (us), once ntcore has measured it.
    pub fn server_time_offset(&self) -> Option<i64> {
        let mut valid = 0;
        // SAFETY: `valid` is a live int.
        let offset = unsafe { NT_GetServerTimeOffset(self.0, &mut valid) };
        (valid != 0).then_some(offset)
    }

    /// The other end of the first connection.
    pub fn remote_ip(&self) -> Option<IpAddr> {
        let mut count = 0;
        // SAFETY: the array, its strings and their lengths come from ntcore, and are only used
        // before it is freed.
        unsafe {
            let conns = NT_GetConnections(self.0, &mut count);
            let ip = c_slice(conns, count).first().and_then(|c| {
                let ip = c_slice(c.remote_ip.str.cast::<u8>(), c.remote_ip.len);
                let ip: IpAddr = str::from_utf8(ip).ok()?.parse().ok()?;
                Some(ip.to_canonical())
            });
            if !conns.is_null() {
                NT_DisposeConnectionInfoArray(conns, count);
            }
            ip
        }
    }

    /// Wakes ntcore's network thread to send what is queued. Doesn't wait for it.
    pub fn flush(&self) {
        // SAFETY: a plain call.
        unsafe { NT_Flush(self.0) }
    }

    fn publish(&self, topic: &str, type_: c_int, type_str: &str, opts: &PubSubOptions) -> Handle {
        // SAFETY: ntcore copies the strings and options.
        unsafe {
            let topic = NT_GetTopic(self.0, Str::new(topic).ptr());
            NT_Publish(topic, type_, Str::new(type_str).ptr(), opts)
        }
    }

    pub fn publish_double_array(&self, topic: &str, opts: &PubSubOptions) -> Handle {
        self.publish(topic, NT_DOUBLE_ARRAY, "double[]", opts)
    }

    pub fn publish_raw(&self, topic: &str, type_str: &str, opts: &PubSubOptions) -> Handle {
        self.publish(topic, NT_RAW, type_str, opts)
    }

    fn subscribe(&self, topic: &str, type_: c_int, type_str: &str, opts: &PubSubOptions) -> Handle {
        // SAFETY: ntcore copies the strings and options.
        unsafe {
            let topic = NT_GetTopic(self.0, Str::new(topic).ptr());
            NT_Subscribe(topic, type_, Str::new(type_str).ptr(), opts)
        }
    }

    pub fn subscribe_double_array(&self, topic: &str, opts: &PubSubOptions) -> Handle {
        self.subscribe(topic, NT_DOUBLE_ARRAY, "double[]", opts)
    }

    pub fn subscribe_raw(&self, topic: &str, type_str: &str, opts: &PubSubOptions) -> Handle {
        self.subscribe(topic, NT_RAW, type_str, opts)
    }

    /// An entry that reads whatever type is published. ntcore subscribes on the first read.
    pub fn entry(&self, name: &str) -> Handle {
        // SAFETY: ntcore copies the string.
        unsafe { NT_GetEntry(self.0, Str::new(name).ptr()) }
    }
}

pub fn unpublish(publisher: Handle) {
    // SAFETY: a plain call.
    unsafe { NT_Unpublish(publisher) }
}

/// `time` is in ntcore's local clock (us), 0 for now.
pub fn set_double_array(publisher: Handle, time: i64, value: &[f64]) -> bool {
    // SAFETY: ntcore copies the values.
    unsafe { NT_SetDoubleArray(publisher, time, value.as_ptr(), value.len()) != 0 }
}

/// `time` is in ntcore's local clock (us), 0 for now.
pub fn set_raw(publisher: Handle, time: i64, value: &[u8]) -> bool {
    // SAFETY: ntcore copies the bytes.
    unsafe { NT_SetRaw(publisher, time, value.as_ptr(), value.len()) != 0 }
}

/// Calls `f` with every value received since the last call, oldest first.
pub fn read_double_arrays(subscriber: Handle, mut f: impl FnMut(&[f64])) {
    let mut len = 0;
    // SAFETY: the array and its values come from ntcore, and are only used before it is freed.
    unsafe {
        let queue = NT_ReadQueueDoubleArray(subscriber, &mut len);
        for item in c_slice(queue, len) {
            f(c_slice(item.value, item.len));
        }
        if !queue.is_null() {
            NT_FreeQueueDoubleArray(queue, len);
        }
    }
}

/// Every value since the last call as (server time in us, bytes).
pub fn read_raw(subscriber: Handle) -> Vec<(i64, Vec<u8>)> {
    let mut len = 0;
    // SAFETY: as in read_double_arrays.
    unsafe {
        let queue = NT_ReadQueueRaw(subscriber, &mut len);
        let out = c_slice(queue, len)
            .iter()
            .map(|v| (v.server_time, c_slice(v.value, v.len).to_vec()))
            .collect();
        if !queue.is_null() {
            NT_FreeQueueRaw(queue, len);
        }
        out
    }
}

/// Any numeric type, converted. 0 if there is no value.
pub fn get_number(entry: Handle) -> f64 {
    // SAFETY: a plain call.
    unsafe { NT_GetDouble(entry, 0.0) }
}

/// The newest value, if it has exactly `N` bytes.
pub fn get_raw<const N: usize>(subscriber: Handle) -> Option<[u8; N]> {
    let mut out = Timestamped {
        time: 0,
        server_time: 0,
        value: ptr::null_mut(),
        len: 0,
    };
    // SAFETY: ntcore allocates the value, which is only used before it is freed.
    unsafe {
        NT_GetAtomicRaw(subscriber, [].as_ptr(), 0, &mut out);
        let bytes = c_slice(out.value, out.len).try_into().ok();
        NT_DisposeTimestampedRaw(&mut out);
        bytes
    }
}

pub fn get_bool(entry: Handle) -> bool {
    // SAFETY: a plain call.
    unsafe { NT_GetBoolean(entry, 0) != 0 }
}

/// Empty if there is no value.
pub fn get_string(entry: Handle) -> String {
    let mut out = WpiString {
        str: ptr::null(),
        len: 0,
    };
    // SAFETY: ntcore allocates `out`, which is only used before it is freed.
    unsafe {
        NT_GetString(entry, Str::new("").ptr(), &mut out);
        let s = String::from_utf8_lossy(c_slice(out.str.cast(), out.len)).into_owned();
        WPI_FreeString(&out);
        s
    }
}

/// ntcore's local clock (us).
pub fn now() -> i64 {
    // SAFETY: a plain call.
    unsafe { NT_Now() }
}

/// CLOCK_MONOTONIC in seconds, the clock of the camera's frame timestamps.
#[cfg(unix)]
pub fn mono() -> f64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a live timespec. This clock always exists on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as f64 + t.tv_nsec as f64 * 1e-9
}

/// Seconds since the first call. Only Lodestar runs here, and it has no camera to agree with.
#[cfg(not(unix))]
pub fn mono() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64()
}

/// Windows ignores this byte unless an administrator allows it, and only cameras send poses.
#[cfg(not(unix))]
pub fn set_tos(_: &UdpSocket, _: u8) -> io::Result<()> {
    Ok(())
}

/// Sets the IPv4 type-of-service byte.
#[cfg(unix)]
pub fn set_tos(socket: &UdpSocket, tos: u8) -> io::Result<()> {
    let tos = c_int::from(tos);
    // SAFETY: the value points to a live int of the size given.
    let r = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_TOS,
            (&raw const tos).cast(),
            size_of::<c_int>() as libc::socklen_t,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// What the tests need to stand in for the robot.
#[cfg(test)]
pub mod testing {
    use super::*;

    const NT_BOOLEAN: c_int = 0x01;
    const NT_STRING: c_int = 0x04;
    const NT_INTEGER: c_int = 0x100;

    #[allow(non_snake_case)]
    unsafe extern "C" {
        fn NT_SetInteger(pubentry: Handle, time: i64, value: i64) -> NtBool;
        fn NT_SetBoolean(pubentry: Handle, time: i64, value: NtBool) -> NtBool;
        fn NT_SetString(pubentry: Handle, time: i64, value: *const WpiString) -> NtBool;
    }

    impl Instance {
        pub fn put_raw(&self, topic: &str, type_str: &str, v: &[u8]) {
            set_raw(
                self.publish(topic, NT_RAW, type_str, &PubSubOptions::DEFAULT),
                0,
                v,
            );
        }

        pub fn put_integer(&self, topic: &str, v: i64) {
            let p = self.publish(topic, NT_INTEGER, "int", &PubSubOptions::DEFAULT);
            // SAFETY: a plain call.
            unsafe { NT_SetInteger(p, 0, v) };
        }

        pub fn put_bool(&self, topic: &str, v: bool) {
            let p = self.publish(topic, NT_BOOLEAN, "boolean", &PubSubOptions::DEFAULT);
            // SAFETY: a plain call.
            unsafe { NT_SetBoolean(p, 0, v.into()) };
        }

        pub fn put_string(&self, topic: &str, v: &str) {
            let p = self.publish(topic, NT_STRING, "string", &PubSubOptions::DEFAULT);
            // SAFETY: ntcore copies the string.
            unsafe { NT_SetString(p, 0, Str::new(v).ptr()) };
        }
    }

    #[cfg(unix)]
    pub fn get_tos(socket: &UdpSocket) -> c_int {
        let (mut tos, mut len) = (0, size_of::<c_int>() as libc::socklen_t);
        // SAFETY: both pointers are live and `len` is the size of `tos`.
        unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_TOS,
                (&raw mut tos).cast(),
                &mut len,
            );
        }
        tos
    }
}
