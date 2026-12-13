# ValueOS Linux - Build System
#
# Usage:
#   sudo make all          # Build everything
#   sudo make kernel       # Build kernel only
#   sudo make valueos      # Build ValueOS .deb only
#   sudo make iso          # Assemble ISO only
#   sudo make clean        # Clean build artifacts
#

SHELL := /bin/bash
.DEFAULT_GOAL := all

# ── Version ──────────────────────────────────────────
VALUEOS_VERSION := 0.1.0
KERNEL_VERSION  := 6.12.8
ISO_NAME        := valueos-linux-$(VALUEOS_VERSION)-amd64

# ── Directories ──────────────────────────────────────
BUILD_DIR       := $(CURDIR)/build
OUTPUT_DIR      := $(CURDIR)/output
KERNEL_DIR      := $(BUILD_DIR)/kernel
VALUEOS_DIR     := $(BUILD_DIR)/valueos
CHROOT_DIR      := $(BUILD_DIR)/chroot

# ── Targets ──────────────────────────────────────────

.PHONY: all kernel valueos iso clean check-root

all: kernel valueos iso
	@echo "============================================="
	@echo "  Build complete!"
	@echo "  ISO: $(OUTPUT_DIR)/$(ISO_NAME).iso"
	@echo "============================================="

check-root:
	@if [ "$$(id -u)" -ne 0 ]; then \
		echo "Error: This Makefile must be run as root (sudo make ...)"; \
		exit 1; \
	fi

# ── Build custom kernel with SCHED_EXT ───────────────
kernel: check-root
	@echo ">>> Building kernel $(KERNEL_VERSION) with SCHED_EXT..."
	@mkdir -p $(KERNEL_DIR)
	bash $(CURDIR)/scripts/build-kernel.sh \
		--version $(KERNEL_VERSION) \
		--output $(KERNEL_DIR) \
		--config $(CURDIR)/config/kernel/sched-ext.config

# ── Build ValueOS .deb packages ──────────────────────
valueos: check-root
	@echo ">>> Building ValueOS $(VALUEOS_VERSION) .deb packages..."
	@mkdir -p $(VALUEOS_DIR)
	bash $(CURDIR)/scripts/build-valueos.sh \
		--version $(VALUEOS_VERSION) \
		--source $(CURDIR)/.. \
		--output $(VALUEOS_DIR)

# ── Assemble live ISO ────────────────────────────────
iso: check-root
	@echo ">>> Assembling ISO image..."
	@mkdir -p $(OUTPUT_DIR)
	bash $(CURDIR)/scripts/build-iso.sh \
		--version $(VALUEOS_VERSION) \
		--kernel-dir $(KERNEL_DIR) \
		--valueos-dir $(VALUEOS_DIR) \
		--chroot-dir $(CHROOT_DIR) \
		--output $(OUTPUT_DIR)/$(ISO_NAME).iso

# ── Clean ────────────────────────────────────────────
clean:
	@echo ">>> Cleaning build artifacts..."
	rm -rf $(BUILD_DIR)
	@echo "Clean complete. Output preserved at $(OUTPUT_DIR)/"
