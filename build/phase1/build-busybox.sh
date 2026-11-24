#!/bin/bash
# dracOS Phase 1 — build busybox 1.36.1 (static) for the Phase 1 QEMU boot-to-shell test.
# Busybox is the interim shell only; Phase 2/3 replace it with dracinit/dracsh.
# Static linking: the boot test must not depend on the just-built glibc, so the
# shell works even if the glibc install has a fault; glibc is verified separately
# (build-glibc.sh install check + a hello-world linked against the new sysroot).
# Usage: build-busybox.sh build   (foreground; ~2-3 min with -j2)
set -u
cd ~/dracos/build/phase1
VER=1.36.1
SRC=$PWD/src/busybox-$VER
ROOTFS=~/dracos/rootfs/x86_64
LOG=$PWD/busybox-x86_64.log
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=gcc-12 CXX=g++-12

buildit() {
  [ -f "sources/busybox-$VER.tar.bz2" ] || { echo "tarball missing (run fetch-busybox.sh)"; exit 1; }
  [ -d "$SRC" ] || tar -xf "sources/busybox-$VER.tar.bz2" -C src
  cd "$SRC"
  make defconfig >"$LOG.config" 2>&1 || { tail -20 "$LOG.config"; exit 1; }
  # defconfig leaves CONFIG_STATIC off; flip it, then re-run oldconfig.
  sed -i 's/^# CONFIG_STATIC is not set/CONFIG_STATIC=y/' .config
  make oldconfig >"$LOG.config2" 2>&1
  grep -q '^CONFIG_STATIC=y' .config || { echo "STATIC did not stick in .config"; exit 1; }
  echo "static: yes"
  echo "=== busybox make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== busybox make FAILED ===" | tee -a "$LOG"; exit 1; fi
  echo "make warnings: $(grep -c 'warning:' "$LOG.make" || true)"
  mkdir -p "$ROOTFS"
  make CONFIG_PREFIX="$ROOTFS" install >"$LOG.install" 2>&1
  echo "install exit=$?"
  file "$ROOTFS/bin/busybox"
  if "$ROOTFS/bin/busybox" >/dev/null 2>&1; then echo "busybox runs on host: yes"; else echo "busybox host-run: FAILED"; exit 1; fi
  echo "applets installed: $(find "$ROOTFS/bin" "$ROOTFS/sbin" "$ROOTFS/usr/bin" "$ROOTFS/usr/sbin" -type l 2>/dev/null | wc -l) symlinks + $(ls "$ROOTFS/bin" | wc -l) bin entries"
  echo "=== busybox build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) buildit ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
