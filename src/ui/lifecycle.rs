//! Application Lifecycle, Signals, Kindle LIPC Power/USB Events, and Async Sync/Login Completion
use std::collections::VecDeque;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::{Mutex, OnceLock};

use crate::anki::sync::{spawn_collection_sync_with_notify, LoginOutcome, SyncMode, SyncOutcome};
use crate::anki::ResumeCardOutcome;
use crate::ffi::gtk::*;
use crate::logic::{CollectionFileStamp, DeviceLifecycleEvent};
use crate::ui::dialog::{
    is_choice_dialog_open, run_choice_dialog, RESP_CANCEL, RESP_FULL_DOWNLOAD, RESP_FULL_UPLOAD,
};
use crate::ui::eink;
use crate::ui::review_view::ReviewStage;

use super::{
    apply_advance_result, callbacks, cancel_debounced_config_save_in, flush_pending_config_save_in,
    open_settings_page, schedule_clean_refresh, show_deck_banner, show_review_notice, with_app,
    with_app_ref, PAGE_DECKS, PAGE_REVIEW,
};

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static LIFECYCLE_EVENTS: OnceLock<Mutex<VecDeque<DeviceLifecycleEvent>>> = OnceLock::new();

pub(super) fn push_lifecycle_event(ev: DeviceLifecycleEvent) {
    let q = LIFECYCLE_EVENTS.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut guard) = q.lock() {
        guard.push_back(ev);
    }
    unsafe {
        g_idle_add(on_lifecycle_event_idle, ptr::null_mut());
    }
}

pub(super) fn ensure_sqlite_tmpdir_exists() {
    if let Ok(dir) = std::env::var("SQLITE_TMPDIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() && trimmed != "/" && trimmed != "/tmp" {
            if let Err(e) = std::fs::create_dir_all(trimmed) {
                crate::klog_warn!(
                    "HOST",
                    "Failed to create SQLITE_TMPDIR {:?}: {}",
                    trimmed,
                    e
                );
            }
        }
    }
}

