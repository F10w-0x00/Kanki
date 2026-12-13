#!/bin/bash
set -euo pipefail

# tools/benchmark_armv7.sh
# Empirical P2-4 evaluation comparing:
#   1) arm-unknown-linux-gnueabi (ARMv6 baseline, glibc 2.17 rust-std)
#   2) armv7-unknown-linux-gnueabi (ARMv7-A softfp VFPv3-D16, glibc 2.27 rust-std)
#   3) arm-unknown-linux-gnueabi + Cortex-A9 VFPv3-D16 softfp RUSTFLAGS (glibc 2.17 rust-std + HW VFP)
# Plus anki/rslib dependency & release-profile unit/FSRS timing telemetry.

cd /workspace

REPORT="build/telemetry/armv7_benchmark.txt"
mkdir -p build/telemetry

fix_host_ownership() {
    if [ -n "${HOST_UID:-}" ] && [ -n "${HOST_GID:-}" ]; then
        [ -d build ] && chown -R "${HOST_UID}:${HOST_GID}" build || true
        [ -d target ] && chown -R "${HOST_UID}:${HOST_GID}" target || true
        [ -n "${CARGO_HOME:-}" ] && [ -d "${CARGO_HOME}" ] && [ "${CARGO_HOME}" != "/root/.cargo" ] && chown -R "${HOST_UID}:${HOST_GID}" "${CARGO_HOME}" || true
    fi
}
trap fix_host_ownership EXIT

export PKG_CONFIG_PATH=/usr/lib/arm-linux-gnueabi/pkgconfig:/usr/share/pkgconfig
export PKG_CONFIG_LIBDIR=/usr/lib/arm-linux-gnueabi
export CC_arm_unknown_linux_gnueabi=arm-linux-gnueabi-gcc
export CXX_arm_unknown_linux_gnueabi=arm-linux-gnueabi-g++
export AR_arm_unknown_linux_gnueabi=arm-linux-gnueabi-ar
export CC_armv7_unknown_linux_gnueabi=arm-linux-gnueabi-gcc
export CXX_armv7_unknown_linux_gnueabi=arm-linux-gnueabi-g++
export AR_armv7_unknown_linux_gnueabi=arm-linux-gnueabi-ar
chmod +x tools/arm_linker_wrapper.sh
export CARGO_TARGET_ARM_UNKNOWN_LINUX_GNUEABI_LINKER=/workspace/tools/arm_linker_wrapper.sh
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_LINKER=/workspace/tools/arm_linker_wrapper.sh

: > "$REPORT"
log() {
    echo "$*" | tee -a "$REPORT"
}

log "======================================================================"
log " Kanki P2-4 Empirical Benchmark: ARMv7 Softfp & anki/rslib Telemetry"
log " Toolchain: $(rustc --version) | $(arm-linux-gnueabi-gcc --version | head -n 1)"
log "======================================================================"

log ""
log "## 1. Host Release-Profile Unit & FSRS/SRS Timing"
t0=$(date +%s%3N)
cargo test --lib --release --locked 2>&1 | tee -a "$REPORT"
t1=$(date +%s%3N)
log "Host release test suite elapsed: $((t1 - t0)) ms"

log ""
log "## 2. Dependency Graph & anki/rslib Pruning Audit"
python3 - <<'PY' | tee -a "$REPORT"
import re
lock = open("Cargo.lock", encoding="utf-8").read()
pkgs = re.findall(r'^\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"', lock, re.M)
print(f"Total Cargo.lock packages: {len(pkgs)}")
interesting = ("anki", "fsrs", "burn-", "axum", "zstd", "rusqlite", "ammonia", "pulldown-cmark", "rayon", "tokio", "reqwest", "rustls")
matched = sorted({f"{n} {v}" for n, v in pkgs if any(n.startswith(p) for p in interesting)})
print(f"Key heavy/core crates ({len(matched)}):")
for item in matched:
    print(f"  - {item}")
PY

