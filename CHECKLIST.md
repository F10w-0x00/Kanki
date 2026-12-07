# Kanki Implementation & Migration Checklist

> **Repository Target**: `C:\Users\Felyn\.gemini\antigravity\scratch\Kanki` -> `https://github.com/F10w-0x00/Kanki` (clean standalone repo, zero `ranki` fork history)
> **Hardware Target**: Amazon Kindle Paperwhite 3 (KPW3 / 7th Gen, Device `G1` / `DP75SDI`, FW `5.14.3.0.1`, Linux `3.0.35-lab126`, single-core ARM Cortex-A9 @ 1 GHz, 512 MB RAM / ~503 MiB usable co-resident with Kindle `cvm`, 300 PPI 1072x1448 Carta E-Ink, `armel` soft-float `GLIBC <= 2.20`, `/mnt/us` on `fuse.fsp -> /dev/loop/0 -> vfat -> eMMC`)
> **Baseline Audit Sources**: Phase 1 read-only audits (`core-srs-audit`, `ui-eink-audit`, `arch-build-audit`, `device-telemetry`, `audit-verifier`)

---

## Progress Tracker

| Stage / Tier | Scope | Tasks | Completed | Status |
| :--- | :--- | :---: | :---: | :--- |
| **Stage 0 (P0)** | Clean Standalone Repo Bootstrap & Legal Compliance | 6 | 5 | In Progress |
| **Tier P0** | Critical Correctness, Data Integrity & Memory/Crash Fixes | 12 | 12 | Complete |
| **Tier P1** | Performance, E-Ink UX & SRS Fidelity | 13 | 4 | In Progress |
| **Tier P2** | Architecture Decomposition, Build Hardening & DX | 8 | 0 | Pending |
| **Total** | **All Migration & Engineering Tasks** | **39** | **21** | **21 / 39** |

---

## Approved Architectural Decisions & Hard Constraints

1. **Clean Standalone Repository**: Initialize `Kanki` from scratch at `C:\Users\Felyn\.gemini\antigravity\scratch\Kanki` targeting `https://github.com/F10w-0x00/Kanki` with `anki` submodule pinned at `3890e12c9e48c028c3f12aa58cb64bd9f8895e30` (Anki `25.09.2`) and zero `ranki` fork history.
2. **License & Typography Compliance**:
   - License `Kanki` under **`AGPL-3.0-or-later`** (matching statically linked `anki/rslib`), credit `crazy-electron/ranki` as original inspiration in `README.md`/`NOTICE`, and ship `THIRD_PARTY_LICENSES.md` (MathJax Apache-2.0, TeX WOFF SIL OFL 1.1, IBM Plex SIL OFL 1.1).
   - Bundle static **IBM Plex Sans** (`Regular`, `Italic`, `Bold`) + **IBM Plex Mono** (`Regular`, `Bold`) under SIL OFL 1.1.
   - **Personal Font Preservation**: Never delete or modify `ranki/views/fonts/anthropic/` on the developer PC. Support an untracked/gitignored private local font override (`user_fonts/` + `config.ini` custom font paths) plus Kindle stock CJK fallbacks.
3. **Images Disabled by Design**: Keep card images disabled with a clean E-Ink placeholder (`[Image]` / `[图片]`), zero WebKit image fetch/decode RAM overhead, and DB-only AnkiWeb sync (0 media downloads).
4. **Co-Resident RAM Budget**: Remain co-resident with Kindle framework (`cvm`) for instant magnetic-cover sleep/wake, targeting **Kanki VmRSS <= 30–40 MiB** with **<= 2 MiB net RSS drift across 100+ cards** (fixing the observed 29.6 -> 52.5 MiB / +77% monotonic leak).
5. **Dual Launcher & Device Safety**: Ship both a non-self-modifying **KMC Scriptlet** (`documents/Kanki.sh`) and a complete **KUAL extension** (`extensions/kanki/{config.xml,menu.json,kanki.sh}`). Default production `collection_dir=/mnt/us/anki_data` (`--dev` targets `extensions/kanki-dev` + `/mnt/us/anki_data_test`). **Mandatory local backup before any write to live Kindle `D:\`.**

---

## Quality Bar & Verification Commands

Every commit MUST keep all applicable gates green (strict Unix LF `\n`, zero `#[allow(warnings)]`, zero hardcoded secrets/PII):

```bash
# 1. Host pure-Rust formatting, lints & unit/integration tests
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --lib --locked

# 2. Frontend ES5 & CardEngine verification (WebKitGTK 1.0 / 2012 JSC)
node tools/check_es5.js views/card.js
node tools/test_card_engine.js
node tools/test_mathjax_bundle.js

# 3. Line-ending & hygiene gate (0 CRLF tracked files)
git ls-files -z | xargs -0 python3 -c "import sys; bad=[p for p in sys.argv[1:] if b'\r\n' in open(p,'rb').read()]; assert not bad, bad"

# 4. Containerized ARMEL cross-build & mechanical ELF gates
docker build -t kanki-armel-builder -f Dockerfile.armel .
docker run --rm -v "$(pwd):/workspace" kanki-armel-builder /bin/bash /workspace/tools/ci_build_armel.sh
python3 tools/check_symbols.py build/kanki-armel      # Max GLIBC <= 2.20 (target <= 2.18)
python3 tools/check_dt_needed.py build/kanki-armel    # Kindle OS 5.14.3 whitelist only
python3 tools/check_dynsym.py build/kanki-armel       # 0 exported sqlite3_* symbols
```

**Definition of Done (Release)**: All 39 tasks checked; all 4 mechanical gates pass; binary `<= 15 MiB` (stretch `<= 12 MiB`); real KPW3 smoke test confirms 0 crashes, WAL = 0 B after cover sleep, RSS <= 30–40 MiB across 100 cards, and 0 unintended writes to `D:\anki_data`.

---

## Stage 0: Clean Standalone `Kanki` Repo Bootstrap & Legal Compliance (P0)

