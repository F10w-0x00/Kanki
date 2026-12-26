//! Minimalist, power-loss-safe application configuration (config.ini) for Kanki.
//! Supports configurable `focus_timer_secs` (default 20s, 0 = disabled) and
//! `refresh_interval_cards` (default 20 cards, 0 = manual only) to keep E-Ink crisp.
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::i18n::UiLang;

pub const DEFAULT_FONT_SIZE_PX: u32 = 42;
pub const MIN_FONT_SIZE_PX: u32 = 28;
pub const MAX_FONT_SIZE_PX: u32 = 54;
pub const BUILTIN_FOCUS_TIMER_SECS: u32 = 20;
pub const DEFAULT_FOCUS_TIMER_SECS: u32 = BUILTIN_FOCUS_TIMER_SECS;
pub const MAX_FOCUS_TIMER_SECS: u32 = 120;
pub const DEFAULT_REFRESH_INTERVAL_CARDS: u32 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub config_path: PathBuf,
    pub collection_dir: String,
    pub hkey: String,
    pub sync_server: String,
    /// Redirected shard endpoint returned by AnkiWeb (analogous to Anki's `currentSyncUrl`).
    /// Kept separate from user's manual `sync_server` so clearing/changing server resets it cleanly.
    pub sync_endpoint_cache: String,
    pub font_size_px: u32,
    pub language: UiLang,
    pub font_sans_path: String,
    pub font_mono_path: String,
    pub font_cjk_path: String,
    /// Auto full GC16 anti-ghosting refresh cadence in reviewed cards (0 = manual only).
    pub refresh_interval_cards: u32,
    /// Card-front circular focus countdown duration in seconds (0 = disabled, max 120).
    pub focus_timer_secs: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontOverridePaths {
    pub sans_regular: Option<PathBuf>,
    pub sans_italic: Option<PathBuf>,
    pub sans_bold: Option<PathBuf>,
    pub mono_regular: Option<PathBuf>,
    pub mono_bold: Option<PathBuf>,
    pub cjk: Option<PathBuf>,
    pub extra_files: Vec<PathBuf>,
}

/// Stock Kindle OS CJK font directories checked as fallback when no private CJK font is configured.
pub const STOCK_KINDLE_CJK_DIRS: &[&str] =
    &["/var/local/font/mnt/zh-Hans_font", "/usr/java/lib/fonts"];

impl AppConfig {
    pub fn default_at(path: PathBuf) -> Self {
        Self {
            config_path: path,
            collection_dir: "/mnt/us/anki_data".to_string(),
            hkey: String::new(),
            sync_server: String::new(),
            sync_endpoint_cache: String::new(),
            font_size_px: DEFAULT_FONT_SIZE_PX,
            language: UiLang::En,
            font_sans_path: String::new(),
            font_mono_path: String::new(),
            font_cjk_path: String::new(),
            refresh_interval_cards: DEFAULT_REFRESH_INTERVAL_CARDS,
            focus_timer_secs: DEFAULT_FOCUS_TIMER_SECS,
        }
    }

