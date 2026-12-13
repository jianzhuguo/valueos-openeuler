#!/bin/bash
# ──────────────────────────────────────────────────────
# ValueOS Linux - Live Build Hook
#
# Runs during ISO assembly to apply ValueOS-specific
# customizations to the live filesystem.
# ──────────────────────────────────────────────────────

set -e

# This hook runs inside the chroot during live-build

# Install ValueOS branding
if [ -d /usr/share/valueos ]; then
    # Set terminal colors
    echo 'PS1="\[\e[1;32m\]valueos\[\e[0m\]:\[\e[1;34m\]\w\[\e[0m\]$ "' >> /etc/skel/.bashrc

    # Add aliases
    cat >> /etc/skel/.bashrc << 'EOF'

# ValueOS aliases
alias vs='valueos score --pid'
alias vb='valueos benchmark'
alias vst='systemctl status valueos-scheduler'
alias vlog='journalctl -u valueos-scheduler -f'
EOF
fi

# Ensure BPF filesystem is mounted on boot
cat > /etc/systemd/system/sys-kernel-debug.mount << 'EOF'
[Unit]
Description=Debug File System

[Mount]
What=debugfs
Where=/sys/kernel/debug
Type=debugfs
Options=rw,relatime

[Install]
WantedBy=sysinit.target
EOF

# Create log directory with correct permissions
mkdir -p /var/log/valueos
chmod 0755 /var/log/valueos
