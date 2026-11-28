#!/bin/bash
# dracOS Phase 9 M5 — live media build (ISO, hybrid BIOS+UEFI).
#
# Produces ~/dracos/images/x86_64/dracos-live-0.1.0-x86_64.iso:
#   - live initramfs (initramfs-live-6.18.65-dracos.cpio.gz): the p7m6
#     rootfs staging + fresh Core binaries from the sysroot build,
#     dracinstall, cryptsetup + blkid (the M3 debt: the initramfs
#     must contain them for the LUKS unlock prompt), the mkfs tools
#     (e2fsprogs 1.47.4 + btrfs-progs 7.3 + xfsprogs 7.3.0, rebuilt
#     from the Phase 4 sources by m5-mkfs-rebuild.sh — the M5 debt:
#     without them no in-guest install can format a root fs), and
#     the live target (live.target: installer shell on tty1 + rescue
#     shell on tty2 + serial-console login). Until M6 replaces the
#     tty1 shell with `dracinstall tui`, the live target boots to a
#     root shell on tty1 — the installer CLI is there; the TUI is
#     M6's job. The live rootfs also carries the REAL util-linux
#     blkid 2.42.4 + wipefs (m5-blkid-rebuild.sh): the p7m6 base
#     ships only busybox blkid, which ignores -o value -s TYPE and
#     breaks the installer's mkswap verification, and early-boot
#     execs /usr/bin/blkid, which the base does not have at all.
#   - signed on-media repo (/repo on the ISO): real Core (17,
#     incl. glibc 2.44) + TUI (4) packages from the sysroot
#     binaries, drac-core + drac-tui groups, index + groups
#     signed + verified. The installer installs from this repo
#     offline; the installed system points at the live Vercel
#     repo afterwards (M3).
#   - GRUB trees (/usr/share/dracos/grub/{pc,efi} on the ISO):
#     the built GRUB 2.14 trees ride on the ISO, NOT in the
#     initramfs — 102 MB of trees in the initramfs would sit in
#     guest RAM (live guests run at <=512 MB). The installer is
#     pointed at the mounted ISO path with --grub-pc-dir /
#     --grub-efi-dir (the M4 defaults still name the live-rootfs
#     path for a future installed-system layout).
#   - ISO bootloader: our GRUB 2.14 only. BIOS: grub-mkimage
#     i386-pc-eltorito image (El Torito); UEFI: grub-mkimage
#     x86_64-efi BOOTX64.EFI on a FAT ESP image (El Torito alt
#     boot). Both share one grub.cfg that finds the ISO by its
#     volume label (DRACOS_LIVE) and boots
#     dracos.target=live.target. Hybrid GPT via xorriso
#     -isohybrid-gpt-basdat (QEMU boots El Torito either way).
#
# Runs on the VPS in screen dracos-p9m5-build, log m5-build.log.
# Steps: fmt -> workspace check -> release build -> sysroot
# build+verify -> cryptsetup rebuild -> stage live rootfs ->
# pack initramfs -> signed repo -> ISO tree -> xorriso.
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. Every step's real exit is captured and OR-ed into FAIL —
# never the always-0 bare echo shape.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos/build/phase9
FAIL=0
echo "M5-BUILD-START $(date -u +%FT%TZ)"
SRC=~/dracos/rootfs-p7m6/x86_64
DST=~/dracos/rootfs-live/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
KEY=~/dracos/.keys/dracos-repo-signing.key
PUB=~/dracos/repo/dracos-repo-signing.pub
GRUB_PC=~/dracos/build/phase9/grub/pc
GRUB_EFI=~/dracos/build/phase9/grub/efi
KERNEL_IMG=~/dracos/images/x86_64/bzImage-6.18.65-dracos
WORK=$PWD/live-media-build
ISO_ROOT=$WORK/iso-root
LOG=$PWD/m5-build.log
: > "$LOG"

# --- preconditions ---------------------------------------------
[ -d "$SRC" ] || { echo "M5-BASE-MISSING: $SRC"; exit 1; }
[ -f "$KERNEL_IMG" ] || { echo "M5-KERNEL-MISSING: $KERNEL_IMG"; exit 1; }
[ -f "$KEY" ] || { echo "M5-KEY-MISSING: $KEY"; exit 1; }
[ -f "$PUB" ] || { echo "M5-PUBKEY-MISSING: $PUB"; exit 1; }
"$GRUB_PC/sbin/grub-install" --version 2>/dev/null | grep -q "2.14" || { echo "M5-GRUB-PC-MISSING: $GRUB_PC (want grub-install 2.14)"; exit 1; }
"$GRUB_EFI/bin/grub-mkimage" --version 2>/dev/null | grep -q "2.14" || { echo "M5-GRUB-EFI-MISSING: $GRUB_EFI (want grub-mkimage 2.14)"; exit 1; }
[ -x "$GRUB_PC/bin/grub-mkimage" ] || { echo "M5-GRUB-PC-MKIMAGE-MISSING"; exit 1; }
which xorriso mformat mcopy cpio gzip python3 readelf >/dev/null 2>&1 || { echo "M5-TOOLS-MISSING: need xorriso mformat mcopy cpio gzip python3 readelf"; exit 1; }
echo "M5-PRECONDITIONS-OK" | tee -a "$LOG"

# --- fmt + workspace check + release build (new dracgetty) -----
cd ~/dracos
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC" | tee -a "$LOG"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo check --workspace 2>&1 | tail -2
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-CHECK-EXIT=$WS_RC" | tee -a "$LOG"
[ "$WS_RC" -ne 0 ] && FAIL=1
cargo build -p dracinstall -p dracinit --release 2>&1 | tail -2
BUILD_RC=$?
echo "M5-BUILD-EXIT=$BUILD_RC" | tee -a "$LOG"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
cargo test -p dracinit --release --bin dracgetty 2>&1 | grep -E "test result"
GETTY_RC=${PIPESTATUS[0]}
echo "M5-DRACGETTY-TEST-EXIT=$GETTY_RC" | tee -a "$LOG"
[ "$GETTY_RC" -ne 0 ] && FAIL=1
cd ~/dracos/build/phase9

# --- sysroot build + verify (gets the new dracgetty) -----------
./../phase3/build-sysroot.sh build > /tmp/p9m5-sysroot-build.out 2>&1
SYSBUILD_RC=$?
tail -3 /tmp/p9m5-sysroot-build.out
echo "M5-SYSROOT-BUILD-EXIT=$SYSBUILD_RC" | tee -a "$LOG"
[ "$SYSBUILD_RC" -ne 0 ] && FAIL=1
./../phase3/build-sysroot.sh verify > /tmp/p9m5-sysroot-verify.out 2>&1
SYSVER_RC=$?
tail -3 /tmp/p9m5-sysroot-verify.out
echo "M5-SYSROOT-VERIFY-EXIT=$SYSVER_RC" | tee -a "$LOG"
[ "$SYSVER_RC" -ne 0 ] && FAIL=1
LOADER="$SYSROOT/lib64/ld-linux-x86-64.so.2"
LIBPATH="$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib"
# The new dracgetty must be the one in the sysroot: --exec with no
# program parses args first (no tty touched) and exits 2.
"$LOADER" --library-path "$LIBPATH" "$BIN/dracgetty" tty1 --exec > /tmp/p9m5-getty-exec.out 2>&1
GETTY_EXEC_RC=$?
grep -q "needs a PROGRAM" /tmp/p9m5-getty-exec.out
GETTY_EXEC_GREP_RC=$?
echo "M5-GETTY-EXEC-EXIT=$GETTY_EXEC_RC/$GETTY_EXEC_GREP_RC (expect 2/0)"
[ "$GETTY_EXEC_RC" -ne 2 ] || [ "$GETTY_EXEC_GREP_RC" -ne 0 ] && FAIL=1

# --- cryptsetup binary (M3 debt; the Phase 4 staging is gone) ---
# Deps (libgcrypt, libdevmapper, popt, json-c, argon2) are already
# in the sysroot from Phase 4 M4b, so only the cryptsetup step
# itself rebuilds. It installs to build/phase4/staging/crypt.
./../phase4/build-cryptsetup.sh cryptsetup > /tmp/p9m5-cryptsetup-build.out 2>&1
CRYPT_RC=$?
tail -3 /tmp/p9m5-cryptsetup-build.out
echo "M5-CRYPTSETUP-BUILD-EXIT=$CRYPT_RC" | tee -a "$LOG"
[ "$CRYPT_RC" -ne 0 ] && FAIL=1
CRYPT_BIN=~/dracos/build/phase4/staging/crypt/usr/sbin/cryptsetup
[ -x "$CRYPT_BIN" ] || { echo "M5-CRYPTSETUP-BINARY-MISSING: $CRYPT_BIN"; FAIL=1; }
"$LOADER" --library-path "$LIBPATH" "$CRYPT_BIN" --version > /tmp/p9m5-cryptsetup-ver.out 2>&1
CRYPT_VER_RC=$?
grep -q "2.8.9" /tmp/p9m5-cryptsetup-ver.out
CRYPT_VER_GREP_RC=$?
echo "M5-CRYPTSETUP-VER-EXIT=$CRYPT_VER_RC/$CRYPT_VER_GREP_RC (expect 0/0)"
[ "$CRYPT_VER_RC" -ne 0 ] || [ "$CRYPT_VER_GREP_RC" -ne 0 ] && FAIL=1