    pub fn load() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let cwd = std::env::current_dir().unwrap_or_default();
        let path = resolve_config_path_with(
            exe_dir.as_deref(),
            Path::new("/mnt/us/extensions/kanki/config.ini"),
            &cwd,
        );
        Self::load_from_path(path)
    }

    pub fn load_from_path(path: PathBuf) -> Self {
        let mut config = Self::default_at(path.clone());
        if let Ok(content) = fs::read_to_string(&path) {
            config.parse_ini_str(&content);
            crate::klog_info!(
                "CONFIG",
                "Loaded {:?} (hkey_len={}, font_size_px={}, lang={}, refresh_interval_cards={}, focus_timer_secs={}, sync_endpoint_cache={:?})",
                path,
                config.hkey.len(),
                config.font_size_px,
                config.language.as_code(),
                config.refresh_interval_cards,
                config.focus_timer_secs,
                config.sync_endpoint_cache
            );
        } else {
            crate::klog_info!(
                "CONFIG",
                "Config {:?} not found; using safe defaults.",
                path
            );
        }
        config
    }

    pub fn parse_ini_str(&mut self, content: &str) {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with(';')
                || trimmed.starts_with('[')
            {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                match key {
                    "collection_dir" if !val.is_empty() => {
                        self.collection_dir = val.to_string();
                    }
                    "hkey" => {
                        self.hkey = val.to_string();
                    }
                    "sync_server" => {
                        self.sync_server = val.to_string();
                    }
                    "sync_endpoint_cache" => {
                        self.sync_endpoint_cache = val.to_string();
                    }
                    "font_size_px" => {
                        if let Ok(px) = val.parse::<u32>() {
                            self.font_size_px = clamp_font_size(px);
                        }
                    }
                    "language" => {
                        self.language = UiLang::from_code(val);
                    }
                    "font_sans_path" => {
                        self.font_sans_path = val.to_string();
                    }
                    "font_mono_path" => {
                        self.font_mono_path = val.to_string();
                    }
                    "font_cjk_path" => {
                        self.font_cjk_path = val.to_string();
                    }
                    "refresh_interval_cards" => {
                        if let Ok(n) = val.parse::<u32>() {
                            self.refresh_interval_cards = n;
                        }
                    }
                    "focus_timer_secs" => {
                        if let Ok(secs) = val.parse::<u32>() {
                            self.focus_timer_secs = clamp_focus_timer_secs(secs);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn effective_sync_server(&self) -> String {
        let cached = self.sync_endpoint_cache.trim();
        if !cached.is_empty() {
            cached.to_string()
        } else {
            self.sync_server.trim().to_string()
        }
    }

    pub fn set_custom_sync_server(&mut self, server: &str) {
        let clean = sanitize_ini_value(server);
        // Always clear any cached shard redirect on explicit Save Server (even when blank)
        // so the user has a reliable escape hatch from a stale/unreachable shard.
        self.sync_endpoint_cache.clear();
        self.sync_server = clean;
    }

    /// Clear cached redirected sync shard endpoint, returning `true` if one was present.
    pub fn clear_sync_endpoint_cache(&mut self) -> bool {
        if self.sync_endpoint_cache.is_empty() {
            false
        } else {
            self.sync_endpoint_cache.clear();
            true
        }
    }

    pub fn clear_sync_auth(&mut self) {
        self.hkey.clear();
        self.sync_endpoint_cache.clear();
    }

    pub fn set_font_size_px(&mut self, px: u32) {
        self.font_size_px = clamp_font_size(px);
    }

    pub fn set_focus_timer_secs(&mut self, secs: u32) {
        self.focus_timer_secs = clamp_focus_timer_secs(secs);
    }

    pub fn serialize_ini(&self) -> String {
        format!(
            "[General]\ncollection_dir={}\nhkey={}\nsync_server={}\nsync_endpoint_cache={}\nfont_size_px={}\nlanguage={}\nfont_sans_path={}\nfont_mono_path={}\nfont_cjk_path={}\nrefresh_interval_cards={}\nfocus_timer_secs={}\n",
            sanitize_ini_value(&self.collection_dir),
            sanitize_ini_value(&self.hkey),
            sanitize_ini_value(&self.sync_server),
            sanitize_ini_value(&self.sync_endpoint_cache),
            clamp_font_size(self.font_size_px),
            self.language.as_code(),
            sanitize_ini_value(&self.font_sans_path),
            sanitize_ini_value(&self.font_mono_path),
            sanitize_ini_value(&self.font_cjk_path),
            self.refresh_interval_cards,
            clamp_focus_timer_secs(self.focus_timer_secs)
        )
    }

    pub fn save(&self) -> Result<(), String> {
        let content = self.serialize_ini();
        if let Some(parent) = self.config_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create config dir {:?}: {}", parent, e))?;
            }
        }

        let tmp_path = {
            let mut os = self.config_path.as_os_str().to_os_string();
            os.push(".tmp");
            PathBuf::from(os)
        };
        {
            let mut file = fs::File::create(&tmp_path)
                .map_err(|e| format!("Failed to create temp config {:?}: {}", tmp_path, e))?;
            if let Err(e) = file
                .write_all(content.as_bytes())
                .and_then(|()| file.sync_all())
            {
                drop(file);
                let _ = fs::remove_file(&tmp_path);
                return Err(format!(
                    "Failed to write/fsync temp config {:?}: {}",
                    tmp_path, e
                ));
            }
        }

        if let Err(rename_err) = fs::rename(&tmp_path, &self.config_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Failed to atomically replace config {:?}: {}",
                self.config_path, rename_err
            ));
        }

        #[cfg(unix)]
        if let Some(parent) = self.config_path.parent() {
            let dir_path = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            if let Ok(dir) = fs::File::open(dir_path) {
                if let Err(e) = dir.sync_all() {
                    crate::klog_warn!(
                        "CONFIG",
                        "Parent dir fsync failed for {:?}: {}",
                        dir_path,
                        e
                    );
                }
            }
        }

        crate::klog_info!("CONFIG", "Saved {:?}", self.config_path);
        Ok(())
    }

    pub fn get_resolved_collection_paths(&self) -> (PathBuf, PathBuf, PathBuf) {
        let base_str = self.collection_dir.replace('\\', "/");
        let base = Path::new(&base_str);

        let col = base.join("collection.anki2");
        let media = base.join("collection.media");
        let media_db = base.join("collection.media.db2");

        if col.exists() {
            return (col, media, media_db);
        }

        #[cfg(windows)]
        if let Some(stripped) = base_str.strip_prefix("/mnt/us/") {
            let win_str = format!("D:/{}", stripped);
            let win_base = Path::new(&win_str);
            let win_col = win_base.join("collection.anki2");
            if win_col.exists() {
                return (
                    win_col,
                    win_base.join("collection.media"),
                    win_base.join("collection.media.db2"),
                );
            }
        }

        (col, media, media_db)
    }
}

/// Strip CR/LF/NUL control characters from INI values so untrusted server headers
/// (e.g. redirected sync `Location:` URLs) can never inject extra keys or sections.
pub fn sanitize_ini_value(val: &str) -> String {
    val.replace(['\r', '\n', '\0'], "").trim().to_string()
}

/// Verify the device RTC is at or after the Unix epoch (1970-01-01 UTC).
/// A Kindle booting after full battery drain can report a pre-1970 RTC, which
/// triggers `panic = "abort"` inside `anki/rslib`'s `TimestampSecs::now()`.
pub fn validate_system_clock(now: std::time::SystemTime) -> Result<u64, String> {
    now.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|e| {
            format!(
                "Device clock is before 1970-01-01 UTC ({}s behind Unix epoch); sync Kindle clock over Wi-Fi before opening Anki",
                e.duration().as_secs()
            )
        })
}

