#!/bin/bash
# dracOS Phase 4 M6 — assemble the Core rootfs with the M3 storage tools
# (e2fsprogs, util-linux, btrfs-progs, dosfstools, xfsprogs) PLUS the M4b
# cryptsetup 2.8.9 tools (cryptsetup/veritysetup/integritysetup) and the
# sysroot-linked dracdisk with the new snapshot subcommands, for QEMU
# integration testing with a second virtio-blk drive.
#
# Base is the Phase 3 M4c rootfs staging (~/dracos/rootfs-m4c/x86_64,
# untouched). On top of it this installs a curated subset of the M3
# staging tree (~/dracos/build/phase4/staging/storage) and the crypt
# tools (~/dracos/build/phase4/staging/crypt): only the tools the M4
# tests use plus their configs — NOT man pages, docs, locales, systemd
# units, udev rules, headers, static libs or .pc files (those stay in
# the sysroot/staging for later phases). Shared libraries come from the
# sysroot via the readelf NEEDED loop, exactly as in M4c, so every
# binary in the image resolves under the sysroot loader.
#
# Usage: build-rootfs-m6.sh build   (foreground, light; ~1 min)
set -uo pipefail
cd ~/dracos/build/phase4
SRC=~/dracos/rootfs-m4c/x86_64
DST=~/dracos/rootfs-m6/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
STAGE=$PWD/staging/storage
CSTAGE=$PWD/staging/crypt
LOG=$PWD/rootfs-m6-x86_64.log

# Curated tool list (relative to the staging tree). Kept to what M4
# tests + the M5–M6 milestones need; the full staging tree stays on the
# VPS for later phases.
TOOLS="
bin/mount bin/umount bin/findmnt bin/lsblk
sbin/blkid sbin/blockdev sbin/cfdisk sbin/fdisk sbin/losetup sbin/mkswap
sbin/sfdisk sbin/swapoff sbin/swapon sbin/wipefs
usr/bin/btrfs usr/bin/mkfs.btrfs usr/bin/btrfsck usr/bin/fsck.btrfs
usr/bin/chattr usr/bin/lsattr usr/bin/btrfstune
usr/sbin/mkfs.ext2 usr/sbin/mkfs.ext3 usr/sbin/mkfs.ext4 usr/sbin/mke2fs
usr/sbin/e2fsck usr/sbin/fsck.ext2 usr/sbin/fsck.ext3 usr/sbin/fsck.ext4
usr/sbin/fsck usr/sbin/resize2fs usr/sbin/tune2fs usr/sbin/dumpe2fs
usr/sbin/e2label usr/sbin/badblocks usr/sbin/debugfs
usr/sbin/mkfs.fat usr/sbin/fsck.fat usr/sbin/fatlabel
usr/sbin/mkfs.xfs usr/sbin/fsck.xfs usr/sbin/xfs_admin usr/sbin/xfs_repair
usr/sbin/xfs_growfs usr/sbin/xfs_info
usr/sbin/partx usr/sbin/addpart usr/sbin/delpart usr/sbin/resizepart
"

# Crypt tools (relative to the crypt staging tree, M4b build).
CRYPT_TOOLS="
usr/sbin/cryptsetup usr/sbin/veritysetup usr/sbin/integritysetup
"

