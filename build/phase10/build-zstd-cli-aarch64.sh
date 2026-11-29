#!/bin/bash
# dracOS Phase 10 M2 — build the `zstd` CLI 1.5.7 from source against the
# Phase 10 aarch64 sysroot glibc 2.44 and install it into the sysroot
# ($SYSROOT/usr/bin/zstd), so the aarch64 `dracpkg` can shell out to it in
# the guest. Mirrors build/phase10/build-zstd-cli-i686.sh (M1); aarch64 deltas:
#   - SYSROOT ~/dracos/sysroot/aarch64; the loader is
#     ld-linux-aarch64.so.1 in lib/ or lib64/ (detected, not assumed —
#     see the LIBDIR note in build-glibc-aarch64.sh); LIBPATH covers
#     both lib dirs; LIBDIR=/usr/lib.
#   - Run checks go through qemu-aarch64-static: a dynamically-linked
#     aarch64 binary cannot exec on the x86_64 host directly (binfmt
#     qemu-aarch64 is registered on the VPS, but the explicit qemu
#     invocation keeps the check independent of host config).
#   - CC is the aarch64-dracos-gcc wrapper (aarch64-linux-gnu-gcc-12 +
#     sysroot + -L flags) from build/phase10/.
#   - NO libzstd precondition: Phase 4 staged libzstd only in the
#     x86_64 sysroot. The CLI links the in-tree static libzstd, so no
#     libzstd runtime dep is expected — verified below (NEEDED should
#     be libc.so.6 only).
#
# Source: the tarball fetched + two-mirror-verified in Phase 4 lives at
# build/phase4/sources/zstd-1.5.7.tar.gz. This script re-verifies it by
# downloading mirror 2 fresh and comparing SHA256 (the Phase 4 method);
# if the tarball is missing it downloads both mirrors first.
#
# Usage (runs on the VPS in ~/dracos):
#   build/phase10/build-zstd-cli-aarch64.sh
# Log: build/phase10/zstd-cli-aarch64.log
set -uo pipefail
cd ~/dracos/build/phase10 || exit 1
SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/aarch64}
# The aarch64 libdir is detected, not assumed (glibc may install to
# lib/ or lib64/ — see build-glibc-aarch64.sh).
if [ -f "$SYSROOT/lib64/ld-linux-aarch64.so.1" ]; then LIBDIR=lib64; else LIBDIR=lib; fi
LOADER=$SYSROOT/$LIBDIR/ld-linux-aarch64.so.1
LIBPATH=$SYSROOT/lib:$SYSROOT/usr/lib:$SYSROOT/lib64:$SYSROOT/usr/lib64
WRAP="$HOME/dracos/build/phase10/aarch64-dracos-gcc"
LOG=$PWD/zstd-cli-aarch64.log
ZSTD_VER=1.5.7
TARBALL="$HOME/dracos/build/phase4/sources/zstd-${ZSTD_VER}.tar.gz"
URL1="https://github.com/facebook/zstd/releases/download/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz"
URL2="https://downloads.sourceforge.net/project/zstandard.mirror/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz"
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1" | tee -a "$LOG"; exit 1; }; }

