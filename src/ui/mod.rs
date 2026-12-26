//! Route B Native GTK2/PangoCairo Application Controller
//! Coordinates DeckView (Page 0), ReviewView (Page 1), SettingsView (Page 2),
//! AnkiService (direct rslib), background async sync/login, and Kindle e-ink hardware.
mod actions;
pub mod bridge;
mod callbacks;
pub mod deck_view;
pub mod dialog;
pub mod eink;
pub mod focus_timer;
mod lifecycle;
pub mod review_view;
pub mod settings_view;
pub mod theme;

use std::cell::RefCell;
use std::ffi::CString;
use std::ptr;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::anki::sync::{LoginOutcome, SyncOutcome};
use crate::anki::{AdvanceResult, AnkiService};
use crate::config::{path_to_file_uri, resolve_views_dir, validate_system_clock, AppConfig};
use crate::ffi::gtk::*;
use crate::logic::{
    AutoRefreshCounter, CardScriptQueue, CollectionFileStamp, DebouncedConfigSaver,
    EndpointFallbackTracker, HardwareSuspendMask, TapDebouncer, CONFIG_SAVE_DEBOUNCE_MS,
};
use crate::ui::bridge::exec_card_script;
use crate::ui::deck_view::{DeckView, DECK_BANNER_RECT};
use crate::ui::dialog::{run_choice_dialog, RESP_CANCEL};
use crate::ui::review_view::{ReviewStage, ReviewView};
use crate::ui::settings_view::SettingsView;
use crate::ui::theme::{queue_draw_rect, register_app_fonts, SCREEN_H, SCREEN_W};

pub(super) const PAGE_DECKS: i32 = 0;
pub(super) const PAGE_REVIEW: i32 = 1;
pub(super) const PAGE_SETTINGS: i32 = 2;

thread_local! {
    static APP: RefCell<Option<AppController>> = const { RefCell::new(None) };
}

pub(super) struct AppController {
    pub(super) window: *mut GtkWidget,
    pub(super) notebook: *mut GtkWidget,
    pub(super) deck_view: DeckView,
    pub(super) review_view: ReviewView,
    pub(super) settings_view: SettingsView,

    pub(super) config: AppConfig,
    pub(super) anki: AnkiService,
    pub(super) user_font_css: String,
    pub(super) needs_clean_refresh: bool,
    pub(super) pending_review_page_switch: bool,
    pub(super) pending_focus_timer_start: bool,
    pub(super) auto_refresh: AutoRefreshCounter,
    pub(super) pending_refresh_timer: Option<guint>,
    pub(super) settings_return_page: i32,
    pub(super) pending_card_scripts: CardScriptQueue,
    pub(super) card_script_flush_pending: bool,
    pub(super) webview_warmup_scheduled: bool,
    pub(super) config_saver: DebouncedConfigSaver,
    pub(super) pending_config_save_timer: Option<guint>,

    pub(super) sync_rx: Option<Receiver<SyncOutcome>>,
    pub(super) sync_cancel: Option<Arc<AtomicBool>>,
    pub(super) sync_join: Option<JoinHandle<()>>,
    pub(super) endpoint_fallback: EndpointFallbackTracker,
    pub(super) login_rx: Option<Receiver<LoginOutcome>>,
    pub(super) banner_clear_timer: Option<guint>,
    pub(super) review_notice_timer: Option<guint>,
    pub(super) pending_osk_close_timer: Option<guint>,
    pub(super) signal_pipe_fd: Option<i32>,
    pub(super) signal_watch_id: Option<guint>,
    pub(super) lipc_watcher: Option<eink::LipcWatcher>,
    pub(super) storage_suspended: bool,
    pub(super) hardware_suspend_mask: Arc<HardwareSuspendMask>,
    pub(super) pending_resume_retry_timer: Option<guint>,
    pub(super) resume_retry_attempts: u8,
    pub(super) suspended_col_stamp: Option<CollectionFileStamp>,
    pub(super) suspended_card_elapsed_ms: u128,
    pub(super) debouncer: TapDebouncer,
}

