//! Kindle PW3 Hardware Integration:
//! - Native Lab126 LIPC virtual keyboard (com.lab126.keyboard open/close)
//! - Hardware GC16 full-screen e-ink refresh (/usr/sbin/eips -f "" with safe fallback)
//! - Background LIPC powerd/volumd lifecycle watchers (sleep/wake & USB unmount/mount)
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;

use crate::logic::{parse_lipc_lifecycle_event, DeviceLifecycleEvent};
use crate::posix::spawn_detached_quiet;

pub const APP_ID: &str = "com.kanki.app";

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
pub fn start_lifecycle_watchers<F>(on_event: F) -> LipcWatcher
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
        (
            "com.lab126.volumd",
            "userstoreUnmounting,userstoreMounted",
        ),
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
                    let src_name = source.to_string();
                    thread::spawn(move || {
                        println!("[LIPC] Listening for {} ({})", src_name, events);
                        let reader = BufReader::new(out);
                        for line in reader.lines().map_while(Result::ok) {
                            if let Some(ev) = parse_lipc_lifecycle_event(&line) {
                                println!("[LIPC] Event from {}: {:?} ({})", src_name, ev, line.trim());
                                cb(ev);
                            }
                        }
                    });
                }
            }
            Err(e) => {
                eprintln!("[LIPC] Warning: failed to spawn watcher for {}: {}", source, e);
            }
        }
    }

    LipcWatcher { children }
}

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
