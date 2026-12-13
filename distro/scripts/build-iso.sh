#!/bin/bash
# ──────────────────────────────────────────────────────
# ValueOS Linux - ISO Build Script
#
# Assembles a bootable live ISO using debootstrap + squashfs.
# Base: Ubuntu 24.04 LTS (Noble Numbat)
#
# Usage:
#   sudo bash build-iso.sh \
#     --version 0.1.0 \
#     --kernel-dir build/kernel \
#     --valueos-dir build/valueos \
#     --chroot-dir build/chroot \
#     --output output/valueos-linux-0.1.0-amd64.iso
# ──────────────────────────────────────────────────────
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DISTRO_DIR="$(dirname "$SCRIPT_DIR")"

# ── Defaults ─────────────────────────────────────────
BASE_DISTRO="noble"
UBUNTU_MIRROR="http://archive.ubuntu.com/ubuntu"
ARCH="amd64"
ISO_LABEL="VALUEOS_LIVE"

# ── Parse arguments ──────────────────────────────────
VERSION=""
KERNEL_DIR=""
VALUEOS_DIR=""
CHROOT_DIR=""
OUTPUT=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)     VERSION="$2"; shift 2 ;;
        --kernel-dir)  KERNEL_DIR="$2"; shift 2 ;;
        --valueos-dir) VALUEOS_DIR="$2"; shift 2 ;;
        --chroot-dir)  CHROOT_DIR="$2"; shift 2 ;;
        --output)      OUTPUT="$2"; shift 2 ;;
        *) echo "Unknown argument: $1"; exit 1 ;;
    esac
done

if [[ -z "$VERSION" || -z "$CHROOT_DIR" || -z "$OUTPUT" ]]; then
    echo "Usage: $0 --version <ver> --chroot-dir <dir> --output <file>"
    echo "  [--kernel-dir <dir>] [--valueos-dir <dir>]"
    exit 1
fi

echo "╔══════════════════════════════════════════════╗"
echo "║  ValueOS Linux - ISO Builder                 ║"
echo "║  Version: $VERSION                            "
echo "╚══════════════════════════════════════════════╝"

WORK_DIR="$(mktemp -d)"
ISO_DIR="$WORK_DIR/iso"
trap 'rm -rf "$WORK_DIR"' EXIT

# ── Step 1: debootstrap ──────────────────────────────
echo "[1/7] Bootstrapping base system ($BASE_DISTRO)..."
if [[ ! -d "$CHROOT_DIR/usr" ]]; then
    debootstrap \
        --arch="$ARCH" \
        --variant=minbase \
        --include=systemd,systemd-sysv,dbus,locales,sudo,bash-completion \
        "$BASE_DISTRO" "$CHROOT_DIR" "$UBUNTU_MIRROR"
fi

# ── Step 2: Configure chroot ─────────────────────────
echo "[2/7] Configuring live system..."

# Set hostname
echo "valueos-live" > "$CHROOT_DIR/etc/hostname"

# Configure apt sources
cat > "$CHROOT_DIR/etc/apt/sources.list" << EOF
deb $UBUNTU_MIRROR $BASE_DISTRO main restricted universe multiverse
deb $UBUNTU_MIRROR $BASE_DISTRO-updates main restricted universe multiverse
deb $UBUNTU_MIRROR $BASE_DISTRO-security main restricted universe multiverse
EOF

# Live system defaults
cat > "$CHROOT_DIR/etc/resolv.conf" << EOF
nameserver 8.8.8.8
nameserver 8.8.4.4
EOF

