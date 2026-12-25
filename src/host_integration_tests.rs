//! Cross-module pure-Rust host integration tests (executed automatically by `cargo test --lib --locked`).
//! Exercises public APIs across `config`, `log`, `bridge`, `logic`, `i18n`, and `anki` end-to-end
//! without linking ARMEL-only GTK2/WebKit FFI.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::{Duration, Instant, SystemTime};

use anki::collection::CollectionBuilder;
use anki::notetype::NotetypeKind;
use anki::scheduler::answering::Rating;

use crate::anki::{cached_rslib_i18n, AdvanceResult, AnkiService, CardContent, ResumeCardOutcome};
use crate::bridge::{
    build_page_scroll_script, build_render_immediate_script, build_set_config_script,
    build_swap_prefetched_script, parse_card_title_signal, validate_script_for_c_ffi,
    CardBridgeEvent,
};
use crate::config::{path_to_file_uri, resolve_views_dir_with, AppConfig};
use crate::i18n::UiLang;
use crate::log::{format_login_start_message, LogLevel, SessionLogger};
use crate::logic::{
    plan_choice_dialog_layout, AutoRefreshCounter, CardScriptQueue, DebouncedConfigSaver,
    EndpointFallbackTracker, ModalGuard, TapDebouncer,
};

fn make_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kanki_integ_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create integration temp dir");
    dir
}

fn wal_len(col_path: &Path) -> u64 {
    let mut os = col_path.as_os_str().to_os_string();
    os.push("-wal");
    fs::metadata(PathBuf::from(os))
        .map(|m| m.len())
        .unwrap_or(0)
}

