# Kanki — Anki for Kindle Paperwhite 3

**[English](#english) | [中文说明](#中文说明)**

A clean, fast, paper-like **Anki** app built for jailbroken **Kindle Paperwhite 3** (7th Gen, Kindle OS 5.14.3+).

---

## English

### Highlights

- **Official Anki Engine**: Powered directly by Anki's official core — full SM-2 & FSRS scheduling, Undo, Bury, Suspend, Leech notices, and AnkiWeb / custom-server sync.
- **Offline Math & Chemistry**: Built-in offline MathJax renders LaTeX formulas and chemical equations cleanly on 300 PPI e-ink without Wi-Fi.
- **Built for E-Ink**: Crisp paper-book typography, zero-flicker instant wake from sleep, subtle 20-second focus countdown, and automatic anti-ghosting refresh.
- **Safe & Lightweight**: Automatically saves and closes your database before sleep or USB plug-in, and runs alongside Kindle's system so magnetic cover wake stays instant.
- **Text-Focused**: Images and media sync are intentionally disabled to keep memory usage tiny (~38 MB) and save Kindle storage.

### Quick Install

**Option 1 — Copy & Paste (Easiest)**
1. **Back up** `anki_data/` from your Kindle to your computer first (if you already have decks).
2. Download `kanki-armel-v0.1.0.zip` from [GitHub Releases / Actions](https://github.com/F10w-0x00/Kanki/actions).
3. Unzip it directly into your Kindle's root folder, safely eject USB, and open **Kanki** from **KUAL** or your **Kindle Library**.

**Option 2 — Safe Auto-Deploy Script** (Windows / macOS / Linux)
```bash
python tools/download_artifact.py
python tools/deploy_to_kindle.py --prod --create-backup "$HOME/Backups/kpw3-kanki"
```
The script detects your Kindle automatically, backs up existing decks before touching anything, and keeps your `config.ini` and custom fonts intact.

### Custom Fonts & Settings

- **Fonts**: Drop your own `.ttf` / `.otf` / `.woff` files into `extensions/kanki/user_fonts/` on your Kindle — Kanki picks them up automatically and preserves them on upgrade.
- **Settings**: Change font size, language (English / 中文), focus timer, and AnkiWeb login directly inside the app's **Settings** page (saved to `extensions/kanki/config.ini`).

### Technical Docs & Building

- [`docs/MIGRATION_RUNBOOK.md`](docs/MIGRATION_RUNBOOK.md) — Migrating safely from older `ranki` installs
- [`docs/ARCHITECTURE_AND_AUDIT.md`](docs/ARCHITECTURE_AND_AUDIT.md) — Architecture, hardware tuning & audit notes
- [`CONSTRAINTS.md`](CONSTRAINTS.md) — Hardware limits, build gates & Docker cross-compile guide

### License

Licensed under **`AGPL-3.0-or-later`** ([`LICENSE`](LICENSE)). Third-party notices are in [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) and [`NOTICE`](NOTICE). Originally inspired by [`crazy-electron/ranki`](https://github.com/crazy-electron/ranki).

---

## 中文说明

### 特点

- **官方 Anki 内核**：直接内嵌官方 Anki 引擎，完整支持 SM-2 / FSRS 复习算法、撤销、搁置、暂停、难点提醒，以及 AnkiWeb / 自建服务器同步。
- **离线公式排版**：内置离线 MathJax，无网即可在 300 PPI 墨水屏上清晰渲染数学与化学公式。
- **专为墨水屏打磨**：纸书级排版、合盖秒睡/零闪屏瞬时唤醒、内置 20 秒圆形专注倒计时、定期自动清残影。
- **数据安全、极度省电**：休眠或插拔 USB 前自动安全保存并关闭数据库；常驻内存仅约 38 MB，与 Kindle 系统和平共处。
- **专注文字复习**：默认屏蔽图片与媒体下载，节省 Kindle 宝贵的内存与存储空间。

### 快速安装

**方式一：直接解压（最简单）**
1. 若 Kindle 里已有牌组，先将根目录下的 `anki_data/` 备份到电脑。
2. 从 [GitHub Releases / Actions](https://github.com/F10w-0x00/Kanki/actions) 下载 `kanki-armel-v0.1.0.zip`。
3. 直接解压到 Kindle 根目录，安全弹出 USB 后，在 **KUAL** 或 **Kindle 书架** 中点击 **Kanki** 即可启动。

**方式二：一键安全部署脚本**（支持 Windows / macOS / Linux）
```bash
python tools/download_artifact.py
python tools/deploy_to_kindle.py --prod --create-backup "$HOME/Backups/kpw3-kanki"
```
脚本会自动识别 Kindle 盘符、先备份已有牌组再升级，并完整保留你的 `config.ini` 与自定义字体。

### 自定义字体与设置

- **换字体**：把个人 `.ttf` / `.otf` / `.woff` 字体放到 Kindle 的 `extensions/kanki/user_fonts/` 目录即可自动生效，升级时不会被覆盖。
- **日常设置**：字号、中英文界面、专注倒计时和 AnkiWeb 登录均可直接在应用内 **设置** 页面调整（保存在 `extensions/kanki/config.ini`）。

### 进阶文档与源码构建

- [`docs/MIGRATION_RUNBOOK.md`](docs/MIGRATION_RUNBOOK.md) — 从旧版 `ranki` 安全迁移指南
- [`docs/ARCHITECTURE_AND_AUDIT.md`](docs/ARCHITECTURE_AND_AUDIT.md) — 架构设计与硬件优化细节
- [`CONSTRAINTS.md`](CONSTRAINTS.md) — 硬件约束、构建门禁与 Docker 交叉编译说明

### 开源许可

本项目采用 **`AGPL-3.0-or-later`** 许可协议（详见 [`LICENSE`](LICENSE)），第三方组件声明见 [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) 与 [`NOTICE`](NOTICE)。项目最初受 [`crazy-electron/ranki`](https://github.com/crazy-electron/ranki) 启发，为完全独立构建的客户端。