- [x] **S0-1: Bootstrap clean standalone `Kanki` repository, git rules & `anki` submodule pin**
  - **Scope**: Initialize `C:\Users\Felyn\.gemini\antigravity\scratch\Kanki` as a fresh repo (branch `main`, remote `https://github.com/F10w-0x00/Kanki.git`, zero `ranki` fork history), add `.gitmodules` pinning `anki` to `3890e12c9e48c028c3f12aa58cb64bd9f8895e30` (`25.09.2`), author clean `.gitignore` (including `user_fonts/`, `views/fonts/user/`, `build/`, `target/`, `node_modules/`, `*.tmp`) and `.gitattributes` enforcing `* text=auto eol=lf` with zero `.vala` entries.
  - **Targets**: `.gitmodules`, `.gitignore`, `.gitattributes`
  - **Acceptance Criteria**: `git log --oneline` has clean standalone history; `git submodule status` resolves `3890e12c`; CRLF check returns 0 files; `ranki/` and `D:\` remain untouched.

- [x] **S0-2: Establish `AGPL-3.0-or-later` license, `NOTICE` & `THIRD_PARTY_LICENSES.md`**
  - **Scope**: Add full GNU AGPLv3 text as root `LICENSE`, set `license = "AGPL-3.0-or-later"`, `description`, and `repository` in `Cargo.toml`, add `NOTICE` crediting `crazy-electron/ranki` as original inspiration (while noting standalone clean-room Rust implementation), and create `THIRD_PARTY_LICENSES.md` + `views/mathjax/LICENSE` (Apache-2.0) + `views/mathjax/fonts/OFL.txt` (SIL OFL 1.1, preserving `MathJax_*` RFN) + `views/fonts/ibm-plex/OFL.txt` (SIL OFL 1.1).
  - **Targets**: `LICENSE`, `NOTICE`, `THIRD_PARTY_LICENSES.md`, `Cargo.toml`, `views/mathjax/LICENSE`, `views/mathjax/fonts/OFL.txt`, `views/fonts/ibm-plex/OFL.txt`
  - **Acceptance Criteria**: License files match exact OSI/FSF/SIL texts; `Cargo.toml` passes `cargo metadata --no-deps`; every vendored third-party asset has matching license and copyright notice.

- [x] **S0-3: Clean source & asset import excluding dead fork baggage & personal data**
  - **Scope**: Port active Route B Rust modules (`src/`), `build.rs`, `Cargo.toml`, `.cargo/config.toml`, `views/{card.html,card.css,card.js,mathjax/}`, `Dockerfile.armel`, `.github/workflows/`, `package.json`, `package-lock.json`, and active `tools/` scripts into `Kanki`. Explicitly exclude dead legacy files: `cargo-toml.patch`, `rslib-cargo-toml.patch`, `HANDOFF.md`, `SPEC*.md`, `docs/refactor/`, `tasks/`, `evidence/m0/`, stale `tools/preview_cards.html`, proprietary `views/fonts/anthropic/`, and personal `tools/fixtures/collection_formulas.json` (never deleting anything inside `ranki/`).
  - **Targets**: `src/`, `views/`, `tools/`, `build.rs`, `.cargo/config.toml`, `Dockerfile.armel`, `.github/`
  - **Acceptance Criteria**: `find` audit confirms 0 excluded legacy files, 0 Anthropic font binaries, and 0 real user `note_id`s exist anywhere in `Kanki/`; `ranki/` working tree remains 100% unmodified.

- [x] **S0-4: Bundle static IBM Plex Sans & Mono (SIL OFL 1.1) & add private local font override**
  - **Scope**: Add static `IBMPlexSans-{Regular,Italic,Bold}.ttf` and `IBMPlexMono-{Regular,Bold}.ttf` under `views/fonts/ibm-plex/` (zero `fvar` variable tables, zero `.ttf`/`.woff` format duplication). Wire `@font-face` for Regular, Italic, Bold, and Mono in `views/card.css` and Fontconfig registration in `src/ui/theme.rs` (eliminating faux-bold blur). Add gitignored private local font override support (`<install_dir>/user_fonts/` auto-discovery for Regular/Italic/Bold/Mono/CJK plus 3 optional `config.ini` keys: `font_sans_path`, `font_mono_path`, `font_cjk_path`) with automatic stock Kindle CJK fallback (`/var/local/font/mnt/zh-Hans_font`, `/usr/java/lib/fonts`, `Songti SC`/`STSong`/`Droid Sans Fallback`) and remove the duplicate `SonyReader Ming` `@font-face` in `views/card.js:921-925`.
  - **Targets**: `views/fonts/ibm-plex/`, `views/card.css`, `views/card.js`, `src/config.rs`, `src/ui/theme.rs`
  - **Acceptance Criteria**: Python `fontTools`/table check verifies 0 `fvar` tables and SIL OFL 1.1 license tags on all bundled fonts; unit tests verify default IBM Plex stack, optional `config.ini` font overrides, and fallback when `user_fonts/` is absent.

- [x] **S0-5: Complete `ranki` -> `Kanki` rebrand & fix `resolve_views_dir()` precedence**
  - **Scope**: Rename crate/binary (`kanki` / `kanki-armel`), centralize `eink::APP_ID` (`"com.kanki.app"`) and reuse it in X11 window/dialog titles (`L:A_N:application_ID:com.kanki.app_O:U_PC:N`, `L:D_N:dialog_ID:com.kanki.app_PC:N`) and LIPC calls, update install/log paths (`/mnt/us/extensions/kanki`, default `collection_dir=/mnt/us/anki_data`), update UI brand `"Kanki"`, update IPC markers (`KA:`, `kanki-card`, `___KANKI_MATH_`), percent-encode `file://` card URI (`src/ui/mod.rs:136`), gate `D:/` fallback behind `#[cfg(windows)]` (`src/config.rs:195-206`), and fix `resolve_views_dir()` to check `KANKI_VIEWS_DIR` -> `current_exe().parent()/views` -> `/mnt/us/extensions/kanki/views` -> `./views`.
  - **Targets**: `Cargo.toml`, `src/main.rs`, `src/config.rs`, `src/anki/sync.rs`, `src/ui/{mod,deck_view,eink}.rs`, `views/{card.html,card.js}`, `tools/*`, `.github/workflows/*`
  - **Acceptance Criteria**: `rg -i "ranki"` across `Kanki/` returns hits only in `NOTICE`/`README.md` attribution; unit tests prove `resolve_views_dir()` prioritizes sibling `exe_dir/views` over `/mnt/us/extensions/...` and encodes spaces/`#`/`%` in `file://` URIs.

- [ ] **S0-6: Commit reproducible `Cargo.lock` & prune unused root build dependencies**
  - **Scope**: Remove unused `reqwest` `"json"` and `tokio` `"macros"` features from root `Cargo.toml`, remove unused `cargo:rustc-link-lib=z` from `build.rs`, generate and commit root `Cargo.lock`, and switch CI/build scripts to `cargo test --lib --locked` and `cargo build --release --locked`.
  - **Targets**: `Cargo.toml`, `Cargo.lock`, `build.rs`, `tools/ci_build_armel.sh`
  - **Acceptance Criteria**: `Cargo.lock` is tracked; `cargo test --lib --locked` passes cleanly on host; Docker `armel` build succeeds with `--locked` and passes `check_symbols.py`, `check_dt_needed.py`, `check_dynsym.py`.

