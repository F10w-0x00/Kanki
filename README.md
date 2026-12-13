# Kanki — Paper-Book Anki Client for Kindle Paperwhite 3

**[English](#english) | [中文说明](#中文说明)**

> **Official Anki Core (`anki/rslib 25.09.2`) · Native GTK2/PangoCairo Shell · Offline 300 PPI MathJax 2.7.9 STEM Typography**
> Built for jailbroken **Kindle Paperwhite 3 (KPW3 / 7th Gen, 1072×1448 @ 300 PPI Carta, ARMv7 `armel`, Kindle OS 5.14.3+)** · Licensed under **`AGPL-3.0-or-later`**

---

## English

### Overview

**Kanki** is a standalone, pure-Rust Anki flashcard client engineered specifically for jailbroken **Kindle Paperwhite 3 (KPW3)** e-readers. Instead of reimplementing spaced repetition, Kanki links directly in-process against the official **`anki/rslib 25.09.2`** engine (full SM-2 & FSRS scheduling, Undo, Bury, Suspend, Leech alerts, `congrats_info()`, and DB-only AnkiWeb / custom-server sync) while pairing it with a hardware-tuned two-layer UI:

1. **Native GTK2 / PangoCairo / Fontconfig / LIPC Shell (`src/ui/`)**:
   - Crisp 10-row hard-paginated Deck Browser with dirty-rect Cairo clipping and zero solid-black press ghosting.
   - Centered official 3-queue review bar (`New + Learn + Review`), `300 ms` post-transition tap debounce (preventing accidental ratings across E-Ink refresh lag), expanded 300 PPI bezel-safe hitboxes, and Exit confirmation modal.
   - Isolated `54×54px` `CAIRO_ANTIALIAS_NONE` circular focus countdown (default `20 s`, configurable `0–120 s`, pauses cleanly behind menus/Settings, starts on `RENDER_DONE`).
   - Direct `/dev/fb0` `MXCFB_SEND_UPDATE` ioctl E-Ink refresh driver (with reaped `/usr/sbin/eips` fallback) and configurable auto-GC16 anti-ghosting refresh (`refresh_interval_cards=20`, `0` = manual only).
   - Native `GtkEntry` Settings & AnkiWeb Login wired to Kindle's LIPC virtual keyboard with `80 ms` focus-switch debounce and Enter-key progression.
2. **Resident Single-Page WebKitGTK 1.0 Card Canvas (`views/card.{html,css,js}`)**:
   - Official `<div class="card kindle">` centered typography with bundled static **IBM Plex Sans** (`Regular`, `Italic`, `Bold`) & **IBM Plex Mono** (`Regular`, `Bold`) under **SIL OFL 1.1**, automatic stock Kindle CJK fallbacks, and gitignored private local font overrides (`user_fonts/`).
   - Single-pass offline **MathJax 2.7.9** (22 TeX WOFF fonts, `mhchem3`, `\bbox`, `AMSmath`/`AMSsymbols`, with `FastPreview`, `AssistiveMML`, and desktop menus disabled) plus a Card-ID-verified 4-slot pre-rendering pipeline calling `jax.Remove()` before every slot reuse.
   - Standard Anki math delimiters (`\(...\)`, `\[...\]`, `$$...$$`; single `$` currency safe), CJK Extension B–F preservation, responsive `<table>`/`<pre>`/`<svg>` wrapping, and **images intentionally disabled** (`[Image]` / `[图片]` placeholder) to preserve KPW3's 512 MB RAM and 3 GB storage budgets.

### KPW3 Hardware Budget & Data Safety

| Dimension | Kanki Contract |
| :--- | :--- |
| **Target Hardware / ABI** | Kindle Paperwhite 3 (7th Gen, i.MX6SL Cortex-A9 @ 1 GHz, Linux `3.0.35`, FW `5.14.3+`), `arm-unknown-linux-gnueabi` ELF32 EABI5 soft-float (`/lib/ld-linux.so.3`, max `GLIBC_2.18 <= 2.20`) |
| **Co-Resident RAM Budget** | Runs alongside Kindle `cvm` for instant magnetic-cover sleep/wake; targets **`<= 30–40 MiB` VmRSS** with **`<= 2 MiB` drift across 100+ cards** (`PRAGMA cache_size = -4096`, `WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER`, off-flash `/tmp` XDG cache) |
| **Power-Loss / WAL Safety** | Verified `PRAGMA wal_checkpoint(TRUNCATE)` checking `(busy == 0 && checkpointed == log)` after every rating, undo, bury, and suspend; POSIX `SIGTERM`/`SIGINT`/`SIGHUP` self-pipe + Kindle `powerd`/`volumd` LIPC listeners flush & close SQLite before sleep or USB mount |
| **Flash Wear & Logging** | Structured UTC-timestamped logger (`src/log.rs`) writes to `/tmp/kanki.log` RAM ring (`512 KiB` cap, 0 PII email/hkey) and rotates to `logs/kanki.log` + `kanki.log.prev` on exit/error; `A+`/`A-` font writes debounced `500 ms`; atomic `fsync` temp+rename `config.ini` |
| **Sync Policy** | Background worker thread with `g_idle_add` wakeup (0 Hz idle polling), streaming `FullDownload` (unlinks stale `-wal`/`-shm` and recovers corrupt local DBs), 308 redirect + shard fallback, **DB-only sync (0 media downloads)** |

### Installation (KUAL + KMC Scriptlet)

> **Existing KPW3 users migrating from legacy `ranki`**: Read [`docs/MIGRATION_RUNBOOK.md`](docs/MIGRATION_RUNBOOK.md) first — it covers mandatory SHA-256 backups, safely checkpointing stranded WAL files, `--dev` acceptance verification, and instant rollback.

#### Option A: Release Archive (Manual Extract)

1. Back up `anki_data/` (and `anki_data_test/` if present, including any `-wal`/`-shm` files) from your Kindle USB root to your computer.
2. Download `kanki-armel-v0.1.0.zip` from GitHub Actions (`kanki-armel-release-zip` artifact) or Releases.
3. Extract the archive directly to your Kindle USB root (`/mnt/us`). It installs both launchers:
   - **KUAL Extension**: `extensions/kanki/{config.xml,menu.json,kanki.sh,kanki-armel,views/,LICENSE,NOTICE,THIRD_PARTY_LICENSES.md}`
   - **KMC Library Scriptlet** (non-self-modifying, LF-only): `documents/Kanki.sh`
4. Safely eject USB and launch **Kanki** from KUAL or your Kindle Library.

#### Option B: Automated Cross-Platform Safe Deploy (`tools/deploy_to_kindle.py`)

`tools/deploy_to_kindle.py` auto-detects mounted Kindles on Windows, macOS, and Linux (or accepts `--target <mount_dir>`), deploys both KUAL and KMC launchers, preserves existing `config.ini` and `user_fonts/`, and **refuses to proceed if existing `anki_data*` collections are detected without a verified local backup**.

```bash
# 1. Download the latest verified ARMEL binary from GitHub Actions into build/
python tools/download_artifact.py

# 2. Recommended first test: deploy isolated Kanki Dev (extensions/kanki-dev -> /mnt/us/anki_data_test)
#    --create-backup copies & SHA-256 verifies all existing Kindle collections locally first
python tools/deploy_to_kindle.py --dev --create-backup "$HOME/Backups/kpw3-pre-kanki" --dry-run
python tools/deploy_to_kindle.py --dev --create-backup "$HOME/Backups/kpw3-pre-kanki"

# 3. After verifying on-device, promote to Production (extensions/kanki -> /mnt/us/anki_data)
python tools/deploy_to_kindle.py --prod --backup-verified "$HOME/Backups/kpw3-pre-kanki"
```

Pass `--target <path>` if your Kindle mount point is non-standard (e.g., `--target D:\` on Windows, `--target /Volumes/Kindle` on macOS, or `--target /media/$USER/Kindle` on Linux).

### Private Local Font Overrides (`user_fonts/`) & `config.ini`

Kanki ships with static **IBM Plex Sans** and **IBM Plex Mono** (SIL OFL 1.1) plus automatic stock Kindle CJK fallbacks (`/var/local/font/mnt/zh-Hans_font`, `/usr/java/lib/fonts`). To use personal/proprietary fonts locally on your Kindle without committing or redistributing them:

1. **Auto-discovery**: Place `.ttf`, `.otf`, or `.woff` files inside `/mnt/us/extensions/kanki/user_fonts/` (gitignored and preserved across upgrades). Kanki maps filenames containing `Regular`/`Sans`, `Italic`, `Bold`, `Mono`, and `CJK`/`Ming`/`Song`/`Hei`/`Han`/`Serif` into both Fontconfig (native GTK2 UI) and dynamic `@font-face` rules (WebKit card canvas).
2. **Explicit `config.ini` paths**: Or set `font_sans_path`, `font_mono_path`, and/or `font_cjk_path` in `/mnt/us/extensions/kanki/config.ini` (relative to the install directory or absolute paths):

```ini
[General]
collection_dir=/mnt/us/anki_data
hkey=
sync_server=
sync_endpoint_cache=
font_size_px=42
language=en
font_sans_path=
font_mono_path=
font_cjk_path=
refresh_interval_cards=20
focus_timer_secs=20
```

### Building from Source & Verification

Cross-compilation uses a pinned, SHA-256-verified Debian Buster container (`Dockerfile.armel`) targeting `arm-unknown-linux-gnueabi` (`GLIBC <= 2.20`, `rustc 1.89.0`, `--locked` against committed `Cargo.lock`).

```bash
# Clone with pinned anki/rslib 25.09.2 submodule
git clone --recursive https://github.com/F10w-0x00/Kanki.git
cd Kanki

# 1. Frontend ES5 (2012 WebKit1), CardEngine & MathJax bundle verification
npm ci
node tools/check_es5.js views/card.js
node tools/test_card_engine.js
node tools/test_mathjax_bundle.js

# 2. Containerized Rust fmt, clippy (-D warnings), 77 host tests, ARMEL build,
#    all 4 mechanical ELF gates, and self-verifying KUAL+KMC release zip
docker build -t kanki-armel-builder -f Dockerfile.armel .
docker run --rm -v "$(pwd):/workspace" kanki-armel-builder /bin/bash /workspace/tools/ci_build_armel.sh
```

Output artifacts are written to `build/kanki-armel` and `build/kanki-armel-v0.1.0.zip`.

### Technical Documentation

- [`CONSTRAINTS.md`](CONSTRAINTS.md) — Hard safety lines, automated mechanical gates, and E-Ink/RAM budgets.
- [`docs/ARCHITECTURE_AND_AUDIT.md`](docs/ARCHITECTURE_AND_AUDIT.md) — Hardware baseline, audit findings, and Route B architecture blueprint.
- [`docs/ARMV7_AND_RSLIB_BENCHMARK.md`](docs/ARMV7_AND_RSLIB_BENCHMARK.md) — Empirical CI comparison of `arm-unknown-linux-gnueabi` vs `armv7-unknown-linux-gnueabi` softfp and `anki/rslib` dependency audit.
- [`docs/MIGRATION_RUNBOOK.md`](docs/MIGRATION_RUNBOOK.md) — Live KPW3 backup, WAL recovery, `--dev` on-device acceptance protocol, and rollback guide.

### License & Attribution

- **License**: GNU Affero General Public License v3.0 or later ([`LICENSE`](LICENSE)).
- **Third-Party Components**: See [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) and [`NOTICE`](NOTICE) — includes Anki `anki/rslib 25.09.2` (`AGPL-3.0-or-later`, Ankitects Pty Ltd & contributors), MathJax 2.7.9 (`Apache-2.0`), MathJax TeX WOFF fonts (`SIL OFL 1.1`), and IBM Plex Sans & Mono (`SIL OFL 1.1`).
- **Inspiration**: Kanki was originally inspired by [`crazy-electron/ranki`](https://github.com/crazy-electron/ranki) and is implemented as a standalone clean-room Rust client.

---

## 中文说明

### 简介

**Kanki** 是一款专为越狱 **Kindle Paperwhite 3 (KPW3 / 第 7 代, 1072×1448 @ 300 PPI Carta, ARMv7 `armel`, Kindle OS 5.14.3+)** 打造的独立纯 Rust 离线 Anki 复习客户端。程序在单进程内直接静态链接官方 **`anki/rslib 25.09.2`** 核心引擎（完整支持 SM-2 / FSRS 调度、撤销、搁置、暂停、难点提示、学习队列倒计时与仅数据库 AnkiWeb 同步），并采用针对墨水屏深度定制的双层架构：

- **原生 GTK2 / PangoCairo / Fontconfig / LIPC 壳层**：10 行/页零残影硬分页牌组大厅（脏矩形裁剪、去除全黑按压反色）、居中三队列顶栏（`新卡 + 学习中 + 复习`）、300 ms 防误触去抖、独立 `54×54px` 非抗锯齿 20 秒圆形专注倒计时（支持 `0–120s` 配置，弹窗/设置时自动暂停）、直通 `/dev/fb0` `MXCFB_SEND_UPDATE` 墨水屏刷新驱动（默认每 20 卡自动 GC16 清残影，支持手动模式）及联动 Kindle LIPC 虚拟键盘的原生设置/登录界面。
- **常驻单页 WebKitGTK 1.0 卡片画布**：内置开源静态 **IBM Plex Sans / IBM Plex Mono**（SIL OFL 1.1）与 Kindle 系统中文回退，支持本地未跟踪的 `user_fonts/` 或 `config.ini` 私有字体覆盖；内置单遍离线 **MathJax 2.7.9**（22 款 TeX WOFF 字体 + `mhchem3` + `\bbox`，关闭 `FastPreview`/`AssistiveMML`/交互菜单）与 Card-ID 强校验 4 槽预渲染（复写前严格 `jax.Remove()` 消除内存泄漏）；默认关闭图片渲染（显示简洁 `[图片]` 占位）以严守 512 MB 共驻内存与存储预算。

### 硬件预算与数据安全

- **共驻内存控制**：与 Kindle `cvm` 框架共驻以保留合盖秒睡/唤醒，稳态 VmRSS 目标 **`<= 30–40 MiB`**、连续 100 卡内存漂移 **`<= 2 MiB`**（SQLite 缓存限额 4 MiB、WebKit `DOCUMENT_VIEWER` 模式、XDG 缓存重定向至 `/tmp` 零闪存写入）。
- **断电与合盖 WAL 保护**：每次评分、撤销、搁置、暂停后均执行强校验 `PRAGMA wal_checkpoint(TRUNCATE)`（检查 `busy == 0`）；同时注册 POSIX `SIGTERM`/`SIGINT`/`SIGHUP` 自管道及 Kindle `powerd`/`volumd` LIPC 事件监听，在合盖休眠或插入 USB 前自动落盘并关闭数据库。
- **日志与闪存保护**：内置 `512 KiB` RAM 环形日志（`/tmp/kanki.log`，UTC 时间戳、邮箱/密钥零明文），退出或异常时轮转写入 `logs/kanki.log` 与 `kanki.log.prev`；`config.ini` 采用 `fsync` 临时文件原子替换。

### 安装与安全部署

> **现有 KPW3 / `ranki` 迁移用户**：请务必先阅读 [`docs/MIGRATION_RUNBOOK.md`](docs/MIGRATION_RUNBOOK.md)，按步骤完成本地 SHA-256 备份、旧 WAL 落盘验证与 `--dev` 真机验收后再切换正式版。

1. **方式一（压缩包解压）**：先将 Kindle 根目录下的 `anki_data/`（及 `-wal`/`-shm`）完整备份到电脑；下载 `kanki-armel-v0.1.0.zip` 直接解压至 Kindle USB 根目录，即可同时安装 KUAL 扩展（`extensions/kanki/`）与非自修改 KMC 书架脚本（`documents/Kanki.sh`）。
2. **方式二（跨平台安全部署脚本）**：支持 Windows / macOS / Linux 自动识别 Kindle 挂载盘（或 `--target <路径>`），检测到已有 `anki_data*` 集合时强制要求先通过 `--create-backup` 或 `--backup-verified` 完成本地 SHA-256 备份校验，绝不覆盖现有 `config.ini` 与 `user_fonts/`：
   ```bash
   python tools/download_artifact.py
   # 先部署隔离测试环境 (extensions/kanki-dev -> /mnt/us/anki_data_test)
   python tools/deploy_to_kindle.py --dev --create-backup "$HOME/Backups/kpw3-pre-kanki"
   # 验收通过后部署正式环境 (extensions/kanki -> /mnt/us/anki_data)
   python tools/deploy_to_kindle.py --prod --backup-verified "$HOME/Backups/kpw3-pre-kanki"
   ```

### 私有本地字体覆盖 (`user_fonts/`)

如需在个人 Kindle 上使用自定义字体（不随仓库分发）：将 `.ttf`/`.otf`/`.woff` 文件放入 `/mnt/us/extensions/kanki/user_fonts/`（脚本升级时自动保留），或在 `config.ini` 中配置 `font_sans_path`、`font_mono_path`、`font_cjk_path`。未配置自定义中文字体时自动回退至 Kindle 系统中文宋体。

### 本地 Docker 交叉编译

```bash
git clone --recursive https://github.com/F10w-0x00/Kanki.git
cd Kanki
npm ci && node tools/check_es5.js views/card.js && node tools/test_card_engine.js && node tools/test_mathjax_bundle.js
docker build -t kanki-armel-builder -f Dockerfile.armel .
docker run --rm -v "$(pwd):/workspace" kanki-armel-builder /bin/bash /workspace/tools/ci_build_armel.sh
```

### 许可证与致谢

- 本项目采用 **`AGPL-3.0-or-later`** 开源许可（详见 [`LICENSE`](LICENSE)），第三方组件许可与版权说明见 [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) 与 [`NOTICE`](NOTICE)。
- 项目最初受 [`crazy-electron/ranki`](https://github.com/crazy-electron/ranki) 启发，为完全独立重构的纯 Rust 客户端。
