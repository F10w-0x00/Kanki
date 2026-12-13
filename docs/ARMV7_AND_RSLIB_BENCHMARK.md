# Kanki Empirical Benchmark: ARMv7 Softfp (`armv7-unknown-linux-gnueabi`) & `anki/rslib` Pruning Audit (P2-4)

> **Status**: Finalized Empirical Evaluation (CI Run #9, `49115165155`, commit `bb7aaa2`)
> **Evidence Artifact**: `armv7-benchmark-telemetry` (GitHub Actions artifact ID `16677705191`) & `kanki-armel` (`16676847609`)
> **Toolchain**: `rustc 1.89.0 (29483883e 2025-08-04)` · `arm-linux-gnueabi-gcc (Debian 8.3.0-2) 8.3.0` · `debian:buster-slim@sha256:bb3dc79f...`
> **Target Device**: Kindle Paperwhite 3 (KPW3 / 7th Gen, Freescale i.MX6SL Cortex-A9 @ 1 GHz, Linux `3.0.35-lab126`, FW `5.14.3.0.1`, `armel` soft-float EABI5, `/lib/ld-linux.so.3`, `GLIBC <= 2.20`)

---

## 1. Executive Decision

1. **Default Release Target -> Retain `arm-unknown-linux-gnueabi` (Baseline)**.
   - Although both ARMv7 Cortex-A9 VFPv3-D16 softfp candidates compiled cleanly and passed all 4 mechanical ELF gates (`EF_ARM_ABI_FLOAT_SOFT`, `/lib/ld-linux.so.3`, `GLIBC_2.18 <= 2.20`, `14/14 DT_NEEDED`, `0` `.dynsym` violations), unlocking hardware VFP instructions on Rust `1.89.0` stable requires **unstable `-C target-feature` flags** (`-soft-float`, `+vfp3`, `-d32`, `-neon`) that emit **4–5 compiler warnings per crate**, directly breaking our zero-warning `-D warnings` policy (`CONSTRAINTS.md`).
   - Additionally, Rust's `armv7-unknown-linux-gnueabi` target specification targets **Linux kernel 4.15 / glibc 2.27**, whereas `arm-unknown-linux-gnueabi` is pinned by Rust Tier 2 to **Linux kernel 3.2 / glibc 2.17** — a substantially safer long-term syscall/libc floor for KPW3's Linux `3.0.35` kernel.
   - The measured stripped binary savings are modest (`-335,856 B` / `-1.99%`, `16.10 MiB -> 15.78 MiB`), because `.rodata` (`7.62 MiB`, `47.3%` of ELF) is ISA-invariant, and on KPW3 >95% of perceived latency is WebKitGTK 1.0 + MathJax 2.7.9 JS execution and E-Ink Carta refresh rather than Rust floating-point math.
   - The benchmark harness (`tools/benchmark_armv7.sh`) and `armv7-unknown-linux-gnueabi` Docker target remain intact and runnable on demand via `workflow_dispatch` (`run_armv7_benchmark=true`) so VFP softfp can be re-evaluated cleanly once Rust stabilizes ARM VFP target features.
2. **`anki/rslib` Pruning -> Keep Unpatched Upstream Submodule (`25.09.2` @ `3890e12c`) + Fat LTO**.
   - Root `Cargo.toml` is already minimally pruned (`S0-6` removed unused `reqwest/json`, `tokio/macros`, and `build.rs` `libz`, reducing locked graph to `625` packages).
   - Upstream `anki/rslib/Cargo.toml` exposes only 3 features (`bench`, `rustls`, `native-tls`) and declares `fsrs` (pulling 14 `burn-*` crates), `axum*`, and `zstd` (`zstdmt`) unconditionally. With `[profile.release]` `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, and `strip = true`, LLVM fat-LTO already dead-strips unreachable `axum` server and `burn-train` optimizer codepaths without forking the upstream `anki/` submodule or risking scheduling/sync divergence.

---

## 2. Empirical ARM Target Comparison (CI Run #9)

All three release builds ran inside the exact same pinned Debian Buster cross-compilation container (`kanki-armel-builder`) with `--locked`, `tools/arm_linker_wrapper.sh`, `arm-linux-gnueabi-strip`, and all 4 mechanical ELF gates.

### 2.1 Candidate Configurations

| Candidate | Rust Target Triple | Upstream Rust Floor | Extra `RUSTFLAGS` | Extra `CFLAGS` |
| :--- | :--- | :--- | :--- | :--- |
| **1. `arm-v6-baseline`** *(adopted)* | `arm-unknown-linux-gnueabi` | Linux 3.2 / glibc 2.17 | *(none)* | *(default)* |
| **2. `armv7-softfp-vfp3d16`** | `armv7-unknown-linux-gnueabi` | Linux 4.15 / glibc 2.27 | `-C target-cpu=cortex-a9 -C target-feature=-soft-float,+vfp3,-d32,-neon` | `-march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=softfp` |
| **3. `arm-v6std-cortexa9-vfp3d16`** | `arm-unknown-linux-gnueabi` | Linux 3.2 / glibc 2.17 | `-C target-cpu=cortex-a9 -C target-feature=+v7,+thumb2,+vfp3,-d32,-neon` | `-march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=softfp` |

### 2.2 Measured Binary, Section, ABI & Gate Results

| Metric | 1. `arm-v6-baseline` | 2. `armv7-softfp-vfp3d16` | 3. `arm-v6std-cortexa9-vfp3d16` |
| :--- | :---: | :---: | :---: |
| **Stripped ELF Size** | **`16,878,912 B`** (`16.10 MiB`) | `16,543,056 B` (`15.78 MiB`, `-1.99%`) | `16,665,932 B` (`15.89 MiB`, `-1.26%`) |
| **`.text` Section** | `0x7fa3d8` (`8,365,016 B` / `7.98 MiB`) | `0x7a5618` (`8,017,432 B` / `7.65 MiB`, `-4.16%`) | `0x7c3c28` (`8,141,864 B` / `7.76 MiB`, `-2.67%`) |
| **`.rodata` Section** | `0x79f3c1` (`7,992,257 B` / `7.62 MiB`) | `0x79ef41` (`7,991,105 B` / `7.62 MiB`) | `0x79f301` (`7,992,065 B` / `7.62 MiB`) |
| **`.data.rel.ro` Section** | `0x69bf8` (`433,144 B`) | `0x6cb24` (`445,220 B`) | `0x6cb28` (`445,224 B`) |
| **`.data` / `.bss`** | `9,900 B` / `1,228 B` | `9,900 B` / `1,228 B` | `9,900 B` / `1,228 B` |
| **Release Compile Wall Time** | `3m 56s` (`236 s`) | `3m 52s` (`232 s`) | `3m 52s` (`233 s`) |
| **Compiler Warnings (`-D warnings`)** | **0 warnings (PASS)** | **4 unstable-feature warnings/crate (FAILS `-D warnings`)** | **5 unstable-feature warnings/crate (FAILS `-D warnings`)** |
| **Gate 1: `check_elf_abi.py`** | **PASS** (`0x05000200` soft-float, `/lib/ld-linux.so.3`) | **PASS** (`0x05000200` soft-float, `/lib/ld-linux.so.3`) | **PASS** (`0x05000200` soft-float, `/lib/ld-linux.so.3`) |
| **Gate 2: `check_symbols.py`** | **PASS** (max `GLIBC_2.18 <= 2.20`) | **PASS** (max `GLIBC_2.18 <= 2.20`) | **PASS** (max `GLIBC_2.18 <= 2.20`) |
| **Gate 3: `check_dt_needed.py`** | **PASS** (`14/14` whitelist) | **PASS** (`14/14` whitelist) | **PASS** (`14/14` whitelist) |
| **Gate 4: `check_dynsym.py`** | **PASS** (`0` exported, `0` undef `sqlite3_*`) | **PASS** (`0` exported, `0` undef `sqlite3_*`) | **PASS** (`0` exported, `0` undef `sqlite3_*`) |
| **`readelf -A` `Tag_CPU_name`** | `"7-A"` (merged from asm crates) | `"cortex-a9"` | `"cortex-a9"` |
| **`readelf -A` `Tag_FP_arch` / `SIMD`** | `VFPv3` / `NEONv1` | `VFPv3` / `NEONv1` | `VFPv3` / `NEONv1` |
| **Hardware VFP Instructions (`objdump -d`)** | `0` | `1,988` | `1,987` |
| **Deterministic SHA-256** | `4c772e00...c9ff18fd` *(exact match with CI `build` job)* | `e8df06ea...704dfec4` | `c58db2ee...96f8390c` |

> **Measurement Note on `objdump -d` Soft-Float Call Sites**: Because all candidates are measured after `arm-linux-gnueabi-strip`, branch targets to statically linked libgcc soft-float helpers (`__aeabi_dadd`, `__aeabi_fmul`, etc.) are decoded as numeric addresses rather than symbol names (`0` named matches in `objdump -d`). Hardware VFP instruction mnemonics (`vadd.f64`, `vmul.f64`, `vdiv.f64`, `vcvt.*`, etc.) are decoded directly from machine opcodes regardless of stripping, confirming **`0` hardware VFP instructions** in Candidate 1 vs **`1,988` / `1,987` hardware VFP instructions** in Candidates 2 & 3.

### 2.3 Detailed Rationale for Retaining `arm-unknown-linux-gnueabi`

1. **Zero-Warning Policy & Toolchain Stability**: Both VFP candidates rely on unstable `-C target-feature` flags on Rust `1.89.0` (`-soft-float`, `+vfp3`, `-d32`, `-neon`, plus `+v7`/`+thumb2` in Candidate 3). Running `armv7-unknown-linux-gnueabi` *without* `-C target-feature` defaults to `+soft-float` in Rust `1.89.0` and does not unlock hardware VFP anyway. Adopting unstable target features would either break `cargo clippy ... -- -D warnings` or force warning suppression, violating `CONSTRAINTS.md`.
2. **Kernel 3.0.35 / GLIBC 2.20 Safety Margin**: `armv7-unknown-linux-gnueabi`'s official Rust target baseline is **Linux 4.15 / glibc 2.27**. While Debian Buster's sysroot kept today's link at `GLIBC_2.18`, future Rust standard-library updates for `armv7-unknown-linux-gnueabi` may emit kernel 4.15 syscalls or `GLIBC_2.27` symbols without fallback. `arm-unknown-linux-gnueabi` remains anchored to **Linux 3.2 / glibc 2.17**, matching KPW3's `3.0.35-lab126` kernel and `tools/glibc_compat.c` shim layer.
3. **Real-World KPW3 Latency Profile**:
   - Host pure-Rust unit & SRS/FSRS integration suite (`77` tests, including live SQLite `AnkiService` review/undo/WAL/FSRS scheduling and `zh-CN` i18n): **`1.81 s`** (`build` job debug), **`2.36 s`** (`benchmark` job debug), and **`2.40 s`** (CI Run #7 `--release` profile).
   - On KPW3 hardware, SQLite + FSRS scheduling overhead per review is `< 2 ms`, whereas WebKitGTK 1.0 + MathJax 2.7.9 typesetting (`~27 ms` prefetch hit / `~372 ms` cold immediate) and Carta E-Ink waveform settle (`150–450 ms`) dominate user-perceived latency.
4. **Bit-for-Bit Determinism**: Candidate 1 produced the exact same `16,878,912 B` binary and SHA-256 (`4c772e0068248f576a4e15882fe56ef4af9364fee582b4d833f09251c9ff18fd`) independently across both the `build` job and the `benchmark-armv7` job in CI Run #9.

---

## 3. `anki/rslib` Dependency Pruning Audit

### 3.1 Observed Dependency Graph (`Cargo.lock`)

- **Total locked packages**: **`625`** (verified in CI Run #9, down from `771` in legacy `ranki` after `S0-6` pruned unused `reqwest/json`, `tokio/macros`, and `build.rs` `libz`).
- **Key heavy/core crates present (`47` tracked in telemetry)**:
  - **FSRS ML Training Stack (`15` crates)**: `fsrs 5.2.0` -> `burn-train`, `burn-autodiff`, `burn-ndarray`, `burn-core`, `burn-tensor`, `burn-common`, `burn-derive`, `burn-ir`, `burn-router`, `burn-dataset`, `burn-candle`, `burn-cubecl`, `burn-cuda`, `burn-rocm`, `burn-wgpu` (all `0.17.1`), which also forces root `Cargo.toml:16` `systemstat = "=0.2.5"`.
  - **Embedded HTTP Sync Server (`5` crates)**: `axum 0.8.9`, `axum-core 0.5.6`, `axum-client-ip 1.3.1`, `axum-extra 0.10.3`, `axum-macros 0.5.1` (plus `tower-http`).
  - **Compression & Threading (`7` crates)**: `zstd 0.13.6` + `zstd 0.14.5`, `zstd-safe 7.4.2` + `8.4.0`, `zstd-sys 2.2.0+zstd.1.6.0` (with `zstdmt`), `rayon 1.12.0` + `rayon-core 1.13.0`.
  - **HTML/Markdown/TLS/SQLite/i18n**: `ammonia 4.2.6`, `pulldown-cmark 0.13.6`, `rusqlite 0.36.0`, `reqwest 0.12.28`, `rustls 0.23.48`, `tokio 1.54.1`, `anki_i18n`, `anki_proto`.

### 3.2 Root Cause & Pruning Evaluation

Inspection of the pinned `anki` submodule (`3890e12c9e48c028c3f12aa58cb64bd9f8895e30`, Anki `25.09.2`) confirms:

1. `anki/rslib/Cargo.toml:12-15` exposes **only 3 Cargo features**:
   - `bench = ["criterion"]`
   - `rustls = ["reqwest/rustls-tls", "reqwest/rustls-tls-native-roots"]`
   - `native-tls = ["reqwest/native-tls"]`
2. All heavy transitive crates are **unconditional dependencies** in `anki/rslib/Cargo.toml:42-109` and `anki/Cargo.toml`:
   - `fsrs = "5.1.0"` (`anki/Cargo.toml:35-36`, default features enabled, pulling `burn-train`).
   - `axum`, `axum-client-ip`, `axum-extra`, `tower-http` (`anki/rslib/Cargo.toml:48-50,101`).
   - `zstd = { version = "0.13.3", features = ["zstdmt"] }` (`anki/Cargo.toml:148`, `anki/rslib/Cargo.toml:109`).
   - `rayon`, `ammonia`, `pulldown-cmark`, `csv`, `tracing-*` (`anki/rslib/Cargo.toml:42,57,82,84,102-104`).
3. **Why Fat LTO Beats Patching `anki/rslib`**:
   - Root `Cargo.toml:23-28` compiles with `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, and `strip = true`. Because Kanki never invokes `anki::sync::server`, `fsrs` training/optimization endpoints, or desktop importers, LLVM fat-LTO dead-strips those unreachable symbols from the final `.text` section (`7.98 MiB` total `.text` covering `anki`, `rusqlite`/SQLite3, `rustls`/ring, `tokio`, `reqwest`, `zstd`, and Kanki's entire UI shell).
   - Almost half of the stripped binary (`7.62 MiB` / `47.3%`) is `.rodata`, dominated by `anki_i18n` Fluent `.ftl` localization tables, protobuf descriptors, SQLite/Unicode tables, and TLS root/crypto data — none of which are eliminated by removing `axum` or `burn-train` from `Cargo.toml`.
   - Patching `anki/rslib` would require maintaining a forked submodule or brittle patchset against Anki's internal `scheduler::fsrs` and `sync::server` modules on every upstream Anki upgrade. Keeping the pristine upstream `25.09.2` submodule guarantees 100% behavioral parity with desktop Anki while comfortably clearing our `20 MiB` release size budget (`16.10 MiB` binary, `7.46 MiB` compressed release `.zip`).

### 3.3 Future Re-Evaluation Path (Opt-In)

- Re-run the empirical ARMv7 comparison at any time via **GitHub Actions -> `Kanki ARMEL Cross-Compilation CI` -> `Run workflow` -> check `run_armv7_benchmark`** (executes `tools/benchmark_armv7.sh` and uploads `armv7-benchmark-telemetry`).
- If future Rust releases stabilize ARM VFPv3-D16 target features without compiler warnings, or if upstream `anki/rslib` introduces Cargo feature flags for `fsrs-train`, `sync-server`, or subset `anki_i18n` locales, Kanki can adopt them with zero submodule fork debt.
