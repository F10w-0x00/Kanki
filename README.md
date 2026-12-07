# Kanki — Paper-Book Anki Client for Kindle Paperwhite 3

**[English](#-english) | [中文说明](#-中文说明)**

> **Official Anki Core (`anki/rslib 25.09.2`) · Native GTK2/PangoCairo Shell · Offline 300 PPI MathJax 2.7.9 STEM Typography**
> Built for jailbroken **Kindle Paperwhite 3 (KPW3 / 7th Gen, 1072×1448 @ 300 PPI Carta, ARMv7 `armel`, Kindle OS 5.14.3+)** · Licensed under **`AGPL-3.0-or-later`**

---

## English

### Overview

**Kanki** is a standalone, pure-Rust Anki flashcard client engineered for jailbroken Kindle Paperwhite 3 e-readers. Rather than reimplementing spaced repetition, Kanki links directly in-process against the official **`anki/rslib 25.09.2`** engine (SM-2 & FSRS, Undo, Bury, Suspend, and DB-only AnkiWeb sync) while combining:

1. **Native GTK2 / PangoCairo / Fontconfig / LIPC Shell (`src/ui/`)**: Zero-ghosting paginated deck browser, centered official 3-queue review bar (`New + Learn + Review`), isolated `54×54px` 20s circular focus countdown, GDK-level zero-bar long-card swipe/tap paging, and native `GtkEntry` login/settings wired to Kindle's LIPC virtual keyboard.
2. **Resident Single-Page WebKitGTK 1.0 Card Canvas (`views/card.{html,css,js}`)**: Official `<div class="card kindle">` centered typography with static **IBM Plex Sans** & **IBM Plex Mono** (SIL OFL 1.1), optional private local `user_fonts/` overrides, stock Kindle CJK fallbacks, offline **MathJax 2.7.9** (22 TeX WOFF fonts + `mhchem3` + `\bbox` + `AMSmath`/`AMSsymbols`), and a Card-ID-verified 4-slot pre-rendering pipeline. Card images remain disabled by design (`[Image]` placeholder) to preserve KPW3's 512 MB co-resident RAM budget and 3 GB storage.

### Quick Installation

1. Connect your jailbroken KPW3 via USB (e.g. `D:\`). Back up `D:\anki_data\` before first use.
2. Download the latest `kanki-armel` artifact or build via Docker (`Dockerfile.armel`), then deploy:
   ```bash
   python tools/download_artifact.py
   python tools/deploy_to_kindle.py
   ```
3. Eject USB and launch **Kanki** from KUAL or your Kindle library scriptlet (`/mnt/us/extensions/kanki/kanki.sh`).
4. Default collection directory: `/mnt/us/anki_data` (configurable in `/mnt/us/extensions/kanki/config.ini`).

### Private Local Font Overrides (`user_fonts/`)

Kanki ships with static **IBM Plex Sans** and **IBM Plex Mono** (SIL OFL 1.1). To privately use custom fonts on your own Kindle without redistributing them:
- Place `.ttf`/`.otf` files inside `/mnt/us/extensions/kanki/user_fonts/` (auto-discovered by Regular/Italic/Bold/Mono/CJK filenames), **or**
- Set `font_sans_path`, `font_mono_path`, and/or `font_cjk_path` in `/mnt/us/extensions/kanki/config.ini`.

### License & Attribution

- **License**: GNU Affero General Public License v3.0 or later ([`LICENSE`](LICENSE)).
- **Third-Party Components**: See [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) and [`NOTICE`](NOTICE) (Anki `anki/rslib` AGPL-3.0-or-later, MathJax 2.7.9 Apache-2.0, MathJax TeX WOFF & IBM Plex SIL OFL 1.1).
- **Inspiration**: Kanki was originally inspired by [crazy-electron/ranki](https://github.com/crazy-electron/ranki) and is implemented as a standalone clean-room Rust client.

---

## 中文说明

### 简介

**Kanki** 是一款专为越狱 **Kindle Paperwhite 3 (KPW3, 1072×1448 @ 300 PPI Carta, ARMv7 `armel`)** 打造的独立纯 Rust 离线 Anki 每日复习客户端。程序在单进程内直接静态链接官方 **`anki/rslib 25.09.2`** 核心库，确保 SM-2 / FSRS 调度与数据库同步行为与桌面版 Anki 完全一致。

- **原生 GTK2 / PangoCairo 壳层**：10 行/页零残影硬分页牌组大厅、官方居中 `新卡 + 学习中 + 复习` 三队列顶栏、独立 `54×54px` 20 秒圆形专注倒计时、GDK 底层无翻页条长卡滑动/轻点翻页、原生 `GtkEntry` 联动 Kindle LIPC 虚拟键盘。
- **常驻单页 WebKitGTK 1.0 卡片画布**：内置静态 **IBM Plex Sans / IBM Plex Mono**（SIL OFL 1.1）与 Kindle 系统中文回退，支持本地未跟踪的 `/mnt/us/extensions/kanki/user_fonts/`（或 `config.ini` 中 `font_sans_path` / `font_mono_path` / `font_cjk_path`）私有字体覆盖；内置离线 **MathJax 2.7.9**（22 款 TeX WOFF 字体 + `mhchem3` + `\bbox`）及 Card-ID 强校验 4 槽预渲染；图片默认关闭（显示简洁 `[图片]` 占位）以严守 512 MB 共驻内存与存储预算。
- **仅同步数据库**：后台线程执行 AnkiWeb / 自定义服务器同步，不下载媒体文件。

### 许可证与致谢

- 本项目采用 **`AGPL-3.0-or-later`** 开源许可（详见 [`LICENSE`](LICENSE)），第三方组件许可见 [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) 与 [`NOTICE`](NOTICE)。
- 项目最初受 [crazy-electron/ranki](https://github.com/crazy-electron/ranki) 启发，为完全独立重构的纯 Rust 客户端。
