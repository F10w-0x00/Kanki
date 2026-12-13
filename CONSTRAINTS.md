# Kanki Project Constraints & Quality Bar (CONSTRAINTS.md)

> **Document Status**: Active Production Quality Contract (Synced to [`docs/ARCHITECTURE_AND_AUDIT.md`](docs/ARCHITECTURE_AND_AUDIT.md), [`docs/ARMV7_AND_RSLIB_BENCHMARK.md`](docs/ARMV7_AND_RSLIB_BENCHMARK.md) & [`CHECKLIST.md`](CHECKLIST.md))
> **License**: `AGPL-3.0-or-later` · **Target Hardware**: Kindle Paperwhite 3 (KPW3 / 7th Gen, `armel` soft-float, 512 MB RAM, Linux `3.0.35`, FW `5.14.3+`)

---

## 一、 不可降低的底线铁律 (The Absolute Floor)

任何代码提交、重构 PR 或自动化 Agent **严禁**降低以下底线标准。违反任何一条，CI 或本地门禁必须直接熔断拒绝：

1. **绝对数据安全红线**：
   - 严禁在开发/测试阶段读写或修改生产库 `D:\anki_data\`；部署工具 `tools/deploy_to_kindle.py` 在检测到已有 `anki_data` / `anki_data_test` 集合时，若未提供经 SHA-256 校验的本地备份（`--create-backup` 或 `--backup-verified`），必须强制拒绝执行。
   - 所有开发与真机冒烟测试必须先部署至隔离的 `extensions/kanki-dev`（指向 `/mnt/us/anki_data_test`），验收通过后方可切换 `--prod`（`extensions/kanki` + `/mnt/us/anki_data`）。
   - 复习前后对比数据库，卡片原始字段内容（`notes.flds`）必须逐字节一致。
2. **换行符与仓库洁净标准**：
   - 全仓库跟踪文本文件（Rust, C, Python, JS, HTML, CSS, Shell, XML, JSON, Markdown, YAML）强制使用 **Unix LF (`\n`)**，严禁引入 Windows CRLF (`\r\n`)。
   - 严禁向公开仓库提交任何私有/闭源字体（如 `user_fonts/`、`anthropic/`）或包含真实用户笔记/`note_id` 的测试夹具。
3. **零静默抑制、零硬编码密钥与零 PII 泄露**：
   - 严禁新增任何全局警告抑制（`#[allow(warnings)]`）、不稳定编译器特性警告绕过或跳过测试断言；Rust 代码必须通过 `cargo fmt --check` 及 `cargo clippy ... -- -D warnings`。
   - 严禁在仓库源码、默认 `config.ini` 或部署脚本中硬编码任何 `hkey`、密码或账号；运行日志（`src/log.rs`）严禁打印明文邮箱、密码或 `hkey`。
4. **受控网络边界与禁用媒体同步**：
   - 非用户主动点击同步/登录时，运行期间外部网络请求严格为 **0**。
   - 同步严格仅同步集合数据库（Normal / FullSync），**严禁下载或同步媒体文件**；卡片图片按设计保持禁用（`[Image]` / `[图片]` 占位）。

---

## 二、 自动化机械门禁 (Automated Mechanical Hard Gates)

每次 CI 构建及产物发布至 Kindle 前，必须 100% 通过以下全部自动化门禁（退出码必须为 `0`）：

| 门禁 ID | 门禁名称 | 刚性标准 | 验证命令 |
| :--- | :--- | :--- | :--- |
| **GATE-00** | **ARMEL Soft-Float ELF ABI** | ELF32 LSB `EM_ARM`、EABI5、`EF_ARM_ABI_FLOAT_SOFT=1`、`EF_ARM_ABI_FLOAT_HARD=0`、`PT_INTERP=/lib/ld-linux.so.3` | `python3 tools/check_elf_abi.py build/kanki-armel` |
| **GATE-01** | **GLIBC 符号天花板** | 最高符号版本 $\le$ `GLIBC_2.20`（实测 `GLIBC_2.18`） | `python3 tools/check_symbols.py build/kanki-armel` |
| **GATE-02** | **动态库依赖白名单** | 全部 `DT_NEEDED` 严格命中 Kindle OS 5.14.3 系统白名单（`14` 个系统库） | `python3 tools/check_dt_needed.py build/kanki-armel` |
| **GATE-03** | **静态符号隔离门禁** | `.dynsym` 中 `sqlite3_*`/`archive_*`/`json_*` 导出数为 **0** 且未定义 `sqlite3_*` 导入数为 **0** | `python3 tools/check_dynsym.py build/kanki-armel` |
| **GATE-04** | **ES5 / WebKit1 & MathJax 门禁** | 100% 合法 ES5 AST、0 禁用 post-2012 API、0 Emoji 字面量、CardEngine 16/16 单元测试与 88 公式 + 5 全卡合成夹具全部通过 | `node tools/check_es5.js views/card.js && node tools/test_card_engine.js && node tools/test_mathjax_bundle.js` |
| **GATE-05** | **代码卫生、Lint 与单元测试** | 0 CRLF、`cargo fmt --check`、Host + ARMEL `cargo clippy --locked -- -D warnings` 0 警告、`cargo test --lib --locked`（77 项纯 Rust 测试 100% 通过）、发布包自检通过 | `tools/ci_build_armel.sh` + `.github/workflows/ci.yml` |

