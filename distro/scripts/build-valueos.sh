#!/bin/bash
# ──────────────────────────────────────────────────────
# ValueOS Linux - ValueOS Package Builder
#
# Builds ValueOS from source into .deb packages.
#
# Usage:
#   sudo bash build-valueos.sh \
#     --version 0.1.0 \
#     --source /path/to/valueos \
#     --output build/valueos
# ──────────────────────────────────────────────────────
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DISTRO_DIR="$(dirname "$SCRIPT_DIR")"

# ── Defaults ─────────────────────────────────────────
VERSION=""
SOURCE_DIR=""
OUTPUT=""

# ── Parse arguments ──────────────────────────────────
while [[ $# -gt 0 ]]; do
    case "$1" in
        --version) VERSION="$2"; shift 2 ;;
        --source)  SOURCE_DIR="$2"; shift 2 ;;
        --output)  OUTPUT="$2"; shift 2 ;;
        *) echo "Unknown argument: $1"; exit 1 ;;
    esac
done

if [[ -z "$VERSION" || -z "$SOURCE_DIR" || -z "$OUTPUT" ]]; then
    echo "Usage: $0 --version <ver> --source <dir> --output <dir>"
    exit 1
fi

echo "╔══════════════════════════════════════════════╗"
echo "║  ValueOS Linux - Package Builder             ║"
echo "║  Version: $VERSION                            "
echo "╚══════════════════════════════════════════════╝"

BUILD_DIR="$(mktemp -d)"
PKG_DIR="$BUILD_DIR/valueos-scheduler-${VERSION}"

# ── Step 1: Build Rust binaries ──────────────────────
echo "[1/4] Building ValueOS from source..."
cd "$SOURCE_DIR"
cargo build --release

# ── Step 2: Prepare package layout ───────────────────
echo "[2/4] Preparing package layout..."
mkdir -p "$PKG_DIR"/{DEBIAN,usr/bin,usr/share/valueos/{config,models},etc/valueos,lib/systemd/system,var/log/valueos}

# Copy binaries
cp target/release/valueos "$PKG_DIR/usr/bin/valueos-cli"
cp target/release/valueos "$PKG_DIR/usr/bin/valueos-scheduler" 2>/dev/null || true

# Copy systemd service
cp "$DISTRO_DIR/packages/valueos-scheduler/debian/valueos-scheduler.service" \
   "$PKG_DIR/lib/systemd/system/"

# Copy default config
cp "$DISTRO_DIR/config/live/config.conf" \
   "$PKG_DIR/usr/share/valueos/config/scheduler.conf"

# Copy models if they exist
if [[ -d "$SOURCE_DIR/tools/model-training/models" ]]; then
    cp "$SOURCE_DIR/tools/model-training/models"/*.onnx \
       "$PKG_DIR/usr/share/valueos/models/" 2>/dev/null || true
    cp "$SOURCE_DIR/tools/model-training/models"/*.json \
       "$PKG_DIR/usr/share/valueos/models/" 2>/dev/null || true
fi

# ── Step 3: Create DEBIAN/control ────────────────────
echo "[3/4] Writing package metadata..."
cat > "$PKG_DIR/DEBIAN/control" << EOF
Package: valueos-scheduler
Version: ${VERSION}
Architecture: amd64
Maintainer: ValueOS Team <team@valueos.dev>
Depends: libc6 (>= 2.35)
Recommends: bpfcc-tools
Section: admin
Priority: optional
Description: ValueOS Value-Aware Scheduler
 ValueOS is a ML-driven Linux kernel scheduling framework.
 This package provides the scheduler daemon and CLI tool.
EOF

# Copy maintainer scripts
cp "$DISTRO_DIR/packages/valueos-scheduler/debian/postinst" "$PKG_DIR/DEBIAN/"
cp "$DISTRO_DIR/packages/valueos-scheduler/debian/prerm" "$PKG_DIR/DEBIAN/"
chmod 755 "$PKG_DIR/DEBIAN/postinst" "$PKG_DIR/DEBIAN/prerm"

# ── Step 4: Build .deb ───────────────────────────────
echo "[4/4] Building .deb package..."
mkdir -p "$OUTPUT"
dpkg-deb --build "$PKG_DIR" "$OUTPUT/valueos-scheduler_${VERSION}_amd64.deb"

echo ""
echo "╔══════════════════════════════════════════════╗"
echo "║  Package build complete!                     ║"
echo "║  Package: $OUTPUT/valueos-scheduler_${VERSION}_amd64.deb"
echo "╚══════════════════════════════════════════════╝"
ls -lh "$OUTPUT"/*.deb
