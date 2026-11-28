#!/bin/bash
# dracOS Phase 9 M5 — rebuild the real util-linux blkid + wipefs the
# live rootfs is missing.
#
# BACKGROUND (M5 verify run 1, 2026-11-28): the live rootfs ships
# ONLY busybox blkid at /sbin/blkid, and no /usr/bin/blkid at all.
# `dracinstall apply-layout` fails its mkswap verification in-guest
# ("blkid reports type <full line>, not swap": busybox blkid ignores
# `-o value -s TYPE` and prints the whole line), and dracinit's
# early-boot root switch cannot exec /usr/bin/blkid at all (the path
# does not exist). The Phase 4 util-linux 2.42.4 build is gone from
# the VPS (build/phase4/staging/storage no longer has it); the
# source survives under build/phase4/sources/, and the sysroot libs
# it needs are still present (libtinfo.so.6 — the step fails fast
# without it).
#
# This driver re-runs ONLY the `utillinux` step of
# build/phase4/build-storage-tools.sh (which also builds the extra
# findmnt/mkswap/blockdev tree) — NOT the full `all`. The focused
# verify proves the exact call dracdisk makes: staged blkid
# `-o value -s TYPE` on an ext4 image prints exactly `ext4`, and on
# a mkswap image exactly `swap`.
#
# PATH GOTCHA (2026-11-28, blkid rebuild run 1): util-linux's
# configure defaults --sbindir to /sbin (and bin tools to /bin), NOT
# /usr/sbin — the first version of this driver looked in usr/sbin/
# and failed every check on binaries that had built fine. The
# staging paths below are sbin/ + bin/ for that reason; e2fsprogs
# (mke2fs) really is in usr/sbin/ and stays there.
#
# After this driver exits 0, the next step is: the M5 live-media
# builder (already extended) stages blkid + wipefs into the live
# rootfs, then re-run the M5 build (run 7) and m5-verify.sh.
#
# Runs on the VPS in screen dracos-p9m5-blkid, log m5-blkid-rebuild.log.
set -u
cd ~/dracos/build/phase4
FAIL=0
LOG=~/dracos/build/phase9/m5-blkid-rebuild.log
: > "$LOG"
echo "M5-BLKID-REBUILD-START $(date -u +%FT%TZ)" | tee -a "$LOG"

SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
LIBPATH=$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib
STAGING=$PWD/staging/storage

# Preserve the Phase 4 per-step log (this script overwrites it).
[ -f "m3-utillinux.log" ] && cp -a "m3-utillinux.log" "m3-utillinux.log.p4-orig"

./build-storage-tools.sh utillinux >> "$LOG" 2>&1
UTIL_RC=$?
echo "M5-BLKID-UTILLINUX-EXIT=$UTIL_RC" | tee -a "$LOG"
[ "$UTIL_RC" -ne 0 ] && { echo "M5-BLKID-REBUILD-EXIT=1" | tee -a "$LOG"; exit 1; }

# --- focused verify: blkid + wipefs only ------------------------
echo "=== staged util-linux tools present ===" | tee -a "$LOG"
for b in sbin/blkid sbin/wipefs; do
  if [ -x "$STAGING/$b" ]; then echo "  OK $b" | tee -a "$LOG"; else echo "  MISSING $b" | tee -a "$LOG"; FAIL=1; fi
done
echo "=== extra-tree tools (informational; the installer does not need them staged) ===" | tee -a "$LOG"
for b in sbin/mkswap sbin/blockdev bin/findmnt; do
  if [ -x "$STAGING/$b" ]; then echo "  OK $b" | tee -a "$LOG"; else echo "  absent $b (not required)" | tee -a "$LOG"; fi
