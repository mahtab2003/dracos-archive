#!/bin/bash
# dracOS Phase 6 M6 — build the `zstd` CLI 1.5.7 from source against the
# Phase 1 sysroot glibc 2.44 and install it into the sysroot
# ($SYSROOT/usr/bin/zstd), so `dracpkg` can shell out to it in the guest.
#
# Why: Phase 4 staged only libzstd 1.5.7 in the sysroot (a build dep for
# btrfs-progs); the design doc (PHASE6-DESIGN.md, decision 2) stages the
# CLI here, built from the pinned 1.5.7 source — the same tree Phase 4
# used for libzstd. The VPS host has zstd 1.4.8 (/usr/bin/zstd) and the
# guest image has no zstd binary yet.
#
# Source: the tarball fetched + two-mirror-verified in Phase 4 lives at
# build/phase4/sources/zstd-1.5.7.tar.gz. This script re-verifies it by
# downloading mirror 2 fresh and comparing SHA256 (the Phase 4 method);
# if the tarball is missing it downloads both mirrors first.
# The CLI links the in-tree static libzstd by default, so its only
# NEEDED entry should be libc.so.6 — verified below, plus a sysroot-only
# resolution check (the Phase 4 M4c guard against silent host linkage).
#
# Usage (runs on the VPS in ~/dracos):
#   build/phase6/build-zstd-cli.sh
# Log: build/phase6/zstd-cli.log
set -uo pipefail
cd ~/dracos/build/phase6
SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
LIBPATH=$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib
WRAP="$HOME/dracos/build/phase3/x86_64-dracos-gcc"
LOG=$PWD/zstd-cli.log
ZSTD_VER=1.5.7
TARBALL="$HOME/dracos/build/phase4/sources/zstd-${ZSTD_VER}.tar.gz"
URL1="https://github.com/facebook/zstd/releases/download/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz"
URL2="https://downloads.sourceforge.net/project/zstandard.mirror/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz"

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1" | tee -a "$LOG"; exit 1; }; }

{
echo "=== zstd CLI build started $(date -u +%FT%TZ) ==="
need curl; need sha256sum; need make; need gcc-12; need readelf
[ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
[ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
[ -f "$SYSROOT/usr/lib64/libzstd.so.1" ] || { echo "libzstd missing in sysroot — Phase 4 zstd step not run?"; exit 1; }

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
cd src
rm -rf "zstd-${ZSTD_VER}"
tar xf "$TARBALL" || { echo "extract failed"; exit 1; }
cd "zstd-${ZSTD_VER}"
# Default target builds lib + the CLI. CC is the sysroot wrapper
# (gcc-12 --sysroot + -L flags). The CLI links the in-tree static
# libzstd, so no libzstd runtime dep is expected — verified below.
# No build-time tool is run, so the sysroot CC is safe here.
make -j2 CC="$WRAP" || { echo "zstd make failed"; exit 1; }
[ -x "programs/zstd" ] || { echo "zstd CLI not built (programs/zstd missing)"; exit 1; }
# Install into the sysroot (PREFIX=/usr, LIBDIR=/usr/lib64 — the
# Phase 4 LIBDIR fix: zstd is not autotools and defaults LIBDIR to
# $(PREFIX)/lib). Re-installs libzstd/headers from the same source
# and flags as Phase 4; the CLI lands in $SYSROOT/usr/bin/zstd.
make install PREFIX=/usr LIBDIR=/usr/lib64 DESTDIR="$SYSROOT" CC="$WRAP" \
  || { echo "zstd install failed"; exit 1; }
[ -x "$SYSROOT/usr/bin/zstd" ] || { echo "zstd CLI not installed in sysroot"; exit 1; }
echo "zstd CLI installed: $(stat -c %s "$SYSROOT/usr/bin/zstd") bytes"
cd ../..
rm -rf "src/zstd-${ZSTD_VER}"

# --- verify ---
echo "=== linkage (readelf -d NEEDED) ==="
echo "zstd: $(readelf -d "$SYSROOT/usr/bin/zstd" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
max=$(readelf -V "$SYSROOT/usr/bin/zstd" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
echo "zstd: max $max"
case "$max" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: requires $max > 2.44"; exit 1;; esac
# Sysroot-only resolution (Phase 4 assert_sysroot_only pattern).
"$LOADER" --library-path "$LIBPATH" --list "$SYSROOT/usr/bin/zstd" > /tmp/p6m6-zstd-ldd.out 2>&1 \
  || { echo "sysroot-only ldd FAILED for zstd"; cat /tmp/p6m6-zstd-ldd.out; exit 1; }
awk -v sysroot="$SYSROOT" '
  /=>/ { p=$3; if (index(p, sysroot) != 1) { print "  HOST-RESOLVED: " $0; bad=1 } }
  END { if (bad) exit 1 }
' /tmp/p6m6-zstd-ldd.out || { echo "FAIL: zstd resolves a library outside the sysroot"; exit 1; }
echo "  sysroot-only: zstd"
echo "=== run under sysroot loader ==="
"$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" --version \
  || { echo "zstd --version FAILED under sysroot loader"; exit 1; }
"$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" --version | grep -q "1.5.7" \
  || { echo "FAIL: zstd version is not 1.5.7"; exit 1; }
echo "=== round-trip (level 19) + corruption failure ==="
printf 'dracos-zstd-smoke line 1\ndracos-zstd-smoke line 2\n' > /tmp/p6m6-zstd-plain.txt
"$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" -q -c -19 /tmp/p6m6-zstd-plain.txt \
  > /tmp/p6m6-zstd-plain.txt.zst || { echo "zstd compress FAILED"; exit 1; }
"$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" -d -q -c /tmp/p6m6-zstd-plain.txt.zst \
  > /tmp/p6m6-zstd-roundtrip.txt || { echo "zstd decompress FAILED"; exit 1; }
cmp /tmp/p6m6-zstd-plain.txt /tmp/p6m6-zstd-roundtrip.txt || { echo "FAIL: round-trip bytes differ"; exit 1; }
echo "round-trip level 19: OK ($(stat -c %s /tmp/p6m6-zstd-plain.txt.zst) compressed bytes)"
cp /tmp/p6m6-zstd-plain.txt.zst /tmp/p6m6-zstd-corrupt.zst
printf '\xFF' | dd of=/tmp/p6m6-zstd-corrupt.zst bs=1 seek=10 conv=notrunc 2>/dev/null
if "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" -d -q -c /tmp/p6m6-zstd-corrupt.zst >/dev/null 2>&1; then
  echo "FAIL: corrupted zstd stream decompressed successfully"; exit 1
fi
echo "corrupted stream refused: OK"
rm -f /tmp/p6m6-zstd-plain.txt /tmp/p6m6-zstd-plain.txt.zst /tmp/p6m6-zstd-roundtrip.txt /tmp/p6m6-zstd-corrupt.zst /tmp/p6m6-zstd-ldd.out
echo "=== ZSTD-CLI DONE: zstd 1.5.7 in sysroot /usr/bin/zstd ==="
} 2>&1 | tee "$LOG"
