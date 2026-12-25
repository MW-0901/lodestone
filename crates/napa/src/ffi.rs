//! The C ABI of NAPA 0.5.1 (`napa_core.h`) and the only unsafe code in this crate.
//!
//! The source archive is pinned by hash in build.rs, so these declarations can't drift from the C.

use std::ffi::c_int;
use std::ptr::NonNull;

use crate::Detection;

#[repr(C)]
struct RawDetector {
    _opaque: [u8; 0],
}

/// `napa_params`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Params {
    pub min_tag_px: c_int,
    pub max_hamming: c_int,
    pub min_contrast: c_int,
    pub min_border_cells: c_int,
    pub sharpening_x100: c_int,
}

// `napa_detection` is written straight into `Detection`s.
const _: () = {
    assert!(size_of::<Detection>() == 80);
    assert!(std::mem::offset_of!(Detection, id) == 0);
    assert!(std::mem::offset_of!(Detection, hamming) == 4);
    assert!(std::mem::offset_of!(Detection, decision_margin) == 8);
    assert!(std::mem::offset_of!(Detection, corners) == 16);
};

unsafe extern "C" {
    fn napa_create() -> *mut RawDetector;
    fn napa_destroy(det: *mut RawDetector);
    fn napa_detect(
        det: *mut RawDetector,
        img: *const u8,
        width: c_int,
        height: c_int,
        stride: c_int,
        params: *const Params,
        out: *mut Detection,
        max_out: c_int,
    ) -> c_int;
}

/// An owned tag36h11 `napa_detector`.
#[derive(Debug)]
pub(crate) struct Handle(NonNull<RawDetector>);

// SAFETY: the C detector is plain heap memory with no thread-local or global state, so another
// thread may take it over. It isn't Sync: `detect` needs `&mut self`.
unsafe impl Send for Handle {}

impl Handle {
    pub fn new() -> Option<Self> {
        // SAFETY: takes no arguments; returns null when out of memory.
        NonNull::new(unsafe { napa_create() }).map(Self)
    }

    /// Returns the C status: the number of results written, or a negative error.
    ///
    /// Panics if `data` is shorter than the image it describes.
    pub fn detect(
        &mut self,
        data: &[u8],
        [width, height, stride]: [usize; 3],
        params: &Params,
        out: &mut [Detection],
    ) -> c_int {
        assert!(width > 0 && height > 0 && stride >= width);
        let len = stride
            .checked_mul(height - 1)
            .and_then(|n| n.checked_add(width));
        assert!(len.is_some_and(|n| n <= data.len()));
        let int = |n: usize| c_int::try_from(n).expect("image size fits a C int");
        // SAFETY: `self.0` is a live detector, borrowed mutably. The C reads rows of `width`
        // bytes, `stride` apart, which the asserts above keep inside `data`. It writes at most
        // `out.len()` results, and any bytes it writes are a valid `Detection`.
        unsafe {
            napa_detect(
                self.0.as_ptr(),
                data.as_ptr(),
                int(width),
                int(height),
                int(stride),
                params,
                out.as_mut_ptr(),
                int(out.len()),
            )
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: made by napa_create, owned by this value, and destroyed only here.
        unsafe { napa_destroy(self.0.as_ptr()) }
    }
}