pub(super) fn with_app<F, R>(f: F) -> Option<R>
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

pub(super) fn with_app_ref<F, R>(f: F) -> Option<R>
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
    crate::log::init_runtime_logger();
    let prev_panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        crate::klog_error!("PANIC", "Unhandled panic: {}", info);
        crate::log::flush_to_persistent();
        prev_panic_hook(info);
    }));
    crate::klog_info!(
        "HOST",
        "Starting Kanki — Native GTK2/Cairo + MathJax Host (Kindle PW3 1072x1448 @ 300 PPI)"
    );

    if let Err(e) = crate::posix::install_sigchld_auto_reap() {
        crate::klog_warn!("HOST", "SIGCHLD auto-reap install warning: {}", e);
    }
    lifecycle::ensure_sqlite_tmpdir_exists();

    let config = AppConfig::load();
    let clock_err = validate_system_clock(std::time::SystemTime::now()).err();
    let (col_path, media_path, media_db_path) = config.get_resolved_collection_paths();
    let mut anki = AnkiService::new();
    anki.set_ui_lang(config.language);

    crate::klog_info!("HOST", "Collection path: {:?}", col_path);
    if let Some(ref err) = clock_err {
        crate::klog_error!("HOST", "FATAL system clock check failed: {}", err);
    } else if col_path.exists() {
        if let Err(e) = anki.open_collection(&col_path, &media_path, &media_db_path) {
            crate::klog_warn!("ANKI", "Could not open collection: {}", e);
        }
    } else {
        crate::klog_info!(
            "ANKI",
            "Collection not found at {:?}; waiting for sync or test DB.",
            col_path
        );
    }

    let views_dir = resolve_views_dir();
    let user_font_css = register_app_fonts(&views_dir, &config);
    let card_uri = path_to_file_uri(&views_dir.join("card.html"));

    unsafe {
        if std::env::var("DISPLAY")
            .map(|v| v.is_empty())
            .unwrap_or(true)
        {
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

        connect_signal(window, "destroy", lifecycle::on_window_destroy as usize);

        let notebook = gtk_notebook_new();
        gtk_notebook_set_show_tabs(notebook, FALSE);
        gtk_notebook_set_show_border(notebook, FALSE);
        gtk_widget_modify_bg(notebook, GTK_STATE_NORMAL, &white);

        let mut deck_view = DeckView::new(
            callbacks::on_deck_top_expose,
            callbacks::on_deck_top_press,
            callbacks::on_deck_top_release,
            callbacks::on_deck_list_expose,
            callbacks::on_deck_list_press,
            callbacks::on_deck_list_release,
            callbacks::on_deck_footer_expose,
            callbacks::on_deck_footer_press,
            callbacks::on_deck_footer_release,
        );

        let review_view = ReviewView::new(
            config.language,
            &card_uri,
            callbacks::on_review_top_expose,
            callbacks::on_review_top_press,
            callbacks::on_review_top_release,
            callbacks::on_timer_expose,
            callbacks::on_card_title_notify,
            callbacks::on_card_press,
            callbacks::on_card_motion,
            callbacks::on_card_release,
            callbacks::on_review_bottom_expose,
            callbacks::on_review_bottom_press,
            callbacks::on_review_bottom_release,
        );

        let mut settings_view = SettingsView::new(
            callbacks::on_settings_top_expose,
            callbacks::on_settings_top_press,
            callbacks::on_settings_top_release,
            callbacks::on_settings_bg_press,
            callbacks::on_entry_focus_in,
            callbacks::on_entry_focus_out,
            callbacks::on_entry_activate,
            callbacks::on_settings_ctrl_expose,
            callbacks::on_settings_ctrl_press,
            callbacks::on_settings_ctrl_release,
        );

        if clock_err.is_some() {
            deck_view.status_banner = Some(config.language.err_system_clock_title().to_string());
        } else if anki.is_open() {
            if let Ok(data) = anki.get_deck_list_data() {
                deck_view
                    .state
                    .set_data(data.decks, data.total_due, data.studied_today);
            }
        }
        settings_view.sync_from_config(&config, None);

        gtk_notebook_append_page(notebook, deck_view.root, ptr::null_mut());
        gtk_notebook_append_page(notebook, review_view.root, ptr::null_mut());
        gtk_notebook_append_page(notebook, settings_view.root, ptr::null_mut());
        gtk_container_add(window, notebook);

        let hardware_suspend_mask = Arc::new(HardwareSuspendMask::new());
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
                hardware_suspend_mask: Arc::clone(&hardware_suspend_mask),
                pending_resume_retry_timer: None,
                resume_retry_attempts: 0,
                suspended_col_stamp: None,
                suspended_card_elapsed_ms: 0,
                debouncer: TapDebouncer::default(),
            });
        });

        gtk_widget_show_all(window);
        gtk_notebook_set_current_page(notebook, PAGE_DECKS);
        if let Some(err) = clock_err {
            crate::klog_error!(
                "HOST",
                "Showing system clock error dialog and exiting cleanly: {}",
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
            crate::klog_info!("HOST", "Exited cleanly after pre-1970 RTC guard.");
            crate::log::flush_to_persistent();
            return;
        }
        // Register POSIX SIGTERM/SIGINT/SIGHUP self-pipe into GLib main loop
        match crate::posix::init_signal_pipe() {
            Ok(sig_fd) => {
                let ch = g_io_channel_unix_new(sig_fd);
                if !ch.is_null() {
                    let watch_id = g_io_add_watch(
                        ch,
                        G_IO_IN,
                        lifecycle::on_signal_pipe_ready,
                        ptr::null_mut(),
                    );
                    g_io_channel_unref(ch);
                    with_app(|app| {
                        app.signal_pipe_fd = Some(sig_fd);
                        app.signal_watch_id = Some(watch_id);
                    });
                    crate::klog_info!(
                        "HOST",
                        "POSIX signal self-pipe attached to GLib loop (fd={}).",
                        sig_fd
                    );
                }
            }
            Err(e) => crate::klog_warn!("HOST", "POSIX signal pipe warning: {}", e),
        }

        // Start Kindle LIPC powerd/volumd sleep & USB unmount watchers (no-op off-device)
        let watcher =
            eink::start_lifecycle_watchers(hardware_suspend_mask, lifecycle::push_lifecycle_event);
        with_app(|app| {
            app.lipc_watcher = Some(watcher);
        });

        // Clean cold-start GC16 flash after Xorg settles initial Deck Browser (avoids EPDC collision)
        schedule_clean_refresh(450);
        crate::klog_info!(
            "HOST",
            "Native GTK2/Cairo window shown. Entering gtk_main()..."
        );
        gtk_main();
        lifecycle::shutdown_cleanly();
        crate::klog_info!("HOST", "Cleanly exited gtk_main().");
        crate::log::flush_to_persistent();
    }
}