#[test]
fn config_views_logger_and_bridge_pipeline_integration() {
    let root = make_temp_dir("cfg_log_bridge");

    // 1. Atomic config persistence + INI CR/LF/NUL sanitization round-trip
    let cfg_path = root.join("config.ini");
    let mut cfg = AppConfig::default_at(cfg_path.clone());
    cfg.set_custom_sync_server("https://sync.example.org\r\nhkey=injected\0");
    cfg.sync_endpoint_cache = "https://sync7.ankiweb.net/\nfont_size_px=12".to_string();
    cfg.set_font_size_px(44);
    cfg.language = UiLang::Zh;
    cfg.save().expect("atomic config save must succeed");

    let reloaded = AppConfig::load_from_path(cfg_path);
    assert_eq!(
        reloaded.sync_server,
        "https://sync.example.orghkey=injected"
    );
    assert!(!reloaded.sync_server.contains(['\r', '\n', '\0']));
    assert!(
        reloaded.hkey.is_empty(),
        "injected hkey line must not exist"
    );
    assert_eq!(
        reloaded.sync_endpoint_cache,
        "https://sync7.ankiweb.net/font_size_px=12"
    );
    assert_eq!(reloaded.font_size_px, 44);
    assert_eq!(reloaded.language, UiLang::Zh);

    // 2. Sibling views dir resolution + percent-encoded file:// URI
    let exe_dir = root.join("bin dir #1");
    let sibling_views = exe_dir.join("views");
    let device_views = root.join("device_views");
    fs::create_dir_all(&sibling_views).expect("create sibling views");
    fs::create_dir_all(&device_views).expect("create device views");
    fs::write(sibling_views.join("card.html"), "<html></html>").expect("write sibling card.html");
    fs::write(device_views.join("card.html"), "<html></html>").expect("write device card.html");

    let resolved = resolve_views_dir_with(None, Some(&exe_dir), &device_views, &root);
    assert_eq!(resolved, sibling_views);
    let uri = path_to_file_uri(&resolved.join("card.html"));
    assert!(uri.starts_with("file://"));
    assert!(uri.contains("bin%20dir%20%231/views/card.html"));

    // 3. Structured session logger PII redaction + kanki.log.prev rotation across sessions
    let log_dir = root.join("logs");
    let ram_log = root.join("ram.log");
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000);
    let mut session1 = SessionLogger::new(
        LogLevel::Info,
        4096,
        Some(ram_log.clone()),
        Some(log_dir.clone()),
        false,
    );
    let login_msg = format_login_start_message("student.stem@university.edu", "AnkiWeb");
    session1.log_at(now, LogLevel::Info, "SYNC", &login_msg);
    session1.flush_to_persistent().expect("flush session 1");

    let mut session2 = SessionLogger::new(
        LogLevel::Info,
        4096,
        Some(ram_log),
        Some(log_dir.clone()),
        false,
    );
    session2.log_at(now, LogLevel::Warn, "UI", "Second session start");
    session2.flush_to_persistent().expect("flush session 2");

    let prev_text = fs::read_to_string(log_dir.join("kanki.log.prev")).expect("read rotated prev");
    let curr_text = fs::read_to_string(log_dir.join("kanki.log")).expect("read current log");
    assert!(prev_text.contains("s***@university.edu"));
    assert!(!prev_text.contains("student.stem@university.edu"));
    assert!(curr_text.contains("Second session start"));

    // 4. Host->WebView script construction + C FFI NUL validation + title signal round-trip
    let card = CardContent {
        card_id: 9001,
        question_html: "Solve \\(\\int_0^1 x^2\\,dx\\)\u{2028}</script>\0".to_string(),
        answer_html: "\\(\\frac{1}{3}\\)\u{2029}".to_string(),
        css: ".card{font-size:44px;}".to_string(),
        intervals: ["1m".into(), "10m".into(), "1d".into(), "4d".into()],
    };
    let render_js = build_render_immediate_script(&card, None);
    assert!(validate_script_for_c_ffi(&render_js).is_ok());

    let last_token = AtomicU64::new(0);
    let evt = parse_card_title_signal(
        "KA:RENDER_DONE:1:{\"card_id\":9001,\"mode\":\"immediate\",\"ms\":42,\"page\":1,\"total\":2}",
        &last_token,
    );
    assert_eq!(
        evt,
        Some(CardBridgeEvent::RenderDone {
            card_id: 9001,
            mode: "immediate".to_string(),
            ms: 42,
            page: 1,
            total: 2,
        })
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dialog_debounce_queue_and_endpoint_fallback_integration() {
    // 1. Queue Host->WebView commands before CARD_READY and validate drained FIFO scripts
    let mut queue = CardScriptQueue::default();
    let card = CardContent {
        card_id: 101,
        question_html: "Q101".to_string(),
        answer_html: "A101".to_string(),
        css: String::new(),
        intervals: ["1m".into(), "10m".into(), "1d".into(), "4d".into()],
    };
    queue.enqueue(build_set_config_script(42, UiLang::En, ""));
    queue.enqueue(build_render_immediate_script(&card, None));
    queue.enqueue(build_page_scroll_script(1).to_string());
    assert_eq!(queue.len(), 3);

    let last_token = AtomicU64::new(0);
    assert_eq!(
        parse_card_title_signal("KA:CARD_READY:1:{\"engine\":\"mathjax\"}", &last_token),
        Some(CardBridgeEvent::CardReady {
            raw_payload: "{\"engine\":\"mathjax\"}".to_string(),
        })
    );
    let drained = queue.drain_all();
    assert_eq!(drained.len(), 3);
    assert!(drained[0].contains("setConfig("));
    assert!(drained[1].contains("renderImmediate("));
    assert!(drained[2].contains("pageScroll(1)"));
    for js in &drained {
        assert!(validate_script_for_c_ffi(js).is_ok());
    }

    // 2. Post-transition tap debouncer + 20-card GC16 refresh cadence + config save coalescing
    let mut debouncer = TapDebouncer::default();
    let t0 = Instant::now();
    debouncer.record_transition_at(t0);
    assert!(!debouncer.allow_at(t0 + Duration::from_millis(200)));
    assert!(debouncer.allow_at(t0 + Duration::from_millis(300)));

    let mut refresh = AutoRefreshCounter::default();
    let mut triggered = 0usize;
    for _ in 0..40 {
        if refresh.record_card_reviewed(20) {
            triggered += 1;
        }
    }
    assert_eq!(triggered, 2);

    let mut saver = DebouncedConfigSaver::default();
    for _ in 0..5 {
        saver.mark_dirty();
    }
    let mut writes = 0usize;
    assert!(matches!(
        saver.flush_with(|| -> Result<(), ()> {
            writes += 1;
            Ok(())
        }),
        Some(Ok(()))
    ));
    assert_eq!(writes, 1);

    // 3. Nested modal guard + bounded choice dialog + shard endpoint fallback reset
    static INTEG_MODAL: AtomicBool = AtomicBool::new(false);
    {
        let _guard = ModalGuard::try_enter(&INTEG_MODAL).expect("enter outer modal");
        assert!(ModalGuard::try_enter(&INTEG_MODAL).is_none());
        let long_err = "Sync server response detail. ".repeat(45);
        let layout = plan_choice_dialog_layout("Sync Conflict", &long_err, 3, 1448.0);
        assert!(layout.dialog_h <= 1448.0 - 120.0);
        assert!(layout.buttons_bottom_y <= layout.dialog_h);
    }
    assert!(ModalGuard::try_enter(&INTEG_MODAL).is_some());

    let mut cfg = AppConfig::default_at(PathBuf::from("integ_fallback.ini"));
    cfg.sync_server = "https://sync.ankiweb.net/".to_string();
    cfg.sync_endpoint_cache = "https://sync9.ankiweb.net/".to_string();
    let mut fallback = EndpointFallbackTracker::default();
    assert!(!fallback.record_error(!cfg.sync_endpoint_cache.is_empty()));
    assert!(fallback.record_error(!cfg.sync_endpoint_cache.is_empty()));
    assert!(cfg.clear_sync_endpoint_cache());
    assert_eq!(cfg.effective_sync_server(), "https://sync.ankiweb.net/");
}

#[test]
fn anki_collection_review_undo_isolation_and_wal_integration() {
    let dir = make_temp_dir("anki_review_wal");
    let col_path = dir.join("collection.anki2");
    let media_dir = dir.join("collection.media");
    let media_db = dir.join("collection.media.db2");
    fs::create_dir_all(&media_dir).expect("create media dir");

    // Seed two decks via official rslib CollectionBuilder before opening AnkiService
    let (math_id, phys_id) = {
        let mut builder = CollectionBuilder::new(&col_path);
        builder.set_media_paths(&media_dir, &media_db);
        builder.set_tr(cached_rslib_i18n(UiLang::En));
        let mut col = builder.build().expect("seed collection");
        let math = col
            .get_or_create_normal_deck("STEM::Math")
            .expect("math deck");
        let phys = col
            .get_or_create_normal_deck("STEM::Physics")
            .expect("phys deck");
        let basic = col
            .get_all_notetypes()
            .expect("notetypes")
            .into_iter()
            .find(|nt| matches!(nt.config.kind(), NotetypeKind::Normal) && nt.fields.len() >= 2)
            .expect("basic notetype");
        for i in 1..=2 {
            let mut n1 = basic.new_note();
            n1.set_field(0, format!("Math Q{} \\(x^{}\\)", i, i))
                .unwrap();
            n1.set_field(1, format!("Math A{}", i)).unwrap();
            col.add_note(&mut n1, math.id).unwrap();

            let mut n2 = basic.new_note();
            n2.set_field(0, format!("Phys Q{} \\ce{{H2O}}", i)).unwrap();
            n2.set_field(1, format!("Phys A{}", i)).unwrap();
            col.add_note(&mut n2, phys.id).unwrap();
        }
        col.close(None).expect("close seeded collection");
        (math.id.0, phys.id.0)
    };

    let mut svc = AnkiService::new();
    svc.open_collection(&col_path, &media_dir, &media_db)
        .expect("open collection via AnkiService");

    let deck_data = svc.get_deck_list_data().expect("deck list");
    assert_eq!(deck_data.total_due, 4);

    // Switching decks must NOT pollute undo stack
    let _ = svc.enter_deck(math_id).expect("enter math");
    assert!(!svc.can_undo());
    let (phys_c1, phys_c2) = match svc.enter_deck(phys_id).expect("enter phys") {
        AdvanceResult::RenderImmediate {
            current,
            next,
            can_undo,
            ..
        } => {
            assert!(!can_undo, "deck switch must not enable undo");
            let render_js = build_render_immediate_script(&current, next.as_ref());
            assert!(validate_script_for_c_ffi(&render_js).is_ok());
            (current.card_id, next.expect("second phys card").card_id)
        }
        other => panic!("Expected RenderImmediate on enter_deck, got {:?}", other),
    };
    assert!(!svc.can_undo());
    assert_eq!(
        wal_len(&col_path),
        0,
        "WAL must be truncated after deck switch"
    );

    // Rating c1 as Easy hits prefetch c2 and checkpoints WAL to 0 bytes
    match svc
        .rate_card(phys_c1, Rating::Easy, Some(phys_c2))
        .expect("rate phys_c1")
    {
        AdvanceResult::PrefetchHit {
            shown_card_id,
            prefetch_next,
            can_undo,
            ..
        } => {
            assert_eq!(shown_card_id, phys_c2);
            assert!(can_undo);
            let swap_js = build_swap_prefetched_script(shown_card_id, prefetch_next.as_ref());
            assert!(validate_script_for_c_ffi(&swap_js).is_ok());
        }
        other => panic!("Expected PrefetchHit, got {:?}", other),
    }
    assert_eq!(wal_len(&col_path), 0, "WAL must be 0 bytes after rate_card");

    // Undo restores phys_c1 inside Physics (never jumping back to Math) and leaves 0-byte WAL
    match svc.undo().expect("undo phys_c1") {
        AdvanceResult::RenderImmediate { current, .. } => {
            assert_eq!(current.card_id, phys_c1);
        }
        other => panic!("Expected RenderImmediate after undo, got {:?}", other),
    }
    assert_eq!(wal_len(&col_path), 0, "WAL must be 0 bytes after undo");

    svc.close_collection();
    assert_eq!(wal_len(&col_path), 0, "WAL must be 0 bytes after close");

    // Simulate sleep/wake instant resume: reopen DB -> KeepRendered restores states & elapsed ms
    svc.open_collection(&col_path, &media_dir, &media_db)
        .expect("reopen collection after sleep");
    match svc
        .try_resume_active_card(phys_c1, Some(phys_c2), 4_250)
        .expect("instant resume active card")
    {
        ResumeCardOutcome::KeepRendered {
            prefetched_still_valid,
            ..
        } => {
            assert!(prefetched_still_valid);
            assert_eq!(svc.active_card_id(), Some(phys_c1));
            assert!(svc.elapsed_card_ms() >= 4_250);
        }
        other => panic!("Expected KeepRendered on unchanged wake, got {:?}", other),
    }

    // Rating immediately after instant wake works and still hits PrefetchHit
    match svc
        .rate_card(phys_c1, Rating::Easy, Some(phys_c2))
        .expect("rate phys_c1 after instant wake")
    {
        AdvanceResult::PrefetchHit { shown_card_id, .. } => {
            assert_eq!(shown_card_id, phys_c2);
        }
        other => panic!("Expected PrefetchHit after instant wake, got {:?}", other),
    }
    assert_eq!(wal_len(&col_path), 0, "WAL must be 0 bytes after wake rate");

    // Asking to resume a stale card ID falls back cleanly to Rerender
    match svc
        .try_resume_active_card(phys_c1, None, 0)
        .expect("stale cid fallback")
    {
        ResumeCardOutcome::Rerender(adv) => match *adv {
            AdvanceResult::RenderImmediate { current, .. } => {
                assert_eq!(current.card_id, phys_c2);
            }
            other => panic!(
                "Expected RenderImmediate for stale card ID, got {:?}",
                other
            ),
        },
        other => panic!("Expected Rerender for stale card ID, got {:?}", other),
    }

    svc.close_collection();
    assert_eq!(
        wal_len(&col_path),
        0,
        "WAL must be 0 bytes after final close"
    );
    let _ = fs::remove_dir_all(&dir);
}
