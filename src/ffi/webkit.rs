//! Minimal WebKitGTK 1.0 C-FFI bindings (card canvas only)
use std::ffi::{c_char, c_int};

use super::gtk::{gpointer, GtkWidget};

pub enum WebKitWebSettings {}

/// WebKitGTK 1.0 `<webkit/webkitglobals.h>` `WebKitCacheModel` enum values:
/// 0 = `WEBKIT_CACHE_MODEL_DEFAULT` (maps to `WEB_BROWSER`),
/// 1 = `WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER` (disables heavy page/resource cache),
/// 2 = `WEBKIT_CACHE_MODEL_WEB_BROWSER`,
/// 3 = `WEBKIT_CACHE_MODEL_DOCUMENT_BROWSER`.
pub const WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER: c_int = 1;

extern "C" {
    pub fn webkit_set_cache_model(cache_model: c_int);
    pub fn webkit_get_cache_model() -> c_int;
    pub fn webkit_web_view_new() -> *mut GtkWidget;
    pub fn webkit_web_view_get_settings(web_view: *mut GtkWidget) -> *mut WebKitWebSettings;
    pub fn webkit_web_view_load_uri(web_view: *mut GtkWidget, uri: *const c_char);
    pub fn webkit_web_view_get_title(web_view: *mut GtkWidget) -> *const c_char;
    pub fn webkit_web_view_execute_script(web_view: *mut GtkWidget, script: *const c_char);
    pub fn g_object_set(object: gpointer, first_property_name: *const c_char, ...);
}