/// Resolve `config.ini` path with strict sibling precedence:
/// 1. Existing `<exe_dir>/config.ini`
/// 2. Existing device default (`/mnt/us/extensions/kanki/config.ini`)
/// 3. (Windows dev only) Existing `D:/extensions/kanki/config.ini`
/// 4. Existing `<cwd>/config.ini`
/// 5. Missing-file default: `<exe_dir>/config.ini` (falling back to `<cwd>/config.ini`)
pub fn resolve_config_path_with(
    exe_dir: Option<&Path>,
    device_default: &Path,
    cwd: &Path,
) -> PathBuf {
    let exe_default = exe_dir.map(|d| d.join("config.ini"));
    let mut candidates = Vec::new();
    if let Some(ref p) = exe_default {
        candidates.push(p.clone());
    }
    candidates.push(device_default.to_path_buf());
    #[cfg(windows)]
    candidates.push(PathBuf::from("D:/extensions/kanki/config.ini"));
    candidates.push(cwd.join("config.ini"));

    candidates
        .into_iter()
        .find(|p| p.exists())
        .or(exe_default)
        .unwrap_or_else(|| cwd.join("config.ini"))
}

/// Resolve the `views/` asset directory in strict priority order:
/// 1. `KANKI_VIEWS_DIR` env override (if it contains `card.html`)
/// 2. Sibling `<exe_dir>/views` (always beats hardcoded device path so parallel installs never clash)
/// 3. Device default `/mnt/us/extensions/kanki/views`
/// 4. `<cwd>/views` fallback
pub fn resolve_views_dir() -> PathBuf {
    let env_dir = std::env::var_os("KANKI_VIEWS_DIR").map(PathBuf::from);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().unwrap_or_default();
    resolve_views_dir_with(
        env_dir.as_deref(),
        exe_dir.as_deref(),
        Path::new("/mnt/us/extensions/kanki/views"),
        &cwd,
    )
}

pub fn resolve_views_dir_with(
    env_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    device_default: &Path,
    cwd: &Path,
) -> PathBuf {
    if let Some(dir) = env_dir {
        if dir.join("card.html").is_file() {
            return dir.to_path_buf();
        }
    }
    if let Some(dir) = exe_dir {
        let sibling = dir.join("views");
        if sibling.join("card.html").is_file() {
            return sibling;
        }
    }
    if device_default.join("card.html").is_file() {
        return device_default.to_path_buf();
    }
    cwd.join("views")
}

pub fn clamp_font_size(px: u32) -> u32 {
    px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX)
}

pub fn clamp_focus_timer_secs(secs: u32) -> u32 {
    secs.min(MAX_FOCUS_TIMER_SECS)
}

/// Convert a local filesystem path into a percent-encoded `file://` URI safe for WebKitGTK 1.0.
pub fn path_to_file_uri(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(normalized.len() + 16);
    for b in normalized.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                encoded.push(b as char);
            }
            _ => {
                encoded.push_str(&format!("%{:02X}", b));
            }
        }
    }
    if encoded.starts_with('/') {
        format!("file://{}", encoded)
    } else {
        format!("file:///{}", encoded)
    }
}

/// Read the embedded TrueType/OpenType family name (preferring NameID 16 over NameID 1)
/// using streaming header/table reads so large 15-25 MB CJK fonts never allocate whole-file buffers.
pub fn read_ttf_family_name(path: &Path) -> Option<String> {
    const MAX_SFNT_TABLES: usize = 128;
    const MAX_NAME_TABLE_BYTES: usize = 256 * 1024;

    let mut file = fs::File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    let sig = &header[0..4];
    if sig != b"\x00\x01\x00\x00" && sig != b"OTTO" {
        return None;
    }
    let num_tables = (u16::from_be_bytes([header[4], header[5]]) as usize).min(MAX_SFNT_TABLES);
    let mut records = vec![0u8; num_tables * 16];
    file.read_exact(&mut records).ok()?;

    let mut name_loc: Option<(u64, usize)> = None;
    for i in 0..num_tables {
        let off = i * 16;
        if &records[off..off + 4] == b"name" {
            let tbl_off = u32::from_be_bytes([
                records[off + 8],
                records[off + 9],
                records[off + 10],
                records[off + 11],
            ]) as u64;
            let tbl_len = u32::from_be_bytes([
                records[off + 12],
                records[off + 13],
                records[off + 14],
                records[off + 15],
            ]) as usize;
            if (6..=MAX_NAME_TABLE_BYTES).contains(&tbl_len) {
                name_loc = Some((tbl_off, tbl_len));
            }
            break;
        }
    }
    let (tbl_off, tbl_len) = name_loc?;
    file.seek(SeekFrom::Start(tbl_off)).ok()?;
    let mut tbl = vec![0u8; tbl_len];
    file.read_exact(&mut tbl).ok()?;

    let count = u16::from_be_bytes([tbl[2], tbl[3]]) as usize;
    let str_off = u16::from_be_bytes([tbl[4], tbl[5]]) as usize;

    let mut typo_fam: Option<(String, bool)> = None;
    let mut legacy_fam: Option<(String, bool)> = None;
    for i in 0..count {
        let rec = 6 + i * 12;
        if rec + 12 > tbl.len() {
            break;
        }
        let pid = u16::from_be_bytes([tbl[rec], tbl[rec + 1]]);
        let nid = u16::from_be_bytes([tbl[rec + 6], tbl[rec + 7]]);
        if nid != 1 && nid != 16 {
            continue;
        }
        let len = u16::from_be_bytes([tbl[rec + 8], tbl[rec + 9]]) as usize;
        let soff = u16::from_be_bytes([tbl[rec + 10], tbl[rec + 11]]) as usize;
        let start = match str_off.checked_add(soff) {
            Some(s) => s,
            None => continue,
        };
        let end = match start.checked_add(len) {
            Some(e) => e,
            None => continue,
        };
        let raw = match tbl.get(start..end) {
            Some(r) => r,
            None => continue,
        };
        let decoded = if pid == 0 || pid == 3 {
            let units: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            raw.iter().map(|&b| b as char).collect()
        };
        let trimmed = decoded.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        // Prefer Windows UTF-16BE (pid=3) over earlier Mac (pid=1) records to avoid CJK mojibake
        let is_win_utf16 = pid == 3;
        if nid == 16 {
            let replace = match &typo_fam {
                None => true,
                Some((_, prev_win)) => is_win_utf16 && !*prev_win,
            };
            if replace {
                typo_fam = Some((trimmed, is_win_utf16));
            }
        } else if nid == 1 {
            let replace = match &legacy_fam {
                None => true,
                Some((_, prev_win)) => is_win_utf16 && !*prev_win,
            };
            if replace {
                legacy_fam = Some((trimmed, is_win_utf16));
            }
        }
    }
    typo_fam.or(legacy_fam).map(|(name, _)| name)
}

