//! Non-blocking Background Wi-Fi AnkiWeb / Custom-Server Sync Worker (DB-only, 0 media downloads).
//! Runs strictly on a spawned OS thread with an isolated single-thread tokio runtime so the
//! GTK2 main loop NEVER freezes during network operations.
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::fs;
use std::future::Future;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{compiler_fence, AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anki::collection::{Collection, CollectionBuilder};
use anki::error::{AnkiError, NetworkError, NetworkErrorKind, SyncError, SyncErrorKind};
use anki::storage::SchemaVersion;
use anki::sync::collection::normal::SyncActionRequired;
use anki::sync::collection::protocol::{EmptyInput, SyncProtocol};
use anki::sync::collection::upload::{check_upload_limit, UploadResponse};
use anki::sync::http_client::HttpSyncClient;
use anki::sync::login::{HostKeyRequest, SyncAuth};
use anki::sync::request::header_and_stream::SyncHeader;
use anki::sync::request::{IntoSyncRequest, MAXIMUM_SYNC_PAYLOAD_BYTES_UNCOMPRESSED};
use anki::sync::response::SyncResponse;
use anki::sync::version::SyncVersion;

use crate::anki::{checkpoint_collection_wal, configure_sqlite_pragmas};
use crate::config::sanitize_ini_value;
use crate::i18n::UiLang;

const MAX_REDIRECT_HOPS: usize = 3;
const HTTP_STATUS_PERMANENT_REDIRECT: u16 = 308;
/// Bounded streaming chunk size (64 KiB) for full-sync zstd download/upload so peak RAM
/// stays far below 2 MiB on 512 MB Kindle hardware regardless of collection size.
pub const SYNC_STREAM_BUF_BYTES: usize = 64 * 1024;
const ZSTD_UPLOAD_LEVEL: c_int = 1;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const MAX_UPLOAD_RESPONSE_BYTES: usize = 64 * 1024;

#[repr(C)]
struct ZstdInBuffer {
    src: *const c_void,
    size: usize,
    pos: usize,
}

#[repr(C)]
struct ZstdOutBuffer {
    dst: *mut c_void,
    size: usize,
    pos: usize,
}

enum ZstdCStream {}
enum ZstdDStream {}

extern "C" {
    fn ZSTD_createCStream() -> *mut ZstdCStream;
    fn ZSTD_initCStream(zcs: *mut ZstdCStream, compression_level: c_int) -> usize;
    fn ZSTD_compressStream(
        zcs: *mut ZstdCStream,
        output: *mut ZstdOutBuffer,
        input: *mut ZstdInBuffer,
    ) -> usize;
    fn ZSTD_endStream(zcs: *mut ZstdCStream, output: *mut ZstdOutBuffer) -> usize;
    fn ZSTD_freeCStream(zcs: *mut ZstdCStream) -> usize;

    fn ZSTD_createDStream() -> *mut ZstdDStream;
    fn ZSTD_initDStream(zds: *mut ZstdDStream) -> usize;
    fn ZSTD_decompressStream(
        zds: *mut ZstdDStream,
        output: *mut ZstdOutBuffer,
        input: *mut ZstdInBuffer,
    ) -> usize;
    fn ZSTD_freeDStream(zds: *mut ZstdDStream) -> usize;

    fn ZSTD_isError(code: usize) -> c_uint;
    fn ZSTD_getErrorName(code: usize) -> *const c_char;
}

fn zstd_error_message(code: usize) -> String {
    // SAFETY: `ZSTD_getErrorName` returns a static NUL-terminated ASCII string.
    unsafe {
        let ptr = ZSTD_getErrorName(code);
        if ptr.is_null() {
            format!("zstd error code {}", code)
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

struct ZstdStreamEncoder {
    ctx: *mut ZstdCStream,
    out_buf: Vec<u8>,
}

impl Drop for ZstdStreamEncoder {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            // SAFETY: `self.ctx` was created by `ZSTD_createCStream` and is freed once here.
            unsafe {
                ZSTD_freeCStream(self.ctx);
            }
            self.ctx = std::ptr::null_mut();
        }
    }
}

impl ZstdStreamEncoder {
    fn new(level: c_int) -> Result<Self, String> {
        // SAFETY: Allocates and initializes a fresh libzstd streaming compression context.
        let ctx = unsafe { ZSTD_createCStream() };
        if ctx.is_null() {
            return Err("ZSTD_createCStream returned null".to_string());
        }
        let enc = Self {
            ctx,
            out_buf: vec![0u8; SYNC_STREAM_BUF_BYTES],
        };
        let init_ret = unsafe { ZSTD_initCStream(enc.ctx, level) };
        if unsafe { ZSTD_isError(init_ret) } != 0 {
            return Err(format!(
                "ZSTD_initCStream failed: {}",
                zstd_error_message(init_ret)
            ));
        }
        Ok(enc)
    }

    fn compress_chunk<W: Write>(&mut self, input: &[u8], writer: &mut W) -> Result<(), String> {
        let mut in_buf = ZstdInBuffer {
            src: input.as_ptr() as *const c_void,
            size: input.len(),
            pos: 0,
        };
        while in_buf.pos < in_buf.size {
            let mut out = ZstdOutBuffer {
                dst: self.out_buf.as_mut_ptr() as *mut c_void,
                size: self.out_buf.len(),
                pos: 0,
            };
            // SAFETY: `in_buf` and `out` reference valid disjoint buffers for the duration of the call.
            let ret = unsafe { ZSTD_compressStream(self.ctx, &mut out, &mut in_buf) };
            if unsafe { ZSTD_isError(ret) } != 0 {
                return Err(format!(
                    "ZSTD_compressStream failed: {}",
                    zstd_error_message(ret)
                ));
            }
            if out.pos > 0 {
                writer
                    .write_all(&self.out_buf[..out.pos])
                    .map_err(|e| format!("Failed writing compressed chunk: {}", e))?;
            }
        }
        Ok(())
    }

    fn finish<W: Write>(&mut self, writer: &mut W) -> Result<(), String> {
        loop {
            let mut out = ZstdOutBuffer {
                dst: self.out_buf.as_mut_ptr() as *mut c_void,
                size: self.out_buf.len(),
                pos: 0,
            };
            // SAFETY: `self.ctx` is valid and `out` references `self.out_buf`.
            let ret = unsafe { ZSTD_endStream(self.ctx, &mut out) };
            if unsafe { ZSTD_isError(ret) } != 0 {
                return Err(format!(
                    "ZSTD_endStream failed: {}",
                    zstd_error_message(ret)
                ));
            }
            if out.pos > 0 {
                writer
                    .write_all(&self.out_buf[..out.pos])
                    .map_err(|e| format!("Failed writing final zstd frame bytes: {}", e))?;
            }
            if ret == 0 {
                break;
            }
        }
        Ok(())
    }
}

struct ZstdStreamDecoder {
    ctx: *mut ZstdDStream,
    out_buf: Vec<u8>,
    saw_input: bool,
    frame_finished: bool,
}

impl Drop for ZstdStreamDecoder {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            // SAFETY: `self.ctx` was created by `ZSTD_createDStream` and is freed once here.
            unsafe {
                ZSTD_freeDStream(self.ctx);
            }
            self.ctx = std::ptr::null_mut();
        }
    }
}

