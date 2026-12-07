//! Route B Native GTK2/PangoCairo Application Controller
//! Coordinates DeckView (Page 0), ReviewView (Page 1), SettingsView (Page 2),
//! AnkiService (direct rslib), background async sync/login, and Kindle e-ink hardware.
pub mod deck_view;
pub mod eink;
pub mod focus_timer;
pub mod review_view;
pub mod settings_view;
pub mod theme;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use anki::scheduler::answering::Rating;
use serde::Serialize;

use crate::anki::sync::{
    spawn_collection_sync_with_notify, spawn_login_with_notify, LoginOutcome, SyncMode,
    SyncOutcome,
};
use crate::anki::{AdvanceResult, AnkiService, CardContent, LeechNotice};
use crate::config::{
    path_to_file_uri, resolve_views_dir, validate_system_clock, AppConfig, MAX_FOCUS_TIMER_SECS,
    MAX_FONT_SIZE_PX, MIN_FONT_SIZE_PX,
};
use crate::ffi::cairo::*;
use crate::ffi::gtk::*;
use crate::ffi::webkit::webkit_web_view_get_title;
use crate::i18n::UiLang;
use crate::logic::{
    is_primary_button_press, is_primary_button_release, js_safe_json, plan_choice_dialog_layout,
    should_intercept_webview_paging, AutoRefreshCounter, CardGesture, CardScriptQueue,
    DebouncedConfigSaver, DeviceLifecycleEvent, EndpointFallbackTracker, FocusTimerState,
    ModalGuard, TapDebouncer, CHOICE_DIALOG_PAD_X, CHOICE_DIALOG_PAD_Y, CHOICE_DIALOG_W,
    CONFIG_SAVE_DEBOUNCE_MS, OSK_FOCUS_OUT_DEBOUNCE_MS,
};
use crate::ui::deck_view::{DeckAction, DeckView, DECK_BANNER_RECT};
use crate::ui::review_view::{
    exec_card_script, ReviewAction, ReviewStage, ReviewView, REVIEW_PAGE_INDICATOR_RECT,
};
use crate::ui::settings_view::{SettingsAction, SettingsView};
use crate::ui::theme::{
    clip_expose_area, draw_hline, draw_pill_button, draw_text_wrapped, fill_white,
    queue_draw_rect, register_app_fonts, Rect, SCREEN_H, SCREEN_W,
};

const PAGE_DECKS: i32 = 0;
const PAGE_REVIEW: i32 = 1;
const PAGE_SETTINGS: i32 = 2;

const RESP_CANCEL: i32 = 0;
const RESP_BURY: i32 = 1;
const RESP_SUSPEND: i32 = 2;
const RESP_REFRESH: i32 = 3;
const RESP_SETTINGS: i32 = 4;
const RESP_UNBURY: i32 = 5;
const RESP_FULL_DOWNLOAD: i32 = 10;
const RESP_FULL_UPLOAD: i32 = 11;
const RESP_CANCEL_SYNC: i32 = 20;
const RESP_CONFIRM_EXIT: i32 = 30;

static LAST_CARD_TOKEN: AtomicU64 = AtomicU64::new(0);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static CHOICE_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);
static LIFECYCLE_EVENTS: OnceLock<Mutex<VecDeque<DeviceLifecycleEvent>>> = OnceLock::new();

struct ChoiceDialogState {
    dialog: *mut GtkWidget,
    area: *mut GtkWidget,
    title: String,
    message: String,
    buttons: Vec<(String, i32)>,
    button_rects: Vec<Rect>,
    pressed_idx: Option<usize>,
    lang: UiLang,
    width: f64,
    height: f64,
    max_msg_h: f64,
    btn_h: f64,
    btn_gap: f64,
}

thread_local! {
    static APP: RefCell<Option<AppController>> = const { RefCell::new(None) };
    static CHOICE_DIALOG: RefCell<Option<ChoiceDialogState>> = const { RefCell::new(None) };
}

struct AppController {
    window: *mut GtkWidget,
    notebook: *mut GtkWidget,
    deck_view: DeckView,
    review_view: ReviewView,
    settings_view: SettingsView,

    config: AppConfig,
    anki: AnkiService,
    user_font_css: String,
    needs_clean_refresh: bool,
    pending_review_page_switch: bool,
    pending_focus_timer_start: bool,
    auto_refresh: AutoRefreshCounter,
    pending_refresh_timer: Option<guint>,
    settings_return_page: i32,
    pending_card_scripts: CardScriptQueue,
    card_script_flush_pending: bool,
    webview_warmup_scheduled: bool,
    config_saver: DebouncedConfigSaver,
    pending_config_save_timer: Option<guint>,

    sync_rx: Option<Receiver<SyncOutcome>>,
    sync_cancel: Option<Arc<AtomicBool>>,
    sync_join: Option<JoinHandle<()>>,
    endpoint_fallback: EndpointFallbackTracker,
    login_rx: Option<Receiver<LoginOutcome>>,
    banner_clear_timer: Option<guint>,
    review_notice_timer: Option<guint>,
    pending_osk_close_timer: Option<guint>,
    signal_pipe_fd: Option<i32>,
    signal_watch_id: Option<guint>,
    lipc_watcher: Option<eink::LipcWatcher>,
    storage_suspended: bool,
    debouncer: TapDebouncer,
}

fn with_app<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut AppController) -> R,
{
    APP.with(|cell| {
        if let Ok(mut opt) = cell.try_borrow_mut() {
            opt.as_mut().map(f)
        } else {
            None
        }
    })
}

fn with_app_ref<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&AppController) -> R,
{
    APP.with(|cell| {
        if let Ok(opt) = cell.try_borrow() {
            opt.as_ref().map(f)
        } else {
            None
        }
    })
}

pub fn run_application() {
    println!("====================================================");
    println!(" Kanki — Native GTK2/Cairo + MathJax Host           ");
    println!(" Target: Kindle Paperwhite 3 (1072x1448 @ 300 PPI)  ");
    println!("====================================================");

    if let Err(e) = crate::posix::install_sigchld_auto_reap() {
        eprintln!("[HOST] Warning: {}", e);
    }
    ensure_sqlite_tmpdir_exists();

    let config = AppConfig::load();
    let clock_err = validate_system_clock(std::time::SystemTime::now()).err();
    let (col_path, media_path, media_db_path) = config.get_resolved_collection_paths();
    let mut anki = AnkiService::new();
    anki.set_ui_lang(config.language);

    println!("[HOST] Collection path: {:?}", col_path);
    if let Some(ref err) = clock_err {
        eprintln!("[HOST] FATAL system clock check failed: {}", err);
    } else if col_path.exists() {
        if let Err(e) = anki.open_collection(&col_path, &media_path, &media_db_path) {
            eprintln!("[ANKI] Warning: could not open collection: {}", e);
        }
    } else {
        println!("[ANKI] Collection not found at {:?}; waiting for sync or test DB.", col_path);
    }

    let views_dir = resolve_views_dir();
    let user_font_css = register_app_fonts(&views_dir, &config);
    let card_uri = path_to_file_uri(&views_dir.join("card.html"));

    unsafe {
        if std::env::var("DISPLAY").map(|v| v.is_empty()).unwrap_or(true) {
            std::env::set_var("DISPLAY", ":0");
        }

        gtk_init(&mut 0, ptr::null_mut());

        let window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
        let win_title =
            CString::new(format!("L:A_N:application_ID:{}_O:U_PC:N", eink::APP_ID)).unwrap();
        gtk_window_set_title(window, win_title.as_ptr());
        gtk_window_set_default_size(window, SCREEN_W, SCREEN_H);
        gtk_window_set_decorated(window, FALSE);

        let white = GdkColor {
            pixel: 0,
            red: 0xFFFF,
            green: 0xFFFF,
            blue: 0xFFFF,
        };
        gtk_widget_modify_bg(window, GTK_STATE_NORMAL, &white);

        let sig_destroy = CString::new("destroy").unwrap();
        g_signal_connect_data(
            window as gpointer,
            sig_destroy.as_ptr(),
            Some(std::mem::transmute(on_window_destroy as usize)),
            ptr::null_mut(),
            None,
            0,
        );

        let notebook = gtk_notebook_new();
        gtk_notebook_set_show_tabs(notebook, FALSE);
        gtk_notebook_set_show_border(notebook, FALSE);
        gtk_widget_modify_bg(notebook, GTK_STATE_NORMAL, &white);

        let mut deck_view = DeckView::new(
            on_deck_top_expose,
            on_deck_top_press,
            on_deck_top_release,
            on_deck_list_expose,
            on_deck_list_press,
            on_deck_list_release,
            on_deck_footer_expose,
            on_deck_footer_press,
            on_deck_footer_release,
        );

        let review_view = ReviewView::new(
            config.language,
            &card_uri,
            on_review_top_expose,
            on_review_top_press,
            on_review_top_release,
            on_timer_expose,
            on_card_title_notify,
            on_card_press,
            on_card_motion,
            on_card_release,
            on_review_bottom_expose,
            on_review_bottom_press,
            on_review_bottom_release,
        );

        let mut settings_view = SettingsView::new(
            on_settings_top_expose,
            on_settings_top_press,
            on_settings_top_release,
            on_settings_bg_press,
            on_entry_focus_in,
            on_entry_focus_out,
            on_entry_activate,
            on_settings_ctrl_expose,
            on_settings_ctrl_press,
            on_settings_ctrl_release,
        );

        if clock_err.is_some() {
            deck_view.status_banner = Some(config.language.err_system_clock_title().to_string());
        } else if anki.is_open() {
            if let Ok(data) = anki.get_deck_list_data() {
                deck_view.state.set_data(data.decks, data.total_due, data.studied_today);
            }
        }
        settings_view.sync_from_config(&config, None);

        gtk_notebook_append_page(notebook, deck_view.root, ptr::null_mut());
        gtk_notebook_append_page(notebook, review_view.root, ptr::null_mut());
        gtk_notebook_append_page(notebook, settings_view.root, ptr::null_mut());
        gtk_container_add(window, notebook);

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppController {
                window,
                notebook,
                deck_view,
                review_view,
                settings_view,
                config,
                anki,
                user_font_css,
                needs_clean_refresh: false,
                pending_review_page_switch: false,
                pending_focus_timer_start: false,
                auto_refresh: AutoRefreshCounter::default(),
                pending_refresh_timer: None,
                settings_return_page: PAGE_DECKS,
                pending_card_scripts: CardScriptQueue::default(),
                card_script_flush_pending: false,
                webview_warmup_scheduled: false,
                config_saver: DebouncedConfigSaver::default(),
                pending_config_save_timer: None,
                sync_rx: None,
                sync_cancel: None,
                sync_join: None,
                endpoint_fallback: EndpointFallbackTracker::default(),
                login_rx: None,
                banner_clear_timer: None,
                review_notice_timer: None,
                pending_osk_close_timer: None,
                signal_pipe_fd: None,
                signal_watch_id: None,
                lipc_watcher: None,
                storage_suspended: false,
                debouncer: TapDebouncer::default(),
            });
        });

        gtk_widget_show_all(window);
        gtk_notebook_set_current_page(notebook, PAGE_DECKS);
        if let Some(err) = clock_err {
            eprintln!(
                "[HOST] Showing system clock error dialog and exiting cleanly: {}",
                err
            );
            let lang = with_app_ref(|app| app.config.language).unwrap_or_default();
            run_choice_dialog(
                window,
                lang,
                lang.err_system_clock_title(),
                lang.err_system_clock_body(),
                &[(lang.btn_exit(), RESP_CANCEL)],
            );
            APP.with(|cell| {
                *cell.borrow_mut() = None;
            });
            println!("[HOST] Exited cleanly after pre-1970 RTC guard.");
            return;
        }
        // Register POSIX SIGTERM/SIGINT/SIGHUP self-pipe into GLib main loop
        match crate::posix::init_signal_pipe() {
            Ok(sig_fd) => {
                let ch = g_io_channel_unix_new(sig_fd);
                if !ch.is_null() {
                    let watch_id =
                        g_io_add_watch(ch, G_IO_IN, on_signal_pipe_ready, ptr::null_mut());
                    g_io_channel_unref(ch);
                    with_app(|app| {
                        app.signal_pipe_fd = Some(sig_fd);
                        app.signal_watch_id = Some(watch_id);
                    });
                    println!("[HOST] POSIX signal self-pipe attached to GLib loop (fd={}).", sig_fd);
                }
            }
            Err(e) => eprintln!("[HOST] Warning: {}", e),
        }

        // Start Kindle LIPC powerd/volumd sleep & USB unmount watchers (no-op off-device)
        let watcher = eink::start_lifecycle_watchers(push_lifecycle_event);
        with_app(|app| {
            app.lipc_watcher = Some(watcher);
        });

        // Clean cold-start GC16 flash after Xorg settles initial Deck Browser (avoids EPDC collision)
        schedule_clean_refresh(450);
        println!("[HOST] Native GTK2/Cairo window shown. Entering gtk_main()...");
        gtk_main();
        shutdown_cleanly();
        println!("[HOST] Cleanly exited gtk_main().");
    }
}

