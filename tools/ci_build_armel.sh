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
        [ -f Cargo.lock ] && chown "${HOST_UID}:${HOST_GID}" Cargo.lock || true
    fi
}
trap fix_host_ownership EXIT

LOCK_FLAG=""
if [ -f Cargo.lock ]; then
    LOCK_FLAG="--locked"
    echo "[LOCK] Cargo.lock present -> enforcing --locked"
else
    echo "[LOCK] No Cargo.lock yet -> generating lockfile during build"
fi

# 0. Run Pure-Rust Core Unit Tests on Host x86_64 first (Fail Fast!)
echo "[0/4] Running Pure-Rust Core Unit Tests (cargo test --lib ${LOCK_FLAG})..."
cargo test --lib ${LOCK_FLAG:+--locked}

# 1. Environment & Cross pkg-config for ARMEL
export PKG_CONFIG_PATH=/usr/lib/arm-linux-gnueabi/pkgconfig:/usr/share/pkgconfig
export PKG_CONFIG_LIBDIR=/usr/lib/arm-linux-gnueabi
export CC_arm_unknown_linux_gnueabi=arm-linux-gnueabi-gcc
export CXX_arm_unknown_linux_gnueabi=arm-linux-gnueabi-g++
export AR_arm_unknown_linux_gnueabi=arm-linux-gnueabi-ar
chmod +x tools/arm_linker_wrapper.sh
export CARGO_TARGET_ARM_UNKNOWN_LINUX_GNUEABI_LINKER=/workspace/tools/arm_linker_wrapper.sh

# 2. Build Pure Rust Kanki Binary for Kindle armel
echo "[1/4] Building Kanki Binary (arm-unknown-linux-gnueabi ${LOCK_FLAG})..."
rustup target add arm-unknown-linux-gnueabi
cargo build --release ${LOCK_FLAG:+--locked} --target arm-unknown-linux-gnueabi

# 3. Strip and prepare artifact
echo "[2/4] Stripping and preparing binary artifact..."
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

# 4. Automated Mechanical Verification Gates
echo "[3/4] Running Automated Binary Mechanical Gates..."
python3 tools/check_symbols.py build/kanki-armel
python3 tools/check_dt_needed.py build/kanki-armel
python3 tools/check_dynsym.py build/kanki-armel

# 5. Binary size budget check (<= 20 MB per CONSTRAINTS.md)
echo "[4/4] Checking binary size budget (<= 20 MB)..."
BIN_SIZE=$(stat -c%s build/kanki-armel)
MAX_SIZE=$((20 * 1024 * 1024))
if [ "$BIN_SIZE" -gt "$MAX_SIZE" ]; then
    echo "[FAIL] build/kanki-armel size ($BIN_SIZE bytes) exceeds 20 MB budget!"
    exit 1
fi
echo "[PASS] Binary size $BIN_SIZE bytes <= $MAX_SIZE bytes (20 MB budget)."
echo "All verification gates passed with 0 errors!"