impl ZstdStreamDecoder {
    fn new() -> Result<Self, String> {
        // SAFETY: Allocates and initializes a fresh libzstd streaming decompression context.
        let ctx = unsafe { ZSTD_createDStream() };
        if ctx.is_null() {
            return Err("ZSTD_createDStream returned null".to_string());
        }
        let dec = Self {
            ctx,
            out_buf: vec![0u8; SYNC_STREAM_BUF_BYTES],
            saw_input: false,
            frame_finished: false,
        };
        let init_ret = unsafe { ZSTD_initDStream(dec.ctx) };
        if unsafe { ZSTD_isError(init_ret) } != 0 {
            return Err(format!(
                "ZSTD_initDStream failed: {}",
                zstd_error_message(init_ret)
            ));
        }
        Ok(dec)
    }

    fn decompress_chunk<W: Write>(&mut self, input: &[u8], writer: &mut W) -> Result<u64, String> {
        if input.is_empty() {
            return Ok(0);
        }
        self.saw_input = true;
        let mut written: u64 = 0;
        let mut in_buf = ZstdInBuffer {
            src: input.as_ptr() as *const c_void,
            size: input.len(),
            pos: 0,
        };
        loop {
            let mut out = ZstdOutBuffer {
                dst: self.out_buf.as_mut_ptr() as *mut c_void,
                size: self.out_buf.len(),
                pos: 0,
            };
            let prev_in_pos = in_buf.pos;
            // SAFETY: `in_buf` and `out` reference valid disjoint buffers for the duration of the call.
            let ret = unsafe { ZSTD_decompressStream(self.ctx, &mut out, &mut in_buf) };
            if unsafe { ZSTD_isError(ret) } != 0 {
                return Err(format!(
                    "ZSTD_decompressStream failed: {}",
                    zstd_error_message(ret)
                ));
            }
            if out.pos > 0 {
                writer
                    .write_all(&self.out_buf[..out.pos])
                    .map_err(|e| format!("Failed writing decompressed chunk: {}", e))?;
                written += out.pos as u64;
            }
            self.frame_finished = ret == 0;
            let made_progress = in_buf.pos > prev_in_pos || out.pos > 0;
            if in_buf.pos >= in_buf.size && (out.pos < out.size || ret == 0) {
                break;
            }
            if !made_progress {
                break;
            }
        }
        Ok(written)
    }

    fn finish(&self) -> Result<(), String> {
        if !self.saw_input || !self.frame_finished {
            return Err("Truncated or empty zstd stream".to_string());
        }
        Ok(())
    }
}

fn zstd_compress_slice(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = ZstdStreamEncoder::new(ZSTD_UPLOAD_LEVEL)?;
    let mut out = Vec::with_capacity(input.len().min(SYNC_STREAM_BUF_BYTES) + 64);
    enc.compress_chunk(input, &mut out)?;
    enc.finish(&mut out)?;
    Ok(out)
}

fn zstd_decompress_slice(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut dec = ZstdStreamDecoder::new()?;
    let mut out = Vec::new();
    dec.decompress_chunk(input, &mut out)?;
    dec.finish()?;
    Ok(out)
}

/// Stream-compress `src` into `dst` using bounded `SYNC_STREAM_BUF_BYTES` chunks.
/// Returns `Ok(None)` if `cancel` is triggered mid-compression.
fn zstd_compress_file_to_file(
    src: &Path,
    dst: &Path,
    cancel: &AtomicBool,
) -> Result<Option<u64>, String> {
    let mut reader = fs::File::open(src)
        .map_err(|e| format!("Failed to open source collection {:?}: {}", src, e))?;
    let out_file = fs::File::create(dst)
        .map_err(|e| format!("Failed to create compressed temp file {:?}: {}", dst, e))?;
    let mut writer = BufWriter::with_capacity(SYNC_STREAM_BUF_BYTES, out_file);
    let mut enc = ZstdStreamEncoder::new(ZSTD_UPLOAD_LEVEL)?;
    let mut read_buf = vec![0u8; SYNC_STREAM_BUF_BYTES];

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let n = reader
            .read(&mut read_buf)
            .map_err(|e| format!("Failed reading collection {:?}: {}", src, e))?;
        if n == 0 {
            break;
        }
        enc.compress_chunk(&read_buf[..n], &mut writer)?;
    }

    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    enc.finish(&mut writer)?;
    writer
        .flush()
        .map_err(|e| format!("Failed flushing compressed upload temp {:?}: {}", dst, e))?;
    drop(writer);
    let compressed_len = fs::metadata(dst)
        .map_err(|e| format!("Failed reading compressed temp size {:?}: {}", dst, e))?
        .len();
    Ok(Some(compressed_len))
}

struct TempPathCleanup {
    path: PathBuf,
    also_wal_shm: bool,
    active: bool,
}

impl TempPathCleanup {
    fn new(path: PathBuf, also_wal_shm: bool) -> Self {
        Self {
            path,
            also_wal_shm,
            active: true,
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempPathCleanup {
    fn drop(&mut self) {
        if self.active {
            if self.also_wal_shm {
                cleanup_temp_collection(&self.path);
            } else {
                let _ = fs::remove_file(&self.path);
            }
        }
    }
}

fn sync_client_version_header() -> String {
    format!(
        "{},{},{}",
        anki::version::version(),
        anki::version::buildhash(),
        std::env::consts::OS
    )
}

fn generate_session_key() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let table = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut val = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    if val == 0 {
        val = 1;
    }
    let mut out = String::new();
    while val > 0 {
        let idx = (val % (table.len() as u64)) as usize;
        out.push(table[idx] as char);
        val /= table.len() as u64;
    }
    out
}

fn resolve_sync_method_url(
    endpoint: Option<&reqwest::Url>,
    method: &str,
) -> Result<reqwest::Url, AnkiError> {
    let base = match endpoint {
        Some(u) => u.clone(),
        None => {
            reqwest::Url::parse("https://sync.ankiweb.net/").map_err(|e| AnkiError::JsonError {
                info: e.to_string(),
            })?
        }
    };
    base.join("sync/")
        .and_then(|u| u.join(method))
        .map_err(|e| AnkiError::JsonError {
            info: e.to_string(),
        })
}

fn build_sync_header_json(hkey: &str, session_key: &str) -> Result<String, AnkiError> {
    let header = SyncHeader {
        sync_version: SyncVersion::latest(),
        sync_key: hkey.to_string(),
        client_ver: sync_client_version_header(),
        session_key: session_key.to_string(),
    };
    serde_json::to_string(&header).map_err(|e| AnkiError::JsonError {
        info: e.to_string(),
    })
}

fn extract_redirect_location(resp: &reqwest::Response) -> Option<reqwest::Url> {
    let raw = resp
        .headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()?;
    let loc = sanitize_ini_value(raw);
    parse_endpoint_url(Some(&loc)).ok().flatten()
}

/// Handle returned to the UI controller for tracking, cancelling, and cleanly joining
/// an in-flight background sync worker.
pub struct SyncWorkerHandle {
    pub rx: Receiver<SyncOutcome>,
    pub cancel: Arc<AtomicBool>,
    pub join: Option<JoinHandle<()>>,
}

/// Overwrite a `String`'s backing heap bytes with zeros using volatile writes + a `SeqCst`
/// compiler fence so optimizing compilers cannot elide clearing in-memory credentials.
pub fn zeroize_string(secret: &mut String) {
    // SAFETY: `as_bytes_mut()` provides exclusive mutable access to valid initialized
    // bytes owned by `secret`; writing 0u8 preserves valid UTF-8 before `clear()`.
    unsafe {
        let bytes = secret.as_bytes_mut();
        for b in bytes.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
    secret.clear();
}

struct SecretString(String);

impl SecretString {
    fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        zeroize_string(&mut self.0);
    }
}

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
    Cancelled,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginOutcome {
    Success {
        hkey: String,
        sync_server: String,
        new_endpoint: Option<String>,
    },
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
    parse_endpoint_url_localized(endpoint, UiLang::En)
}

/// Localized variant of `parse_endpoint_url()` returning an English or Chinese error message.
pub fn parse_endpoint_url_localized(
    endpoint: Option<&str>,
    lang: UiLang,
) -> Result<Option<reqwest::Url>, String> {
    let Some(url_str) = normalize_endpoint(endpoint) else {
        return Ok(None);
    };
    let parsed = reqwest::Url::parse(&url_str)
        .and_then(|u| u.join("./"))
        .map_err(|e| lang.err_invalid_server_detail(&e.to_string()))?;
    Ok(Some(parsed))
}

fn build_sync_client(total_timeout: Option<Duration>) -> Result<reqwest::Client, reqwest::Error> {
    // Matches official Anki rslib (`backend/mod.rs`): HTTP/1.1 avoids nginx HTTP/2 proxy streaming issues.
    // Disable automatic redirects so HTTP 308 shard redirects are captured, sanitized, cached, and replayed cleanly.
    // Apply per-read stall timeout (60s) so slow active uploads/downloads complete while dead sockets abort cleanly.
    let mut builder = reqwest::Client::builder()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60));
    if let Some(t) = total_timeout {
        builder = builder.timeout(t);
    }
    builder.build()
}