// ============================================================================
// High-Level Coordinated Actions (Never hold RefCell across execute_script/dialog!)
// ============================================================================

fn run_card_js(script: &str) {
    let action = with_app(|app| {
        unsafe { app.review_view.ensure_card_canvas_loaded() };
        if app.review_view.card_engine_ready && app.pending_card_scripts.is_empty() {
            (Some(app.review_view.webview), false)
        } else {
            app.pending_card_scripts.enqueue(script.to_string());
            let need_idle =
                app.review_view.card_engine_ready && !app.card_script_flush_pending;
            if need_idle {
                app.card_script_flush_pending = true;
            }
            (None, need_idle)
        }
    });

    if let Some((wv, need_idle)) = action {
        if let Some(webview) = wv {
            unsafe { exec_card_script(webview, script) };
        } else if need_idle {
            unsafe { g_idle_add(on_flush_card_scripts_idle, ptr::null_mut()) };
        }
    }
}

unsafe extern "C" fn on_webview_warmup_idle(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.review_view.ensure_card_canvas_loaded();
    });
    FALSE
}

fn schedule_debounced_config_save() {
    with_app(|app| unsafe {
        app.config_saver.mark_dirty();
        if let Some(id) = app.pending_config_save_timer.take() {
            g_source_remove(id);
        }
        app.pending_config_save_timer = Some(g_timeout_add(
            CONFIG_SAVE_DEBOUNCE_MS,
            on_debounced_config_save,
            ptr::null_mut(),
        ));
    });
}

fn flush_pending_config_save_in(app: &mut AppController) {
    unsafe {
        if let Some(id) = app.pending_config_save_timer.take() {
            g_source_remove(id);
        }
    }
    if let Some(Err(e)) = app.config_saver.flush_with(|| app.config.save()) {
        eprintln!("[CONFIG] ERROR debounced config save failed: {}", e);
        let err_msg = app.config.language.err_config_save();
        unsafe {
            app.settings_view
                .set_status_for_config(&app.config, Some(err_msg));
        }
    }
}

fn cancel_debounced_config_save_in(app: &mut AppController) {
    unsafe {
        if let Some(id) = app.pending_config_save_timer.take() {
            g_source_remove(id);
        }
    }
    app.config_saver.clear_dirty();
}

unsafe extern "C" fn on_debounced_config_save(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.pending_config_save_timer = None;
        flush_pending_config_save_in(app);
    });
    FALSE
}

unsafe extern "C" fn on_flush_card_scripts_idle(_data: gpointer) -> gboolean {
    let batch = with_app(|app| {
        app.card_script_flush_pending = false;
        if !app.review_view.card_engine_ready {
            return None;
        }
        let scripts = app.pending_card_scripts.drain_all();
        Some((app.review_view.webview, scripts))
    })
    .flatten();

    if let Some((webview, scripts)) = batch {
        for script in scripts {
            exec_card_script(webview, &script);
        }
    }
    FALSE
}

fn push_card_config_to_webview() {
    let info = with_app_ref(|app| {
        let raw_json = serde_json::json!({
            "font_size_px": app.config.font_size_px,
            "lang": app.config.language.as_code(),
            "user_font_css": app.user_font_css
        })
        .to_string();
        let json = js_safe_json(&raw_json);
        let script = format!("if(window.CardEngine){{window.CardEngine.setConfig({});}}", json);
        (app.review_view.card_engine_ready, app.review_view.webview, script)
    });
    if let Some((true, wv, script)) = info {
        unsafe { exec_card_script(wv, &script) };
    }
}

/// Debounced hardware GC16 clean refresh (waits delay_ms so GTK2/WebKit finishes painting first).
fn schedule_clean_refresh(delay_ms: u32) {
    with_app(|app| unsafe {
        if let Some(id) = app.pending_refresh_timer.take() {
            g_source_remove(id);
        }
        app.pending_refresh_timer =
            Some(g_timeout_add(delay_ms, on_scheduled_clean_refresh, ptr::null_mut()));
    });
}

unsafe extern "C" fn on_scheduled_clean_refresh(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.pending_refresh_timer = None;
        app.auto_refresh.reset();
    });
    eink::trigger_full_refresh();
    FALSE
}

fn show_deck_banner(msg: &str, auto_clear_ms: Option<u32>) {
    with_app(|app| {
        unsafe {
            if let Some(id) = app.banner_clear_timer.take() {
                g_source_remove(id);
            }
            app.deck_view.status_banner = Some(msg.to_string());
            queue_draw_rect(app.deck_view.list_area, DECK_BANNER_RECT);
            if let Some(ms) = auto_clear_ms {
                app.banner_clear_timer =
                    Some(g_timeout_add(ms, on_clear_deck_banner, ptr::null_mut()));
            }
        }
    });
}

fn clear_review_notice_in(app: &mut AppController) {
    unsafe {
        if let Some(id) = app.review_notice_timer.take() {
            g_source_remove(id);
        }
    }
    app.review_view.notice = None;
}

fn show_review_notice(msg: &str, auto_clear_ms: u32) {
    with_app(|app| unsafe {
        if let Some(id) = app.review_notice_timer.take() {
            g_source_remove(id);
        }
        app.review_view.notice = Some(msg.to_string());
        gtk_widget_queue_draw(app.review_view.bottom_area);
        app.review_notice_timer = Some(g_timeout_add(
            auto_clear_ms,
            on_clear_review_notice,
            ptr::null_mut(),
        ));
    });
}

#[derive(Serialize)]
struct SwapPrefetchPayload<'a> {
    expected_card_id: i64,
    prefetch_next: Option<&'a CardContent>,
}

#[derive(Serialize)]
struct RenderImmediatePayload<'a> {
    current: &'a CardContent,
    next: Option<&'a CardContent>,
}

