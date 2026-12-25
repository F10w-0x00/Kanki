//! 300 PPI Monochrome Paper-Book Typography & Cairo Drawing Primitives for KPW3 (1072x1448)
use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::ffi::{c_void, CString};
use std::path::Path;
use std::sync::OnceLock;

use crate::config::{
    read_ttf_family_name, resolve_font_overrides, AppConfig, STOCK_KINDLE_CJK_DIRS,
};
use crate::ffi::cairo::*;
use crate::ffi::gtk::{gtk_widget_queue_draw_area, GdkRectangle, GtkWidget};

pub const SCREEN_W: i32 = 1072;
pub const SCREEN_H: i32 = 1448;
pub const TOP_BAR_H: i32 = 84;
pub const BOTTOM_BAR_H: i32 = 128;
pub const DECK_FOOTER_H: i32 = 112;
pub const TIMER_SIZE: i32 = 54;

pub const FONT_FAMILY: &str = "IBM Plex Sans, Songti SC, STSong, Droid Sans Fallback, Serif";
pub const FONT_FAMILY_MONO: &str =
    "IBM Plex Mono, Songti SC, STSong, Droid Sans Fallback, Monospace";

static UI_FONT_SANS: OnceLock<String> = OnceLock::new();
static UI_FONT_MONO: OnceLock<String> = OnceLock::new();

thread_local! {
    /// Cached `PangoFontDescription` handles keyed by `(family, round(px * 10), bold)`
    /// to eliminate per-draw Pango allocation/parsing/free churn on KPW3's Cortex-A9.
    static FONT_DESC_CACHE: RefCell<HashMap<(String, u32, bool), *mut PangoFontDescription>> =
        RefCell::new(HashMap::new());
}

pub fn ui_font_family() -> &'static str {
    UI_FONT_SANS
        .get()
        .map(String::as_str)
        .unwrap_or(FONT_FAMILY)
}

pub fn ui_font_family_mono() -> &'static str {
    UI_FONT_MONO
        .get()
        .map(String::as_str)
        .unwrap_or(FONT_FAMILY_MONO)
}

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

fn register_fontconfig_file(path: &Path) {
    if !path.is_file() {
        return;
    }
    if let Ok(c_path) = CString::new(path.to_string_lossy().as_bytes()) {
        unsafe {
            let ok = FcConfigAppFontAddFile(std::ptr::null_mut(), c_path.as_ptr());
            crate::klog_debug!("FONT", "Fontconfig register {:?} -> {}", path, ok != 0);
        }
    }
}

/// Register bundled static IBM Plex Sans & Mono (SIL OFL 1.1), optional private local user fonts
/// (`<install_dir>/user_fonts/` or `config.ini` `font_*_path`), and stock Kindle CJK fallbacks.
/// Returns dynamic `@font-face` override CSS for the resident card WebView (empty if none).
pub fn register_app_fonts(views_dir: &Path, cfg: &AppConfig) -> String {
    // Register only the 4 bundled faces used by native GTK2/Cairo chrome;
    // WebView cards still load IBMPlexSans-Italic.ttf directly via @font-face in views/card.css.
    let bundled = [
        views_dir.join("fonts/ibm-plex/IBMPlexSans-Regular.ttf"),
        views_dir.join("fonts/ibm-plex/IBMPlexSans-Bold.ttf"),
        views_dir.join("fonts/ibm-plex/IBMPlexMono-Regular.ttf"),
        views_dir.join("fonts/ibm-plex/IBMPlexMono-Bold.ttf"),
    ];
    for p in &bundled {
        register_fontconfig_file(p);
    }

    let install_dir = views_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let overrides = resolve_font_overrides(install_dir, cfg);
    for p in overrides.all_fontconfig_files() {
        register_fontconfig_file(&p);
    }

    // Stock Kindle OS CJK fallback probe (logs presence without bundling proprietary CJK fonts)
    if overrides.cjk.is_none() {
        for dir in STOCK_KINDLE_CJK_DIRS {
            let p = Path::new(dir);
            if p.exists() {
                crate::klog_info!("FONT", "Using stock Kindle CJK font source {:?}", p);
                break;
            }
        }
    }

    let user_sans = overrides
        .sans_regular
        .as_deref()
        .and_then(read_ttf_family_name);
    let user_mono = overrides
        .mono_regular
        .as_deref()
        .and_then(read_ttf_family_name);
    let user_cjk = overrides.cjk.as_deref().and_then(read_ttf_family_name);

    let mut sans_stack = Vec::new();
    if let Some(ref f) = user_sans {
        sans_stack.push(f.as_str());
    }
    sans_stack.push("IBM Plex Sans");
    if let Some(ref f) = user_cjk {
        sans_stack.push(f.as_str());
    }
    sans_stack.push("Songti SC");
    sans_stack.push("STSong");
    sans_stack.push("Droid Sans Fallback");
    sans_stack.push("Serif");
    let _ = UI_FONT_SANS.set(sans_stack.join(", "));

    let mut mono_stack = Vec::new();
    if let Some(ref f) = user_mono {
        mono_stack.push(f.as_str());
    }
    mono_stack.push("IBM Plex Mono");
    if let Some(ref f) = user_cjk {
        mono_stack.push(f.as_str());
    }
    mono_stack.push("Songti SC");
    mono_stack.push("STSong");
    mono_stack.push("Droid Sans Fallback");
    mono_stack.push("Monospace");
    let _ = UI_FONT_MONO.set(mono_stack.join(", "));

    overrides.build_webview_font_css()
}

