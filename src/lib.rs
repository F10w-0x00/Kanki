//! Kanki pure-Rust core library (testable on host via `cargo test --lib`)
pub mod anki;
pub mod bridge;
pub mod config;
pub mod i18n;
pub mod log;
pub mod logic;
pub mod posix;

#[cfg(test)]
mod host_integration_tests;
