//! Kanki Binary Entry Point
mod ffi;
mod ui;

pub(crate) use kanki::{anki, config, i18n, logic, posix};

fn main() {
    ui::run_application();
}