# --- stage the live rootfs (same base + refresh as the p8 builder)
sudo -n rm -rf "$DST"
mkdir -p "$(dirname "$DST")"
sudo -n cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
[ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
echo "staging copied from p7m6 rootfs: $(sudo -n find "$DST" | wc -l) entries" | tee -a "$LOG"
BUSYBOX_SIZE=$(stat -c %s "$DST/bin/busybox")

# Refresh the Core workspace binaries from the fresh sysroot build
# (the p8 builder's loop: only over a regular file that already
# exists in the staging, never creates an entry, never follows a
# destination symlink; md5 logged per file).
REFRESHED=""
for src in "$BIN"/*; do
  [ -f "$src" ] || continue
  [ -x "$src" ] || continue
  name="$(basename "$src")"
  for d in usr/bin sbin bin usr/sbin; do
    dst="$DST/$d/$name"
    if [ -f "$dst" ] && [ ! -L "$dst" ]; then
      old_md5=$(sudo -n md5sum "$dst" | cut -d' ' -f1)
      sudo -n cp "$src" "$dst" || { echo "refresh copy failed: $name -> $d"; exit 1; }
      sudo -n chmod 755 "$dst"
      new_md5=$(sudo -n md5sum "$dst" | cut -d' ' -f1)
      sys_md5=$(md5sum "$src" | cut -d' ' -f1)
      [ "$new_md5" = "$sys_md5" ] || { echo "FATAL: refreshed $d/$name does not match sysroot ($new_md5 != $sys_md5)"; exit 1; }
      if [ "$old_md5" = "$new_md5" ]; then
        echo "  refresh $d/$name: unchanged ($old_md5)" >> "$LOG"
      else
        echo "  refresh $d/$name: $old_md5 -> $new_md5" >> "$LOG"
        REFRESHED="$REFRESHED $name"
      fi
      break
    fi
  done
done
echo "refreshed Core binaries from sysroot:$REFRESHED" | tee -a "$LOG"
# The refreshed dracgetty must be the new one (--exec support).
sudo -n grep -q "live media only" "$DST/sbin/dracgetty" 2>/dev/null || \
  { echo "M5-GETTY-REFRESH-FAIL: staged dracgetty has no --exec marker (binary is stale)"; FAIL=1; }

# dracinstall is new in Phase 9: the p7m6 staging has no copy, so
# the refresh loop above cannot create it — install it explicitly.
[ -x "$BIN/dracinstall" ] || { echo "M5-DRACINSTALL-MISSING: $BIN/dracinstall"; FAIL=1; }
sudo -n cp "$BIN/dracinstall" "$DST/usr/bin/dracinstall" || { echo "dracinstall copy failed"; exit 1; }
sudo -n chmod 755 "$DST/usr/bin/dracinstall"
[ "$(sudo -n md5sum "$DST/usr/bin/dracinstall" | cut -d' ' -f1)" = "$(md5sum "$BIN/dracinstall" | cut -d' ' -f1)" ] \
  || { echo "FATAL: staged dracinstall does not match sysroot"; exit 1; }
echo "installed /usr/bin/dracinstall from sysroot" | tee -a "$LOG"

# cryptsetup binary (rebuilt above) + blkid (already in the staging
# from Phase 4; assert it, do not assume it).
sudo -n cp "$CRYPT_BIN" "$DST/usr/sbin/cryptsetup" || { echo "cryptsetup copy failed"; exit 1; }
sudo -n chmod 755 "$DST/usr/sbin/cryptsetup"
[ -x "$DST/sbin/blkid" ] || { echo "M5-BLKID-MISSING: staging has no /sbin/blkid"; FAIL=1; }
[ -x "$DST/usr/bin/zstd" ] || { echo "M5-ZSTD-MISSING: staging has no /usr/bin/zstd (dracpkg shells out to it)"; FAIL=1; }
echo "installed /usr/sbin/cryptsetup 2.8.9; blkid + zstd present" | tee -a "$LOG"

# mkfs tools (M5 debt fix — the Phase 4 rebuild, m5-mkfs-rebuild.sh):
# the live rootfs had NO mkfs.ext4/btrfs/xfs, so `dracinstall
# apply-layout` (which shells out to `mkfs.{fstype}`) could not format
# a root filesystem in-guest. The tools are rebuilt from the Phase 4
# sources into build/phase4/staging/storage (M5-MKFS-REBUILD-EXIT=0:
# e2fsprogs 1.47.4, btrfs-progs 7.3, xfsprogs 7.3.0, sysroot-only
# linkage, GLIBC max 2.38). Fail here if the staging is gone — never
# ship an ISO without the tools again.
MKFS_SRC=~/dracos/build/phase4/staging/storage
[ -d "$MKFS_SRC" ] || { echo "M5-MKFS-STAGING-MISSING: $MKFS_SRC (run build/phase9/m5-mkfs-rebuild.sh first)"; exit 1; }
stage_tool() { # $1 = staging-relative path (e.g. usr/sbin/mke2fs)
  # NOTE: bash expands every RHS of ONE `local` statement before
  # assigning any of them, so `local rel="$1" src="$MKFS_SRC/$rel"`
  # expands $rel while it is still unbound — under `set -u` that
  # aborts at the first call ("rel: unbound variable", build run 5).
  # Keep rel on its own statement.
  local rel="$1"
  local src="$MKFS_SRC/$rel" dst="$DST/$rel"
  [ -x "$src" ] || { echo "M5-MKFS-TOOL-MISSING: $src"; exit 1; }
  sudo -n cp "$src" "$dst" || { echo "mkfs copy failed: $rel"; exit 1; }
  sudo -n chmod 755 "$dst"
  [ "$(sudo -n md5sum "$dst" | cut -d' ' -f1)" = "$(md5sum "$src" | cut -d' ' -f1)" ] \
    || { echo "FATAL: staged $rel does not match staging"; exit 1; }
}
# mkfs.ext2/3/4 + fsck.ext2/3/4 are HARDLINKS to mke2fs/e2fsck in the
# staging tree (not symlinks) — copy each name; mke2fs/e2fsck pick
# their behaviour from argv[0]. resize2fs + xfs_growfs + btrfs ride
# along: dracdisk's resize path shells out to them, they are the same
# three packages' already-verified tools, and staging them now avoids
# a second rebuild round for the M7 gate.
for t in usr/sbin/mke2fs usr/sbin/mkfs.ext2 usr/sbin/mkfs.ext3 usr/sbin/mkfs.ext4 \
         usr/sbin/e2fsck usr/sbin/fsck.ext2 usr/sbin/fsck.ext3 usr/sbin/fsck.ext4 \
         usr/sbin/resize2fs \
         usr/bin/mkfs.btrfs usr/bin/btrfs \
         usr/sbin/mkfs.xfs usr/sbin/xfs_repair usr/sbin/xfs_growfs; do
  stage_tool "$t"
done
echo "installed mkfs.ext4 + mkfs.btrfs + mkfs.xfs + e2fsck/fsck.ext4 + resize2fs + btrfs + xfs_repair/xfs_growfs from Phase 4 staging" | tee -a "$LOG"

# blkid + wipefs (M5 verify run 1): the live rootfs ships ONLY
# busybox blkid at /sbin/blkid, and no /usr/bin/blkid at all — so
# `dracinstall apply-layout` fails its mkswap verification
# ("blkid reports type <full line>, not swap": busybox blkid
# ignores -o value -s TYPE and prints the whole line) and the
# early-boot root switch cannot run /usr/bin/blkid at all. The real
# util-linux 2.42.4 tools are rebuilt from the Phase 4 sources by
# m5-blkid-rebuild.sh into build/phase4/staging/storage (same model
# as the mkfs rebuild). Fail here if the staging is gone — never
# ship an ISO whose installer cannot see filesystem types.
# PATH NOTE (2026-11-28): util-linux defaults --sbindir to /sbin,
# NOT /usr/sbin — the staging source is sbin/blkid + sbin/wipefs.
# (The /usr/bin + /sbin + /usr/sbin paths below on the DST side are
# the live-rootfs destinations and are correct as written.)
BLKID_SRC=~/dracos/build/phase4/staging/storage
for t in sbin/blkid sbin/wipefs; do
  [ -x "$BLKID_SRC/$t" ] || { echo "M5-BLKID-STAGING-MISSING: $BLKID_SRC/$t (run build/phase9/m5-blkid-rebuild.sh first)"; exit 1; }
done
# /usr/bin/blkid is the path dracinit's early-boot code execs
# (EarlyConfig::live); /sbin/blkid replaces the busybox symlink so
# PATH-resolved blkid (dracdisk) is the real one too.
sudo -n cp "$BLKID_SRC/sbin/blkid" "$DST/usr/bin/blkid" || { echo "blkid copy failed"; exit 1; }
sudo -n chmod 755 "$DST/usr/bin/blkid"
sudo -n rm -f "$DST/sbin/blkid"
sudo -n cp "$BLKID_SRC/sbin/blkid" "$DST/sbin/blkid" || { echo "blkid sbin copy failed"; exit 1; }
sudo -n chmod 755 "$DST/sbin/blkid"
sudo -n cp "$BLKID_SRC/sbin/wipefs" "$DST/usr/sbin/wipefs" || { echo "wipefs copy failed"; exit 1; }
sudo -n chmod 755 "$DST/usr/sbin/wipefs"
for f in "$DST/usr/bin/blkid" "$DST/sbin/blkid" "$DST/usr/sbin/wipefs"; do
  [ "$(sudo -n md5sum "$f" | cut -d' ' -f1)" = "$(md5sum "$BLKID_SRC/sbin/$(basename "$f")" | cut -d' ' -f1)" ] \
    || { echo "FATAL: staged $(basename "$f") does not match staging"; exit 1; }
done
echo "installed real blkid 2.42.4 (/usr/bin + /sbin, was busybox) + wipefs" | tee -a "$LOG"

# Repo signing pubkey at dracpkg's default path (inherited from the
# p6m6 base via p7m6 — assert it, do not assume it).
[ -f "$DST/usr/share/dracpkg/dracos-repo-signing.pub" ] || { echo "pubkey missing from base image"; exit 1; }
cmp "$PUB" "$DST/usr/share/dracpkg/dracos-repo-signing.pub" || { echo "pubkey in base image differs from repo pubkey"; exit 1; }
echo "pubkey present: /usr/share/dracpkg/dracos-repo-signing.pub" | tee -a "$LOG"

# Runtime libs for dracinstall + cryptsetup + every refreshed
# binary (the p8 builder's NEEDED loop, run over the sysroot
# binary directly). libgcc_s falls back to the host multiarch dir.
copy_lib() { # $1 = soname; searches sysroot dirs, then host multiarch
  local soname="$1" src=""
  for d in "$SYSROOT/lib64" "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib"; do
    [ -e "$d/$soname" ] && { src="$d/$soname"; break; }
  done
  [ -n "$src" ] || { [ -e "/usr/lib/x86_64-linux-gnu/$soname" ] && src="/usr/lib/x86_64-linux-gnu/$soname"; }
  [ -n "$src" ] || { echo "MISSING runtime lib: $soname"; exit 1; }
  cp -L "$src" "$DST/lib64/"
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
for b in dracinstall cryptsetup $REFRESHED; do
  f="$BIN/$b"
  [ -f "$f" ] || f="$CRYPT_BIN"
  copy_needed_of "$f" >/dev/null
done
# NEEDED closure for the staged mkfs tools (their binaries live in the
# Phase 4 staging, not $BIN, so the loop above cannot see them): run
# the same closure over the staged copies — it pulls liburcu.so.8
# (mkfs.xfs/xfs_repair/xfs_growfs) and libzstd.so.1 + libz.so.1
# (mkfs.btrfs/btrfs) from the sysroot into $DST/lib64. libblkid +
# libuuid are already there (blkid ships in the base).
for f in "$DST/usr/sbin/mke2fs" "$DST/usr/sbin/e2fsck" "$DST/usr/sbin/resize2fs" \
         "$DST/usr/bin/mkfs.btrfs" "$DST/usr/bin/btrfs" \
         "$DST/usr/sbin/mkfs.xfs" "$DST/usr/sbin/xfs_repair" "$DST/usr/sbin/xfs_growfs" \
         "$DST/usr/bin/blkid" "$DST/usr/sbin/wipefs"; do
  copy_needed_of "$f" >/dev/null
done
while true; do
  added_any=0
  for libfile in "$DST/lib64/"*.so*; do
    [ -f "$libfile" ] || continue
    if [ "$(copy_needed_of "$libfile")" = "1" ]; then
      added_any=1
    fi
  done
  [ "$added_any" = "0" ] && break
done
echo "runtime libs in /lib64: $(ls "$DST/lib64" | tr '\n' ' ')" | tee -a "$LOG"
[ "$(stat -c %s "$DST/bin/busybox")" = "$BUSYBOX_SIZE" ] || { echo "BUSYBOX CORRUPTED (size changed)"; exit 1; }
echo "busybox intact: $BUSYBOX_SIZE bytes" | tee -a "$LOG"

# --- live target: installer shell on tty1, rescue shell on tty2 --
# dracgetty --exec runs the shell as root with no login prompt
# (live media only — multi-user.target still uses login gettys).
# The M6 installer TUI replaces the tty1 shell with
# `dracinstall tui` in the same unit file.
cat > /tmp/p9m5-live.target <<'EOF'
[Unit]
Description=dracOS live target (installer)
Wants=core.target installer-tty1.service rescue-tty2.service getty-console.service
After=core.target
EOF
cat > /tmp/p9m5-installer-tty1.service <<'EOF'
[Unit]
Description=Live installer shell on tty1 (dracinstall tui lands in M6)
After=core.target

[Service]
Type=simple
ExecStart=/sbin/dracgetty tty1 --exec /bin/dracsh
Restart=always
RestartSec=1
StandardOutput=console

[Install]
WantedBy=live.target
EOF
cat > /tmp/p9m5-rescue-tty2.service <<'EOF'
[Unit]
Description=Live rescue shell on tty2
After=core.target

[Service]
Type=simple
ExecStart=/sbin/dracgetty tty2 --exec /bin/dracsh
Restart=always
RestartSec=1
StandardOutput=console

[Install]
WantedBy=live.target
EOF
sudo -n cp /tmp/p9m5-live.target "$DST/etc/dracinit/services/live.target"
sudo -n cp /tmp/p9m5-installer-tty1.service "$DST/etc/dracinit/services/installer-tty1.service"
sudo -n cp /tmp/p9m5-rescue-tty2.service "$DST/etc/dracinit/services/rescue-tty2.service"
rm -f /tmp/p9m5-live.target /tmp/p9m5-installer-tty1.service /tmp/p9m5-rescue-tty2.service
# Guard: --exec must appear ONLY in the two live units — a login
# getty must never gain it (it bypasses login entirely).
EXEC_UNITS=$(sudo -n grep -rl -- "--exec" "$DST/etc/dracinit/services/" | sort | tr '\n' ' ')
echo "units using --exec: $EXEC_UNITS" | tee -a "$LOG"
[ "$EXEC_UNITS" = "$DST/etc/dracinit/services/installer-tty1.service $DST/etc/dracinit/services/rescue-tty2.service " ] \
  || { echo "M5-EXEC-GUARD-FAIL: --exec outside the live units: $EXEC_UNITS"; FAIL=1; }
# Live marker: lets the installer (and the operator) tell live media
# from an installed system.
printf 'dracOS live media 0.1.0 (Phase 9 M5)\n' | sudo -n tee "$DST/etc/dracos-live" >/dev/null
# The live initramfs is the rootfs: no root= handling needed, but
# dracinit must NOT try an early-boot root switch on the live
# cmdline (it only acts when root=/dracos.root=/cryptdevice= is
# present — the ISO grub.cfg passes none of those; asserted in the
# M5 verify's QEMU boot).

# --- functional smoke (chroot): dracinstall + dracpkg + repo ----
sudo -n mount --bind /proc "$DST/proc" || { echo "bind /proc failed"; exit 1; }
sudo -n mount --bind /dev "$DST/dev" || { sudo -n umount "$DST/proc"; echo "bind /dev failed"; exit 1; }
SMOKE_RC=0
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/bin/dracinstall --help >"$LOG.install-help" 2>&1 || SMOKE_RC=1
grep -q "dracinstall install" "$LOG.install-help" || SMOKE_RC=1
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /sbin/dracgetty --help >"$LOG.getty-help" 2>&1 || SMOKE_RC=1
# NOTE: dracgetty lives in /sbin (like dracinit/draclogin/dracdev),
# NOT /usr/bin — the run-1 build failed its smoke here with
# "can't execute '/usr/bin/dracgetty': No such file or directory".
grep -q "\-\-exec" "$LOG.getty-help" || SMOKE_RC=1
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/sbin/cryptsetup --version >"$LOG.crypt-ver" 2>&1 || SMOKE_RC=1
grep -q "2.8.9" "$LOG.crypt-ver" || SMOKE_RC=1
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /sbin/blkid --version >"$LOG.blkid-ver" 2>&1 || SMOKE_RC=1
# mkfs version probes (M5 debt fix): the binaries must not just exist
# but RUN under the staged libs (liburcu.so.8 / libzstd / libblkid).
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/sbin/mkfs.ext4 -V >"$LOG.mkfs-ver" 2>&1 || SMOKE_RC=1
grep -q "1.47.4" "$LOG.mkfs-ver" || SMOKE_RC=1
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/bin/mkfs.btrfs --version >"$LOG.mkfs-btrfs-ver" 2>&1 || SMOKE_RC=1
grep -q "btrfs-progs v7.3" "$LOG.mkfs-btrfs-ver" || SMOKE_RC=1
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/sbin/mkfs.xfs -V >"$LOG.mkfs-xfs-ver" 2>&1 || SMOKE_RC=1
grep -q "7.3.0" "$LOG.mkfs-xfs-ver" || SMOKE_RC=1
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/sbin/e2fsck -V >"$LOG.e2fsck-ver" 2>&1 || SMOKE_RC=1
grep -q "1.47.4" "$LOG.e2fsck-ver" || SMOKE_RC=1
# blkid probes (M5 verify run 1): the real util-linux blkid must be
# the one that runs — busybox blkid ignores -o value -s TYPE, which
# is the exact call dracdisk makes (mkswap verification failed on
# it). Both paths must be the real binary: early-boot execs
# /usr/bin/blkid, dracdisk uses PATH (/sbin/blkid).
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/bin/blkid --version >"$LOG.blkid-usr-ver" 2>&1 || SMOKE_RC=1
grep -q "2.42.4" "$LOG.blkid-usr-ver" || SMOKE_RC=1
grep -q "2.42.4" "$LOG.blkid-ver" || SMOKE_RC=1
sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
  /usr/sbin/wipefs --version >"$LOG.wipefs-ver" 2>&1 || SMOKE_RC=1
grep -q "2.42.4" "$LOG.wipefs-ver" || SMOKE_RC=1
sudo -n umount "$DST/proc" "$DST/dev" || { echo "WARNING: could not unmount chroot /proc + /dev" | tee -a "$LOG"; SMOKE_RC=1; }
[ "$SMOKE_RC" = "0" ] || { echo "chroot live smoke failed:"; cat "$LOG.install-help" "$LOG.getty-help" "$LOG.crypt-ver" "$LOG.blkid-ver" "$LOG.mkfs-ver" "$LOG.mkfs-btrfs-ver" "$LOG.mkfs-xfs-ver" "$LOG.e2fsck-ver" "$LOG.blkid-usr-ver" "$LOG.wipefs-ver"; exit 1; }
echo "chroot smoke: dracinstall --help + dracgetty --exec in help + cryptsetup 2.8.9 + blkid 2.42.4 (/usr/bin + /sbin) + wipefs 2.42.4 + mkfs.ext4 1.47.4 + mkfs.btrfs 7.3 + mkfs.xfs 7.3.0 + e2fsck 1.47.4 all run" | tee -a "$LOG"

# --- pack the live initramfs ------------------------------------
mkdir -p "$OUT"
echo "rootfs-live entries: $(sudo -n find "$DST" | wc -l), size: $(sudo -n du -sh "$DST" | cut -f1)" | tee -a "$LOG"
( sudo -n sh -c "cd \"$DST\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-live-6.18.65-dracos.cpio.gz" )
rc=$?
echo "cpio+gzip exit=$rc" | tee -a "$LOG"
[ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
# The packed archive is the truth: assert the live pieces made it
# in. Count with grep -c, NOT grep -q: -q exits on the first match,
# cpio then dies on SIGPIPE (141), and `set -o pipefail` reports
# the pipeline as failed even though the entry is present (the
# p6m6 lesson).
for entry in etc/dracinit/services/live.target \
    etc/dracinit/services/installer-tty1.service \
    etc/dracinit/services/rescue-tty2.service \
    etc/dracos-live usr/bin/dracinstall usr/sbin/cryptsetup \
    sbin/blkid usr/bin/blkid usr/sbin/wipefs \
    usr/share/dracpkg/dracos-repo-signing.pub \
    usr/sbin/mkfs.ext4 usr/bin/mkfs.btrfs usr/sbin/mkfs.xfs usr/sbin/e2fsck; do
  n=$(zcat "$OUT/initramfs-live-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -F -x -c "$entry")
  [ "${n:-0}" -ge 1 ] \
    || { echo "FATAL: $entry missing from packed live initramfs" | tee -a "$LOG"; exit 1; }
done
echo "packed live initramfs contains the live target + dracinstall + cryptsetup + real blkid 2.42.4 + wipefs + mkfs.ext4/btrfs/xfs + e2fsck + pubkey" | tee -a "$LOG"
echo "initramfs-live: $(du -h "$OUT/initramfs-live-6.18.65-dracos.cpio.gz" | cut -f1) ($(stat -c %s "$OUT/initramfs-live-6.18.65-dracos.cpio.gz") bytes)" | tee -a "$LOG"

# --- signed on-media repo: real Core (17, incl. glibc) + TUI (4) packages ----
# The host glibc is 2.35 and cannot exec a sysroot-linked binary
# directly (Phase 3 quirk), so dracpkg runs via the sysroot loader
# and zstd via a shim in PATH — the same pattern as the Phase 8
# rootfs builder and the M4 verify.
# The ISO tree is rebuilt from scratch every run: a stale $ISO_ROOT
# from a previous run makes `cp -a $GRUB_PC $ISO_ROOT/.../grub/pc`
# nest the tree (cp copies the dir INTO an existing dest dir), so
# run 3 shipped grub/pc/pc + grub/efi/efi — 1,412 duplicated files,
# +102 MB in the ISO. Wipe it here, before the repo section (which
# writes $ISO_ROOT/repo) recreates it.
rm -rf "$ISO_ROOT"
REPO_WORK=$WORK/repo-build
REPO=$ISO_ROOT/repo
mkdir -p "$REPO_WORK/bin" "$REPO/stable/x86_64/pool" "$ISO_ROOT"
cat > "$REPO_WORK/bin/zstd" <<EOS
#!/bin/sh
exec "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
chmod +x "$REPO_WORK/bin/zstd"
DRACPKG_RUN="env PATH=$REPO_WORK/bin:$SYSROOT/usr/bin:$PATH $LOADER --library-path $LIBPATH $BIN/dracpkg"
mkpkg() { # mkpkg <name> <version> <binary> <dest-in-package> [extra-tree extra-dest]
  # extra-tree (optional): a directory whose contents are copied
  # into the package under extra-dest (e.g. dracinit's service
  # units: etc/dracinit/services). Without it the package holds
  # just the one binary + readme, as before.
  local name="$1" ver="$2" bin="$3" dest="$4"
  local dir="$REPO_WORK/src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/$(dirname "$dest")" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"Phase 9 M5 live media (real workspace-crate binary)\""
    echo "license = \"GPL-3.0-or-later\""
  } > "$dir/manifest.toml"
  # v1 manifests are printable-ASCII-only (manifest.rs) — a non-ASCII
  # description fails the whole repo build at dracpkg. Fail fast here.
  LC_ALL=C grep -q '[^ -~]' "$dir/manifest.toml" \
    && { echo "$name: manifest.toml is not printable ASCII (dracpkg v1 manifests are ASCII-only)"; FAIL=1; return 1; }
  cp "$bin" "$dir/$dest"
  chmod 755 "$dir/$dest"
  if [ -n "${5:-}" ]; then
    mkdir -p "$dir/$6"
    cp -a "$5/." "$dir/$6/"
    echo "  $name: extra files from $5 -> $6" | tee -a "$LOG"
  fi
  printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
  $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
    -o "$REPO_WORK/${name}_${ver}_x86_64.drac" \
    > "$REPO_WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$REPO_WORK/build-$name-$ver.log"; FAIL=1; return 1; }
  echo "built $name $ver: $(stat -c %s "$REPO_WORK/${name}_${ver}_x86_64.drac") bytes" | tee -a "$LOG"
  rm -rf "$dir"
}
mkpkg_coreutils() { # drac-coreutils: the multicall binary + one symlink per applet.
  # Verify run 9 (2026-11-28): the installed system had no `id`
  # command at all — the package shipped only the bare multicall
  # binary and no applet symlinks, so `ls`/`cat`/`id`/… were all
  # "command not found" on the installed root even though the
  # applets exist (the binary dispatches on argv[0] or its first
  # argument, and its own docstring says "as installed via
  # symlinks"). The installed Core must have the applets as real
  # commands, so the package now carries usr/bin/<applet> ->
  # drac-coreutils for every applet the binary lists. dracpkg
  # carries symlinks (install.rs restores them;
  # e2e_symlink_payload_and_hooks proves it).
  local name="drac-coreutils" ver="0.1.0"
  local bin="$BIN/$name" dest="usr/bin/$name"
  local dir="$REPO_WORK/src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/$(dirname "$dest")" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"Phase 9 M5 live media (real workspace-crate binary)\""
    echo "license = \"GPL-3.0-or-later\""
  } > "$dir/manifest.toml"
  LC_ALL=C grep -q '[^ -~]' "$dir/manifest.toml" \
    && { echo "$name: manifest.toml is not printable ASCII (dracpkg v1 manifests are ASCII-only)"; FAIL=1; return 1; }
  cp "$bin" "$dir/$dest"
  chmod 755 "$dir/$dest"
  # Enumerate the applets from the binary itself, so the set can
  # never drift from the code as applets are added.
  APPLETS=$("$LOADER" --library-path "$LIBPATH" "$bin" --list) \
    || { echo "drac-coreutils: --list failed under the sysroot loader"; FAIL=1; return 1; }
  [ -n "$APPLETS" ] || { echo "drac-coreutils: empty applet list"; FAIL=1; return 1; }
  for a in $APPLETS; do
    ln -s "drac-coreutils" "$dir/usr/bin/$a" \
      || { echo "drac-coreutils: symlink for $a failed"; FAIL=1; return 1; }
  done
  printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
  $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
    -o "$REPO_WORK/${name}_${ver}_x86_64.drac" \
    > "$REPO_WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$REPO_WORK/build-$name-$ver.log"; FAIL=1; return 1; }
  echo "built $name $ver: $(stat -c %s "$REPO_WORK/${name}_${ver}_x86_64.drac") bytes" | tee -a "$LOG"
  # Fail fast if the applet symlinks did not survive the package
  # build: the exact file verify run 9 missed.
  "$REPO_WORK/bin/zstd" -d -c "$REPO_WORK/${name}_${ver}_x86_64.drac" 2>/dev/null | tar t 2>/dev/null > "$REPO_WORK/coreutils-contents.txt" \
    || { echo "drac-coreutils: cannot list package contents"; FAIL=1; return 1; }
  for need in usr/bin/id usr/bin/ls usr/bin/cat; do
    grep -qx -e "./$need" -e "$need" "$REPO_WORK/coreutils-contents.txt" \
      || { echo "drac-coreutils package is missing $need"; FAIL=1; return 1; }
  done
  echo "drac-coreutils: $(echo "$APPLETS" | wc -w) applet symlinks in package" | tee -a "$LOG"
  rm -rf "$dir"
}
mkpkg_glibc() { # the C runtime closure every Core binary links.
  # Verify run 8 (2026-11-28): the installed root booted PAST the
  # run-7 exec failure — the loader ran, the root mounted — and then
  # PID 1 died: "dracinit: error while loading shared libraries:
  # libcrypt.so.1: No such file or directory" -> kernel panic
  # (Attempted to kill init). The file WAS installed, at
  # /usr/lib/libcrypt.so.1 — but the x86_64 glibc loader searches
  # only /lib64 and /usr/lib64 by default, and the installed root
  # has no /etc/ld.so.cache and no ld.so.conf, so /usr/lib is never
  # searched. The live media never saw this: its builder
  # (copy_lib above) flattens EVERY NEEDED lib into $DST/lib64
  # whatever sysroot dir it came from. The fix is the same
  # flattening here: libcrypt.so.1 ships in the package's lib64,
  # beside libc/libm/libgcc_s, not in usr/lib.
  local name="glibc" ver="2.44.0" # dracpkg versions are X.Y.Z (version.rs) — "2.44" is rejected
  local dir="$REPO_WORK/src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/lib64" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"glibc 2.44 runtime (loader, libc, NSS, support libs) + libcrypt.so.1 (libxcrypt) + libgcc_s.so.1 (GCC runtime) - the C runtime closure every Core binary links\""
    echo "license = \"LGPL-2.1-or-later\""
  } > "$dir/manifest.toml"
  # v1 manifests are printable-ASCII-only (manifest.rs) — the em-dash
  # in this description cost build run 12 its whole repo (dracpkg
  # rejected line 4 once the version fix unmasked it). Fail fast here.
  LC_ALL=C grep -q '[^ -~]' "$dir/manifest.toml" \
    && { echo "glibc: manifest.toml is not printable ASCII (dracpkg v1 manifests are ASCII-only)"; FAIL=1; return 1; }
  cp -L "$SYSROOT/lib64/"* "$dir/lib64/" \
    || { echo "glibc: sysroot lib64 copy failed"; FAIL=1; return 1; }
  [ -e "$SYSROOT/usr/lib/libcrypt.so.1" ] \
    || { echo "glibc: $SYSROOT/usr/lib/libcrypt.so.1 missing"; FAIL=1; return 1; }
  # Into lib64, NOT usr/lib: the loader's default search dirs are
  # /lib64 + /usr/lib64 only (verify run 8 — /usr/lib/libcrypt.so.1
  # was installed yet invisible to the loader, PID 1 died).
  cp -L "$SYSROOT/usr/lib/libcrypt.so.1" "$dir/lib64/" \
    || { echo "glibc: libcrypt copy failed"; FAIL=1; return 1; }
  [ -e /usr/lib/x86_64-linux-gnu/libgcc_s.so.1 ] \
    || { echo "glibc: host libgcc_s.so.1 missing"; FAIL=1; return 1; }
  cp -L /usr/lib/x86_64-linux-gnu/libgcc_s.so.1 "$dir/lib64/" \
    || { echo "glibc: libgcc_s copy failed"; FAIL=1; return 1; }
  chmod 755 "$dir/lib64/"*
  printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
  $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
    -o "$REPO_WORK/${name}_${ver}_x86_64.drac" \
    > "$REPO_WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$REPO_WORK/build-$name-$ver.log"; FAIL=1; return 1; }
  echo "built $name $ver: $(stat -c %s "$REPO_WORK/${name}_${ver}_x86_64.drac") bytes" | tee -a "$LOG"
  # Fail fast if the closure is incomplete: the exact files the
  # installed root failed to exec without. (zstd here is the
  # sysroot-zstd shim made at the top of the repo section — the
  # host has no zstd binary.)
  "$REPO_WORK/bin/zstd" -d -c "$REPO_WORK/${name}_${ver}_x86_64.drac" 2>/dev/null | tar t 2>/dev/null > "$REPO_WORK/glibc-contents.txt" \
    || { echo "glibc: cannot list package contents"; FAIL=1; return 1; }
  for need in lib64/ld-linux-x86-64.so.2 lib64/libc.so.6 lib64/libgcc_s.so.1 lib64/libm.so.6 lib64/libcrypt.so.1; do
    grep -qx -e "./$need" -e "$need" "$REPO_WORK/glibc-contents.txt" \
      || { echo "glibc package is missing $need"; FAIL=1; return 1; }
  done
  rm -rf "$dir"
}
mkpkg_util_linux() { # the disk tools every installed Core needs.
  # Verify run 10 (2026-11-28): the installed root had NO blkid at
  # all (the driver check "blkid resolves installed root UUID"
  # failed `dracsh: blkid: command not found`), and the run-9 debt
  # is the same gap for swap: no mkswap/swapon/swapoff anywhere, so
  # zram.service fails (oneshot, exit 1) on every installed boot.
  # The live rootfs stages these same tools from the Phase 4
  # util-linux 2.42.4 rebuild (m5-blkid-rebuild.sh), but no Core
  # package ever shipped them — the installed root is not the live
  # rootfs. Package the tools + their library closure here, from
  # the same staging tree, so the installed system gets them.
  local name="util-linux" ver="2.42.4" # dracpkg versions are X.Y.Z
  local src="$UTIL_SRC" # build/phase4/staging/storage (set below)
  local dir="$REPO_WORK/src-$name-$ver"
  [ -d "$src" ] || { echo "util-linux: staging $src missing (run build/phase9/m5-blkid-rebuild.sh first)"; FAIL=1; return 1; }
  rm -rf "$dir"; mkdir -p "$dir/sbin" "$dir/usr/bin" "$dir/usr/sbin" "$dir/lib64" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"util-linux 2.42.4 disk tools (blkid, wipefs, mkswap, swapon, swapoff, blockdev, findmnt, lsblk) + their library closure - the tools the installed system needs to see its own disks and swap\""
    echo "license = \"GPL-2.0-or-later\""
  } > "$dir/manifest.toml"
  # v1 manifests are printable-ASCII-only (run 12: an em-dash
  # cost a whole repo). Fail fast here.
  LC_ALL=C grep -q '[^ -~]' "$dir/manifest.toml" \
    && { echo "util-linux: manifest.toml is not printable ASCII (dracpkg v1 manifests are ASCII-only)"; FAIL=1; return 1; }
  # Binaries, at the paths the live rootfs already proves:
  # dracinit execs /usr/bin/blkid, PATH-resolved blkid is /sbin,
  # wipefs lives at /usr/sbin on the live media, the swap tools at
  # util-linux's default --sbindir (/sbin).
  for spec in "sbin/blkid:sbin/blkid" "sbin/blkid:usr/bin/blkid" "sbin/wipefs:usr/sbin/wipefs" "sbin/mkswap:sbin/mkswap" "sbin/swapon:sbin/swapon" "sbin/swapoff:sbin/swapoff" "sbin/blockdev:sbin/blockdev" "bin/findmnt:usr/bin/findmnt" "bin/lsblk:usr/bin/lsblk"; do
    local from="${spec%%:*}" to="${spec#*:}"
    [ -x "$src/$from" ] || { echo "util-linux: staging tool missing: $src/$from"; FAIL=1; return 1; }
    cp -L "$src/$from" "$dir/$to" \
      || { echo "util-linux: copy failed: $from -> $to"; FAIL=1; return 1; }
    chmod 755 "$dir/$to"
  done
  # Library closure, computed from the packaged binaries (never
  # hard-coded): every NEEDED entry that the glibc package does
  # not already supply must land in this package's lib64, flattened
  # like mkpkg_glibc (the loader searches /lib64 + /usr/lib64
  # only). The closure is transitive — libblkid itself needs
  # libuuid — so repeat until no new library appears.
  local lib="" found="" changed=1 guard=0
  while [ "$changed" -eq 1 ] && [ "$guard" -lt 10 ]; do
    guard=$((guard + 1)); changed=0
    for f in "$dir"/sbin/* "$dir"/usr/bin/* "$dir"/usr/sbin/* "$dir"/lib64/*; do
      [ -f "$f" ] || continue
      for lib in $(readelf -d "$f" 2>/dev/null | awk '/NEEDED/ {gsub(/[][]/, "", $5); print $5}'); do
        case "$lib" in
          ld-linux-x86-64.so.2|libc.so.6|libm.so.6|libgcc_s.so.1|libcrypt.so.1) continue ;;
        esac
        [ -e "$dir/lib64/$lib" ] && continue
        found=""
        # Same search order as the live-rootfs copy_lib above:
        # staging first, then the sysroot, then the host multiarch
        # dir (the glibc package already ships host libgcc_s this
        # way; lsblk's libtinfo.so.6 only exists there).
        for d in "$src/usr/lib64" "$src/lib64" "$SYSROOT/lib64" "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib" "/usr/lib/x86_64-linux-gnu"; do
          [ -e "$d/$lib" ] && { found="$d/$lib"; break; }
        done
        [ -n "$found" ] || { echo "util-linux: no source for NEEDED $lib (wanted by $f)"; FAIL=1; return 1; }
        cp -L "$found" "$dir/lib64/$lib" \
          || { echo "util-linux: lib copy failed: $lib"; FAIL=1; return 1; }
        chmod 755 "$dir/lib64/$lib"
        echo "  util-linux lib $lib <- $found" | tee -a "$LOG"
        changed=1
      done
    done
  done
  [ "$guard" -lt 10 ] || { echo "util-linux: library closure did not settle"; FAIL=1; return 1; }
  printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
  $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
    -o "$REPO_WORK/${name}_${ver}_x86_64.drac" \
    > "$REPO_WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$REPO_WORK/build-$name-$ver.log"; FAIL=1; return 1; }
  echo "built $name $ver: $(stat -c %s "$REPO_WORK/${name}_${ver}_x86_64.drac") bytes" | tee -a "$LOG"
  # Fail fast if the tools did not survive the package build: the
  # exact files the installed root failed without (verify run 10).
  "$REPO_WORK/bin/zstd" -d -c "$REPO_WORK/${name}_${ver}_x86_64.drac" 2>/dev/null | tar t 2>/dev/null > "$REPO_WORK/util-linux-contents.txt" \
    || { echo "util-linux: cannot list package contents"; FAIL=1; return 1; }
  for need in usr/bin/blkid sbin/blkid usr/sbin/wipefs sbin/mkswap sbin/swapon sbin/swapoff sbin/blockdev usr/bin/findmnt usr/bin/lsblk; do
    grep -qx -e "./$need" -e "$need" "$REPO_WORK/util-linux-contents.txt" \
      || { echo "util-linux package is missing $need"; FAIL=1; return 1; }
  done
  # Every packaged binary's NEEDED closure must be satisfiable
  # from this package's lib64 + the glibc package's closure —
  # checked against the built .drac, not the staging tree.
  for f in sbin/blkid sbin/mkswap sbin/swapon sbin/swapoff sbin/blockdev usr/bin/findmnt usr/bin/lsblk; do
    local tmp; tmp=$(mktemp -d)
    # dracpkg stores payload paths without a "./" prefix, but
    # tolerate either form when extracting for the NEEDED check.
    { "$REPO_WORK/bin/zstd" -d -c "$REPO_WORK/${name}_${ver}_x86_64.drac" 2>/dev/null | tar x -C "$tmp" "$f" 2>/dev/null; } \
      || { "$REPO_WORK/bin/zstd" -d -c "$REPO_WORK/${name}_${ver}_x86_64.drac" 2>/dev/null | tar x -C "$tmp" "./$f" 2>/dev/null; } \
      || { echo "util-linux: cannot extract $f from the package"; FAIL=1; rm -rf "$tmp"; return 1; }
    for lib in $(readelf -d "$tmp/$f" 2>/dev/null | awk '/NEEDED/ {gsub(/[][]/, "", $5); print $5}'); do
      case "$lib" in
        ld-linux-x86-64.so.2|libc.so.6|libm.so.6|libgcc_s.so.1|libcrypt.so.1) continue ;;
      esac
      grep -qx -e "./lib64/$lib" -e "lib64/$lib" "$REPO_WORK/util-linux-contents.txt" \
        || { echo "util-linux package is missing lib64/$lib (needed by $f)"; FAIL=1; }
    done
    rm -rf "$tmp"
  done
  rm -rf "$dir"
}
rm -f "$WORK/repo-build.log"
CORE_PKGS=""
# glibc first: every Core binary links it, and the installed root
# cannot exec anything without it (verify run 7). It joins
# drac-core, so the installer pulls it with the group.
mkpkg_glibc || { echo "glibc package build failed"; FAIL=1; }
cp "$REPO_WORK/glibc_2.44.0_x86_64.drac" "$REPO/stable/x86_64/pool/" 2>/dev/null \
  || { echo "glibc .drac missing after build"; FAIL=1; }
CORE_PKGS="$CORE_PKGS glibc"
# util-linux second: the disk tools (verify run 10). Same staging
# tree the live rootfs stages blkid/wipefs from; it joins drac-core
# with the group, so the installer pulls it.
UTIL_SRC=~/dracos/build/phase4/staging/storage
mkpkg_util_linux || { echo "util-linux package build failed"; FAIL=1; }
cp "$REPO_WORK/util-linux_2.42.4_x86_64.drac" "$REPO/stable/x86_64/pool/" 2>/dev/null \
  || { echo "util-linux .drac missing after build"; FAIL=1; }
CORE_PKGS="$CORE_PKGS util-linux"
# dracinit's service units: the package must ship them, or the
# installed root has no /etc/dracinit/services and multi-user.target
# can never start (verify run 7: the installed /etc held no
# dracinit dir at all — the units only ever lived in the live
# initramfs, staged by the builder from this same etc/ tree).
UNITS_DIR=~/dracos/etc/dracinit/services
for u in core.target multi-user.target dracdev.service dracdod.service zram.service getty-console.service getty-tty1.service; do
  [ -f "$UNITS_DIR/$u" ] || { echo "M5-UNITS-MISSING: $UNITS_DIR/$u"; FAIL=1; }
done
for spec in "dracinit:sbin/dracinit" "dracgetty:sbin/dracgetty" "draclogin:sbin/draclogin" "dracdev:sbin/dracdev" "dracsh:bin/dracsh" "drac-coreutils:usr/bin/drac-coreutils" "dracpkg:usr/bin/dracpkg" "dracnet:usr/bin/dracnet" "dracdisk:usr/bin/dracdisk" "draclog:usr/bin/draclog" "dracbuild:usr/bin/dracbuild" "drackey:usr/bin/drackey" "dracpol:usr/bin/dracpol" "dracbox:usr/bin/dracbox" "dracdo:usr/bin/dracdo" "dracdod:sbin/dracdod"; do
  name="${spec%%:*}"; dest="${spec#*:}"
  [ -x "$BIN/$name" ] || { echo "sysroot binary missing: $BIN/$name"; FAIL=1; continue; }
  if [ "$name" = "drac-coreutils" ]; then
    mkpkg_coreutils || continue
  elif [ "$name" = "dracinit" ]; then
    mkpkg "$name" 0.1.0 "$BIN/$name" "$dest" "$UNITS_DIR" "etc/dracinit/services" || continue
  else
    mkpkg "$name" 0.1.0 "$BIN/$name" "$dest" || continue
  fi
  cp "$REPO_WORK/${name}_0.1.0_x86_64.drac" "$REPO/stable/x86_64/pool/"
  CORE_PKGS="$CORE_PKGS $name"
done
# Verify run 9: dracdod.service ExecStart=/sbin/dracdod, but the
# package used to install the daemon at usr/sbin/dracdod, so the
# service died exit 127 on every installed boot (the live rootfs
# stages it at /sbin, which is why the live boot never showed it).
# The dest above is sbin now; fail fast if the package disagrees.
"$REPO_WORK/bin/zstd" -d -c "$REPO_WORK/dracdod_0.1.0_x86_64.drac" 2>/dev/null | tar t 2>/dev/null > "$REPO_WORK/dracdod-contents.txt" \
  || { echo "dracdod: cannot list package contents"; FAIL=1; }
grep -qx -e "./sbin/dracdod" -e "sbin/dracdod" "$REPO_WORK/dracdod-contents.txt" \
  || { echo "dracdod package is missing sbin/dracdod (unit ExecStart=/sbin/dracdod)"; FAIL=1; }
TUI_PKGS=""
for spec in "dracfm-tui:usr/bin/dracfm-tui" "dracedit:usr/bin/dracedit" "dracmon-tui:usr/bin/dracmon-tui" "dracsettings-tui:usr/bin/dracsettings-tui"; do
  name="${spec%%:*}"; dest="${spec#*:}"
  [ -x "$BIN/$name" ] || { echo "sysroot binary missing: $BIN/$name"; FAIL=1; continue; }
  mkpkg "$name" 0.1.0 "$BIN/$name" "$dest" || continue
  cp "$REPO_WORK/${name}_0.1.0_x86_64.drac" "$REPO/stable/x86_64/pool/"
  TUI_PKGS="$TUI_PKGS $name"
done
# groups.toml is repo data: the REAL drac-core + drac-tui groups,
# members byte-sorted (repo-index requires strictly increasing
# members).
CORE_SORTED=$(printf '%s\n' $CORE_PKGS | sort | sed 's/^/"/;s/$/"/' | paste -sd, -)
TUI_SORTED=$(printf '%s\n' $TUI_PKGS | sort | sed 's/^/"/;s/$/"/' | paste -sd, -)
cat > "$REPO/stable/x86_64/groups.toml" <<EOF
# dracOS package groups — Phase 9 M5 live media (real groups).
[drac-core]
packages = [$CORE_SORTED]
[drac-tui]
packages = [$TUI_SORTED]
EOF
echo "CORE:$CORE_PKGS" | tee -a "$LOG"
echo "TUI:$TUI_PKGS" | tee -a "$LOG"
$DRACPKG_RUN repo-index "$REPO/stable/x86_64" --key "$KEY" \
  --channel stable --generated 2026-11-27 \
  > "$REPO_WORK/repo-index.log" 2>&1 || { echo "repo-index failed:"; cat "$REPO_WORK/repo-index.log"; FAIL=1; }
grep -q "groups.*signed" "$REPO_WORK/repo-index.log" || { echo "repo-index did not sign groups.toml:"; cat "$REPO_WORK/repo-index.log"; FAIL=1; }
$DRACPKG_RUN verify-index "$REPO/stable/x86_64/index.json" --pubkey "$PUB" \
  > "$REPO_WORK/verify-index.log" 2>&1 || { echo "verify-index failed:"; cat "$REPO_WORK/verify-index.log"; FAIL=1; }
$DRACPKG_RUN verify-groups "$REPO/stable/x86_64/groups.toml" --pubkey "$PUB" \
  > "$REPO_WORK/verify-groups.log" 2>&1 || { echo "verify-groups failed:"; cat "$REPO_WORK/verify-groups.log"; FAIL=1; }
REPO_COUNT=$(python3 -c "import json;print(len(json.load(open('$REPO/stable/x86_64/index.json'))['packages']))")
echo "M5-REPO-PACKAGES=$REPO_COUNT (index signed + verified, groups signed + verified)" | tee -a "$LOG"
[ "$REPO_COUNT" -eq 22 ] || { echo "M5-REPO-COUNT-FAIL: expected 22 packages, got $REPO_COUNT"; FAIL=1; }
# Fail fast here: run 11 carried on past a broken repo and pressed
# an ISO whose on-media repo had no signed index (20 .drac, no
# glibc) — an ISO that can never install offline. A bad repo must
# stop the build, not ship inside a green-looking ISO.
[ "$FAIL" -ne 0 ] && { echo "M5-BUILD-EXIT=$FAIL (repo failed, ISO not built)"; exit "$FAIL"; }

# --- ISO tree: kernel + live initramfs + GRUB trees + repo -----
mkdir -p "$ISO_ROOT/boot/grub/i386-pc" "$ISO_ROOT/EFI" "$ISO_ROOT/usr/share/dracos/grub"
cp "$KERNEL_IMG" "$ISO_ROOT/boot/vmlinuz-6.18.65-dracos"
cp "$OUT/initramfs-live-6.18.65-dracos.cpio.gz" "$ISO_ROOT/boot/initrd.img-6.18.65-dracos"
cp -a "$GRUB_PC" "$ISO_ROOT/usr/share/dracos/grub/pc"
cp -a "$GRUB_EFI" "$ISO_ROOT/usr/share/dracos/grub/efi"
printf 'dracOS live media 0.1.0\nBuilt %s (Phase 9 M5).\nKernel 6.18.65-dracos. Boot to the installer on tty1;\nrescue shell on tty2. Packages: signed on-media repo /repo.\n' "$(date -u +%FT%TZ)" > "$ISO_ROOT/dracos-live.txt"
# One grub.cfg serves both firmwares: it finds the ISO by its
# volume label (DRACOS_LIVE) and boots the live target. The serial
# console is on the cmdline so the QEMU driver can watch the boot
# (the installed cmdline is untouched — this is the live media's
# own config).
cat > "$ISO_ROOT/boot/grub/grub.cfg" <<'EOF'
set timeout=5
set default=0
search --no-floppy --label DRACOS_LIVE --set=isocd
menuentry 'dracOS Live (installer)' {
    linux ($isocd)/boot/vmlinuz-6.18.65-dracos dracos.target=live.target console=ttyS0 ro
    initrd ($isocd)/boot/initrd.img-6.18.65-dracos
}
EOF
# BIOS El Torito image: our GRUB 2.14 i386-pc build, prefix on the
# CD's /boot/grub (where grub.cfg + normal.mod live).
"$GRUB_PC/bin/grub-mkimage" -O i386-pc-eltorito -p '(cd)/boot/grub' \
  -o "$ISO_ROOT/boot/grub/i386-pc/eltorito.img" \
  biosdisk iso9660 part_gpt part_msdos search search_label normal linux configfile echo \
  > /tmp/p9m5-eltorito.out 2>&1
ELTORITO_RC=$?
echo "M5-ELTORITO-EXIT=$ELTORITO_RC" | tee -a "$LOG"
[ "$ELTORITO_RC" -ne 0 ] && { cat /tmp/p9m5-eltorito.out; FAIL=1; }
# UEFI image: our GRUB 2.14 x86_64-efi build — the M4 module list
# plus iso9660 + search_label so the config can find the ISO by
# label. The config is EMBEDDED (-c embedded-uefi.cfg): it searches
# for the ISO by its DRACOS_LIVE label and loads /boot/grub/grub.cfg
# off it, whatever device the firmware booted from. The run-6 image
# used prefix /EFI/dracos and dropped to the grub> prompt (GRUB's
# root is not the El Torito image — verified live 2026-11-28), and
# prefix (cd)/boot/grub fails the same way (on EFI the first CD-ROM
# is (cd0), not (cd)). The embedded search was verified the same day
# with the run-6 prefix still in place, so it does the work; the
# -p prefix is (cd0)/boot/grub as a fallback (also verified working
# on its own). The ESP still carries a copy of grub.cfg at
# /EFI/dracos/grub.cfg alongside grubx64.efi (same embedded config
# in that copy, so it finds the ISO by label too).
"$GRUB_EFI/bin/grub-mkimage" -O x86_64-efi -p '(cd0)/boot/grub' \
  -c "$PWD/embedded-uefi.cfg" \
  -o "$WORK/BOOTX64.EFI" \
  part_gpt part_msdos fat ext2 btrfs xfs normal linux search search_fs_uuid configfile chain echo iso9660 search_label \
  > /tmp/p9m5-bootx64.out 2>&1
BOOTX64_RC=$?
echo "M5-BOOTX64-EXIT=$BOOTX64_RC" | tee -a "$LOG"
[ "$BOOTX64_RC" -ne 0 ] && { cat /tmp/p9m5-bootx64.out; FAIL=1; }
head -c 2 "$WORK/BOOTX64.EFI" | grep -q MZ || { echo "M5-BOOTX64-MZ-FAIL: BOOTX64.EFI has no MZ header"; FAIL=1; }
# ESP image (64 MB FAT32): EFI/BOOT/BOOTX64.EFI (fallback path the
# firmware finds) + EFI/dracos/grub.cfg (the prefix's config).
# 64 MB, NOT 32: FAT32 needs >= 65525 clusters and mformat -F
# refused the 32 MB image with "Too few clusters for 32 bit fat"
# (run 2) — the failure then left a zero-filled esp.img in the ISO
# while xorriso still exited 0, so a bad ESP must fail the build
# here, fast, instead of continuing.
dd if=/dev/zero of="$WORK/esp.img" bs=1M count=64 2>/dev/null
mformat -i "$WORK/esp.img" -F :: > /tmp/p9m5-mformat.out 2>&1
MFORMAT_RC=$?
echo "M5-MFORMAT-EXIT=$MFORMAT_RC" | tee -a "$LOG"
[ "$MFORMAT_RC" -ne 0 ] && { cat /tmp/p9m5-mformat.out; echo "M5-ESP-FAIL: cannot format the ESP image"; exit 1; }
ESP_RC=0
mmd -i "$WORK/esp.img" ::/EFI || ESP_RC=1
mmd -i "$WORK/esp.img" ::/EFI/BOOT || ESP_RC=1
mmd -i "$WORK/esp.img" ::/EFI/dracos || ESP_RC=1
mcopy -i "$WORK/esp.img" "$WORK/BOOTX64.EFI" ::/EFI/BOOT/BOOTX64.EFI || ESP_RC=1
mcopy -i "$WORK/esp.img" "$WORK/BOOTX64.EFI" ::/EFI/dracos/grubx64.efi || ESP_RC=1
mcopy -i "$WORK/esp.img" "$ISO_ROOT/boot/grub/grub.cfg" ::/EFI/dracos/grub.cfg || ESP_RC=1
echo "M5-ESP-FILL-EXIT=$ESP_RC" | tee -a "$LOG"
[ "$ESP_RC" -ne 0 ] && { echo "M5-ESP-FAIL: could not populate the ESP image"; exit 1; }
cp "$WORK/esp.img" "$ISO_ROOT/EFI/esp.img"
echo "ESP image: $(du -h "$ISO_ROOT/EFI/esp.img" | cut -f1), BOOTX64.EFI $(stat -c %s "$WORK/BOOTX64.EFI") bytes" | tee -a "$LOG"

# --- xorriso: hybrid BIOS (El Torito) + UEFI (El Torito) + GPT --
ISO_OUT="$OUT/dracos-live-0.1.0-x86_64.iso"
xorriso -as mkisofs -V DRACOS_LIVE -J -R \
  -b boot/grub/i386-pc/eltorito.img -no-emul-boot -boot-load-size 4 -boot-info-table \
  -eltorito-alt-boot -e EFI/esp.img -no-emul-boot \
  -isohybrid-gpt-basdat \
  -o "$ISO_OUT" "$ISO_ROOT" > /tmp/p9m5-xorriso.out 2>&1
XORRISO_RC=$?
tail -3 /tmp/p9m5-xorriso.out
echo "M5-XORRISO-EXIT=$XORRISO_RC" | tee -a "$LOG"
[ "$XORRISO_RC" -ne 0 ] && FAIL=1
ISO_BYTES=$(stat -c %s "$ISO_OUT" 2>/dev/null || echo 0)
echo "M5-ISO-BYTES=$ISO_BYTES ($(du -h "$ISO_OUT" | cut -f1))" | tee -a "$LOG"
[ "$ISO_BYTES" -gt 0 ] || { echo "M5-ISO-EMPTY"; FAIL=1; }
[ "$ISO_BYTES" -le 1610612736 ] || { echo "M5-ISO-SIZE-FAIL: over the 1.5 GB budget"; FAIL=1; }
# ISO structure checks: both El Torito entries present, the boot
# files + all 22 repo packages readable in the image, GPT hybrid.
xorriso -indev "$ISO_OUT" -report_el_torito as_mkisofs > /tmp/p9m5-eltorito-report.out 2>&1
grep -q "eltorito.img" /tmp/p9m5-eltorito-report.out || { echo "M5-ELTORITO-REPORT-FAIL: BIOS boot image not in El Torito catalog"; cat /tmp/p9m5-eltorito-report.out; FAIL=1; }
grep -q "esp.img" /tmp/p9m5-eltorito-report.out || { echo "M5-ELTORITO-REPORT-FAIL: UEFI boot image not in El Torito catalog"; cat /tmp/p9m5-eltorito-report.out; FAIL=1; }
echo "M5-ELTORITO-REPORT-OK (BIOS + UEFI boot images in the catalog)" | tee -a "$LOG"
# xorriso -find prints each match as a quoted path ('/repo/...drac'),
# so grep -c '\.drac$' can never match (the line ends with a quote)
# — run 2 counted 0 although all 20 packages were in the ISO.
# Count the output lines instead (verified live against the run-2
# ISO: 20).
ISO_DRAC_COUNT=$(xorriso -indev "$ISO_OUT" -find /repo -name '*.drac' 2>/dev/null | wc -l)
echo "M5-ISO-DRAC-COUNT=$ISO_DRAC_COUNT (expect 22)" | tee -a "$LOG"
[ "$ISO_DRAC_COUNT" -eq 22 ] || { echo "M5-ISO-DRAC-FAIL"; FAIL=1; }
# GRUB tree shape (the run-3 lesson): a stale $ISO_ROOT once nested
# the trees as grub/pc/pc + grub/efi/efi (+102 MB). The wipe above
# prevents it, but assert the shape here — the El Torito / .drac /
# GPT checks cannot see a duplicated tree.
NESTED_PC=$(xorriso -indev "$ISO_OUT" -find /usr/share/dracos/grub/pc/pc -type f 2>/dev/null | wc -l)
NESTED_EFI=$(xorriso -indev "$ISO_OUT" -find /usr/share/dracos/grub/efi/efi -type f 2>/dev/null | wc -l)
echo "M5-ISO-NESTED pc/pc=$NESTED_PC efi/efi=$NESTED_EFI (expect 0/0)" | tee -a "$LOG"
[ "$NESTED_PC" -eq 0 ] && [ "$NESTED_EFI" -eq 0 ] || { echo "M5-ISO-NESTED-FAIL: duplicated GRUB tree in the ISO"; FAIL=1; }
sgdisk -p "$ISO_OUT" > /tmp/p9m5-sgdisk.out 2>&1
grep -q "GPT" /tmp/p9m5-sgdisk.out || { echo "M5-GPT-HYBRID-FAIL: no GPT on the ISO"; cat /tmp/p9m5-sgdisk.out; FAIL=1; }
echo "M5-GPT-HYBRID-OK" | tee -a "$LOG"

echo "M5-BUILD-EXIT=$FAIL" | tee -a "$LOG"
exit $FAIL