// ============================================================================
// Coordinated Controller Helpers (Never hold RefCell across execute_script/dialog!)
// ============================================================================

pub(super) fn run_card_js(script: &str) {
    let action = with_app(|app| {
        unsafe { app.review_view.ensure_card_canvas_loaded() };
        if app.review_view.card_engine_ready && app.pending_card_scripts.is_empty() {
            (Some(app.review_view.webview), false)
        } else {
            app.pending_card_scripts.enqueue(script.to_string());
            let need_idle = app.review_view.card_engine_ready && !app.card_script_flush_pending;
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

pub(super) fn schedule_debounced_config_save() {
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

pub(super) fn flush_pending_config_save_in(app: &mut AppController) {
    unsafe {
        if let Some(id) = app.pending_config_save_timer.take() {
            g_source_remove(id);
        }
    }
    if let Some(Err(e)) = app.config_saver.flush_with(|| app.config.save()) {
        crate::klog_error!("CONFIG", "Debounced config save failed: {}", e);
        let err_msg = app.config.language.err_config_save();
        unsafe {
            app.settings_view
                .set_status_for_config(&app.config, Some(err_msg));
        }
    }
}

pub(super) fn cancel_debounced_config_save_in(app: &mut AppController) {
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

pub(super) unsafe extern "C" fn on_flush_card_scripts_idle(_data: gpointer) -> gboolean {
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

pub(super) fn push_card_config_to_webview() {
    let info = with_app_ref(|app| {
        let script = bridge::build_set_config_script(
            app.config.font_size_px,
            app.config.language,
            &app.user_font_css,
        );
        (
            app.review_view.card_engine_ready,
            app.review_view.webview,
            script,
        )
    });
    if let Some((true, wv, script)) = info {
        unsafe { exec_card_script(wv, &script) };
    }
}

/// Debounced hardware GC16 clean refresh (waits delay_ms so GTK2/WebKit finishes painting first).
pub(super) fn schedule_clean_refresh(delay_ms: u32) {
    with_app(|app| unsafe {
        if let Some(id) = app.pending_refresh_timer.take() {
            g_source_remove(id);
        }
        app.pending_refresh_timer = Some(g_timeout_add(
            delay_ms,
            on_scheduled_clean_refresh,
            ptr::null_mut(),
        ));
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

pub(super) fn show_deck_banner(msg: &str, auto_clear_ms: Option<u32>) {
    with_app(|app| unsafe {
        if let Some(id) = app.banner_clear_timer.take() {
            g_source_remove(id);
        }
        app.deck_view.status_banner = Some(msg.to_string());
        queue_draw_rect(app.deck_view.list_area, DECK_BANNER_RECT);
        if let Some(ms) = auto_clear_ms {
            app.banner_clear_timer = Some(g_timeout_add(
                ms,
                callbacks::on_clear_deck_banner,
                ptr::null_mut(),
            ));
        }
    });
}

pub(super) fn clear_review_notice_in(app: &mut AppController) {
    unsafe {
        if let Some(id) = app.review_notice_timer.take() {
            g_source_remove(id);
        }
    }
    app.review_view.notice = None;
}

pub(super) fn show_review_notice(msg: &str, auto_clear_ms: u32) {
    with_app(|app| unsafe {
        if let Some(id) = app.review_notice_timer.take() {
            g_source_remove(id);
        }
        app.review_view.notice = Some(msg.to_string());
        gtk_widget_queue_draw(app.review_view.bottom_area);
        app.review_notice_timer = Some(g_timeout_add(
            auto_clear_ms,
            callbacks::on_clear_review_notice,
            ptr::null_mut(),
        ));
    });
}

pub(super) fn apply_advance_result(res: AdvanceResult) {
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

                let script =
                    bridge::build_swap_prefetched_script(shown_card_id, prefetch_next.as_ref());
                let defer_switch = !already_in_review;
                app.pending_review_page_switch = defer_switch;
                (app.notebook, script, defer_switch)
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

                let script = bridge::build_render_immediate_script(&current, next.as_ref());
                let defer_switch = !already_in_review;
                app.pending_review_page_switch = defer_switch;
                (app.notebook, script, defer_switch)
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

                let script = bridge::build_show_finished_script(
                    &finished_msg,
                    lang.studied_today_fallback(),
                );
                (app.notebook, script, false)
            }
        }
    });

    if let Some((notebook, script, defer_switch)) = post {
        // Release APP RefCell borrow BEFORE switching notebook pages to avoid re-entrant borrow conflicts.
        if defer_switch {
            crate::klog_debug!(
                "EINK",
                "Deferring PAGE_REVIEW switch until RENDER_DONE completes."
            );
            run_card_js(&script);
        } else {
            unsafe { gtk_notebook_set_current_page(notebook, PAGE_REVIEW) };
            run_card_js(&script);
        }
    }
}

pub(super) fn open_settings_page(return_page: i32, custom_status: Option<&str>) {
    let widgets = with_app(|app| {
        flush_pending_config_save_in(app);
        app.pending_review_page_switch = false;
        app.settings_return_page = return_page;
        unsafe {
            app.settings_view
                .sync_from_config(&app.config, custom_status);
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