---

## Tier P0: Critical Correctness, Data Integrity & Memory/Crash Fixes

- [x] **P0-1: Guarantee SQLite WAL durability on `fuse.fsp` + `vfat` (verified checkpoint-after-rating & `busy_timeout`)**
  - **Scope**: Replace `execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")` in `src/anki/mod.rs:425-434` with row-inspecting query checking `(busy, log, checkpointed)` (`busy == 0 && checkpointed == log`), returning `Err` on partial/busy checkpoint. Set `PRAGMA busy_timeout = 3000;` on open. Run verified WAL checkpoint after every `rate_card()`, `undo()`, `bury_current()`, and `suspend_current()` (plus `BackToDecks` and `close_collection()`), logging/surfacing any checkpoint or close failure instead of discarding with `let _ = ...`.
  - **Targets**: `src/anki/mod.rs`, `src/anki/sync.rs`, `src/ui/mod.rs`
  - **Acceptance Criteria**: Unit/integration test using a file-backed SQLite DB verifies `collection.anki2-wal` is 0 bytes (or absent) immediately after `rate_card()`, `undo()`, `bury_current()`, and `suspend_current()`, and tests that a locked reader triggers an explicit `Err` from `wal_checkpoint()`.

- [x] **P0-2: Add POSIX signal handling (`SIGTERM`/`SIGINT`/`SIGHUP`) & Kindle `powerd`/`volumd` LIPC sleep/USB listeners**
  - **Scope**: Register async-signal-safe self-pipe handlers for `SIGTERM`, `SIGINT`, and `SIGHUP` integrated into the GLib main loop (`g_io_add_watch`) to run verified WAL checkpoint + `close_collection()` + clean exit. Add a lightweight Kindle LIPC event watcher (`lipc-wait-event` or `liblipc` subscription when present on device) for `com.lab126.powerd` (`goingToScreenSaver`, `suspending`, `outOfScreenSaver`) and `com.lab126.volumd` (`userstoreUnmounting`, `userstoreMounted`) to checkpoint and close `collection.anki2` prior to sleep/USB export and transparently reopen on wake.
  - **Targets**: `src/ui/mod.rs`, `src/ui/eink.rs`, `src/anki/mod.rs`, `src/ffi/{gtk,eink}.rs`
  - **Acceptance Criteria**: Host test sends `SIGTERM`/`SIGINT` to a test harness and verifies clean DB close & 0-byte WAL; on-device verification confirms closing magnetic cover or plugging USB logs checkpoint + close and leaves 0-byte `-wal` on `/mnt/us`.

- [x] **P0-3: Unlink stale `-wal`/`-shm` around `FullDownload` & bypass local DB open when corrupt**
  - **Scope**: In `src/anki/sync.rs`, when executing `SyncMode::FullDownload`: (a) do not require `CollectionBuilder::new(&col_path).build()` to succeed before downloading if local `collection.anki2` is corrupt or missing (download directly to a temp file in `col_path.parent()`, verify `integrity_check` + `update col set ls=mod`, close, unlink any pre-existing `collection.anki2-wal` and `collection.anki2-shm`, then fsync-atomic rename temp file to `collection.anki2`); (b) ensure `FullUpload` also checkpoints and verifies clean close before reading.
  - **Targets**: `src/anki/sync.rs`
  - **Acceptance Criteria**: Unit test places a corrupt `collection.anki2` + non-empty stale `-wal`/`-shm` in a temp dir, runs the `FullDownload` replacement path, and verifies the stale `-wal`/`-shm` are removed and the replacement DB opens cleanly with `quick_check = ok`.

- [x] **P0-4: Make `AppConfig::save()` fsync-atomic, sanitize INI output & stop swallowing errors**
  - **Scope**: Update `AppConfig::save()` (`src/config.rs:156-181`) to write `config.ini.tmp`, call `file.sync_all()`, atomically `fs::rename` over `config.ini`, and `sync_all()` the parent directory (remove the unsafe `O_TRUNC` direct `fs::write` fallback). Strip `\r`/`\n` in `serialize_ini()` for all fields (preventing server `Location:` header INI injection). Change `AppConfig::load()` missing-file fallback to `exe_dir/config.ini` instead of hardcoded `/mnt/us/extensions/...`. Propagate and display UI error banners/status for all `config.save()` sites (`src/ui/mod.rs:1375-1577`) and log/handle `Err` from `undo()`, `bury_current()`, `suspend_current()`, and `refresh_current_immediate()`.
  - **Targets**: `src/config.rs`, `src/ui/mod.rs`
  - **Acceptance Criteria**: Unit tests verify `\r`/`\n` sanitization, missing-file fallback path, read-only target returning `Err` without truncating existing `config.ini`, and `rg "let _ = .*config\.save"` returns 0 matches.

- [x] **P0-5: Fix `rate_card()` permanent review deadlock on day rollover / modified card**
  - **Scope**: In `src/anki/mod.rs:253-307`, borrow `&self.current_states` (or clone) instead of calling `.take()` before `col.answer_card(&mut answer)` succeeds; clear `current_card_id`/`current_states` only on `Ok`. On `answer_card` failure (e.g., `"card was modified"` after overnight sleep across 4 AM rollover), invalidate stale queue (`refresh_current_immediate()`), re-render the refreshed head card, and show a clear non-blocking notice in `src/ui/mod.rs` instead of silently logging and wedging the UI.
  - **Targets**: `src/anki/mod.rs`, `src/ui/mod.rs`
  - **Acceptance Criteria**: Unit test simulates a day rollover / card modification between `enter_deck()` and `rate_card()`, asserts `rate_card()` recovers cleanly without returning `"No active scheduling states"` on retry, and verifies subsequent rating succeeds.

- [x] **P0-6: Escape ES5 line terminators (`U+2028`/`U+2029`) & log `\0` in Host->WebView JS bridge**
  - **Scope**: Add a `js_safe_json()` helper that replaces literal `\u{2028}` with `\\u2028`, `\u{2029}` with `\\u2029`, and `</` with `<\/` on all serialized payloads passed to `webkit_web_view_execute_script` (`apply_advance_result`, `push_card_config_to_webview`). Log an explicit error in `exec_card_script()` if `CString::new` encounters an interior `\0` instead of silently dropping the script.
  - **Targets**: `src/ui/mod.rs`, `src/ui/review_view.rs`
  - **Acceptance Criteria**: Unit test encodes card HTML/CSS containing `\u{2028}`, `\u{2029}`, and `</script>`, asserts no raw U+2028/U+2029 remain, and JS test parses the generated script cleanly under strict ES5 (`acorn` `ecmaVersion: 5`).