fn apply_advance_result(res: AdvanceResult) {
    let post = with_app(|app| {
        clear_review_notice_in(app);
        let already_in_review =
            unsafe { gtk_notebook_get_current_page(app.notebook) == PAGE_REVIEW };
        match res {
            AdvanceResult::PrefetchHit {
                shown_card_id,
                counts,
                intervals,
                prefetch_next,
                can_undo,
                deck_name,
            } => {
                app.review_view.stage = ReviewStage::Unflipped;
                app.review_view.deck_name = deck_name;
                app.review_view.counts = counts;
                app.review_view.intervals = intervals;
                app.review_view.can_undo = can_undo;
                app.review_view.page_cur = 1;
                app.review_view.page_total = 1;
                app.review_view.active_card_id = Some(shown_card_id);
                app.review_view.prefetched_card_id = prefetch_next.as_ref().map(|c| c.card_id);
                app.review_view.has_buried_in_deck = false;
                app.pending_focus_timer_start = true;

                unsafe {
                    app.review_view.timer.hide();
                    app.review_view.queue_redraw_bars();
                }

                let raw_payload = serde_json::to_string(&SwapPrefetchPayload {
                    expected_card_id: shown_card_id,
                    prefetch_next: prefetch_next.as_ref(),
                })
                .unwrap_or_else(|_| "{}".to_string());
                let payload = js_safe_json(&raw_payload);
                let defer_switch = !already_in_review;
                app.pending_review_page_switch = defer_switch;
                (
                    app.notebook,
                    format!(
                        "if(window.CardEngine){{window.CardEngine.swapToPrefetched({});}}",
                        payload
                    ),
                    defer_switch,
                )
            }
            AdvanceResult::RenderImmediate {
                current,
                next,
                counts,
                can_undo,
                deck_name,
            } => {
                app.review_view.stage = ReviewStage::Unflipped;
                app.review_view.deck_name = deck_name;
                app.review_view.counts = counts;
                app.review_view.intervals = current.intervals.clone();
                app.review_view.can_undo = can_undo;
                app.review_view.page_cur = 1;
                app.review_view.page_total = 1;
                app.review_view.active_card_id = Some(current.card_id);
                app.review_view.prefetched_card_id = next.as_ref().map(|c| c.card_id);
                app.review_view.has_buried_in_deck = false;
                app.pending_focus_timer_start = true;

                unsafe {
                    app.review_view.timer.hide();
                    app.review_view.queue_redraw_bars();
                }

                let raw_payload = serde_json::to_string(&RenderImmediatePayload {
                    current: &current,
                    next: next.as_ref(),
                })
                .unwrap_or_else(|_| "{}".to_string());
                let payload = js_safe_json(&raw_payload);
                let defer_switch = !already_in_review;
                app.pending_review_page_switch = defer_switch;
                (
                    app.notebook,
                    format!(
                        "if(window.CardEngine){{window.CardEngine.renderImmediate({});}}",
                        payload
                    ),
                    defer_switch,
                )
            }
            AdvanceResult::DeckFinished {
                studied_today,
                can_undo,
                deck_name,
                learn_remaining,
                secs_until_next_learn,
                has_buried,
            } => {
                app.review_view.stage = ReviewStage::Finished;
                app.review_view.deck_name = deck_name;
                app.review_view.can_undo = can_undo;
                app.review_view.page_cur = 1;
                app.review_view.page_total = 1;
                app.review_view.active_card_id = None;
                app.review_view.prefetched_card_id = None;
                app.review_view.has_buried_in_deck = has_buried;
                app.pending_review_page_switch = false;
                app.pending_focus_timer_start = false;

                unsafe {
                    app.review_view.timer.hide();
                    app.review_view.queue_redraw_bars();
                }

                let lang = app.config.language;
                let mut finished_msg = studied_today;
                if learn_remaining > 0 && secs_until_next_learn < 86_400 {
                    let wait_mins = secs_until_next_learn.div_ceil(60).max(1);
                    finished_msg.push('\n');
                    finished_msg.push_str(&lang.deck_finished_next_learn(wait_mins));
                }
                if has_buried {
                    finished_msg.push('\n');
                    finished_msg.push_str(lang.deck_finished_buried_hint());
                }

                let fallback_msg = lang.studied_today_fallback();
                let raw_msg_json = serde_json::to_string(&finished_msg).unwrap_or_else(|_| {
                    serde_json::to_string(fallback_msg).unwrap_or_else(|_| "\"\"".to_string())
                });
                let msg_json = js_safe_json(&raw_msg_json);
                (
                    app.notebook,
                    format!(
                        "if(window.CardEngine){{window.CardEngine.showFinished({});}}",
                        msg_json
                    ),
                    false,
                )
            }
        }
    });

    if let Some((notebook, script, defer_switch)) = post {
        // Release APP RefCell borrow BEFORE switching notebook pages to avoid re-entrant borrow conflicts.
        if defer_switch {
            println!("[EINK] Deferring PAGE_REVIEW switch until RENDER_DONE completes.");
            run_card_js(&script);
        } else {
            unsafe { gtk_notebook_set_current_page(notebook, PAGE_REVIEW) };
            run_card_js(&script);
        }
    }
}

fn handle_deck_action(action: DeckAction) {
    match action {
        DeckAction::None => {}
        DeckAction::RefreshScreen => {
            with_app(|app| app.auto_refresh.reset());
            eink::trigger_full_refresh();
        }
        DeckAction::ExitApp => {
            let ctx = with_app_ref(|app| (app.window, app.config.language, app.sync_rx.is_some()));
            if let Some((win, lang, syncing)) = ctx {
                let body = if syncing {
                    lang.dialog_sync_busy_body()
                } else {
                    lang.dialog_exit_body()
                };
                let picked = unsafe {
                    run_choice_dialog(
                        win,
                        lang,
                        lang.dialog_exit_title(),
                        body,
                        &[
                            (lang.btn_confirm_exit(), RESP_CONFIRM_EXIT),
                            (lang.btn_cancel(), RESP_CANCEL),
                        ],
                    )
                };
                if picked == RESP_CONFIRM_EXIT {
                    shutdown_cleanly();
                }
            } else {
                shutdown_cleanly();
            }
        }
        DeckAction::OpenSettings => open_settings_page(PAGE_DECKS, None),
        DeckAction::Sync => {
            let busy_ctx = with_app_ref(|app| {
                if app.sync_rx.is_some() {
                    Some((app.window, app.config.language, app.sync_cancel.clone()))
                } else {
                    None
                }
            })
            .flatten();
            if let Some((win, lang, cancel_opt)) = busy_ctx {
                let picked = unsafe {
                    run_choice_dialog(
                        win,
                        lang,
                        lang.dialog_sync_busy_title(),
                        lang.dialog_sync_busy_body(),
                        &[
                            (lang.btn_cancel_sync(), RESP_CANCEL_SYNC),
                            (lang.btn_keep_waiting(), RESP_CANCEL),
                        ],
                    )
                };
                if picked == RESP_CANCEL_SYNC {
                    if let Some(cancel) = cancel_opt {
                        cancel.store(true, Ordering::SeqCst);
                    }
                    show_deck_banner(lang.banner_sync_cancelled(), Some(3000));
                }
            } else {
                start_collection_sync(SyncMode::Normal);
            }
        }
        DeckAction::PrevPage => {
            with_app(|app| {
                if app.deck_view.state.prev_page() {
                    unsafe { app.deck_view.queue_redraw_all() };
                }
            });
        }
        DeckAction::NextPage => {
            with_app(|app| {
                if app.deck_view.state.next_page() {
                    unsafe { app.deck_view.queue_redraw_all() };
                }
            });
        }
        DeckAction::ToggleCollapse(full_name) => {
            with_app(|app| {
                app.deck_view.state.toggle_collapse(&full_name);
                unsafe { app.deck_view.queue_redraw_all() };
            });
        }
        DeckAction::SelectDeck(did) => {
            let lang = with_app_ref(|app| app.config.language).unwrap_or_default();
            let result = with_app(|app| {
                if app.sync_rx.is_some() {
                    return Err(app.config.language.banner_sync_in_progress().to_string());
                }
                if !app.anki.is_open() {
                    return Err(app.config.language.banner_db_not_open().to_string());
                }
                app.debouncer.record_transition();
                let res = app.anki.enter_deck(did);
                match &res {
                    Ok(AdvanceResult::DeckFinished { .. }) | Err(_) => {
                        app.needs_clean_refresh = false;
                        app.pending_review_page_switch = false;
                    }
                    Ok(_) => {
                        app.needs_clean_refresh = true;
                    }
                }
                res
            });

            match result {
                Some(Ok(AdvanceResult::DeckFinished {
                    learn_remaining,
                    secs_until_next_learn,
                    has_buried,
                    ..
                })) => {
                    if has_buried {
                        let win = with_app_ref(|app| app.window);
                        if let Some(win) = win {
                            let picked = unsafe {
                                run_choice_dialog(
                                    win,
                                    lang,
                                    lang.dialog_unbury_title(),
                                    lang.dialog_unbury_body(),
                                    &[
                                        (lang.btn_unbury_now(), RESP_UNBURY),
                                        (lang.btn_cancel(), RESP_CANCEL),
                                    ],
                                )
                            };
                            if picked == RESP_UNBURY {
                                match with_app(|app| app.anki.unbury_current_deck()) {
                                    Some(Ok(adv)) => {
                                        let is_finished =
                                            matches!(adv, AdvanceResult::DeckFinished { .. });
                                        if !is_finished {
                                            with_app(|app| app.needs_clean_refresh = true);
                                        }
                                        apply_advance_result(adv);
                                        if is_finished {
                                            schedule_clean_refresh(450);
                                        }
                                    }
                                    Some(Err(e)) => {
                                        schedule_clean_refresh(450);
                                        show_deck_banner(&e, Some(4000));
                                    }
                                    None => {}
                                }
                            } else {
                                show_deck_banner(lang.banner_deck_done(), Some(3000));
                            }
                        }
                    } else if learn_remaining > 0 && secs_until_next_learn < 86_400 {
                        let wait_mins = secs_until_next_learn.div_ceil(60).max(1);
                        let msg = lang.deck_finished_next_learn(wait_mins);
                        show_deck_banner(&msg, Some(4000));
                    } else {
                        show_deck_banner(lang.banner_deck_done(), Some(3000));
                    }
                }
                Some(Ok(adv)) => {
                    apply_advance_result(adv);
                }
                Some(Err(e)) => {
                    show_deck_banner(&e, Some(4000));
                }
                None => {}
            }
        }
    }
}

