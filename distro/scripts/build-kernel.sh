#!/bin/bash
# ──────────────────────────────────────────────────────
# ValueOS Linux - Kernel Build Script
#
# Builds a Linux kernel with SCHED_EXT support enabled.
#
# Usage:
#   sudo bash build-kernel.sh \
#     --version 6.12.8 \
#     --output build/kernel \
#     --config config/kernel/sched-ext.config
# ──────────────────────────────────────────────────────
set -euo pipefail

# ── Defaults ─────────────────────────────────────────
KERNEL_VERSION=""
OUTPUT=""
CONFIG_FRAGMENT=""
JOBS=$(nproc)

# ── Parse arguments ──────────────────────────────────
while [[ $# -gt 0 ]]; do
    case "$1" in
        --version) KERNEL_VERSION="$2"; shift 2 ;;
        --output)  OUTPUT="$2"; shift 2 ;;
        --config)  CONFIG_FRAGMENT="$2"; shift 2 ;;
        --jobs)    JOBS="$2"; shift 2 ;;
        *) echo "Unknown argument: $1"; exit 1 ;;
    esac
done

if [[ -z "$KERNEL_VERSION" || -z "$OUTPUT" ]]; then
    echo "Usage: $0 --version <ver> --output <dir> [--config <file>] [--jobs <n>]"
    exit 1
fi

KERNEL_MAJOR=$(echo "$KERNEL_VERSION" | cut -d. -f1-2)
KERNEL_URL="https://cdn.kernel.org/pub/linux/kernel/v${KERNEL_MAJOR%%.*}.x/linux-${KERNEL_VERSION}.tar.xz"
BUILD_DIR="$(mktemp -d)"

echo "╔══════════════════════════════════════════════╗"
echo "║  ValueOS Linux - Kernel Builder              ║"
echo "║  Kernel: $KERNEL_VERSION                      "
echo "║  Jobs:   $JOBS                                "
echo "╚══════════════════════════════════════════════╝"

# ── Step 1: Download kernel ──────────────────────────
echo "[1/5] Downloading kernel source..."
if [[ ! -f "$BUILD_DIR/linux-${KERNEL_VERSION}.tar.xz" ]]; then
    wget -q --show-progress -O "$BUILD_DIR/linux-${KERNEL_VERSION}.tar.xz" "$KERNEL_URL"
fi

# ── Step 2: Extract ──────────────────────────────────
echo "[2/5] Extracting..."
tar -xf "$BUILD_DIR/linux-${KERNEL_VERSION}.tar.xz" -C "$BUILD_DIR"
cd "$BUILD_DIR/linux-${KERNEL_VERSION}"

# ── Step 3: Configure ────────────────────────────────
echo "[3/5] Configuring kernel..."

# Start with defconfig
make defconfig

# Enable SCHED_EXT and related options
if [[ -n "$CONFIG_FRAGMENT" && -f "$CONFIG_FRAGMENT" ]]; then
    echo "  Applying config fragment: $CONFIG_FRAGMENT"
    scripts/merge_config.sh .config "$CONFIG_FRAGMENT"
fi

# Verify critical options
echo "  Verifying SCHED_EXT support..."
for opt in CONFIG_SCHED_CLASS_EXT CONFIG_BPF_SYSCALL CONFIG_DEBUG_INFO_BTF; do
    if grep -q "^${opt}=y" .config; then
        echo "    ✓ $opt=y"
    else
        echo "    ✗ $opt NOT enabled! Attempting to force..."
        scripts/config --enable "${opt#CONFIG_}"
    fi
done

# ── Step 4: Build ────────────────────────────────────
echo "[4/5] Compiling kernel (this will take a while)..."
make -j"$JOBS" bindeb-pkg LOCALVERSION=-valueos

# ── Step 5: Collect artifacts ────────────────────────
echo "[5/5] Collecting .deb packages..."
mkdir -p "$OUTPUT"
cp "$BUILD_DIR"/linux-*.deb "$OUTPUT/" 2>/dev/null || true

echo ""
echo "╔══════════════════════════════════════════════╗"
echo "║  Kernel build complete!                      ║"
echo "║  Packages: $OUTPUT/"
echo "╚══════════════════════════════════════════════╝"
ls -lh "$OUTPUT"/*.deb 2>/dev/null || echo "  (no .deb files found)"
