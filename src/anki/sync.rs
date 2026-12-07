//! Non-blocking Background Wi-Fi AnkiWeb / Custom-Server Sync Worker (DB-only, 0 media downloads).
//! Runs strictly on a spawned OS thread with an isolated single-thread tokio runtime so the
//! GTK2 main loop NEVER freezes during network operations.
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use anki::collection::CollectionBuilder;
use anki::error::{AnkiError, NetworkErrorKind, SyncErrorKind};
use anki::sync::collection::normal::SyncActionRequired;
use anki::sync::collection::protocol::{EmptyInput, SyncProtocol};
use anki::sync::http_client::HttpSyncClient;
use anki::sync::login::SyncAuth;
use anki::sync::request::IntoSyncRequest;

use crate::anki::{checkpoint_collection_wal, configure_sqlite_pragmas};
use crate::i18n::UiLang;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    Normal,
    FullDownload,
    FullUpload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    Success {
        message: String,
        new_endpoint: Option<String>,
    },
    FullSyncRequired {
        upload_ok: bool,
        download_ok: bool,
        server_message: String,
        new_endpoint: Option<String>,
    },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginOutcome {
    Success { hkey: String, sync_server: String },
    Error(String),
}

pub fn normalize_endpoint(endpoint: Option<&str>) -> Option<String> {
    let raw = endpoint?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut url = if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else {
        format!("https://{}", raw)
    };
    if !url.ends_with('/') {
        url.push('/');
    }
    Some(url)
}

/// Parse & validate endpoint URL matching official Anki's `TryFrom<SyncAuth>` (`.join("./")` guard
/// ensures `base.join("sync/")` inside `anki::sync` never panics or drops path segments).
pub fn parse_endpoint_url(endpoint: Option<&str>) -> Result<Option<reqwest::Url>, String> {
    let Some(url_str) = normalize_endpoint(endpoint) else {
        return Ok(None);
    };
    let parsed = reqwest::Url::parse(&url_str)
        .and_then(|u| u.join("./"))
        .map_err(|e| format!("同步服务器地址无效: {}", e))?;
    Ok(Some(parsed))
}

fn build_sync_client(total_timeout: Option<Duration>) -> Result<reqwest::Client, reqwest::Error> {
    // Matches official Anki rslib (`backend/mod.rs`): HTTP/1.1 avoids nginx HTTP/2 proxy streaming issues.
    let mut builder = reqwest::Client::builder()
        .http1_only()
        .connect_timeout(Duration::from_secs(30));
    if let Some(t) = total_timeout {
        builder = builder.timeout(t);
    }
    builder.build()
}

