#!/bin/bash
# dracOS Phase 10 M3 — build Linux 6.18.65 kernel for armv7 + stage Image.
# Mirrors build/phase10/build-kernel-i686.sh (M1), with the armv7 deltas:
#   - ARCH=arm, defconfig + the same dracOS tweaks (VIRTIO_*,
#     DEVTMPFS_MOUNT, BLK_DEV_INITRD, RD_GZIP, TMPFS, IKCONFIG) plus
#     SERIAL_AMBA_PL011_CONSOLE — QEMU -M virt's serial is the PL011
#     (console=ttyAMA0), not the 8250.
#   - Output is arch/arm/boot/zImage (not bzImage).
#   - ALL work in O=$PWD/build/kernel-armv7, from the SAME fresh
#     extract of the kernel tree at build/phase10/src/linux-6.18.65
#     that M1 used: the tree was only ever built with O= dirs, so it
#     is still pristine (guarded below: no in-tree .config, no
#     in-tree zImage). The shared Phase 1 tree stays untouched.
#   - CROSS_COMPILE=arm-linux-gnueabihf- + CC=arm-linux-gnueabihf-gcc-12
#     on EVERY make line (load-bearing: without them `make prepare`
#     compiles scripts/mod/empty.o with the host gcc plus arm flags,
#     which it rejects — proven 2026-11-29, prepare exit=2; the plain
#     arm-linux-gnueabihf-gcc is gcc-11.4, so CC pins gcc-12).
# Usage: build-kernel-armv7.sh config   (defconfig + dracOS tweaks, foreground, light)
#        build-kernel-armv7.sh build    (make -j2 Image + modules, meant for screen)
# Disk note: kernel O= dir grows to ~2-3 GB; modules_install is skipped if
# free space drops under 2 GB (logged, debt). Clean the O= dir after the
# artefacts are staged (Phase 10 design §2.7).
set -u
cd ~/dracos/build/phase10 || exit 1
SRC=$PWD/src/linux-6.18.65
ODIR=$PWD/build/kernel-armv7
LOG=$PWD/kernel-armv7.log
OUT=~/dracos/images/armv7
ROOTFS=~/dracos/rootfs/armv7
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=arm-linux-gnueabihf-gcc-12 CXX=arm-linux-gnueabihf-g++-12
export KBUILD_BUILD_TIMESTAMP="2026-11-29"

