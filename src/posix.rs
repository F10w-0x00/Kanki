//! Thin POSIX process and signal helpers backed by `tools/kanki_posix.c` on Unix
//! (exact platform `<signal.h>` ABI with zero hand-rolled struct padding).
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};

#[cfg(unix)]
extern "C" {
    fn kanki_ignore_sigchld() -> std::ffi::c_int;
    fn kanki_signal_pipe_init() -> std::ffi::c_int;
    fn kanki_signal_pipe_drain(fd: std::ffi::c_int) -> std::ffi::c_int;
    fn kanki_signal_pipe_close();
}

#[cfg(all(test, unix))]
extern "C" {
    fn kanki_raise_signal(signo: std::ffi::c_int) -> std::ffi::c_int;
    fn kanki_mxcfb_send_update(
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        waveform: u32,
        update_mode: u32,
        marker: u32,
    ) -> std::ffi::c_int;
}

fn reaper_queue() -> &'static Mutex<Vec<Child>> {
    static QUEUE: OnceLock<Mutex<Vec<Child>>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Configure `SIGCHLD` to `SIG_IGN | SA_NOCLDWAIT` so fire-and-forget helper
/// processes (`eips`, `lipc-set-prop`, `lipc-send-event`) are auto-reaped by
/// the kernel and never linger as `<defunct>` zombies.
pub fn install_sigchld_auto_reap() -> Result<(), String> {
    #[cfg(unix)]
    {
        let rc = unsafe { kanki_ignore_sigchld() };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!(
                "sigaction(SIGCHLD, SIG_IGN|SA_NOCLDWAIT) failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    }
    #[cfg(not(unix))]
    {
        Ok(())
    }
}

/// Initialize the async-signal-safe self-pipe for `SIGTERM`/`SIGINT`/`SIGHUP`.
/// Returns the non-blocking read FD suitable for GLib `g_io_channel_unix_new`.
pub fn init_signal_pipe() -> Result<i32, String> {
    #[cfg(unix)]
    {
        let fd = unsafe { kanki_signal_pipe_init() };
        if fd >= 0 {
            Ok(fd)
        } else {
            Err(format!(
                "kanki_signal_pipe_init failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    }
    #[cfg(not(unix))]
    {
        Err("POSIX signal pipe is unavailable on non-Unix targets".to_string())
    }
}

/// Drain pending bytes from the signal self-pipe; returns last signal number (>0) or 0.
pub fn drain_signal_pipe(fd: i32) -> i32 {
    #[cfg(unix)]
    {
        unsafe { kanki_signal_pipe_drain(fd) }
    }
    #[cfg(not(unix))]
    {
        let _ = fd;
        0
    }
}

/// Restore default signal handlers and close both ends of the signal self-pipe.
pub fn close_signal_pipe() {
    #[cfg(unix)]
    unsafe {
        kanki_signal_pipe_close();
    }
}

/// Human-readable label for common POSIX termination signals.
pub fn signal_name(signo: i32) -> &'static str {
    match signo {
        1 => "SIGHUP",
        2 => "SIGINT",
        15 => "SIGTERM",
        _ => "SIGNAL",
    }
}

/// Non-blocking sweep of tracked helper children; returns count still running.
pub fn reap_finished_children() -> usize {
    let Ok(mut children) = reaper_queue().lock() else {
        return 0;
    };
    children.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    children.len()
}

/// Spawn a fire-and-forget external helper with stdin/stdout/stderr redirected
/// to `/dev/null` and track it in the non-blocking reaper queue.
pub fn spawn_detached_quiet(program: &str, args: &[&str]) -> std::io::Result<()> {
    reap_finished_children();
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Ok(mut children) = reaper_queue().lock() {
        if children.len() >= 32 {
            let mut oldest = children.remove(0);
            let _ = oldest.wait();
        }
        children.push(child);
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    use crate::anki::AnkiService;

    #[test]
    fn sigchld_auto_reap_and_quiet_spawn_leave_zero_zombies() {
        install_sigchld_auto_reap().expect("SIGCHLD auto-reap should install cleanly");
        for _ in 0..8 {
            spawn_detached_quiet("/bin/true", &[]).expect("spawning /bin/true should succeed");
        }
        let mut remaining = 1;
        for _ in 0..20 {
            remaining = reap_finished_children();
            if remaining == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(remaining, 0, "all spawned helper children must be reaped");
    }

    #[test]
    fn signal_pipe_catches_sigterm_and_sigint_and_checkpoints_db() {
        let fd = init_signal_pipe().expect("signal self-pipe should initialize");

        // Open a real file-backed Anki SQLite DB and mutate it so WAL frames exist.
        let dir = std::env::temp_dir().join(format!("kanki_sigpipe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let col_path = dir.join("collection.anki2");
        let media_dir = dir.join("collection.media");
        let media_db = dir.join("collection.media.db2");
        std::fs::create_dir_all(&media_dir).unwrap();

        let mut svc = AnkiService::new();
        svc.open_collection(&col_path, &media_dir, &media_db)
            .expect("open file-backed collection");
        {
            let col = svc.collection_mut().unwrap();
            let deck = col.get_or_create_normal_deck("SigTest").unwrap();
            let nts = col.get_all_notetypes().unwrap();
            let basic = nts
                .iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .cloned()
                .expect("basic notetype");
            let mut note = basic.new_note();
            note.set_field(0, "Q_sig".to_string()).unwrap();
            note.set_field(1, "A_sig".to_string()).unwrap();
            col.add_note(&mut note, deck.id).unwrap();
        }

        // Send SIGTERM and verify self-pipe captures it cleanly.
        assert_eq!(unsafe { kanki_raise_signal(15) }, 0);
        let sig_term = drain_signal_pipe(fd);
        assert_eq!(sig_term, 15);
        assert_eq!(signal_name(sig_term), "SIGTERM");

        // Send SIGINT and verify self-pipe captures it cleanly.
        assert_eq!(unsafe { kanki_raise_signal(2) }, 0);
        let sig_int = drain_signal_pipe(fd);
        assert_eq!(sig_int, 2);
        assert_eq!(signal_name(sig_int), "SIGINT");

        // Subsequent non-blocking drain must report 0 (no pending signal).
        assert_eq!(drain_signal_pipe(fd), 0);

        // Simulate clean signal shutdown: verified WAL checkpoint + close.
        svc.wal_checkpoint()
            .expect("WAL checkpoint on signal must succeed");
        svc.close_collection();
        assert!(!svc.is_open());

        let mut wal_os = col_path.as_os_str().to_os_string();
        wal_os.push("-wal");
        let wal_len = std::fs::metadata(PathBuf::from(wal_os))
            .map(|m| m.len())
            .unwrap_or(0);
        assert_eq!(
            wal_len, 0,
            "WAL must be 0 bytes after signal-driven shutdown"
        );

        close_signal_pipe();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mxcfb_send_update_links_and_returns_safely_on_non_epdc_host() {
        // On non-Kindle CI/dev hosts without an MXC EPDC framebuffer, the ioctl helper
        // must fail cleanly with -1 so `ui::eink::trigger_full_refresh` falls back safely.
        let rc = unsafe { kanki_mxcfb_send_update(0, 0, 1072, 1448, 2, 1, 1) };
        assert_eq!(rc, -1);
    }
}