/// Create an absolute-pixel-sized PangoFontDescription for a specific font family stack.
pub unsafe fn make_font_desc_for(family: &str, px: f64, bold: bool) -> *mut PangoFontDescription {
    let desc = pango_font_description_new();
    let fam = CString::new(family).unwrap_or_else(|_| CString::new("Serif").unwrap());
    pango_font_description_set_family(desc, fam.as_ptr());
    pango_font_description_set_weight(
        desc,
        if bold {
            PANGO_WEIGHT_BOLD
        } else {
            PANGO_WEIGHT_NORMAL
        },
    );
    pango_font_description_set_absolute_size(desc, px * (PANGO_SCALE as f64));
    desc
}

/// Create an owned absolute-pixel-sized PangoFontDescription (DPI-independent on KPW3 X11!).
/// Callers own and must free the returned handle with `pango_font_description_free`.
pub unsafe fn make_font_desc(px: f64, bold: bool) -> *mut PangoFontDescription {
    make_font_desc_for(ui_font_family(), px, bold)
}

/// Return a cached borrowed `PangoFontDescription` handle for draw/measure hot paths.
/// Callers must NOT free the returned handle.
unsafe fn cached_font_desc_for(family: &str, px: f64, bold: bool) -> *mut PangoFontDescription {
    let key = (
        family.to_string(),
        (px * 10.0).round().max(1.0) as u32,
        bold,
    );
    FONT_DESC_CACHE.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(&desc) = map.get(&key) {
            return desc;
        }
        let desc = make_font_desc_for(family, px, bold);
        map.insert(key, desc);
        desc
    })
}

pub unsafe fn fill_white(cr: *mut cairo_t) {
    cairo_set_source_rgb(cr, 1.0, 1.0, 1.0);
    cairo_paint(cr);
}

/// Clip a Cairo context to the dirty `GdkEventExpose::area` rectangle so
/// partial expose events never re-rasterize unchanged regions.
pub unsafe fn clip_expose_area(cr: *mut cairo_t, area: GdkRectangle) {
    if area.width > 0 && area.height > 0 {
        cairo_rectangle(
            cr,
            area.x as f64,
            area.y as f64,
            area.width as f64,
            area.height as f64,
        );
        cairo_clip(cr);
    }
}

/// Queue a scoped `gtk_widget_queue_draw_area` covering `r` plus a small 4px margin
/// for crisp 3px press strokes and rounded corners without repainting the full widget.
pub unsafe fn queue_draw_rect(widget: *mut GtkWidget, r: Rect) {
    let pad = 4.0;
    let x = (r.x - pad).floor().max(0.0) as i32;
    let y = (r.y - pad).floor().max(0.0) as i32;
    let right = (r.x + r.w + pad).ceil() as i32;
    let bottom = (r.y + r.h + pad).ceil() as i32;
    let w = (right - x).max(1);
    let h = (bottom - y).max(1);
    gtk_widget_queue_draw_area(widget, x, y, w, h);
}

pub unsafe fn draw_hline(cr: *mut cairo_t, x1: f64, x2: f64, y: f64, width: f64, gray: f64) {
    cairo_set_source_rgb(cr, gray, gray, gray);
    cairo_set_line_width(cr, width);
    cairo_move_to(cr, x1, y);
    cairo_line_to(cr, x2, y);
    cairo_stroke(cr);
}

