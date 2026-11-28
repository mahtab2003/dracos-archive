#!/bin/bash
# dracOS Phase 9 M5 — rebuild the mkfs tools the live rootfs is missing.
#
# BACKGROUND (design doc, M5 DEBT): the live rootfs has NO mkfs.ext4 /
# mkfs.btrfs / mkfs.xfs — only busybox mkfs.ext2/vfat/minix — so
# `dracinstall apply-layout` (which shells out to `mkfs.{fstype}` via
# dracdisk run_tool) cannot format an ext4/btrfs/xfs root in-guest.
# The Phase 4 from-source tools are gone from the VPS
# (build/phase4/staging/storage no longer exists); the sources survive
# under build/phase4/sources/, and the sysroot libs they need are all
# still present (libuuid/libblkid, libz/libzstd, ext2fs.pc, liblzo2.a,
# ini.h/libinih.a, urcu.h/liburcu.a — checked 2026-11-28).
#
# This driver re-runs ONLY the three tool steps of
# build/phase4/build-storage-tools.sh (e2fsprogs, btrfsprogs, xfsprogs)
# — NOT the full `all` (that would also rebuild zlib/zstd/ncurses/
# util-linux/dosfstools, whose staging is gone too but which the live
# rootfs does not need for the install proof; the stock `verify` step
# asserts the FULL staged set and would fail on this partial rebuild,
# so the verification here is a focused one for the three tools).
#
# After this driver exits 0, the next step is: extend
# build/phase9/build-live-media.sh to stage the binaries (+ symlinks
# + e2fsck/fsck.ext4 + their NEEDED libs) into the live rootfs, then
# re-run the M5 build and write m5-verify.sh.
#
# Runs on the VPS in screen dracos-p9m5-mkfs, log m5-mkfs-rebuild.log.
set -u
cd ~/dracos/build/phase4
FAIL=0
LOG=~/dracos/build/phase9/m5-mkfs-rebuild.log
: > "$LOG"
echo "M5-MKFS-REBUILD-START $(date -u +%FT%TZ)" | tee -a "$LOG"

SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
LIBPATH=$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib
STAGING=$PWD/staging/storage

# Preserve the Phase 4 per-step logs (this script overwrites them).
for s in e2fsprogs btrfsprogs xfsprogs; do
  [ -f "m3-$s.log" ] && cp -a "m3-$s.log" "m3-$s.log.p4-orig"
done

run_step() { # $1 = step name
  ./build-storage-tools.sh "$1" >> "$LOG" 2>&1
  local rc=$?
  echo "M5-MKFS-$(echo "$1" | tr 'a-z' 'A-Z')-EXIT=$rc" | tee -a "$LOG"
  [ "$rc" -ne 0 ] && FAIL=1
  return $rc
}

run_step e2fsprogs || { echo "M5-MKFS-ABORT: e2fsprogs failed" | tee -a "$LOG"; echo "M5-MKFS-REBUILD-EXIT=1" | tee -a "$LOG"; exit 1; }
run_step btrfsprogs || { echo "M5-MKFS-ABORT: btrfsprogs failed" | tee -a "$LOG"; echo "M5-MKFS-REBUILD-EXIT=1" | tee -a "$LOG"; exit 1; }
run_step xfsprogs || { echo "M5-MKFS-ABORT: xfsprogs failed" | tee -a "$LOG"; echo "M5-MKFS-REBUILD-EXIT=1" | tee -a "$LOG"; exit 1; }

# --- focused verify: the three tools only ------------------------
# (Same guards as build-storage-tools.sh step_verify, scoped to the
# binaries the live rootfs needs. Symlinks mkfs.ext2/3/4 and
# fsck.ext2/3/4 point at the real mke2fs/e2fsck binaries.)
echo "=== staged mkfs tools present ===" | tee -a "$LOG"
for b in \
  usr/sbin/mke2fs usr/sbin/e2fsck usr/sbin/resize2fs \
  usr/bin/mkfs.btrfs usr/bin/btrfs \
  usr/sbin/mkfs.xfs usr/sbin/xfs_repair usr/sbin/xfs_growfs; do
  if [ -x "$STAGING/$b" ]; then echo "  OK $b" | tee -a "$LOG"; else echo "  MISSING $b" | tee -a "$LOG"; FAIL=1; fi