# ── Step 3: Install kernel ───────────────────────────
if [[ -n "$KERNEL_DIR" && -d "$KERNEL_DIR" ]]; then
    echo "[3/7] Installing custom kernel..."
    cp "$KERNEL_DIR"/*.deb "$CHROOT_DIR/tmp/" 2>/dev/null || true
    chroot "$CHROOT_DIR" bash -c "dpkg -i /tmp/linux-*.deb 2>/dev/null || apt-get install -y linux-image-generic"
else
    echo "[3/7] Installing stock kernel (custom kernel not provided)..."
    chroot "$CHROOT_DIR" apt-get install -y linux-image-generic linux-headers-generic
fi

# ── Step 4: Install ValueOS ──────────────────────────
if [[ -n "$VALUEOS_DIR" && -d "$VALUEOS_DIR" ]]; then
    echo "[4/7] Installing ValueOS scheduler..."
    cp "$VALUEOS_DIR"/*.deb "$CHROOT_DIR/tmp/" 2>/dev/null || true
    chroot "$CHROOT_DIR" bash -c "dpkg -i /tmp/valueos-*.deb 2>/dev/null || true"
else
    echo "[4/7] Skipping ValueOS package (not provided)..."
fi

# ── Step 5: Install desktop and live packages ────────
echo "[5/7] Installing live system packages..."
chroot "$CHROOT_DIR" bash -c "
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y --no-install-recommends \
        linux-generic \
        casper \
        lupin-casper \
        discover \
        laptop-detect \
        os-prober \
        network-manager \
        resolvconf \
        net-tools \
        wireless-tools \
        wpagui \
        locales \
        grub-common \
        grub-efi-amd64 \
        grub-pc \
        shim-signed \
        sudo \
        vim-tiny \
        nano \
        curl \
        wget \
        htop \
        bpfcc-tools \
        python3 \
        2>/dev/null || apt-get install -y --no-install-recommends \
        casper \
        lupin-casper \
        discover \
        laptop-detect \
        os-prober \
        network-manager \
        net-tools \
        wireless-tools \
        wpagui \
        locales \
        grub-common \
        grub-efi-amd64 \
        grub-pc \
        sudo \
        vim-tiny \
        nano \
        curl \
        wget \
        htop \
        python3
"

# ── Step 5.5: Apply live system config ───────────────
echo "[5.5/7] Applying ValueOS live configuration..."
bash "$SCRIPT_DIR/setup-live-system.sh" "$CHROOT_DIR"

# ── Step 6: Build squashfs ───────────────────────────
echo "[6/7] Building squashfs filesystem..."
mkdir -p "$ISO_DIR"/{casper,boot/grub}
mksquashfs "$CHROOT_DIR" "$ISO_DIR/casper/filesystem.squashfs" \
    -comp xz -b 1M -Xbcj x86

# Copy kernel and initrd
VMLINUZ=$(ls "$CHROOT_DIR"/boot/vmlinuz-* 2>/dev/null | sort -V | tail -1)
INITRD=$(ls "$CHROOT_DIR"/boot/initrd.img-* 2>/dev/null | sort -V | tail -1)
if [[ -n "$VMLINUZ" ]]; then cp "$VMLINUZ" "$ISO_DIR/casper/vmlinuz"; fi
if [[ -n "$INITRD" ]]; then cp "$INITRD" "$ISO_DIR/casper/initrd"; fi

# Generate filesystem.manifest
chroot "$CHROOT_DIR" dpkg-query -W --showformat='${Package} ${Version}\n' \
    > "$ISO_DIR/casper/filesystem.manifest"

# ── Step 7: Create ISO ──────────────────────────────
echo "[7/7] Building ISO image..."

# GRUB config
cat > "$ISO_DIR/boot/grub/grub.cfg" << 'GRUBEOF'
set default=0
set timeout=10

menuentry "ValueOS Linux (Live)" {
    linux /casper/vmlinuz boot=casper quiet splash ---
    initrd /casper/initrd
}

menuentry "ValueOS Linux (Live - Safe Mode)" {
    linux /casper/vmlinuz boot=casper xforcevesa nomodeset ---
    initrd /casper/initrd
}

menuentry "ValueOS Linux (Live - Debug)" {
    linux /casper/vmlinuz boot=casper debug ---
    initrd /casper/initrd
}
GRUBEOF

# Create diskdefines
cat > "$ISO_DIR/README.diskdefines" << EOF
#define DISKNAME  ValueOS Linux $VERSION
#define TYPE  binary
#define TYPEbinary  1
#define ARCH  amd64
#define ARCHamd64  1
#define DISKNUM  1
#define DISKNUM1  1
#define TOTALNUM  0
#define TOTALNUM0  1
EOF

# Build the ISO
grub-mkstandalone \
    --format=x86_64-efi \
    --output="$ISO_DIR/boot/grub/efi.img" \
    --locales="" \
    --fonts="" \
    "boot/grub/grub.cfg=$ISO_DIR/boot/grub/grub.cfg"

# Create EFI boot image
EFI_IMG="$WORK_DIR/efi.img"
dd if=/dev/zero of="$EFI_IMG" bs=1M count=10
mkfs.vfat "$EFI_IMG"
mkdir -p "$WORK_DIR/efi_mount"
mount "$EFI_IMG" "$WORK_DIR/efi_mount"
mkdir -p "$WORK_DIR/efi_mount/EFI/BOOT"
cp "$ISO_DIR/boot/grub/efi.img" "$WORK_DIR/efi_mount/EFI/BOOT/BOOTx64.EFI"
umount "$WORK_DIR/efi_mount"

# Final ISO
xorriso -as mkisofs \
    -iso-level 3 \
    -full-iso9660-filenames \
    -volid "$ISO_LABEL" \
    -output "$OUTPUT" \
    -eltorito-alt-boot \
    -e boot/grub/efi.img \
    -no-emul-boot \
    -isohybrid-gpt-basdat \
    "$ISO_DIR"

# Generate checksums
cd "$(dirname "$OUTPUT")"
sha256sum "$(basename "$OUTPUT")" > "$(basename "$OUTPUT").sha256"

echo ""
echo "╔══════════════════════════════════════════════╗"
echo "║  ISO build complete!                         ║"
echo "║  Image: $OUTPUT"
echo "║  Size:  $(du -h "$OUTPUT" | cut -f1)"
echo "╚══════════════════════════════════════════════╝"