---

## 三、 性能与资源刚性量化指标 (Ratcheted Budgets)

| 维度 | 指标名称 | 刚性阈值 | 架构保障与验证方法 |
| :--- | :--- | :--- | :--- |
| **内存** | 共驻 Kindle `cvm` 稳态 VmRSS | **$\le 30\text{–}40\text{ MiB}$** | `PRAGMA cache_size = -4096`（4 MiB）、`WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER`、关闭图片与 MathJax 双遍渲染 |
| **内存** | 连续翻卡 100 张 VmRSS 净漂移 | **$\le 2\text{ MiB}$** | 槽位复写前强制 `jax.Remove()`、`resetForExit()`、`/proc/<pid>/status` 采样无单调递增趋势 |
| **能耗** | 无交互空闲 CPU 占用率 | **0.0%** | 移除 120 ms 轮询改用 `g_idle_add`；专注计时器仅看题阶段 1 Hz 唤醒（设为 `0` 时 0 Hz） |
| **时延** | 翻面 / 预渲染命中切卡时延 | $\le 10\text{ ms}$（感知零等待） | Card-ID 强校验 4 槽预渲染 + 原子显隐（`backReady` 门控杜绝原始 TeX 闪现） |
| **闪存** | 运行期日志与 WebKit 闪存写入 | **0 B/卡** | `XDG_CACHE_HOME`/`XDG_DATA_HOME` 指向 `/tmp`；`src/log.rs` 写入 `/tmp/kanki.log`（512 KiB 环形），仅退出/异常时轮转至 `logs/kanki.log` + `kanki.log.prev`；`A+`/`A-` `config.ini` 写入防抖 `500 ms` |
| **进程** | 僵尸进程 (`<defunct>`) 数量 | **0** | 启动配置 `SIGCHLD` 自动回收并重定向外部辅助输出至 `/dev/null` |
| **体积** | 剥离后 ARMEL 二进制体积 | **$\le 20\text{ MiB}$**（当前 `16.10 MiB`） | `arm-unknown-linux-gnueabi` Fat LTO + `strip`，发布包 `.zip` 仅 `7.46 MiB` |

---

## 四、 架构、墨水屏交互与排版契约 (Route B & Carta UX)

1. **路线 B 单进程模块化架构**：
   - 宿主保留 1 个全屏 `GtkWindow` + `GtkNotebook`（牌组页为纯 PangoCairo 硬分页界面；复习页为原生 GTK2/PangoCairo 顶/底栏 + 独立 `54×54px` 非抗锯齿 Cairo 圆形倒计时 + 1 个常驻单页 `WebKitWebView` 正文画布）；UI 模块清晰解耦为 `src/ui/{mod,deck_view,review_view,settings_view,dialog,bridge,focus_timer,theme,eink,callbacks}.rs` 并统一使用 `ffi::gtk::connect_signal()`。
   - WebView 在首个牌组页绘制后通过 `g_idle_add` 延迟加载，与宿主通过 `KA:<ACTION>:<TOKEN>:<JSON>` 通信；所有宿主注入脚本经 `js_safe_json()` 转义 `U+2028`/`U+2029`/`</` 并经 FIFO 队列顺序投递，杜绝错卡与脚本覆盖。
