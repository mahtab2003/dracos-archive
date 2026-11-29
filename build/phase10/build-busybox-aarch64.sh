#!/bin/bash
# dracOS Phase 10 M2 — build busybox 1.36.1 (static) for aarch64.
#
# Mirrors build/phase10/build-busybox-i686.sh (M1), with the aarch64 deltas:
#   - ARCH=arm64, CROSS_COMPILE=aarch64-linux-gnu- +
#     CC=aarch64-linux-gnu-gcc-12 (gcc-12-aarch64-linux-gnu 12.3.0,
#     installed for M2; the gcc-11.4 cross package must NOT build
#     this — keep the toolchain uniform with the glibc/kernel builds).
#   - Fresh extract at build/phase10/src/busybox-1.36.1 — shared with
#     M1 (the tree was distclean'd + rebuilt for i686 and is clean
#     again after the M1 build; distclean runs first here too, so a
#     re-run always starts from a clean config).
#   - Installs with CONFIG_PREFIX to build/phase10/staging/busybox-aarch64
#     (NOT straight into a rootfs): build-rootfs-aarch64.sh copies
#     staging/bin/busybox over the x86_64 binary in its staging copy.
#     The applet symlinks already point at ../bin/busybox, so only
#     the binary itself needs replacing — build-rootfs-aarch64.sh
#     asserts the aarch64 build covers every staging busybox applet
#     (subset check: 25 aarch64 applets are drac-coreutils/dracsh/
#     iproute2 replacements in the staging, not busybox symlinks).
#
# Static linking, as in Phase 1: the boot test must not depend on
# the just-built glibc. A static aarch64 binary does NOT run directly
# on the x86_64 VPS host — the run assertion uses qemu-aarch64-static
# (present on the VPS; binfmt qemu-aarch64 is also registered, but the
# explicit qemu invocation keeps the check independent of host config).
#
# Usage: build-busybox-aarch64.sh build   (foreground; ~2-3 min with -j2)
set -u
cd ~/dracos/build/phase10 || exit 1
VER=1.36.1
SRC=$PWD/src/busybox-$VER
STAGING=$PWD/staging/busybox-aarch64
LOG=$PWD/busybox-aarch64.log
TARBALL=$PWD/../phase1/sources/busybox-$VER.tar.bz2

buildit() {
  [ -f "$TARBALL" ] || { echo "tarball missing ($TARBALL)"; exit 1; }
  which aarch64-linux-gnu-gcc-12 >/dev/null 2>&1 || { echo "aarch64-linux-gnu-gcc-12 missing (apt install gcc-12-aarch64-linux-gnu)"; exit 1; }
  which qemu-aarch64-static >/dev/null 2>&1 || { echo "qemu-aarch64-static missing"; exit 1; }
  mkdir -p src
  [ -d "$SRC" ] || tar -xf "$TARBALL" -C src
  cd "$SRC" || exit 1
  # A re-run must start from a clean config: a previous aarch64 build
  # leaves .config + objects behind, and `make defconfig` on a dirty
  # tree does not reset them (the Phase 1 tree lesson, mirrored).
  make ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- distclean >/dev/null 2>&1 || true
  make ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 defconfig >"$LOG.config" 2>&1 || { tail -20 "$LOG.config"; exit 1; }
  # defconfig leaves CONFIG_STATIC off; flip it, then re-run oldconfig.
  sed -i 's/^# CONFIG_STATIC is not set/CONFIG_STATIC=y/' .config
  make ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 oldconfig >"$LOG.config2" 2>&1
  grep -q '^CONFIG_STATIC=y' .config || { echo "STATIC did not stick in .config"; exit 1; }
  echo "static: yes"
  echo "=== busybox-aarch64 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== busybox-aarch64 make FAILED ===" | tee -a "$LOG"; exit 1; fi
  echo "make warnings: $(grep -c 'warning:' "$LOG.make" || true)"
  rm -rf "$STAGING"
  mkdir -p "$STAGING"
  make ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 CONFIG_PREFIX="$STAGING" install >"$LOG.install" 2>&1
  echo "install exit=$?"
  file "$STAGING/bin/busybox"
  file "$STAGING/bin/busybox" | grep -q "ELF 64-bit LSB.*aarch64" || { echo "FATAL: busybox is not 64-bit aarch64"; exit 1; }
  file "$STAGING/bin/busybox" | grep -q "statically linked" || { echo "FATAL: busybox is not static"; exit 1; }
  if qemu-aarch64-static "$STAGING/bin/busybox" echo BUSYBOX_AARCH64_OK >/dev/null 2>&1; then echo "busybox runs under qemu-aarch64-static: yes"; else echo "busybox qemu run: FAILED"; exit 1; fi
  echo "applets installed: $(find "$STAGING/bin" "$STAGING/sbin" "$STAGING/usr/bin" "$STAGING/usr/sbin" -type l 2>/dev/null | wc -l) symlinks + $(ls "$STAGING/bin" | wc -l) bin entries"
  echo "busybox-aarch64: $(stat -c %s "$STAGING/bin/busybox") bytes" | tee -a "$LOG"
  echo "=== busybox-aarch64 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) buildit ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