{
echo "=== zstd CLI (aarch64) build started $(date -u +%FT%TZ) ==="
need curl; need sha256sum; need make; need readelf
need aarch64-linux-gnu-gcc-12
need qemu-aarch64-static
[ -d "$SYSROOT/$LIBDIR" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
[ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }

# Re-verify the source tarball (Phase 4 two-mirror method).
mkdir -p "$(dirname "$TARBALL")"
if [ ! -f "$TARBALL" ]; then
  echo "tarball missing — downloading from mirror 1"
  curl -fL -o "$TARBALL" "$URL1" || { echo "zstd download failed (mirror 1)"; exit 1; }
fi
h1=$(sha256sum "$TARBALL" | awk '{print $1}')
curl -fL -o "$TARBALL.mirror2" "$URL2" || { echo "zstd download failed (mirror 2)"; exit 1; }
h2=$(sha256sum "$TARBALL.mirror2" | awk '{print $1}')
rm -f "$TARBALL.mirror2"
[ "$h1" = "$h2" ] || { echo "ZSTD CHECKSUM MISMATCH between mirrors: $h1 vs $h2"; exit 1; }
echo "zstd SHA256 OK (both mirrors): $h1"

mkdir -p src
cd src || exit 1
rm -rf "zstd-${ZSTD_VER}"
tar xf "$TARBALL" || { echo "extract failed"; exit 1; }
cd "zstd-${ZSTD_VER}" || exit 1
# Default target builds lib + the CLI. CC is the sysroot wrapper
# (aarch64 gcc-12 --sysroot + -L flags). The CLI links the in-tree static
# libzstd, so no libzstd runtime dep is expected — verified below.
# No build-time tool is run, so the sysroot CC is safe here.
make -j2 CC="$WRAP" || { echo "zstd make failed"; exit 1; }
[ -x "programs/zstd" ] || { echo "zstd CLI not built (programs/zstd missing)"; exit 1; }
# Install into the sysroot (PREFIX=/usr, LIBDIR=/usr/lib — zstd is not
# autotools and defaults LIBDIR to $(PREFIX)/lib, which is already
# /usr/lib here). Re-installs libzstd/headers from the same source;
# the CLI lands in $SYSROOT/usr/bin/zstd.
make install PREFIX=/usr LIBDIR=/usr/lib DESTDIR="$SYSROOT" CC="$WRAP" \
  || { echo "zstd install failed"; exit 1; }
[ -x "$SYSROOT/usr/bin/zstd" ] || { echo "zstd CLI not installed in sysroot"; exit 1; }
echo "zstd CLI installed: $(stat -c %s "$SYSROOT/usr/bin/zstd") bytes"
cd ../.. || exit 1
rm -rf "src/zstd-${ZSTD_VER}"

# --- verify ---
echo "=== linkage (readelf -d NEEDED) ==="
echo "zstd: $(readelf -d "$SYSROOT/usr/bin/zstd" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
max=$(readelf -V "$SYSROOT/usr/bin/zstd" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
echo "zstd: max $max"
case "$max" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: requires $max > 2.44"; exit 1;; esac
# Sysroot-only resolution (Phase 4 assert_sysroot_only pattern).
qemu-aarch64-static "$LOADER" --library-path "$LIBPATH" --list "$SYSROOT/usr/bin/zstd" > /tmp/p10m2-zstd-ldd.out 2>&1 \
  || { echo "sysroot-only ldd FAILED for zstd"; cat /tmp/p10m2-zstd-ldd.out; exit 1; }
awk -v sysroot="$SYSROOT" '
  /=>/ { p=$3; if (index(p, sysroot) != 1) { print "  HOST-RESOLVED: " $0; bad=1 } }
  END { if (bad) exit 1 }
' /tmp/p10m2-zstd-ldd.out || { echo "FAIL: zstd resolves a library outside the sysroot"; exit 1; }
echo "  sysroot-only: zstd"
echo "=== run under sysroot loader ==="
qemu-aarch64-static "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" --version \
  || { echo "zstd --version FAILED under sysroot loader"; exit 1; }
qemu-aarch64-static "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" --version | grep -q "1.5.7" \
  || { echo "FAIL: zstd version is not 1.5.7"; exit 1; }
echo "=== round-trip (level 19) + corruption failure ==="
printf 'dracos-zstd-smoke line 1\ndracos-zstd-smoke line 2\n' > /tmp/p10m2-zstd-plain.txt
qemu-aarch64-static "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" -q -c -19 /tmp/p10m2-zstd-plain.txt \
  > /tmp/p10m2-zstd-plain.txt.zst || { echo "zstd compress FAILED"; exit 1; }
qemu-aarch64-static "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" -d -q -c /tmp/p10m2-zstd-plain.txt.zst \
  > /tmp/p10m2-zstd-roundtrip.txt || { echo "zstd decompress FAILED"; exit 1; }
cmp /tmp/p10m2-zstd-plain.txt /tmp/p10m2-zstd-roundtrip.txt || { echo "FAIL: round-trip bytes differ"; exit 1; }
echo "round-trip level 19: OK ($(stat -c %s /tmp/p10m2-zstd-plain.txt.zst) compressed bytes)"
cp /tmp/p10m2-zstd-plain.txt.zst /tmp/p10m2-zstd-corrupt.zst
printf '\xFF' | dd of=/tmp/p10m2-zstd-corrupt.zst bs=1 seek=10 conv=notrunc 2>/dev/null
if qemu-aarch64-static "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" -d -q -c /tmp/p10m2-zstd-corrupt.zst >/dev/null 2>&1; then
  echo "FAIL: corrupted zstd stream decompressed successfully"; exit 1
fi
echo "corrupted stream refused: OK"
rm -f /tmp/p10m2-zstd-plain.txt /tmp/p10m2-zstd-plain.txt.zst /tmp/p10m2-zstd-roundtrip.txt /tmp/p10m2-zstd-corrupt.zst /tmp/p10m2-zstd-ldd.out
echo "=== ZSTD-CLI DONE: zstd 1.5.7 in aarch64 sysroot /usr/bin/zstd ==="
} 2>&1 | tee "$LOG"
