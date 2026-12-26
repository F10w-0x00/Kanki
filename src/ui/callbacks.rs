//! GTK2 / GDK / WebKitGTK Event & Timer C Callbacks
use std::ffi::CStr;
use std::ptr;
use std::sync::atomic::AtomicU64;

use crate::anki::{AdvanceResult, ResumeCardOutcome};
use crate::ffi::cairo::{cairo_destroy, gdk_cairo_create};
use crate::ffi::gtk::*;
use crate::ffi::webkit::webkit_web_view_get_title;
use crate::logic::{
    should_intercept_webview_paging, CardGesture, FocusTimerState, OSK_FOCUS_OUT_DEBOUNCE_MS,
};
use crate::ui::actions::{handle_deck_action, handle_review_action, handle_settings_action};
use crate::ui::bridge::{self, CardBridgeEvent};
use crate::ui::deck_view::{DeckAction, DECK_BANNER_RECT};
use crate::ui::dialog::{is_valid_press_event, is_valid_release_event};
use crate::ui::eink;
use crate::ui::review_view::{ReviewAction, ReviewStage, REVIEW_PAGE_INDICATOR_RECT};
use crate::ui::settings_view::SettingsAction;
use crate::ui::theme::{clip_expose_area, queue_draw_rect};

use super::{
    apply_advance_result, flush_pending_config_save_in, on_flush_card_scripts_idle,
    push_card_config_to_webview, run_card_js, schedule_clean_refresh, with_app, with_app_ref,
    PAGE_DECKS, PAGE_REVIEW, PAGE_SETTINGS,
};

static LAST_CARD_TOKEN: AtomicU64 = AtomicU64::new(0);

pub(super) unsafe extern "C" fn on_webview_warmup_idle(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.review_view.ensure_card_canvas_loaded();
    });
    FALSE
}

pub(super) unsafe extern "C" fn on_clear_deck_banner(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.banner_clear_timer = None;
        app.deck_view.status_banner = None;
        queue_draw_rect(app.deck_view.list_area, DECK_BANNER_RECT);
    });
    FALSE
}

pub(super) unsafe extern "C" fn on_clear_review_notice(_data: gpointer) -> gboolean {
    with_app(|app| {
        app.review_notice_timer = None;
        app.review_view.notice = None;
        gtk_widget_queue_draw(app.review_view.bottom_area);
    });
    FALSE
}

pub(super) unsafe extern "C" fn on_focus_timer_tick(_data: gpointer) -> gboolean {
    let keep = with_app(|app| app.review_view.timer.on_tick()).unwrap_or(false);
    if keep {
        TRUE
    } else {
        FALSE
    }
}

