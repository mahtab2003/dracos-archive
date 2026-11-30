#!/bin/bash
# dracOS Phase 10 M2 — build Linux 6.18.65 kernel for aarch64 + stage Image.
# Mirrors build/phase10/build-kernel-i686.sh (M1), with the aarch64 deltas:
#   - ARCH=arm64, defconfig + the same dracOS tweaks (VIRTIO_*,
#     DEVTMPFS_MOUNT, BLK_DEV_INITRD, RD_GZIP, TMPFS, IKCONFIG) plus
#     SERIAL_AMBA_PL011_CONSOLE — QEMU -M virt's serial is the PL011
#     (console=ttyAMA0), not the 8250.
#   - Output is arch/arm64/boot/Image (not bzImage).
#   - ALL work in O=$PWD/build/kernel-aarch64, from the SAME fresh
#     extract of the kernel tree at build/phase10/src/linux-6.18.65
#     that M1 used: the tree was only ever built with O= dirs, so it
#     is still pristine (guarded below: no in-tree .config, no
#     in-tree Image). The shared Phase 1 tree stays untouched.
#   - CROSS_COMPILE=aarch64-linux-gnu- + CC=aarch64-linux-gnu-gcc-12
#     on EVERY make line (load-bearing: without them `make prepare`
#     compiles scripts/mod/empty.o with the host gcc plus arm64 flags,
#     which it rejects — proven 2026-11-29, prepare exit=2; the plain
#     aarch64-linux-gnu-gcc is gcc-11.4, so CC pins gcc-12).
# Usage: build-kernel-aarch64.sh config   (defconfig + dracOS tweaks, foreground, light)
#        build-kernel-aarch64.sh build    (make -j2 Image + modules, meant for screen)
# Disk note: kernel O= dir grows to ~2-3 GB; modules_install is skipped if
# free space drops under 2 GB (logged, debt). Clean the O= dir after the
# artefacts are staged (Phase 10 design §2.7).
set -u
cd ~/dracos/build/phase10 || exit 1
SRC=$PWD/src/linux-6.18.65
ODIR=$PWD/build/kernel-aarch64
LOG=$PWD/kernel-aarch64.log
OUT=~/dracos/images/aarch64
ROOTFS=~/dracos/rootfs/aarch64
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=aarch64-linux-gnu-gcc-12 CXX=aarch64-linux-gnu-g++-12
export KBUILD_BUILD_TIMESTAMP="2026-11-29"