fn cleanup_sqlite_tmpdir() {
    if let Ok(dir) = std::env::var("SQLITE_TMPDIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() && trimmed != "/" && trimmed != "/tmp" {
            let path = std::path::Path::new(trimmed);
            if path.is_dir() {
                if let Ok(entries) = std::fs::read_dir(path) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_dir() {
                            let _ = std::fs::remove_dir_all(&p);
                        } else {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn shutdown_cleanly() {
    if SHUTTING_DOWN.swap(true, Ordering::SeqCst) {
        return;
    }
    eink::close_keyboard();
    let cleanup = with_app(|app| {
        unsafe {
            app.review_view.timer.hide();
            if let Some(id) = app.pending_refresh_timer.take() {
                g_source_remove(id);
            }
            if let Some(id) = app.banner_clear_timer.take() {
                g_source_remove(id);
            }
            if let Some(id) = app.review_notice_timer.take() {
                g_source_remove(id);
            }
            if let Some(id) = app.pending_osk_close_timer.take() {
                g_source_remove(id);
            }
            if let Some(id) = app.pending_resume_retry_timer.take() {
                g_source_remove(id);
            }
            if let Some(id) = app.signal_watch_id.take() {
                g_source_remove(id);
            }
        }
        flush_pending_config_save_in(app);
        if let Some(cancel) = app.sync_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        let sync_join = app.sync_join.take();
        app.sync_rx = None;
        if app.anki.is_open() {
            if let Err(e) = app.anki.wal_checkpoint() {
                crate::klog_error!("ANKI", "WAL checkpoint during shutdown failed: {}", e);
            }
            app.anki.close_collection();
        }
        app.signal_pipe_fd = None;
        (app.lipc_watcher.take(), sync_join)
    });
    if let Some((watcher, sync_join)) = cleanup {
        if let Some(handle) = sync_join {
            crate::klog_info!(
                "HOST",
                "Waiting for cancelled sync worker to exit cleanly..."
            );
            let _ = handle.join();
        }
        if let Some(mut w) = watcher {
            w.stop();
        }
    }
    cleanup_sqlite_tmpdir();
    crate::posix::close_signal_pipe();
    crate::log::flush_to_persistent();
    unsafe { gtk_main_quit() };
}

pub(super) unsafe extern "C" fn on_signal_pipe_ready(
    _source: *mut GIOChannel,
    _cond: GIOCondition,
    _data: gpointer,
) -> gboolean {
    let fd = with_app(|app| {
        app.signal_watch_id = None;
        app.signal_pipe_fd
    })
    .flatten();
    let sig = fd.map(crate::posix::drain_signal_pipe).unwrap_or(0);
    crate::klog_info!(
        "SIGNAL",
        "Received {} (sig={}); checkpointing DB and exiting cleanly...",
        crate::posix::signal_name(sig),
        sig
    );
    shutdown_cleanly();
    FALSE
}

const MAX_RESUME_OPEN_RETRIES: u8 = 3;
const RESUME_OPEN_RETRY_MS: u32 = 350;

unsafe extern "C" fn on_resume_retry_timeout(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.pending_resume_retry_timer = None;
    });
    attempt_resume_storage();
    FALSE
}

unsafe fn attempt_resume_storage() {
    let resume_adv = with_app(|app| {
        if let Some(id) = app.pending_resume_retry_timer.take() {
            g_source_remove(id);
        }
        if app.hardware_suspend_mask.is_suspended()
            || !app.storage_suspended
            || app.anki.is_open()
            || app.sync_rx.is_some()
        {
            return None;
        }
        let (col_path, media_dir, media_db) = app.config.get_resolved_collection_paths();
        if !col_path.exists() {
            if app.resume_retry_attempts < MAX_RESUME_OPEN_RETRIES {
                app.resume_retry_attempts += 1;
                crate::klog_warn!(
                    "LIFECYCLE",
                    "Storage resumed, {:?} not ready yet (retry {}/{})",
                    col_path,
                    app.resume_retry_attempts,
                    MAX_RESUME_OPEN_RETRIES
                );
                app.pending_resume_retry_timer = Some(g_timeout_add(
                    RESUME_OPEN_RETRY_MS,
                    on_resume_retry_timeout,
                    ptr::null_mut(),
                ));
            } else {
                app.resume_retry_attempts = 0;
                crate::klog_info!(
                    "LIFECYCLE",
                    "Storage resumed, collection not present at {:?}",
                    col_path
                );
            }
            return None;
        }
        let current_stamp = CollectionFileStamp::from_path(&col_path);
        let col_changed = match (app.suspended_col_stamp, current_stamp) {
            (Some(prev), Some(curr)) => prev != curr,
            _ => true,
        };

        crate::klog_info!("LIFECYCLE", "Storage resumed: reopening {:?}...", col_path);
        match app.anki.open_collection(&col_path, &media_dir, &media_db) {
            Ok(()) => {
                app.storage_suspended = false;
                app.resume_retry_attempts = 0;
                app.suspended_col_stamp = None;
                let saved_elapsed = app.suspended_card_elapsed_ms;
                let on_review = gtk_notebook_get_current_page(app.notebook) == PAGE_REVIEW;
                if let (true, Some(active_cid)) = (on_review, app.review_view.active_card_id) {
                    if !col_changed {
                        match app.anki.try_resume_active_card(
                            active_cid,
                            app.review_view.prefetched_card_id,
                            saved_elapsed,
                        ) {
                            Ok(ResumeCardOutcome::KeepRendered {
                                counts,
                                intervals,
                                can_undo,
                                deck_name,
                                prefetched_still_valid,
                            }) => {
                                app.suspended_card_elapsed_ms = 0;
                                let top_changed = app.review_view.counts != counts
                                    || app.review_view.can_undo != can_undo
                                    || app.review_view.deck_name != deck_name;
                                let bottom_changed = app.review_view.intervals != intervals;
                                app.review_view.counts = counts;
                                app.review_view.intervals = intervals;
                                app.review_view.can_undo = can_undo;
                                app.review_view.deck_name = deck_name;
                                if !prefetched_still_valid {
                                    app.review_view.prefetched_card_id = None;
                                }
                                if top_changed {
                                    gtk_widget_queue_draw(app.review_view.top_area);
                                }
                                if bottom_changed {
                                    gtk_widget_queue_draw(app.review_view.bottom_area);
                                }
                                if app.review_view.stage == ReviewStage::Unflipped {
                                    app.review_view
                                        .timer
                                        .resume(callbacks::on_focus_timer_tick);
                                }
                                crate::klog_info!(
                                    "LIFECYCLE",
                                    "Instant wake: kept rendered card {} (stage={:?}, prefetch_valid={}, redraw_top={}, redraw_bottom={})",
                                    active_cid,
                                    app.review_view.stage,
                                    prefetched_still_valid,
                                    top_changed,
                                    bottom_changed
                                );
                                return None;
                            }
                            Ok(ResumeCardOutcome::Rerender(adv)) => {
                                app.suspended_card_elapsed_ms = 0;
                                if let Ok(data) = app.anki.get_deck_list_data() {
                                    app.deck_view.state.set_data(
                                        data.decks,
                                        data.total_due,
                                        data.studied_today,
                                    );
                                }
                                app.deck_view.queue_redraw_all();
                                return Some(*adv);
                            }
                            Err(e) => {
                                crate::klog_warn!(
                                    "LIFECYCLE",
                                    "Failed to resume active card after wake: {}",
                                    e
                                );
                                return None;
                            }
                        }
                    }
                    app.suspended_card_elapsed_ms = 0;
                    if let Ok(data) = app.anki.get_deck_list_data() {
                        app.deck_view.state.set_data(
                            data.decks,
                            data.total_due,
                            data.studied_today,
                        );
                    }
                    app.deck_view.queue_redraw_all();
                    match app.anki.refresh_current_immediate() {
                        Ok(adv) => Some(adv),
                        Err(e) => {
                            crate::klog_warn!(
                                "LIFECYCLE",
                                "Failed to refresh active card after wake: {}",
                                e
                            );
                            None
                        }
                    }
                } else {
                    if let Ok(data) = app.anki.get_deck_list_data() {
                        let deck_changed = app.deck_view.state.decks != data.decks
                            || app.deck_view.state.total_due != data.total_due
                            || app.deck_view.state.studied_today != data.studied_today;
                        if deck_changed {
                            app.deck_view.state.set_data(
                                data.decks,
                                data.total_due,
                                data.studied_today,
                            );
                            app.deck_view.queue_redraw_all();
                        }
                    }
                    None
                }
            }
            Err(e) => {
                if app.resume_retry_attempts < MAX_RESUME_OPEN_RETRIES {
                    app.resume_retry_attempts += 1;
                    crate::klog_warn!(
                        "LIFECYCLE",
                        "Reopening collection after wake failed (retry {}/{}): {}",
                        app.resume_retry_attempts,
                        MAX_RESUME_OPEN_RETRIES,
                        e
                    );
                    app.pending_resume_retry_timer = Some(g_timeout_add(
                        RESUME_OPEN_RETRY_MS,
                        on_resume_retry_timeout,
                        ptr::null_mut(),
                    ));
                } else {
                    app.resume_retry_attempts = 0;
                    crate::klog_error!(
                        "LIFECYCLE",
                        "Reopening collection after wake failed permanently: {}",
                        e
                    );
                }
                None
            }
        }
    })
    .flatten();

    if let Some(adv) = resume_adv {
        apply_advance_result(adv);
    }
}

unsafe extern "C" fn on_lifecycle_event_idle(_data: gpointer) -> gboolean {
    let events: Vec<DeviceLifecycleEvent> = LIFECYCLE_EVENTS
        .get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .map(|mut q| q.drain(..).collect())
        .unwrap_or_default();

    for ev in events {
        match ev {
            DeviceLifecycleEvent::SuspendStorage => {
                let did_suspend = with_app(|app| {
                    if let Some(id) = app.pending_resume_retry_timer.take() {
                        g_source_remove(id);
                    }
                    app.resume_retry_attempts = 0;
                    if app.storage_suspended && !app.anki.is_open() {
                        return false;
                    }
                    flush_pending_config_save_in(app);
                    app.review_view.timer.pause();
                    app.anki.pause_card_timer();
                    app.suspended_card_elapsed_ms = app.anki.accumulated_card_elapsed_ms();
                    let (col_path, _, _) = app.config.get_resolved_collection_paths();
                    if app.anki.is_open() {
                        crate::klog_info!(
                            "LIFECYCLE",
                            "Suspending storage (sleep/USB): checkpointing & closing DB..."
                        );
                        if let Err(e) = app.anki.wal_checkpoint() {
                            crate::klog_error!(
                                "LIFECYCLE",
                                "WAL checkpoint before suspend failed: {}",
                                e
                            );
                        }
                        app.anki.close_collection();
                    }
                    app.suspended_col_stamp = CollectionFileStamp::from_path(&col_path);
                    app.storage_suspended = true;
                    true
                })
                .unwrap_or(false);
                if did_suspend {
                    crate::log::flush_to_persistent();
                }
            }
            DeviceLifecycleEvent::ResumeStorage => {
                attempt_resume_storage();
            }
        }
    }
    FALSE
}

pub(super) unsafe extern "C" fn on_window_destroy(_w: *mut GtkWidget, _data: gpointer) {
    shutdown_cleanly();
}

pub(super) fn start_collection_sync(mode: SyncMode) {
    let prep = with_app(|app| {
        let lang = app.config.language;
        if app.sync_rx.is_some() {
            return Err(None); // Already syncing
        }
        if app.config.hkey.trim().is_empty() {
            return Err(Some(lang.msg_login_required()));
        }
        app.debouncer.record_transition();
        let (col_path, media_dir, media_db) = app.config.get_resolved_collection_paths();
        if let Some(parent) = col_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::create_dir_all(&media_dir);
        app.anki.close_collection();

        let worker = spawn_collection_sync_with_notify(
            col_path,
            media_dir,
            media_db,
            app.config.hkey.clone(),
            app.config.effective_sync_server(),
            mode,
            lang,
            || unsafe {
                g_idle_add(on_sync_done_idle, ptr::null_mut());
            },
        );
        app.sync_rx = Some(worker.rx);
        app.sync_cancel = Some(worker.cancel);
        app.sync_join = worker.join;
        Ok(lang)
    });

    match prep {
        Some(Ok(lang)) => {
            let banner = match mode {
                SyncMode::Normal => lang.banner_syncing_normal(),
                SyncMode::FullDownload => lang.banner_syncing_download(),
                SyncMode::FullUpload => lang.banner_syncing_upload(),
            };
            show_deck_banner(banner, None);
        }
        Some(Err(Some(msg))) => open_settings_page(PAGE_DECKS, Some(msg)),
        _ => {}
    }
}

pub(super) fn schedule_login_done_idle() {
    unsafe {
        g_idle_add(on_login_done_idle, ptr::null_mut());
    }
}

unsafe fn reopen_collection_and_refresh_decks() {
    with_app(|app| {
        let (col_path, media_dir, media_db) = app.config.get_resolved_collection_paths();
        if col_path.exists() {
            if let Err(e) = app.anki.open_collection(&col_path, &media_dir, &media_db) {
                crate::klog_error!("SYNC", "Failed to reopen collection after sync: {}", e);
            } else {
                if let Some(id) = app.pending_resume_retry_timer.take() {
                    g_source_remove(id);
                }
                app.storage_suspended = false;
                app.resume_retry_attempts = 0;
                app.suspended_col_stamp = None;
                if let Ok(data) = app.anki.get_deck_list_data() {
                    app.deck_view
                        .state
                        .set_data(data.decks, data.total_due, data.studied_today);
                }
            }
        }
        app.deck_view.queue_redraw_all();
    });
}

unsafe extern "C" fn on_login_done_idle(_data: gpointer) -> gboolean {
    if SHUTTING_DOWN.load(Ordering::SeqCst) {
        return FALSE;
    }
    let outcome = with_app(|app| match app.login_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(res) => {
                app.login_rx = None;
                Some(res)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                app.login_rx = None;
                Some(LoginOutcome::Error(
                    app.config.language.err_login_thread().to_string(),
                ))
            }
        },
        None => Some(LoginOutcome::Error(String::new())),
    });

    match outcome {
        None | Some(None) => FALSE,
        Some(Some(LoginOutcome::Success {
            hkey,
            sync_server,
            new_endpoint,
        })) => {
            let post = with_app(|app| {
                app.config.hkey = hkey;
                app.config.set_custom_sync_server(&sync_server);
                if let Some(ep) = new_endpoint {
                    let clean = crate::config::sanitize_ini_value(&ep);
                    if !clean.is_empty() {
                        app.config.sync_endpoint_cache = clean;
                    }
                }
                app.endpoint_fallback.record_success();
                app.settings_view.clear_password_entry();
                let cur_page = gtk_notebook_get_current_page(app.notebook);
                cancel_debounced_config_save_in(app);
                match app.config.save() {
                    Ok(()) => {
                        if cur_page == PAGE_REVIEW {
                            // Never hijack an active Review session if user returned to cards mid-login
                            let msg = app.config.language.msg_login_saved_sync_later();
                            app.settings_view.sync_from_config(&app.config, Some(msg));
                            Some((app.notebook, false, Some(msg)))
                        } else {
                            app.pending_review_page_switch = false;
                            app.review_view.timer.hide();
                            let msg = app.config.language.msg_login_success();
                            app.settings_view.sync_from_config(&app.config, Some(msg));
                            Some((app.notebook, true, None))
                        }
                    }
                    Err(e) => {
                        crate::klog_error!("CONFIG", "Save login token failed: {}", e);
                        let err_msg = app.config.language.err_config_save();
                        app.settings_view
                            .sync_from_config(&app.config, Some(err_msg));
                        None
                    }
                }
            })
            .flatten();
            if let Some((notebook, start_sync_now, review_notice)) = post {
                if start_sync_now {
                    gtk_notebook_set_current_page(notebook, PAGE_DECKS);
                    schedule_clean_refresh(450);
                    start_collection_sync(SyncMode::Normal);
                } else if let Some(msg) = review_notice {
                    show_review_notice(msg, 4500);
                }
            }
            FALSE
        }
        Some(Some(LoginOutcome::Error(msg))) => {
            if !msg.is_empty() {
                with_app(|app| {
                    app.settings_view
                        .set_status_for_config(&app.config, Some(&msg));
                });
            }
            FALSE
        }
    }
}

