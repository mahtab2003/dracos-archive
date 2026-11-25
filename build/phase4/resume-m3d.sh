#!/bin/bash
# dracOS Phase 4 M3 — resume run "m3d" (2026-11-25).
#
# Context: the m3c chain (07:13 UTC) failed at THREE independent points,
# all diagnosed this run from build/phase4/m3-all.log (see STATUS.md):
#   1. util-linux: wrong --enable-* flags (fdisk/sfdisk/umount/findmnt/
#      mkswap/blockdev are not real options in 2.42.4) + a wrong header
#      copy path (libfdisk.h lives under libfdisk/) — step exited 1
#      AFTER a good install, so libs were in the sysroot but the step
#      never printed DONE and fdisk/sfdisk/findmnt/mkswap/blockdev were
#      never built.
#   2. The sudo util-linux install left staging root-owned, so the
#      e2fsprogs + dosfstools installs failed writing man pages
#      ("Permission denied" on usr/share/man/man8/e2fsck.8).
#   3. btrfs-progs configure failed because libext2fs was never
#      installed (consequence of 2); xfsprogs configure fatals without
#      msgfmt — gettext is now installed on the host via apt.
# Fixes are in build-storage-tools.sh (commit with this script).
#
# This wrapper is FAIL-FAST (set -e): unlike the m3b/m3c wrappers it
# stops at the first failed step instead of running the rest against a
# half-built sysroot and hiding the failure behind a later one.
# Run in screen:  screen -S dracos-storage-m3d -d -m ./resume-m3d.sh
# Log: build/phase4/m3-all.log (appended).
set -euo pipefail
cd ~/dracos/build/phase4
{
  echo "=== RESUME3 START: $(date -u '+%Y-%m-%d %H:%M UTC') ==="
  ./build-storage-tools.sh utillinux
  echo "=== RESUME3 STEP: e2fsprogs ==="
  ./build-storage-tools.sh e2fsprogs
  echo "=== RESUME3 STEP: btrfsprogs ==="
  ./build-storage-tools.sh btrfsprogs
  echo "=== RESUME3 STEP: dosfstools ==="
  ./build-storage-tools.sh dosfstools
  echo "=== RESUME3 STEP: xfsprogs ==="
  ./build-storage-tools.sh xfsprogs
  echo "=== RESUME3 STEP: verify ==="
  ./build-storage-tools.sh verify
  echo "M3-RESUME3-EXIT=0"
} 2>&1 | tee -a m3-all.log