config() {
  [ -d "$SRC" ] || { echo "kernel source not extracted (run build-glibc-aarch64.sh prep first)"; exit 1; }
  # The tree must still be pristine: M1 built i686 only via O= dirs,
  # so an in-tree .config or Image here means something built in-tree.
  [ ! -f "$SRC/.config" ] || { echo "FATAL: kernel source tree has an in-tree .config — refusing (would mix arches)"; exit 1; }
  [ ! -f "$SRC/arch/arm64/boot/Image" ] || { echo "FATAL: kernel source tree has an in-tree Image — refusing"; exit 1; }
  mkdir -p "$ODIR"
  make -C "$SRC" ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 O="$ODIR" defconfig >"$LOG.config" 2>&1 || { tail -20 "$LOG.config"; exit 1; }
  # dracOS tweaks, applied via scripts/config against the O= .config
  # (no hand-edited .config):
  "$SRC/scripts/config" --file "$ODIR/.config" --set-str LOCALVERSION "-dracos" \
    --enable VIRTIO_PCI --enable VIRTIO_BLK --enable VIRTIO_NET \
    --enable VIRTIO_CONSOLE --enable VIRTIO_MMIO \
    --enable SERIAL_8250_CONSOLE --enable SERIAL_AMBA_PL011 --enable SERIAL_AMBA_PL011_CONSOLE \
    --enable DEVTMPFS --enable DEVTMPFS_MOUNT \
    --enable BLK_DEV_INITRD --enable BLK_DEV_RAM --enable RD_GZIP \
    --enable TMPFS --enable TMPFS_POSIX_ACL --enable IKCONFIG --enable IKCONFIG_PROC \
    --enable ZRAM --enable ZRAM_BACKEND_LZO --enable ZRAM_BACKEND_FORCE_LZO >>"$LOG.config" 2>&1
  # NOTE: DEBUG_KERNEL is NOT disabled — the defconfigs ship it =y
  # (arm64 defconfig sets it directly; multi_v7 sets EXPERT=y, which
  # selects DEBUG_KERNEL in init/Kconfig), so scripts/config --disable
  # is silently re-enabled by olddefconfig. The M1/M2 kernels shipped
  # with DEBUG_KERNEL=y too. Report the actual value instead:
  make -C "$SRC" ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 O="$ODIR" olddefconfig >>"$LOG.config" 2>&1
  # Hard check (M4: the arm64 defconfig ships ZRAM unset, and a silent
  # --enable no-op here would ship another zram-less kernel — the same
  # failure class as the armv7 NAMESPACES no-op in M3, which the
  # seven-option check there caught on first run):
  for opt in CONFIG_ZRAM CONFIG_ZRAM_BACKEND_LZO CONFIG_ZRAM_BACKEND_FORCE_LZO; do
    grep -q "^${opt}=y" "$ODIR/.config" || { echo "FATAL: $opt did not stick after olddefconfig"; exit 1; }
  done
  echo "zram config check: OK (ZRAM + LZO + FORCE_LZO =y)"
  echo "config done:"
  grep -E "^(CONFIG_LOCALVERSION|CONFIG_VIRTIO_PCI|CONFIG_VIRTIO_BLK|CONFIG_VIRTIO_NET|CONFIG_VIRTIO_CONSOLE|CONFIG_SERIAL_AMBA_PL011_CONSOLE|CONFIG_BLK_DEV_INITRD|CONFIG_DEVTMPFS_MOUNT|CONFIG_RD_GZIP|CONFIG_ZRAM|CONFIG_ZRAM_BACKEND_LZO|CONFIG_ZRAM_BACKEND_FORCE_LZO)=\"?" "$ODIR/.config"
  grep -E "^(CONFIG_DEBUG_KERNEL|# CONFIG_DEBUG_KERNEL)" "$ODIR/.config" || echo "DEBUG_KERNEL: (not present)"
}

buildit() {
  echo "=== kernel aarch64 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -C "$SRC" ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 O="$ODIR" -j2 Image modules >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== kernel aarch64 make FAILED ===" | tee -a "$LOG"; exit 1; fi
  mkdir -p "$OUT"
  cp "$ODIR/arch/arm64/boot/Image" "$OUT/Image-6.18.65-dracos"
  echo "Image: $(du -h "$OUT/Image-6.18.65-dracos" | cut -f1)  $(file "$OUT/Image-6.18.65-dracos" | cut -d: -f2-)"
  # Modules: stripped, into the rootfs staging area — only if disk allows.
  free_gb=$(df --output=avail -BG ~/dracos | tail -1 | tr -dc '0-9')
  if [ "${free_gb:-0}" -ge 2 ]; then
    mkdir -p "$ROOTFS"
    make -C "$SRC" ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 O="$ODIR" INSTALL_MOD_PATH="$ROOTFS" INSTALL_MOD_STRIP=1 modules_install >"$LOG.modules" 2>&1
    echo "modules_install exit=$? (log: $LOG.modules), modules: $(find "$ROOTFS/lib/modules" -name '*.ko*' 2>/dev/null | wc -l)"
  else
    echo "SKIPPED modules_install: only ${free_gb}G free (<2G) — recorded as Phase 10 debt" | tee -a "$LOG"
  fi
  echo "=== kernel aarch64 make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  config) config ;;
  build)  buildit ;;
  *) echo "usage: $0 config|build"; exit 2 ;;
esac