pub(super) unsafe extern "C" fn on_timer_expose(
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

pub(super) unsafe extern "C" fn on_deck_top_expose(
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

pub(super) unsafe extern "C" fn on_deck_top_press(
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

pub(super) unsafe extern "C" fn on_deck_top_release(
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

pub(super) unsafe extern "C" fn on_deck_list_expose(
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

pub(super) unsafe extern "C" fn on_deck_list_press(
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

pub(super) unsafe extern "C" fn on_deck_list_release(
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

pub(super) unsafe extern "C" fn on_deck_footer_expose(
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

pub(super) unsafe extern "C" fn on_deck_footer_press(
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

pub(super) unsafe extern "C" fn on_deck_footer_release(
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

pub(super) unsafe extern "C" fn on_review_top_expose(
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

pub(super) unsafe extern "C" fn on_review_top_press(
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

pub(super) unsafe extern "C" fn on_review_top_release(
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

pub(super) unsafe extern "C" fn on_review_bottom_expose(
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

pub(super) unsafe extern "C" fn on_review_bottom_press(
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

pub(super) unsafe extern "C" fn on_review_bottom_release(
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
pub(super) unsafe extern "C" fn on_card_press(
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
    if intercept {
        TRUE
    } else {
        FALSE
    }
}

pub(super) unsafe extern "C" fn on_card_motion(
    _w: *mut GtkWidget,
    _event: *mut GdkEventMotion,
    _data: gpointer,
) -> gboolean {
    let intercept = with_app_ref(|app| should_intercept_webview_paging(app.review_view.page_total))
        .unwrap_or(false);
    if intercept {
        TRUE
    } else {
        FALSE
    }
}

pub(super) unsafe extern "C" fn on_card_release(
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
        (
            true,
            app.review_view.on_card_release((*event).x, (*event).y),
        )
    })
    .unwrap_or((false, CardGesture::None));
    if !intercept {
        return FALSE;
    }
    match gesture {
        CardGesture::PageNext => {
            run_card_js(bridge::build_page_scroll_script(1));
        }
        CardGesture::PagePrev => {
            run_card_js(bridge::build_page_scroll_script(-1));
        }
        CardGesture::None => {}
    }
    TRUE
}

pub(super) unsafe extern "C" fn on_card_title_notify(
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
    let Some(ev) = bridge::parse_card_title_signal(title, &LAST_CARD_TOKEN) else {
        return;
    };

    match ev {
        CardBridgeEvent::CardReady { raw_payload } => {
            crate::klog_info!("CARD", "Resident card canvas ready: {}", raw_payload);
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
        CardBridgeEvent::PageState { page, total } => {
            with_app(|app| {
                if app.review_view.page_cur != page || app.review_view.page_total != total {
                    app.review_view.page_cur = page;
                    app.review_view.page_total = total;
                    queue_draw_rect(app.review_view.top_area, REVIEW_PAGE_INDICATOR_RECT);
                }
            });
        }
        CardBridgeEvent::RenderDone {
            card_id,
            mode,
            ms,
            page,
            total,
        } => {
            crate::klog_info!(
                "PERF",
                "RENDER_DONE cid={} mode={} ms={}",
                card_id,
                mode,
                ms
            );
            let post = with_app(|app| {
                if app.review_view.page_cur != page || app.review_view.page_total != total {
                    app.review_view.page_cur = page;
                    app.review_view.page_total = total;
                    queue_draw_rect(app.review_view.top_area, REVIEW_PAGE_INDICATOR_RECT);
                }
                let switch_notebook = if app.pending_review_page_switch {
                    app.pending_review_page_switch = false;
                    Some(app.notebook)
                } else {
                    None
                };
                let trigger_clean = if app.needs_clean_refresh {
                    app.needs_clean_refresh = false;
                    true
                } else {
                    false
                };
                if app.pending_focus_timer_start {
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
                    crate::klog_debug!(
                        "EINK",
                        "Switching to PAGE_REVIEW atomically on RENDER_DONE."
                    );
                    gtk_notebook_set_current_page(notebook, PAGE_REVIEW);
                }
                if trigger_clean {
                    schedule_clean_refresh(450);
                }
            }
        }
        CardBridgeEvent::FlipDone {
            card_id,
            mode,
            ms,
            page,
            total,
        } => {
            crate::klog_info!("PERF", "FLIP_DONE cid={} mode={} ms={}", card_id, mode, ms);
            with_app(|app| {
                if app.review_view.page_cur != page || app.review_view.page_total != total {
                    app.review_view.page_cur = page;
                    app.review_view.page_total = total;
                    queue_draw_rect(app.review_view.top_area, REVIEW_PAGE_INDICATOR_RECT);
                }
            });
        }
        CardBridgeEvent::PrefetchMiss { raw_payload } => {
            crate::klog_warn!(
                "CARD",
                "Prefetch miss reported ({}); scheduling immediate re-render.",
                raw_payload
            );
            with_app(|app| {
                app.review_view.prefetched_card_id = None;
            });
            g_idle_add(on_prefetch_miss_idle, ptr::null_mut());
        }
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
        Some(Err(e)) => {
            crate::klog_error!(
                "ANKI",
                "prefetch_miss refresh_current_immediate error: {}",
                e
            );
        }
        None => {}
    }
    FALSE
}

// --- Settings View Callbacks ---

pub(super) unsafe extern "C" fn on_settings_top_expose(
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

pub(super) unsafe extern "C" fn on_settings_top_press(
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

pub(super) unsafe extern "C" fn on_settings_top_release(
    _w: *mut GtkWidget,
    event: *mut GdkEventButton,
    _data: gpointer,
) -> gboolean {
    if !is_valid_release_event(event) {
        return TRUE;
    }
    let back =
        with_app(|app| app.settings_view.on_top_release((*event).x, (*event).y)).unwrap_or(false);
    if back {
        dismiss_osk_immediately();
        let nav = with_app(|app| {
            flush_pending_config_save_in(app);
            let ret = app.settings_return_page;
            let mut refresh_adv = None;
            if ret == PAGE_DECKS {
                app.deck_view.queue_redraw_all();
            } else if ret == PAGE_REVIEW {
                if let (true, Some(active_cid), true) = (
                    app.anki.is_open(),
                    app.review_view.active_card_id,
                    app.anki.active_card_id().is_none(),
                ) {
                    let saved_elapsed = app.suspended_card_elapsed_ms;
                    app.suspended_card_elapsed_ms = 0;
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
                            app.review_view.counts = counts;
                            app.review_view.intervals = intervals;
                            app.review_view.can_undo = can_undo;
                            app.review_view.deck_name = deck_name;
                            if !prefetched_still_valid {
                                app.review_view.prefetched_card_id = None;
                            }
                            app.review_view.queue_redraw_bars();
                            if app.config.focus_timer_secs == 0 {
                                app.review_view.timer.hide();
                            } else if app.review_view.stage == ReviewStage::Unflipped {
                                if app.review_view.timer.state.is_paused() {
                                    app.review_view.timer.resume(on_focus_timer_tick);
                                } else if app.review_view.timer.state == FocusTimerState::Hidden {
                                    app.review_view.timer.start_front(
                                        app.config.focus_timer_secs,
                                        on_focus_timer_tick,
                                    );
                                }
                            }
                        }
                        Ok(ResumeCardOutcome::Rerender(adv)) => refresh_adv = Some(*adv),
                        Err(e) => {
                            crate::klog_warn!(
                                "ANKI",
                                "Failed to resume review card after settings: {}",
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

pub(super) unsafe fn dismiss_osk_immediately() {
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

pub(super) unsafe extern "C" fn on_settings_bg_press(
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

pub(super) unsafe extern "C" fn on_entry_focus_in(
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

pub(super) unsafe extern "C" fn on_entry_focus_out(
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

pub(super) unsafe extern "C" fn on_entry_activate(entry: *mut GtkWidget, _data: gpointer) {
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

pub(super) unsafe extern "C" fn on_settings_ctrl_expose(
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

pub(super) unsafe extern "C" fn on_settings_ctrl_press(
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

pub(super) unsafe extern "C" fn on_settings_ctrl_release(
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
