//! Structured, timestamped, size-capped logging with PII redaction and flash-safe rotation.
//!
//! - Live session logs stay in an in-memory 512 KiB ring + RAM file (`/tmp/kanki.log` on Unix),
//!   avoiding per-card eMMC flash writes on Kindle Paperwhite 3.
//! - Persistent logs flush atomically to `<KANKI_LOG_DIR>/kanki.log` (defaulting to
//!   `<exe_dir>/logs` or `/mnt/us/extensions/kanki/logs`) on `ERROR`, sleep/USB pause, and exit,
//!   rotating any prior session's `kanki.log` into `kanki.log.prev` (both capped at 512 KiB)
//!   so relaunching after a crash never destroys crash evidence.
use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum size in bytes for the active RAM ring, `/tmp/kanki.log`, `kanki.log`, and `kanki.log.prev`.
pub const MAX_LOG_BYTES: usize = 512 * 1024;
pub const DEFAULT_RAM_LOG_PATH: &str = "/tmp/kanki.log";
pub const DEFAULT_PERSISTENT_LOG_DIR: &str = "/mnt/us/extensions/kanki/logs";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
        }
    }

    pub fn from_env_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "error" | "err" => Self::Error,
            "warn" | "warning" => Self::Warn,
            "debug" | "trace" => Self::Debug,
            _ => Self::Info,
        }
    }
}

/// Format a `SystemTime` as a fixed-width UTC ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
/// Never panics even if a drained Kindle RTC reports a timestamp before `UNIX_EPOCH`.
pub fn format_utc_timestamp(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();

    let days = (total_secs / 86_400) as i64;
    let sec_of_day = total_secs % 86_400;
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;

    // Howard Hinnant's civil_from_days algorithm (exact Gregorian calendar conversion)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, minute, second, millis
    )
}

/// Mask an AnkiWeb email address or username so raw PII is never written to logs.
/// Examples:
/// - `"alice.smith@example.com"` -> `"a***@example.com"`
/// - `"a@b.co"` -> `"***@b.co"`
/// - `"local_user"` -> `"l***"`
pub fn redact_email(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect();
    if clean.is_empty() {
        return "<empty>".to_string();
    }
    if let Some((local, domain)) = clean.split_once('@') {
        let mut chars = local.chars();
        let masked_local = match (chars.next(), chars.next()) {
            (Some(first), Some(_)) => format!("{}***", first),
            _ => "***".to_string(),
        };
        let domain_clean = domain.trim();
        if domain_clean.is_empty() {
            masked_local
        } else {
            format!("{}@{}", masked_local, domain_clean)
        }
    } else {
        let mut chars = clean.chars();
        match (chars.next(), chars.next(), chars.next()) {
            (Some(first), Some(_), Some(_)) => format!("{}***", first),
            _ => "***".to_string(),
        }
    }
}

/// Format the canonical background-login start message using `redact_email()` so raw email PII
/// can never appear in logs.
pub fn format_login_start_message(user: &str, endpoint_label: &str) -> String {
    format!(
        "Background login started for account={} (endpoint={})",
        redact_email(user),
        endpoint_label
    )
}

