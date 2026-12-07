//! Kindle PW3 (i.MX6SL / Wario) `/dev/fb0` MXCFB E-Ink EPDC FFI bindings.
use std::sync::atomic::{AtomicU32, Ordering};

/// Direct Update (fast 1-bit B&W, non-flashing)
pub const WAVEFORM_MODE_DU: u32 = 0x01;
/// Grayscale Clear 16-level (high-fidelity anti-ghosting full flash)
pub const WAVEFORM_MODE_GC16: u32 = 0x02;
/// Grayscale Clear 16-level Fast
pub const WAVEFORM_MODE_GC16_FAST: u32 = 0x03;
/// Fast 1-bit animation mode
pub const WAVEFORM_MODE_A2: u32 = 0x04;
/// Grayscale Local 16-level (from-white high fidelity)
pub const WAVEFORM_MODE_GL16: u32 = 0x05;

pub const UPDATE_MODE_PARTIAL: u32 = 0x00;
pub const UPDATE_MODE_FULL: u32 = 0x01;

static UPDATE_MARKER: AtomicU32 = AtomicU32::new(1);

fn next_update_marker() -> u32 {
    loop {
        let cur = UPDATE_MARKER.fetch_add(1, Ordering::Relaxed);
        if cur != 0 {
            return cur;
        }
    }
}

#[cfg(unix)]
extern "C" {
    pub fn kanki_mxcfb_send_update(
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        waveform: u32,
        update_mode: u32,
        marker: u32,
    ) -> std::ffi::c_int;
}

/// Send a direct `/dev/fb0` `MXCFB_SEND_UPDATE` ioctl for rectangle `(x, y, w, h)`.
/// Passing `w == 0 || h == 0` targets the full framebuffer reported by `FBIOGET_VSCREENINFO`.
/// Returns `true` if the kernel EPDC accepted the update, or `false` if unavailable.
pub fn send_mxcfb_update(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    waveform: u32,
    update_mode: u32,
) -> bool {
    #[cfg(unix)]
    {
        let marker = next_update_marker();
        unsafe { kanki_mxcfb_send_update(x, y, w, h, waveform, update_mode, marker) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (x, y, w, h, waveform, update_mode);
        false
    }
}
