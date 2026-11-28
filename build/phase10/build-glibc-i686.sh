#!/bin/bash
# dracOS Phase 10 M1 — build glibc 2.44 for i686 into ~/dracos/sysroot/i686.
# Mirrors build/phase1/build-glibc.sh (x86_64), with the i686 deltas:
#   - kernel headers: ARCH=i386, via a separate O= output dir so the
#     shared source tree (x86_64 .config + objects) is never disturbed.
#   - glibc: --host=i686-linux-gnu, CC=i686-linux-gnu-gcc-12 (gcc-12
#     cross, installed 2026-11-29; glibc 2.44 requires GCC >= 12.1 and
#     the gcc-11.4 cross cannot build it).
#   - build dir build/glibc-i686 under build/phase10 (never the phase1 dir).
# Usage: build-glibc-i686.sh prep   (extract + headers + configure, foreground)
#        build-glibc-i686.sh make   (make -j2 + install, meant to run in screen)
set -u
cd ~/dracos/build/phase10
SRC=$PWD/src
SYSROOT=~/dracos/sysroot/i686
LOG=$PWD/glibc-i686.log
PHASE1=~/dracos/build/phase1
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=i686-linux-gnu-gcc-12 CXX=i686-linux-gnu-g++-12

prep() {
  mkdir -p "$SRC" "$SYSROOT"
  [ -d "$SRC/glibc-2.44" ] || tar -xf "$PHASE1/sources/glibc-2.44.tar.xz" -C "$SRC"
  # Kernel headers for i386 into the sysroot, from the FRESH i686 tree
  # (build/phase10/src/linux-6.18.65) with O=build/kernel-i686 — the
  # same O= dir the i686 kernel config/build uses. NEVER the shared
  # Phase 1 tree: it is dirty with x86_64 build state, and an O=
  # headers_install against an unprepared tree silently drops the
  # generated uapi asm wrappers (asm/errno.h, asm/socket.h, ... — 14
  # files), which then fails glibc's build in csu with
  # "asm/errno.h: No such file or directory". `make prepare` in the
  # O= dir generates those wrappers first (from the i386 .config,
  # which build-kernel-i686.sh config creates; run it if absent).
  ODIR=$PWD/build/kernel-i686
  [ -f "$ODIR/.config" ] || ./build-kernel-i686.sh config
  ( cd "$SRC/linux-6.18.65" && make ARCH=i386 O="$ODIR" prepare >"$LOG.prepare" 2>&1 )
  echo "prepare exit=$? (log: $LOG.prepare)"
  [ -f "$ODIR/arch/x86/include/generated/uapi/asm/errno.h" ] || { echo "FATAL: prepare did not generate uapi asm wrappers"; exit 1; }
  ( cd "$SRC/linux-6.18.65" && make ARCH=i386 O="$ODIR" headers_install INSTALL_HDR_PATH="$SYSROOT/usr" >"$LOG.headers" 2>&1 )
  echo "headers installed: $(find "$SYSROOT/usr/include" -name '*.h' | wc -l) headers"
  [ -f "$SYSROOT/usr/include/asm/errno.h" ] || { echo "FATAL: sysroot lacks asm/errno.h after headers_install"; exit 1; }
  rm -rf build/glibc-i686   # drop any stale config.cache from a failed run
  mkdir -p build/glibc-i686
  cd build/glibc-i686
  # LD is set explicitly: configure otherwise takes the ld path from
  # `i686-linux-gnu-gcc-12 -print-prog-name=ld`, which is the Ubuntu
  # cross ld 2.38 ("2.38, bad" — glibc 2.44 needs >= 2.45 for SFrame).
  # PATH has ~/dracos/toolchain/bin first, so this resolves to the
  # Phase 10 cross binutils 2.45. The same PATH-first order makes
  # gcc's collect2 use the 2.45 ld/as at make time.
  # CET is x86_64/x32 only — glibc 2.44 configure enables it by default
  # on x86 when the compiler supports it, then errors on i386
  # ("CET is only supported on x86_64 or x32"). i686 has no CET.
  LD=i686-linux-gnu-ld \
  "$SRC/glibc-2.44/configure" \
    --prefix=/usr \
    --host=i686-linux-gnu \
    --build=x86_64-linux-gnu \
    --with-headers="$SYSROOT/usr/include" \
    --enable-kernel=6.18 \
    --disable-cet \
    --disable-werror >"$LOG.configure" 2>&1
  echo "configure exit=$? (log: $LOG.configure)"
  tail -5 "$LOG.configure"
}

makeit() {
  cd build/glibc-i686
  echo "=== glibc i686 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -eq 0 ]; then
    make install DESTDIR="$SYSROOT" >"$LOG.install" 2>&1
    echo "install exit=$?" | tee -a "$LOG"
    # i686 glibc installs the loader to $SYSROOT/lib (not lib64).
    echo "sysroot libs: $(ls "$SYSROOT/lib/libc.so.6" "$SYSROOT/lib/ld-linux.so.2" 2>/dev/null | wc -l)/2 present"
  fi
  echo "=== glibc i686 make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  prep) prep ;;
  make) makeit ;;
  *) echo "usage: $0 prep|make"; exit 2 ;;
esac