struct Cancellable<F> {
    fut: F,
    cancel: Arc<AtomicBool>,
    poll_sleep: Pin<Box<tokio::time::Sleep>>,
}

impl<F: Future> Future for Cancellable<F> {
    type Output = Result<F::Output, ()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: `fut` is structurally pinned and never moved out; `cancel` and `poll_sleep` are `Unpin`.
        let this = unsafe { self.get_unchecked_mut() };
        if this.cancel.load(Ordering::Relaxed) {
            return Poll::Ready(Err(()));
        }
        let fut = unsafe { Pin::new_unchecked(&mut this.fut) };
        if let Poll::Ready(val) = fut.poll(cx) {
            return Poll::Ready(Ok(val));
        }
        if this.poll_sleep.as_mut().poll(cx).is_ready() {
            if this.cancel.load(Ordering::Relaxed) {
                return Poll::Ready(Err(()));
            }
            let next = tokio::time::Instant::now() + Duration::from_millis(150);
            this.poll_sleep.as_mut().reset(next);
            let _ = this.poll_sleep.as_mut().poll(cx);
        }
        Poll::Pending
    }
}

/// Run an async sync future while watching `cancel` every 150ms (only while active;
/// zero `Send`/`'static` requirement so `&mut Collection` can be cleanly rolled back on cancel).
async fn run_cancellable<F: Future>(cancel: Arc<AtomicBool>, fut: F) -> Result<F::Output, ()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(());
    }
    Cancellable {
        fut,
        cancel,
        poll_sleep: Box::pin(tokio::time::sleep(Duration::from_millis(150))),
    }
    .await
}

async fn login_with_redirects(
    user: &str,
    pass: &str,
    initial_endpoint: Option<reqwest::Url>,
    client: reqwest::Client,
) -> Result<(String, Option<String>), AnkiError> {
    let mut endpoint = initial_endpoint;
    let mut redirected_to: Option<String> = None;

    for hop in 0..=MAX_REDIRECT_HOPS {
        let auth = SyncAuth {
            hkey: String::new(),
            endpoint: endpoint.clone(),
            io_timeout_secs: Some(30),
        };
        let server = HttpSyncClient::new(auth, client.clone());
        let req = HostKeyRequest {
            username: user.to_string(),
            password: pass.to_string(),
        }
        .try_into_sync_request()
        .map_err(|e| AnkiError::JsonError {
            info: e.to_string(),
        })?;
        match server.host_key(req).await {
            Ok(resp) => {
                let parsed = resp.json()?;
                return Ok((parsed.key, redirected_to));
            }
            Err(http_err)
                if http_err.code.as_u16() == HTTP_STATUS_PERMANENT_REDIRECT
                    && hop < MAX_REDIRECT_HOPS =>
            {
                let loc = sanitize_ini_value(&http_err.context);
                let next_url = parse_endpoint_url(Some(&loc))
                    .ok()
                    .flatten()
                    .ok_or_else(|| AnkiError::from(http_err))?;
                crate::klog_info!("SYNC", "Login followed 308 redirect -> {}", next_url);
                redirected_to = Some(next_url.to_string());
                endpoint = Some(next_url);
            }
            Err(http_err) => return Err(AnkiError::from(http_err)),
        }
    }

    Err(AnkiError::JsonError {
        info: "too many 308 redirects during login".to_string(),
    })
}

