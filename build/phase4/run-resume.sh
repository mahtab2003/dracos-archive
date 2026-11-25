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
  # FIX 2026-11-25 (RESUME7): this list used the WRONG paths for the
  # btrfs tools (usr/sbin/ — btrfs-progs installs to usr/bin/ with
  # --prefix=/usr) and for xfs_admin (not a staged tool — step_verify
  # checks xfs_repair/xfs_growfs/xfs_db), so it reported false
  # MISSINGs for tools that were actually staged. Paths now mirror
  # step_verify exactly (see build-storage-tools.sh, PATHS comment).
  for t in usr/sbin/mke2fs usr/sbin/e2fsck usr/sbin/resize2fs usr/sbin/tune2fs usr/sbin/dumpe2fs usr/sbin/debugfs usr/sbin/e2label usr/sbin/mkfs.xfs usr/sbin/xfs_repair usr/sbin/xfs_growfs usr/sbin/xfs_db usr/sbin/mkfs.fat usr/sbin/fsck.fat usr/sbin/fatlabel usr/bin/mkfs.btrfs usr/bin/btrfs usr/bin/btrfsck bin/mount bin/umount sbin/losetup sbin/blkid bin/findmnt bin/lsblk sbin/mkswap sbin/swapon sbin/fdisk sbin/sfdisk usr/sbin/partx sbin/blockdev sbin/wipefs; do
    [ -x "staging/storage/$t" ] && echo "  OK $t" || echo "  MISSING $t"
  done
  echo "M3-$TAG-EXIT=$FAIL"
} >> m3-all.log 2>&1
