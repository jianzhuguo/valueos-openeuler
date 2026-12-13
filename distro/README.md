# ValueOS Linux

> A Ubuntu-based Linux distribution with value-aware scheduling as a first-class feature.

## What is this?

ValueOS Linux is a custom Linux distribution that ships with the ValueOS scheduler enabled by default. It provides:

- **Linux 6.12+ kernel** with SCHED_EXT support
- **ValueOS scheduler** running as a systemd service
- **valueos-cli** pre-installed for task evaluation and benchmarking
- **Tuned default parameters** for server and desktop workloads

## Build Requirements

- Ubuntu 22.04+ or Debian 12+ host
- 20GB+ free disk space
- Root access (for debootstrap/chroot)
- Internet connection

## Quick Build

```bash
# Install build dependencies
sudo apt install debootstrap squashfs-tools xorriso grub-efi-amd64-bin grub-pc-bin mtools

# Build everything (kernel + ValueOS + ISO)
sudo make all

# Or build individual components
sudo make kernel      # Build custom kernel with SCHED_EXT
sudo make valueos     # Build ValueOS .deb package
sudo make iso         # Assemble live ISO
```

The output ISO will be at `output/valueos-linux-0.1.0-amd64.iso`.

## Project Structure

```
distro/
├── Makefile                        # Top-level build orchestration
├── scripts/
│   ├── build-iso.sh                # ISO assembly (debootstrap + squashfs)
│   ├── build-kernel.sh             # Kernel build with SCHED_EXT config
│   ├── build-valueos.sh            # Build ValueOS .deb packages
│   └── setup-live-system.sh        # Live system configuration
├── packages/
│   └── valueos-scheduler/
│       └── debian/
│           ├── control             # Debian package metadata
│           ├── postinst            # Post-install script
│           ├── prerm               # Pre-remove script
│           └── valueos-scheduler.service  # systemd unit
├── config/
│   ├── kernel/
│   │   └── sched-ext.config        # Kernel config fragment for SCHED_EXT
│   ├── live/
│   │   └── config.conf             # Live system defaults
│   └── hooks/
│       └── 0100-valueos.sh         # Live build hook
└── output/                         # Build artifacts (gitignored)
```

## Customization

### Change base distribution

Edit `scripts/build-iso.sh` and change `BASE_DISTRO` and `UBUNTU_MIRROR`.

### Change kernel version

Edit `scripts/build-kernel.sh` and change `KERNEL_VERSION`.

### Change scheduling parameters

Edit `config/live/config.conf` for default ValueOS parameters.

## License

Apache License 2.0 — same as ValueOS.
