#!/bin/bash
# dracOS Phase 10 M1 — build cross binutils 2.45 for i686-linux-gnu into
# ~/dracos/toolchain (alongside the Phase 1 x86_64 tools).
# Needed because glibc 2.44 configure rejects the Ubuntu cross ld 2.38
# ("2.38, bad") and SFrame needs binutils >= 2.45. Mirrors
# build/phase1/build-binutils.sh (host tools), with --target=i686-linux-gnu.
# Installed under ~/dracos only — host /usr untouched.
# Usage: build-binutils-i686.sh prep  (extract + configure, foreground)
#        build-binutils-i686.sh make  (make -j2 + install, run in screen)
set -u
cd ~/dracos/build/phase10
SRC=$PWD/src
PREFIX=$HOME/dracos/toolchain
LOG=$PWD/binutils-i686.log
PHASE1=~/dracos/build/phase1

prep() {
  mkdir -p "$SRC" "$PREFIX"
  [ -d "$SRC/binutils-2.45" ] || tar -xf "$PHASE1/sources/binutils-2.45.tar.xz" -C "$SRC"
  rm -rf build/binutils-i686   # drop any stale config.cache from a failed run
  mkdir -p build/binutils-i686
  cd build/binutils-i686
  "$SRC/binutils-2.45/configure" \
    --prefix="$PREFIX" \
    --target=i686-linux-gnu \
    --disable-nls \
    --disable-werror >"$LOG.configure" 2>&1
  echo "configure exit=$? (log: $LOG.configure)"
  tail -3 "$LOG.configure"
}

makeit() {
  cd build/binutils-i686
  echo "=== binutils i686 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -eq 0 ]; then
    make install >"$LOG.install" 2>&1
    echo "install exit=$?" | tee -a "$LOG"
    "$PREFIX/bin/i686-linux-gnu-ld" --version | head -1
    "$PREFIX/bin/i686-linux-gnu-as" --version | head -1
  fi
  echo "=== binutils i686 make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  prep) prep ;;
  make) makeit ;;
  *) echo "usage: $0 prep|make"; exit 2 ;;
esac
