#!/bin/bash
# dracOS Phase 4 M3 — resume runner: runs the named storage-tool steps in
# order, continuing past individual failures (a single step failing must
# not abort the rest of the chain — that is how m3c reached xfsprogs
# after e2fsprogs failed partway), then prints a staged-tools inventory.
# Appends everything to m3-all.log. Run in a named screen session:
#   screen -dmS dracos-storage-m3e ./run-resume.sh RESUME4 utillinux e2fsprogs btrfsprogs dosfstools xfsprogs verify
set -u
cd ~/dracos/build/phase4
TAG="$1"; shift
{
  echo "=== $TAG START: $(date -u '+%Y-%m-%d %H:%M UTC') ==="
  FAIL=0
  for s in "$@"; do
    echo "=== $TAG STEP: $s ==="
    ./build-storage-tools.sh "$s" || { echo "M3-$TAG-FAIL at $s"; FAIL=1; }
  done
  echo "=== staged tools present ==="
  for t in usr/sbin/mke2fs usr/sbin/e2fsck usr/sbin/mkfs.btrfs usr/sbin/btrfs usr/sbin/mkfs.fat usr/sbin/fsck.fat usr/sbin/mkfs.xfs usr/sbin/xfs_admin sbin/fdisk sbin/blkid bin/findmnt sbin/mkswap sbin/blockdev bin/mount; do
    [ -e "staging/storage/$t" ] && echo "  OK $t" || echo "  MISSING $t"
  done
  echo "M3-$TAG-EXIT=$FAIL"
} >> m3-all.log 2>&1