fn is_fontconfig_font(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("ttf" | "otf" | "ttc")
    )
}

fn is_supported_user_font(path: &Path) -> bool {
    is_fontconfig_font(path)
        || matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("woff")
        )
}

fn set_slot_preferring_ttf(slot: &mut Option<PathBuf>, candidate: PathBuf) {
    match slot {
        None => *slot = Some(candidate),
        Some(existing) if !is_fontconfig_font(existing) && is_fontconfig_font(&candidate) => {
            *slot = Some(candidate);
        }
        _ => {}
    }
}

fn resolve_explicit_font(install_dir: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    let full = if candidate.is_absolute() {
        candidate
    } else {
        install_dir.join(candidate)
    };
    if full.is_file() {
        Some(full)
    } else {
        None
    }
}

/// Auto-discover private user fonts in `<install_dir>/user_fonts/` and apply optional
/// `config.ini` overrides (`font_sans_path`, `font_mono_path`, `font_cjk_path`).
pub fn resolve_font_overrides(install_dir: &Path, cfg: &AppConfig) -> FontOverridePaths {
    let mut out = FontOverridePaths::default();
    let user_dir = install_dir.join("user_fonts");
    if let Ok(entries) = fs::read_dir(&user_dir) {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && is_supported_user_font(p))
            .collect();
        files.sort();

        for path in files {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            if stem.contains("mono") {
                if stem.contains("bold") {
                    set_slot_preferring_ttf(&mut out.mono_bold, path);
                } else {
                    set_slot_preferring_ttf(&mut out.mono_regular, path);
                }
            } else if stem.contains("cjk")
                || stem.contains("ming")
                || stem.contains("song")
                || stem.contains("hei")
                || stem.contains("han")
                || stem.contains("kai")
                || stem.contains("fang")
                || stem.contains("serif")
            {
                set_slot_preferring_ttf(&mut out.cjk, path);
            } else if stem.contains("italic") || stem.contains("oblique") {
                set_slot_preferring_ttf(&mut out.sans_italic, path);
            } else if stem.contains("bold") {
                set_slot_preferring_ttf(&mut out.sans_bold, path);
            } else if out.sans_regular.is_none()
                || stem.contains("sans")
                || stem.contains("regular")
            {
                set_slot_preferring_ttf(&mut out.sans_regular, path);
            } else if is_fontconfig_font(&path) {
                out.extra_files.push(path);
            }
        }
    }

    if let Some(p) = resolve_explicit_font(install_dir, &cfg.font_sans_path) {
        out.sans_regular = Some(p);
    }
    if let Some(p) = resolve_explicit_font(install_dir, &cfg.font_mono_path) {
        out.mono_regular = Some(p);
    }
    if let Some(p) = resolve_explicit_font(install_dir, &cfg.font_cjk_path) {
        out.cjk = Some(p);
    }
    out
}

impl FontOverridePaths {
    pub fn all_fontconfig_files(&self) -> Vec<PathBuf> {
        // Native GTK2/Cairo chrome never uses italic; WebView still loads `sans_italic`
        // directly via `@font-face` in `build_webview_font_css()`.
        let mut files = Vec::new();
        for p in [
            &self.sans_regular,
            &self.sans_bold,
            &self.mono_regular,
            &self.mono_bold,
            &self.cjk,
        ]
        .into_iter()
        .flatten()
        {
            if is_fontconfig_font(p) && !files.contains(p) {
                files.push(p.clone());
            }
        }
        for p in &self.extra_files {
            if is_fontconfig_font(p) && !files.contains(p) {
                files.push(p.clone());
            }
        }
        files
    }

    pub fn build_webview_font_css(&self) -> String {
        let mut css = String::new();
        let mut push_face = |family: &str, weight: &str, style: &str, path: &Path| {
            let fmt = match path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("woff") => "woff",
                Some("otf") => "opentype",
                _ => "truetype",
            };
            css.push_str(&format!(
                "@font-face {{ font-family: '{}'; src: url('{}') format('{}'); font-weight: {}; font-style: {}; }}\n",
                family,
                path_to_file_uri(path),
                fmt,
                weight,
                style
            ));
        };

