#!/bin/bash
set -euo pipefail

echo "=========================================================="
echo " Starting Kanki ARMEL Build & Verification Pipeline"
echo " Target Architecture: armel (ARMv7 softfp / EABI5)"
echo " GLIBC Ceiling Gate:  <= GLIBC_2.20"
echo "=========================================================="

cd /workspace

fix_host_ownership() {
    if [ -n "${HOST_UID:-}" ] && [ -n "${HOST_GID:-}" ]; then
        [ -d build ] && chown -R "${HOST_UID}:${HOST_GID}" build || true
        [ -d target ] && chown -R "${HOST_UID}:${HOST_GID}" target || true
        if [ -n "${CARGO_HOME:-}" ] && [ -d "${CARGO_HOME}" ] && [ "${CARGO_HOME}" != "/root/.cargo" ]; then
            chown -R "${HOST_UID}:${HOST_GID}" "${CARGO_HOME}" || true
        fi
        [ -f Cargo.lock ] && chown "${HOST_UID}:${HOST_GID}" Cargo.lock || true
    fi
}
trap fix_host_ownership EXIT

if [ ! -f Cargo.lock ]; then
    echo "[FAIL] Cargo.lock is missing! Reproducible --locked builds require committed Cargo.lock."
    exit 1
fi

# Cross-compilation environment for ARMEL (needed by both armel clippy and release build)
export PKG_CONFIG_PATH=/usr/lib/arm-linux-gnueabi/pkgconfig:/usr/share/pkgconfig
export PKG_CONFIG_LIBDIR=/usr/lib/arm-linux-gnueabi
export CC_arm_unknown_linux_gnueabi=arm-linux-gnueabi-gcc
export CXX_arm_unknown_linux_gnueabi=arm-linux-gnueabi-g++
export AR_arm_unknown_linux_gnueabi=arm-linux-gnueabi-ar
chmod +x tools/arm_linker_wrapper.sh
export CARGO_TARGET_ARM_UNKNOWN_LINUX_GNUEABI_LINKER=/workspace/tools/arm_linker_wrapper.sh

LINT_FAILED=0

# 0. Formatting gate
echo "[0/6] Checking Rust formatting (cargo fmt --check)..."
if ! cargo fmt --check; then
    echo "[FAIL] cargo fmt --check detected unformatted Rust files!"
    LINT_FAILED=1
else
    echo "[PASS] cargo fmt --check passed."
fi

# 1. Host Clippy gate (lib + tests)
echo "[1/6] Running host clippy (cargo clippy --lib --tests --locked -- -D warnings)..."
if ! cargo clippy --lib --tests --locked -- -D warnings; then
    echo "[FAIL] Host cargo clippy (--lib --tests) failed!"
    LINT_FAILED=1
else
    echo "[PASS] Host cargo clippy (--lib --tests) passed with 0 warnings."
fi

# 2. Pure-Rust Core Unit & Integration Tests on Host x86_64
echo "[2/6] Running Pure-Rust Core Unit Tests (cargo test --lib --locked)..."
cargo test --lib --locked

# 3. ARMEL Binary Clippy gate (GTK2/Cairo/WebKit/FFI/UI)
echo "[3/6] Running ARMEL binary clippy (cargo clippy --target arm-unknown-linux-gnueabi --bin kanki --locked -- -D warnings)..."
if ! cargo clippy --target arm-unknown-linux-gnueabi --bin kanki --locked -- -D warnings; then
    echo "[FAIL] ARMEL binary cargo clippy (--bin kanki) failed!"
    LINT_FAILED=1
else
    echo "[PASS] ARMEL binary cargo clippy (--bin kanki) passed with 0 warnings."
fi

if [ "$LINT_FAILED" -ne 0 ]; then
    echo "[FAIL] Lint/format gates failed (see diagnostics above)."
    exit 1
fi

# 4. Build Pure Rust Kanki Binary for Kindle armel
echo "[4/6] Building Kanki Binary (arm-unknown-linux-gnueabi --locked)..."
cargo build --release --target arm-unknown-linux-gnueabi --locked

mkdir -p build
cp target/arm-unknown-linux-gnueabi/release/kanki build/kanki-armel
cp Cargo.lock build/Cargo.lock
arm-linux-gnueabi-strip build/kanki-armel

echo "=========================================================="
echo " Build Completed Successfully! Binary Information:"
echo "=========================================================="
file build/kanki-armel
sha256sum build/kanki-armel
ls -lh build/kanki-armel

# 5. All 4 Automated Mechanical ELF Verification Gates + Size Budget
echo "[5/6] Running All 4 Mechanical ELF Gates & Size Budget..."
python3 tools/check_elf_abi.py build/kanki-armel
python3 tools/check_symbols.py build/kanki-armel
python3 tools/check_dt_needed.py build/kanki-armel
python3 tools/check_dynsym.py build/kanki-armel

BIN_SIZE=$(stat -c%s build/kanki-armel)
MAX_SIZE=$((20 * 1024 * 1024))
if [ "$BIN_SIZE" -gt "$MAX_SIZE" ]; then
    echo "[FAIL] build/kanki-armel size ($BIN_SIZE bytes) exceeds 20 MB budget!"
    exit 1
fi
echo "[PASS] Binary size $BIN_SIZE bytes <= $MAX_SIZE bytes (20 MB budget)."

# 6. Package & Self-Verify KUAL + KMC Release Archive
echo "[6/6] Packaging KUAL + KMC Release Archive..."
python3 tools/package_release.py --binary build/kanki-armel

echo "All build, lint, ELF, and release packaging gates passed with 0 errors!"