pub fn format_sync_error(lang: UiLang, action: &str, err: &AnkiError) -> String {
    match lang {
        UiLang::En => match err {
            AnkiError::NetworkError { source } => match source.kind {
                NetworkErrorKind::Offline => format!("{}: Network offline, check Kindle Wi-Fi", action),
                NetworkErrorKind::Timeout => format!("{}: Connection timed out, please retry", action),
                NetworkErrorKind::ProxyAuth => format!("{}: Proxy authentication failed", action),
                NetworkErrorKind::Other => format!("{}: Network error, see log for details", action),
            },
            AnkiError::SyncError { source } => match source.kind {
                SyncErrorKind::AuthFailed => format!("{}: Sign-in expired, sign in again in Settings", action),
                SyncErrorKind::ClockIncorrect => format!("{}: Device clock is off, please sync time", action),
                SyncErrorKind::ServerError => format!("{}: Server unavailable, try again later", action),
                SyncErrorKind::ClientTooOld => format!("{}: Sync protocol version too old", action),
                SyncErrorKind::UploadTooLarge => format!("{}: Collection exceeds server size limit", action),
                SyncErrorKind::Conflict => format!("{}: Cloud sync conflict, please retry", action),
                SyncErrorKind::DatabaseCheckRequired => format!("{}: Database integrity check required", action),
                SyncErrorKind::ServerMessage if !source.info.trim().is_empty() => {
                    let brief: String = source.info.trim().chars().take(52).collect();
                    format!("{}: {}", action, brief)
                }
                _ => format!("{}: Sync error, see log for details", action),
            },
            _ => format!("{}, see kanki.log", action),
        },
        UiLang::Zh => match err {
            AnkiError::NetworkError { source } => match source.kind {
                NetworkErrorKind::Offline => format!("{}：网络未连接，请检查 Kindle Wi-Fi", action),
                NetworkErrorKind::Timeout => format!("{}：网络连接超时，请重试", action),
                NetworkErrorKind::ProxyAuth => format!("{}：网络代理认证失败", action),
                NetworkErrorKind::Other => format!("{}：网络异常，请查看日志", action),
            },
            AnkiError::SyncError { source } => match source.kind {
                SyncErrorKind::AuthFailed => format!("{}：账号登录已失效，请在设置中重新登录", action),
                SyncErrorKind::ClockIncorrect => format!("{}：设备时间误差过大，请校准时钟", action),
                SyncErrorKind::ServerError => format!("{}：服务器暂时不可用，请稍后重试", action),
                SyncErrorKind::ClientTooOld => format!("{}：客户端同步协议版本过旧", action),
                SyncErrorKind::UploadTooLarge => format!("{}：集合体积超过服务器限制", action),
                SyncErrorKind::Conflict => format!("{}：云端同步冲突，请重试", action),
                SyncErrorKind::DatabaseCheckRequired => format!("{}：数据库校验异常，请检查集合", action),
                SyncErrorKind::ServerMessage if !source.info.trim().is_empty() => {
                    let brief: String = source.info.trim().chars().take(48).collect();
                    format!("{}：{}", action, brief)
                }
                _ => format!("{}：同步协议错误，请查看日志", action),
            },
            _ => format!("{}，请查看 kanki.log", action),
        },
    }
}

/// Spawn background login worker; exchanges username + password over HTTPS rustls for an hkey token.
pub fn spawn_login(
    username: String,
    password: String,
    sync_server: String,
    lang: UiLang,
) -> Receiver<LoginOutcome> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = run_login_blocking(username, password, sync_server, lang);
        let _ = tx.send(res);
    });
    rx
}

fn run_login_blocking(
    username: String,
    mut password: String,
    sync_server: String,
    lang: UiLang,
) -> LoginOutcome {
    let user = username.trim();
    let pass = password.trim().to_string();
    if user.is_empty() || pass.is_empty() {
        password.clear();
        return LoginOutcome::Error(lang.err_empty_credentials().to_string());
    }

    let endpoint_clean = normalize_endpoint(Some(&sync_server));

    let client = match build_sync_client(Some(Duration::from_secs(30))) {
        Ok(c) => c,
        Err(e) => {
            password.clear();
            eprintln!("[SYNC] ERROR login client build: {:?}", e);
            return LoginOutcome::Error(lang.err_http_client().to_string());
        }
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            password.clear();
            eprintln!("[SYNC] ERROR login runtime build: {:?}", e);
            return LoginOutcome::Error(lang.err_runtime().to_string());
        }
    };

    println!(
        "[SYNC] Background login started for user: {} (endpoint={})",
        user,
        endpoint_clean.as_deref().unwrap_or("https://sync.ankiweb.net/")
    );
    let login_res = rt.block_on(async {
        anki::sync::login::sync_login(user, &pass, endpoint_clean, client).await
    });
    password.clear();

    match login_res {
        Ok(auth) => {
            println!("[SYNC] Background login succeeded (hkey len={})", auth.hkey.len());
            LoginOutcome::Success {
                hkey: auth.hkey,
                sync_server: sync_server.trim().to_string(),
            }
        }
        Err(e) => {
            eprintln!("[SYNC] ERROR login failed: {:?}", e);
            LoginOutcome::Error(format_sync_error(lang, lang.action_login_failed(), &e))
        }
    }
}