run_candidate() {
    local label="$1"
    local triple="$2"
    local rustflags="$3"
    local cflags_var="$4"
    local cflags_val="$5"
    local target_dir="$6"

    log ""
    log "----------------------------------------------------------------------"
    log "## Candidate: ${label}"
    log "   triple:    ${triple}"
    log "   RUSTFLAGS: ${rustflags:-<default>}"
    log "   CFLAGS:    ${cflags_val:-<default>}"
    log "----------------------------------------------------------------------"

    local start_s end_s build_rc=0
    start_s=$(date +%s)
    if [ -n "$rustflags" ]; then
        env CARGO_TARGET_DIR="$target_dir" RUSTFLAGS="$rustflags" "${cflags_var}=${cflags_val}" \
            cargo build --release --locked --target "$triple" 2>&1 | tail -n 30 | tee -a "$REPORT" || build_rc=$?
    else
        env CARGO_TARGET_DIR="$target_dir" \
            cargo build --release --locked --target "$triple" 2>&1 | tail -n 30 | tee -a "$REPORT" || build_rc=$?
    fi
    end_s=$(date +%s)
    log "Build exit code: ${build_rc} (wall time: $((end_s - start_s)) s)"
    if [ "$build_rc" -ne 0 ]; then
        log "[CANDIDATE RESULT] ${label}: BUILD FAILED"
        return 0
    fi

    local bin_out="build/telemetry/kanki-${label}"
    cp "${target_dir}/${triple}/release/kanki" "$bin_out"
    arm-linux-gnueabi-strip "$bin_out"

    local bin_size
    bin_size=$(stat -c%s "$bin_out")
    log "Stripped ELF size: ${bin_size} bytes ($(awk "BEGIN {printf \"%.2f\", ${bin_size}/1048576}") MiB)"
    log "SHA-256: $(sha256sum "$bin_out" | awk '{print $1}')"
    log "file: $(file "$bin_out")"

    log "--- Key ELF Sections (readelf -S) ---"
    readelf -S -W "$bin_out" | grep -E 'Name|\.text|\.rodata|\.data|\.bss|\.eh_frame' | tee -a "$REPORT" || true

    log "--- Mechanical Gate 1: ELF Soft-Float ABI ---"
    local abi_rc=0
    python3 tools/check_elf_abi.py "$bin_out" 2>&1 | tee -a "$REPORT" || abi_rc=$?

    log "--- Mechanical Gate 2: GLIBC <= 2.20 ---"
    local sym_rc=0
    python3 tools/check_symbols.py "$bin_out" 2>&1 | tee -a "$REPORT" || sym_rc=$?

    log "--- Mechanical Gate 3: DT_NEEDED Whitelist ---"
    local dt_rc=0
    python3 tools/check_dt_needed.py "$bin_out" 2>&1 | tee -a "$REPORT" || dt_rc=$?

    log "--- Mechanical Gate 4: .dynsym Isolation ---"
    local dyn_rc=0
    python3 tools/check_dynsym.py "$bin_out" 2>&1 | tee -a "$REPORT" || dyn_rc=$?

    log "--- Hardware VFP vs Soft-Float Call-Site Density (objdump -d) ---"
    python3 - "$bin_out" <<'PY' | tee -a "$REPORT"
import subprocess, sys, re
p = subprocess.Popen(["arm-linux-gnueabi-objdump", "-d", sys.argv[1]], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
vfp_arith = 0
aeabi_fp = 0
vfp_re = re.compile(r'\b(vadd|vsub|vmul|vdiv|vsqrt|vmla|vmls|vcvt|vcmp)\.(f32|f64|s32|u32)')
aeabi_re = re.compile(r'<__aeabi_(f|d)(add|sub|mul|div|cmpeq|cmplt|cmple|cmpge|cmpgt|2iz|2uiz|2lz|2ulz|2f|2d)>')
for line in p.stdout:
    if vfp_re.search(line):
        vfp_arith += 1
    if aeabi_re.search(line):
        aeabi_fp += 1
p.wait()
print(f"  Hardware VFP arithmetic/convert instructions: {vfp_arith}")
print(f"  Software __aeabi_f*/__aeabi_d* call sites:    {aeabi_fp}")
PY

    log "[CANDIDATE SUMMARY] ${label}: size=${bin_size}B abi=${abi_rc} glibc=${sym_rc} dt_needed=${dt_rc} dynsym=${dyn_rc}"
    rm -f "$bin_out"
}

# Candidate 1: Verified arm-unknown-linux-gnueabi baseline (ARMv6 soft-float, glibc 2.17 rust-std)
run_candidate \
    "arm-v6-baseline" \
    "arm-unknown-linux-gnueabi" \
    "" \
    "CFLAGS_arm_unknown_linux_gnueabi" \
    "" \
    "target/bench-baseline"

# Candidate 2: armv7-unknown-linux-gnueabi with Cortex-A9 VFPv3-D16 softfp (glibc 2.27 rust-std)
run_candidate \
    "armv7-softfp-vfp3d16" \
    "armv7-unknown-linux-gnueabi" \
    "-C target-cpu=cortex-a9 -C target-feature=-soft-float,+vfp3,-d32,-neon" \
    "CFLAGS_armv7_unknown_linux_gnueabi" \
    "-march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=softfp" \
    "target/bench-armv7"

# Candidate 3: arm-unknown-linux-gnueabi (glibc 2.17 rust-std) + Cortex-A9 VFPv3-D16 softfp codegen
run_candidate \
    "arm-v6std-cortexa9-vfp3d16" \
    "arm-unknown-linux-gnueabi" \
    "-C target-cpu=cortex-a9 -C target-feature=+v7,+thumb2,+vfp3,-d32,-neon" \
    "CFLAGS_arm_unknown_linux_gnueabi" \
    "-march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=softfp" \
    "target/bench-cortexa9"

log ""
log "======================================================================"
log " Benchmark complete -> ${REPORT}"
log "======================================================================"