/// Resolve the persistent log directory with deterministic precedence:
/// `KANKI_LOG_DIR` -> `<exe_dir>/logs` -> `/mnt/us/extensions/kanki/logs`.
pub fn resolve_persistent_log_dir_with(
    env_dir: Option<&str>,
    exe_dir: Option<&Path>,
    default_dir: &Path,
) -> PathBuf {
    if let Some(raw) = env_dir {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(dir) = exe_dir {
        if !dir.as_os_str().is_empty() {
            return dir.join("logs");
        }
    }
    default_dir.to_path_buf()
}

pub fn resolve_persistent_log_dir() -> PathBuf {
    let env_dir = std::env::var("KANKI_LOG_DIR").ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_persistent_log_dir_with(
        env_dir.as_deref(),
        exe_dir.as_deref(),
        Path::new(DEFAULT_PERSISTENT_LOG_DIR),
    )
}

/// Format a single structured log line (always ending in `\n`, collapsing embedded newlines).
pub fn format_log_line(now: SystemTime, level: LogLevel, tag: &str, msg: &str) -> String {
    let ts = format_utc_timestamp(now);
    let sanitized = msg.replace(['\r', '\n'], " ");
    format!("{} [{}] [{}] {}\n", ts, level.as_str(), tag, sanitized)
}

pub struct SessionLogger {
    max_level: LogLevel,
    max_bytes: usize,
    ring: VecDeque<u8>,
    ram_log_path: Option<PathBuf>,
    ram_log_file: Option<fs::File>,
    ram_written_bytes: usize,
    persistent_dir: Option<PathBuf>,
    has_rotated_session: bool,
    dirty: bool,
    mirror_stderr_level: Option<LogLevel>,
}

impl SessionLogger {
    pub fn new(
        max_level: LogLevel,
        max_bytes: usize,
        ram_log_path: Option<PathBuf>,
        persistent_dir: Option<PathBuf>,
        mirror_stderr: bool,
    ) -> Self {
        let cap = max_bytes.max(128);
        Self {
            max_level,
            max_bytes: cap,
            ring: VecDeque::with_capacity(cap.min(16 * 1024)),
            ram_log_path,
            ram_log_file: None,
            ram_written_bytes: 0,
            persistent_dir,
            has_rotated_session: false,
            dirty: false,
            mirror_stderr_level: if mirror_stderr {
                Some(LogLevel::Debug)
            } else {
                None
            },
        }
    }

    /// Cap which log levels mirror to `stderr` (keeping `/tmp/kanki_stdio.log` bounded on Kindle
    /// while still capturing every `ERROR` / panic line).
    pub fn with_stderr_level(mut self, level: Option<LogLevel>) -> Self {
        self.mirror_stderr_level = level;
        self
    }

    pub fn in_memory(max_level: LogLevel) -> Self {
        Self::new(max_level, MAX_LOG_BYTES, None, None, false)
    }

    pub fn set_max_level(&mut self, level: LogLevel) {
        self.max_level = level;
    }

    pub fn ring_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.ring.len());
        let (a, b) = self.ring.as_slices();
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        out
    }

    pub fn ring_len(&self) -> usize {
        self.ring.len()
    }

    fn push_line_bytes(&mut self, bytes: &[u8]) {
        let slice = if bytes.len() > self.max_bytes {
            // Keep the tail bytes of an oversized single line without breaking UTF-8 boundaries
            let mut start = bytes.len() - self.max_bytes;
            while start < bytes.len() && (bytes[start] & 0xC0) == 0x80 {
                start += 1;
            }
            &bytes[start..]
        } else {
            bytes
        };

        while self.ring.len() + slice.len() > self.max_bytes {
            // Drop oldest complete line so the ring stays cleanly line-aligned
            let mut dropped_newline = false;
            while let Some(b) = self.ring.pop_front() {
                if b == b'\n' {
                    dropped_newline = true;
                    break;
                }
            }
            if !dropped_newline {
                break;
            }
        }
        self.ring.extend(slice.iter().copied());
        self.dirty = true;
    }

    fn write_to_ram_log(&mut self, line_bytes: &[u8]) {
        let Some(ref path) = self.ram_log_path else {
            return;
        };
        if self.ram_written_bytes + line_bytes.len() <= self.max_bytes {
            if self.ram_log_file.is_none() {
                self.ram_log_file = OpenOptions::new().create(true).append(true).open(path).ok();
            }
            if let Some(ref mut f) = self.ram_log_file {
                if f.write_all(line_bytes).is_ok() {
                    self.ram_written_bytes += line_bytes.len();
                    return;
                }
            }
            self.ram_log_file = None;
        }
        // Rewrite RAM log cleanly from bounded ring when crossing `max_bytes`
        let snapshot = self.ring_bytes();
        self.ram_log_file = None;
        if let Ok(mut f) = fs::File::create(path) {
            if f.write_all(&snapshot).is_ok() {
                self.ram_written_bytes = snapshot.len();
                self.ram_log_file = Some(f);
            }
        }
    }

    pub fn log_at(&mut self, now: SystemTime, level: LogLevel, tag: &str, msg: &str) {
        if level > self.max_level {
            return;
        }
        let line = format_log_line(now, level, tag, msg);
        let bytes = line.as_bytes();
        self.push_line_bytes(bytes);
        self.write_to_ram_log(bytes);
        if self.mirror_stderr_level.is_some_and(|max| level <= max) {
            let _ = std::io::stderr().write_all(bytes);
        }
        if level == LogLevel::Error {
            let _ = self.flush_to_persistent();
        }
    }

    /// Flush the bounded in-memory session ring atomically to `<persistent_dir>/kanki.log`.
    /// On the first flush of a session, any pre-existing non-empty `kanki.log` is rotated into
    /// `kanki.log.prev` (truncated to `max_bytes` if needed) so prior crash logs are never wiped.
    pub fn flush_to_persistent(&mut self) -> Result<Option<PathBuf>, String> {
        if !self.dirty || self.ring.is_empty() {
            return Ok(None);
        }
        let Some(ref dir) = self.persistent_dir else {
            return Ok(None);
        };
        fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create log dir {:?}: {}", dir, e))?;

        let log_path = dir.join("kanki.log");
        let prev_path = dir.join("kanki.log.prev");

        if !self.has_rotated_session {
            let existing_len = fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
            if existing_len > 0 {
                let _ = fs::remove_file(&prev_path);
                if fs::rename(&log_path, &prev_path).is_err() {
                    if let Ok(existing) = fs::read(&log_path) {
                        let tail_start = existing.len().saturating_sub(self.max_bytes);
                        let _ = fs::write(&prev_path, &existing[tail_start..]);
                    }
                } else if (existing_len as usize) > self.max_bytes {
                    if let Ok(existing) = fs::read(&prev_path) {
                        let tail_start = existing.len().saturating_sub(self.max_bytes);
                        let _ = fs::write(&prev_path, &existing[tail_start..]);
                    }
                }
            }
            self.has_rotated_session = true;
        }

        let tmp_path = dir.join("kanki.log.tmp");
        let snapshot = self.ring_bytes();
        {
            let mut file = fs::File::create(&tmp_path)
                .map_err(|e| format!("Failed to create temp log {:?}: {}", tmp_path, e))?;
            if let Err(e) = file.write_all(&snapshot).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("Failed writing temp log {:?}: {}", tmp_path, e));
            }
        }
        if let Err(e) = fs::rename(&tmp_path, &log_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed renaming temp log to {:?}: {}", log_path, e));
        }
        self.dirty = false;
        Ok(Some(log_path))
    }
}

