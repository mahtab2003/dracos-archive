#!/bin/bash
# dracOS Phase 1 — build Linux 6.18.65 kernel for x86_64 + stage bzImage.
# The kernel source tree is shared with the headers step (build-glibc.sh prep
# already extracted it); config/build run in the same tree.
# Usage: build-kernel.sh config   (defconfig + dracOS tweaks, foreground, light)
#        build-kernel.sh build    (make -j2 bzImage + modules, meant for screen)
# Disk note: VPS has ~6 GB free; kernel build dir grows to ~2-3 GB, so
# modules_install is skipped if free space drops under 2 GB (logged, debt).
set -u
cd ~/dracos/build/phase1
SRC=$PWD/src/linux-6.18.65
LOG=$PWD/kernel-x86_64.log
OUT=~/dracos/images/x86_64
ROOTFS=~/dracos/rootfs/x86_64
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=gcc-12 CXX=g++-12
export KBUILD_BUILD_TIMESTAMP="2026-11-24"

config() {
  [ -d "$SRC" ] || { echo "kernel source not extracted (run fetch-sources.sh / build-glibc.sh prep)"; exit 1; }
  cd "$SRC"
  make ARCH=x86_64 defconfig >"$LOG.config" 2>&1 || { tail -20 "$LOG.config"; exit 1; }
  # dracOS tweaks, applied via scripts/config (no hand-edited .config):
  ./scripts/config --set-str LOCALVERSION "-dracos" \
    --enable VIRTIO_PCI --enable VIRTIO_BLK --enable VIRTIO_NET \
    --enable VIRTIO_CONSOLE --enable VIRTIO_MMIO \
    --enable SERIAL_8250_CONSOLE --enable DEVTMPFS --enable DEVTMPFS_MOUNT \
    --enable BLK_DEV_INITRD --enable BLK_DEV_RAM --enable RD_GZIP \
    --enable TMPFS --enable TMPFS_POSIX_ACL --enable IKCONFIG --enable IKCONFIG_PROC \
    --disable DEBUG_KERNEL >>"$LOG.config" 2>&1
  # NOTE: --set-str (not --set-val) is required for string options; --set-val
  # silently leaves LOCALVERSION empty. Disabling DEBUG_KERNEL drops the whole
  # DEBUG_INFO subtree from .config, so no DEBUG_INFO_* symbols are expected.
  make ARCH=x86_64 olddefconfig >>"$LOG.config" 2>&1
  echo "config done:"
  grep -E "^(CONFIG_LOCALVERSION|CONFIG_VIRTIO_PCI|CONFIG_VIRTIO_BLK|CONFIG_VIRTIO_NET|CONFIG_VIRTIO_CONSOLE|CONFIG_SERIAL_8250_CONSOLE|CONFIG_BLK_DEV_INITRD|CONFIG_DEVTMPFS_MOUNT|CONFIG_RD_GZIP)=" .config
  grep -q "^# CONFIG_DEBUG_KERNEL is not set" .config && echo "DEBUG_KERNEL: off (no debug info)"
}

buildit() {
  cd "$SRC"
  echo "=== kernel make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make ARCH=x86_64 -j2 bzImage modules >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== kernel make FAILED ===" | tee -a "$LOG"; exit 1; fi
  mkdir -p "$OUT"
  cp arch/x86/boot/bzImage "$OUT/bzImage-6.18.65-dracos"
  echo "bzImage: $(du -h "$OUT/bzImage-6.18.65-dracos" | cut -f1)  $(file "$OUT/bzImage-6.18.65-dracos" | cut -d: -f2-)"
  # Modules: stripped, into the rootfs staging area — only if disk allows.
  free_gb=$(df --output=avail -BG ~/dracos | tail -1 | tr -dc '0-9')
  if [ "${free_gb:-0}" -ge 2 ]; then
    mkdir -p "$ROOTFS"
    make ARCH=x86_64 INSTALL_MOD_PATH="$ROOTFS" INSTALL_MOD_STRIP=1 modules_install >"$LOG.modules" 2>&1
    echo "modules_install exit=$? (log: $LOG.modules), modules: $(find "$ROOTFS/lib/modules" -name '*.ko*' 2>/dev/null | wc -l)"
  else
    echo "SKIPPED modules_install: only ${free_gb}G free (<2G) — recorded as Phase 1 debt" | tee -a "$LOG"
  fi
  echo "=== kernel make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  config) config ;;
  build)  buildit ;;
  *) echo "usage: $0 config|build"; exit 2 ;;
esac
