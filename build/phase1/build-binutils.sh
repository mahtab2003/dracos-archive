#!/bin/bash
# dracOS Phase 1 — build binutils 2.45 (host tools) into ~/dracos/toolchain.
# Needed because glibc 2.44 configure rejects the host binutils 2.38
# ("GNU ld ... too old"). Installed under ~/dracos only — host /usr untouched.
# Usage: build-binutils.sh prep  (extract + configure, foreground)
#        build-binutils.sh make  (make -j2 + install, run in screen)
set -u
cd ~/dracos/build/phase1
SRC=$PWD/src
PREFIX=$HOME/dracos/toolchain
LOG=$PWD/binutils.log

prep() {
  mkdir -p "$SRC" "$PREFIX"
  [ -d "$SRC/binutils-2.45" ] || tar -xf sources/binutils-2.45.tar.xz -C "$SRC"
  mkdir -p build/binutils
  cd build/binutils
  "$SRC/binutils-2.45/configure" \
    --prefix="$PREFIX" \
    --disable-nls \
    --disable-werror >"$LOG.configure" 2>&1
  echo "configure exit=$? (log: $LOG.configure)"
  tail -3 "$LOG.configure"
}

makeit() {
  cd build/binutils
  echo "=== binutils make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -eq 0 ]; then
    make install >"$LOG.install" 2>&1
    echo "install exit=$?" | tee -a "$LOG"
    "$PREFIX/bin/ld" --version | head -1
  fi
  echo "=== binutils make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  prep) prep ;;
  make) makeit ;;
  *) echo "usage: $0 prep|make"; exit 2 ;;
esac
