#!/bin/bash
# dracOS Phase 10 M1 — build busybox 1.36.1 (static) for i686.
#
# Mirrors build/phase1/build-busybox.sh, with the i686 deltas:
#   - CROSS_COMPILE=i686-linux-gnu- + CC=i686-linux-gnu-gcc-12
#     (gcc-12-i686-linux-gnu 12.3.0, installed for M1; the gcc-11.4
#     cross package must NOT build this — keep the toolchain uniform
#     with the glibc/kernel builds).
#   - Fresh extract at build/phase10/src/busybox-1.36.1 — the Phase 1
#     tree (build/phase1/src/busybox-1.36.1) is the built x86_64 tree
#     and must never be mrproper'd or reconfigured.
#   - Installs with CONFIG_PREFIX to build/phase10/staging/busybox-i686
#     (NOT straight into a rootfs): build-rootfs-i686.sh copies
#     staging/bin/busybox over the x86_64 binary in its staging copy.
#     The applet symlinks already point at ../bin/busybox, so only
#     the binary itself needs replacing — build-rootfs-i686.sh
#     asserts the i686 build covers every staging busybox applet
#     (subset check: 25 i686 applets are drac-coreutils/dracsh/
#     iproute2 replacements in the staging, not busybox symlinks).
#
# Static linking, as in Phase 1: the boot test must not depend on
# the just-built glibc. A static i386 binary runs directly on the
# VPS host (IA32 emulation proven in the M1 sysroot-verify runs), so
# the script asserts it executes there.
#
# Usage: build-busybox-i686.sh build   (foreground; ~2-3 min with -j2)
set -u
cd ~/dracos/build/phase10 || exit 1
VER=1.36.1
SRC=$PWD/src/busybox-$VER
STAGING=$PWD/staging/busybox-i686
LOG=$PWD/busybox-i686.log
TARBALL=$PWD/../phase1/sources/busybox-$VER.tar.bz2

buildit() {
  [ -f "$TARBALL" ] || { echo "tarball missing ($TARBALL)"; exit 1; }
  which i686-linux-gnu-gcc-12 >/dev/null 2>&1 || { echo "i686-linux-gnu-gcc-12 missing (apt install gcc-12-i686-linux-gnu)"; exit 1; }
  mkdir -p src
  [ -d "$SRC" ] || tar -xf "$TARBALL" -C src
  cd "$SRC" || exit 1
  # A re-run must start from a clean config: a previous i686 build
  # leaves .config + objects behind, and `make defconfig` on a dirty
  # tree does not reset them (the Phase 1 tree lesson, mirrored).
  make CROSS_COMPILE=i686-linux-gnu- distclean >/dev/null 2>&1 || true
  make CROSS_COMPILE=i686-linux-gnu- CC=i686-linux-gnu-gcc-12 defconfig >"$LOG.config" 2>&1 || { tail -20 "$LOG.config"; exit 1; }
  # defconfig leaves CONFIG_STATIC off; flip it, then re-run oldconfig.
  sed -i 's/^# CONFIG_STATIC is not set/CONFIG_STATIC=y/' .config
  make CROSS_COMPILE=i686-linux-gnu- CC=i686-linux-gnu-gcc-12 oldconfig >"$LOG.config2" 2>&1
  grep -q '^CONFIG_STATIC=y' .config || { echo "STATIC did not stick in .config"; exit 1; }
  echo "static: yes"
  echo "=== busybox-i686 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make CROSS_COMPILE=i686-linux-gnu- CC=i686-linux-gnu-gcc-12 -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== busybox-i686 make FAILED ===" | tee -a "$LOG"; exit 1; fi
  echo "make warnings: $(grep -c 'warning:' "$LOG.make" || true)"
  rm -rf "$STAGING"
  mkdir -p "$STAGING"
  make CROSS_COMPILE=i686-linux-gnu- CC=i686-linux-gnu-gcc-12 CONFIG_PREFIX="$STAGING" install >"$LOG.install" 2>&1
  echo "install exit=$?"
  file "$STAGING/bin/busybox"
  file "$STAGING/bin/busybox" | grep -q "ELF 32-bit LSB.*Intel 80386" || { echo "FATAL: busybox is not 32-bit i386"; exit 1; }
  file "$STAGING/bin/busybox" | grep -q "statically linked" || { echo "FATAL: busybox is not static"; exit 1; }
  if "$STAGING/bin/busybox" echo BUSYBOX_I686_OK >/dev/null 2>&1; then echo "busybox runs on host: yes"; else echo "busybox host-run: FAILED"; exit 1; fi
  echo "applets installed: $(find "$STAGING/bin" "$STAGING/sbin" "$STAGING/usr/bin" "$STAGING/usr/sbin" -type l 2>/dev/null | wc -l) symlinks + $(ls "$STAGING/bin" | wc -l) bin entries"
  echo "busybox-i686: $(stat -c %s "$STAGING/bin/busybox") bytes" | tee -a "$LOG"
  echo "=== busybox-i686 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) buildit ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