done
# The mkfs.ext2/3/4 + fsck.ext2/3/4 names must resolve to the real
# binaries (dracdisk calls mkfs.ext4 / fsck.ext4 by name).
for link in usr/sbin/mkfs.ext2 usr/sbin/mkfs.ext3 usr/sbin/mkfs.ext4 \
            usr/sbin/fsck.ext2 usr/sbin/fsck.ext3 usr/sbin/fsck.ext4; do
  if [ -e "$STAGING/$link" ]; then echo "  OK $link -> $(readlink "$STAGING/$link")" | tee -a "$LOG"; else echo "  MISSING $link" | tee -a "$LOG"; FAIL=1; fi
done
echo "=== max GLIBC version required (must be <= 2.44) ===" | tee -a "$LOG"
for b in "$STAGING"/usr/sbin/mke2fs "$STAGING"/usr/sbin/e2fsck \
         "$STAGING"/usr/bin/mkfs.btrfs "$STAGING"/usr/sbin/mkfs.xfs; do
  max=$(readelf -V "$b" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
  echo "  $(basename "$b"): max ${max:-none}" | tee -a "$LOG"
  case "${max:-GLIBC_2.0}" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: requires $max > 2.44" | tee -a "$LOG"; FAIL=1;; esac
done
echo "=== sysroot-only linkage (the four mkfs/fsck binaries + btrfs) ===" | tee -a "$LOG"
for b in "$STAGING"/usr/sbin/mke2fs "$STAGING"/usr/sbin/e2fsck \
         "$STAGING"/usr/bin/mkfs.btrfs "$STAGING"/usr/bin/btrfs \
         "$STAGING"/usr/sbin/mkfs.xfs "$STAGING"/usr/sbin/xfs_repair; do
  "$LOADER" --library-path "$LIBPATH" --list "$b" > /tmp/m5-mkfs-ldd.out 2>&1 \
    || { echo "  sysroot-only ldd FAILED for $b" | tee -a "$LOG"; cat /tmp/m5-mkfs-ldd.out | tee -a "$LOG"; FAIL=1; continue; }
  if awk -v sysroot="$SYSROOT" '
    /=>/ { p=$3; if (index(p, sysroot) != 1) { print "  HOST-RESOLVED: " $0; bad=1 } }
    END { if (bad) exit 1 }
  ' /tmp/m5-mkfs-ldd.out; then
    echo "  sysroot-only: $b" | tee -a "$LOG"
  else
    echo "  FAIL: $b resolves a library outside the sysroot" | tee -a "$LOG"; FAIL=1
  fi
done
echo "=== versions under the sysroot loader ===" | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/mke2fs" -V 2>&1 | head -2 | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/e2fsck" -V 2>&1 | head -2 | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/usr/bin/mkfs.btrfs" --version 2>&1 | head -2 | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/usr/bin/btrfs" --version 2>&1 | head -2 | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/mkfs.xfs" -V 2>&1 | head -2 | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/xfs_repair" -V 2>&1 | head -2 | tee -a "$LOG"
echo "=== staging manifest (what the live-media builder stages) ===" | tee -a "$LOG"
du -sb "$STAGING" | tee -a "$LOG"
for b in usr/sbin/mke2fs usr/sbin/e2fsck usr/bin/mkfs.btrfs usr/bin/btrfs usr/sbin/mkfs.xfs usr/sbin/xfs_repair usr/sbin/xfs_growfs usr/sbin/resize2fs; do
  [ -e "$STAGING/$b" ] && { stat -c "%s %n" "$STAGING/$b" | tee -a "$LOG"; readelf -d "$STAGING/$b" 2>/dev/null | awk '/NEEDED/ {print "    NEEDED " $5}' | tee -a "$LOG"; }
done
for link in usr/sbin/mkfs.ext2 usr/sbin/mkfs.ext3 usr/sbin/mkfs.ext4 usr/sbin/fsck.ext2 usr/sbin/fsck.ext3 usr/sbin/fsck.ext4; do
  [ -L "$STAGING/$link" ] && echo "  symlink $link -> $(readlink "$STAGING/$link")" | tee -a "$LOG"
done
echo "M5-MKFS-REBUILD-EXIT=$FAIL" | tee -a "$LOG"
exit $FAIL