unsafe extern "C" fn on_sync_done_idle(_data: gpointer) -> gboolean {
    if SHUTTING_DOWN.load(Ordering::SeqCst) {
        return FALSE;
    }
    if is_choice_dialog_open() {
        // Defer completion handling briefly until the active modal closes (e.g. Cancel Sync sheet)
        g_timeout_add(150, on_sync_done_idle, ptr::null_mut());
        return FALSE;
    }
    let outcome = with_app(|app| match app.sync_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(res) => {
                app.sync_rx = None;
                app.sync_cancel = None;
                let join = app.sync_join.take();
                Some((res, join))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                app.sync_rx = None;
                app.sync_cancel = None;
                let join = app.sync_join.take();
                Some((
                    SyncOutcome::Error(app.config.language.err_sync_thread().to_string()),
                    join,
                ))
            }
        },
        None => Some((SyncOutcome::Error(String::new()), None)),
    });

    match outcome {
        None | Some(None) => FALSE,
        Some(Some((res, sync_join))) => {
            if let Some(handle) = sync_join {
                let _ = handle.join();
            }

            match res {
                SyncOutcome::Success {
                    message,
                    new_endpoint,
                } => {
                    reopen_collection_and_refresh_decks();
                    with_app(|app| app.endpoint_fallback.record_success());
                    persist_redirected_endpoint(new_endpoint);
                    show_deck_banner(&message, Some(4000));
                }
                SyncOutcome::Cancelled => {
                    reopen_collection_and_refresh_decks();
                    let msg = with_app_ref(|app| app.config.language.banner_sync_cancelled())
                        .unwrap_or("Sync cancelled.");
                    show_deck_banner(msg, Some(3000));
                }
                SyncOutcome::Error(err) => {
                    reopen_collection_and_refresh_decks();
                    let fallback_msg = with_app(|app| {
                        let has_cached = !app.config.sync_endpoint_cache.trim().is_empty();
                        if app.endpoint_fallback.record_error(has_cached)
                            && app.config.clear_sync_endpoint_cache()
                        {
                            crate::klog_warn!(
                                "SYNC",
                                "Repeated errors on cached shard; falling back to {:?}",
                                app.config.effective_sync_server()
                            );
                            if let Err(save_err) = app.config.save() {
                                crate::klog_error!(
                                    "CONFIG",
                                    "Saving endpoint fallback reset failed: {}",
                                    save_err
                                );
                            }
                            return Some(app.config.language.banner_sync_endpoint_reset());
                        }
                        None
                    })
                    .flatten();
                    if let Some(reset_msg) = fallback_msg {
                        show_deck_banner(reset_msg, Some(6000));
                    } else if !err.is_empty() {
                        crate::klog_error!("SYNC", "UI banner error: {}", err);
                        show_deck_banner(&err, Some(6000));
                    }
                }
                SyncOutcome::FullSyncRequired {
                    upload_ok,
                    download_ok,
                    server_message,
                    new_endpoint,
                } => {
                    // Defer reopening Collection & scanning deck_tree until user cancels or full sync completes
                    with_app(|app| app.endpoint_fallback.record_success());
                    persist_redirected_endpoint(new_endpoint);
                    let ctx = with_app_ref(|app| (app.window, app.config.language));
                    if let Some((win, lang)) = ctx {
                        show_deck_banner(lang.banner_full_sync_needed(), Some(3000));
                        let body = lang.dialog_full_sync_body(&server_message);
                        let mut choices: Vec<(&str, i32)> = Vec::new();
                        if download_ok {
                            choices.push((lang.btn_full_download(), RESP_FULL_DOWNLOAD));
                        }
                        if upload_ok {
                            choices.push((lang.btn_full_upload(), RESP_FULL_UPLOAD));
                        }
                        choices.push((lang.btn_cancel(), RESP_CANCEL));

                        let picked = run_choice_dialog(
                            win,
                            lang,
                            lang.dialog_full_sync_title(),
                            &body,
                            &choices,
                        );
                        match picked {
                            RESP_FULL_DOWNLOAD => start_collection_sync(SyncMode::FullDownload),
                            RESP_FULL_UPLOAD => start_collection_sync(SyncMode::FullUpload),
                            _ => reopen_collection_and_refresh_decks(),
                        }
                    } else {
                        reopen_collection_and_refresh_decks();
                    }
                }
            }
            FALSE
        }
    }
}

fn persist_redirected_endpoint(new_endpoint: Option<String>) {
    if let Some(ep) = new_endpoint {
        let trimmed = crate::config::sanitize_ini_value(&ep);
        if !trimmed.is_empty() {
            let save_err_banner = with_app(|app| {
                if app.config.sync_endpoint_cache != trimmed {
                    crate::klog_info!("SYNC", "Persisting redirected sync endpoint: {}", trimmed);
                    app.config.sync_endpoint_cache = trimmed;
                    if let Err(e) = app.config.save() {
                        crate::klog_error!(
                            "CONFIG",
                            "Persisting redirected endpoint failed: {}",
                            e
                        );
                        return Some(app.config.language.err_config_save());
                    }
                }
                None
            })
            .flatten();
            if let Some(msg) = save_err_banner {
                show_deck_banner(msg, Some(5000));
            }
        }
    }
}