static GLOBAL_LOGGER: OnceLock<Mutex<SessionLogger>> = OnceLock::new();

fn global_logger() -> &'static Mutex<SessionLogger> {
    GLOBAL_LOGGER.get_or_init(|| Mutex::new(SessionLogger::in_memory(LogLevel::Info)))
}

/// Initialize the process-wide runtime logger (call once at app startup in `ui::run_application()`).
/// Resets the RAM log file (`/tmp/kanki.log` on Unix) for the new session while preserving any
/// previous persistent `kanki.log` until the first flush rotates it into `kanki.log.prev`.
pub fn init_runtime_logger() {
    let level = std::env::var("KANKI_LOG_LEVEL")
        .map(|v| LogLevel::from_env_str(&v))
        .unwrap_or(LogLevel::Info);
    let ram_path = if cfg!(unix) {
        let p = PathBuf::from(DEFAULT_RAM_LOG_PATH);
        let _ = fs::write(&p, b"");
        Some(p)
    } else {
        None
    };
    let persistent_dir = Some(resolve_persistent_log_dir());
    let stderr_level = match std::env::var("KANKI_STDERR_LOG").ok().as_deref() {
        Some("1" | "true" | "TRUE") => Some(LogLevel::Debug),
        _ => Some(LogLevel::Error),
    };
    let logger = SessionLogger::new(level, MAX_LOG_BYTES, ram_path, persistent_dir, false)
        .with_stderr_level(stderr_level);

    if let Err(rejected) = GLOBAL_LOGGER.set(Mutex::new(logger)) {
        if let (Ok(mut guard), Ok(new_logger)) = (global_logger().lock(), rejected.into_inner()) {
            *guard = new_logger;
        }
    }
}

pub fn log_fmt(level: LogLevel, tag: &str, args: fmt::Arguments<'_>) {
    let msg = fmt::format(args);
    if let Ok(mut guard) = global_logger().lock() {
        guard.log_at(SystemTime::now(), level, tag, &msg);
    }
}