fn handle_review_action(action: ReviewAction) {
    match action {
        ReviewAction::None => {}
        ReviewAction::BackToDecks => {
            let back_info = with_app(|app| {
                flush_pending_config_save_in(app);
                app.debouncer.record_transition();
                app.needs_clean_refresh = false;
                app.pending_review_page_switch = false;
                app.pending_focus_timer_start = false;
                clear_review_notice_in(app);
                app.review_view.active_card_id = None;
                app.review_view.prefetched_card_id = None;
                unsafe { app.review_view.timer.hide() };
                let cp_err = match app.anki.wal_checkpoint() {
                    Ok(()) => None,
                    Err(e) => {
                        eprintln!("[ANKI] ERROR WAL checkpoint on BackToDecks: {}", e);
                        Some(e)
                    }
                };
                if let Ok(data) = app.anki.get_deck_list_data() {
                    app.deck_view
                        .state
                        .set_data(data.decks, data.total_due, data.studied_today);
                }
                unsafe {
                    app.deck_view.queue_redraw_all();
                }
                (app.notebook, cp_err)
            });
            if let Some((notebook, cp_err)) = back_info {
                unsafe { gtk_notebook_set_current_page(notebook, PAGE_DECKS) };
                run_card_js(
                    "if(window.CardEngine&&window.CardEngine.resetForExit){window.CardEngine.resetForExit();}",
                );
                if let Some(err) = cp_err {
                    show_deck_banner(&err, Some(5000));
                }
            }
            schedule_clean_refresh(450);
        }
        ReviewAction::FlipCard => {
            let wv = with_app(|app| {
                if app.review_view.stage != ReviewStage::Unflipped {
                    return None;
                }
                app.debouncer.record_transition();
                app.pending_focus_timer_start = false;
                clear_review_notice_in(app);
                app.review_view.stage = ReviewStage::Flipped;
                unsafe {
                    app.review_view.timer.hide();
                    app.review_view.queue_redraw_bars();
                }
                Some(app.review_view.webview)
            })
            .flatten();
            if let Some(webview) = wv {
                unsafe {
                    exec_card_script(
                        webview,
                        "if(window.CardEngine){window.CardEngine.flipToAnswer();}",
                    );
                }
            }
        }
        ReviewAction::Rate(rating) => {
            let outcome = with_app(|app| {
                let cid = app.review_view.active_card_id?;
                let prefetched = app.review_view.prefetched_card_id;
                let lang = app.config.language;
                let refresh_interval = app.config.refresh_interval_cards;
                app.debouncer.record_transition();
                let res = app.anki.rate_card(cid, rating, prefetched);
                let recovered = app.anki.take_rate_recovered();
                let leech = app.anki.take_leech_notice();
                let mut auto_gc16 = false;
                if res.is_ok() && app.auto_refresh.record_card_reviewed(refresh_interval) {
                    auto_gc16 = true;
                    if !matches!(res, Ok(AdvanceResult::DeckFinished { .. })) {
                        app.needs_clean_refresh = true;
                    }
                }
                Some((res, recovered, leech, lang, auto_gc16))
            })
            .flatten();

            if let Some((res, recovered, leech, lang, auto_gc16)) = outcome {
                match res {
                    Ok(adv) => {
                        let is_finished = matches!(adv, AdvanceResult::DeckFinished { .. });
                        apply_advance_result(adv);
                        if auto_gc16 && is_finished {
                            schedule_clean_refresh(450);
                        }
                        if recovered {
                            show_review_notice(lang.notice_card_refreshed(), 4000);
                        } else if let Some(notice) = leech {
                            match notice {
                                LeechNotice::Suspended => {
                                    show_review_notice(lang.notice_leech_suspended(), 5000);
                                }
                                LeechNotice::TaggedOnly => {
                                    show_review_notice(lang.notice_leech_tagged(), 4500);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("[ANKI] rate_card error: {}", e);
                        show_review_notice(lang.err_rate_failed(), 4000);
                    }
                }
            }
        }
        ReviewAction::Undo => {
            let res = with_app(|app| app.anki.undo());
            match res {
                Some(Ok(adv)) => apply_advance_result(adv),
                Some(Err(e)) => eprintln!("[ANKI] undo error: {}", e),
                None => {}
            }
        }
        ReviewAction::OpenMenu => {
            let ctx = with_app(|app| {
                app.anki.pause_card_timer();
                unsafe { app.review_view.timer.pause() };
                (
                    app.window,
                    app.config.language,
                    app.review_view.active_card_id.is_some(),
                    app.review_view.has_buried_in_deck,
                )
            });
            if let Some((win, lang, has_active, has_buried)) = ctx {
                let mut choices: Vec<(&str, i32)> = Vec::new();
                if has_active {
                    choices.push((lang.menu_bury(), RESP_BURY));
                    choices.push((lang.menu_suspend(), RESP_SUSPEND));
                }
                if has_buried {
                    choices.push((lang.menu_unbury_deck(), RESP_UNBURY));
                }
                choices.push((lang.menu_refresh(), RESP_REFRESH));
                choices.push((lang.menu_settings(), RESP_SETTINGS));
                choices.push((lang.btn_cancel(), RESP_CANCEL));

                let choice = unsafe {
                    run_choice_dialog(
                        win,
                        lang,
                        lang.menu_title(),
                        lang.menu_subtitle(),
                        &choices,
                    )
                };
                match choice {
                    RESP_BURY => match with_app(|app| app.anki.bury_current()) {
                        Some(Ok(adv)) => {
                            let is_finished = matches!(adv, AdvanceResult::DeckFinished { .. });
                            if !is_finished {
                                with_app(|app| app.needs_clean_refresh = true);
                            }
                            apply_advance_result(adv);
                            if is_finished {
                                schedule_clean_refresh(450);
                            }
                        }
                        Some(Err(e)) => {
                            eprintln!("[ANKI] bury_current error: {}", e);
                            with_app(|app| {
                                app.anki.resume_card_timer();
                                unsafe { app.review_view.timer.resume(on_focus_timer_tick) };
                            });
                            schedule_clean_refresh(450);
                        }
                        None => {}
                    },
                    RESP_SUSPEND => match with_app(|app| app.anki.suspend_current()) {
                        Some(Ok(adv)) => {
                            let is_finished = matches!(adv, AdvanceResult::DeckFinished { .. });
                            if !is_finished {
                                with_app(|app| app.needs_clean_refresh = true);
                            }
                            apply_advance_result(adv);
                            if is_finished {
                                schedule_clean_refresh(450);
                            }
                        }
                        Some(Err(e)) => {
                            eprintln!("[ANKI] suspend_current error: {}", e);
                            with_app(|app| {
                                app.anki.resume_card_timer();
                                unsafe { app.review_view.timer.resume(on_focus_timer_tick) };
                            });
                            schedule_clean_refresh(450);
                        }
                        None => {}
                    },
                    RESP_UNBURY => match with_app(|app| app.anki.unbury_current_deck()) {
                        Some(Ok(adv)) => {
                            let is_finished = matches!(adv, AdvanceResult::DeckFinished { .. });
                            if !is_finished {
                                with_app(|app| app.needs_clean_refresh = true);
                            }
                            apply_advance_result(adv);
                            if is_finished {
                                schedule_clean_refresh(450);
                            }
                        }
                        Some(Err(e)) => {
                            eprintln!("[ANKI] unbury_current_deck error: {}", e);
                            with_app(|app| {
                                app.anki.resume_card_timer();
                                unsafe { app.review_view.timer.resume(on_focus_timer_tick) };
                            });
                            schedule_clean_refresh(450);
                        }
                        None => {}
                    },
                    RESP_REFRESH => {
                        with_app(|app| {
                            app.anki.resume_card_timer();
                            unsafe { app.review_view.timer.resume(on_focus_timer_tick) };
                        });
                        schedule_clean_refresh(450);
                    }
                    RESP_SETTINGS => {
                        // Keep focus timer paused (preserving remaining seconds) while Settings is open
                        open_settings_page(PAGE_REVIEW, None);
                    }
                    _ => {
                        with_app(|app| {
                            app.anki.resume_card_timer();
                            unsafe { app.review_view.timer.resume(on_focus_timer_tick) };
                        });
                    }
                }
            }
        }
    }
}

fn open_settings_page(return_page: i32, custom_status: Option<&str>) {
    let widgets = with_app(|app| {
        flush_pending_config_save_in(app);
        app.pending_review_page_switch = false;
        app.settings_return_page = return_page;
        unsafe {
            app.settings_view.sync_from_config(&app.config, custom_status);
        }
        (app.window, app.notebook)
    });
    if let Some((window, notebook)) = widgets {
        unsafe {
            gtk_notebook_set_current_page(notebook, PAGE_SETTINGS);
            // Clear initial entry focus so Kindle virtual keyboard only opens when tapping an input box
            gtk_window_set_focus(window, ptr::null_mut());
        }
        schedule_clean_refresh(450);
    }
}

fn start_collection_sync(mode: SyncMode) {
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

unsafe extern "C" fn on_choice_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    CHOICE_DIALOG.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                let pad_x = CHOICE_DIALOG_PAD_X;
                let pad_y = CHOICE_DIALOG_PAD_Y;
                let inner_w = st.width - pad_x * 2.0;

                // Pure white paper canvas + crisp 2px pure-black outer frame (zero GTK2 gray dither!)
                fill_white(cr);
                cairo_set_source_rgb(cr, 0.0, 0.0, 0.0);
                cairo_set_line_width(cr, 2.0);
                cairo_rectangle(cr, 1.0, 1.0, st.width - 2.0, st.height - 2.0);
                cairo_stroke(cr);

                let title_bold = !st.lang.is_cjk();
                let title_h = draw_text_wrapped(
                    cr, pad_x, pad_y, inner_w, &st.title, 32.0, title_bold, 0.0,
                ) as f64;

                let btn_count = st.buttons.len();
                let buttons_total_h = if btn_count == 0 {
                    0.0
                } else {
                    (btn_count as f64) * st.btn_h + ((btn_count - 1) as f64) * st.btn_gap
                };
                let max_sep_y = (st.height - 26.0 - buttons_total_h - 20.0).max(pad_y + title_h + 12.0);

                let msg_y = pad_y + title_h + 10.0;
                let allowed_msg_h = (max_sep_y - 18.0 - msg_y).min(st.max_msg_h).max(0.0);
                let msg_h = if st.message.trim().is_empty() || allowed_msg_h <= 1.0 {
                    0.0
                } else {
                    cairo_save(cr);
                    cairo_rectangle(cr, pad_x, msg_y, inner_w, allowed_msg_h);
                    cairo_clip(cr);
                    let drawn_h = draw_text_wrapped(
                        cr, pad_x, msg_y, inner_w, &st.message, 25.0, false, 0.18,
                    ) as f64;
                    cairo_restore(cr);
                    drawn_h.min(allowed_msg_h)
                };

                let sep_y = (msg_y + msg_h + 18.0).min(max_sep_y);
                draw_hline(cr, pad_x, st.width - pad_x, sep_y, 1.5, 0.55);

                let mut cur_y = sep_y + 20.0;
                st.button_rects.clear();
                for (i, (label, resp_id)) in st.buttons.iter().enumerate() {
                    let r = Rect::new(pad_x, cur_y, inner_w, st.btn_h);
                    st.button_rects.push(r);
                    let pressed = st.pressed_idx == Some(i);
                    let is_cancel = *resp_id == RESP_CANCEL;
                    // Use Regular weight for CJK to eliminate FreeType fake-bold blur; static Bold for EN primary!
                    let btn_bold = !is_cancel && !st.lang.is_cjk();
                    let border_gray = if is_cancel { 0.55 } else { 0.0 };
                    let text_gray = if is_cancel { 0.15 } else { 0.0 };
                    let font_px = if is_cancel { 28.0 } else { 30.0 };
                    draw_pill_button(
                        cr,
                        r,
                        label,
                        font_px,
                        btn_bold,
                        border_gray,
                        text_gray,
                        pressed,
                    );
                    cur_y += st.btn_h + st.btn_gap;
                }
            }
        }
    });
    cairo_destroy(cr);
    TRUE
}

