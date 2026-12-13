//! High-Level User Action Dispatchers (Deck Browser, Review Session, Settings)
//! Never holds the `APP` RefCell borrow across WebView JS execution or modal `gtk_dialog_run`.
use std::ptr;
use std::sync::atomic::Ordering;

use crate::anki::sync::{spawn_login_with_notify, SyncMode};
use crate::anki::{AdvanceResult, LeechNotice};
use crate::config::{MAX_FOCUS_TIMER_SECS, MAX_FONT_SIZE_PX, MIN_FONT_SIZE_PX};
use crate::ffi::gtk::{gtk_notebook_set_current_page, gtk_window_set_focus};
use crate::ui::bridge::{self, exec_card_script};
use crate::ui::callbacks::{dismiss_osk_immediately, on_focus_timer_tick};
use crate::ui::deck_view::DeckAction;
use crate::ui::dialog::{
    run_choice_dialog, RESP_BURY, RESP_CANCEL, RESP_CANCEL_SYNC, RESP_CONFIRM_EXIT, RESP_REFRESH,
    RESP_SETTINGS, RESP_SUSPEND, RESP_UNBURY,
};
use crate::ui::eink;
use crate::ui::lifecycle::{schedule_login_done_idle, shutdown_cleanly, start_collection_sync};
use crate::ui::review_view::{ReviewAction, ReviewStage};
use crate::ui::settings_view::SettingsAction;

use super::{
    apply_advance_result, cancel_debounced_config_save_in, clear_review_notice_in,
    flush_pending_config_save_in, open_settings_page, push_card_config_to_webview, run_card_js,
    schedule_clean_refresh, schedule_debounced_config_save, show_deck_banner, show_review_notice,
    with_app, with_app_ref, PAGE_DECKS, PAGE_REVIEW,
};

pub(super) fn handle_deck_action(action: DeckAction) {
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

pub(super) fn handle_review_action(action: ReviewAction) {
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
                        crate::klog_error!("ANKI", "WAL checkpoint on BackToDecks failed: {}", e);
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
                run_card_js(bridge::build_reset_for_exit_script());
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
                    exec_card_script(webview, bridge::build_flip_to_answer_script());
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
                        crate::klog_error!("ANKI", "rate_card error: {}", e);
                        show_review_notice(lang.err_rate_failed(), 4000);
                    }
                }
            }
        }
        ReviewAction::Undo => {
            let res = with_app(|app| app.anki.undo());
            match res {
                Some(Ok(adv)) => apply_advance_result(adv),
                Some(Err(e)) => crate::klog_error!("ANKI", "undo error: {}", e),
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
                            crate::klog_error!("ANKI", "bury_current error: {}", e);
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
                            crate::klog_error!("ANKI", "suspend_current error: {}", e);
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
                            crate::klog_error!("ANKI", "unbury_current_deck error: {}", e);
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

pub(super) unsafe fn handle_settings_action(action: SettingsAction) {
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
                        crate::klog_error!("CONFIG", "Save server failed: {}", e);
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
                        crate::klog_error!("CONFIG", "Save logout failed: {}", e);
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
                        crate::klog_error!("CONFIG", "Save language failed: {}", e);
                        Some(app.config.language.err_config_save())
                    }
                };
                // Preserve any unsaved text typed in entry_server / entry_user / entry_pass
                app.settings_view
                    .sync_language_preserving_entries(&app.config, save_status);
                app.deck_view.queue_redraw_all();
                app.review_view.queue_redraw_bars();
                crate::klog_info!("CONFIG", "Switched UI language -> {}", new_lang.as_code());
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