done
echo "=== max GLIBC version required (must be <= 2.44) ===" | tee -a "$LOG"
for b in "$STAGING"/sbin/blkid "$STAGING"/sbin/wipefs; do
  max=$(readelf -V "$b" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
  echo "  $(basename "$b"): max ${max:-none}" | tee -a "$LOG"
  case "${max:-GLIBC_2.0}" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: requires $max > 2.44" | tee -a "$LOG"; FAIL=1;; esac
done
echo "=== sysroot-only linkage ===" | tee -a "$LOG"
for b in "$STAGING"/sbin/blkid "$STAGING"/sbin/wipefs; do
  "$LOADER" --library-path "$LIBPATH" --list "$b" > /tmp/m5-blkid-ldd.out 2>&1 \
    || { echo "  sysroot-only ldd FAILED for $b" | tee -a "$LOG"; cat /tmp/m5-blkid-ldd.out | tee -a "$LOG"; FAIL=1; continue; }
  if awk -v sysroot="$SYSROOT" '
    /=>/ { p=$3; if (index(p, sysroot) != 1) { print "  HOST-RESOLVED: " $0; bad=1 } }
    END { if (bad) exit 1 }
  ' /tmp/m5-blkid-ldd.out; then
    echo "  sysroot-only: $b" | tee -a "$LOG"
  else
    echo "  FAIL: $b resolves a library outside the sysroot" | tee -a "$LOG"; FAIL=1
  fi
done
echo "=== versions under the sysroot loader ===" | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/sbin/blkid" --version 2>&1 | head -2 | tee -a "$LOG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/sbin/wipefs" --version 2>&1 | head -2 | tee -a "$LOG"
echo "=== functional test: the exact dracdisk call ===" | tee -a "$LOG"
TESTIMG=/tmp/m5-blkid-test.img
truncate -s 16M "$TESTIMG"
"$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/mke2fs" -q -t ext4 -F "$TESTIMG" >> "$LOG" 2>&1 \
  || { echo "  mke2fs on the test image failed" | tee -a "$LOG"; FAIL=1; }
T=$("$LOADER" --library-path "$LIBPATH" "$STAGING/sbin/blkid" -o value -s TYPE "$TESTIMG" 2>&1)
echo "  blkid -o value -s TYPE (ext4 image): '$T'" | tee -a "$LOG"
[ "$T" = "ext4" ] || { echo "  FAIL: expected exactly 'ext4'" | tee -a "$LOG"; FAIL=1; }
# The installer calls mkswap, then verifies with the same blkid
# call — the exact sequence that failed in the verify run 1 guest
# (busybox blkid returned the full line there).
mkswap "$TESTIMG" >> "$LOG" 2>&1 \
  || { echo "  host mkswap on the test image failed" | tee -a "$LOG"; FAIL=1; }
T=$("$LOADER" --library-path "$LIBPATH" "$STAGING/sbin/blkid" -o value -s TYPE "$TESTIMG" 2>&1)
echo "  blkid -o value -s TYPE (swap image): '$T'" | tee -a "$LOG"
[ "$T" = "swap" ] || { echo "  FAIL: expected exactly 'swap'" | tee -a "$LOG"; FAIL=1; }
# And the early-boot call shape: resolve by UUID.
U=$(blkid -s UUID -o value "$TESTIMG" 2>/dev/null || true)
if [ -n "$U" ]; then
  D=$("$LOADER" --library-path "$LIBPATH" "$STAGING/sbin/blkid" -t "UUID=$U" -o device "$TESTIMG" 2>&1)
  echo "  blkid -t UUID=$U -o device: '$D'" | tee -a "$LOG"
  [ "$D" = "$TESTIMG" ] || { echo "  FAIL: UUID resolve did not return the image" | tee -a "$LOG"; FAIL=1; }
else
  echo "  note: host blkid gave no UUID for the test image (skip UUID-resolve check)" | tee -a "$LOG"
fi
rm -f "$TESTIMG"
echo "=== staging manifest (what the live-media builder stages) ===" | tee -a "$LOG"
for b in sbin/blkid sbin/wipefs; do
  [ -e "$STAGING/$b" ] && { stat -c "%s %n" "$STAGING/$b" | tee -a "$LOG"; readelf -d "$STAGING/$b" 2>/dev/null | awk '/NEEDED/ {print "    NEEDED " $5}' | tee -a "$LOG"; }
done
echo "M5-BLKID-REBUILD-EXIT=$FAIL" | tee -a "$LOG"
exit $FAIL