pub unsafe fn rounded_rect_path(cr: *mut cairo_t, r: Rect, radius: f64) {
    let rad = radius.min(r.w / 2.0).min(r.h / 2.0);
    cairo_new_path(cr);
    cairo_arc(cr, r.x + r.w - rad, r.y + rad, rad, -PI / 2.0, 0.0);
    cairo_arc(cr, r.x + r.w - rad, r.y + r.h - rad, rad, 0.0, PI / 2.0);
    cairo_arc(cr, r.x + rad, r.y + r.h - rad, rad, PI / 2.0, PI);
    cairo_arc(cr, r.x + rad, r.y + rad, rad, PI, 1.5 * PI);
    cairo_close_path(cr);
}

/// Draw a pure-white E-Ink pill button with crisp 3px pure-black border/underline press feedback
/// (never solid-black area inversion, eliminating 2-frame black-box ghosting on Carta).
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_pill_button(
    cr: *mut cairo_t,
    r: Rect,
    label: &str,
    font_px: f64,
    bold: bool,
    border_gray: f64,
    text_gray: f64,
    pressed: bool,
) {
    rounded_rect_path(cr, r, 8.0);
    cairo_set_source_rgb(cr, 1.0, 1.0, 1.0);
    cairo_fill_preserve(cr);
    if pressed {
        cairo_set_source_rgb(cr, 0.0, 0.0, 0.0);
        cairo_set_line_width(cr, 3.0);
        cairo_stroke(cr);
        draw_hline(cr, r.x + 12.0, r.x + r.w - 12.0, r.y + r.h - 4.5, 3.0, 0.0);
    } else {
        cairo_set_source_rgb(cr, border_gray, border_gray, border_gray);
        cairo_set_line_width(cr, 1.5);
        cairo_stroke(cr);
    }

    let fg = if pressed { 0.0 } else { text_gray };
    draw_text_centered(cr, r, label, font_px, bold, fg);
}

/// Draw a persistent selection toggle pill (solid black when selected; crisp 3px border on press).
pub unsafe fn draw_toggle_pill_button(
    cr: *mut cairo_t,
    r: Rect,
    label: &str,
    font_px: f64,
    bold: bool,
    selected: bool,
    pressed: bool,
) {
    if selected {
        rounded_rect_path(cr, r, 8.0);
        cairo_set_source_rgb(cr, 0.0, 0.0, 0.0);
        cairo_fill_preserve(cr);
        cairo_set_line_width(cr, 1.5);
        cairo_stroke(cr);
        draw_text_centered(cr, r, label, font_px, bold, 1.0);
    } else {
        draw_pill_button(cr, r, label, font_px, bold, 0.0, 0.0, pressed);
    }
}

/// Draw UTF-8 text horizontally centered and vertically centered inside `r` with explicit font family.
pub unsafe fn draw_text_centered_for(
    cr: *mut cairo_t,
    r: Rect,
    text: &str,
    family: &str,
    px: f64,
    bold: bool,
    gray: f64,
) {
    let c_text = match CString::new(text) {
        Ok(s) => s,
        Err(_) => return,
    };
    let layout = pango_cairo_create_layout(cr);
    let desc = cached_font_desc_for(family, px, bold);
    pango_layout_set_font_description(layout, desc);
    pango_layout_set_text(layout, c_text.as_ptr(), -1);
    pango_layout_set_width(layout, ((r.w - 8.0).max(16.0) as i32) * PANGO_SCALE);
    pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_END);
    pango_layout_set_alignment(layout, PANGO_ALIGN_CENTER);

    let mut tw: i32 = 0;
    let mut th: i32 = 0;
    pango_layout_get_pixel_size(layout, &mut tw, &mut th);

    let draw_x = r.x + 4.0;
    let draw_y = r.y + (r.h - th as f64) / 2.0;

    cairo_set_source_rgb(cr, gray, gray, gray);
    cairo_move_to(cr, draw_x, draw_y);
    pango_cairo_show_layout(cr, layout);

    g_object_unref(layout as *mut c_void);
}

/// Draw UTF-8 text horizontally centered and vertically centered inside `r`.
pub unsafe fn draw_text_centered(
    cr: *mut cairo_t,
    r: Rect,
    text: &str,
    px: f64,
    bold: bool,
    gray: f64,
) {
    draw_text_centered_for(cr, r, text, ui_font_family(), px, bold, gray);
}

