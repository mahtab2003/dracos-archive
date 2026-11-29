#!/bin/bash
# dracOS Phase 10 M1 — build Linux 6.18.65 kernel for i686 + stage bzImage.
# Mirrors build/phase1/build-kernel.sh (x86_64), with the i686 deltas:
#   - ARCH=i386, defconfig + the same dracOS tweaks (VIRTIO_*, serial
#     console, DEVTMPFS_MOUNT, BLK_DEV_INITRD, RD_GZIP, TMPFS, IKCONFIG).
#   - ALL work in O=$PWD/build/kernel-i686, from a FRESH EXTRACT of the
#     kernel tree at build/phase10/src/linux-6.18.65: the shared Phase 1
#     tree is dirty with x86_64 build state and the kernel refuses O=
#     builds from a non-clean tree ("please run 'make ARCH=i386
#     mrproper'") — mrproper would destroy the x86_64 .config/objects,
#     so the i686 tree is a separate pristine copy instead.
# Usage: build-kernel-i686.sh config   (defconfig + dracOS tweaks, foreground, light)
#        build-kernel-i686.sh build    (make -j2 bzImage + modules, meant for screen)
# Disk note: kernel O= dir grows to ~2-3 GB; modules_install is skipped if
# free space drops under 2 GB (logged, debt). Clean the O= dir after the
# artefacts are staged (Phase 10 design §2.7).
set -u
cd ~/dracos/build/phase10
SRC=$PWD/src/linux-6.18.65
ODIR=$PWD/build/kernel-i686
LOG=$PWD/kernel-i686.log
OUT=~/dracos/images/i686
ROOTFS=~/dracos/rootfs/i686
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=i686-linux-gnu-gcc-12 CXX=i686-linux-gnu-g++-12
export KBUILD_BUILD_TIMESTAMP="2026-11-29"

config() {
  [ -d "$SRC" ] || { echo "kernel source not extracted (run build-glibc-i686.sh prep first)"; exit 1; }
  mkdir -p "$ODIR"
  make -C "$SRC" ARCH=i386 O="$ODIR" defconfig >"$LOG.config" 2>&1 || { tail -20 "$LOG.config"; exit 1; }
  # dracOS tweaks, applied via scripts/config against the O= .config
  # (no hand-edited .config):
  "$SRC/scripts/config" --file "$ODIR/.config" --set-str LOCALVERSION "-dracos" \
    --enable VIRTIO_PCI --enable VIRTIO_BLK --enable VIRTIO_NET \
    --enable VIRTIO_CONSOLE --enable VIRTIO_MMIO \
    --enable SERIAL_8250_CONSOLE --enable DEVTMPFS --enable DEVTMPFS_MOUNT \
    --enable BLK_DEV_INITRD --enable BLK_DEV_RAM --enable RD_GZIP \
    --enable TMPFS --enable TMPFS_POSIX_ACL --enable IKCONFIG --enable IKCONFIG_PROC >>"$LOG.config" 2>&1
  # NOTE: DEBUG_KERNEL is NOT disabled — the defconfigs ship it =y
  # (i386 defconfig sets CONFIG_DEBUG_KERNEL=y directly), so
  # scripts/config --disable is silently re-enabled by olddefconfig.
  # The M1/M2 kernels shipped with DEBUG_KERNEL=y too. Report the
  # actual value instead:
  make -C "$SRC" ARCH=i386 O="$ODIR" olddefconfig >>"$LOG.config" 2>&1
  echo "config done:"
  grep -E "^(CONFIG_LOCALVERSION|CONFIG_VIRTIO_PCI|CONFIG_VIRTIO_BLK|CONFIG_VIRTIO_NET|CONFIG_VIRTIO_CONSOLE|CONFIG_SERIAL_8250_CONSOLE|CONFIG_BLK_DEV_INITRD|CONFIG_DEVTMPFS_MOUNT|CONFIG_RD_GZIP)=\"?" "$ODIR/.config"
  grep -E "^(CONFIG_DEBUG_KERNEL|# CONFIG_DEBUG_KERNEL)" "$ODIR/.config" || echo "DEBUG_KERNEL: (not present)"
}

buildit() {
  echo "=== kernel i686 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -C "$SRC" ARCH=i386 O="$ODIR" -j2 bzImage modules >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== kernel i686 make FAILED ===" | tee -a "$LOG"; exit 1; fi
  mkdir -p "$OUT"
  cp "$ODIR/arch/x86/boot/bzImage" "$OUT/bzImage-6.18.65-dracos"
  echo "bzImage: $(du -h "$OUT/bzImage-6.18.65-dracos" | cut -f1)  $(file "$OUT/bzImage-6.18.65-dracos" | cut -d: -f2-)"
  # Modules: stripped, into the rootfs staging area — only if disk allows.
  free_gb=$(df --output=avail -BG ~/dracos | tail -1 | tr -dc '0-9')
  if [ "${free_gb:-0}" -ge 2 ]; then
    mkdir -p "$ROOTFS"
    make -C "$SRC" ARCH=i386 O="$ODIR" INSTALL_MOD_PATH="$ROOTFS" INSTALL_MOD_STRIP=1 modules_install >"$LOG.modules" 2>&1
    echo "modules_install exit=$? (log: $LOG.modules), modules: $(find "$ROOTFS/lib/modules" -name '*.ko*' 2>/dev/null | wc -l)"
  else
    echo "SKIPPED modules_install: only ${free_gb}G free (<2G) — recorded as Phase 10 debt" | tee -a "$LOG"
  fi
  echo "=== kernel i686 make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  config) config ;;
  build)  buildit ;;
  *) echo "usage: $0 config|build"; exit 2 ;;
esac
