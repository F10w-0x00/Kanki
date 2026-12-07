//! Kindle PW3 Hardware Integration:
//! - Native Lab126 LIPC virtual keyboard (com.lab126.keyboard open/close)
//! - Hardware GC16 full-screen e-ink refresh (/usr/sbin/eips -f "" with safe fallback)
use std::path::Path;

use crate::posix::spawn_detached_quiet;

pub const APP_ID: &str = "com.kanki.app";

pub fn open_keyboard() {
    if !Path::new("/usr/bin/lipc-set-prop").exists() {
        return;
    }
    println!("[EINK] Opening Kindle virtual keyboard via LIPC...");
    let arg = format!("{}:abc:1", APP_ID);
    if let Err(e) = spawn_detached_quiet(
        "/usr/bin/lipc-set-prop",
        &["-s", "com.lab126.keyboard", "open", &arg],
    ) {
        eprintln!("[EINK] Warning: failed to open virtual keyboard: {}", e);
    }
}

pub fn close_keyboard() {
    if !Path::new("/usr/bin/lipc-set-prop").exists() {
        return;
    }
    println!("[EINK] Closing Kindle virtual keyboard via LIPC...");
    if let Err(e) = spawn_detached_quiet(
        "/usr/bin/lipc-set-prop",
        &["-s", "com.lab126.keyboard", "close", APP_ID],
    ) {
        eprintln!("[EINK] Warning: failed to close virtual keyboard: {}", e);
    }
}

/// Trigger true hardware GC16 full-screen waveform flash to clear e-ink ghosting.
pub fn trigger_full_refresh() {
    if Path::new("/usr/sbin/eips").exists() {
        println!("[EINK] Triggering hardware GC16 full refresh via eips -f...");
        if let Err(e) = spawn_detached_quiet("/usr/sbin/eips", &["-f", ""]) {
            eprintln!("[EINK] Warning: eips -f spawn failed: {}", e);
        }
        return;
    }
    if Path::new("/usr/bin/lipc-send-event").exists() {
        println!("[EINK] Fallback full refresh via lipc-send-event...");
        if let Err(e) = spawn_detached_quiet(
            "/usr/bin/lipc-send-event",
            &["com.lab126.pillow", "refreshScreen"],
        ) {
            eprintln!("[EINK] Warning: lipc-send-event refresh failed: {}", e);
        }
    }
}