unsafe fn is_valid_press_event(event: *mut GdkEventButton) -> bool {
    if event.is_null() {
        return false;
    }
    (*event).type_ == GDK_BUTTON_PRESS
        && is_primary_button_press((*event).type_, (*event).button)
}

unsafe fn is_valid_release_event(event: *mut GdkEventButton) -> bool {
    !event.is_null() && is_primary_button_release((*event).button)
}

unsafe extern "C" fn on_choice_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    let x = (*event).x;
    let y = (*event).y;
    CHOICE_DIALOG.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                let prev = st.pressed_idx;
                st.pressed_idx = st.button_rects.iter().position(|r| r.contains(x, y));
                if st.pressed_idx != prev {
                    if let Some(i) = prev {
                        if let Some(&r) = st.button_rects.get(i) {
                            queue_draw_rect(st.area, r);
                        }
                    }
                    if let Some(i) = st.pressed_idx {
                        if let Some(&r) = st.button_rects.get(i) {
                            queue_draw_rect(st.area, r);
                        }
                    }
                }
            }
        }
    });
    TRUE
}

unsafe extern "C" fn on_choice_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let x = (*event).x;
    let y = (*event).y;
    let picked: Option<(*mut GtkWidget, i32)> = CHOICE_DIALOG.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                let was = st.pressed_idx.take();
                if let Some(idx) = was {
                    if st.button_rects.get(idx).map(|r| r.contains(x, y)).unwrap_or(false) {
                        if let Some((_, resp_id)) = st.buttons.get(idx) {
                            return Some((st.dialog, *resp_id));
                        }
                    }
                    if let Some(&r) = st.button_rects.get(idx) {
                        queue_draw_rect(st.area, r);
                    }
                }
            }
        }
        None
    });
    if let Some((dlg, resp_id)) = picked {
        gtk_dialog_response(dlg, resp_id);
    }
    TRUE
}

/// Pure PangoCairo paper-book modal action sheet (zero GTK2 gray button theme dithering,
/// zero FreeType CJK fake-bold blur, dynamic wrapped message layout).
unsafe fn run_choice_dialog(
    parent: *mut GtkWidget,
    lang: UiLang,
    title: &str,
    message: &str,
    buttons: &[(&str, i32)],
) -> i32 {
    let Some(_modal_guard) = ModalGuard::try_enter(&CHOICE_DIALOG_OPEN) else {
        eprintln!("[UI] Warning: nested run_choice_dialog({:?}) blocked while modal is active", title);
        return RESP_CANCEL;
    };
    let dlg_w: f64 = CHOICE_DIALOG_W;
    let layout = plan_choice_dialog_layout(title, message, buttons.len(), SCREEN_H as f64);
    let est_h = layout.dialog_h;

    let dialog = gtk_dialog_new();
    let d_title = CString::new(format!("L:D_N:dialog_ID:{}_PC:N", eink::APP_ID)).unwrap();
    gtk_window_set_title(dialog, d_title.as_ptr());
    gtk_window_set_transient_for(dialog, parent);
    gtk_window_set_position(dialog, GTK_WIN_POS_CENTER_ON_PARENT);
    gtk_container_set_border_width(dialog, 0);
    gtk_dialog_set_has_separator(dialog, FALSE);

    let action_area = gtk_dialog_get_action_area(dialog);
    if !action_area.is_null() {
        gtk_widget_set_no_show_all(action_area, TRUE);
        gtk_widget_hide(action_area);
    }

    let white = GdkColor {
        pixel: 0,
        red: 0xFFFF,
        green: 0xFFFF,
        blue: 0xFFFF,
    };
    gtk_widget_modify_bg(dialog, GTK_STATE_NORMAL, &white);

    let draw_area = gtk_drawing_area_new();
    gtk_widget_set_size_request(draw_area, dlg_w as i32, est_h as i32);
    gtk_widget_add_events(draw_area, GDK_BUTTON_PRESS_MASK | GDK_BUTTON_RELEASE_MASK);

    let sig_exp = CString::new("expose-event").unwrap();
    g_signal_connect_data(
        draw_area as gpointer,
        sig_exp.as_ptr(),
        Some(std::mem::transmute(on_choice_expose as usize)),
        ptr::null_mut(),
        None,
        0,
    );
    let sig_p = CString::new("button-press-event").unwrap();
    g_signal_connect_data(
        draw_area as gpointer,
        sig_p.as_ptr(),
        Some(std::mem::transmute(on_choice_press as usize)),
        ptr::null_mut(),
        None,
        0,
    );
    let sig_r = CString::new("button-release-event").unwrap();
    g_signal_connect_data(
        draw_area as gpointer,
        sig_r.as_ptr(),
        Some(std::mem::transmute(on_choice_release as usize)),
        ptr::null_mut(),
        None,
        0,
    );

    let content = gtk_dialog_get_content_area(dialog);
    gtk_box_pack_start(content, draw_area, TRUE, TRUE, 0);

    CHOICE_DIALOG.with(|cell| {
        *cell.borrow_mut() = Some(ChoiceDialogState {
            dialog,
            area: draw_area,
            title: title.to_string(),
            message: layout.display_message,
            buttons: buttons.iter().map(|&(l, id)| (l.to_string(), id)).collect(),
            button_rects: Vec::with_capacity(buttons.len()),
            pressed_idx: None,
            lang,
            width: dlg_w,
            height: est_h,
            max_msg_h: layout.max_msg_h,
            btn_h: layout.btn_h,
            btn_gap: layout.btn_gap,
        });
    });

    gtk_widget_show_all(dialog);
    let response = gtk_dialog_run(dialog);
    CHOICE_DIALOG.with(|cell| {
        *cell.borrow_mut() = None;
    });
    gtk_widget_destroy(dialog);

    // Wipe modal dialog frame ghosting cleanly after Xorg finishes repainting underlying view.
    // Skip for RESP_REFRESH (handled explicitly), RESP_CONFIRM_EXIT (exiting), and card-advancing
    // actions (RESP_BURY/SUSPEND/UNBURY), which defer GC16 until the replacement card completes RENDER_DONE.
    if !matches!(
        response,
        RESP_REFRESH | RESP_BURY | RESP_SUSPEND | RESP_UNBURY | RESP_CONFIRM_EXIT
    ) {
        schedule_clean_refresh(450);
    }
    response
}