build() {
  [ -d "$SRC" ] || { echo "M4c rootfs missing ($SRC)"; exit 1; }
  [ -x "$BIN/dracdisk" ] || { echo "sysroot dracdisk missing ($BIN/dracdisk — run build-sysroot.sh build)"; exit 1; }
  [ -d "$STAGE" ] || { echo "M3 staging missing ($STAGE — run build-storage-tools.sh)"; exit 1; }
  [ -d "$CSTAGE" ] || { echo "crypt staging missing ($CSTAGE — run build-cryptsetup.sh)"; exit 1; }
  for t in $TOOLS; do
    [ -e "$STAGE/$t" ] || { echo "staged tool missing: $STAGE/$t"; exit 1; }
  done
  for t in $CRYPT_TOOLS; do
    [ -e "$CSTAGE/$t" ] || { echo "staged crypt tool missing: $CSTAGE/$t"; exit 1; }
  done
  which cpio gzip python3 readelf >/dev/null 2>&1 || { echo "cpio/gzip/python3/readelf missing"; exit 1; }

  echo "=== rootfs-m6 build started $(date -u +%FT%TZ) ===" | tee "$LOG"

  # Fresh staging copy (dracOS artefact; the M4c rootfs is untouched).
  rm -rf "$DST"
  mkdir -p "$(dirname "$DST")"
  cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from M4c rootfs: $(find "$DST" | wc -l) entries" | tee -a "$LOG"

  mkdir -p "$DST/mnt" "$DST/usr/sbin" "$DST/usr/etc" "$DST/usr/share/xfsprogs/mkfs"
  # /mnt must be 0755 without setgid: the staging parent dirs are setgid
  # 2775 (inherited from the M4c rootfs) and the VPS umask is 0002, so a
  # plain mkdir creates /mnt 2775 — util-linux mount flags that as
  # "insecure permissions" (found 2026-11-25 in the first M3b run). NOTE:
  # GNU coreutils 8.32 `chmod 755` on a DIRECTORY preserves the setgid
  # bit (verified 2026-11-25: 2775 -> 2755, not 0755) — only an explicit
  # g-s clears it, so both are needed.
  chmod 755 "$DST/mnt"
  chmod g-s "$DST/mnt"
  # Guard for the cp-dereference bug (found 2026-11-25): plain `cp -a`
  # FOLLOWS a destination symlink and overwrites the target file, so
  # copying staging bin/mount over the /bin/mount -> busybox symlink
  # destroyed busybox (the file ended up containing the swapon binary —
  # the last symlink-destination write in the loop). Record busybox's
  # size now and verify it is unchanged after the copy loop.
  BUSYBOX_SIZE=$(stat -c %s "$DST/bin/busybox")
  cp "$BIN/dracdisk" "$DST/usr/bin/dracdisk"
  echo "dracdisk: $(stat -c %s "$DST/usr/bin/dracdisk") bytes" | tee -a "$LOG"

  # M6 units (new this milestone): zram.service + the updated
  # core.target (Wants/After zram.service), from the repo tree —
  # the M4c base ships the pre-M6 core.target without zram.
  UNITS=~/dracos/etc/dracinit/services
  for u in zram.service core.target; do
    [ -f "$UNITS/$u" ] || { echo "unit missing: $UNITS/$u"; exit 1; }
    cp "$UNITS/$u" "$DST/etc/dracinit/services/$u" || { echo "unit copy failed: $u"; exit 1; }
  done
  grep -q "zram.service" "$DST/etc/dracinit/services/core.target" || { echo "core.target lacks zram.service"; exit 1; }
  grep -q "dracdisk zram 50%" "$DST/etc/dracinit/services/zram.service" || { echo "zram.service lacks the ExecStart"; exit 1; }
  echo "units: zram.service + core.target installed" | tee -a "$LOG"

  # Storage tools: --remove-destination is load-bearing — plain `cp -a`
  # follows a destination symlink and overwrites its TARGET, so copying
  # over /bin/mount -> busybox destroyed busybox in the first M3b build
  # (the file ended up holding the swapon binary). With
  # --remove-destination the symlink itself is replaced by the real file.
  N=0
  for t in $TOOLS; do
    cp -a --remove-destination "$STAGE/$t" "$DST/$t" || { echo "copy failed: $t"; exit 1; }
    N=$((N+1))
  done
  echo "storage tools installed: $N" | tee -a "$LOG"
  # Crypt tools (same --remove-destination rule; /usr/sbin has no
  # busybox symlinks, but the rule is cheap insurance).
  N=0
  for t in $CRYPT_TOOLS; do
    cp -a --remove-destination "$CSTAGE/$t" "$DST/$t" || { echo "copy failed: $t"; exit 1; }
    N=$((N+1))
  done
  echo "crypt tools installed: $N" | tee -a "$LOG"
  [ "$(stat -c %s "$DST/bin/busybox")" = "$BUSYBOX_SIZE" ] || { echo "BUSYBOX CORRUPTED by tools copy (size changed)"; exit 1; }
  echo "busybox intact: $BUSYBOX_SIZE bytes" | tee -a "$LOG"

  # Configs the tools read at runtime: mke2fs.conf (compiled-in path is
  # /usr/etc/mke2fs.conf for a --prefix=/usr build) and the mkfs.xfs
  # profile files. The M4c terminfo db already covers fdisk/cfdisk.
  cp "$STAGE/usr/etc/mke2fs.conf" "$DST/usr/etc/mke2fs.conf"
  cp "$STAGE/usr/share/xfsprogs/mkfs/"*.conf "$DST/usr/share/xfsprogs/mkfs/" 2>/dev/null || true
  echo "configs: mke2fs.conf + $(ls "$DST/usr/share/xfsprogs/mkfs" | wc -l) xfs mkfs profiles" | tee -a "$LOG"

  # Runtime libs: every NEEDED entry of every installed binary must be
  # present in /lib64 (the sysroot loader's default search dir), copied
  # from the sysroot — same rule as M4c. The scan runs to a FIXED POINT:
  # cryptsetup itself needs only libcryptsetup.so.12 + libpopt.so.0
  # directly, but libcryptsetup.so.12 needs libdevmapper/libgcrypt/
  # libgpg-error/libjson-c/libargon2 — a single pass over the binaries
  # misses those transitive deps (found 2026-11-25: the first m4 build
  # failed the chroot check on libdevmapper.so.1.02). Each pass scans
  # every binary AND every library already in /lib64, and repeats
  # until a pass adds nothing.
  copy_lib() { # $1 = soname; searches sysroot dirs
    local soname="$1" src=""
    for d in "$SYSROOT/lib64" "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib"; do
      [ -e "$d/$soname" ] && { src="$d/$soname"; break; }
    done
    [ -n "$src" ] || { echo "MISSING runtime lib: $soname"; exit 1; }
    cp -L "$src" "$DST/lib64/"
    # Log only (no stdout): copy_needed_of's stdout is captured by
    # the fixed-point loop and must be exactly "0" or "1".
    echo "  lib $soname <- $src" >> "$LOG"
  }
  copy_needed_of() { # $1 = file; copies each missing NEEDED lib; prints 1 if any copied
    local f="$1" added=0
    for lib in $(readelf -d "$f" 2>/dev/null | awk '/NEEDED/ {gsub(/[][]/, "", $5); print $5}'); do
      [ "$lib" = "ld-linux-x86-64.so.2" ] && continue
      if [ ! -e "$DST/lib64/$lib" ]; then
        copy_lib "$lib"
        added=1
      fi
    done
    echo "$added"
  }
  # Seed: the M4c base image already ships libc/libm/libcrypt in
  # /lib64; scan all installed tools + dracdisk, then rescan the libs
  # themselves until stable.
  for t in $TOOLS $CRYPT_TOOLS; do
    copy_needed_of "$DST/$t" >/dev/null
  done
  copy_needed_of "$DST/usr/bin/dracdisk" >/dev/null
  while true; do
    added_any=0
    for libfile in "$DST/lib64/"*.so*; do
      [ -f "$libfile" ] || continue
      # readelf follows symlinks; scanning a link twice is harmless.
      if [ "$(copy_needed_of "$libfile")" = "1" ]; then
        added_any=1
      fi
    done
    [ "$added_any" = "0" ] && break
  done
  echo "runtime libs in /lib64: $(ls "$DST/lib64" | tr '\n' ' ')" | tee -a "$LOG"

  # Sanity: every new binary must resolve under the sysroot loader with
  # NO --library-path, in exactly the guest's conditions (chroot, as in
  # M4c). Then a functional smoke: each tool's --version/--help runs.
  NEWBINS="dracdisk mkfs.ext4 mke2fs e2fsck resize2fs mkfs.btrfs btrfs mkfs.fat fsck.fat mkfs.xfs mount umount blkid fdisk lsblk findmnt cryptsetup veritysetup integritysetup"
  for b in $NEWBINS; do
    case "$b" in
      dracdisk) p="/usr/bin/dracdisk";;
      mkfs.ext4|mke2fs|e2fsck|resize2fs|mkfs.fat|fsck.fat|mkfs.xfs|cryptsetup|veritysetup|integritysetup) p="/usr/sbin/$b";;
      mkfs.btrfs|btrfs) p="/usr/bin/$b";;
      mount|umount|findmnt|lsblk) p="/bin/$b";;
      blkid|fdisk) p="/sbin/$b";;
    esac
    sudo -n chroot "$DST" /lib64/ld-linux-x86-64.so.2 --list "$p" >/dev/null 2>"$LOG.ldd" || { echo "chroot loader check failed for $b:"; cat "$LOG.ldd"; exit 1; }
  done
  echo "chroot loader check: all $(echo $NEWBINS | wc -w) new binaries resolve with no --library-path" | tee -a "$LOG"
  sudo -n chroot "$DST" /usr/bin/dracdisk --help >"$LOG.dracdisk" 2>&1
  grep -q "dracdisk" "$LOG.dracdisk" || { echo "chroot dracdisk smoke failed:"; cat "$LOG.dracdisk"; exit 1; }
  sudo -n chroot "$DST" /usr/sbin/mkfs.ext4 -V >"$LOG.mkfs" 2>&1
  grep -q "mke2fs" "$LOG.mkfs" || { echo "chroot mkfs.ext4 smoke failed:"; cat "$LOG.mkfs"; exit 1; }
  sudo -n chroot "$DST" /usr/bin/mkfs.btrfs --version >"$LOG.btrfs" 2>&1
  grep -q "mkfs.btrfs" "$LOG.btrfs" || { echo "chroot mkfs.btrfs smoke failed:"; cat "$LOG.btrfs"; exit 1; }
  sudo -n chroot "$DST" /usr/sbin/mkfs.fat >"$LOG.fat" 2>&1 || true
  grep -qi "usage" "$LOG.fat" || { echo "chroot mkfs.fat smoke failed:"; cat "$LOG.fat"; exit 1; }
  sudo -n chroot "$DST" /usr/sbin/cryptsetup --version >"$LOG.crypt" 2>&1
  grep -q "cryptsetup 2.8.9" "$LOG.crypt" || { echo "chroot cryptsetup smoke failed:"; cat "$LOG.crypt"; exit 1; }
  echo "chroot smoke: dracdisk + mkfs.ext4 + mkfs.btrfs + mkfs.fat + cryptsetup 2.8.9 all run" | tee -a "$LOG"

  # Pack the initramfs.
  mkdir -p "$OUT"
  echo "rootfs-m6 entries: $(find "$DST" | wc -l), size: $(du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( cd "$DST" && find . -print0 | cpio --null -o --format=newc 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-m6-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  echo "initramfs-m6: $(du -h "$OUT/initramfs-m6-6.18.65-dracos.cpio.gz" | cut -f1)" | tee -a "$LOG"
  ls -l "$OUT" | grep m5
  echo "=== rootfs-m6 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