        if let Some(ref p) = self.sans_regular {
            push_face("Kanki User Sans", "normal", "normal", p);
        }
        if let Some(ref p) = self.sans_italic {
            push_face("Kanki User Sans", "normal", "italic", p);
        }
        if let Some(ref p) = self.sans_bold {
            push_face("Kanki User Sans", "bold", "normal", p);
        }
        if let Some(ref p) = self.mono_regular {
            push_face("Kanki User Mono", "normal", "normal", p);
        }
        if let Some(ref p) = self.mono_bold {
            push_face("Kanki User Mono", "bold", "normal", p);
        }
        if let Some(ref p) = self.cjk {
            push_face("Kanki User CJK", "normal", "normal", p);
        }
        css
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_safe_and_have_no_hardcoded_secret() {
        let cfg = AppConfig::default_at(PathBuf::from("test.ini"));
        assert_eq!(cfg.collection_dir, "/mnt/us/anki_data");
        assert!(cfg.hkey.is_empty());
        assert_eq!(cfg.font_size_px, 42);
        assert_eq!(cfg.language, UiLang::En);
        assert_eq!(cfg.refresh_interval_cards, DEFAULT_REFRESH_INTERVAL_CARDS);
        assert_eq!(cfg.focus_timer_secs, DEFAULT_FOCUS_TIMER_SECS);
        assert_eq!(BUILTIN_FOCUS_TIMER_SECS, 20);
    }

    #[test]
    fn focus_timer_secs_parses_zero_disabled_clamps_and_roundtrips() {
        let mut cfg = AppConfig::default_at(PathBuf::from("test_timer.ini"));
        assert_eq!(cfg.focus_timer_secs, 20);

        cfg.parse_ini_str("[General]\nfocus_timer_secs=0\n");
        assert_eq!(cfg.focus_timer_secs, 0, "0 must disable focus timer");

        cfg.parse_ini_str("[General]\nfocus_timer_secs=35\n");
        assert_eq!(cfg.focus_timer_secs, 35);

        cfg.parse_ini_str("[General]\nfocus_timer_secs=999\n");
        assert_eq!(cfg.focus_timer_secs, MAX_FOCUS_TIMER_SECS);

        cfg.parse_ini_str("[General]\nfocus_timer_secs=invalid\n");
        assert_eq!(cfg.focus_timer_secs, MAX_FOCUS_TIMER_SECS);

        cfg.set_focus_timer_secs(25);
        let ini = cfg.serialize_ini();
        assert!(ini.contains("focus_timer_secs=25\n"));
        let mut reloaded = AppConfig::default_at(PathBuf::from("test_timer.ini"));
        reloaded.parse_ini_str(&ini);
        assert_eq!(reloaded.focus_timer_secs, 25);
    }

    #[test]
    fn refresh_interval_cards_parses_zero_manual_default_and_roundtrips() {
        let mut cfg = AppConfig::default_at(PathBuf::from("test_refresh.ini"));
        assert_eq!(cfg.refresh_interval_cards, 20);

        cfg.parse_ini_str("[General]\nrefresh_interval_cards=0\n");
        assert_eq!(
            cfg.refresh_interval_cards, 0,
            "0 must enable manual-only mode"
        );

        cfg.parse_ini_str("[General]\nrefresh_interval_cards=15\n");
        assert_eq!(cfg.refresh_interval_cards, 15);

        // Malformed values must leave existing valid setting intact
        cfg.parse_ini_str("[General]\nrefresh_interval_cards=invalid\n");
        assert_eq!(cfg.refresh_interval_cards, 15);
        cfg.parse_ini_str("[General]\nrefresh_interval_cards=-5\n");
        assert_eq!(cfg.refresh_interval_cards, 15);

        let ini = cfg.serialize_ini();
        assert!(ini.contains("refresh_interval_cards=15\n"));
        let mut reloaded = AppConfig::default_at(PathBuf::from("test_refresh.ini"));
        reloaded.parse_ini_str(&ini);
        assert_eq!(reloaded.refresh_interval_cards, 15);
    }

    #[test]
    fn parse_clamps_bounds_and_handles_legacy_keys() {
        let mut cfg = AppConfig::default_at(PathBuf::from("test.ini"));
        cfg.parse_ini_str(
            "[General]\n\
             collection_dir=/mnt/us/anki_data\n\
             hkey=tok_abc123\n\
             sync_server=https://sync.example.com/\n\
             font_size_px=12\n\
             language=zh\n\
             math_engine=katex\n\
             scale=1.2\n",
        );
        assert_eq!(cfg.hkey, "tok_abc123");
        assert_eq!(cfg.sync_server, "https://sync.example.com/");
        assert_eq!(cfg.font_size_px, MIN_FONT_SIZE_PX);
        assert_eq!(cfg.language, UiLang::Zh);

        cfg.parse_ini_str("font_size_px=999\nlanguage=en\n");
        assert_eq!(cfg.font_size_px, MAX_FONT_SIZE_PX);
        assert_eq!(cfg.language, UiLang::En);
    }