// ============================================================================
// GTK2 / GLib / WebKitGTK C Callbacks
// ============================================================================

fn push_lifecycle_event(ev: DeviceLifecycleEvent) {
    let q = LIFECYCLE_EVENTS.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut guard) = q.lock() {
        guard.push_back(ev);
    }
    unsafe {
        g_idle_add(on_lifecycle_event_idle, ptr::null_mut());
    }
}

fn ensure_sqlite_tmpdir_exists() {
    if let Ok(dir) = std::env::var("SQLITE_TMPDIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() && trimmed != "/" && trimmed != "/tmp" {
            if let Err(e) = std::fs::create_dir_all(trimmed) {
                eprintln!("[HOST] Warning: failed to create SQLITE_TMPDIR {:?}: {}", trimmed, e);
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

fn shutdown_cleanly() {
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
                eprintln!("[ANKI] ERROR WAL checkpoint during shutdown: {}", e);
            }
            app.anki.close_collection();
        }
        app.signal_pipe_fd = None;
        (app.lipc_watcher.take(), sync_join)
    });
    if let Some((watcher, sync_join)) = cleanup {
        if let Some(handle) = sync_join {
            println!("[HOST] Waiting for cancelled sync worker to exit cleanly...");
            let _ = handle.join();
        }
        if let Some(mut w) = watcher {
            w.stop();
        }
    }
    cleanup_sqlite_tmpdir();
    crate::posix::close_signal_pipe();
    unsafe { gtk_main_quit() };
}

unsafe extern "C" fn on_signal_pipe_ready(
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
    println!(
        "[SIGNAL] Received {} (sig={}); checkpointing DB and exiting cleanly...",
        crate::posix::signal_name(sig),
        sig
    );
    shutdown_cleanly();
    FALSE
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
                with_app(|app| {
                    flush_pending_config_save_in(app);
                    app.review_view.timer.hide();
                    app.anki.pause_card_timer();
                    if app.anki.is_open() {
                        println!(
                            "[LIFECYCLE] Suspending storage (sleep/USB): checkpointing & closing DB..."
                        );
                        if let Err(e) = app.anki.wal_checkpoint() {
                            eprintln!("[LIFECYCLE] ERROR WAL checkpoint before suspend: {}", e);
                        }
                        app.anki.close_collection();
                        app.storage_suspended = true;
                    }
                });
            }
            DeviceLifecycleEvent::ResumeStorage => {
                let resume_adv = with_app(|app| {
                    if !app.storage_suspended || app.anki.is_open() || app.sync_rx.is_some() {
                        return None;
                    }
                    let (col_path, media_dir, media_db) =
                        app.config.get_resolved_collection_paths();
                    if !col_path.exists() {
                        println!(
                            "[LIFECYCLE] Storage resumed, collection not yet present at {:?}",
                            col_path
                        );
                        return None;
                    }
                    println!("[LIFECYCLE] Storage resumed: reopening {:?}...", col_path);
                    match app.anki.open_collection(&col_path, &media_dir, &media_db) {
                        Ok(()) => {
                            app.storage_suspended = false;
                            if let Ok(data) = app.anki.get_deck_list_data() {
                                app.deck_view.state.set_data(
                                    data.decks,
                                    data.total_due,
                                    data.studied_today,
                                );
                            }
                            app.deck_view.queue_redraw_all();
                            let on_review =
                                gtk_notebook_get_current_page(app.notebook) == PAGE_REVIEW;
                            if on_review && app.review_view.active_card_id.is_some() {
                                match app.anki.refresh_current_immediate() {
                                    Ok(adv) => Some(adv),
                                    Err(e) => {
                                        eprintln!(
                                            "[LIFECYCLE] Warning: failed to refresh active card after wake: {}",
                                            e
                                        );
                                        None
                                    }
                                }
                            } else {
                                None
                            }
                        }
                        Err(e) => {
                            eprintln!(
                                "[LIFECYCLE] ERROR reopening collection after wake: {}",
                                e
                            );
                            None
                        }
                    }
                })
                .flatten();

                if let Some(adv) = resume_adv {
                    apply_advance_result(adv);
                }
            }
        }
    }
    FALSE
}

unsafe extern "C" fn on_window_destroy(_w: *mut GtkWidget, _data: gpointer) {
    shutdown_cleanly();
}

unsafe extern "C" fn on_clear_deck_banner(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.banner_clear_timer = None;
        app.deck_view.status_banner = None;
        queue_draw_rect(app.deck_view.list_area, DECK_BANNER_RECT);
    });
    FALSE
}

unsafe extern "C" fn on_clear_review_notice(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.review_notice_timer = None;
        app.review_view.notice = None;
        gtk_widget_queue_draw(app.review_view.bottom_area);
    });
    FALSE
}

unsafe extern "C" fn on_focus_timer_tick(_data: gpointer) -> gboolean {
    let keep = with_app(|app| app.review_view.timer.on_tick()).unwrap_or(false);
    if keep { TRUE } else { FALSE }
}

unsafe extern "C" fn on_timer_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.review_view.timer.draw(cr));
    cairo_destroy(cr);
    TRUE
}

// --- Deck View Callbacks ---

unsafe extern "C" fn on_deck_top_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.deck_view.draw_top(cr, app.config.language));
    cairo_destroy(cr);
    TRUE
}

unsafe extern "C" fn on_deck_top_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    with_app(|app| {
        if app.debouncer.allow() {
            app.deck_view.on_top_press((*event).x, (*event).y);
        }
    });
    TRUE
}

unsafe extern "C" fn on_deck_top_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let act = with_app(|app| app.deck_view.on_top_release((*event).x, (*event).y))
        .unwrap_or(DeckAction::None);
    handle_deck_action(act);
    TRUE
}

unsafe extern "C" fn on_deck_list_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.deck_view.draw_list(cr, app.config.language));
    cairo_destroy(cr);

    // Defer card.html / MathJax WebView warm-up until after the first Deck Browser paint
    let need_warmup = with_app(|app| {
        if !app.webview_warmup_scheduled {
            app.webview_warmup_scheduled = true;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if need_warmup {
        g_idle_add(on_webview_warmup_idle, ptr::null_mut());
    }
    TRUE
}

unsafe extern "C" fn on_deck_list_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    with_app(|app| {
        if app.debouncer.allow() {
            app.deck_view.on_list_press((*event).x, (*event).y);
        }
    });
    TRUE
}

unsafe extern "C" fn on_deck_list_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let act = with_app(|app| app.deck_view.on_list_release((*event).x, (*event).y))
        .unwrap_or(DeckAction::None);
    handle_deck_action(act);
    TRUE
}

unsafe extern "C" fn on_deck_footer_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.deck_view.draw_footer(cr, app.config.language));
    cairo_destroy(cr);
    TRUE
}

unsafe extern "C" fn on_deck_footer_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    with_app(|app| {
        if app.debouncer.allow() {
            app.deck_view.on_footer_press((*event).x, (*event).y);
        }
    });
    TRUE
}

unsafe extern "C" fn on_deck_footer_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let act = with_app(|app| app.deck_view.on_footer_release((*event).x, (*event).y))
        .unwrap_or(DeckAction::None);
    handle_deck_action(act);
    TRUE
}

// --- Review View & Resident Card WebView Callbacks ---

unsafe extern "C" fn on_review_top_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.review_view.draw_top(cr, app.config.language));
    cairo_destroy(cr);
    TRUE
}

unsafe extern "C" fn on_review_top_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    with_app(|app| {
        if app.debouncer.allow() {
            app.review_view.on_top_press((*event).x, (*event).y);
        }
    });
    TRUE
}

unsafe extern "C" fn on_review_top_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let act = with_app(|app| app.review_view.on_top_release((*event).x, (*event).y))
        .unwrap_or(ReviewAction::None);
    handle_review_action(act);
    TRUE
}

unsafe extern "C" fn on_review_bottom_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.review_view.draw_bottom(cr, app.config.language));
    cairo_destroy(cr);
    TRUE
}

unsafe extern "C" fn on_review_bottom_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    with_app(|app| {
        if app.debouncer.allow() {
            app.review_view.on_bottom_press((*event).x, (*event).y);
        }
    });
    TRUE
}

unsafe extern "C" fn on_review_bottom_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let act = with_app(|app| app.review_view.on_bottom_release((*event).x, (*event).y))
        .unwrap_or(ReviewAction::None);
    handle_review_action(act);
    TRUE
}

// GDK-level zero-bar swipe & tap-zone interception on WebKitWebView (0 drag frames!)
// Single-page cards (page_total <= 1) pass pointer events through to WebKit so <details> & [hint:] work.
unsafe extern "C" fn on_card_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return FALSE;
    }
    let intercept = with_app(|app| {
        if !should_intercept_webview_paging(app.review_view.page_total) {
            return false;
        }
        if app.debouncer.allow() {
            app.review_view.on_card_press((*event).x, (*event).y);
        }
        true
    })
    .unwrap_or(false);
    if intercept { TRUE } else { FALSE }
}

