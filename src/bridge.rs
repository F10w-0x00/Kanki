//! Pure-Rust Host<->WebView CardEngine JS Bridge
//! - `KA:<ACTION>:<TOKEN>:<JSON>` title-signal parser with monotonic token dedup
//! - Zero-copy `Serialize` JS script builders with ES5-safe `js_safe_json` escaping
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::anki::CardContent;
use crate::i18n::UiLang;
pub use crate::logic::js_safe_json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardBridgeEvent {
    CardReady {
        raw_payload: String,
    },
    PageState {
        page: u32,
        total: u32,
    },
    RenderDone {
        card_id: i64,
        mode: String,
        ms: i64,
        page: u32,
        total: u32,
    },
    FlipDone {
        card_id: i64,
        mode: String,
        ms: i64,
        page: u32,
        total: u32,
    },
    PrefetchMiss {
        raw_payload: String,
    },
}

/// Parse a WebView `document.title` bridge message (`KA:<ACTION>:<TOKEN>:<JSON>`),
/// deduplicating repeated notifications via `last_token`.
pub fn parse_card_title_signal(title: &str, last_token: &AtomicU64) -> Option<CardBridgeEvent> {
    if !title.starts_with("KA:") {
        return None;
    }
    let parts: Vec<&str> = title.splitn(4, ':').collect();
    if parts.len() < 4 {
        return None;
    }
    let action = parts[1];
    let token = parts[2].parse::<u64>().ok()?;
    if last_token.swap(token, Ordering::SeqCst) == token {
        return None;
    }
    let payload_str = parts[3];

    match action {
        "CARD_READY" => Some(CardBridgeEvent::CardReady {
            raw_payload: payload_str.to_string(),
        }),
        "PAGE_STATE" => {
            let v: serde_json::Value = serde_json::from_str(payload_str).ok()?;
            Some(CardBridgeEvent::PageState {
                page: v["page"].as_u64().unwrap_or(1) as u32,
                total: v["total"].as_u64().unwrap_or(1) as u32,
            })
        }
        "RENDER_DONE" => {
            let v: serde_json::Value = serde_json::from_str(payload_str).ok()?;
            Some(CardBridgeEvent::RenderDone {
                card_id: v["card_id"].as_i64().unwrap_or(0),
                mode: v["mode"].as_str().unwrap_or("-").to_string(),
                ms: v["ms"].as_i64().unwrap_or(-1),
                page: v["page"].as_u64().unwrap_or(1) as u32,
                total: v["total"].as_u64().unwrap_or(1) as u32,
            })
        }
        "FLIP_DONE" => {
            let v: serde_json::Value = serde_json::from_str(payload_str).ok()?;
            Some(CardBridgeEvent::FlipDone {
                card_id: v["card_id"].as_i64().unwrap_or(0),
                mode: v["mode"].as_str().unwrap_or("-").to_string(),
                ms: v["ms"].as_i64().unwrap_or(-1),
                page: v["page"].as_u64().unwrap_or(1) as u32,
                total: v["total"].as_u64().unwrap_or(1) as u32,
            })
        }
        "PREFETCH_MISS" => Some(CardBridgeEvent::PrefetchMiss {
            raw_payload: payload_str.to_string(),
        }),
        _ => None,
    }
}

#[derive(Serialize)]
struct CardConfigPayload<'a> {
    font_size_px: u32,
    lang: &'a str,
    user_font_css: &'a str,
}

#[derive(Serialize)]
struct SwapPrefetchPayload<'a> {
    expected_card_id: i64,
    prefetch_next: Option<&'a CardContent>,
}

#[derive(Serialize)]
struct RenderImmediatePayload<'a> {
    current: &'a CardContent,
    next: Option<&'a CardContent>,
}

pub fn build_set_config_script(font_size_px: u32, lang: UiLang, user_font_css: &str) -> String {
    let raw = serde_json::to_string(&CardConfigPayload {
        font_size_px,
        lang: lang.as_code(),
        user_font_css,
    })
    .unwrap_or_else(|_| "{}".to_string());
    let json = js_safe_json(&raw);
    format!(
        "if(window.CardEngine){{window.CardEngine.setConfig({});}}",
        json
    )
}

pub fn build_swap_prefetched_script(
    expected_card_id: i64,
    prefetch_next: Option<&CardContent>,
) -> String {
    let raw = serde_json::to_string(&SwapPrefetchPayload {
        expected_card_id,
        prefetch_next,
    })
    .unwrap_or_else(|_| "{}".to_string());
    let payload = js_safe_json(&raw);
    format!(
        "if(window.CardEngine){{window.CardEngine.swapToPrefetched({});}}",
        payload
    )
}

pub fn build_render_immediate_script(
    current: &CardContent,
    next: Option<&CardContent>,
) -> String {
    let raw = serde_json::to_string(&RenderImmediatePayload { current, next })
        .unwrap_or_else(|_| "{}".to_string());
    let payload = js_safe_json(&raw);
    format!(
        "if(window.CardEngine){{window.CardEngine.renderImmediate({});}}",
        payload
    )
}

