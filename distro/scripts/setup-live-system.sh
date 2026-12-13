#!/bin/bash
# ──────────────────────────────────────────────────────
# ValueOS Linux - Live System Setup
#
# Configures the chroot environment for the live ISO.
# Called by build-iso.sh after packages are installed.
#
# Usage:
#   sudo bash setup-live-system.sh /path/to/chroot
# ──────────────────────────────────────────────────────
set -euo pipefail

CHROOT_DIR="${1:?Usage: $0 <chroot-dir>}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DISTRO_DIR="$(dirname "$SCRIPT_DIR")"

echo "Configuring live system in $CHROOT_DIR..."

# ── Locale ───────────────────────────────────────────
chroot "$CHROOT_DIR" bash -c "
    locale-gen en_US.UTF-8 zh_CN.UTF-8 2>/dev/null || true
    update-locale LANG=en_US.UTF-8 2>/dev/null || true
"

# ── Network ──────────────────────────────────────────
cat > "$CHROOT_DIR/etc/hostname" << EOF
valueos-live
EOF

cat > "$CHROOT_DIR/etc/hosts" << EOF
127.0.0.1   localhost
127.0.1.1   valueos-live
::1         localhost ip6-localhost ip6-loopback
EOF

# ── ValueOS configuration ────────────────────────────
echo "Installing ValueOS default configuration..."
mkdir -p "$CHROOT_DIR/etc/valueos"
cp "$DISTRO_DIR/config/live/config.conf" "$CHROOT_DIR/etc/valueos/scheduler.conf"

# ── sysctl tuning ────────────────────────────────────
echo "Applying sysctl tuning..."
cat > "$CHROOT_DIR/etc/sysctl.d/99-valueos.conf" << 'EOF'
# ValueOS Linux - Kernel Parameters

# SCHED_EXT enabled
kernel.sched_ext_enabled = 1

# Performance tuning
kernel.sched_min_granularity_ns = 1000000
kernel.sched_wakeup_granularity_ns = 2000000
kernel.sched_latency_ns = 6000000

# Memory
vm.swappiness = 10
vm.dirty_ratio = 15
vm.dirty_background_ratio = 5

# Network
net.core.somaxconn = 1024
net.ipv4.tcp_fastopen = 3
EOF

# ── BPF permissions ──────────────────────────────────
echo "Configuring BPF permissions..."
cat > "$CHROOT_DIR/etc/sysctl.d/99-valueos-bpf.conf" << 'EOF'
# Allow unprivileged BPF programs (needed for eBPF data collection)
kernel.unprivileged_bpf_disabled = 0
kernel.bpf_jit_enable = 1
kernel.bpf_jit_harden = 1
EOF

# ── Systemd service enablement ──────────────────────
echo "Enabling ValueOS scheduler service..."
chroot "$CHROOT_DIR" bash -c "
    systemctl enable valueos-scheduler.service 2>/dev/null || true
"

# ── MOTD (Message of the Day) ────────────────────────
echo "Creating welcome message..."
cat > "$CHROOT_DIR/etc/motd" << 'EOF'

  ██╗   ██╗ █████╗ ██╗     ██╗   ██╗███████╗ ██████╗ ███████╗
  ██║   ██║██╔══██╗██║     ██║   ██║██╔════╝██╔═══██╗██╔════╝
  ██║   ██║███████║██║     ██║   ██║█████╗  ██║   ██║███████╗
  ╚██╗ ██╔╝██╔══██║██║     ██║   ██║██╔══╝  ██║   ██║╚════██║
   ╚████╔╝ ██║  ██║███████╗╚██████╔╝███████╗╚██████╔╝███████║
    ╚═══╝  ╚═╝  ╚═╝╚══════╝ ╚═════╝ ╚══════╝ ╚═════╝ ╚══════╝
                            Linux v0.1.0

  Welcome to ValueOS Linux - Value-Aware Scheduling

  Quick start:
    valueos score --pid <PID>        Evaluate a task's value
    valueos benchmark                Run benchmarks
    systemctl status valueos-scheduler   Check scheduler status
    journalctl -u valueos-scheduler      View scheduler logs

  Documentation: https://github.com/jianzhuguo/valueos

EOF

# ── Live user setup ──────────────────────────────────
echo "Creating live user..."
chroot "$CHROOT_DIR" bash -c "
    if ! id valueos-user >/dev/null 2>&1; then
        useradd -m -s /bin/bash -G sudo valueos-user
        echo 'valueos-user:valueos' | chpasswd
        echo 'valueos-user ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/valueos-user
    fi
"

echo "Live system configuration complete."
