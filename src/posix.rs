//! Thin POSIX process and signal helpers backed by `tools/kanki_posix.c` on Unix
//! (exact platform `<signal.h>` ABI with zero hand-rolled struct padding).
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};

#[cfg(unix)]
extern "C" {
    fn kanki_ignore_sigchld() -> std::ffi::c_int;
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
            children.remove(0);
        }
        children.push(child);
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sigchld_auto_reap_and_quiet_spawn_leave_zero_zombies() {
        install_sigchld_auto_reap().expect("SIGCHLD auto-reap should install cleanly");
        for _ in 0..8 {
            spawn_detached_quiet("/bin/true", &[]).expect("spawning /bin/true should succeed");
        }
        // Poll briefly for all short-lived children to exit and be swept.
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
}