/// Stream `/sync/download` directly through libzstd into `tmp_path` on disk using bounded
/// `SYNC_STREAM_BUF_BYTES` buffers (zero full-DB `Vec<u8>` RAM allocation, zero 10 Hz progress loop).
async fn stream_download_to_file_with_redirects(
    auth: SyncAuth,
    client: reqwest::Client,
    tmp_path: &Path,
) -> Result<(u64, Option<String>), AnkiError> {
    let mut cur_auth = auth;
    let mut redirected_to: Option<String> = None;
    let session_key = generate_session_key();
    let stall_timeout = Duration::from_secs(cur_auth.io_timeout_secs.unwrap_or(60) as u64);

    let req_raw = EmptyInput::default()
        .try_into_sync_request()
        .map_err(|e| AnkiError::JsonError {
            info: e.to_string(),
        })?
        .data;
    let req_body = zstd_compress_slice(&req_raw).map_err(|info| AnkiError::SyncError {
        source: SyncError {
            info,
            kind: SyncErrorKind::Other,
        },
    })?;

    for hop in 0..=MAX_REDIRECT_HOPS {
        let url = resolve_sync_method_url(cur_auth.endpoint.as_ref(), "download")?;
        let header_json = build_sync_header_json(&cur_auth.hkey, &session_key)?;

        let send_fut = client
            .post(url)
            .header("anki-sync", header_json)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .header(reqwest::header::CONTENT_LENGTH, req_body.len().to_string())
            .body(req_body.clone())
            .send();

        let resp = match tokio::time::timeout(stall_timeout, send_fut).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return Err(AnkiError::from(e)),
            Err(_) => {
                return Err(AnkiError::NetworkError {
                    source: NetworkError {
                        info: "full_download response header timed out".to_string(),
                        kind: NetworkErrorKind::Timeout,
                    },
                });
            }
        };

        if resp.status().as_u16() == HTTP_STATUS_PERMANENT_REDIRECT {
            if hop < MAX_REDIRECT_HOPS {
                if let Some(next_url) = extract_redirect_location(&resp) {
                    crate::klog_info!("SYNC", "FullDownload followed 308 redirect -> {}", next_url);
                    redirected_to = Some(next_url.to_string());
                    cur_auth.endpoint = Some(next_url);
                    continue;
                }
            }
            return Err(AnkiError::JsonError {
                info: "invalid or excessive 308 redirects during full download".to_string(),
            });
        }

        let mut resp = resp.error_for_status().map_err(AnkiError::from)?;
        cleanup_temp_collection(tmp_path);
        let mut temp_guard = TempPathCleanup::new(tmp_path.to_path_buf(), true);

        let file = fs::File::create(tmp_path)?;
        let mut writer = BufWriter::with_capacity(SYNC_STREAM_BUF_BYTES, file);
        let mut decoder = ZstdStreamDecoder::new().map_err(|info| AnkiError::SyncError {
            source: SyncError {
                info,
                kind: SyncErrorKind::Other,
            },
        })?;
        let mut total_written: u64 = 0;

        loop {
            let chunk_opt = match tokio::time::timeout(stall_timeout, resp.chunk()).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => return Err(AnkiError::from(e)),
                Err(_) => {
                    return Err(AnkiError::NetworkError {
                        source: NetworkError {
                            info: "full_download stream stalled".to_string(),
                            kind: NetworkErrorKind::Timeout,
                        },
                    });
                }
            };
            let Some(chunk) = chunk_opt else {
                break;
            };
            total_written += decoder
                .decompress_chunk(&chunk, &mut writer)
                .map_err(|info| AnkiError::SyncError {
                    source: SyncError {
                        info,
                        kind: SyncErrorKind::Other,
                    },
                })?;
        }

        decoder.finish().map_err(|info| AnkiError::SyncError {
            source: SyncError {
                info,
                kind: SyncErrorKind::Other,
            },
        })?;
        writer.flush()?;
        let file = writer.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        temp_guard.disarm();

        return Ok((total_written, redirected_to));
    }

    Err(AnkiError::JsonError {
        info: "too many 308 redirects during full download".to_string(),
    })
}

/// Mirror `anki::collection::Collection::before_upload()` before closing as Schema V18
/// so `FullUpload` can execute with 308 redirect retries and cancellation cleanly.
pub(crate) fn prepare_collection_for_upload(col: &Collection) -> Result<(), String> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("System clock error before upload: {}", e))?
        .as_millis() as i64;
    let db = col.storage.db();
    let sql = format!(
        "BEGIN EXCLUSIVE; \
         DELETE FROM graves; \
         UPDATE notes SET usn = 0 WHERE usn = -1; \
         UPDATE cards SET usn = 0 WHERE usn = -1; \
         UPDATE revlog SET usn = 0 WHERE usn = -1; \
         UPDATE tags SET usn = 0 WHERE usn != 0; \
         UPDATE deck_config SET usn = 0 WHERE usn != 0; \
         UPDATE decks SET usn = 0 WHERE usn != 0; \
         UPDATE notetypes SET usn = 0 WHERE usn != 0; \
         UPDATE col SET usn = usn + 1, scm = {now}, ls = {now}; \
         COMMIT; \
         PRAGMA optimize;",
        now = now_ms
    );
    if let Err(e) = db.execute_batch(&sql) {
        if !db.is_autocommit() {
            let _ = db.execute_batch("ROLLBACK;");
        }
        return Err(format!("Failed to prepare collection for upload: {:?}", e));
    }
    Ok(())
}

/// Stream-compress `col_path` into a sibling temp file and stream `/sync/upload` directly from
/// disk via `tokio::fs::File` -> `reqwest::Body` (zero full-DB `Vec<u8>` RAM allocation).
async fn stream_upload_from_file_with_redirects(
    auth: SyncAuth,
    client: reqwest::Client,
    col_path: &Path,
    cancel: &AtomicBool,
) -> Result<Option<String>, AnkiError> {
    let mut cur_auth = auth;
    let mut redirected_to: Option<String> = None;
    let session_key = generate_session_key();
    let stall_timeout = Duration::from_secs(cur_auth.io_timeout_secs.unwrap_or(60) as u64);

    let uncompressed_len = fs::metadata(col_path)?.len();
    let initial_url = resolve_sync_method_url(cur_auth.endpoint.as_ref(), "upload")?;
    if initial_url.as_str().contains("ankiweb") {
        check_upload_limit(
            usize::try_from(uncompressed_len).unwrap_or(usize::MAX),
            *MAXIMUM_SYNC_PAYLOAD_BYTES_UNCOMPRESSED as usize,
        )?;
    }

    let zst_tmp_path = sqlite_sidecar_path(col_path, ".upload.zst.tmp");
    let _ = fs::remove_file(&zst_tmp_path);
    let _cleanup_guard = TempPathCleanup::new(zst_tmp_path.clone(), false);

    let compressed_len = match zstd_compress_file_to_file(col_path, &zst_tmp_path, cancel) {
        Ok(Some(len)) => len,
        Ok(None) => return Err(AnkiError::Interrupted),
        Err(info) => {
            return Err(AnkiError::SyncError {
                source: SyncError {
                    info,
                    kind: SyncErrorKind::Other,
                },
            });
        }
    };

    for hop in 0..=MAX_REDIRECT_HOPS {
        let url = resolve_sync_method_url(cur_auth.endpoint.as_ref(), "upload")?;
        if url.as_str().contains("ankiweb") {
            check_upload_limit(
                usize::try_from(uncompressed_len).unwrap_or(usize::MAX),
                *MAXIMUM_SYNC_PAYLOAD_BYTES_UNCOMPRESSED as usize,
            )?;
        }
        let header_json = build_sync_header_json(&cur_auth.hkey, &session_key)?;
        let async_file = tokio::fs::File::open(&zst_tmp_path).await?;

        let resp = client
            .post(url)
            .header("anki-sync", header_json)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .header(reqwest::header::CONTENT_LENGTH, compressed_len.to_string())
            .body(reqwest::Body::from(async_file))
            .send()
            .await
            .map_err(AnkiError::from)?;

        if resp.status().as_u16() == HTTP_STATUS_PERMANENT_REDIRECT {
            if hop < MAX_REDIRECT_HOPS {
                if let Some(next_url) = extract_redirect_location(&resp) {
                    crate::klog_info!("SYNC", "FullUpload followed 308 redirect -> {}", next_url);
                    redirected_to = Some(next_url.to_string());
                    cur_auth.endpoint = Some(next_url);
                    continue;
                }
            }
            return Err(AnkiError::JsonError {
                info: "invalid or excessive 308 redirects during full upload".to_string(),
            });
        }

        let mut resp = resp.error_for_status().map_err(AnkiError::from)?;
        let mut raw_reply = Vec::new();
        loop {
            let chunk_opt = match tokio::time::timeout(stall_timeout, resp.chunk()).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => return Err(AnkiError::from(e)),
                Err(_) => {
                    return Err(AnkiError::NetworkError {
                        source: NetworkError {
                            info: "full_upload reply timed out".to_string(),
                            kind: NetworkErrorKind::Timeout,
                        },
                    });
                }
            };
            let Some(chunk) = chunk_opt else {
                break;
            };
            let remaining = MAX_UPLOAD_RESPONSE_BYTES.saturating_sub(raw_reply.len());
            if remaining == 0 {
                break;
            }
            raw_reply.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        }

        let decoded_reply = if raw_reply.starts_with(&ZSTD_MAGIC) {
            zstd_decompress_slice(&raw_reply).map_err(|info| AnkiError::SyncError {
                source: SyncError {
                    info,
                    kind: SyncErrorKind::Other,
                },
            })?
        } else {
            raw_reply
        };

        match SyncResponse::<UploadResponse>::from_vec(decoded_reply).upload_response() {
            UploadResponse::Ok => return Ok(redirected_to),
            UploadResponse::Err(msg) => {
                return Err(AnkiError::SyncError {
                    source: SyncError {
                        info: msg,
                        kind: SyncErrorKind::ServerMessage,
                    },
                });
            }
        }
    }

    Err(AnkiError::JsonError {
        info: "too many 308 redirects during full upload".to_string(),
    })
}