pub fn build_show_finished_script(message: &str, fallback_msg: &str) -> String {
    let raw_msg_json = serde_json::to_string(message).unwrap_or_else(|_| {
        serde_json::to_string(fallback_msg).unwrap_or_else(|_| "\"\"".to_string())
    });
    let msg_json = js_safe_json(&raw_msg_json);
    format!(
        "if(window.CardEngine){{window.CardEngine.showFinished({});}}",
        msg_json
    )
}

pub fn build_flip_to_answer_script() -> &'static str {
    "if(window.CardEngine){window.CardEngine.flipToAnswer();}"
}

pub fn build_page_scroll_script(delta: i32) -> &'static str {
    if delta >= 0 {
        "if(window.CardEngine){window.CardEngine.pageScroll(1);}"
    } else {
        "if(window.CardEngine){window.CardEngine.pageScroll(-1);}"
    }
}

pub fn build_reset_for_exit_script() -> &'static str {
    "if(window.CardEngine&&window.CardEngine.resetForExit){window.CardEngine.resetForExit();}"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_card_title_signal_parses_all_events_and_deduplicates_tokens() {
        let last = AtomicU64::new(0);

        assert_eq!(parse_card_title_signal("Kanki Card Canvas", &last), None);
        assert_eq!(parse_card_title_signal("KA:INVALID", &last), None);

        let ready = parse_card_title_signal("KA:CARD_READY:1:{\"engine\":\"mathjax\"}", &last);
        assert_eq!(
            ready,
            Some(CardBridgeEvent::CardReady {
                raw_payload: "{\"engine\":\"mathjax\"}".to_string()
            })
        );
        // Duplicate token must be dropped
        assert_eq!(
            parse_card_title_signal("KA:CARD_READY:1:{\"engine\":\"mathjax\"}", &last),
            None
        );

        let rendered = parse_card_title_signal(
            "KA:RENDER_DONE:2:{\"card_id\":42,\"mode\":\"immediate\",\"ms\":185,\"page\":1,\"total\":3}",
            &last,
        );
        assert_eq!(
            rendered,
            Some(CardBridgeEvent::RenderDone {
                card_id: 42,
                mode: "immediate".to_string(),
                ms: 185,
                page: 1,
                total: 3,
            })
        );

        let flipped = parse_card_title_signal(
            "KA:FLIP_DONE:3:{\"card_id\":42,\"ms\":12,\"page\":1,\"total\":2}",
            &last,
        );
        assert_eq!(
            flipped,
            Some(CardBridgeEvent::FlipDone {
                card_id: 42,
                mode: "-".to_string(),
                ms: 12,
                page: 1,
                total: 2,
            })
        );

        let paged = parse_card_title_signal("KA:PAGE_STATE:4:{\"page\":2,\"total\":2}", &last);
        assert_eq!(paged, Some(CardBridgeEvent::PageState { page: 2, total: 2 }));

        let miss = parse_card_title_signal(
            "KA:PREFETCH_MISS:5:{\"expected_card_id\":99}",
            &last,
        );
        assert_eq!(
            miss,
            Some(CardBridgeEvent::PrefetchMiss {
                raw_payload: "{\"expected_card_id\":99}".to_string()
            })
        );
    }

    #[test]
    fn script_builders_escape_es5_separators_and_script_close_tags() {
        let card = CardContent {
            card_id: 77,
            question_html: "Q\u{2028}</script>".to_string(),
            answer_html: "A\u{2029}ok".to_string(),
            css: ".c{content:\"\u{2028}\";}".to_string(),
            intervals: ["1m".into(), "10m".into(), "1d".into(), "4d".into()],
        };
        let render_js = build_render_immediate_script(&card, None);
        assert!(render_js.contains("window.CardEngine.renderImmediate("));
        assert!(!render_js.contains('\u{2028}'));
        assert!(!render_js.contains('\u{2029}'));
        assert!(!render_js.contains("</"));
        assert!(render_js.contains("<\\/script>"));

        let swap_js = build_swap_prefetched_script(77, Some(&card));
        assert!(swap_js.contains("window.CardEngine.swapToPrefetched("));
        assert!(!swap_js.contains('\u{2028}'));

        let cfg_js = build_set_config_script(44, UiLang::Zh, "@font-face{}\u{2029}");
        assert!(cfg_js.contains("window.CardEngine.setConfig("));
        assert!(cfg_js.contains("\"lang\":\"zh\""));
        assert!(!cfg_js.contains('\u{2029}'));

        let fin_js = build_show_finished_script("Done\u{2028}</script>", "Fallback");
        assert!(fin_js.contains("window.CardEngine.showFinished("));
        assert!(!fin_js.contains('\u{2028}'));
        assert!(!fin_js.contains("</"));

        assert!(build_flip_to_answer_script().contains("flipToAnswer()"));
        assert!(build_page_scroll_script(1).contains("pageScroll(1)"));
        assert!(build_page_scroll_script(-1).contains("pageScroll(-1)"));
        assert!(build_reset_for_exit_script().contains("resetForExit()"));
    }
}