/// Draw left-aligned wrapped multi-line text starting at `(x, y)` within `max_w`, returning pixel height.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_text_wrapped(
    cr: *mut cairo_t,
    x: f64,
    y: f64,
    max_w: f64,
    text: &str,
    px: f64,
    bold: bool,
    gray: f64,
) -> i32 {
    let c_text = match CString::new(text) {
        Ok(s) => s,
        Err(_) => return 0,
    };
    let layout = pango_cairo_create_layout(cr);
    let desc = cached_font_desc_for(ui_font_family(), px, bold);
    pango_layout_set_font_description(layout, desc);
    pango_layout_set_text(layout, c_text.as_ptr(), -1);
    pango_layout_set_width(layout, (max_w.max(32.0) as i32) * PANGO_SCALE);
    pango_layout_set_wrap(layout, PANGO_WRAP_WORD_CHAR);
    pango_layout_set_alignment(layout, PANGO_ALIGN_LEFT);

    let mut tw: i32 = 0;
    let mut th: i32 = 0;
    pango_layout_get_pixel_size(layout, &mut tw, &mut th);

    cairo_set_source_rgb(cr, gray, gray, gray);
    cairo_move_to(cr, x, y);
    pango_cairo_show_layout(cr, layout);

    g_object_unref(layout as *mut c_void);
    th
}

/// Measure UTF-8 text pixel (width, height) without painting (for exact optical centering).
pub unsafe fn measure_text_px(cr: *mut cairo_t, text: &str, px: f64, bold: bool) -> (i32, i32) {
    let c_text = match CString::new(text) {
        Ok(s) => s,
        Err(_) => return (0, 0),
    };
    let layout = pango_cairo_create_layout(cr);
    let desc = cached_font_desc_for(ui_font_family(), px, bold);
    pango_layout_set_font_description(layout, desc);
    pango_layout_set_text(layout, c_text.as_ptr(), -1);
    let mut tw: i32 = 0;
    let mut th: i32 = 0;
    pango_layout_get_pixel_size(layout, &mut tw, &mut th);
    g_object_unref(layout as *mut c_void);
    (tw, th)
}

/// Draw left-aligned text vertically centered inside `r` with explicit font family.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_text_left_for(
    cr: *mut cairo_t,
    r: Rect,
    text: &str,
    family: &str,
    px: f64,
    bold: bool,
    gray: f64,
    ellipsize: bool,
) -> (i32, i32) {
    let c_text = match CString::new(text) {
        Ok(s) => s,
        Err(_) => return (0, 0),
    };
    let layout = pango_cairo_create_layout(cr);
    let desc = cached_font_desc_for(family, px, bold);
    pango_layout_set_font_description(layout, desc);
    pango_layout_set_text(layout, c_text.as_ptr(), -1);
    if ellipsize {
        pango_layout_set_width(layout, (r.w.max(16.0) as i32) * PANGO_SCALE);
        pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_END);
    }
    pango_layout_set_alignment(layout, PANGO_ALIGN_LEFT);

    let mut tw: i32 = 0;
    let mut th: i32 = 0;
    pango_layout_get_pixel_size(layout, &mut tw, &mut th);

    let draw_y = r.y + (r.h - th as f64) / 2.0;
    cairo_set_source_rgb(cr, gray, gray, gray);
    cairo_move_to(cr, r.x, draw_y);
    pango_cairo_show_layout(cr, layout);

    g_object_unref(layout as *mut c_void);
    (tw, th)
}

/// Draw left-aligned text vertically centered inside `r`, returning pixel width drawn.
pub unsafe fn draw_text_left(
    cr: *mut cairo_t,
    r: Rect,
    text: &str,
    px: f64,
    bold: bool,
    gray: f64,
    ellipsize: bool,
) -> (i32, i32) {
    draw_text_left_for(cr, r, text, ui_font_family(), px, bold, gray, ellipsize)
}

/// Draw right-aligned text vertically centered inside `r` with explicit font family.
pub unsafe fn draw_text_right_for(
    cr: *mut cairo_t,
    r: Rect,
    text: &str,
    family: &str,
    px: f64,
    bold: bool,
    gray: f64,
) {
    let c_text = match CString::new(text) {
        Ok(s) => s,
        Err(_) => return,
    };
    let layout = pango_cairo_create_layout(cr);
    let desc = cached_font_desc_for(family, px, bold);
    pango_layout_set_font_description(layout, desc);
    pango_layout_set_text(layout, c_text.as_ptr(), -1);
    pango_layout_set_width(layout, (r.w.max(16.0) as i32) * PANGO_SCALE);
    pango_layout_set_alignment(layout, PANGO_ALIGN_RIGHT);

    let mut tw: i32 = 0;
    let mut th: i32 = 0;
    pango_layout_get_pixel_size(layout, &mut tw, &mut th);

    let draw_y = r.y + (r.h - th as f64) / 2.0;
    cairo_set_source_rgb(cr, gray, gray, gray);
    cairo_move_to(cr, r.x, draw_y);
    pango_cairo_show_layout(cr, layout);

    g_object_unref(layout as *mut c_void);
}
