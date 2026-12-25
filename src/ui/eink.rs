//! Kindle PW3 Hardware Integration:
//! - Native Lab126 LIPC virtual keyboard (com.lab126.keyboard open/close)
//! - Direct `/dev/fb0` MXCFB EPDC waveform refreshes (DU/GL16/GC16) with reaped `eips -f` fallback
//! - Background LIPC powerd/volumd lifecycle watchers (sleep/wake & USB unmount/mount)
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use crate::ffi::eink::{
    send_mxcfb_update, UPDATE_MODE_FULL, UPDATE_MODE_PARTIAL, WAVEFORM_MODE_GC16,
};
use crate::logic::{
    format_kindle_keyboard_open_arg, parse_lipc_lifecycle_event, should_dispatch_lifecycle_event,
    DeviceLifecycleEvent,
};
use crate::posix::spawn_detached_quiet;

pub const APP_ID: &str = "com.kanki.app";
static MXCFB_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);
static KEYBOARD_OPEN: AtomicBool = AtomicBool::new(false);

pub struct LipcWatcher {
    children: Vec<Child>,
}

impl LipcWatcher {
    pub fn stop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.children.clear();
    }
}

impl Drop for LipcWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start background `lipc-wait-event` watchers for Kindle sleep/screensaver (`powerd`)
/// and USB mass-storage export (`volumd`) when running on a Kindle device.
pub fn start_lifecycle_watchers<F>(suspended_flag: Arc<AtomicBool>, on_event: F) -> LipcWatcher
where
    F: Fn(DeviceLifecycleEvent) + Send + Sync + 'static,
{
    let mut children = Vec::new();
    if !Path::new("/usr/bin/lipc-wait-event").exists() {
        return LipcWatcher { children };
    }

    let callback: Arc<dyn Fn(DeviceLifecycleEvent) + Send + Sync> = Arc::new(on_event);
    let specs = [
        (
            "com.lab126.powerd",
            "goingToScreenSaver,suspending,outOfScreenSaver",
        ),
        ("com.lab126.volumd", "userstoreUnmounting,userstoreMounted"),
    ];

    for (source, events) in specs {
        match Command::new("/usr/bin/lipc-wait-event")
            .args(["-m", source, events])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let stdout = child.stdout.take();
                children.push(child);
                if let Some(out) = stdout {
                    let cb = Arc::clone(&callback);
                    let suspended = Arc::clone(&suspended_flag);
                    let src_name = source.to_string();
                    thread::spawn(move || {
                        crate::klog_info!("LIPC", "Listening for {} ({})", src_name, events);
                        let reader = BufReader::new(out);
                        for line in reader.lines().map_while(Result::ok) {
                            if let Some(ev) = parse_lipc_lifecycle_event(&line) {
                                if !should_dispatch_lifecycle_event(
                                    suspended.load(Ordering::Acquire),
                                    ev,
                                ) {
                                    continue;
                                }
                                crate::klog_info!(
                                    "LIPC",
                                    "Event from {}: {:?} ({})",
                                    src_name,
                                    ev,
                                    line.trim()
                                );
                                cb(ev);
                            }
                        }
                    });
                }
            }
            Err(e) => {
                crate::klog_warn!("LIPC", "Failed to spawn watcher for {}: {}", source, e);
            }
        }
    }

    LipcWatcher { children }
}

pub fn open_keyboard() {
    if !Path::new("/usr/bin/lipc-set-prop").exists() {
        return;
    }
    KEYBOARD_OPEN.store(true, Ordering::SeqCst);
    let arg = format_kindle_keyboard_open_arg(APP_ID);
    crate::klog_info!(
        "EINK",
        "Opening Kindle virtual keyboard via LIPC ({})...",
        arg
    );
    if let Err(e) = spawn_detached_quiet(
        "/usr/bin/lipc-set-prop",
        &["-s", "com.lab126.keyboard", "open", &arg],
    ) {
        KEYBOARD_OPEN.store(false, Ordering::SeqCst);
        crate::klog_warn!("EINK", "Failed to open virtual keyboard: {}", e);
    }
}

pub fn close_keyboard() {
    if !KEYBOARD_OPEN.swap(false, Ordering::SeqCst) {
        return;
    }
    if !Path::new("/usr/bin/lipc-set-prop").exists() {
        return;
    }
    crate::klog_info!("EINK", "Closing Kindle virtual keyboard via LIPC...");
    if let Err(e) = spawn_detached_quiet(
        "/usr/bin/lipc-set-prop",
        &["-s", "com.lab126.keyboard", "close", APP_ID],
    ) {
        crate::klog_warn!("EINK", "Failed to close virtual keyboard: {}", e);
    }
}

/// Trigger a targeted hardware EPDC waveform refresh for rectangle `(x, y, w, h)`
/// via direct `/dev/fb0` `MXCFB_SEND_UPDATE` (`DU` / `GL16` / `GC16`, partial or full).
/// Passing `w == 0 || h == 0` targets the full framebuffer. Returns `true` on success.
pub fn trigger_region_refresh(x: u32, y: u32, w: u32, h: u32, waveform: u32, full: bool) -> bool {
    let mode = if full {
        UPDATE_MODE_FULL
    } else {
        UPDATE_MODE_PARTIAL
    };
    send_mxcfb_update(x, y, w, h, waveform, mode)
}

/// Trigger true hardware GC16 full-screen waveform flash to clear e-ink ghosting.
/// Prefers direct `/dev/fb0` `MXCFB_SEND_UPDATE` (zero fork, zero log noise) with safe
/// reaped `/usr/sbin/eips -f` / `lipc-send-event` fallback when `/dev/fb0` is unavailable.
pub fn trigger_full_refresh() {
    if trigger_region_refresh(0, 0, 0, 0, WAVEFORM_MODE_GC16, true) {
        return;
    }
    if !MXCFB_FALLBACK_LOGGED.swap(true, Ordering::Relaxed) {
        crate::klog_info!(
            "EINK",
            "Direct /dev/fb0 mxcfb ioctl unavailable; using eips/lipc fallback."
        );
    }
    if Path::new("/usr/sbin/eips").exists() {
        crate::klog_info!(
            "EINK",
            "Triggering hardware GC16 full refresh via eips -f..."
        );
        if let Err(e) = spawn_detached_quiet("/usr/sbin/eips", &["-f", ""]) {
            crate::klog_warn!("EINK", "eips -f spawn failed: {}", e);
        }
        return;
    }
    if Path::new("/usr/bin/lipc-send-event").exists() {
        crate::klog_info!("EINK", "Fallback full refresh via lipc-send-event...");
        if let Err(e) = spawn_detached_quiet(
            "/usr/bin/lipc-send-event",
            &["com.lab126.pillow", "refreshScreen"],
        ) {
            crate::klog_warn!("EINK", "lipc-send-event refresh failed: {}", e);
        }
    }
}