unsafe extern "C" fn on_card_motion(
    _w: *mut GtkWidget,
    _event: *mut GdkEventMotion,
    _data: gpointer,
) -> gboolean {
    let intercept = with_app_ref(|app| should_intercept_webview_paging(app.review_view.page_total))
        .unwrap_or(false);
    if intercept { TRUE } else { FALSE }
}

unsafe extern "C" fn on_card_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return FALSE;
    }
    let (intercept, gesture) = with_app(|app| {
        if !should_intercept_webview_paging(app.review_view.page_total) {
            app.review_view.clear_card_drag();
            return (false, CardGesture::None);
        }
        (true, app.review_view.on_card_release((*event).x, (*event).y))
    })
    .unwrap_or((false, CardGesture::None));
    if !intercept {
        return FALSE;
    }
    match gesture {
        CardGesture::PageNext => {
            run_card_js("if(window.CardEngine){window.CardEngine.pageScroll(1);}");
        }
        CardGesture::PagePrev => {
            run_card_js("if(window.CardEngine){window.CardEngine.pageScroll(-1);}");
        }
        CardGesture::None => {}
    }
    TRUE
}

unsafe extern "C" fn on_card_title_notify(
    web_view: *mut GtkWidget,
    _pspec: gpointer,
    _data: gpointer,
) {
    let ptr = webkit_web_view_get_title(web_view);
    if ptr.is_null() {
        return;
    }
    let title = match CStr::from_ptr(ptr).to_str() {
        Ok(s) => s,
        Err(_) => return,
    };
    if !title.starts_with("KA:") {
        return;
    }
    let parts: Vec<&str> = title.splitn(4, ':').collect();
    if parts.len() < 4 {
        return;
    }
    let action = parts[1];
    let token = match parts[2].parse::<u64>() {
        Ok(t) => t,
        Err(_) => return,
    };
    if LAST_CARD_TOKEN.swap(token, Ordering::SeqCst) == token {
        return;
    }
    let payload_str = parts[3];

    match action {
        "CARD_READY" => {
            println!("[CARD] Resident card canvas ready: {}", payload_str);
            // Defer config push & queued scripts via g_idle_add to avoid re-entrant
            // webkit_web_view_execute_script inside notify::title.
            let need_idle = with_app(|app| {
                app.review_view.card_engine_ready = true;
                let was_scheduled = app.card_script_flush_pending;
                app.card_script_flush_pending = true;
                !was_scheduled
            })
            .unwrap_or(false);
            if need_idle {
                g_idle_add(on_card_ready_idle, ptr::null_mut());
            }
        }
        "PAGE_STATE" | "RENDER_DONE" | "FLIP_DONE" => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload_str) {
                if action != "PAGE_STATE" {
                    println!(
                        "[PERF] {} cid={} mode={} ms={}",
                        action,
                        v["card_id"].as_i64().unwrap_or(0),
                        v["mode"].as_str().unwrap_or("-"),
                        v["ms"].as_i64().unwrap_or(-1)
                    );
                }
                let p = v["page"].as_u64().unwrap_or(1) as u32;
                let t = v["total"].as_u64().unwrap_or(1) as u32;
                let post = with_app(|app| {
                    if app.review_view.page_cur != p || app.review_view.page_total != t {
                        app.review_view.page_cur = p;
                        app.review_view.page_total = t;
                        queue_draw_rect(app.review_view.top_area, REVIEW_PAGE_INDICATOR_RECT);
                    }
                    let switch_notebook = if action == "RENDER_DONE" && app.pending_review_page_switch
                    {
                        app.pending_review_page_switch = false;
                        Some(app.notebook)
                    } else {
                        None
                    };
                    let trigger_clean = if action == "RENDER_DONE" && app.needs_clean_refresh {
                        app.needs_clean_refresh = false;
                        true
                    } else {
                        false
                    };
                    if action == "RENDER_DONE" && app.pending_focus_timer_start {
                        app.pending_focus_timer_start = false;
                        if app.review_view.stage == ReviewStage::Unflipped {
                            app.review_view
                                .timer
                                .start_front(app.config.focus_timer_secs, on_focus_timer_tick);
                        }
                    }
                    (switch_notebook, trigger_clean)
                });

                if let Some((switch_notebook, trigger_clean)) = post {
                    if let Some(notebook) = switch_notebook {
                        println!("[EINK] Switching to PAGE_REVIEW atomically on RENDER_DONE.");
                        gtk_notebook_set_current_page(notebook, PAGE_REVIEW);
                    }
                    if trigger_clean {
                        schedule_clean_refresh(450);
                    }
                }
            }
        }
        "PREFETCH_MISS" => {
            println!(
                "[CARD] Prefetch miss reported ({}); scheduling immediate re-render.",
                payload_str
            );
            with_app(|app| {
                app.review_view.prefetched_card_id = None;
            });
            g_idle_add(on_prefetch_miss_idle, ptr::null_mut());
        }
        _ => {}
    }
}

unsafe extern "C" fn on_card_ready_idle(_data: gpointer) -> gboolean {
    push_card_config_to_webview();
    on_flush_card_scripts_idle(ptr::null_mut())
}

unsafe extern "C" fn on_prefetch_miss_idle(_data: gpointer) -> gboolean {
    let res = with_app(|app| {
        if app.anki.is_open() {
            Some(app.anki.refresh_current_immediate())
        } else {
            None
        }
    })
    .flatten();
    match res {
        Some(Ok(adv)) => apply_advance_result(adv),
        Some(Err(e)) => eprintln!("[ANKI] prefetch_miss refresh_current_immediate error: {}", e),
        None => {}
    }
    FALSE
}

// --- Settings & Background Async Sync/Login Callbacks ---

unsafe extern "C" fn on_settings_top_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.settings_view.draw_top(cr));
    cairo_destroy(cr);
    TRUE
}

unsafe extern "C" fn on_settings_top_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    with_app(|app| app.settings_view.on_top_press((*event).x, (*event).y));
    TRUE
}

unsafe extern "C" fn on_settings_top_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let back = with_app(|app| app.settings_view.on_top_release((*event).x, (*event).y))
        .unwrap_or(false);
    if back {
        dismiss_osk_immediately();
        let nav = with_app(|app| {
            flush_pending_config_save_in(app);
            let ret = app.settings_return_page;
            let mut refresh_adv = None;
            if ret == PAGE_DECKS {
                app.deck_view.queue_redraw_all();
            } else if ret == PAGE_REVIEW {
                if app.anki.is_open()
                    && app.review_view.active_card_id.is_some()
                    && app.anki.active_card_id().is_none()
                {
                    match app.anki.refresh_current_immediate() {
                        Ok(adv) => refresh_adv = Some(adv),
                        Err(e) => {
                            eprintln!(
                                "[ANKI] Warning: failed to refresh review card after settings: {}",
                                e
                            );
                        }
                    }
                } else {
                    app.anki.resume_card_timer();
                    if app.config.focus_timer_secs == 0 {
                        app.review_view.timer.hide();
                    } else if app.review_view.stage == ReviewStage::Unflipped {
                        if app.review_view.timer.state.is_paused() {
                            app.review_view.timer.resume(on_focus_timer_tick);
                        } else if app.review_view.timer.state == FocusTimerState::Hidden {
                            app.review_view
                                .timer
                                .start_front(app.config.focus_timer_secs, on_focus_timer_tick);
                        }
                    }
                }
            }
            (app.window, app.notebook, ret, refresh_adv)
        });
        if let Some((window, notebook, ret, refresh_adv)) = nav {
            gtk_window_set_focus(window, ptr::null_mut());
            if let Some(adv) = refresh_adv {
                let is_finished = matches!(adv, AdvanceResult::DeckFinished { .. });
                if !is_finished {
                    with_app(|app| app.needs_clean_refresh = true);
                }
                apply_advance_result(adv);
                if is_finished {
                    schedule_clean_refresh(450);
                }
            } else {
                gtk_notebook_set_current_page(notebook, ret);
                schedule_clean_refresh(450);
            }
        }
    }
    TRUE
}

unsafe fn dismiss_osk_immediately() {
    with_app(|app| {
        if let Some(id) = app.pending_osk_close_timer.take() {
            g_source_remove(id);
        }
    });
    eink::close_keyboard();
}

unsafe extern "C" fn on_osk_close_timeout(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.pending_osk_close_timer = None;
    });
    eink::close_keyboard();
    FALSE
}

unsafe extern "C" fn on_settings_bg_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return FALSE;
    }
    let win = with_app_ref(|app| app.window);
    if let Some(window) = win {
        gtk_window_set_focus(window, ptr::null_mut());
    }
    dismiss_osk_immediately();
    FALSE
}

unsafe extern "C" fn on_entry_focus_in(
    _w: *mut GtkWidget,
    _ev: gpointer,
    _data: gpointer,
) -> gboolean {
    let (on_settings, switched_between_entries) = with_app(|app| {
        let canceled = if let Some(id) = app.pending_osk_close_timer.take() {
            g_source_remove(id);
            true
        } else {
            false
        };
        (
            gtk_notebook_get_current_page(app.notebook) == PAGE_SETTINGS,
            canceled,
        )
    })
    .unwrap_or((false, false));
    if on_settings && !switched_between_entries {
        eink::open_keyboard();
    }
    FALSE
}

