//! UI Host<->WebView JS Bridge facade.
//! Re-exports the pure-Rust testable parser and script builders from `crate::bridge`
//! alongside WebKitGTK execution helpers.
pub use crate::bridge::{
    build_flip_to_answer_script, build_page_scroll_script, build_render_immediate_script,
    build_reset_for_exit_script, build_set_config_script, build_show_finished_script,
    build_swap_prefetched_script, parse_card_title_signal, CardBridgeEvent,
};
pub use crate::ui::review_view::exec_card_script;