config() {
  [ -d "$SRC" ] || { echo "kernel source not extracted (run build-glibc-armv7.sh prep first)"; exit 1; }
  # The tree must still be pristine: M1 built i686 only via O= dirs,
  # so an in-tree .config or Image here means something built in-tree.
  [ ! -f "$SRC/.config" ] || { echo "FATAL: kernel source tree has an in-tree .config — refusing (would mix arches)"; exit 1; }
  [ ! -f "$SRC/arch/arm/boot/zImage" ] || { echo "FATAL: kernel source tree has an in-tree zImage — refusing"; exit 1; }
  mkdir -p "$ODIR"
  make -C "$SRC" ARCH=arm CROSS_COMPILE=arm-linux-gnueabihf- CC=arm-linux-gnueabihf-gcc-12 O="$ODIR" defconfig >"$LOG.config" 2>&1 || { tail -20 "$LOG.config"; exit 1; }
  # dracOS tweaks, applied via scripts/config against the O= .config
  # (no hand-edited .config):
  "$SRC/scripts/config" --file "$ODIR/.config" --set-str LOCALVERSION "-dracos" \
    --enable VIRTIO_PCI --enable VIRTIO_BLK --enable VIRTIO_NET \
    --enable VIRTIO_CONSOLE --enable VIRTIO_MMIO \
    --enable SERIAL_8250_CONSOLE --enable SERIAL_AMBA_PL011 --enable SERIAL_AMBA_PL011_CONSOLE \
    --enable DEVTMPFS --enable DEVTMPFS_MOUNT \
    --enable BLK_DEV_INITRD --enable BLK_DEV_RAM --enable RD_GZIP \
    --enable TMPFS --enable TMPFS_POSIX_ACL --enable IKCONFIG --enable IKCONFIG_PROC \
    --enable NAMESPACES --enable UTS_NS --enable IPC_NS --enable PID_NS \
    --enable NET_NS --enable USER_NS --enable ZRAM >>"$LOG.config" 2>&1
  # NAMESPACES: multi_v7_defconfig leaves CONFIG_NAMESPACES unset, and
  # every namespace option (USER_NS, PID_NS, NET_NS, UTS_NS, IPC_NS,
  # CGROUP_NS) depends on it — so the 530e2c8 `--enable USER_NS` alone
  # was a silent no-op: olddefconfig dropped USER_NS, the built kernel
  # (16:37→21:52Z) shipped `# CONFIG_NAMESPACES is not set`, and
  # unshare(CLONE_NEWUSER) fails EINVAL in-guest, so dracbox cannot
  # start (armv7 boot runs 1+2: dracbox 0/3, 52/55). dracbox unshares
  # NEWNS|NEWUTS|NEWIPC|NEWUSER|NEWPID (+NEWNET with --net=none), so
  # those five sub-options are enabled. No CGROUP_NS: that symbol does
  # not exist in 6.18.65 (cgroup namespaces ride on NAMESPACES), and
  # dracbox never unshares NEWCGROUP — it appears only in the seccomp
  # allowlist mask. ZRAM: same gap —
  # zram.service failed (exit 1) in run 1 because the driver was
  # absent; the Phase 4 x86_64 kernel ships zram, so the armv7 kernel
  # must too (M2 aarch64 has the same latent gap — its O= tree was
  # deleted after staging, so it is unverified).
  # NOTE: DEBUG_KERNEL is NOT disabled — the defconfigs ship it =y
  # (arm64 defconfig sets it directly; multi_v7 sets EXPERT=y, which
  # selects DEBUG_KERNEL in init/Kconfig), so scripts/config --disable
  # is silently re-enabled by olddefconfig. The M1/M2 kernels shipped
  # with DEBUG_KERNEL=y too. Report the actual value instead:
  make -C "$SRC" ARCH=arm CROSS_COMPILE=arm-linux-gnueabihf- CC=arm-linux-gnueabihf-gcc-12 O="$ODIR" olddefconfig >>"$LOG.config" 2>&1
  # Hard check: a --enable that olddefconfig silently drops (dependency
  # not met, cf. DEBUG_KERNEL) already cost one 5h kernel build + two
  # boot runs — the config step must FAIL here, not ship a kernel
  # without the namespaces dracbox needs.
  for opt in NAMESPACES UTS_NS IPC_NS PID_NS NET_NS USER_NS ZRAM; do
    grep -q "^CONFIG_${opt}=y" "$ODIR/.config" || { echo "FATAL: CONFIG_${opt} did not stick (=y) after olddefconfig"; exit 1; }
  done
  echo "config done:"
  grep -E "^(CONFIG_LOCALVERSION|CONFIG_VIRTIO_PCI|CONFIG_VIRTIO_BLK|CONFIG_VIRTIO_NET|CONFIG_VIRTIO_CONSOLE|CONFIG_SERIAL_AMBA_PL011_CONSOLE|CONFIG_BLK_DEV_INITRD|CONFIG_DEVTMPFS_MOUNT|CONFIG_RD_GZIP)=\"?" "$ODIR/.config"
  grep -E "^(CONFIG_DEBUG_KERNEL|# CONFIG_DEBUG_KERNEL)" "$ODIR/.config" || echo "DEBUG_KERNEL: (not present)"
}

buildit() {
  echo "=== kernel armv7 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -C "$SRC" ARCH=arm CROSS_COMPILE=arm-linux-gnueabihf- CC=arm-linux-gnueabihf-gcc-12 O="$ODIR" -j2 zImage modules >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== kernel armv7 make FAILED ===" | tee -a "$LOG"; exit 1; fi
  mkdir -p "$OUT"
  cp "$ODIR/arch/arm/boot/zImage" "$OUT/zImage-6.18.65-dracos"
  echo "zImage: $(du -h "$OUT/zImage-6.18.65-dracos" | cut -f1)  $(file "$OUT/zImage-6.18.65-dracos" | cut -d: -f2-)"
  # Modules: stripped, into the rootfs staging area — only if disk allows.
  free_gb=$(df --output=avail -BG ~/dracos | tail -1 | tr -dc '0-9')
  if [ "${free_gb:-0}" -ge 2 ]; then
    mkdir -p "$ROOTFS"
    make -C "$SRC" ARCH=arm CROSS_COMPILE=arm-linux-gnueabihf- CC=arm-linux-gnueabihf-gcc-12 O="$ODIR" INSTALL_MOD_PATH="$ROOTFS" INSTALL_MOD_STRIP=1 modules_install >"$LOG.modules" 2>&1
    echo "modules_install exit=$? (log: $LOG.modules), modules: $(find "$ROOTFS/lib/modules" -name '*.ko*' 2>/dev/null | wc -l)"
  else
    echo "SKIPPED modules_install: only ${free_gb}G free (<2G) — recorded as Phase 10 debt" | tee -a "$LOG"
  fi
  echo "=== kernel armv7 make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  config) config ;;
  build)  buildit ;;
  *) echo "usage: $0 config|build"; exit 2 ;;
esac
