//! Pure PangoCairo E-Ink Modal Action Sheet (`ChoiceDialogState` & `run_choice_dialog`).
//! Zero GTK2 gray button theme dithering, zero FreeType CJK fake-bold blur,
//! re-entrancy protected via `ModalGuard`, and bounded strictly within `SCREEN_H - 120`.
use std::cell::RefCell;
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ffi::cairo::*;
use crate::ffi::gtk::*;
use crate::i18n::UiLang;
use crate::logic::{
    is_primary_button_press, is_primary_button_release, plan_choice_dialog_layout, ModalGuard,
    CHOICE_DIALOG_PAD_X, CHOICE_DIALOG_PAD_Y, CHOICE_DIALOG_W,
};
use crate::ui::eink;
use crate::ui::theme::{
    clip_expose_area, draw_hline, draw_pill_button, draw_text_wrapped, fill_white, queue_draw_rect,
    Rect, SCREEN_H,
};

pub const RESP_CANCEL: i32 = 0;
pub const RESP_BURY: i32 = 1;
pub const RESP_SUSPEND: i32 = 2;
pub const RESP_REFRESH: i32 = 3;
pub const RESP_SETTINGS: i32 = 4;
pub const RESP_UNBURY: i32 = 5;
pub const RESP_FULL_DOWNLOAD: i32 = 10;
pub const RESP_FULL_UPLOAD: i32 = 11;
pub const RESP_CANCEL_SYNC: i32 = 20;
pub const RESP_CONFIRM_EXIT: i32 = 30;

static CHOICE_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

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
    static CHOICE_DIALOG: RefCell<Option<ChoiceDialogState>> = const { RefCell::new(None) };
}

pub fn is_choice_dialog_open() -> bool {
    CHOICE_DIALOG_OPEN.load(Ordering::SeqCst)
}

pub unsafe fn is_valid_press_event(event: *mut GdkEventButton) -> bool {
    if event.is_null() {
        return false;
    }
    (*event).type_ == GDK_BUTTON_PRESS && is_primary_button_press((*event).type_, (*event).button)
}

pub unsafe fn is_valid_release_event(event: *mut GdkEventButton) -> bool {
    !event.is_null() && is_primary_button_release((*event).button)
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
                let title_h =
                    draw_text_wrapped(cr, pad_x, pad_y, inner_w, &st.title, 32.0, title_bold, 0.0)
                        as f64;

                let btn_count = st.buttons.len();
                let buttons_total_h = if btn_count == 0 {
                    0.0
                } else {
                    (btn_count as f64) * st.btn_h + ((btn_count - 1) as f64) * st.btn_gap
                };
                let max_sep_y =
                    (st.height - 26.0 - buttons_total_h - 20.0).max(pad_y + title_h + 12.0);

                let msg_y = pad_y + title_h + 10.0;
                let allowed_msg_h = (max_sep_y - 18.0 - msg_y).min(st.max_msg_h).max(0.0);
                let msg_h = if st.message.trim().is_empty() || allowed_msg_h <= 1.0 {
                    0.0
                } else {
                    cairo_save(cr);
                    cairo_rectangle(cr, pad_x, msg_y, inner_w, allowed_msg_h);
                    cairo_clip(cr);
                    let drawn_h = draw_text_wrapped(
                        cr,
                        pad_x,
                        msg_y,
                        inner_w,
                        &st.message,
                        25.0,
                        false,
                        0.18,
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
                    if st
                        .button_rects
                        .get(idx)
                        .map(|r| r.contains(x, y))
                        .unwrap_or(false)
                    {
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
/// zero FreeType CJK fake-bold blur, dynamic bounded wrapped message layout).
pub unsafe fn run_choice_dialog(
    parent: *mut GtkWidget,
    lang: UiLang,
    title: &str,
    message: &str,
    buttons: &[(&str, i32)],
) -> i32 {
    let Some(_modal_guard) = ModalGuard::try_enter(&CHOICE_DIALOG_OPEN) else {
        crate::klog_warn!(
            "UI",
            "Nested run_choice_dialog({:?}) blocked while modal is active",
            title
        );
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

    connect_signal(draw_area, "expose-event", on_choice_expose as usize);
    connect_signal(draw_area, "button-press-event", on_choice_press as usize);
    connect_signal(
        draw_area,
        "button-release-event",
        on_choice_release as usize,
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
        super::schedule_clean_refresh(450);
    }
    response
}