pub fn format_sync_error(lang: UiLang, action: &str, err: &AnkiError) -> String {
    match lang {
        UiLang::En => match err {
            AnkiError::NetworkError { source } => match source.kind {
                NetworkErrorKind::Offline => {
                    format!("{}: Network offline, check Kindle Wi-Fi", action)
                }
                NetworkErrorKind::Timeout => {
                    format!("{}: Connection timed out, please retry", action)
                }
                NetworkErrorKind::ProxyAuth => format!("{}: Proxy authentication failed", action),
                NetworkErrorKind::Other => {
                    format!("{}: Network error, see log for details", action)
                }
            },
            AnkiError::SyncError { source } => match source.kind {
                SyncErrorKind::AuthFailed => {
                    format!("{}: Sign-in expired, sign in again in Settings", action)
                }
                SyncErrorKind::ClockIncorrect => {
                    format!("{}: Device clock is off, please sync time", action)
                }
                SyncErrorKind::ServerError => {
                    format!("{}: Server unavailable, try again later", action)
                }
                SyncErrorKind::ClientTooOld => format!("{}: Sync protocol version too old", action),
                SyncErrorKind::UploadTooLarge => {
                    format!("{}: Collection exceeds server size limit", action)
                }
                SyncErrorKind::Conflict => format!("{}: Cloud sync conflict, please retry", action),
                SyncErrorKind::DatabaseCheckRequired => {
                    format!("{}: Database integrity check required", action)
                }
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
                SyncErrorKind::AuthFailed => {
                    format!("{}：账号登录已失效，请在设置中重新登录", action)
                }
                SyncErrorKind::ClockIncorrect => {
                    format!("{}：设备时间误差过大，请校准时钟", action)
                }
                SyncErrorKind::ServerError => format!("{}：服务器暂时不可用，请稍后重试", action),
                SyncErrorKind::ClientTooOld => format!("{}：客户端同步协议版本过旧", action),
                SyncErrorKind::UploadTooLarge => format!("{}：集合体积超过服务器限制", action),
                SyncErrorKind::Conflict => format!("{}：云端同步冲突，请重试", action),
                SyncErrorKind::DatabaseCheckRequired => {
                    format!("{}：数据库校验异常，请检查集合", action)
                }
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
    spawn_login_with_notify(username, password, sync_server, lang, || {})
}

/// Spawn background login worker and invoke `on_done` right after pushing the result to the channel
/// so the GTK main loop can wake once via `g_idle_add` (0 Hz polling).
pub fn spawn_login_with_notify<F>(
    username: String,
    password: String,
    sync_server: String,
    lang: UiLang,
    on_done: F,
) -> Receiver<LoginOutcome>
where
    F: FnOnce() + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = run_login_blocking(username, password, sync_server, lang);
        let _ = tx.send(res);
        on_done();
    });
    rx
}