pub fn error(tag: &str, args: fmt::Arguments<'_>) {
    log_fmt(LogLevel::Error, tag, args);
}

pub fn warn(tag: &str, args: fmt::Arguments<'_>) {
    log_fmt(LogLevel::Warn, tag, args);
}

pub fn info(tag: &str, args: fmt::Arguments<'_>) {
    log_fmt(LogLevel::Info, tag, args);
}

pub fn debug(tag: &str, args: fmt::Arguments<'_>) {
    log_fmt(LogLevel::Debug, tag, args);
}

pub fn flush_to_persistent() {
    if let Ok(mut guard) = global_logger().lock() {
        let _ = guard.flush_to_persistent();
    }
}

#[macro_export]
macro_rules! klog_error {
    ($tag:expr, $($arg:tt)+) => {
        $crate::log::error($tag, format_args!($($arg)+))
    };
}

#[macro_export]
macro_rules! klog_warn {
    ($tag:expr, $($arg:tt)+) => {
        $crate::log::warn($tag, format_args!($($arg)+))
    };
}

#[macro_export]
macro_rules! klog_info {
    ($tag:expr, $($arg:tt)+) => {
        $crate::log::info($tag, format_args!($($arg)+))
    };
}

#[macro_export]
macro_rules! klog_debug {
    ($tag:expr, $($arg:tt)+) => {
        $crate::log::debug($tag, format_args!($($arg)+))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn utc_timestamp_formats_epoch_leap_day_and_sub_epoch_safely() {
        assert_eq!(format_utc_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        // 2024-02-29T12:34:56.789Z (leap day: 19,782 days since 1970-01-01)
        let leap_secs = 19_782u64 * 86_400 + 12 * 3600 + 34 * 60 + 56;
        let leap_time = UNIX_EPOCH + Duration::from_secs(leap_secs) + Duration::from_millis(789);
        assert_eq!(format_utc_timestamp(leap_time), "2024-02-29T12:34:56.789Z");

        let line = format_log_line(leap_time, LogLevel::Warn, "SYNC", "line1\nline2\r");
        assert_eq!(
            line,
            "2024-02-29T12:34:56.789Z [WARN] [SYNC] line1 line2 \n"
        );
    }

    #[test]
    fn redact_email_masks_pii_and_login_log_contains_zero_raw_email() {
        assert_eq!(redact_email("alice.smith@example.com"), "a***@example.com");
        assert_eq!(
            redact_email("  bob@sub.domain.org\r\n"),
            "b***@sub.domain.org"
        );
        assert_eq!(redact_email("x@y.io"), "***@y.io");
        assert_eq!(redact_email("student_account"), "s***");
        assert_eq!(redact_email("ab"), "***");
        assert_eq!(redact_email("   "), "<empty>");

        let raw_email = "private.reader@university.edu";
        let login_msg = format_login_start_message(raw_email, "https://sync.ankiweb.net/");
        assert!(!login_msg.contains(raw_email));
        assert!(!login_msg.contains("private.reader"));
        assert!(login_msg.contains("p***@university.edu"));
    }

    #[test]
    fn level_filtering_drops_messages_above_configured_verbosity() {
        let mut logger = SessionLogger::in_memory(LogLevel::Warn);
        logger.log_at(UNIX_EPOCH, LogLevel::Error, "HOST", "err msg");
        logger.log_at(UNIX_EPOCH, LogLevel::Warn, "HOST", "warn msg");
        logger.log_at(UNIX_EPOCH, LogLevel::Info, "HOST", "info msg");
        logger.log_at(UNIX_EPOCH, LogLevel::Debug, "HOST", "debug msg");

        let text = String::from_utf8(logger.ring_bytes()).unwrap();
        assert!(text.contains("[ERROR] [HOST] err msg"));
        assert!(text.contains("[WARN] [HOST] warn msg"));
        assert!(!text.contains("info msg"));
        assert!(!text.contains("debug msg"));

        assert_eq!(LogLevel::from_env_str("DEBUG"), LogLevel::Debug);
        assert_eq!(LogLevel::from_env_str("warn"), LogLevel::Warn);
        assert_eq!(LogLevel::from_env_str("error"), LogLevel::Error);
        assert_eq!(LogLevel::from_env_str("unknown"), LogLevel::Info);
    }

    #[test]
    fn session_logger_enforces_512_kib_cap_and_rotates_to_prev_without_wiping_crash_logs() {
        let dir = std::env::temp_dir().join(format!("kanki_log_rot_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ram_path = dir.join("ram_kanki.log");
        let persist_dir = dir.join("logs");

        // Session 1: write > 600 KiB into the logger -> must cap both ring and RAM file <= 512 KiB
        let payload = "X".repeat(200);
        {
            let mut s1 = SessionLogger::new(
                LogLevel::Info,
                MAX_LOG_BYTES,
                Some(ram_path.clone()),
                Some(persist_dir.clone()),
                false,
            );
            for i in 0..3200u32 {
                s1.log_at(
                    UNIX_EPOCH + Duration::from_secs(u64::from(i)),
                    LogLevel::Info,
                    "PERF",
                    &format!("session1_entry_{:04} {}", i, payload),
                );
            }
            assert!(
                s1.ring_len() <= MAX_LOG_BYTES,
                "ring len {} exceeded 512 KiB",
                s1.ring_len()
            );
            assert!(
                fs::metadata(&ram_path).unwrap().len() as usize <= MAX_LOG_BYTES,
                "RAM log file exceeded 512 KiB"
            );
            let flushed = s1.flush_to_persistent().unwrap().unwrap();
            assert_eq!(flushed, persist_dir.join("kanki.log"));
            let disk_len = fs::metadata(&flushed).unwrap().len() as usize;
            assert!(disk_len > 0 && disk_len <= MAX_LOG_BYTES);
            let disk_text = fs::read_to_string(&flushed).unwrap();
            assert!(disk_text.contains("session1_entry_3199"));
            assert!(!disk_text.contains("session1_entry_0000"));
        }

        // Session 2: ERROR log auto-flushes and rotates Session 1's kanki.log -> kanki.log.prev
        {
            let mut s2 = SessionLogger::new(
                LogLevel::Info,
                MAX_LOG_BYTES,
                Some(ram_path.clone()),
                Some(persist_dir.clone()),
                false,
            );
            s2.log_at(
                UNIX_EPOCH + Duration::from_secs(9000),
                LogLevel::Error,
                "SYNC",
                "session2_fatal_sync_error",
            );
            let cur_log = fs::read_to_string(persist_dir.join("kanki.log")).unwrap();
            let prev_log = fs::read_to_string(persist_dir.join("kanki.log.prev")).unwrap();
            assert!(cur_log.contains("session2_fatal_sync_error"));
            assert!(
                prev_log.contains("session1_entry_3199"),
                "previous session log must be preserved in kanki.log.prev"
            );
            assert!(prev_log.len() <= MAX_LOG_BYTES);
            assert!(cur_log.len() <= MAX_LOG_BYTES);

            // Second flush in Session 2 must NOT clobber kanki.log.prev
            s2.log_at(
                UNIX_EPOCH + Duration::from_secs(9001),
                LogLevel::Info,
                "HOST",
                "session2_clean_shutdown",
            );
            s2.flush_to_persistent().unwrap();
            let cur_log2 = fs::read_to_string(persist_dir.join("kanki.log")).unwrap();
            let prev_log2 = fs::read_to_string(persist_dir.join("kanki.log.prev")).unwrap();
            assert!(cur_log2.contains("session2_clean_shutdown"));
            assert!(prev_log2.contains("session1_entry_3199"));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_persistent_log_dir_precedence() {
        let def = Path::new("/mnt/us/extensions/kanki/logs");
        assert_eq!(
            resolve_persistent_log_dir_with(
                Some("/mnt/us/extensions/kanki-dev/logs"),
                Some(Path::new("/mnt/us/extensions/kanki")),
                def,
            ),
            PathBuf::from("/mnt/us/extensions/kanki-dev/logs")
        );
        assert_eq!(
            resolve_persistent_log_dir_with(
                Some("   "),
                Some(Path::new("/mnt/us/extensions/kanki-dev")),
                def,
            ),
            PathBuf::from("/mnt/us/extensions/kanki-dev/logs")
        );
        assert_eq!(
            resolve_persistent_log_dir_with(None, None, def),
            PathBuf::from("/mnt/us/extensions/kanki/logs")
        );
    }
}
