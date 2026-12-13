//! Kanki Binary Entry Point
mod ffi;
mod ui;

pub(crate) use kanki::{
    anki, bridge, config, i18n, klog_debug, klog_error, klog_info, klog_warn, log, logic, posix,
};

fn main() {
    ui::run_application();
}