2. **印刷级居中排版与字体合规体系**：
   - 卡片内容包裹于 `<div class="card kindle">`，严格居中对齐，正文与公式锁定纯黑 `#000000`；默认字号 `42px`（支持 `28px–54px` 调节），行高 `1.56`；`<style id="card-note-style">` 置于 `card.css` 与 `card-font-override` 之前，防止笔记样式破坏黑白对比度。
   - **默认开源字体**：内置静态 **IBM Plex Sans**（`Regular`/`Italic`/`Bold`）与 **IBM Plex Mono**（`Regular`/`Bold`）（SIL OFL 1.1，零 `fvar` 可变字表），自动回退 Kindle 系统中文宋体（`/var/local/font/mnt/zh-Hans_font`、`/usr/java/lib/fonts`）；支持本地未跟踪的 `user_fonts/` 与 `config.ini`（`font_sans_path`/`font_mono_path`/`font_cjk_path`）私有字体覆盖。
   - **公式与字符边界**：唯一公式引擎为裁剪后的离线 **MathJax 2.7.9**（22 款 TeX WOFF + `mhchem3` + `\bbox`），采用标准 Anki 定界符（`\(...\)`、`\[...\]`、`$$...$$`，禁用单 `$` 保护货币文本）；Unicode 清洗保留 CJK 扩展 B–F（`0xD840..0xD87F`）及常用符号（`✓`/`✗`/`★`/`♂`/`♀`），禁用 Emoji 防豆腐块 `□`；图片默认禁用并显示简洁 `[Image]` / `[图片]` 占位；宽表格/代码块/SVG 自动响应式换行或缩放。
3. **墨水屏刷新与防误触人机工学**：
   - 首选直通 `/dev/fb0` `MXCFB_SEND_UPDATE` ioctl（支持 `DU`/`GL16`/`GC16`，不可用时安全回退至自动回收的 `eips -f`）；支持可配置 `refresh_interval_cards`（默认每 `20` 张卡片自动 GC16 清残影，`0` = 仅手动刷新）。
   - 所有 `expose-event` 均按 `(*event).area` 裁剪并合并 `(*event).count > 0`；采用 3 px 黑色边框按压反馈替代大面积全黑反色，消除双帧黑块残影。
   - 全界面触控严格过滤 `GDK_BUTTON_PRESS && button == 1`，状态切换后实施 **300 ms** 触控去抖（`TapDebouncer`）；顶/底栏触控热区扩展至完整栏高（84 px）并增设 Exit 退出确认弹窗；单页卡片直接透传触控事件（支持 `<details>` / `[hint:]`），仅在多页卡片时拦截翻页手势。
   - 专注倒计时使用 `CAIRO_ANTIALIAS_NONE`、在 `RENDER_DONE` 后启动、进入 `···` 菜单或设置时暂停保值、并支持在设置中调整 `focus_timer_secs`（`0` = 关闭）。
   - 设置页 LIPC 虚拟键盘实施 80 ms `focus-out` 防抖、Enter 键焦距流转/提交与空白区点击收起，统一使用 `APP_ID = "com.kanki.app"`。

---

## 五、 持久化、事务与异常恢复规约 (WAL & Data Integrity)

1. **强校验 WAL 落盘**：打开集合即设置 `PRAGMA cache_size = -4096;` 与 `PRAGMA busy_timeout = 3000;`；每次评分、撤销、搁置、暂停以及退回牌组、同步前后与退出程序时，必须执行行级校验的 `PRAGMA wal_checkpoint(TRUNCATE);`（断言 `busy == 0 && checkpointed == log`），失败必须记录并向 UI 提示，严禁静默丢弃 `Err`。
2. **操作系统信号与 Kindle 硬件生命周期闭环**：注册异步信号安全自管道处理 `SIGTERM`/`SIGINT`/`SIGHUP`，并监听 Kindle `com.lab126.powerd`（合盖休眠）与 `com.lab126.volumd`（USB 卸载）LIPC 事件，在休眠/挂载前自动 checkpoint 并关闭 `collection.anki2`。
3. **同步并发与损坏恢复**：`FullDownload` 绕过损坏本地库直接流式下载至临时文件，验证 `integrity_check` 后先删除陈旧 `collection.anki2-wal` / `collection.anki2-shm` 再原子替换；`SQLITE_TMPDIR` 置于扩展目录 `.tmp` 避开小型 `/tmp` tmpfs；`Op::SetCurrentDeck` 不污染撤销栈；跨日（4 AM rollover）评分失败自动刷新队列绝不死锁；启动前校验系统 RTC $\ge 1970$ 防 `rslib` 异常中止；`AppConfig::save()` 严格执行 `fsync` 临时文件 + 原子重命名 + 父目录 `fsync` 并过滤控制符防 INI 注入。
4. **WebKit 1.0 约束**：严禁使用 `localStorage`（WebKit 1.0 `file://` 抛 DOM Exception 18）及任何 ES6+ 语法。