pub(crate) fn sqlite_sidecar_path(col_path: &Path, suffix: &str) -> PathBuf {
    let mut os = col_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Unlink `<col_path>-wal` and `<col_path>-shm` if present (ignoring `NotFound`).
pub(crate) fn remove_wal_and_shm(col_path: &Path) -> Result<(), String> {
    for suffix in ["-wal", "-shm"] {
        let sidecar = sqlite_sidecar_path(col_path, suffix);
        match fs::remove_file(&sidecar) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "Failed to remove stale SQLite sidecar {:?}: {}",
                    sidecar, e
                ));
            }
        }
    }
    Ok(())
}

fn cleanup_temp_collection(tmp_path: &Path) {
    let _ = fs::remove_file(tmp_path);
    let _ = remove_wal_and_shm(tmp_path);
}

/// Verify a downloaded collection payload in a sibling temp file, mark `ls = mod`,
/// checkpoint & close cleanly, unlink stale target `-wal`/`-shm` sidecars, and
/// fsync-atomically replace `col_path` (works even when existing `col_path` is corrupt or absent).
pub fn install_downloaded_collection(col_path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = col_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create collection dir {:?}: {}", parent, e))?;
        }
    }

    let tmp_path = sqlite_sidecar_path(col_path, ".download.tmp");
    cleanup_temp_collection(&tmp_path);

    {
        let mut file = fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp download {:?}: {}", tmp_path, e))?;
        if let Err(e) = file.write_all(data).and_then(|()| file.sync_all()) {
            drop(file);
            cleanup_temp_collection(&tmp_path);
            return Err(format!(
                "Failed to write/fsync temp download {:?}: {}",
                tmp_path, e
            ));
        }
    }

    let verify_res = (|| -> Result<(), String> {
        let col = CollectionBuilder::new(&tmp_path)
            .set_check_integrity(true)
            .build()
            .map_err(|e| format!("Downloaded collection failed integrity check: {:?}", e))?;
        configure_sqlite_pragmas(&col)?;
        col.storage
            .db()
            .execute_batch("update col set ls=mod")
            .map_err(|e| format!("Failed to mark downloaded collection synced: {:?}", e))?;
        checkpoint_collection_wal(&col)?;
        col.close(None)
            .map_err(|e| format!("Failed to close verified temp collection: {:?}", e))?;
        Ok(())
    })();

    if let Err(e) = verify_res {
        cleanup_temp_collection(&tmp_path);
        return Err(e);
    }

    if let Err(e) = remove_wal_and_shm(&tmp_path) {
        cleanup_temp_collection(&tmp_path);
        return Err(e);
    }

    if let Err(e) = fs::OpenOptions::new()
        .write(true)
        .open(&tmp_path)
        .and_then(|f| f.sync_all())
    {
        cleanup_temp_collection(&tmp_path);
        return Err(format!(
            "Failed to fsync verified download {:?}: {}",
            tmp_path, e
        ));
    }

    if let Err(e) = remove_wal_and_shm(col_path) {
        cleanup_temp_collection(&tmp_path);
        return Err(e);
    }

    if let Err(e) = fs::rename(&tmp_path, col_path) {
        cleanup_temp_collection(&tmp_path);
        return Err(format!(
            "Failed to atomically install downloaded collection {:?}: {}",
            col_path, e
        ));
    }

    #[cfg(unix)]
    if let Some(parent) = col_path.parent() {
        let dir_path = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(dir) = fs::File::open(dir_path) {
            if let Err(e) = dir.sync_all() {
                eprintln!(
                    "[SYNC] Warning: parent dir fsync failed for {:?}: {}",
                    dir_path, e
                );
            }
        }
    }

    Ok(())
}

/// Spawn background DB-only sync worker (NEVER downloads media!).
/// Caller MUST close the main-thread Collection before spawning and reopen it upon receiving result.
pub fn spawn_collection_sync(
    col_path: PathBuf,
    media_dir: PathBuf,
    media_db: PathBuf,
    hkey: String,
    sync_server: String,
    mode: SyncMode,
    lang: UiLang,
) -> Receiver<SyncOutcome> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = run_sync_blocking(col_path, media_dir, media_db, hkey, sync_server, mode, lang);
        let _ = tx.send(res);
    });
    rx
}