unsafe extern "C" fn on_entry_focus_out(
    _w: *mut GtkWidget,
    _ev: gpointer,
    _data: gpointer,
) -> gboolean {
    // Debounce close by 80ms so tapping directly from Email -> Password -> Server
    // cancels the pending close cleanly and never flickers the Kindle OSK.
    with_app(|app| {
        if let Some(id) = app.pending_osk_close_timer.take() {
            g_source_remove(id);
        }
        app.pending_osk_close_timer = Some(g_timeout_add(
            OSK_FOCUS_OUT_DEBOUNCE_MS,
            on_osk_close_timeout,
            ptr::null_mut(),
        ));
    });
    FALSE
}

unsafe extern "C" fn on_entry_activate(entry: *mut GtkWidget, _data: gpointer) {
    enum ActivateNext {
        FocusWidget(*mut GtkWidget),
        Action(SettingsAction),
        None,
    }
    let next = with_app_ref(|app| {
        if entry == app.settings_view.entry_user {
            ActivateNext::FocusWidget(app.settings_view.entry_pass)
        } else if entry == app.settings_view.entry_pass {
            ActivateNext::Action(SettingsAction::Login)
        } else if entry == app.settings_view.entry_server {
            ActivateNext::Action(SettingsAction::SaveServer)
        } else {
            ActivateNext::None
        }
    })
    .unwrap_or(ActivateNext::None);

    match next {
        ActivateNext::FocusWidget(target) => {
            gtk_widget_grab_focus(target);
        }
        ActivateNext::Action(act) => {
            handle_settings_action(act);
        }
        ActivateNext::None => {}
    }
}

unsafe extern "C" fn on_settings_ctrl_expose(
    _w: *mut GtkWidget,
    event: *mut GdkEventExpose,
    _data: gpointer,
) -> gboolean {
    if event.is_null() || (*event).count > 0 {
        return FALSE;
    }
    let cr = gdk_cairo_create((*event).window);
    clip_expose_area(cr, (*event).area);
    with_app_ref(|app| app.settings_view.draw_controls(cr));
    cairo_destroy(cr);
    TRUE
}

unsafe extern "C" fn on_settings_ctrl_press(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_press_event(event) {
        return TRUE;
    }
    let res = with_app(|app| {
        let hit = app.settings_view.on_ctrl_press((*event).x, (*event).y);
        (hit, app.window)
    });
    if let Some((false, window)) = res {
        gtk_window_set_focus(window, ptr::null_mut());
        dismiss_osk_immediately();
    }
    TRUE
}

unsafe extern "C" fn on_settings_ctrl_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let act = with_app(|app| app.settings_view.on_ctrl_release((*event).x, (*event).y))
        .unwrap_or(SettingsAction::None);
    handle_settings_action(act);
    TRUE
}

fn schedule_login_done_idle() {
    unsafe {
        g_idle_add(on_login_done_idle, ptr::null_mut());
    }
}

unsafe fn handle_settings_action(action: SettingsAction) {
    match action {
        SettingsAction::None => {}
        SettingsAction::Login => {
            dismiss_osk_immediately();
            let win = with_app(|app| {
                if app.login_rx.is_some() {
                    return app.window;
                }
                let lang = app.config.language;
                let (user, pass, srv) = app.settings_view.read_credentials();
                app.settings_view
                    .set_status_for_config(&app.config, Some(lang.msg_signing_in()));
                app.login_rx = Some(spawn_login_with_notify(
                    user,
                    pass,
                    srv,
                    lang,
                    schedule_login_done_idle,
                ));
                app.window
            });
            if let Some(window) = win {
                gtk_window_set_focus(window, ptr::null_mut());
            }
        }
        SettingsAction::SaveServer => {
            dismiss_osk_immediately();
            let win = with_app(|app| {
                let (_, _, srv) = app.settings_view.read_credentials();
                app.config.set_custom_sync_server(&srv);
                app.endpoint_fallback.record_success();
                cancel_debounced_config_save_in(app);
                let msg = match app.config.save() {
                    Ok(()) => app.config.language.msg_server_saved(),
                    Err(e) => {
                        eprintln!("[CONFIG] ERROR save server failed: {}", e);
                        app.config.language.err_config_save()
                    }
                };
                app.settings_view.sync_from_config(&app.config, Some(msg));
                app.window
            });
            if let Some(window) = win {
                gtk_window_set_focus(window, ptr::null_mut());
            }
        }
        SettingsAction::Logout => {
            dismiss_osk_immediately();
            let win = with_app(|app| {
                app.config.clear_sync_auth();
                app.endpoint_fallback.record_success();
                cancel_debounced_config_save_in(app);
                let msg = match app.config.save() {
                    Ok(()) => app.config.language.msg_signed_out(),
                    Err(e) => {
                        eprintln!("[CONFIG] ERROR save logout failed: {}", e);
                        app.config.language.err_config_save()
                    }
                };
                app.settings_view.clear_password_entry();
                app.settings_view.set_status_for_config(&app.config, Some(msg));
                app.window
            });
            if let Some(window) = win {
                gtk_window_set_focus(window, ptr::null_mut());
            }
        }
        SettingsAction::FontDown => {
            with_app(|app| {
                let next = app.config.font_size_px.saturating_sub(2).max(MIN_FONT_SIZE_PX);
                app.config.set_font_size_px(next);
                app.settings_view.sync_reading_controls(&app.config);
            });
            schedule_debounced_config_save();
            push_card_config_to_webview();
        }
        SettingsAction::FontUp => {
            with_app(|app| {
                let next = (app.config.font_size_px + 2).min(MAX_FONT_SIZE_PX);
                app.config.set_font_size_px(next);
                app.settings_view.sync_reading_controls(&app.config);
            });
            schedule_debounced_config_save();
            push_card_config_to_webview();
        }
        SettingsAction::SetLang(new_lang) => {
            dismiss_osk_immediately();
            let res = with_app(|app| {
                if app.config.language == new_lang {
                    return (app.window, false);
                }
                let old_default_title = app.config.language.review_default_title();
                app.config.language = new_lang;
                if app.review_view.deck_name == old_default_title {
                    app.review_view.deck_name = new_lang.review_default_title().to_string();
                }
                app.anki.set_ui_lang(new_lang);
                if app.anki.is_open() {
                    if let Ok(data) = app.anki.get_deck_list_data() {
                        app.deck_view.state.set_data(
                            data.decks,
                            data.total_due,
                            data.studied_today,
                        );
                    }
                }
                cancel_debounced_config_save_in(app);
                let save_status = match app.config.save() {
                    Ok(()) => None,
                    Err(e) => {
                        eprintln!("[CONFIG] ERROR save language failed: {}", e);
                        Some(app.config.language.err_config_save())
                    }
                };
                // Preserve any unsaved text typed in entry_server / entry_user / entry_pass
                app.settings_view
                    .sync_language_preserving_entries(&app.config, save_status);
                app.deck_view.queue_redraw_all();
                app.review_view.queue_redraw_bars();
                println!("[CONFIG] Switched UI language -> {}", new_lang.as_code());
                (app.window, true)
            });
            if let Some((window, changed)) = res {
                gtk_window_set_focus(window, ptr::null_mut());
                if changed {
                    push_card_config_to_webview();
                }
            }
        }
        SettingsAction::TimerDown => {
            with_app(|app| {
                let next = app.config.focus_timer_secs.saturating_sub(5);
                app.config.set_focus_timer_secs(next);
                if next == 0 {
                    app.review_view.timer.hide();
                }
                app.settings_view.sync_reading_controls(&app.config);
            });
            schedule_debounced_config_save();
        }
        SettingsAction::TimerUp => {
            with_app(|app| {
                let next = (app.config.focus_timer_secs + 5).min(MAX_FOCUS_TIMER_SECS);
                app.config.set_focus_timer_secs(next);
                app.settings_view.sync_reading_controls(&app.config);
            });
            schedule_debounced_config_save();
        }
    }
}

unsafe fn reopen_collection_and_refresh_decks() {
    with_app(|app| {
        let (col_path, media_dir, media_db) = app.config.get_resolved_collection_paths();
        if col_path.exists() {
            if let Err(e) = app.anki.open_collection(&col_path, &media_dir, &media_db) {
                eprintln!("[SYNC] Failed to reopen collection after sync: {}", e);
            } else if let Ok(data) = app.anki.get_deck_list_data() {
                app.deck_view.state.set_data(
                    data.decks,
                    data.total_due,
                    data.studied_today,
                );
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
                        eprintln!("[CONFIG] ERROR save login token failed: {}", e);
                        let err_msg = app.config.language.err_config_save();
                        app.settings_view.sync_from_config(&app.config, Some(err_msg));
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
                    app.settings_view.set_status_for_config(&app.config, Some(&msg));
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
    if CHOICE_DIALOG_OPEN.load(Ordering::SeqCst) {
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
                            println!(
                                "[SYNC] Repeated errors on cached shard; falling back to {:?}",
                                app.config.effective_sync_server()
                            );
                            if let Err(save_err) = app.config.save() {
                                eprintln!(
                                    "[CONFIG] ERROR saving endpoint fallback reset: {}",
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
                        eprintln!("[SYNC] UI banner error: {}", err);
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
                    println!("[SYNC] Persisting redirected sync endpoint: {}", trimmed);
                    app.config.sync_endpoint_cache = trimmed;
                    if let Err(e) = app.config.save() {
                        eprintln!("[CONFIG] ERROR persisting redirected endpoint: {}", e);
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
