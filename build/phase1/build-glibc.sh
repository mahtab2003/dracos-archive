#!/bin/bash
# dracOS Phase 1 — build glibc 2.44 for x86_64 into ~/dracos/sysroot/x86_64.
# Order: kernel headers (from pinned linux-6.18.65) -> glibc configure -> make.
# Usage: build-glibc.sh prep   (extract + headers + configure, foreground)
#        build-glibc.sh make   (make -j2 + install, meant to run in screen)
set -u
cd ~/dracos/build/phase1
SRC=$PWD/src
SYSROOT=~/dracos/sysroot/x86_64
LOG=$PWD/glibc-x86_64.log
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
# glibc 2.44 requires GCC >= 12.1 (configure rejects host gcc 11.4);
# gcc-12 12.3.0 installed via apt on the VPS 2026-11-24.
export CC=gcc-12 CXX=g++-12

prep() {
  mkdir -p "$SRC" "$SYSROOT"
  [ -d "$SRC/linux-6.18.65" ] || tar -xf sources/linux-6.18.65.tar.xz -C "$SRC"
  [ -d "$SRC/glibc-2.44" ] || tar -xf sources/glibc-2.44.tar.xz -C "$SRC"
  # Kernel headers into the sysroot (no full kernel build needed for headers).
  ( cd "$SRC/linux-6.18.65" && make ARCH=x86_64 headers_install INSTALL_HDR_PATH="$SYSROOT/usr" >"$LOG.headers" 2>&1 )
  echo "headers installed: $(find "$SYSROOT/usr/include" -name '*.h' | wc -l) headers"
  rm -rf build/glibc-x86_64   # drop any stale config.cache from a failed run
  mkdir -p build/glibc-x86_64
  cd build/glibc-x86_64
  "$SRC/glibc-2.44/configure" \
    --prefix=/usr \
    --host=x86_64-linux-gnu \
    --build=x86_64-linux-gnu \
    --with-headers="$SYSROOT/usr/include" \
    --enable-kernel=6.18 \
    --disable-werror >"$LOG.configure" 2>&1
  echo "configure exit=$? (log: $LOG.configure)"
  tail -5 "$LOG.configure"
}

makeit() {
  cd build/glibc-x86_64
  echo "=== glibc make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -eq 0 ]; then
    make install DESTDIR="$SYSROOT" >"$LOG.install" 2>&1
    echo "install exit=$?" | tee -a "$LOG"
    # glibc 2.44 with --prefix=/usr installs runtime libs to $SYSROOT/lib64
    # (ld-linux + libc.so.6) and $SYSROOT/usr/lib64, NOT $SYSROOT/usr/lib.
    echo "sysroot libs: $(ls "$SYSROOT/lib64/libc.so.6" "$SYSROOT/lib64/ld-linux-x86-64.so.2" 2>/dev/null | wc -l)/2 present"
  fi
  echo "=== glibc make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  prep) prep ;;
  make) makeit ;;
  *) echo "usage: $0 prep|make"; exit 2 ;;
esac