fn run_sync_blocking(
    col_path: PathBuf,
    media_dir: PathBuf,
    media_db: PathBuf,
    hkey: String,
    sync_server: String,
    mode: SyncMode,
    lang: UiLang,
) -> SyncOutcome {
    if hkey.trim().is_empty() {
        return SyncOutcome::Error(lang.msg_login_required().to_string());
    }

    let endpoint_url = match parse_endpoint_url(Some(&sync_server)) {
        Ok(u) => u,
        Err(msg) => {
            eprintln!("[SYNC] ERROR invalid endpoint {:?}: {}", sync_server, msg);
            return SyncOutcome::Error(lang.err_invalid_server().to_string());
        }
    };
    let endpoint_label = endpoint_url
        .as_ref()
        .map(|u| u.as_str())
        .unwrap_or("https://sync.ankiweb.net/")
        .to_string();

    let auth = SyncAuth {
        hkey: hkey.trim().to_string(),
        endpoint: endpoint_url,
        io_timeout_secs: Some(60),
    };

    // No hard total timeout: IoMonitor enforces 60s stall timeout so large full syncs over slow Wi-Fi succeed.
    let client = match build_sync_client(None) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[SYNC] ERROR sync client build: {:?}", e);
            return SyncOutcome::Error(lang.err_http_client().to_string());
        }
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[SYNC] ERROR sync runtime build: {:?}", e);
            return SyncOutcome::Error(lang.err_runtime().to_string());
        }
    };

    // FullDownload bypasses opening local `col_path` so even a corrupt or missing local DB
    // can be recovered from cloud, and stale `-wal`/`-shm` sidecars are unlinked before swap.
    if mode == SyncMode::FullDownload {
        println!(
            "[SYNC] Starting full_download (cloud -> Kindle, corrupt-DB safe, endpoint={})...",
            endpoint_label
        );
        let req = match EmptyInput::default().try_into_sync_request() {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[SYNC] ERROR building download request: {:?}", e);
                return SyncOutcome::Error(format!("{}: {}", lang.action_download_failed(), e));
            }
        };
        let server = HttpSyncClient::new(auth, client);
        let download_res = rt.block_on(async { server.download(req).await });
        return match download_res {
            Ok(resp) => match install_downloaded_collection(&col_path, &resp.data) {
                Ok(()) => {
                    println!(
                        "[SYNC] full_download succeeded ({} bytes, endpoint={})",
                        resp.data.len(),
                        endpoint_label
                    );
                    SyncOutcome::Success {
                        message: lang.banner_download_done().to_string(),
                        new_endpoint: None,
                    }
                }
                Err(e) => {
                    eprintln!(
                        "[SYNC] ERROR installing full_download (endpoint={}): {}",
                        endpoint_label, e
                    );
                    SyncOutcome::Error(format!("{}: {}", lang.action_download_failed(), e))
                }
            },
            Err(http_err) => {
                let anki_err = AnkiError::from(http_err);
                eprintln!(
                    "[SYNC] ERROR full_download failed (endpoint={}): {:?}",
                    endpoint_label, anki_err
                );
                SyncOutcome::Error(format_sync_error(
                    lang,
                    lang.action_download_failed(),
                    &anki_err,
                ))
            }
        };
    }

    let mut builder = CollectionBuilder::new(&col_path);
    builder.set_media_paths(&media_dir, &media_db);
    let mut col = match builder.build() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[SYNC] ERROR open collection {:?}: {:?}", col_path, e);
            return SyncOutcome::Error(lang.err_open_db().to_string());
        }
    };
    if let Err(e) = configure_sqlite_pragmas(&col) {
        eprintln!("[SYNC] ERROR configure SQLite pragmas: {}", e);
        let _ = col.close(None);
        return SyncOutcome::Error(lang.err_open_db().to_string());
    }

    match mode {
        SyncMode::Normal => {
            println!(
                "[SYNC] Starting DB-only normal_sync (0 media downloads, endpoint={})...",
                endpoint_label
            );
            let res = rt.block_on(async { col.normal_sync(auth, client).await });
            let checkpoint_res = checkpoint_collection_wal(&col);
            if let Err(ref e) = checkpoint_res {
                eprintln!("[SYNC] ERROR WAL checkpoint after normal_sync: {}", e);
            }
            if let Err(e) = col.close(None) {
                eprintln!("[SYNC] ERROR closing collection after normal_sync: {:?}", e);
            }

            match res {
                Ok(out) => {
                    if let Err(cp_err) = checkpoint_res {
                        return SyncOutcome::Error(format!(
                            "{}: {}",
                            lang.action_sync_failed(),
                            cp_err
                        ));
                    }
                    println!(
                        "[SYNC] normal_sync done: required={:?} host_num={} new_endpoint={:?}",
                        out.required, out.host_number, out.new_endpoint
                    );
                    let new_endpoint = out.new_endpoint;
                    match out.required {
                        SyncActionRequired::NoChanges => SyncOutcome::Success {
                            message: lang.banner_sync_up_to_date().to_string(),
                            new_endpoint,
                        },
                        SyncActionRequired::NormalSyncRequired => SyncOutcome::Success {
                            message: lang.banner_sync_done().to_string(),
                            new_endpoint,
                        },
                        SyncActionRequired::FullSyncRequired {
                            upload_ok,
                            download_ok,
                        } => SyncOutcome::FullSyncRequired {
                            upload_ok,
                            download_ok,
                            server_message: out.server_message,
                            new_endpoint,
                        },
                    }
                }
                Err(e) => {
                    eprintln!(
                        "[SYNC] ERROR normal_sync failed (endpoint={}): {:?}",
                        endpoint_label, e
                    );
                    SyncOutcome::Error(format_sync_error(lang, lang.action_sync_failed(), &e))
                }
            }
        }
        SyncMode::FullDownload => {
            unreachable!("SyncMode::FullDownload is handled prior to opening local DB")
        }
        SyncMode::FullUpload => {
            println!(
                "[SYNC] Starting full_upload (Kindle -> cloud, endpoint={})...",
                endpoint_label
            );
            if let Err(cp_err) = checkpoint_collection_wal(&col) {
                eprintln!("[SYNC] ERROR pre-upload WAL checkpoint failed: {}", cp_err);
                if let Err(close_err) = col.close(None) {
                    eprintln!(
                        "[SYNC] ERROR closing collection after checkpoint failure: {:?}",
                        close_err
                    );
                }
                return SyncOutcome::Error(format!("{}: {}", lang.action_upload_failed(), cp_err));
            }
            let res = rt.block_on(async { col.full_upload(auth, client).await });
            match res {
                Ok(()) => {
                    println!("[SYNC] full_upload succeeded (endpoint={})", endpoint_label);
                    SyncOutcome::Success {
                        message: lang.banner_upload_done().to_string(),
                        new_endpoint: None,
                    }
                }
                Err(e) => {
                    eprintln!(
                        "[SYNC] ERROR full_upload failed (endpoint={}): {:?}",
                        endpoint_label, e
                    );
                    SyncOutcome::Error(format_sync_error(lang, lang.action_upload_failed(), &e))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_normalization_handles_empty_missing_scheme_and_trailing_slash() {
        assert_eq!(normalize_endpoint(None), None);
        assert_eq!(normalize_endpoint(Some("   ")), None);
        assert_eq!(
            normalize_endpoint(Some("sync.example.com")),
            Some("https://sync.example.com/".to_string())
        );
        assert_eq!(
            normalize_endpoint(Some("http://192.168.1.5:8080/")),
            Some("http://192.168.1.5:8080/".to_string())
        );
        assert_eq!(
            normalize_endpoint(Some("https://sync11.ankiweb.net")),
            Some("https://sync11.ankiweb.net/".to_string())
        );
    }

    #[test]
    fn parse_endpoint_preserves_subpath_and_joins_sync_cleanly() {
        let u = parse_endpoint_url(Some("http://192.168.1.5:8080/anki"))
            .unwrap()
            .unwrap();
        assert_eq!(u.as_str(), "http://192.168.1.5:8080/anki/");
        assert_eq!(
            u.join("sync/").unwrap().join("download").unwrap().as_str(),
            "http://192.168.1.5:8080/anki/sync/download"
        );
        assert!(parse_endpoint_url(Some("")).unwrap().is_none());
        assert!(parse_endpoint_url(Some("http://[::1")).is_err());
    }

    #[test]
    fn login_rejects_empty_credentials_off_main_thread() {
        let rx_en = spawn_login("".to_string(), "".to_string(), "".to_string(), UiLang::En);
        match rx_en.recv().unwrap() {
            LoginOutcome::Error(msg) => assert!(msg.contains("cannot be empty")),
            other => panic!("Expected English error, got {:?}", other),
        }
        let rx_zh = spawn_login("".to_string(), "".to_string(), "".to_string(), UiLang::Zh);
        match rx_zh.recv().unwrap() {
            LoginOutcome::Error(msg) => assert!(msg.contains("不能为空")),
            other => panic!("Expected Chinese error, got {:?}", other),
        }
    }

    #[test]
    fn full_download_replaces_corrupt_db_and_removes_stale_wal_shm() {
        let dir = std::env::temp_dir().join(format!("kanki_full_dl_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Build a clean valid SQLite collection and read its bytes as our simulated cloud payload
        let src_col = dir.join("cloud_source.anki2");
        {
            let mut col = CollectionBuilder::new(&src_col).build().unwrap();
            let deck = col.get_or_create_normal_deck("CloudDeck").unwrap();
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
            note.set_field(0, "Cloud Front").unwrap();
            note.set_field(1, "Cloud Back").unwrap();
            col.add_note(&mut note, deck.id).unwrap();
            checkpoint_collection_wal(&col).unwrap();
            col.close(None).unwrap();
        }
        let valid_bytes = fs::read(&src_col).unwrap();

        // 2. Plant a corrupt local DB + non-empty stale -wal and -shm sidecars
        let target_col = dir.join("collection.anki2");
        let target_wal = sqlite_sidecar_path(&target_col, "-wal");
        let target_shm = sqlite_sidecar_path(&target_col, "-shm");
        fs::write(&target_col, b"CORRUPT_LOCAL_SQLITE_BYTES").unwrap();
        fs::write(&target_wal, b"STALE_WAL_FRAMES_MUST_BE_UNLINKED").unwrap();
        fs::write(&target_shm, b"STALE_SHM_INDEX_MUST_BE_UNLINKED").unwrap();

        assert!(
            CollectionBuilder::new(&target_col).build().is_err(),
            "corrupt local DB must fail normal open"
        );

        // 3. Install downloaded payload -> must replace corrupt DB and unlink stale -wal/-shm
        install_downloaded_collection(&target_col, &valid_bytes).unwrap();
        assert!(!target_wal.exists(), "stale -wal sidecar must be removed");
        assert!(!target_shm.exists(), "stale -shm sidecar must be removed");
        assert!(
            !sqlite_sidecar_path(&target_col, ".download.tmp").exists(),
            "temp download file must be cleaned up"
        );

        // 4. Reopen target DB and assert quick_check == "ok" and note survived
        {
            let col = CollectionBuilder::new(&target_col).build().unwrap();
            let qc: String = col
                .storage
                .db()
                .pragma_query_value(None, "quick_check", |row| row.get(0))
                .unwrap();
            assert_eq!(qc, "ok");
            let note_count: i64 = col
                .storage
                .db()
                .query_row("SELECT count(*) FROM notes", [], |row| row.get(0))
                .unwrap();
            assert_eq!(note_count, 1);
            col.close(None).unwrap();
        }

        // 5. Rejecting a corrupt cloud payload must NOT overwrite the valid local DB
        assert!(install_downloaded_collection(&target_col, b"BROKEN_PAYLOAD").is_err());
        assert!(
            !sqlite_sidecar_path(&target_col, ".download.tmp").exists(),
            "failed temp download must be cleaned up"
        );
        {
            let col = CollectionBuilder::new(&target_col).build().unwrap();
            let qc: String = col
                .storage
                .db()
                .pragma_query_value(None, "quick_check", |row| row.get(0))
                .unwrap();
            assert_eq!(qc, "ok");
            col.close(None).unwrap();
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