    #[test]
    fn atomic_save_and_reload_roundtrip() {
        let dir = std::env::temp_dir().join(format!("kanki_cfg_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.ini");

        let mut cfg = AppConfig::default_at(path.clone());
        cfg.hkey = "my_token".to_string();
        cfg.sync_server = "https://anki.local".to_string();
        cfg.sync_endpoint_cache = "https://sync11.ankiweb.net/".to_string();
        cfg.set_font_size_px(46);
        cfg.language = UiLang::Zh;
        cfg.save().expect("save should succeed");

        let loaded = AppConfig::load_from_path(path);
        assert_eq!(loaded, cfg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_endpoint_cache_precedence_and_invalidation() {
        let mut cfg = AppConfig::default_at(PathBuf::from("test.ini"));
        assert_eq!(cfg.effective_sync_server(), "");

        cfg.sync_server = "https://custom.local/".to_string();
        assert_eq!(cfg.effective_sync_server(), "https://custom.local/");

        // Redirected shard cache takes precedence over manual server / default AnkiWeb
        cfg.sync_endpoint_cache = "https://sync11.ankiweb.net/".to_string();
        assert_eq!(cfg.effective_sync_server(), "https://sync11.ankiweb.net/");

        // Explicit Save Server always clears stale shard cache (even when re-saving the same server)
        cfg.set_custom_sync_server("https://custom.local/");
        assert!(cfg.sync_endpoint_cache.is_empty());
        assert_eq!(cfg.effective_sync_server(), "https://custom.local/");

        // Changing custom server also invalidates cached shard
        cfg.sync_endpoint_cache = "https://sync11.ankiweb.net/".to_string();
        cfg.set_custom_sync_server("https://other.local/");
        assert!(cfg.sync_endpoint_cache.is_empty());
        assert_eq!(cfg.effective_sync_server(), "https://other.local/");

        // Clearing auth clears both hkey and cached shard
        cfg.hkey = "tok_123".to_string();
        cfg.sync_endpoint_cache = "https://sync2.ankiweb.net/".to_string();
        cfg.clear_sync_auth();
        assert!(cfg.hkey.is_empty());
        assert!(cfg.sync_endpoint_cache.is_empty());
    }

    #[test]
    fn font_overrides_default_empty_when_user_fonts_absent() {
        let dir = std::env::temp_dir().join(format!("kanki_font_empty_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let cfg = AppConfig::default_at(dir.join("config.ini"));
        let overrides = resolve_font_overrides(&dir, &cfg);
        assert_eq!(overrides, FontOverridePaths::default());
        assert!(overrides.all_fontconfig_files().is_empty());
        assert!(overrides.build_webview_font_css().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn font_overrides_auto_discover_user_fonts_and_config_precedence() {
        let dir = std::env::temp_dir().join(format!("kanki_font_ovr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let udir = dir.join("user_fonts");
        fs::create_dir_all(&udir).unwrap();

        let sans_reg = udir.join("CustomSans-Regular.ttf");
        let sans_bold = udir.join("CustomSans-Bold.ttf");
        let sans_ital = udir.join("CustomSans-Italic.ttf");
        let mono_reg = udir.join("CustomMono-Regular.ttf");
        let mono_bold = udir.join("CustomMono-Bold.ttf");
        let cjk_font = udir.join("My CJK Ming.ttf");
        let explicit_sans = dir.join("ExplicitSans.ttf");
        for p in [
            &sans_reg,
            &sans_bold,
            &sans_ital,
            &mono_reg,
            &mono_bold,
            &cjk_font,
            &explicit_sans,
        ] {
            fs::write(p, b"dummy").unwrap();
        }

        let mut cfg = AppConfig::default_at(dir.join("config.ini"));
        let discovered = resolve_font_overrides(&dir, &cfg);
        assert_eq!(discovered.sans_regular.as_ref(), Some(&sans_reg));
        assert_eq!(discovered.sans_bold.as_ref(), Some(&sans_bold));
        assert_eq!(discovered.sans_italic.as_ref(), Some(&sans_ital));
        assert_eq!(discovered.mono_regular.as_ref(), Some(&mono_reg));
        assert_eq!(discovered.mono_bold.as_ref(), Some(&mono_bold));
        assert_eq!(discovered.cjk.as_ref(), Some(&cjk_font));

        let css = discovered.build_webview_font_css();
        assert!(css.contains("'Kanki User Sans'"));
        assert!(css.contains("font-style: italic;"));
        assert!(css.contains("'Kanki User Mono'"));
        assert!(css.contains("'Kanki User CJK'"));
        assert!(css.contains("My%20CJK%20Ming.ttf"));
        let fc_files = discovered.all_fontconfig_files();
        assert!(
            !fc_files.contains(&sans_ital),
            "unused italic face should be skipped from GTK2 Fontconfig registration"
        );
        assert!(fc_files.contains(&sans_reg));
        assert!(fc_files.contains(&mono_bold));

        // Explicit config.ini path takes precedence over user_fonts/ auto-discovery
        cfg.font_sans_path = "ExplicitSans.ttf".to_string();
        let overridden = resolve_font_overrides(&dir, &cfg);
        assert_eq!(overridden.sans_regular.as_ref(), Some(&explicit_sans));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_ibm_plex_ttf_family_name_parses_cleanly() {
        let plex = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("views/fonts/ibm-plex/IBMPlexSans-Regular.ttf");
        assert_eq!(
            read_ttf_family_name(&plex).as_deref(),
            Some("IBM Plex Sans")
        );
    }

    #[test]
    fn read_ttf_family_name_prefers_windows_utf16be_over_mac_record() {
        let dir = std::env::temp_dir().join(format!("kanki_ttf_pid3_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let font_path = dir.join("cjk_dual.ttf");

        let mac_bytes: &[u8] = &[0xCB, 0xCE, 0xCC, 0xE5];
        let win_bytes: Vec<u8> = "宋体".encode_utf16().flat_map(u16::to_be_bytes).collect();

        let str_off: u16 = 6 + 2 * 12;
        let mut name_tbl = Vec::new();
        name_tbl.extend_from_slice(&0u16.to_be_bytes()); // format
        name_tbl.extend_from_slice(&2u16.to_be_bytes()); // count
        name_tbl.extend_from_slice(&str_off.to_be_bytes());
        // Record 0: Mac (pid=1) sorted before Windows (pid=3)
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // pid=1
        name_tbl.extend_from_slice(&0u16.to_be_bytes()); // eid=0
        name_tbl.extend_from_slice(&0u16.to_be_bytes()); // lid=0
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // nid=1
        name_tbl.extend_from_slice(&(mac_bytes.len() as u16).to_be_bytes());
        name_tbl.extend_from_slice(&0u16.to_be_bytes());
        // Record 1: Windows UTF-16BE (pid=3)
        name_tbl.extend_from_slice(&3u16.to_be_bytes()); // pid=3
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // eid=1
        name_tbl.extend_from_slice(&0x0804u16.to_be_bytes()); // lid=zh-CN
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // nid=1
        name_tbl.extend_from_slice(&(win_bytes.len() as u16).to_be_bytes());
        name_tbl.extend_from_slice(&(mac_bytes.len() as u16).to_be_bytes());
        name_tbl.extend_from_slice(mac_bytes);
        name_tbl.extend_from_slice(&win_bytes);

        let mut sfnt = Vec::new();
        sfnt.extend_from_slice(b"\x00\x01\x00\x00");
        sfnt.extend_from_slice(&1u16.to_be_bytes());
        sfnt.extend_from_slice(&[0u8; 6]);
        sfnt.extend_from_slice(b"name");
        sfnt.extend_from_slice(&0u32.to_be_bytes());
        sfnt.extend_from_slice(&28u32.to_be_bytes());
        sfnt.extend_from_slice(&(name_tbl.len() as u32).to_be_bytes());
        sfnt.extend_from_slice(&name_tbl);

        fs::write(&font_path, &sfnt).unwrap();
        assert_eq!(read_ttf_family_name(&font_path).as_deref(), Some("宋体"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_views_dir_prioritizes_env_and_sibling_over_device_default() {
        let root = std::env::temp_dir().join(format!("kanki_views_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let env_views = root.join("env_views");
        let exe_dir = root.join("install_kanki");
        let exe_views = exe_dir.join("views");
        let device_views = root.join("device_views");
        let cwd = root.join("cwd");

        for d in [&env_views, &exe_views, &device_views] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("card.html"), b"<html></html>").unwrap();
        }

        // 1. KANKI_VIEWS_DIR wins when valid
        assert_eq!(
            resolve_views_dir_with(Some(&env_views), Some(&exe_dir), &device_views, &cwd),
            env_views
        );
        // 2. Sibling exe_dir/views beats hardcoded device_default
        assert_eq!(
            resolve_views_dir_with(None, Some(&exe_dir), &device_views, &cwd),
            exe_views
        );
        // 3. Falls back to device_default when exe_dir has no views/card.html
        let empty_exe = root.join("empty_exe");
        fs::create_dir_all(&empty_exe).unwrap();
        assert_eq!(
            resolve_views_dir_with(None, Some(&empty_exe), &device_views, &cwd),
            device_views
        );
        // 4. Falls back to cwd/views when nothing else matches
        let missing = root.join("nonexistent");
        assert_eq!(
            resolve_views_dir_with(None, Some(&empty_exe), &missing, &cwd),
            cwd.join("views")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn path_to_file_uri_encodes_spaces_hash_and_percent() {
        let p = Path::new("/mnt/us/extensions/kanki/my #1 100% deck/card.html");
        assert_eq!(
            path_to_file_uri(p),
            "file:///mnt/us/extensions/kanki/my%20%231%20100%25%20deck/card.html"
        );
    }

    #[test]
    fn serialize_ini_strips_cr_lf_injection() {
        let mut cfg = AppConfig::default_at(PathBuf::from("test_sanitize.ini"));
        cfg.collection_dir = "/mnt/us/anki_data\r\n[Evil]\n".to_string();
        cfg.hkey = "tok123\0\nfont_size_px=99".to_string();
        cfg.sync_server = "https://sync.example.com/\r\nhkey=hijacked".to_string();
        cfg.sync_endpoint_cache = "https://sync11.ankiweb.net/\r\ncollection_dir=/tmp".to_string();
        cfg.font_sans_path = "user_fonts/MySans.ttf\nlanguage=zh".to_string();

        let ini = cfg.serialize_ini();
        // Every non-empty line must be either [General] or one of the 11 legitimate keys
        let lines: Vec<&str> = ini.lines().collect();
        assert_eq!(
            lines.len(),
            12,
            "injected newlines must not create extra INI lines"
        );
        assert!(
            !ini.contains('\r'),
            "CR characters must be stripped from INI"
        );
        assert!(
            !ini.contains('\0'),
            "NUL characters must be stripped from INI"
        );
        assert_eq!(lines[0], "[General]");
        assert_eq!(lines[1], "collection_dir=/mnt/us/anki_data[Evil]");
        assert!(
            !lines.iter().any(|l| l.trim_start().starts_with("[Evil]")),
            "injected section header must never appear on its own INI line"
        );
        assert!(
            !lines.iter().any(|l| {
                l.starts_with("font_size_px=99")
                    || l.starts_with("hkey=hijacked")
                    || l.starts_with("collection_dir=/tmp")
                    || l.starts_with("language=zh")
            }),
            "injected keys must never appear as standalone INI lines"
        );

        let mut parsed = AppConfig::default_at(PathBuf::from("test_sanitize.ini"));
        parsed.parse_ini_str(&ini);
        assert_eq!(parsed.collection_dir, "/mnt/us/anki_data[Evil]");
        assert_eq!(parsed.hkey, "tok123font_size_px=99");
        assert_eq!(parsed.language, UiLang::En);
        assert_eq!(parsed.font_size_px, DEFAULT_FONT_SIZE_PX);
        assert_eq!(
            parsed.sync_endpoint_cache,
            "https://sync11.ankiweb.net/collection_dir=/tmp"
        );
    }

    #[test]
    fn resolve_config_path_defaults_to_exe_dir_when_missing() {
        let root = std::env::temp_dir().join(format!("kanki_cfg_res_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let exe_dir = root.join("kanki_install");
        let missing_device = root.join("missing_device").join("config.ini");
        let cwd = root.join("cwd");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        // Missing everywhere -> must default to exe_dir/config.ini (NOT hardcoded /mnt/us/...)
        assert_eq!(
            resolve_config_path_with(Some(&exe_dir), &missing_device, &cwd),
            exe_dir.join("config.ini")
        );

        // If exe_dir is absent, fall back to cwd/config.ini
        assert_eq!(
            resolve_config_path_with(None, &missing_device, &cwd),
            cwd.join("config.ini")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn save_atomic_failure_does_not_truncate_existing_or_leak_tmp() {
        let root = std::env::temp_dir().join(format!("kanki_cfg_atomic_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // 1. Target path is an existing directory -> rename MUST fail cleanly & remove .tmp
        let dir_target = root.join("config.ini");
        fs::create_dir_all(&dir_target).unwrap();
        let cfg = AppConfig::default_at(dir_target.clone());
        assert!(
            cfg.save().is_err(),
            "save must return Err when rename fails"
        );
        let tmp_path = root.join("config.ini.tmp");
        assert!(
            !tmp_path.exists(),
            "temp config file must be removed on failure"
        );

        // 2. On Unix, a read-only parent directory must return Err without truncating existing config.ini
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = root.join("readonly_dir");
            fs::create_dir_all(&ro_dir).unwrap();
            let ro_cfg_path = ro_dir.join("config.ini");
            let original = "[General]\nhkey=preserve_me\n";
            fs::write(&ro_cfg_path, original).unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

            let probe_path = ro_dir.join(".perm_probe");
            let dac_enforced = match fs::File::create(&probe_path) {
                Ok(_) => {
                    let _ = fs::remove_file(&probe_path);
                    false
                }
                Err(_) => true,
            };

            let mut ro_cfg = AppConfig::default_at(ro_cfg_path.clone());
            ro_cfg.hkey = "should_not_overwrite".to_string();
            let res = ro_cfg.save();

            // Restore permissions before asserting so cleanup always succeeds
            let _ = fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755));
            if dac_enforced {
                assert!(res.is_err(), "save in read-only dir must return Err");
                assert_eq!(fs::read_to_string(&ro_cfg_path).unwrap(), original);
            }
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_system_clock_rejects_pre_1970_and_accepts_epoch_or_later() {
        use std::time::{Duration, UNIX_EPOCH};

        if let Some(pre_epoch) = UNIX_EPOCH.checked_sub(Duration::from_secs(60)) {
            let err = validate_system_clock(pre_epoch)
                .expect_err("pre-1970 clock must return Err instead of panicking");
            assert!(err.contains("1970"));
        }
        assert_eq!(validate_system_clock(UNIX_EPOCH).unwrap(), 0);
        assert_eq!(
            validate_system_clock(UNIX_EPOCH + Duration::from_secs(1_700_000_000)).unwrap(),
            1_700_000_000
        );
    }

    #[test]
    fn save_server_with_blank_clears_redirected_endpoint_cache() {
        let mut cfg = AppConfig::default_at(PathBuf::from("test_fallback.ini"));
        cfg.sync_server = String::new();
        cfg.sync_endpoint_cache = "https://sync11.ankiweb.net/".to_string();
        assert_eq!(cfg.effective_sync_server(), "https://sync11.ankiweb.net/");

        // Explicitly tapping Save Server with blank input MUST clear the stale cached shard
        cfg.set_custom_sync_server("   ");
        assert!(cfg.sync_endpoint_cache.is_empty());
        assert!(cfg.effective_sync_server().is_empty());

        // Fallback helper clears non-empty cache and reports whether it changed
        cfg.sync_endpoint_cache = "https://sync12.ankiweb.net/".to_string();
        assert!(cfg.clear_sync_endpoint_cache());
        assert!(!cfg.clear_sync_endpoint_cache());
        assert!(cfg.sync_endpoint_cache.is_empty());
    }
}