fn run_login_blocking(
    username: String,
    password: String,
    sync_server: String,
    lang: UiLang,
) -> LoginOutcome {
    let raw_password = SecretString(password);
    let user = username.trim();
    let pass = SecretString(raw_password.as_str().trim().to_string());
    drop(raw_password);

    if user.is_empty() || pass.as_str().is_empty() {
        return LoginOutcome::Error(lang.err_empty_credentials().to_string());
    }

    let endpoint_url = match parse_endpoint_url_localized(Some(&sync_server), lang) {
        Ok(u) => u,
        Err(msg) => {
            crate::klog_error!("SYNC", "Invalid login endpoint {:?}: {}", sync_server, msg);
            return LoginOutcome::Error(lang.err_invalid_server().to_string());
        }
    };
    let endpoint_label = endpoint_url
        .as_ref()
        .map(|u| u.as_str())
        .unwrap_or("https://sync.ankiweb.net/")
        .to_string();

    let client = match build_sync_client(Some(Duration::from_secs(30))) {
        Ok(c) => c,
        Err(e) => {
            crate::klog_error!("SYNC", "Login client build failed: {:?}", e);
            return LoginOutcome::Error(lang.err_http_client().to_string());
        }
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            crate::klog_error!("SYNC", "Login runtime build failed: {:?}", e);
            return LoginOutcome::Error(lang.err_runtime().to_string());
        }
    };

    let login_log = crate::log::format_login_start_message(user, &endpoint_label);
    crate::klog_info!("SYNC", "{}", login_log);
    let login_res = rt
        .block_on(async { login_with_redirects(user, pass.as_str(), endpoint_url, client).await });
    drop(pass);

    match login_res {
        Ok((hkey, new_endpoint)) => {
            crate::klog_info!(
                "SYNC",
                "Background login succeeded (hkey len={})",
                hkey.len()
            );
            LoginOutcome::Success {
                hkey,
                sync_server: sanitize_ini_value(&sync_server),
                new_endpoint,
            }
        }
        Err(e) => {
            crate::klog_error!("SYNC", "Login failed: {:?}", e);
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

/// Verify an already-written temp collection file (`tmp_path`), mark `ls = mod`, checkpoint & close
/// cleanly, unlink stale target `-wal`/`-shm` sidecars, and fsync-atomically replace `col_path`.
pub(crate) fn verify_and_install_temp_collection(
    col_path: &Path,
    tmp_path: &Path,
) -> Result<(), String> {
    let verify_res = (|| -> Result<(), String> {
        let mut builder = CollectionBuilder::new(tmp_path);
        builder.set_check_integrity(true);
        builder.set_tr(crate::anki::cached_rslib_i18n(UiLang::En));
        let col = builder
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
        cleanup_temp_collection(tmp_path);
        return Err(e);
    }

    if let Err(e) = remove_wal_and_shm(tmp_path) {
        cleanup_temp_collection(tmp_path);
        return Err(e);
    }

    if let Err(e) = fs::OpenOptions::new()
        .write(true)
        .open(tmp_path)
        .and_then(|f| f.sync_all())
    {
        cleanup_temp_collection(tmp_path);
        return Err(format!(
            "Failed to fsync verified download {:?}: {}",
            tmp_path, e
        ));
    }

    if let Err(e) = remove_wal_and_shm(col_path) {
        cleanup_temp_collection(tmp_path);
        return Err(e);
    }

    if let Err(e) = fs::rename(tmp_path, col_path) {
        cleanup_temp_collection(tmp_path);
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
                crate::klog_warn!("SYNC", "Parent dir fsync failed for {:?}: {}", dir_path, e);
            }
        }
    }

    Ok(())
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

    verify_and_install_temp_collection(col_path, &tmp_path)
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
) -> SyncWorkerHandle {
    spawn_collection_sync_with_notify(
        col_path,
        media_dir,
        media_db,
        hkey,
        sync_server,
        mode,
        lang,
        || {},
    )
}

/// Spawn background DB-only sync worker and invoke `on_done` immediately after sending the outcome
/// so the GTK main loop wakes once via `g_idle_add` instead of polling with a 120ms timer.
#[allow(clippy::too_many_arguments)]
pub fn spawn_collection_sync_with_notify<F>(
    col_path: PathBuf,
    media_dir: PathBuf,
    media_db: PathBuf,
    hkey: String,
    sync_server: String,
    mode: SyncMode,
    lang: UiLang,
    on_done: F,
) -> SyncWorkerHandle
where
    F: FnOnce() + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    let join = thread::spawn(move || {
        let res = run_sync_blocking(
            col_path,
            media_dir,
            media_db,
            hkey,
            sync_server,
            mode,
            lang,
            cancel_worker,
        );
        let _ = tx.send(res);
        on_done();
    });
    SyncWorkerHandle {
        rx,
        cancel,
        join: Some(join),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_sync_blocking(
    col_path: PathBuf,
    media_dir: PathBuf,
    media_db: PathBuf,
    hkey: String,
    sync_server: String,
    mode: SyncMode,
    lang: UiLang,
    cancel: Arc<AtomicBool>,
) -> SyncOutcome {
    if cancel.load(Ordering::Relaxed) {
        return SyncOutcome::Cancelled;
    }
    if hkey.trim().is_empty() {
        return SyncOutcome::Error(lang.msg_login_required().to_string());
    }

    let endpoint_url = match parse_endpoint_url_localized(Some(&sync_server), lang) {
        Ok(u) => u,
        Err(msg) => {
            crate::klog_error!("SYNC", "Invalid endpoint {:?}: {}", sync_server, msg);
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
            crate::klog_error!("SYNC", "Sync client build failed: {:?}", e);
            return SyncOutcome::Error(lang.err_http_client().to_string());
        }
    };

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            crate::klog_error!("SYNC", "Sync runtime build failed: {:?}", e);
            return SyncOutcome::Error(lang.err_runtime().to_string());
        }
    };

    // FullDownload bypasses opening local `col_path` so even a corrupt or missing local DB
    // can be recovered from cloud, streams straight to disk in 64 KiB chunks, follows 308 redirects,
    // and unlinks stale `-wal`/`-shm` before atomic swap.
    if mode == SyncMode::FullDownload {
        crate::klog_info!(
            "SYNC",
            "Starting streaming full_download (cloud -> Kindle, corrupt-DB safe, endpoint={})...",
            endpoint_label
        );
        if let Some(parent) = col_path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = fs::create_dir_all(parent) {
                    crate::klog_error!(
                        "SYNC",
                        "Creating collection dir {:?} failed: {}",
                        parent,
                        e
                    );
                    return SyncOutcome::Error(format!("{}: {}", lang.action_download_failed(), e));
                }
            }
        }
        let tmp_path = sqlite_sidecar_path(&col_path, ".download.tmp");
        let download_res = rt.block_on(run_cancellable(
            Arc::clone(&cancel),
            stream_download_to_file_with_redirects(auth, client, &tmp_path),
        ));
        return match download_res {
            Err(()) => {
                cleanup_temp_collection(&tmp_path);
                crate::klog_info!("SYNC", "full_download cancelled by user/shutdown");
                SyncOutcome::Cancelled
            }
            Ok(Ok((bytes_written, new_endpoint))) => {
                match verify_and_install_temp_collection(&col_path, &tmp_path) {
                    Ok(()) => {
                        crate::klog_info!(
                            "SYNC",
                            "full_download succeeded ({} bytes streamed, endpoint={})",
                            bytes_written,
                            endpoint_label
                        );
                        SyncOutcome::Success {
                            message: lang.banner_download_done().to_string(),
                            new_endpoint,
                        }
                    }
                    Err(e) => {
                        crate::klog_error!(
                            "SYNC",
                            "Installing full_download failed (endpoint={}): {}",
                            endpoint_label,
                            e
                        );
                        SyncOutcome::Error(format!("{}: {}", lang.action_download_failed(), e))
                    }
                }
            }
            Ok(Err(anki_err)) => {
                cleanup_temp_collection(&tmp_path);
                crate::klog_error!(
                    "SYNC",
                    "full_download failed (endpoint={}): {:?}",
                    endpoint_label,
                    anki_err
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
    builder.set_tr(crate::anki::cached_rslib_i18n(lang));
    let mut col = match builder.build() {
        Ok(c) => c,
        Err(e) => {
            crate::klog_error!("SYNC", "Open collection {:?} failed: {:?}", col_path, e);
            return SyncOutcome::Error(lang.err_open_db().to_string());
        }
    };
    if let Err(e) = configure_sqlite_pragmas(&col) {
        crate::klog_error!("SYNC", "Configure SQLite pragmas failed: {}", e);
        if let Err(ce) = col.close(None) {
            crate::klog_error!(
                "SYNC",
                "Closing collection after pragma failure failed: {:?}",
                ce
            );
        }
        return SyncOutcome::Error(lang.err_open_db().to_string());
    }

    match mode {
        SyncMode::Normal => {
            crate::klog_info!(
                "SYNC",
                "Starting DB-only normal_sync (0 media downloads, endpoint={})...",
                endpoint_label
            );
            let res = rt.block_on(run_cancellable(
                Arc::clone(&cancel),
                col.normal_sync(auth, client),
            ));
            if res.is_err() && !col.storage.db().is_autocommit() {
                let _ = col.storage.db().execute_batch("ROLLBACK;");
            }
            let checkpoint_res = checkpoint_collection_wal(&col);
            if let Err(ref e) = checkpoint_res {
                crate::klog_error!("SYNC", "WAL checkpoint after normal_sync failed: {}", e);
            }
            if let Err(e) = col.close(None) {
                crate::klog_error!(
                    "SYNC",
                    "Closing collection after normal_sync failed: {:?}",
                    e
                );
            }

            match res {
                Err(()) => {
                    crate::klog_info!("SYNC", "normal_sync cancelled by user/shutdown");
                    SyncOutcome::Cancelled
                }
                Ok(Ok(out)) => {
                    if let Err(cp_err) = checkpoint_res {
                        return SyncOutcome::Error(format!(
                            "{}: {}",
                            lang.action_sync_failed(),
                            cp_err
                        ));
                    }
                    crate::klog_info!(
                        "SYNC",
                        "normal_sync done: required={:?} host_num={} new_endpoint={:?}",
                        out.required,
                        out.host_number,
                        out.new_endpoint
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
                Ok(Err(e)) => {
                    crate::klog_error!(
                        "SYNC",
                        "normal_sync failed (endpoint={}): {:?}",
                        endpoint_label,
                        e
                    );
                    SyncOutcome::Error(format_sync_error(lang, lang.action_sync_failed(), &e))
                }
            }
        }
        SyncMode::FullDownload => {
            unreachable!("SyncMode::FullDownload is handled prior to opening local DB")
        }
        SyncMode::FullUpload => {
            crate::klog_info!(
                "SYNC",
                "Starting full_upload (Kindle -> cloud, endpoint={})...",
                endpoint_label
            );
            if let Err(prep_err) = prepare_collection_for_upload(&col) {
                crate::klog_error!("SYNC", "Pre-upload prepare failed: {}", prep_err);
                let _ = col.close(None);
                return SyncOutcome::Error(format!(
                    "{}: {}",
                    lang.action_upload_failed(),
                    prep_err
                ));
            }
            if let Err(cp_err) = checkpoint_collection_wal(&col) {
                crate::klog_error!("SYNC", "Pre-upload WAL checkpoint failed: {}", cp_err);
                if let Err(close_err) = col.close(None) {
                    crate::klog_error!(
                        "SYNC",
                        "Closing collection after checkpoint failure failed: {:?}",
                        close_err
                    );
                }
                return SyncOutcome::Error(format!("{}: {}", lang.action_upload_failed(), cp_err));
            }
            if let Err(close_err) = col.close(Some(SchemaVersion::V18)) {
                crate::klog_error!(
                    "SYNC",
                    "Closing collection for upload failed: {:?}",
                    close_err
                );
                return SyncOutcome::Error(format!(
                    "{}: {:?}",
                    lang.action_upload_failed(),
                    close_err
                ));
            }
            if cancel.load(Ordering::Relaxed) {
                return SyncOutcome::Cancelled;
            }
            let res = rt.block_on(run_cancellable(
                Arc::clone(&cancel),
                stream_upload_from_file_with_redirects(auth, client, &col_path, cancel.as_ref()),
            ));
            match res {
                Err(()) | Ok(Err(AnkiError::Interrupted)) => {
                    crate::klog_info!("SYNC", "full_upload cancelled by user/shutdown");
                    SyncOutcome::Cancelled
                }
                Ok(Ok(new_endpoint)) => {
                    crate::klog_info!(
                        "SYNC",
                        "Streaming full_upload succeeded (endpoint={})",
                        endpoint_label
                    );
                    SyncOutcome::Success {
                        message: lang.banner_upload_done().to_string(),
                        new_endpoint,
                    }
                }
                Ok(Err(e)) => {
                    crate::klog_error!(
                        "SYNC",
                        "full_upload failed (endpoint={}): {:?}",
                        endpoint_label,
                        e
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
        let en_err = parse_endpoint_url_localized(Some("http://[::1"), UiLang::En).unwrap_err();
        assert!(en_err.contains("Invalid sync server URL"));
        let zh_err = parse_endpoint_url_localized(Some("http://[::1"), UiLang::Zh).unwrap_err();
        assert!(zh_err.contains("同步服务器地址无效"));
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

    #[test]
    fn zeroize_string_overwrites_buffer_bytes_and_clears() {
        let mut secret = String::from("kanki_super_secret_password_9876543210");
        let orig_len = secret.len();
        let ptr = secret.as_ptr();
        let cap = secret.capacity();
        assert!(cap >= orig_len);

        zeroize_string(&mut secret);
        assert!(secret.is_empty());
        assert_eq!(secret.capacity(), cap);
        // SAFETY: `secret` still owns its heap allocation of `cap >= orig_len` bytes,
        // and `zeroize_string` wrote 0u8 across all `orig_len` bytes before `clear()`.
        let wiped = unsafe { std::slice::from_raw_parts(ptr, orig_len) };
        assert!(
            wiped.iter().all(|&b| b == 0),
            "every byte of the password buffer must be overwritten with 0"
        );
    }

    #[test]
    fn zstd_streaming_file_roundtrip_uses_bounded_buffer() {
        const _: () = assert!(SYNC_STREAM_BUF_BYTES <= 2 * 1024 * 1024);

        let dir = std::env::temp_dir().join(format!("kanki_zstd_stream_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let src_path = dir.join("payload_2mib.bin");
        let zst_path = dir.join("payload_2mib.zst");
        let dst_path = dir.join("payload_2mib.out");

        // Construct a 2 MiB deterministic test file spanning 32 streaming chunks
        let payload_len = 2 * 1024 * 1024usize;
        let mut original = Vec::with_capacity(payload_len);
        for i in 0..payload_len {
            original.push(((i.wrapping_mul(31) ^ (i >> 7)) & 0xFF) as u8);
        }
        fs::write(&src_path, &original).unwrap();

        let cancel = AtomicBool::new(false);
        let zst_len = zstd_compress_file_to_file(&src_path, &zst_path, &cancel)
            .unwrap()
            .expect("not cancelled");
        assert!(zst_len > 0);
        assert!(
            (zst_len as usize) < payload_len,
            "pattern payload should compress cleanly"
        );

        // Stream-decompress in small 16 KiB chunks straight to disk
        let mut zst_reader = fs::File::open(&zst_path).unwrap();
        let mut dst_writer = fs::File::create(&dst_path).unwrap();
        let mut decoder = ZstdStreamDecoder::new().unwrap();
        let mut net_chunk = vec![0u8; 16 * 1024];
        let mut decoded_bytes = 0u64;
        loop {
            let n = zst_reader.read(&mut net_chunk).unwrap();
            if n == 0 {
                break;
            }
            decoded_bytes += decoder
                .decompress_chunk(&net_chunk[..n], &mut dst_writer)
                .unwrap();
        }
        decoder.finish().unwrap();
        drop(dst_writer);

        assert_eq!(decoded_bytes as usize, payload_len);
        assert_eq!(fs::read(&dst_path).unwrap(), original);

        // Truncated zstd frame must be rejected cleanly by finish()
        let truncated = &fs::read(&zst_path).unwrap()[..12];
        let mut bad_dec = ZstdStreamDecoder::new().unwrap();
        let mut sink = Vec::new();
        let _ = bad_dec.decompress_chunk(truncated, &mut sink);
        assert!(bad_dec.finish().is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, Vec<u8>) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut tmp).unwrap();
            assert!(n > 0, "unexpected EOF reading HTTP headers");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let is_chunked = header_str.lines().any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
            })
        });
        if is_chunked {
            let mut raw = buf[header_end..].to_vec();
            let mut decoded = Vec::new();
            let mut cursor = 0usize;
            loop {
                while !raw[cursor..].windows(2).any(|w| w == b"\r\n") {
                    let n = stream.read(&mut tmp).unwrap();
                    assert!(n > 0, "unexpected EOF reading chunk size");
                    raw.extend_from_slice(&tmp[..n]);
                }
                let line_rel = raw[cursor..].windows(2).position(|w| w == b"\r\n").unwrap();
                let size_str = std::str::from_utf8(&raw[cursor..cursor + line_rel])
                    .unwrap()
                    .split(';')
                    .next()
                    .unwrap()
                    .trim();
                let chunk_len = usize::from_str_radix(size_str, 16).unwrap();
                cursor += line_rel + 2;
                if chunk_len == 0 {
                    while raw.len() < cursor + 2 {
                        let n = stream.read(&mut tmp).unwrap();
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                    }
                    break;
                }
                while raw.len() < cursor + chunk_len + 2 {
                    let n = stream.read(&mut tmp).unwrap();
                    assert!(n > 0, "unexpected EOF reading chunk payload");
                    raw.extend_from_slice(&tmp[..n]);
                }
                decoded.extend_from_slice(&raw[cursor..cursor + chunk_len]);
                cursor += chunk_len + 2;
            }
            return (header_str, decoded);
        }
        let content_len: usize = header_str
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.trim().eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let mut body = buf[header_end..].to_vec();
        while body.len() < content_len {
            let n = stream.read(&mut tmp).unwrap();
            assert!(n > 0, "unexpected EOF reading HTTP body");
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(content_len);
        (header_str, body)
    }

    #[test]
    fn streaming_full_download_and_upload_follow_308_redirects_over_localhost() {
        let dir = std::env::temp_dir().join(format!("kanki_stream_sync_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Build a real Anki collection DB on disk to serve from the mock sync server
        let src_col = dir.join("server_col.anki2");
        {
            let mut col = CollectionBuilder::new(&src_col).build().unwrap();
            let deck = col.get_or_create_normal_deck("StreamDeck").unwrap();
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
            note.set_field(0, "Stream Front").unwrap();
            note.set_field(1, "Stream Back").unwrap();
            col.add_note(&mut note, deck.id).unwrap();
            checkpoint_collection_wal(&col).unwrap();
            col.close(None).unwrap();
        }
        let server_db_bytes = fs::read(&src_col).unwrap();
        let server_db_zst = zstd_compress_slice(&server_db_bytes).unwrap();
        let ok_reply_zst = zstd_compress_slice(b"OK").unwrap();

        // 2. Spin up shard server B (serves download + upload) and redirector A (returns 308 -> B)
        let shard_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let shard_addr = shard_listener.local_addr().unwrap();
        let shard_url = format!("http://{}/", shard_addr);

        let redir_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let redir_addr = redir_listener.local_addr().unwrap();
        let redir_url = format!("http://{}/", redir_addr);

        let shard_url_for_redir = shard_url.clone();
        let redir_thread = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = redir_listener.accept().unwrap();
                let (_headers, _body) = read_http_request(&mut stream);
                let resp = format!(
                    "HTTP/1.1 308 Permanent Redirect\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    shard_url_for_redir
                );
                stream.write_all(resp.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
        });

        let expected_raw_len = server_db_bytes.len();
        let shard_thread = thread::spawn(move || {
            // Request 1: /sync/download
            let (mut s1, _) = shard_listener.accept().unwrap();
            let (h1, _b1) = read_http_request(&mut s1);
            assert!(h1.starts_with("POST /sync/download "));
            assert!(h1.to_ascii_lowercase().contains("anki-sync:"));
            let resp1_hdr = format!(
                "HTTP/1.1 200 OK\r\nanki-original-size: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                expected_raw_len,
                server_db_zst.len()
            );
            s1.write_all(resp1_hdr.as_bytes()).unwrap();
            s1.write_all(&server_db_zst).unwrap();
            s1.flush().unwrap();

            // Request 2: /sync/upload
            let (mut s2, _) = shard_listener.accept().unwrap();
            let (h2, b2) = read_http_request(&mut s2);
            assert!(h2.starts_with("POST /sync/upload "));
            assert!(h2.to_ascii_lowercase().contains("anki-sync:"));
            let uploaded_raw = zstd_decompress_slice(&b2).unwrap();
            assert!(uploaded_raw.starts_with(b"SQLite format 3\0"));

            let resp2_hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                ok_reply_zst.len()
            );
            s2.write_all(resp2_hdr.as_bytes()).unwrap();
            s2.write_all(&ok_reply_zst).unwrap();
            s2.flush().unwrap();
            uploaded_raw
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = build_sync_client(None).unwrap();
        let auth = SyncAuth {
            hkey: "test_hkey_token".to_string(),
            endpoint: parse_endpoint_url(Some(&redir_url)).unwrap(),
            io_timeout_secs: Some(15),
        };

        // 3. Stream FullDownload through 308 -> shard -> verify & install to local target
        let local_col = dir.join("local_collection.anki2");
        let tmp_dl = sqlite_sidecar_path(&local_col, ".download.tmp");
        let (written, dl_redir) = rt
            .block_on(stream_download_to_file_with_redirects(
                auth.clone(),
                client.clone(),
                &tmp_dl,
            ))
            .unwrap();
        assert_eq!(written as usize, server_db_bytes.len());
        assert_eq!(dl_redir.as_deref(), Some(shard_url.as_str()));
        verify_and_install_temp_collection(&local_col, &tmp_dl).unwrap();

        {
            let col = CollectionBuilder::new(&local_col).build().unwrap();
            let note_count: i64 = col
                .storage
                .db()
                .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
                .unwrap();
            assert_eq!(note_count, 1);
            col.close(None).unwrap();
        }

        // 4. Stream FullUpload from disk through 308 -> shard -> verify cleanup & payload
        let cancel = AtomicBool::new(false);
        let ul_redir = rt
            .block_on(stream_upload_from_file_with_redirects(
                auth, client, &local_col, &cancel,
            ))
            .unwrap();
        assert_eq!(ul_redir.as_deref(), Some(shard_url.as_str()));
        assert!(
            !sqlite_sidecar_path(&local_col, ".upload.zst.tmp").exists(),
            "temporary compressed upload file must be deleted on completion"
        );

        redir_thread.join().unwrap();
        let uploaded_raw = shard_thread.join().unwrap();
        assert_eq!(uploaded_raw, fs::read(&local_col).unwrap());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_notify_callbacks_fire_after_channel_send() {
        let login_done = Arc::new(AtomicBool::new(false));
        let login_flag = Arc::clone(&login_done);
        let login_rx = spawn_login_with_notify(
            "".to_string(),
            "".to_string(),
            "".to_string(),
            UiLang::En,
            move || {
                login_flag.store(true, Ordering::SeqCst);
            },
        );
        let _ = login_rx.recv().unwrap();
        // Wait briefly for post-send callback to run
        for _ in 0..50 {
            if login_done.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(login_done.load(Ordering::SeqCst));

        let sync_done = Arc::new(AtomicBool::new(false));
        let sync_flag = Arc::clone(&sync_done);
        let mut handle = spawn_collection_sync_with_notify(
            PathBuf::from("nonexistent.anki2"),
            PathBuf::from("media"),
            PathBuf::from("media.db"),
            "".to_string(),
            "".to_string(),
            SyncMode::Normal,
            UiLang::En,
            move || {
                sync_flag.store(true, Ordering::SeqCst);
            },
        );
        handle.join.take().unwrap().join().unwrap();
        assert!(sync_done.load(Ordering::SeqCst));
        assert!(matches!(handle.rx.try_recv(), Ok(SyncOutcome::Error(_))));
    }
}
