#!/bin/bash
# dracOS Phase 10 M2 — build glibc 2.44 for aarch64 into ~/dracos/sysroot/aarch64.
# Mirrors build/phase10/build-glibc-i686.sh (M1), with the aarch64 deltas:
#   - kernel headers: ARCH=arm64, via a separate O= output dir so the
#     shared source tree (x86_64 .config + objects) is never disturbed.
#     The fresh tree at build/phase10/src/linux-6.18.65 (extracted for
#     M1) is reused — it was only ever built with O= dirs, so it is
#     still pristine; the arm64 prepare step runs against the same
#     O= dir the aarch64 kernel config/build uses
#     (build/kernel-aarch64). The M1 finding applies here too: the
#     generated uapi asm wrappers (asm/errno.h, ...) come from
#     `make prepare` in the O= dir, and the script asserts they exist.
#   - glibc: --host=aarch64-linux-gnu, CC=aarch64-linux-gnu-gcc-12
#     (gcc-12 cross, installed 2026-11-29; glibc 2.44 requires GCC
#     >= 12.1 and the gcc-11.4 cross cannot build it). NO --disable-cet:
#     CET is x86-only (the M1 flag does not apply on arm64).
#   - build dir build/glibc-aarch64 under build/phase10 (never the phase1 dir).
#   - libdir: glibc's aarch64 libdir is NOT assumed (design §2.3 claims
#     lib64/, but the installed layout is what counts) — the make step
#     reports which of lib/ or lib64/ holds libc.so.6 and the loader,
#     and the downstream scripts (sysroot/zstd/rootfs) detect it.
# Usage: build-glibc-aarch64.sh prep   (extract + headers + configure, foreground)
#        build-glibc-aarch64.sh make   (make -j2 + install, meant to run in screen)
set -u
cd ~/dracos/build/phase10 || exit 1
SRC=$PWD/src
SYSROOT=~/dracos/sysroot/aarch64
LOG=$PWD/glibc-aarch64.log
PHASE1=~/dracos/build/phase1
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=aarch64-linux-gnu-gcc-12 CXX=aarch64-linux-gnu-g++-12

prep() {
  mkdir -p "$SRC" "$SYSROOT"
  [ -d "$SRC/glibc-2.44" ] || tar -xf "$PHASE1/sources/glibc-2.44.tar.xz" -C "$SRC"
  # Kernel headers for arm64 into the sysroot, from the FRESH tree
  # (build/phase10/src/linux-6.18.65) with O=build/kernel-aarch64 —
  # the same O= dir the aarch64 kernel config/build uses. NEVER the
  # shared Phase 1 tree: it is dirty with x86_64 build state, and an
  # O= headers_install against an unprepared tree silently drops the
  # generated uapi asm wrappers (asm/errno.h, asm/socket.h, ...),
  # which then fails glibc's build in csu (the M1 lesson, proven on
  # i686). `make prepare` in the O= dir generates those wrappers
  # first (from the arm64 .config, which build-kernel-aarch64.sh
  # config creates; run it if absent).
  ODIR=$PWD/build/kernel-aarch64
  [ -f "$ODIR/.config" ] || ./build-kernel-aarch64.sh config
  # CROSS_COMPILE + CC are load-bearing here: without them `make prepare`
  # compiles scripts/mod/empty.o with the HOST gcc plus arm64 flags
  # (-mlittle-endian, -msign-return-address=non-leaf), which it rejects
  # (proven 2026-11-29: prepare exit=2; the uapi wrappers were still
  # generated, so glibc prep survived, but the kernel build would fail
  # outright). The plain aarch64-linux-gnu-gcc is gcc-11.4 — CC pins
  # gcc-12, matching the glibc/busybox scripts.
  ( cd "$SRC/linux-6.18.65" && make ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12 O="$ODIR" prepare >"$LOG.prepare" 2>&1 )
  echo "prepare exit=$? (log: $LOG.prepare)"
  [ -f "$ODIR/arch/arm64/include/generated/uapi/asm/errno.h" ] || { echo "FATAL: prepare did not generate uapi asm wrappers"; exit 1; }
  ( cd "$SRC/linux-6.18.65" && make ARCH=arm64 O="$ODIR" headers_install INSTALL_HDR_PATH="$SYSROOT/usr" >"$LOG.headers" 2>&1 )
  echo "headers installed: $(find "$SYSROOT/usr/include" -name '*.h' | wc -l) headers"
  [ -f "$SYSROOT/usr/include/asm/errno.h" ] || { echo "FATAL: sysroot lacks asm/errno.h after headers_install"; exit 1; }
  rm -rf build/glibc-aarch64   # drop any stale config.cache from a failed run
  mkdir -p build/glibc-aarch64
  cd build/glibc-aarch64 || exit 1
  # LD is set explicitly: configure otherwise takes the ld path from
  # `aarch64-linux-gnu-gcc-12 -print-prog-name=ld`, which is the Ubuntu
  # cross ld 2.38 ("2.38, bad" — glibc 2.44 needs >= 2.45 for SFrame).
  # PATH has ~/dracos/toolchain/bin first, so this resolves to the
  # Phase 10 cross binutils 2.45. The same PATH-first order makes
  # gcc's collect2 use the 2.45 ld/as at make time.
  LD=aarch64-linux-gnu-ld \
  "$SRC/glibc-2.44/configure" \
    --prefix=/usr \
    --host=aarch64-linux-gnu \
    --build=x86_64-linux-gnu \
    --with-headers="$SYSROOT/usr/include" \
    --enable-kernel=6.18 \
    --disable-werror >"$LOG.configure" 2>&1
  echo "configure exit=$? (log: $LOG.configure)"
  tail -5 "$LOG.configure"
}

makeit() {
  cd build/glibc-aarch64 || exit 1
  echo "=== glibc aarch64 make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
  make -j2 >"$LOG.make" 2>&1
  rc=$?
  echo "make exit=$rc" | tee -a "$LOG"
  if [ $rc -eq 0 ]; then
    make install DESTDIR="$SYSROOT" >"$LOG.install" 2>&1
    echo "install exit=$?" | tee -a "$LOG"
    # The aarch64 libdir is detected, not assumed: report which dir
    # holds the loader + libc so the downstream scripts can use it.
    for d in lib lib64; do
      if [ -f "$SYSROOT/$d/libc.so.6" ]; then
        echo "sysroot libs in $d/: libc.so.6 + ld-linux-aarch64.so.1 present: $(ls "$SYSROOT/$d/libc.so.6" "$SYSROOT/$d/ld-linux-aarch64.so.1" 2>/dev/null | wc -l)/2"
      fi
    done
  fi
  echo "=== glibc aarch64 make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  prep) prep ;;
  make) makeit ;;
  *) echo "usage: $0 prep|make"; exit 2 ;;
esac
