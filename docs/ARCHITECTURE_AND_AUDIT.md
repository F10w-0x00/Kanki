# Kanki — Architecture, Forensic Audit & Migration Blueprint

> **Status**: Phase 2 Design Authority (Approved Baseline for Standalone `Kanki` Buildout)
> **Source Audited**: `ranki` (`feat/route-b-native-shell` @ `e3efecc`, 100% read-only) & live Kindle Paperwhite 3 (`D:\`, 100% read-only)
> **Target Repository**: `https://github.com/F10w-0x00/Kanki` (clean standalone repository, zero fork history)
> **Target Hardware**: Kindle Paperwhite 3 (KPW3 / 7th Gen, code `G1`, ARMv7-A `armel` soft-float, 512 MB RAM, 300 PPI Carta E-Ink)

---

## 1. Executive Summary & KPW3 Hardware Baseline

### 1.1 Project Goal & Locked Architectural Decisions

**Kanki** is a clean, standalone, AGPL-3.0-or-later Rust Anki flashcard client engineered specifically for jailbroken **Kindle Paperwhite 3 (KPW3)** e-readers. It evolves the proven "Route B" native GTK2/PangoCairo shell + single resident WebKitGTK 1.0 MathJax card canvas + direct in-process `anki/rslib` engine away from the legacy `crazy-electron/ranki` fork, eliminating all P0 data-loss, memory-leak, E-Ink UX, licensing, and build-reproducibility defects uncovered during the Phase 1 audit.

The following product decisions are locked for Kanki:

1. **Standalone Repository**: Initialize clean at `C:\Users\Felyn\.gemini\antigravity\scratch\Kanki` targeting the empty remote `https://github.com/F10w-0x00/Kanki` (`private: false`, `fork: false`, `0` commits), carrying zero `ranki` fork history or dead Vala/KaTeX/M0 artifacts.
2. **License & Typography Compliance**:
   - License Kanki under **`AGPL-3.0-or-later`** (matching statically linked `anki/rslib 25.09.2`), credit `crazy-electron/ranki` as original inspiration in `README.md`/`NOTICE`, and ship `THIRD_PARTY_LICENSES.md` + verbatim upstream license texts.
   - Bundle **IBM Plex Sans** (static Regular, Italic, Bold) and **IBM Plex Mono** (static Regular, Bold) under **SIL OFL 1.1** as the default public fonts.
   - **Private Local Font Override**: Never delete the owner's local Anthropic font files in `ranki/views/fonts/anthropic/`. Provide a gitignored, on-device override directory (`/mnt/us/extensions/kanki/user_fonts/`) plus optional `config.ini` font-path keys (`font_sans_path`, `font_mono_path`, `font_cjk_path`) with automatic stock Kindle OS CJK fallback so any user can privately sideload custom fonts (e.g., Anthropic Sans/Mono, `SonyReader Ming.ttf`) without redistributing them.
3. **Images Disabled by Design**: Card images remain intentionally disabled, rendered as lightweight monochrome placeholders (`[Image]` / `[图片]`). This avoids WebKit1 image decode RSS spikes and eliminates `collection.media` sync/storage pressure on the 3.04 GiB device.
4. **Co-Resident Execution & Strict Memory Budget**: Kanki remains **co-resident with Kindle's `cvm` framework** to preserve seamless magnetic-cover sleep/wake and native OSK integration, enforcing a strict Kanki RSS ceiling of **`<= 30–40 MiB`** with **zero monotonic growth** across long review sessions.
5. **Dual Launchers & Safe Production Defaults**: Ship both a clean, non-self-modifying **KMC Scriptlet** (`documents/Kanki.sh`) and a complete **KUAL extension** (`extensions/kanki/{config.xml,menu.json,kanki.sh}`) plus a reproducible release `.zip` bundler. Default `collection_dir=/mnt/us/anki_data`; the deployer supports `--prod` (default) and `--dev` (`extensions/kanki-dev` + `/mnt/us/anki_data_test`) with mandatory backup-before-touch safety checks for `D:\`.

### 1.2 Verified KPW3 Hardware, OS & Live Baseline

All figures below were independently verified against `C:\Users\Felyn\.gemini\antigravity\scratch\ranki`, `build/ranki-armel`, and live KPW3 (`D:\`) syslogs and databases:

| Dimension | Verified KPW3 Baseline | Engineering Implication |
| :--- | :--- | :--- |
| **Hardware / SoC** | Kindle Paperwhite 3 (7th Gen, `G1` / DP75SDI), Freescale i.MX6SL single-core ARM Cortex-A9 @ 1 GHz (ARMv7-A, VFPv3, NEON) | Single core: any UI-thread blocking, polling, or double MathJax pass directly stalls touch and paint. |
| **Firmware & Kernel** | `Kindle 5.14.3.0.1 (383860 001)` (`001-juno_14030001_muscat_wario-383860`), Linux `3.0.35`, `GLIBC <= 2.20` | Lacks `getrandom`, `copy_file_range`, `statx`, `renameat2`; requires `glibc_compat.c` shim and `<= GLIBC_2.20` ELF gate (current binary max: `GLIBC_2.18`). |
| **Binary ABI** | ELF32 ARM EABI5 **soft-float** (`armel`, `e_flags=0x05000200`, `EF_ARM_ABI_FLOAT_SOFT`, `Tag_ABI_VFP_args=0`), interpreter `/lib/ld-linux.so.3` | Strictly `armel` (KPW3 stops at FW 5.16.2.1.1; never `armhf` `/lib/ld-linux-armhf.so.3`). |
| **Display & Input** | 6" 300 PPI E-Ink Carta (`1072×1448`, `11.81 px/mm`), 16-level grayscale, IR touch with recessed bezel | Slow waveform settle (~150–450 ms), ghosting on black inversions/multi-frame repaints, hard-to-hit bezel edges (`4.4 mm` pills are too small). |
| **Memory** | 512 MB physical (`lowmem: 0xc0000000–0xe0000000`), ~503 MiB usable, **0 swap** | Framework co-residence uses ~440 MiB summed RSS across 44 daemons (`cvm` 108.7 MiB, `mesquite`×2 48.6 MiB, `KPPMainApp` 33.2 MiB, `Xorg`/`awesome`/`blanket` 23.4 MiB); Kanki must stay `<= 30–40 MiB` RSS. |
| **Storage & I/O Stack** | `/mnt/us` (`D:\`): `3,265,167,360 B` (`3.04 GiB`) total, `1,919,123,456 B` (`1.79 GiB`) free; mount stack **`fuse.fsp -> /dev/loop/0 -> vfat -> eMMC`** | Every DB, WAL, config, or log write crosses FUSE + loop + FAT32 + eMMC. Sudden cover-sleep or USB mass-storage mount risks uncheckpointed WAL loss; `D:\DISABLE_CORE_DUMP` disables core dumps. |
| **UI / Web Stack** | GTK+ 2.24 (`libgtk-x11-2.0`), PangoCairo, Fontconfig, single-process **WebKitGTK 1.0** (`libwebkitgtk-1.0.so.0`, 2012 JavaScriptCore ES5) | Shared 32-bit address space & single main thread; ES5 only (no `let`, `Promise`, `fetch`, `localStorage` on `file://`, `requestAnimationFrame`, `performance.now`, WOFF2, or unprefixed `transform`). |
| **Current Codebase & Binary** | 18 Rust files (`6,063` LOC, `16` `#[test]`, `14` prod `.unwrap()`, `51` `println!`/`eprintln!`); `ranki-armel` = `15,850,784 B` (`15.85 MB` / `15.12 MiB`, `14 DT_NEEDED`, `0` `.dynsym` exports); `views/mathjax/` = `178` files (`1,321,213 B` / `1.26 MiB`) | Live RSS grew `30,336 KB` (`29.6 MiB`) -> `53,764 KB` Nov 30 / `53,756 KB` Dec 5 idle (`52.5 MiB`, `+23.4 MiB` / `+77%`) over 45 ratings + 14 syncs on a 13-card test DB (prior Nov 21 run hit `57,908 KB` / `56.6 MiB`). Latencies: `1,190–1,594 ms` cold first cards, `372 ms` med warm immediate, `27 ms` med prefetch hit, `26 ms` med warm flip. |

---

## 2. Root-Cause Audit Summary

All findings below are verified against `ranki` (`e3efecc`), compiled binaries, and live KPW3 telemetry (`D:\`), with reconciled metrics and caveats incorporated.

### 2.1 Correctness & Data Integrity

| Sev | ID | Finding & Exact Citations | Root Cause & Hardware Impact |
| :--- | :--- | :--- | :--- |
| **P0** | **C1** | **Uncheckpointed SQLite WAL on `fuse.fsp` + `vfat` + Cover-Sleep** (`src/anki/mod.rs:163,253-307,425-434`; `src/ui/mod.rs:512`; `src/anki/sync.rs:298`; `anki/rslib/src/storage/sqlite.rs:63-69`) | `rslib` opens `collection.anki2` with `journal_mode=wal`, `locking_mode=exclusive`, `busy_timeout=0`. `rate_card()` never checkpoints; `wal_checkpoint()` uses `execute_batch` ignoring the `(busy, log, checkpointed)` return row, and all 3 callers discard `Err`. Zero `SIGTERM`/`SIGINT`/`SIGHUP` or Kindle `powerd`/`volumd` LIPC listeners exist. **Live proof**: `D:\anki_data_test\collection.anki2-wal` (`45,352 B`, 11 valid frames / 2 commits holding card `1795684670544`) sat uncheckpointed for 7 days after magnetic-cover sleep (`261130:122702` `magclose-frontcover`) until USB mount. |
| **P0** | **C2** | **Review State Wedge on Day Rollover / Answer Error** (`src/anki/mod.rs:266-269,296-297`; `src/ui/mod.rs:558`) | `self.current_states.take()` runs *before* `col.answer_card(&mut answer)`. If Kindle sleeps overnight past Anki's rollover, `rslib` rejects the stale state (`"card was modified"`), `ui/mod.rs:558` only `eprintln!`s, and `current_states` stays `None` while `current_card_id` stays `Some` — permanently rejecting every subsequent rating tap until exiting the deck. |
| **P0** | **C3** | **ES5 `U+2028`/`U+2029` Injection Crash & Silent NUL Drop** (`src/ui/mod.rs:368-376,401-409,431-436`; `src/ui/review_view.rs:500-504`) | `serde_json` emits raw UTF-8 `U+2028`/`U+2029`, which are fatal `SyntaxError`s inside ES5 JS string literals (2012 JavaScriptCore). When thrown, the WebView keeps showing the prior card while Rust advances `current_card_id` — silently grading the wrong card! `exec_card_script` also drops any script containing `\0` without logging. |
| **P0** | **C4** | **Non-Atomic `AppConfig::save()`, INI Injection & Swallowed Errors** (`src/config.rs:40-58,144-181`; `src/ui/mod.rs:564,588,593,1246,1375,1385,1395,1404,1417,1457,1577`) | `AppConfig::save()` writes `config.ini.tmp` and renames without `File::sync_all()` on the file or parent dir, and falls back to `fs::write` (`O_TRUNC`) on rename failure (0-byte config risk on FAT32 power loss). `serialize_ini()` does not strip `\r`/`\n` from `sync_server` or server-returned `sync_endpoint_cache`. All 7 `.save()` call sites and `undo`/`bury`/`suspend`/`refresh` discard `Err` silently. |
| **P1** | **C5** | **Stale `-wal`/`-shm` After `FullDownload` & Corrupt-DB Recovery Block** (`src/anki/sync.rs:281-289`; `anki/rslib/src/sync/collection/download.rs:44`) | `download.rs:44` atomically replaces only `collection.anki2`, leaving any pre-existing `-wal`/`-shm` on FAT32 (WAL mismatch/corruption risk on reopen). `run_sync_blocking()` also opens local SQLite via `CollectionBuilder::build()` before `FullDownload`, blocking cloud recovery when the local DB is corrupt. |
| **P1** | **C6** | **`enter_deck()` Pollutes Undo Stack & Dirties DB** (`src/anki/mod.rs:195-200,246,309-319`) | `col.set_current_deck()` records `Op::SetCurrentDeck` on `UndoManager` and bumps `col.mod` when switching decks. `can_undo()` doesn't filter op type, enabling Undo on card 1 of a new deck (silently jumping back to the prior deck) and causing flash writes/syncs on read-only browsing. (Note: bypassing `set_current_deck()` must still reset `card_queues` per `decks/current.rs:34`.) |
| **P1** | **C7** | **Worker Lifecycle, Cross-Page Login, Nested Modal & `RefCell` Races** (`src/anki/sync.rs:142,222`; `src/ui/mod.rs:451-457,483,614-616,881-901,914-921,1284-1292,1303,1452-1464,1549`) | Detached `JoinHandle`s allow `ExitApp`/`on_window_destroy` to quit mid-sync/mid-FAT32-write. Completing login after backing out to Review closes `app.anki` underneath Review and leaves the 1 Hz timer running. Nested `gtk_dialog_run()` (`FullSyncRequired` firing while Review `···` menu is open) clobbers single `CHOICE_DIALOG` `RefCell`. Calling GTK page/focus APIs inside `with_app` causes synchronous `on_entry_focus_in` `try_borrow()` failures. |
| **P1** | **C8** | **Unreaped Child Processes (Zombie Leak)** (`src/ui/eink.rs:15-17,25-27,34-36,41-43`) | `Command::new(...).spawn()` drops `Child` without `.wait()` and without `SIGCHLD=SIG_IGN`, leaking a `<defunct>` zombie on every `eips -f` refresh and LIPC keyboard open/close. |
| **P1** | **C9** | **AnkiWeb Sync Edge Cases & Credential Hygiene** (`src/config.rs:118-133`; `src/anki/sync.rs:156,193,258,345,368`) | `effective_sync_server()` locks onto a stale `sync_endpoint_cache` with no fallback to `sync.ankiweb.net` and no way to clear it when `sync_server` is blank. `sync_login` and `FullDownload`/`FullUpload` lack 308 redirect handling. No cancel button during 60s stalled Wi-Fi sync. `run_login_blocking` never clears cloned `pass` (nor zeroizes `password`). |
| **P1** | **C10** | **Historical Kernel Segfaults & Destroyed Crash Logs** (`D:\system\logbackup\log_backup_261201081150.txt.gz:L5219-5235`; `ranki.sh:7`) | Syslogs record 13 distinct historical `ranki-armel` segfaults (12 NULL-pc crashes Nov 14–15; 1 Nov 21 Route B crash `pid=19275` at `pc=0x004e5b40 addr=0x00000006` inside `.text` on a touch event at `57,908 KB (56.6 MiB)` RSS, logged twice 3.4s apart; 0 crashes after Nov 22). Crash stdout was wiped on next launch by `>` truncation. |
| **P1** | **C11** | **SRS Fidelity & Low-Level Panic/Shim Hazards** (`src/anki/mod.rs:138,278-281,366-374`; `src/ui/review_view.rs:240`; `tools/deploy_to_kindle.py:100-108`; `tools/glibc_compat.c:34-82`) | Missing `TZ` in launcher risks rollover drift; `(t.elapsed().as_millis() as u32).min(60_000)` truncates before clamping and overrides deck preset `cap_answer_time_to_secs`; leech suspension is silent; `congrats_info()` is unchecked (hiding pending intraday learning cards); `CollectionBuilder` omits `.set_tr(...)` so intervals/`studied_today()` stay English in `zh` mode. `anki/rslib/src/timestamp.rs:116-118` panics (`panic="abort"`) if drained Kindle boots with RTC `< 1970`; `review_view.rs:240` `.clamp(320.0, 660.0 - total_w)` panics if `total_w > 340.0`; `glibc_compat.c` `getrandom` opens/closes `/dev/urandom` per call (aborts on `EMFILE`) and `__wrap_fcntl` unconditionally reads `va_arg` on 2-arg calls. |

### 2.2 Performance & Memory (512 MB Single-Core Cortex-A9)

| Sev | ID | Finding & Exact Citations | Root Cause & Measured Impact |
| :--- | :--- | :--- | :--- |
| **P0** | **P1** | **SQLite 40 MiB Page Cache per Connection** (`anki/rslib/src/storage/sqlite.rs:67`) | Default `PRAGMA cache_size = -40 * 1024` reserves up to 40 MiB inside a 503 MiB co-resident budget. Overriding to `-4096` (4 MiB) immediately reclaims up to 36 MiB ceiling. |
| **P0** | **P2** | **Untuned WebKitGTK 1.0 Cache & Flash Writes** (`src/ffi/webkit.rs:1-10`; `src/ui/review_view.rs:150-163`; `tools/deploy_to_kindle.py:103`) | Single-process WebKit1 runs with `WEBKIT_CACHE_MODEL_WEB_BROWSER` defaults and `HOME=/mnt/us`, scanning plugins, keeping page-cache/storage/DNS prefetch active, writing caches to FAT32 eMMC, and inflating RSS. |
| **P0** | **P3** | **MathJax Double Render Pass (`FastPreview`) + Hidden `AssistiveMML` + Unneeded Menus + `ElementJax` Leak** (`views/card.html:12-52`; `views/mathjax/config/TeX-AMS_HTML.js`; `views/card.js:563,667-672`) | `TeX-AMS_HTML.js` (223 KB) enables `FastPreview: true` and `assistiveMML: true` by default — every card typesets twice and duplicates every equation into hidden `<span class="MJX_Assistive_MathML">`, plus loads unreachable `MathMenu`/`MathZoom`/`MathEvents`. Overwriting `cardEl.innerHTML` without `jax.Remove()` leaks MathJax internal objects, and `BackToDecks` never cancels queued MathJax jobs. **Live proof**: monotonic RSS climb from `29.6 MiB` to `52.5 MiB` (`+23.4 MiB` / `+77%`) over just 45 ratings on a 159 KB DB. |
| **P1** | **P4** | **Full-Sync RAM Buffering & `/tmp` `VACUUM` Risk** (`anki/rslib/src/sync/collection/{download,upload}.rs`; `io_monitor.rs:138-143`; `sqlite.rs:71`) | `full_download` buffers the entire uncompressed DB in RAM; `full_upload` runs `VACUUM` in tiny Kindle `/tmp` (`temp_store=memory` is Android-only) then `fs::read()`s the whole DB. Low immediate risk on the owner's `1.49 MB` DB, but **P0 OOM/ENOSPC** for public `40–100+ MB` collections. |
| **P1** | **P5** | **Unpruned `rslib` Binary Bloat (15.12 MiB ELF)** (`Cargo.toml:6-15`; `anki/rslib/Cargo.toml:42-109`) | Pulls 771 crates including unused `burn-train`/`burn-ndarray` (via `fsrs`, forcing `systemstat = "=0.2.5"`), `axum` sync server, `zstdmt` multi-threaded compressor, `ammonia`/`html5ever`, and full `anki_i18n` FTL tables (`.text` 7.70 MB + `.rodata` 7.85 MB), increasing page-cache pressure. |
| **P1** | **P6** | **Synchronous Startup & Main-Thread Stalls** (`src/ui/mod.rs:127-216,487,512-517,551,635,1499-1511`; `anki/rslib/src/collection/mod.rs:60`) | Startup synchronously parses 195 KB of Fluent `.ftl` (repeated on every sync open/reopen), runs full `cards`/`revlog` scans, loads 6 fonts (incl. 15.7 MB CJK + variable TTFs), and eagerly warms MathJax on the single GTK thread. `SelectDeck`/`Rate`/`BackToDecks`/sync reopen all block the UI thread; `FullSyncRequired` redundantly reopens and scans the DB before immediately closing it for download/upload. |
| **P2** | **P7** | **Polling Wakeups, Event Floods & Per-Frame Churn** (`src/ui/mod.rs:648,1366,1395,1404`; `src/ui/deck_view.rs:420`; `src/ui/theme.rs:61-75,133-331`; `src/anki/mod.rs:389,442`; `src/logic/mod.rs:106-143`; `views/card.js:772-864`) | 120 ms (8.3 Hz) sync/login timers instead of worker `g_idle_add`; `GDK_POINTER_MOTION_MASK` subscribed on DeckView with no handler; fresh `PangoFontDescription`+`PangoLayout`+`CString` per text draw (~40 layouts/repaint); duplicate `extract_intervals()` on `RenderImmediate`; 3–4 HTML/CSS copies per card transition; O(N·C) `visible_decks()` per draw/tap; duplicate `PAGE_STATE`+`RENDER_DONE` title IPC; immediate `config.ini` flash write on every `A+`/`A-` tap. |

### 2.3 E-Ink UX & Rendering Pipeline

| Sev | ID | Finding & Exact Citations | Root Cause & User Impact |
| :--- | :--- | :--- | :--- |
| **P0** | **U1** | **Zero Tap Debounce + Overlapping Show Answer / Rate Hitboxes** (`src/ui/review_view.rs:27-31,449-497`; `src/ui/mod.rs:964-1108`) | `BTN_FULL` and `rate_rect(0..3)` share exact coordinates (`x:28..1044, y:18..110`). No `GDK_BUTTON_PRESS`/`button == 1` filtering and no post-transition cooldown. On slow E-Ink (150–450 ms visual lag), double-tapping "Show Answer" synchronously flips and immediately submits an accidental SRS rating on an unseen answer. |
| **P1** | **U2** | **0 Periodic GC16 Refreshes + Multi-Frame Stale/Blank Flashes** (`src/ui/mod.rs:365,398,443,486,509-524,586-603,609-619,904-906,1209-1220,1461-1463`) | Confirmed on device (`ranki_dev_stdout.log`): 0 `eips -f` calls during 10–14 card review streaks (the documented 20-card auto-GC16 was never implemented). `BackToDecks` never clears WebView and `SelectDeck` switches to `PAGE_REVIEW` before JS runs -> 4-frame stale flash. `Bury`/`Suspend` runs `run_choice_dialog`'s 450 ms GC16 while `renderImmediate` is still hidden (flashes blank). `eips -f` forks asynchronously, races Xorg/EPDC, and emits 2 noisy stderr lines per call. |
| **P1** | **U3** | **Full-Widget Redraws & Heavy Solid-Black Press Inversions** (`src/ui/deck_view.rs:150-157,186-190,267-278,384-400`; `src/ui/review_view.rs:334-341,470-477`; `src/ui/settings_view.rs:235-243,362-369`) | Releases unconditionally invalidate entire bars/lists without expose clipping or `(*event).count` coalescing. Pressing a deck row (`960×114`) or "Show Answer" (`1016×92`) paints solid black ~80 ms before painting white content over it -> severe E-Ink ghosting + double refresh per tap. |
| **P1** | **U4** | **OSK Open/Close Race & D-Bus `ServiceUnknown` Noise** (`src/ui/mod.rs:1298-1318`; `src/ui/settings_view.rs:114-116,392-405`; `D:\system\logbackup\*`) | Moving focus between `GtkEntry` fields fires async `close` + `open` concurrently (close can win or bounce bottom 520 px twice); no Enter (`activate`) handler or blank-tap dismiss; unconstrained `status_label` wrap pushes controls into the OSK zone. Kindle `kb` logs `DBus.Error.ServiceUnknown` for `ranki.ranki.ranki` on every open. |
| **P1** | **U5** | **`flipToAnswer()` Race & `pending_card_script` Overwrite** (`views/card.js:785-816`; `src/ui/mod.rs:275-289,1111-1145`) | Flipping while `pendingBackRender` typesets exposes raw LaTeX or logs fake `ms: 1` on blank white. Tapping the card before `CARD_READY` overwrites the single `pending_card_script` slot (`renderImmediate` replaced by `pageScroll`), leaving a permanent blank screen. Unconditional WebView pointer swallow breaks interactive card HTML and invokes `pageScroll` even when `page_total == 1`; fixed 85% jumps can bisect tall matrices/cases. |
| **P1** | **U6** | **Card Sanitizer, Delimiters, CSS Isolation & Variable Fonts** (`views/card.js:79-101,198,695-739,847`; `views/card.html:7-9,19`; `views/card.css:3-24`; `views/fonts/anthropic/*`) | `sanitizeUnicodeForKindle` strips `0xD83C..0xDBFF` (deleting `0xD840..0xD87F` CJK Ext B+ ideographs — P1) and unmapped `0x2600..0x27BF` symbols (`✓`,`✗`,`★`). Single-`$` delimiter corrupts currency/text. `<style id="card-note-style">` overrides `card.css`/`card-font-override`; prefetch measures against the prior card's CSS; `setConfig` doesn't rescale hidden slots; `<table>`/`<pre>`/`<svg>` clip silently. Bundled Anthropic Regular/Italic are OpenType variable fonts (`fvar`, 957 KB) with NameID mismatch and missing Bold/Mono `@font-face` rules (faux-bold blur). |
| **P2** | **U7** | **Timer Antialiasing, 300 PPI Hitboxes, Contrast & i18n Edge Cases** (`src/ui/focus_timer.rs:80-113`; `src/ui/deck_view.rs:20-27,221,244,253`; `src/ui/review_view.rs:22-24,305`; `src/ui/mod.rs:808-822,1418`; `views/card.css:41,207,236`) | Focus timer omits `CAIRO_ANTIALIAS_NONE`, ticks behind `···` modal, starts before cold MathJax finishes, resets to 20s after Settings, and isn't configurable. Top/footer pills are only `52 px` (`4.4 mm`) tall with `12 px` (`1.0 mm`) gaps near KPW3's recessed bezel; unconfirmed `Exit` sits 1 mm from `Refresh`. `-webkit-font-smoothing: antialiased` and light `#f2f2f2`/`0.88` tints quantize poorly on 16-level Carta. `ChoiceDialogState` can clip Cancel on long sync messages; 5-digit counts / `depth >= 16` overflow DeckView; `SetLang` wipes unsaved `entry_server`. *(Note: 19 real image notes in `D:\anki_data` are intentionally kept disabled per user decision.)* |

### 2.4 Codebase, Architecture & Licensing

| Sev | ID | Finding & Exact Citations | Root Cause & Impact |
| :--- | :--- | :--- | :--- |
| **P0** | **L1** | **Proprietary Anthropic Fonts Bundled Without License** (`views/fonts/anthropic/*.{ttf,woff}`, 7 files, `1,126,576 B`) | All 7 font `name` tables declare `Copyright 2025-2026 Anthropic PBC` / `BSPK LLC` with zero open-source license metadata (`nid[13]`/`nid[14]` absent). **Legal blocker** for public redistribution; must replace with SIL OFL 1.1 IBM Plex static fonts while keeping local `ranki/` copies untouched. |
| **P0** | **L2** | **GPLv3 vs `anki/rslib` AGPL-3.0-or-later License Mismatch** (`LICENSE:1-2`; `Cargo.toml:7-8`; `anki/Cargo.toml:5`; `anki/LICENSE:1`) | Statically linking AGPL-3.0-or-later `anki`/`anki_proto` triggers AGPLv3 obligations (AGPLv3 §5(c)/§13, GPLv3 §13). Verified via `git diff 60a815b..e3efecc`: **0 lines of `crazy-electron/ranki` source survive**. Standalone Kanki must adopt **`AGPL-3.0-or-later`**. |
| **P1** | **L3** | **Missing Mandatory Third-Party Licenses in `views/mathjax/`** (`views/mathjax/MathJax.js:4-16`; `views/mathjax/fonts/HTML-CSS/TeX/woff/*.woff`) | `MathJax.js` is Apache-2.0 and the 22 TeX WOFF fonts are SIL OFL 1.1 (Reserved Font Name `MathJax_*`), yet **0** `LICENSE`/`NOTICE` files are bundled in `views/mathjax/`. |
| **P1** | **A1** | **`resolve_views_dir()` Precedence Bug** (`src/ui/mod.rs:253-269` vs `src/config.rs:42-55`) | Checks hardcoded `/mnt/us/extensions/ranki-dev/views` *before* `current_exe().parent()/views` — installing Kanki on a Kindle with legacy `ranki-dev` would silently load stale `ranki-dev/views/`. Also `src/ui/mod.rs:136` builds an unencoded `file://` URI, and `src/config.rs:195-206` leaves an ungated Windows `D:/` fallback. |
| **P2** | **A2** | **God-Module & Duplication** (`src/ui/mod.rs` — 1,582 LOC / 26% of Rust, 61 `unsafe`; `deck_view.rs:423-449`, `review_view.rs:506-516`, `settings_view.rs:427-437`; `views/card.{html,js}`) | `src/ui/mod.rs` conflates bootstrap, modal layout/rendering, C callbacks, `RA:` IPC parsing, sync polling, and E-Ink timers. Signal-connection FFI boilerplate, `APP_ID`, and `MathJax.Hub.Config` are duplicated across files. `Cargo.toml:13-14` includes unused `tokio/macros` & `reqwest/json` features; `build.rs:26` links unused `libz`. |
| **P2** | **A3** | **Legacy Fork Baggage, Personal Fixtures & Line-Ending Drift** | Dead upstream patches (`cargo-toml.patch`, `rslib-cargo-toml.patch`, 0 refs); exact duplicate `HANDOFF.md` == `docs/refactor/HANDOFF.md` (`4fdaea0bedba2516`); superseded specs/sprint docs (`SPEC*.md`, `docs/refactor/*`, `tasks/*`, `evidence/m0/*`); stale KaTeX selectors in `tools/preview_cards.html:358,762-769`; personal Anki `note_id`s in `tools/fixtures/collection_formulas.json`; ~116 KB dead desktop/IE6 files in `views/mathjax/`; 15 tracked files with CRLF; dead `*.vala` in `.gitattributes:10`. |

### 2.5 Maintainability, Build/CI & Deployment

| Sev | ID | Finding & Exact Citations | Root Cause & Impact |
| :--- | :--- | :--- | :--- |
| **P1** | **B1** | **Missing `Cargo.lock` & Unverified Docker Supply Chain** (`Dockerfile.armel:1,6,34,51-52,94,100-103,111`; `Cargo.toml:12`) | No root `Cargo.lock` -> non-reproducible CI builds (already broken once by `systemstat 0.2.8`). `Dockerfile.armel` uses floating EOL `debian:buster-slim`, downloads 4 WebKitGTK `.deb`s over unencrypted `http://` with zero SHA-256 checks (and unverified `protoc-25.1` / `sh.rustup.rs`), and installs then deletes dead `libarchive-dev:armel` (L51, L94) plus unused `libsqlite3-dev:armel` (L52). |
| **P1** | **B2** | **Incomplete Launchers & Dev-Only Deployer** (`tools/deploy_to_kindle.py:15-137`; `D:\documents\RAnki_Dev.sh`) | Live KPW3 has **no KUAL** (uses self-modifying KMC scriptlet `D:\documents\RAnki_Dev.sh` that runs `sed -i` on FAT32 every launch), while `deploy_to_kindle.py` targets `extensions/ranki-dev` + `anki_data_test`, is Windows-only (`D:`–`H:`), **never generates KUAL `config.xml`/`menu.json`** or `documents/Kanki.sh`, and drifts from `config.rs:146`. No release `.zip` bundler exists. |
| **P2** | **B3** | **Toolchain & CI Gaps** (`.cargo/config.toml:1`; `tools/arm_linker_wrapper.sh:6,30,46`; `.github/workflows/build-armel.yml:1-67`) | Builds Rust with `arm-unknown-linux-gnueabi` (ARMv6 soft-float) while final `.ARM.attributes` already requires ARMv7 + VFPv3 + NEON from asm crates (`armv7-unknown-linux-gnueabi` softfp is unexplored). `arm_linker_wrapper.sh` uses fixed `/tmp/sqlite_redefine.txt`, scans all of `/tmp`, mutates Cargo `.rlib`s in-place via `objcopy`, and swallows errors (`|| true`). CI lacks Docker/Cargo caching (~8 min rebuilds), runs duplicate `push`+`PR` jobs, runs dead un-uploaded `evidence/m0/ci_output` step (L52-60), uses `ubuntu-22.04`, and omits `fmt`/`clippy`/`--locked`/LF checks. |
| **P2** | **B4** | **Observability, PII & Test Coverage Gaps** (`src/anki/sync.rs:68,106,129,186`; `src/ui/*`) | 51 raw `println!`/`eprintln!` calls with no timestamps, log levels, or rotation; `sync.rs:186` logs user email in plaintext; `ranki.sh:7` pipes per-card logs straight to FAT32 flash and truncates prior crash logs on launch; `sync.rs:106,129` hardcode `ranki_dev_stdout.log`. Only 16 Rust unit tests (0 in `src/ui/` or `src/ffi/` — 63% of Rust LOC untested) and 9 mocked JS tests. |

---

## 3. Target Kanki Architecture (KPW3-Tailored)

### 3.1 Clean Module Boundaries

Kanki preserves the high-leverage **single-process Route B split** (pure-Rust host-testable core + thin GTK2/PangoCairo shell + single resident WebKit1 MathJax canvas) while decomposing `src/ui/mod.rs` and introducing explicit lifecycle, logging, and IPC boundaries:

```text
+------------------------------------------------------------------------------+
|                       Kanki Single Process (kanki-armel)                     |
|                                                                              |
|  [Pure-Rust Core Library: src/lib.rs — 100% Host-Testable via `cargo test`]  |
|  +------------------+  +------------------+  +-------------+  +-----------+  |
|  | src/anki/        |  | src/logic/       |  | src/config  |  | src/i18n  |  |
|  | - mod.rs (SRS,   |  | - focus_timer    |  | - atomic    |  | - EN/ZH   |  |
|  |   WAL, queues)   |  | - deck_browser   |  |   fsync INI |  | - rslib   |  |
|  | - sync.rs (DB-   |  | - gestures       |  | - font path |  |   locale  |  |
|  |   only worker)   |  | - tap_debounce   |  |   overrides |  |   bridge  |  |
|  +--------+---------+  +--------+---------+  +------+------+  +-----+-----+  |
|           |                     |                   |               |        |
|           +---------------------+---------+---------+---------------+        |
|                                           |   +------------------------+     |
|                                           +-->| src/log.rs (bounded,   |     |
|                                           |   | timestamped, 0 PII)    |     |
|                                           v   +------------------------+     |
|  [Thin Native Shell: src/main.rs -> src/ui/ + src/ffi/ (ARMEL GTK2/X11)]     |
|  +------------------------------------------------------------------------+  |
|  | src/ui/mod.rs     : AppController, lifecycle (signals + LIPC powerd/   |  |
|  |                     volumd hooks), g_idle_add worker dispatch          |  |
|  | src/ui/deck_view  : Paginated PangoCairo Deck Browser (dirty-rect)     |  |
|  | src/ui/review_view: Top/bottom bars, tap debounce, WebView container   |  |
|  | src/ui/settings_v : Native GtkEntry form + debounced LIPC OSK + prefs  |  |
|  | src/ui/dialog.rs  : Pure PangoCairo modal sheet (re-entrancy guarded)  |  |
|  | src/ui/bridge.rs  : ES5-safe JS serializer (U+2028/2029) & KA: parser  |  |
|  | src/ui/focus_timer: 54x54px CAIRO_ANTIALIAS_NONE configurable timer    |  |
|  | src/ui/theme.rs   : Cached Pango fonts, IBM Plex + user_fonts/ loader  |  |
|  | src/ui/eink.rs    : Direct /dev/fb0 mxcfb ioctl (+ reaped eips/LIPC)   |  |
|  +-----------------------------------+------------------------------------+  |
|                                      |                                       |
|            src/ffi/{mod.rs, gtk.rs, cairo.rs, webkit.rs, eink.rs}            |
|                                      |                                       |
|     execute_script (queued, escaped) |  ^ notify::title (KA:ACT:TOK:JSON)    |
|                                      v  |                                    |
|  +------------------------------------------------------------------------+  |
|  | Resident WebKitGTK 1.0 Canvas (views/card.{html,css,js} + MathJax 2.7) |  |
|  | - Loaded lazily on idle after first Deck expose; DOCUMENT_VIEWER cache |  |
|  | - Single-pass stripped MathJax (0 FastPreview/AssistiveMML/Menu/Zoom)  |  |
|  | - 4-slot Card-ID buffer + jax.Remove() + images disabled ([Image])     |  |
|  +------------------------------------------------------------------------+  |
+------------------------------------------------------------------------------+
```

| Module | Ownership & Key Design Contracts |
| :--- | :--- |
| `src/anki/mod.rs` | In-process `anki/rslib 25.09.2` wrapper; `PRAGMA cache_size = -4096`; verified `wal_checkpoint()` checking `(busy == 0)`; rollover-safe `rate_card()`; clean Undo filtering; `congrats_info()`, leech detection, cached `I18n`. |
| `src/anki/sync.rs` | DB-only background worker (0 media); holds `JoinHandle` + cancellation flag; wakes GTK via `g_idle_add`; streaming `full_download`/`full_upload`; `SQLITE_TMPDIR` off `/tmp`; unlinks `-wal`/`-shm` & bypasses corrupt DB on `FullDownload`; 308 redirect + shard fallback. |
| `src/config.rs` | Atomic `fsync` temp+dir rename (no `O_TRUNC` fallback); strict INI newline sanitization; `exe_dir/config.ini` primary; default `collection_dir=/mnt/us/anki_data`; `font_sans_path`/`font_mono_path`/`font_cjk_path`, `refresh_interval_cards`, `focus_timer_secs`. |
| `src/logic/mod.rs` | Pure-Rust testable `FocusTimerState`, cached-slice `DeckBrowserState`, swipe/tap classifiers, `TapDebouncer` (250–350 ms cooldown), and `resolve_views_dir` path selection logic. |
| `src/log.rs` | Timestamped, level-filtered logger (`KANKI_LOG=error|warn|info|debug`), redacts credentials/emails, writes to `/tmp/kanki.log` (RAM) with bounded ring/flush + `.prev` rotation to `/mnt/us/extensions/kanki/logs/` on exit/error/crash. |
| `src/ffi/` | Centralized `connect_signal()` helper (no per-view `transmute` duplication); typed bindings across `src/ffi/{mod.rs, gtk.rs, cairo.rs, webkit.rs, eink.rs}` (`eink.rs` covers `/dev/fb0` `mxcfb` ioctl + `liblipc`; `webkit.rs` covers `WebKitWebSettings` and cache model). |
| `src/ui/bridge.rs` | Pure-Rust testable `escape_js_json()` (escapes `U+2028`, `U+2029`, `\0` check with error log), FIFO `PendingScriptQueue` (eliminating single-slot overwrite), and `KA:<ACTION>:<TOKEN>:<JSON>` parser. |
| `src/ui/dialog.rs` | Re-entrancy-safe modal sheet (queues/defers `FullSyncRequired` if a dialog is already open), dynamic height calculation preventing Cancel clipping. |
| `src/ui/eink.rs` | Primary `/dev/fb0` `MXCFB_SEND_UPDATE` ioctl (GC16/GL16/DU) with safe reaped `/usr/sbin/eips` fallback; unified `APP_ID = "com.kanki.app"` for X11 titles & debounced LIPC OSK. |

### 3.2 Persistence & Power-Loss Safety Architecture

Because `/mnt/us` traverses **`fuse.fsp -> /dev/loop/0 -> vfat -> eMMC`** and Kindle users routinely close the magnetic cover mid-review or plug in USB mass storage without exiting Kanki:

1. **Deterministic WAL Checkpointing on FAT32+FUSE**:
   - After every card rating, undo, bury, or suspend, execute a verified `PRAGMA wal_checkpoint(TRUNCATE)` reading the `(busy, log, checkpointed)` result tuple (`busy == 0` required; log + retry once on busy, surface banner on persistent failure). *(Evaluate switching `journal_mode=DELETE` on `/mnt/us` during Phase 3 benching: if per-rating latency stays `< 15 ms` on KPW3, rollback journal eliminates `-shm` mmap over FUSE/FAT32 completely; otherwise verified post-rating `wal_checkpoint(TRUNCATE)` guarantees 0 uncheckpointed reviews survive cover-sleep.)*
2. **OS Signal & Kindle Hardware Lifecycle Hooks**:
   - Register POSIX signal handlers (`SIGTERM`, `SIGINT`, `SIGHUP`) via a non-blocking self-pipe watched by GLib (`g_io_add_watch`), cleanly checkpointing and closing `Collection`, joining any active sync worker (bounded timeout), flushing logs, and exiting `gtk_main()`.
   - Set `SIGCHLD = SIG_IGN` (or explicitly `.wait()` spawned helpers) to guarantee **0 zombie processes**.
   - Subscribe to Kindle LIPC events (`com.lab126.powerd` `goingToScreenSaver` / `suspending`, and `com.lab126.volumd` `userstoreUnmounting` / `userstoreAvailable`): on sleep/unmount, pause focus timer, checkpoint & close `Collection` cleanly; on wake/remount, lazily reopen on next interaction.
3. **Sync & Recovery Hardening**:
   - Guard `ExitApp` and deck selection while `sync_rx` is active (prompt or wait cleanly rather than quitting mid-FAT32 write).
   - On `SyncMode::FullDownload`: close local collection, bypass `CollectionBuilder::build()` if local DB is corrupt, stream download to temp file on `/mnt/us` (same filesystem as `collection.anki2` for atomic rename), `fsync`, unlink stale `collection.anki2-wal` and `collection.anki2-shm`, then atomically rename into place.
   - Persist redirected 308 shard endpoints across `normal_sync`, `full_download`, `full_upload`, and `sync_login`, with automatic fallback to `sync_server` (or `https://sync.ankiweb.net/`) if a cached shard fails or is cleared.
4. **Atomic `config.ini` & SRS State Integrity**:
   - `AppConfig::save()` strips `\r`/`\n` from all string fields, writes `config.ini.tmp`, calls `File::sync_all()`, renames over `config.ini`, and `fsync`s the parent directory — removing the unsafe `O_TRUNC` fallback and propagating all errors to UI + log.
   - `rate_card()` clones/borrows `current_states` until `col.answer_card()` returns `Ok`; on `"card was modified"` (e.g., overnight 4 AM rollover), automatically calls `refresh_current_immediate()` and informs the user instead of wedging.
   - Startup guards against RTC `< 1970` before invoking `TimestampSecs::now()` / `rslib` (showing a clear clock-error dialog instead of aborting).

### 3.3 512 MB Co-Resident Memory & Performance Architecture

Target: **`<= 30–40 MiB` steady-state RSS**, **`0 MiB` monotonic growth over 100+ cards**, **`0.0%` idle CPU**, and **`<= 10 ms` warm flip / prefetch swap**:

1. **SQLite Memory Cap**: Immediately execute `PRAGMA cache_size = -4096;` (4 MiB cap vs `rslib`'s 40 MiB default) and `PRAGMA temp_store = FILE;` with `SQLITE_TMPDIR` pointed to a temp subdir under `/mnt/us/extensions/kanki/.tmp/` (cleaned on start/exit) so `VACUUM` never exhausts Kindle's small `/tmp` tmpfs.
2. **WebKitGTK 1.0 Lockdown**:
   - Call `webkit_set_cache_model(WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER)` before creating `WebKitWebView`.
   - Configure `WebKitWebSettings`: disable plugins, page cache, HTML5 local storage, HTML5 database, offline web application cache, DNS prefetching, spellchecking, and smooth scrolling; redirect XDG cache/data env vars in `kanki.sh` (`XDG_CACHE_HOME=/tmp/kanki_xdg/cache`, `XDG_DATA_HOME=/tmp/kanki_xdg/data`) so WebKit writes **0 bytes** to eMMC flash.
3. **Single-Pass Stripped MathJax 2.7.9 & Zero-Leak Slot Recycling**:
   - Because `views/mathjax/jax/output/HTML-CSS/` does not ship a standalone `config.js` (it is inlined inside `config/TeX-AMS_HTML.js`), consolidate into a single unified `MathJax.Hub.Config` in `views/card.html` on `TeX-AMS_HTML` that explicitly disables `fast-preview`, `AssistiveMML`, `accessibility-menu`, `showMathMenu`, `MathZoom`, and `MathEvents` (~50% less CPU and DOM nodes per formula), with P2 pruning unused desktop/IE6 extensions and optionally building a lean `config/Kanki_HTML.js`.
   - Before every `cardEl.innerHTML = ...` replacement, iterate `MathJax.Hub.getAllJax(cardEl)` and call `jax.Remove()` to prevent the verified `+23.4 MiB` RSS leak.
   - On `BackToDecks`, immediately cancel pending/queued MathJax work and clear offscreen slots so hidden WebKit DOM stays minimal.
   - Defer `webkit_web_view_load_uri("file://.../card.html")` via `g_idle_add` until *after* the first Deck Browser expose so startup paints immediately without competing with MathJax initialization.
4. **Main-Loop & Allocation Hygiene**:
   - Replace 120 ms `g_timeout_add` sync/login pollers with zero-polling worker-to-GTK `g_idle_add` dispatch (protected by a `Mutex` handoff slot).
   - Cache a single `I18n` instance (localized to `UiLang`) across collection opens, cache `PangoFontDescription`s per `(family, px, bold)` in `theme.rs`, cache flattened `visible_decks` in `DeckBrowserState`, remove unused `GDK_POINTER_MOTION_MASK` from `DeckView`, eliminate duplicate `extract_intervals()`, and debounce `A+`/`A-` `config.ini` writes (`500 ms`) so tapping font size 5× triggers 1 flash write instead of 5.
   - Evaluate `rslib` build-time pruning (feature-gating out `burn-train` FSRS optimizer, `axum` sync server, and `zstdmt` worker threads) to shrink the binary from `15.12 MiB` toward `<= 10–12 MiB` and lower startup paging.

### 3.4 E-Ink Rendering, Input & Typography Architecture

1. **Refresh Strategy & Zero-Ghosting Transitions**:
   - Implement direct `/dev/fb0` `mxcfb` ioctl refresh (`GC16` full clean, `GL16`/`DU` hints) with automatic fallback to reaped `/usr/sbin/eips -f ""` (suppressing `eips` stdout/stderr noise).
   - Add a **configurable periodic N-card GC16 refresh** (`refresh_interval_cards=20`, `0` = manual only) so long review streaks stay crisp without surprise flashing.
   - Eliminate multi-frame transitions: clear WebView on `BackToDecks`; on `SelectDeck`, switch to `PAGE_REVIEW` only once `RENDER_DONE` fires (or show clean white placeholder) and cancel stale 450 ms dialog refresh timers before `Bury`/`Suspend` starts a new render.
   - Clip every `expose-event` to `(*event).area` (`cairo_rectangle` + `cairo_clip`), coalesce `(*event).count > 0`, use `gtk_widget_queue_draw_area` for targeted button dirty rects, and replace full `960×114` / `1016×92` solid-black press fills with crisp 3 px black double-border press highlights (halving E-Ink flashes and eliminating black-box ghosting).
2. **Touch Safety & 300 PPI Ergonomics**:
   - Filter every press handler for `(*event).type_ == GDK_BUTTON_PRESS && (*event).button == 1`.
   - Enforce a **300 ms post-transition tap debounce** (`TapDebouncer`) across `Show Answer -> Rate` and `Rate -> Next Card` so E-Ink latency never causes accidental ratings on overlapping coordinates.
   - Expand top/footer pill hitboxes to full bar height (`84 px` / `7.1 mm` with `>= 16 px` spacing) so edge taps near KPW3's recessed IR bezel register cleanly; add confirmation dialog on `Exit` (or separate it from `Refresh`).
   - Intercept WebView gestures only when `page_total > 1` (passing clean single-page taps through to card content for `[hint:]` / `<details>`), and replace `pending_card_script` with a FIFO queue in `bridge.rs`.
   - Render `FocusTimerWidget` with `CAIRO_ANTIALIAS_NONE`, pause it when modals/Settings open, start it on `RENDER_DONE` rather than pre-MathJax, and expose `focus_timer_secs` (`0` = off, default `20`) in Settings.
   - Debounce OSK `focus-out` by `80 ms` so switching between `GtkEntry` boxes never bounces the keyboard; add Enter (`activate`) submit and blank-area tap-to-dismiss; register a clean `APP_ID` (`com.kanki.app`).
3. **Typography, Private Font Override & Card Rendering**:
   - **Default OSS Font Stack (Bundled)**: **IBM Plex Sans** (static Regular, Italic, Bold) + **IBM Plex Mono** (static Regular, Bold) in `views/fonts/ibm-plex/` (SIL OFL 1.1, crisp static hints, zero variable-font `fvar` overhead, full `@font-face` declarations for Normal/Italic/Bold + Mono in `views/card.css`).
   - **Private Local Font Override (Untracked / Gitignored)**:
     - On startup, `theme.rs` checks `/mnt/us/extensions/kanki/user_fonts/` (auto-discovering Regular/Italic/Bold/Mono/CJK font files in `user_fonts/` plus optional `config.ini` keys `font_sans_path`, `font_mono_path`, `font_cjk_path`) **before** bundled IBM Plex fonts.
     - If user-supplied font files exist locally on the Kindle, Kanki registers them in Fontconfig and injects a dynamic `@font-face` override `<style>` block into the card canvas — letting the owner continue using their personal Anthropic Sans/Mono and `SonyReader Ming.ttf` privately on-device with zero proprietary assets in git.
     - If no custom CJK font is configured, fall back cleanly to stock Kindle OS CJK fonts (`/var/local/font/mnt/zh-Hans_font`, `/usr/java/lib/fonts`, `Songti SC`, `STSong`, `serif`).
   - **Card Content Rules**:
     - **Images disabled by design**: `<img ...>` renders as crisp monochrome `[Image]` / `[图片]` placeholder; no media files synced or decoded.
     - Disable single-`$` MathJax delimiter (official Anki `\\(...\\)` / `\\[...\\]` and `$$...$$` only), fix `sanitizeUnicodeForKindle` high-surrogate range to `0xD83C..0xD83E` (preserving CJK Ext B+ `0xD840..0xD87F`) and preserve common BMP math/check symbols (`✓`,`✗`,`★`,`♂`,`♀`), load `card-note-style` *before* `card.css` + `card-font-override` (scoped safely), apply `nextCard` CSS cleanly during prefetch, and add horizontal-overflow containment for `<table>`/`<pre>`/`<svg>`.

### 3.5 Observability & Reproducible Build/Deploy Pipeline

1. **Structured Bounded Logging (`src/log.rs`)**:
   - Format: `[YYYY-MM-DD HH:MM:SS.mmm] [LEVEL] [TAG] message` (monotonic uptime fallback if RTC invalid).
   - Default runtime log level `INFO` (configurable via `KANKI_LOG`); zero email addresses, passwords, or `hkey`s ever logged.
   - Write to `/tmp/kanki.log` (RAM tmpfs, zero per-card eMMC flash wear), flushing to `/mnt/us/extensions/kanki/logs/kanki.log` (rotating previous session to `kanki.log.prev`, capped at `512 KiB`) on clean exit, panic hook, sync error, or signal shutdown.
2. **Reproducible Cross-Compilation & CI**:
   - Commit root `Cargo.lock` and enforce `cargo build --release --locked --target <triple>` and `cargo test --lib --locked`.
   - Pin `Dockerfile.armel` base digest, remove dead `libarchive-dev:armel` & `libsqlite3-dev:armel`, verify SHA-256 checksums for all downloaded `webkitgtk` `.deb`s, `protoc`, and `rustup-init`.
   - Harden `tools/arm_linker_wrapper.sh`: use `mktemp`, scope object discovery to link inputs + current rustc temp dir (never blanket `find /tmp`), copy/redefine without mutating cached Cargo `.rlib`s in-place, and fail fast without `|| true`.
   - Benchmark `armv7-unknown-linux-gnueabi` (still `armel` softfp `/lib/ld-linux.so.3`) vs `arm-unknown-linux-gnueabi` under the `EF_ARM_ABI_FLOAT_SOFT` + `GLIBC <= 2.20` gates.
   - Upgrade `.github/workflows/ci.yml` to `ubuntu-24.04`, add Docker Buildx GHA cache + Cargo cache, deduplicate `push`/`pull_request` triggers, enforce `cargo fmt --check`, `cargo clippy -- -D warnings`, LF line-ending check, ES5 AST gate, CardEngine unit tests, MathJax bundle gate, ELF ABI/GLIBC/`DT_NEEDED`/`.dynsym`/size gates, and upload a ready-to-unzip KUAL + KMC release archive (`kanki-armel.zip`) + ELF telemetry.
3. **Dual Launcher Packaging & Cross-Platform Deployer**:
   - Ship complete **KUAL extension** (`extensions/kanki/{config.xml,menu.json,kanki.sh,kanki-armel,views/,LICENSE,NOTICE,THIRD_PARTY_LICENSES.md}`) and a clean **KMC Scriptlet** (`documents/Kanki.sh`, zero self-modifying `sed -i` flash writes).
   - Cross-platform `tools/deploy_to_kindle.py` supporting `--prod` (default: `extensions/kanki` + `/mnt/us/anki_data`), `--dev` (`extensions/kanki-dev` + `/mnt/us/anki_data_test`), `--target <mount_path>`, `--backup-dir <path>`, SHA-256 production-isolation check in `--dev` mode, preserving existing `config.ini` and `user_fonts/`.

---

## 4. Migration Plan (`ranki` -> `Kanki`)

### 4.1 Clean Standalone Repository Initialization

1. Create fresh workspace at `C:\Users\Felyn\.gemini\antigravity\scratch\Kanki` (`git init -b main`, **no** `git clone` of `ranki`, zero 79.6 MB fork history).
2. Add `https://github.com/ankitects/anki` as submodule `anki` pinned cleanly at `3890e12c9e48c028c3f12aa58cb64bd9f8895e30` (`25.09.2`).
3. Add `origin` -> `https://github.com/F10w-0x00/Kanki.git`.
4. Leave `C:\Users\Felyn\.gemini\antigravity\scratch\ranki` completely untouched as an offline archive (preserving the owner's personal Anthropic font files on disk).

### 4.2 Target Directory Tree & Carry-Over vs Exclusion Inventory

```text
Kanki/
├── .cargo/config.toml               # Target linker config (armel)
├── .github/workflows/ci.yml         # Cached CI + gates + release .zip bundler
├── .gitattributes                   # Strict LF policy (no dead *.vala rule)
├── .gitignore                       # Ignores build/, target/, node_modules/, user_fonts/
├── .gitmodules                      # anki submodule (25.09.2)
├── Cargo.toml                       # package name = "kanki", AGPL-3.0-or-later
├── Cargo.lock                       # COMMITTED for 100% reproducible builds
├── CHECKLIST.md                     # Dependency-ordered execution checklist
├── CONSTRAINTS.md                   # Rebranded Kanki quality bar & hard gates
├── Dockerfile.armel                 # Pinned digest, SHA-256 verified, pruned deps
├── LICENSE                          # GNU AGPL v3.0 (AGPL-3.0-or-later)
├── NOTICE                           # Attribution: Ankitects/Anki, crazy-electron/ranki
├── README.md                        # Bilingual EN/ZH docs, install (KUAL & KMC), user_fonts
├── THIRD_PARTY_LICENSES.md          # MathJax (Apache-2.0), TeX WOFF & IBM Plex (SIL OFL 1.1)
├── build.rs                         # Clean ARMEL link script (drops unused libz)
├── package.json & package-lock.json # acorn ES5 AST verifier
├── anki/                            # Submodule: ankitects/anki @ 25.09.2
├── docs/
│   ├── ARCHITECTURE_AND_AUDIT.md    # This blueprint
│   └── MIGRATION_RUNBOOK.md         # Safe live KPW3 backup, WAL recovery & rollback guide
├── packaging/
│   ├── kual/
│   │   ├── config.xml               # Complete KUAL extension descriptor
│   │   └── menu.json                # Complete KUAL menu entry
│   ├── kmc/
│   │   └── Kanki.sh                 # Clean non-self-modifying Kindle Library scriptlet
│   └── kanki.sh                     # Launcher script (TZ, XDG -> /tmp, log rotation)
├── src/
│   ├── main.rs, lib.rs
│   ├── config.rs, i18n.rs, log.rs
│   ├── anki/{mod.rs, sync.rs}
│   ├── logic/mod.rs
│   ├── ffi/{mod.rs, gtk.rs, cairo.rs, webkit.rs, eink.rs}
│   └── ui/{mod.rs, deck_view.rs, review_view.rs, settings_view.rs,
│           dialog.rs, bridge.rs, focus_timer.rs, theme.rs, eink.rs}
├── tools/
│   ├── arm_linker_wrapper.sh        # Hardened sqlite3 symbol isolation
│   ├── glibc_compat.c               # Hardened Linux 3.0.35 / GLIBC <= 2.20 shim
│   ├── ci_build_armel.sh            # Build + all mechanical gates
│   ├── package_release.py           # Builds reproducible kanki-armel.zip (KUAL + KMC)
│   ├── deploy_to_kindle.py          # Cross-platform --prod / --dev safe USB deployer
│   ├── download_artifact.py         # Targets F10w-0x00/Kanki
│   ├── check_{symbols,dt_needed,dynsym}.py
│   ├── check_es5.js, check_lf.py
│   ├── test_card_engine.js, test_mathjax_bundle.js
│   └── fixtures/synthetic_stem_cards.json # Clean synthetic STEM torture suite (0 personal note_ids)
└── views/
    ├── card.html, card.css, card.js
    ├── fonts/ibm-plex/              # Static IBM Plex Sans (Reg/Ital/Bold) & Mono (Reg/Bold) + OFL.txt
    └── mathjax/                     # Pruned MathJax 2.7.9 + 22 TeX WOFF + LICENSE (Apache-2.0) + OFL.txt
```

**Explicitly Excluded from `Kanki` (Dead Fork Baggage / Legal / Privacy)**:
- `views/fonts/anthropic/*` (7 proprietary Anthropic/BSPK font files — **kept untouched in `ranki/` only**).
- `cargo-toml.patch`, `rslib-cargo-toml.patch` (dead Vala-era patches).
- `HANDOFF.md`, `SPEC.md`, `SPEC-v2-anki-ui-and-pipeline-prerender.md`, `SPEC-route-b-native-shell.md`, `docs/refactor/*` (9 obsolete/CRLF M0/Vala/KaTeX docs), `tasks/*`, `evidence/m0/*` (Vala v0.2 forensic dumps & 26 MB `.stable` binary).
- `tools/preview_cards.html` (stale KaTeX-era local preview harness).
- `tools/fixtures/collection_formulas.json` (contains 241 personal user notes & real Anki `note_id` timestamps — replaced by synthetic STEM fixtures in `tools/fixtures/synthetic_stem_cards.json`).
- ~116 KB dead desktop/IE6 files inside `views/mathjax/` (`config/default.js`, `extensions/Math{Menu,Events,Zoom}.js`, `extensions/fast-preview.js`, `extensions/toMathML.js`, `jax/output/HTML-CSS/fonts/TeX/Win{IE6,Chrome}/`).

### 4.3 Complete `ranki` -> `Kanki` Rebranding Matrix

| Scope | Legacy `ranki` Reference | Target `Kanki` Value |
| :--- | :--- | :--- |
| **Crate & Binary** | `Cargo.toml:2` `ranki`; `ranki-armel` (`ci_build_armel.sh:33`, `build-armel.yml:65`) | `kanki`; `kanki-armel` |
| **Kindle App ID & X11 Titles** | `src/ui/eink.rs:7` `ranki.ranki.ranki`; hardcoded in `src/ui/mod.rs:146,825` | Single constant `eink::APP_ID = "com.kanki.app"` interpolated into `L:A_N:application_ID:com.kanki.app_O:U_PC:N` & `L:D_N:dialog_ID:com.kanki.app_PC:N` |
| **Install & Views Paths** | `/mnt/us/extensions/ranki-dev/{config.ini,views,ranki.sh}` (`config.rs:47-55`, `ui/mod.rs:254`, `deploy_to_kindle.py:83-107`) | Resolve `current_exe().parent()` **first** (fixing `resolve_views_dir` bug), fallback `/mnt/us/extensions/kanki/{config.ini,views,kanki.sh}` (and `--dev` -> `kanki-dev`) |
| **Default Collection Path** | `/mnt/us/anki_data_test` (`config.rs:31`, `deploy_to_kindle.py:17`) | `/mnt/us/anki_data` in prod; `/mnt/us/anki_data_test` via `--dev` flag only |
| **Logs & Error Strings** | `/mnt/us/ranki_logs/ranki_dev_stdout.log` (`sync.rs:106,129`, `deploy_to_kindle.py:104-107`) | `/tmp/kanki.log` runtime -> flushed/rotated to `/mnt/us/extensions/kanki/logs/kanki.log` (generic localized error text) |
| **UI Branding** | `"RAnki"` (`deck_view.rs:125`, `ui/mod.rs:117`, `card.html:6`; `preview_cards.html` excluded) | `"Kanki"` |
| **WebView IPC & Markers** | `RA:` (`ui/mod.rs:1160`, `card.js:53`); `ranki-card` (`card.js:57,938`); `___RANKI_MATH_` (`card.js:200,248`) | `KA:`; `kanki-card`; `___KANKI_MATH_` (updated across JS unit & bundle tests) |
| **GitHub / CI / Docker** | `F10w-0x00/ranki`, `ranki-armel-builder`, `ranki_cfg_test_` | `F10w-0x00/Kanki`, `kanki-armel-builder`, `kanki_cfg_test_` |

### 4.4 Legal & Licensing Compliance Matrix

| Asset / Dependency | License | Required Compliance Artifacts in `Kanki` |
| :--- | :--- | :--- |
| **Kanki** (`src/`, `views/card.*`, `tools/`, `packaging/`) | **`AGPL-3.0-or-later`** | Root `LICENSE` (full GNU AGPL v3 text), `Cargo.toml` `license = "AGPL-3.0-or-later"`, source headers / `NOTICE`. |
| **Anki (`anki/rslib` & `anki_proto` 25.09.2)** | **`AGPL-3.0-or-later`** | Git submodule `anki/` + attribution in `NOTICE` and `THIRD_PARTY_LICENSES.md` (Ankitects Pty Ltd & contributors). |
| **`crazy-electron/ranki`** (0 lines carried over) | GPL-3.0 (upstream) | Gracious inspiration credit in `README.md` & `NOTICE` (no code copied). |
| **MathJax 2.7.9** (`views/mathjax/**/*.js`) | **Apache-2.0** | Verbatim `views/mathjax/LICENSE` (Apache-2.0) + copyright notice (`The MathJax Consortium`) in `THIRD_PARTY_LICENSES.md`. |
| **MathJax TeX WOFF Fonts** (22 files) | **SIL OFL 1.1** | Verbatim `views/mathjax/fonts/OFL.txt` preserving copyright (`Design Science, Inc.`) & Reserved Font Names (`MathJax_*`). |
| **IBM Plex Sans & Mono** (5 static files) | **SIL OFL 1.1** | Verbatim `views/fonts/ibm-plex/OFL.txt` + notice in `THIRD_PARTY_LICENSES.md`. |
| **Owner's Anthropic Fonts & `SonyReader Ming.ttf`** | Proprietary (Private) | **Never committed or redistributed.** Supported exclusively via gitignored on-device `user_fonts/` override. |

### 4.5 Safe Live KPW3 (`D:\`) Migration & Rollback Procedure

No files on `D:\` may be modified until Kanki builds green through all CI gates and passes host + JS verification. When deploying to the live KPW3:

1. **Step 1 — Mandatory Local Backup (Before Any Write to `D:\`)**:
   - Copy the entire `D:\anki_data\`, `D:\anki_data_test\` (**all 3 files together**: `collection.anki2`, `collection.anki2-wal` (`45,352 B`), and `collection.anki2-shm` (`32,768 B`)), `D:\extensions\ranki-dev\`, and `D:\documents\RAnki_Dev.sh` to a timestamped PC backup folder outside both repos (e.g., `%USERPROFILE%\Backups\kpw3-pre-kanki-<YYYYMMDD>\`).
   - Verify SHA-256 hashes of `D:\anki_data\collection.anki2` (`1,490,944 B`) before proceeding.
2. **Step 2 — Resolve the Uncheckpointed Nov 30 WAL in `D:\anki_data_test\`**:
   - Either: (a) safely eject KPW3, wake existing `ranki-dev`, tap `< Decks` and `Exit` so `ranki-armel` checkpoints its own Nov 30 review (`card 1795684670544`) cleanly into `collection.anki2`, then reconnect USB; **or** (b) after copying the DB+WAL+SHM triple to the PC backup, run `PRAGMA wal_checkpoint(TRUNCATE);` on the backup copy to verify the Nov 30 review is preserved (`revlog` count increases from `77` -> `78`) before deploying Kanki.
3. **Step 3 — Parallel `--dev` Smoke Test (Zero Risk to Production)**:
   - Run `python tools/deploy_to_kindle.py --dev` to deploy into `D:\extensions\kanki-dev\` targeting `/mnt/us/anki_data_test` (verifying 0-byte modification on `D:\anki_data\`).
   - Optionally drop personal Anthropic fonts into `D:\extensions\kanki-dev\user_fonts\` to validate the private font override on-device.
   - Eject and verify on KPW3: cold startup, 50+ card review streak (confirming steady RSS `<= 40 MiB`, 0 monotonic leak, periodic GC16 refresh, tap debounce, cover-sleep WAL checkpoint leaving 0-byte `-wal`, OSK focus switching, DB-only sync, and clean `Exit`).
4. **Step 4 — Gated Production Promotion & Rollback**:
   - After `--dev` sign-off, deploy `python tools/deploy_to_kindle.py --prod` to `D:\extensions\kanki\` + `D:\documents\Kanki.sh` targeting `/mnt/us/anki_data` (preserving existing `hkey`/`sync_server` if migrated).
   - **Instant Rollback**: Because `D:\extensions\ranki-dev\` and `D:\documents\RAnki_Dev.sh` remain untouched during `--dev` testing (and backed up on PC prior to `--prod`), rolling back requires only restoring `D:\anki_data\` (if needed) and launching `RAnki_Dev.sh` or deleting `D:\extensions\kanki\` + `D:\documents\Kanki.sh`.
   - **Optional User-Approved Storage Cleanup (~824 MiB reclaimable later)**: Once Kanki is proven daily-driver stable, the user may separately reclaim `D:\ranki_logs\shots\` (`501.1 MiB`), unused `D:\anki_data{,_test}\.assets\` (`122.8 MiB`), redundant `collection.media` audio copies (`200.2 MiB`), and old `D:\documents\Nov_13_*.tgz` (`5.4 MiB`) — never automated by the deployer.