- [x] **P0-7: Add 250–350ms post-transition tap debounce & strict `GDK_BUTTON_PRESS`/`button == 1` filtering**
  - **Scope**: Filter all `button-press-event` callbacks in `src/ui/mod.rs` to accept only `(*event).type_ == GDK_BUTTON_PRESS` (ignoring `GDK_2BUTTON_PRESS`/`GDK_3BUTTON_PRESS`) and `(*event).button == 1`. Add a monotonic timestamp guard (300ms cooldown) after `FlipCard`, `Rate`, `SelectDeck`, `BackToDecks`, and `Sync` transitions so E-Ink visual lag cannot cause double-taps on overlapping `BTN_FULL`/`rate_rect(0..3)` hitboxes to submit accidental SRS grades or trigger duplicate syncs.
  - **Targets**: `src/ffi/gtk.rs`, `src/ui/mod.rs`, `src/ui/review_view.rs`, `src/logic/mod.rs`
  - **Acceptance Criteria**: Pure-Rust unit tests verify rapid press sequences (`< 300ms` after flip/rate) are rejected and `GDK_2BUTTON_PRESS`/non-primary buttons are ignored; normal taps `>= 300ms` pass immediately.

- [x] **P0-8: Cap SQLite page cache to 4 MiB (`PRAGMA cache_size = -4096`)**
  - **Scope**: Immediately after every `CollectionBuilder::build()` (`src/anki/mod.rs:140` and `src/anki/sync.rs:283`), apply `col.storage.db().pragma_update(None, "cache_size", -4096)` (4 MiB instead of `rslib`'s desktop 40 MiB `-40 * 1024`). Verify query latency remains snappy on KPW3.
  - **Targets**: `src/anki/mod.rs`, `src/anki/sync.rs`
  - **Acceptance Criteria**: Unit test queries `PRAGMA cache_size` on an opened `AnkiService` collection and asserts `-4096`; on-device KPW3 check confirms reduced RSS headroom.

- [x] **P0-9: Tune WebKitGTK 1.0 (`DOCUMENT_VIEWER` cache model, settings lockdown & off-flash cache)**
  - **Scope**: Extend `src/ffi/webkit.rs` with `webkit_set_cache_model`, `webkit_web_view_get_settings`, and `g_object_set` bindings. On startup, set `WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER` (0) and disable `enable-plugins`, `enable-page-cache`, `enable-html5-local-storage`, `enable-html5-database`, `enable-offline-web-application-cache`, `enable-dns-prefetching`, `enable-spell-checking`, and `enable-smooth-scrolling`. In launcher script `kanki.sh`, point `XDG_CACHE_HOME=/tmp/kanki_xdg/cache` and `XDG_DATA_HOME=/tmp/kanki_xdg/data` so WebKit1 never writes cache/DB files to `/mnt/us` eMMC flash.
  - **Targets**: `src/ffi/webkit.rs`, `src/ui/review_view.rs`, `tools/deploy_to_kindle.py`
  - **Acceptance Criteria**: Binary passes `check_symbols.py` and `check_dt_needed.py` (all symbols in `libwebkitgtk-1.0.so.0`); on-device `lsof`/directory check confirms 0 WebKit cache writes under `/mnt/us/`.

- [x] **P0-10: Disable MathJax double-pass `FastPreview`/`AssistiveMML`/menus & fix `ElementJax` RSS leak**
  - **Scope**: Because `views/mathjax/jax/output/HTML-CSS/` ships no standalone `config.js` (inlined in `config/TeX-AMS_HTML.js`), keep `?config=TeX-AMS_HTML` and explicitly disable `FastPreview`, `AssistiveMML`, `showMathMenu`, `showMathMenuMSIE`, `MathZoom`, `MathEvents`, and `accessibility-menu` via unified `MathJax.Hub.Config` (single HTML-CSS pass, ~50% fewer DOM nodes, zero unreachable event handlers). In `views/card.js`, before overwriting `cardEl.innerHTML` (and on `BackToDecks` / `showFinished`), iterate `MathJax.Hub.getAllJax(cardEl)` and call `jax.Remove()`, and add a `CardEngine.resetForExit()` method that cancels pending timers and clears all 4 slots cleanly.
  - **Targets**: `views/card.html`, `views/card.js`, `src/ui/mod.rs`
  - **Acceptance Criteria**: `tools/test_card_engine.js` verifies `jax.Remove()` is invoked before every slot reuse and `resetForExit()` clears slots; `tools/check_es5.js` passes; on-device 100-card stress test holds Kanki RSS `<= 40 MiB` with `<= 2 MiB` net growth.

- [x] **P0-11: Fix zombie `<defunct>` child process leak in `src/ui/eink.rs`**
  - **Scope**: Set `SIGCHLD` disposition to `SIG_IGN` (with `SA_NOCLDWAIT`) at startup OR reap every spawned `Child` (`eips`, `lipc-set-prop`, `lipc-send-event`) cleanly on a dedicated helper/non-blocking reaper so no child process ever remains `<defunct>`. Also redirect `eips` stdout/stderr to `/dev/null` to eliminate the 2-line `update_to_display` / `swipe feature is not supported` log spam.
  - **Targets**: `src/ui/eink.rs`, `src/ui/mod.rs`
  - **Acceptance Criteria**: Running 50+ refresh/keyboard invocations on Linux leaves 0 `<defunct>` child processes under Kanki's PID in `/proc` / `ps`.

- [x] **P0-12: Guard pre-1970 RTC abort & harden `tools/glibc_compat.c` shims**
  - **Scope**: At startup before touching `anki/rslib`, check `SystemTime::now().duration_since(UNIX_EPOCH)` and show a clear clock-error screen/log instead of triggering `panic = "abort"` inside `rslib/src/timestamp.rs:118` if a drained Kindle boots with RTC < 1970. In `tools/glibc_compat.c`: (a) reuse a process-wide cached `/dev/urandom` FD (opened with `O_RDONLY | O_CLOEXEC`, atomic/mutex-safe) so `getrandom()` never leaks syscalls or aborts on transient `EMFILE`; (b) inspect `cmd` in `__wrap_fcntl`/`__wrap_fcntl64` so 2-arg commands (`F_GETFD`, `F_GETFL`, etc.) never read `va_arg` (eliminating C UB) and 64-bit `struct flock` calls map cleanly to `F_GETLK64`/`F_SETLK64`/`F_SETLKW64`.
  - **Targets**: `src/ui/mod.rs`, `tools/glibc_compat.c`, `build.rs`
  - **Acceptance Criteria**: `glibc_compat.c` compiles with `-Wall -Wextra -Werror`; armel binary passes `check_symbols.py` (`<= GLIBC_2.18`); unit test covers clock-guard helper.

---

## Tier P1: Performance, E-Ink UX & SRS Fidelity

- [ ] **P1-1: Implement direct `/dev/fb0` `mxcfb` ioctl E-Ink driver & configurable N-card auto-GC16 refresh**
  - **Scope**: Implement KPW3 `MXCFB_SEND_UPDATE` ioctl on `/dev/fb0` inside `src/ffi/eink.rs` + `src/ui/eink.rs` (supporting targeted rect `DU`/`GL16`/`GC16` updates with safe reaped `eips -f` fallback when `/dev/fb0` is unavailable). Add a review card counter triggering automatic full GC16 anti-ghosting refresh every `refresh_interval_cards` cards (default `20` in `config.ini`, `0` = manual only), and trigger clean refreshes on Settings open and Login->Decks transitions.
  - **Targets**: `src/ffi/eink.rs`, `src/ui/eink.rs`, `src/config.rs`, `src/ui/mod.rs`
  - **Acceptance Criteria**: Unit test verifies `refresh_interval_cards` config parsing (`0` = manual only, default `20`) and N-card trigger cadence; on-device test confirms full GC16 flash fires cleanly every 20 cards without `eips` log noise or fork overhead.

- [ ] **P1-2: Eliminate 4-frame deck entry & Bury/Suspend blank-flash artifacts**
  - **Scope**: Call `CardEngine.resetForExit()` on `BackToDecks` so stale cards from a prior deck never flash on next entry. Defer switching `GtkNotebook` to `PAGE_REVIEW` (or keep initial card reveal atomic) until `RENDER_DONE` completes. Clear `needs_clean_refresh` when `enter_deck()` returns `DeckFinished`. For `Bury`/`Suspend`, skip `run_choice_dialog`'s unconditional 450ms refresh and instead set `needs_clean_refresh = true` so GC16 fires *after* the next card's `RENDER_DONE`.
  - **Targets**: `src/ui/mod.rs`, `views/card.js`
  - **Acceptance Criteria**: Manual/logged trace confirms `BackToDecks` clears WebView, `SelectDeck` emits a single post-render refresh, `DeckFinished` leaves `needs_clean_refresh == false`, and `Bury`/`Suspend` never flash a blank screen.

- [ ] **P1-3: Add expose dirty-rect clipping, scoped `queue_draw_area` & remove solid-black press inversions**
  - **Scope**: Clip all Cairo `expose-event` handlers to `(*event).area` (`cairo_rectangle` + `cairo_clip`) and coalesce queued exposes when `(*event).count > 0`. Replace unconditional full-widget `gtk_widget_queue_draw` on no-op releases and disabled buttons (`!has_prev`/`!has_next`) with targeted `gtk_widget_queue_draw_area` only when state changed. Replace full-row (`960x114`) and `Show Answer` (`1016x92`) solid-black press inversions with crisp 3px black border/underline press feedback (eliminating 2-frame black-box ghosting). Remove unused `GDK_POINTER_MOTION_MASK` from `DeckView` (`src/ui/deck_view.rs:420`), and tune `card.css` / Cairo gray tones (`0.85`/`0.88`/`#f7f7f7` -> crisp 4-bit Carta contrast, removing `-webkit-font-smoothing: antialiased`).
  - **Targets**: `src/ui/{deck_view,review_view,settings_view,mod,theme}.rs`, `views/card.css`
  - **Acceptance Criteria**: `rg "GDK_POINTER_MOTION_MASK" src/ui/deck_view.rs` returns 0 matches; no solid-black full-row/button fill occurs on press; `expose-event` handlers respect `(*event).area` and `(*event).count`.

- [ ] **P1-4: Harden Focus Timer (`CAIRO_ANTIALIAS_NONE`, modal/settings pause, post-render start & configurable duration)**
  - **Scope**: Call `cairo_set_antialias(cr, CAIRO_ANTIALIAS_NONE)` in `FocusTimerWidget::draw()` (`src/ui/focus_timer.rs:80`). Pause timer (preserving remaining seconds) whenever `···` menu dialog or Settings opens, and resume on return instead of resetting to 20s. Start the countdown on `RENDER_DONE` (after cold MathJax finishes) rather than before JS render. Add configurable `focus_timer_secs` in `config.ini` + Settings toggle (default `20`, `0` = disabled, subsuming enable/disable).
  - **Targets**: `src/ui/focus_timer.rs`, `src/logic/mod.rs`, `src/ui/{mod,settings_view}.rs`, `src/config.rs`
  - **Acceptance Criteria**: Pure-Rust `FocusTimerState` tests verify pause/resume preserves exact remaining seconds and `focus_timer_secs=0` keeps timer `Hidden` (0 Hz wakeups); `CAIRO_ANTIALIAS_NONE` is applied before drawing arc/ring.

- [ ] **P1-5: Expand 300 PPI hitboxes, add Exit confirmation & fix overflow/clamp panics**
  - **Scope**: Extend top-bar and footer button hitboxes vertically to full bar height (84px / ~7.1 mm on 300 PPI) with increased spacing between adjacent destructive/action pills (`Refresh`/`Exit`, `Undo`/`···`). Add a crisp confirmation modal on `Exit` (preventing accidental app close). Fix `src/ui/review_view.rs:240` `.clamp(320.0, 660.0 - total_w)` panic when `total_w > 340.0` by clamping upper bound with `.max(320.0)`. Widen `DeckView` count columns for 5-digit counts, clamp subdeck indent (`depth.min(6)`), and bound `ChoiceDialogState` message height with scroll/truncation so Cancel never clips off-screen.
  - **Targets**: `src/ui/{deck_view,review_view,settings_view,mod}.rs`, `src/i18n.rs`
  - **Acceptance Criteria**: Unit tests verify `counter_start_x` calculation with 6-digit queue counts never panics, `DeckView` deep nesting (`depth = 20`) stays within bounds, and `ChoiceDialog` with a 1,000-char server message keeps all buttons inside `SCREEN_H - 120`.

- [ ] **P1-6: Fix Settings OSK focus race, Enter handling & `kb` D-Bus `ServiceUnknown` errors**
  - **Scope**: Debounce `on_entry_focus_out` by 80ms (canceling pending close if another `GtkEntry` receives `focus-in-event`), add `activate` (Enter) handlers to advance focus / submit login, allow tapping blank Settings background to clear focus & dismiss OSK, set explicit max width on `status_label` so long error text never pushes inputs into the bottom 520px OSK zone, prevent `SettingsAction::SetLang` from clobbering unsaved `entry_server` input, and fix the `kb` `org.freedesktop.DBus.Error.ServiceUnknown` log spam using clean `APP_ID` / proper Kindle keyboard invocation.
  - **Targets**: `src/ui/{mod,settings_view,eink}.rs`, `src/ffi/{gtk,eink}.rs`
  - **Acceptance Criteria**: Switching focus between Email -> Password -> Server never flickers/closes OSK; switching language preserves unsaved server field text; `kb` syslog shows zero `ServiceUnknown` errors on keyboard open.

- [ ] **P1-7: Fix `flipToAnswer()` raw-TeX race, `pending_card_script` queue & WebView pointer pass-through**
  - **Scope**: Track `backReady` per group in `views/card.js`: if user flips while back MathJax is still rendering, keep back slot `visibility: hidden` until its MathJax callback completes, then reveal atomically and emit true `FLIP_DONE` elapsed time (zero raw TeX flash, zero fake `ms: 1`). Replace single-slot `pending_card_script: Option<String>` in `src/ui/mod.rs` with a `VecDeque<String>` command queue, defer `CARD_READY` script execution via `g_idle_add` (avoiding re-entrant `execute_script` inside `notify::title`), and drop redundant `PAGE_STATE` emit immediately before `RENDER_DONE`/`FLIP_DONE`. Only intercept WebView swipe/tap paging when `page_total > 1`, letting single-page interactive elements (`<details>`, `[hint:]`) receive taps cleanly, and adjust pagination overlap for tall display equations.
  - **Targets**: `views/card.js`, `src/ui/mod.rs`
  - **Acceptance Criteria**: `tools/test_card_engine.js` verifies flipping mid-back-render waits for atomic reveal and emits 1 `FLIP_DONE` (no duplicate `PAGE_STATE`); host test verifies queuing `renderImmediate` followed by `pageScroll` before `CARD_READY` preserves both in order.

- [x] **P1-8: Fix `Op::SetCurrentDeck` undo pollution & read-only deck-browsing DB writes**
  - **Scope**: Avoid calling `col.set_current_deck()`'s undoable transaction when merely opening a deck for study (or only persist `curDeck` via non-undoable config update when a review mutation actually occurs, while explicitly invalidating `card_queues` on deck switch per verifier caveat in `#11`), and filter `AnkiService::can_undo()` strictly to review actions (`Op::AnswerCard`, `Op::Bury`, `Op::Suspend`).
  - **Targets**: `src/anki/mod.rs`
  - **Acceptance Criteria**: Unit test enters Deck A -> switches to Deck B -> asserts `can_undo() == false` and `col.mod` is unchanged on read-only enter/exit -> rates 1 card in Deck B -> asserts `can_undo() == true` -> calls `undo()` -> asserts Deck B card is restored without jumping back to Deck A.

- [x] **P1-9: Harden sync concurrency, endpoint fallback, 308 redirects, password zeroization & modal safety**
  - **Scope**: Guard `ExitApp` / `on_window_destroy` / `SelectDeck` while `sync_rx.is_some()` (showing status or offering user-triggered sync cancel via `AbortHandle` and joining worker cleanly before exit). Add automatic fallback to `sync_server` (or `https://sync.ankiweb.net/`) and clear `sync_endpoint_cache` on repeated connection error or explicit "Save Server" tap (even when blank). Retry 308 Permanent Redirects in `sync_login` and `FullDownload`/`FullUpload`. Zeroize both `password` and trimmed `pass` buffers (`zeroize` crate or manual volatile wipe before drop). Prevent `on_login_poll` from hijacking an active Review session (stop timer cleanly or defer sync until on Decks), guard `run_choice_dialog` against nested `CHOICE_DIALOG` overwrite, and release `APP` `RefCell` borrow before `gtk_notebook_set_current_page`/`gtk_window_set_focus`.
  - **Targets**: `src/anki/sync.rs`, `src/config.rs`, `src/ui/mod.rs`
  - **Acceptance Criteria**: Unit tests verify `sync_endpoint_cache` resets on Save Server with blank input and on fallback trigger, password wipe helper zeroes bytes, and nested dialog guard prevents clobbering an open modal.

- [x] **P1-10: Replace 120ms sync/login pollers with `g_idle_add`, stream full sync & set `SQLITE_TMPDIR`**
  - **Scope**: Wake the GTK main loop once upon worker completion via thread-safe `g_idle_add` (removing `g_timeout_add(120, on_sync_poll/on_login_poll)` 8.3 Hz wakeups). Skip reopening `Collection` + full `deck_tree` scan on `FullSyncRequired` until the user cancels or full sync finishes. Wire or silence `rslib`'s 10 Hz `full_sync_progress_monitor`. Stream `full_download` directly to the temp file on disk and stream `full_upload` from disk instead of allocating an entire DB `Vec<u8>` in RAM; configure `SQLITE_TMPDIR` off tiny Kindle `/tmp` (e.g., `/mnt/us/extensions/kanki/.tmp` cleaned on startup/exit) so `VACUUM` cannot exhaust tmpfs.
  - **Targets**: `src/anki/sync.rs`, `src/ui/mod.rs`, `tools/deploy_to_kindle.py`
  - **Acceptance Criteria**: `rg "g_timeout_add\(120" src/` returns 0 matches; full download/upload peaks at streaming buffer size (`<= 2 MiB`) rather than full DB size in heap tests; `FullSyncRequired` does 1 DB open after completion instead of 2.

- [ ] **P1-11: Defer WebView warm-up, cache `I18n` & Pango fonts, remove duplicate card work & debounce config writes**
  - **Scope**: Defer `webkit_web_view_load_uri("card.html")` via `g_idle_add` until after the first Deck Browser expose so cold startup renders the Deck Browser immediately without MathJax contention. Cache a single shared `anki_i18n::I18n` instance passed into `CollectionBuilder::set_tr()` (avoiding repeated 195 KB FTL AST parses on open/sync/reopen). Cache `PangoFontDescription` handles in `src/ui/theme.rs` and cached visible deck indices in `DeckBrowserState` (`src/logic/mod.rs`). Eliminate duplicate `extract_intervals()` on `RenderImmediate` (`src/anki/mod.rs:389,415`) and redundant HTML/CSS clones. Debounce `A-`/`A+` `config.ini` writes (save after 500 ms idle or on leaving Settings) to prevent flash wear.
  - **Targets**: `src/ui/{mod,review_view,theme}.rs`, `src/anki/{mod,sync}.rs`, `src/logic/mod.rs`
  - **Acceptance Criteria**: Unit tests verify `DeckBrowserState` caches visible list cleanly across collapse/update and `extract_intervals` runs once per card; tapping `A+` 5× rapidly produces exactly 1 `config.ini` disk write.

- [ ] **P1-12: Fix Unicode sanitizer, standard Anki math delimiters, CSS isolation & overflow (images stay disabled)**
  - **Scope**: Narrow `sanitizeUnicodeForKindle` (`views/card.js:79`) astral stripping from `0xD83C..0xDBFF` to emoji high surrogates `0xD83C..0xD83E` so CJK Extension B–F (`0xD840..0xD87F`) are preserved, and preserve/map useful symbols (`✓`, `✗`, `♂`, `♀`, `★`, `☆`). Remove single-`$` from MathJax `inlineMath` and preprocessor regex (keeping standard Anki `\(...\)` and `\[...\]` plus `$$...$$`, respecting `\$`). Keep images disabled with clean lightweight `[Image]`/`[图片]` placeholder (`<img>` stripped with 0 network/disk image fetches). Place `<style id="card-note-style">` *before* `card.css` and `card-font-override` so note CSS cannot break E-Ink black contrast or font-size scaling. Refit back + prefetched slots on font-size change, apply `next.css` during prefetch measurement, and add responsive overflow/wrapping rules for `<table>`, `<pre>`, `<code>`, and `<svg>`.
  - **Targets**: `views/card.html`, `views/card.css`, `views/card.js`
  - **Acceptance Criteria**: `tools/test_card_engine.js` asserts CJK Ext B (`𠀀`), `$5 to $10` currency strings, `[Image]` placeholder, and wide `<table>`/`<pre>` render without data loss or overflow; `tools/check_es5.js` passes.

- [x] **P1-13: Restore SRS fidelity (`TZ` propagation, deck-preset answer cap, leech toast, `congrats_info()`, `rslib` locale)**
  - **Scope**: Propagate Kindle's active timezone into `TZ` inside `kanki.sh` (reading `/var/local/system/tz` / `/etc/localtime`) so `chrono::Local` matches desktop Anki's 4 AM rollover. Remove hardcoded `.min(60_000)` and `u128 as u32` pre-clamp truncation in `rate_card()` (`src/anki/mod.rs:278-281`), passing `.min(u32::MAX as u128) as u32` so `rslib`'s `cap_answer_secs` enforces each deck preset's true limit, and pause elapsed tracking while in Settings/Menu. Detect `new_state.leeched()` in `rate_card()` and surface a clear E-Ink banner/toast (tagged vs suspended). Call `col.congrats_info()` on `DeckFinished` to show pending intraday learning wait time and an "Unbury" action if buried cards exist. Initialize cached `anki_i18n::I18n` with active `UiLang` (`en` / `zh-CN`) so `studied_today()` and interval labels match the selected UI language (and wire unused `i18n::review_default_title()`).
  - **Targets**: `src/anki/mod.rs`, `src/ui/mod.rs`, `src/i18n.rs`, `tools/deploy_to_kindle.py`
  - **Acceptance Criteria**: Unit tests verify >60s answer times respect a 120s deck preset cap, leech flag is returned on threshold lapse, `congrats_info()` reports pending learning wait seconds, and `zh-CN` `I18n` formats `studied_today()`/intervals in Chinese.

---

## Tier P2: Architecture Decomposition, Build Hardening & Maintainability/DX

- [ ] **P2-1: Decompose `src/ui/mod.rs`, deduplicate FFI signals & prune dead MathJax files**
  - **Scope**: Extract `src/ui/dialog.rs` (`ChoiceDialogState`, wrapped layout calculation, modal lifecycle) and `src/ui/bridge.rs` (`KA:` title parser, monotonic token dedup, ES5-safe JS payload encoder) out of 1,582-LOC `src/ui/mod.rs`. Extract a single `ffi::gtk::connect_signal()` helper replacing all 5 duplicated `g_signal_connect_data` blocks. Consolidate duplicate `MathJax.Hub.Config` blocks (`card.html` + `card.js`) into one canonical config, prune ~116 KB of dead desktop/IE6 MathJax files (`config/default.js`, `extensions/{MathMenu,MathEvents,MathZoom,toMathML,fast-preview}.js`, `jax/output/HTML-CSS/fonts/TeX/{WinIE6,WinChrome}/`), and optionally strip `TeX-AMS_HTML.js` into a lean `config/Kanki_HTML.js`.
  - **Targets**: `src/ui/{mod,dialog,bridge,deck_view,review_view,settings_view,focus_timer}.rs`, `src/ffi/gtk.rs`, `views/{card.html,card.js,mathjax/}`
  - **Acceptance Criteria**: `src/ui/mod.rs` drops below 900 LOC; `tools/test_mathjax_bundle.js` and `tools/check_es5.js` pass with pruned bundle; `views/mathjax/` shrinks by >= 100 KB.

- [ ] **P2-2: Implement structured, timestamped, size-capped logging with zero PII leak**
  - **Scope**: Add `src/log.rs` replacing all 51 raw `println!`/`eprintln!` calls with leveled (`ERROR`/`WARN`/`INFO`/`DEBUG`) timestamped logging. Redact/omit AnkiWeb email PII (`src/anki/sync.rs:186`) and localize `parse_endpoint_url` error (`src/anki/sync.rs:68`). Write active session logs to RAM (`/tmp/kanki.log`, capped at `512 KiB` ring) and flush/rotate to `/mnt/us/extensions/kanki/logs/kanki.log` (`kanki-dev/logs/kanki.log` in `--dev`) with `kanki.log.prev` rotation on error/exit (zero per-card flash writes, never wiping previous crash evidence on relaunch).
  - **Targets**: `src/log.rs`, `src/lib.rs`, `src/anki/{mod,sync}.rs`, `src/config.rs`, `src/ui/*`, `tools/deploy_to_kindle.py`
  - **Acceptance Criteria**: `rg "println!|eprintln!" src/` returns 0 non-test calls outside `src/log.rs`; unit test verifies timestamp format, `512 KiB` size cap, `kanki.log.prev` rotation, and zero email strings in login log output.

- [ ] **P2-3: Harden `Dockerfile.armel` supply chain & `tools/arm_linker_wrapper.sh`**
  - **Scope**: Pin `FROM debian:buster-slim@sha256:...` digest in `Dockerfile.armel`, verify SHA-256 checksums for all 4 `webkitgtk` `.deb`s, `protoc-25.1`, and `rustup-init`, remove dead `libarchive*` and `libsqlite3*` packages (and legacy Vala comments in `tools/check_dynsym.py`). Refactor `tools/arm_linker_wrapper.sh` to use `mktemp`, operate only on explicit link inputs / copies (never mutating Cargo's `.rlib` cache in-place or blindly running `find /tmp`), and fail loudly on `objcopy` errors instead of `|| true`.
  - **Targets**: `Dockerfile.armel`, `tools/arm_linker_wrapper.sh`, `tools/check_dynsym.py`
  - **Acceptance Criteria**: Docker build verifies every downloaded file against pinned SHA-256; repeated incremental `cargo build --target arm-unknown-linux-gnueabi` succeeds without corrupting `.rlib`s; `check_dynsym.py` reports 0 exported `sqlite3_*` symbols.

- [ ] **P2-4: Evaluate `armv7-unknown-linux-gnueabi` softfp & `rslib` dependency pruning**
  - **Scope**: Benchmark compiling `Kanki` with `armv7-unknown-linux-gnueabi` (verifying `EF_ARM_ABI_FLOAT_SOFT`, `/lib/ld-linux.so.3`, `GLIBC <= 2.18`) to unlock hardware Cortex-A9 VFPv3-D16 for Rust code. Evaluate clean minimal feature gating / Cargo patch to strip unused `burn-train`/`axum`/`zstdmt` codepaths from `anki/rslib` (without diverging from upstream scheduling/sync correctness) to cut binary size and RSS text footprint.
  - **Targets**: `.cargo/config.toml`, `Dockerfile.armel`, `tools/ci_build_armel.sh`, `Cargo.toml`
  - **Acceptance Criteria**: Documented benchmark comparing ELF size, `readelf -A/-V/-d`, and cold-start/FSRS latency; any adopted change passes all 4 mechanical ELF gates with `EF_ARM_ABI_FLOAT_SOFT` and `GLIBC <= 2.18`.

- [ ] **P2-5: Modernize CI workflow & add automated KUAL + KMC release `.zip` bundler**
  - **Scope**: Author `.github/workflows/ci.yml` on `ubuntu-24.04`, deduplicate `push`/`pull_request` triggers, enable Docker Buildx layer caching + Cargo registry/target caching, remove dead un-uploaded `evidence/m0/ci_output` step, and add CI gates for `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --lib --locked`, and LF-only enforcement. Add a release packaging step producing `kanki-armel-vX.Y.Z.zip` containing both complete KUAL layout (`extensions/kanki/{config.xml,menu.json,kanki.sh,kanki-armel,views/,LICENSE,NOTICE,THIRD_PARTY_LICENSES.md}`) and non-self-modifying KMC scriptlet (`documents/Kanki.sh`).
  - **Targets**: `.github/workflows/ci.yml`, `tools/package_release.py`, `packaging/kual/{config.xml,menu.json}`, `packaging/kmc/Kanki.sh`
  - **Acceptance Criteria**: CI runs green end-to-end with caching (`< 4 min` warm), fails on CRLF/clippy/ES5/GLIBC regressions, and uploads a verified `kanki-armel-*.zip` archive containing valid XML/JSON KUAL manifests and LF-only KMC scriptlet.

- [ ] **P2-6: Build cross-platform safe `tools/deploy_to_kindle.py` & fix `tools/download_artifact.py`**
  - **Scope**: Rewrite `tools/deploy_to_kindle.py` to support Windows/macOS/Linux mount auto-detection plus `--target`, `--prod` (default: `extensions/kanki` + `/mnt/us/anki_data`), and `--dev` (`extensions/kanki-dev` + `/mnt/us/anki_data_test`) flags. Deploy both KUAL (`config.xml`, `menu.json`, `kanki.sh`) and non-self-writing KMC (`documents/Kanki.sh`, zero `sed -i` flash write on launch). Align `DEFAULT_CONFIG_INI` with `config.rs`, preserve existing `config.ini` and `user_fonts/`, and enforce mandatory pre-deploy backup verification for `D:\` collections. Fix `tools/download_artifact.py` to use `tempfile` with guaranteed cleanup on error.
  - **Targets**: `tools/deploy_to_kindle.py`, `tools/download_artifact.py`
  - **Acceptance Criteria**: `deploy_to_kindle.py --target <tmp_dir> --dev` and `--prod` dry-run tests pass on host, emit valid KUAL XML/JSON + LF-only `Kanki.sh` + aligned `config.ini`, never touch an existing `anki_data/` without explicit confirmation/backup check, and leave 0 temp files behind.

- [ ] **P2-7: Expand automated host test suite & replace personal fixtures with synthetic STEM tests**
  - **Scope**: Add host Rust unit/integration tests covering `bridge.rs` (`KA:` parsing, token dedup, `U+2028`/`U+2029`/`\0`), `dialog.rs` layout, `resolve_views_dir()`, `config.rs` atomic fsync & INI injection, `rate_card` day-rollover recovery, `Op::SetCurrentDeck` undo isolation, `FullDownload` stale WAL/SHM cleanup, and tap debounce state machine. Replace personal `tools/fixtures/collection_formulas.json` with clean synthetic public STEM/LaTeX/`\ce{}`/cloze/CJK-Ext-B/table fixtures for `tools/test_card_engine.js` and `tools/test_mathjax_bundle.js`.
  - **Targets**: `src/**/*.rs`, `tests/`, `tools/fixtures/synthetic_stem_cards.json`, `tools/test_card_engine.js`, `tools/test_mathjax_bundle.js`
  - **Acceptance Criteria**: Rust host test suite reaches >= 40 passing tests across all pure-Rust modules; JS test suite passes 100% on synthetic fixtures with 0 personal user notes.

- [ ] **P2-8: Author `Kanki` `README.md`, `CONSTRAINTS.md` & live KPW3 migration/rollback runbook**
  - **Scope**: Write clean, accurate `README.md` (EN + ZH sections), updated `CONSTRAINTS.md` (reflecting IBM Plex + private `user_fonts/` override, images disabled, `<= 30–40 MiB` co-resident RSS budget, and all 4 mechanical gates), and `docs/MIGRATION_RUNBOOK.md` detailing: (1) full local backup of `D:\anki_data` and `D:\anki_data_test` prior to any device write, (2) safely checkpointing the stranded Nov 30 `D:\anki_data_test\collection.anki2-wal` (`45,352 B` / 11 frames) before migrating, (3) deploying `kanki-dev` first for 100-card RSS + cover-sleep WAL verification before switching to `kanki` prod, and (4) optional user-confirmed cleanup of ~824 MiB legacy `ranki` artifacts on `D:\`.
  - **Targets**: `README.md`, `CONSTRAINTS.md`, `docs/MIGRATION_RUNBOOK.md`
  - **Acceptance Criteria**: All links/commands in docs match actual `Kanki` paths and pass LF-only check; live KPW3 verification checklist covers RSS <= 40 MiB, 0-byte WAL post-cover-sleep, 0 segfaults, and full rollback steps.
