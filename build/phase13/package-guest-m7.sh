#!/bin/bash
# dracOS Phase 13 M7 (gate item 6) — package the sysroot-built GUI
# stack into a guest test initramfs (x86_64, plain serial boot, no
# compositor hardware — dracwm runs headless Pixman in the guest).
#
# Base: the Phase 8 TUI rootfs staging (rootfs-p8/x86_64, 77M, full drac
# userland) — copied, NOT modified in place. The p8 staging predates the
# Phase 10 M5 rootfs-ownership normalize fix, so this TEST image inherits
# that defect; it runs as root in a throwaway QEMU guest and is never a
# deliverable — recorded as known debt, not a blocker.
#
# Packaged on top of the base (all from the current sysroot build —
# this is the M6 point: the guest proves the sysroot-built stack runs
# on the real dracOS userland, not the host debug binaries):
#   /usr/bin/dracwm /usr/bin/dracwm-test-client /usr/bin/dracdesk
#   /usr/bin/dracfm-gui /usr/bin/dracterm /usr/bin/dracstore-gui
#   /usr/bin/dracsettings-gui /usr/bin/dracnotifyd + the 18
#   Phase 13 GUI apps (calc/edit/image/archive/task/log/disk/
#   update/backup/keychain/net/cal/contacts/clip/font/shot/
#   media/pdf) — stripped sysroot release binaries (glibc
#   2.44-linked; the guest libc is 2.44)
#   /lib64/<closure>    — the GUI .so closure from the sysroot
#                         (sysroot/x86_64/usr/lib/x86_64-linux-gnu),
#                         minus any soname the staging already
#                         provides anywhere in lib64/usr/lib/usr/lib64
#                         (never overwrite a guest-provided lib with a
#                         host copy — the M3S3 rule)
#   /usr/share/fonts/.../DejaVuSans.ttf + DejaVuSansMono.ttf
#   /usr/share/X11/xkb  — xkb keymap database (M4 step 3 fix:
#                         without it dracwm segfaults in libxkbcommon
#                         when the seat keyboard is created)
#   /usr/share/zoneinfo — the host tzdata tree (M7 gate work,
#                         closes the Phase 12 D5 debt) + /etc/localtime
#                         symlink -> Asia/Karachi, so the guest clock
#                         reads local time instead of UTC
#
# The guest driver (test-p13m7-guest.py) runs `dracwm --session-test`
# (compositor + 3 test-client windows) and `dracwm --desk-test`
# (compositor + dracdesk --live shell, marker launch proof), the
# 18 Phase 13 GUI --selftest smokes, live session tests for a
# representative subset (calc/image/task/update/cal), the btrfs
# backup proof (a virtio-blk volume with real snapshots, mounted
# at the backup test dir with DRACWM_BACKUP_TEST_KEEP_DIR=1),
# and the tzdata clock proof — and extracts the frames over serial
# as base64.
#
# Usage: package-guest-m7.sh   (foreground, ~1-2 min)
# Output: images/x86_64/initramfs-p13m7-6.18.65-dracos.cpio.gz
# Log: build/phase13/p13m7-package.log
# Also creates: images/x86_64/btrfs-p13m7.img (128 MB btrfs volume
# for the guest backup proof — see step 7c).
set -u
cd ~/dracos
LOG=build/phase13/p13m7-package.log
mkdir -p build/phase13 images/x86_64
exec > >(tee "$LOG") 2>&1
echo "=== p13m7 package started $(date -u +%FT%TZ) ==="

SRC=rootfs-p8/x86_64
STAGE=build/phase13/rootfs-p13m7
OUT=images/x86_64/initramfs-p13m7-6.18.65-dracos.cpio.gz
SYSROOT=$HOME/dracos/sysroot/x86_64
CLOSURE=$SYSROOT/usr/lib/x86_64-linux-gnu

[ -d "$SRC" ] || { echo "FAIL: base staging $SRC missing"; exit 1; }
[ -d "$CLOSURE" ] || { echo "FAIL: sysroot GUI closure missing: $CLOSURE"; exit 1; }
for b in dracwm dracwm-test-client dracdesk dracfm-gui dracterm dracstore-gui dracsettings-gui dracnotifyd draccalc-gui dracedit-gui dracimage-gui dracarchive-gui dractask-gui draclog-gui dracdisk-gui dracupdate-gui dracbackup-gui drackey-gui dracnet-gui draccal-gui draccontacts-gui dracclip-gui dracfont-gui dracshot-gui dracmedia-gui dracpdf-gui; do
  [ -x "target-sysroot/release/$b" ] || { echo "FAIL: target-sysroot/release/$b missing (run the sysroot build first)"; exit 1; }
done
[ -f /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf ] || { echo "FAIL: DejaVuSans.ttf missing on host"; exit 1; }
[ -f /usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf ] || { echo "FAIL: DejaVuSansMono.ttf missing on host"; exit 1; }
[ -d /usr/share/X11/xkb ] || { echo "FAIL: /usr/share/X11/xkb missing on host"; exit 1; }
which cpio gzip readelf strip sudo mkfs.btrfs truncate >/dev/null 2>&1 || { echo "FAIL: cpio/gzip/readelf/strip/sudo/mkfs.btrfs/truncate missing"; exit 1; }
sudo -n true 2>/dev/null || { echo "FAIL: passwordless sudo unavailable"; exit 1; }

# 1. Copy the base staging (sudo: staging holds root-owned dirs, so a
#    plain rm cannot clear a previous staging — the M4 lesson).
sudo -n rm -rf "$STAGE" || { echo "FAIL: cannot clear staging $STAGE"; exit 1; }
sudo -n cp -a "$SRC" "$STAGE" || { echo "FAIL: cp -a staging"; exit 1; }
echo "staging copied: $(du -sh "$STAGE" | cut -f1)"

# 2. Guest-provided libs must already exist in the staging tree — never
#    overwrite them with host copies.
for g in ld-linux-x86-64.so.2 libc.so.6 libm.so.6 libgcc_s.so.1; do
  [ -e "$STAGE/lib64/$g" ] || { echo "FAIL: guest is missing $g in lib64"; exit 1; }
done
echo "guest-provided libs present (ld-linux, libc, libm, libgcc_s)"

# The desk test's launched app runs `#!/bin/sh` + `touch`: both must
# exist in the guest userland (the p8 rootfs carries them). NOTE: the
# staging's /bin/sh and /bin/touch are ABSOLUTE symlinks (-> /bin/dracsh
# and -> /usr/bin/drac-coreutils), so a bare `[ -e ]` follows them
# against the HOST root and fails — test the link itself plus the
# target inside the staging.
for l in "bin/sh bin/dracsh" "bin/touch usr/bin/drac-coreutils"; do
  set -- $l
  { [ -L "$STAGE/$1" ] || [ -e "$STAGE/$1" ]; } || { echo "FAIL: guest has no /$1 (desk marker launch needs it)"; exit 1; }
  [ -e "$STAGE/$2" ] || { echo "FAIL: guest link /$1 target /$2 missing in staging"; exit 1; }
done
echo "guest /bin/sh (-> dracsh) + touch (-> drac-coreutils) present (desk marker launch)"

# 3. Stripped sysroot binaries into place (debug symbols stay in
#    target-sysroot/release).
strip_copy() {
  local src="$1" dest="$2"
  cp "$src" /tmp/dracos-guest-strip
  strip /tmp/dracos-guest-strip
  echo "$(basename "$src") stripped: $(du -h /tmp/dracos-guest-strip | cut -f1) (release was $(du -h "$src" | cut -f1))"
  sudo -n cp /tmp/dracos-guest-strip "$STAGE$dest"
  sudo -n chmod 0755 "$STAGE$dest"
  rm -f /tmp/dracos-guest-strip
}
for b in dracwm dracwm-test-client dracdesk dracfm-gui dracterm dracstore-gui dracsettings-gui dracnotifyd draccalc-gui dracedit-gui dracimage-gui dracarchive-gui dractask-gui draclog-gui dracdisk-gui dracupdate-gui dracbackup-gui drackey-gui dracnet-gui draccal-gui draccontacts-gui dracclip-gui dracfont-gui dracshot-gui dracmedia-gui dracpdf-gui; do
  strip_copy "target-sysroot/release/$b" "/usr/bin/$b"
done

# 4. GUI .so closure from the sysroot closure dir, minus any soname
#    the staging already provides in any of its lib dirs (the M3S3
#    never-overwrite rule — a host copy must never shadow a guest lib,
#    since LD_LIBRARY_PATH=/lib64 wins at runtime in the guest).
staging_has() {
  local soname="$1"
  for d in "$STAGE/lib64" "$STAGE/usr/lib64" "$STAGE/usr/lib" "$STAGE/lib"; do
    [ -e "$d/$soname" ] && return 0
  done
  return 1
}
n_copied=0; n_skipped=0
for lib in "$CLOSURE"/*.so.*; do
  base=$(basename "$lib")
  if staging_has "$base"; then
    echo "  skip (staging already provides): $base"
    n_skipped=$((n_skipped+1)); continue
  fi
  sudo -n cp -L "$lib" "$STAGE/lib64/$base" || { echo "FAIL: copying $lib"; exit 1; }
  echo "  copied: $base <- $lib"
  n_copied=$((n_copied+1))
done
echo "closure libs copied: $n_copied, skipped (staging-provided): $n_skipped"

# 5. Verify every NEEDED entry of each staged binary resolves in the
#    staging tree (lib64 first — the driver's LD_LIBRARY_PATH — then
#    the staging's own lib dirs), and that no staged binary requires
#    a GLIBC above the guest's 2.44.
missing=0
for staged in /usr/bin/dracwm /usr/bin/dracwm-test-client /usr/bin/dracdesk /usr/bin/dracfm-gui /usr/bin/dracterm /usr/bin/dracstore-gui /usr/bin/dracsettings-gui /usr/bin/dracnotifyd /usr/bin/draccalc-gui /usr/bin/dracedit-gui /usr/bin/dracimage-gui /usr/bin/dracarchive-gui /usr/bin/dractask-gui /usr/bin/draclog-gui /usr/bin/dracdisk-gui /usr/bin/dracupdate-gui /usr/bin/dracbackup-gui /usr/bin/drackey-gui /usr/bin/dracnet-gui /usr/bin/draccal-gui /usr/bin/draccontacts-gui /usr/bin/dracclip-gui /usr/bin/dracfont-gui /usr/bin/dracshot-gui /usr/bin/dracmedia-gui /usr/bin/dracpdf-gui; do
  for need in $(readelf -d "$STAGE$staged" | grep NEEDED | sed 's/.*\[\(.*\)\]/\1/'); do
    if staging_has "$need"; then
      echo "  NEEDED ok: $staged needs $need"
    else
      echo "  NEEDED MISSING: $staged needs $need"
      missing=$((missing+1))
    fi
  done
  max=$(readelf -V "$STAGE$staged" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
  echo "  GLIBC max: $staged -> $max"
  case "$max" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: $staged requires $max > guest 2.44"; exit 1;; esac
done
[ "$missing" -eq 0 ] || { echo "FAIL: $missing NEEDED libs unresolved"; exit 1; }

# 5b. Full transitive load check + closure completion with the
#     sysroot loader (the same glibc 2.44 the guest runs). The
#     loader's --list resolves every NEEDED entry, direct and
#     transitive — but it ALSO consults the host /etc/ld.so.cache,
#     so a lib that resolves from a host path is a lib the guest
#     does NOT have (guest run 1 proved this: dracwm failed with
#     `libzstd.so.1: cannot open shared object file` even though
#     this check had passed — libzstd/libgcrypt/libgpg-error, all
#     transitive deps of libsystemd, had resolved from the host
#     cache). For every resolved lib outside the staging: copy it
#     into the staging lib64 — from the sysroot copy first when one
#     exists (the from-source build the sysroot linked against,
#     e.g. libzstd 1.5.7 in sysroot/usr/lib64), else the host copy
#     it resolved from (same class as the rest of the closure).
#     The guest-provided set (loader/libc/libm/libgcc_s) is never
#     copied: the guest already ships it. Then re-run --list: every
#     lib must now resolve from the staging, except the
#     guest-provided set from the sysroot lib64 (which stands in
#     for the guest's own libc).
GUEST_LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
GUEST_PROVIDED="ld-linux-x86-64.so.2|libc.so.6|libm.so.6|libgcc_s.so.1|linux-vdso.so.1"
LOAD_PATH="$STAGE/lib64:$STAGE/usr/lib:$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib"
STAGED_BINS="/usr/bin/dracwm /usr/bin/dracwm-test-client /usr/bin/dracdesk /usr/bin/dracfm-gui /usr/bin/dracterm /usr/bin/dracstore-gui /usr/bin/dracsettings-gui /usr/bin/dracnotifyd /usr/bin/draccalc-gui /usr/bin/dracedit-gui /usr/bin/dracimage-gui /usr/bin/dracarchive-gui /usr/bin/dractask-gui /usr/bin/draclog-gui /usr/bin/dracdisk-gui /usr/bin/dracupdate-gui /usr/bin/dracbackup-gui /usr/bin/drackey-gui /usr/bin/dracnet-gui /usr/bin/draccal-gui /usr/bin/draccontacts-gui /usr/bin/dracclip-gui /usr/bin/dracfont-gui /usr/bin/dracshot-gui /usr/bin/dracmedia-gui /usr/bin/dracpdf-gui"
list_libs() { # $1 = staged binary; prints resolved "soname path" lines
  "$GUEST_LOADER" --library-path "$LOAD_PATH" --list "$STAGE$1" 2>&1 || return 1
}
for staged in $STAGED_BINS; do
  list_libs "$staged" > /tmp/dracos-guest-ldd.out || { echo "  LOAD-CHECK FAIL: $staged"; cat /tmp/dracos-guest-ldd.out; exit 1; }
  grep -q "not found" /tmp/dracos-guest-ldd.out && { echo "  LOAD-CHECK FAIL (not found): $staged"; cat /tmp/dracos-guest-ldd.out; exit 1; }
  n_done=0
  while IFS= read -r line; do
    case "$line" in *"=>"*) ;; *) continue;; esac
    path="${line##*=> }"
    path="${path%% (*}"
    path="$(printf '%s' "$path" | sed 's/^ *//;s/ *$//')"
    case "$path" in "$STAGE"/*|"$SYSROOT"/lib64/*) continue;; esac
    base="$(basename "$path")"
    echo "$base" | grep -Eq "^($GUEST_PROVIDED)$" && continue
    staging_has "$base" && { echo "  already staged: $base"; continue; }
    src=""
    for d in "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib" "$SYSROOT/lib64"; do
      [ -e "$d/$base" ] && { src="$d/$base"; break; }
    done
    [ -n "$src" ] || src="$path"
    sudo -n cp -L "$src" "$STAGE/lib64/$base" || { echo "FAIL: copying $src"; exit 1; }
    echo "  completed closure: $base <- $src"
    n_done=$((n_done+1))
  done < /tmp/dracos-guest-ldd.out
  echo "  closure completions for $(basename "$staged"): $n_done"
done
for staged in $STAGED_BINS; do
  list_libs "$staged" > /tmp/dracos-guest-ldd.out || { echo "  LOAD-CHECK FAIL (re-run): $staged"; cat /tmp/dracos-guest-ldd.out; exit 1; }
  grep -q "not found" /tmp/dracos-guest-ldd.out && { echo "  LOAD-CHECK FAIL (not found, re-run): $staged"; cat /tmp/dracos-guest-ldd.out; exit 1; }
  bad=0
  while IFS= read -r line; do
    case "$line" in *"=>"*) ;; *) continue;; esac
    path="${line##*=> }"
    path="${path%% (*}"
    path="$(printf '%s' "$path" | sed 's/^ *//;s/ *$//')"
    base="$(basename "$path")"
    case "$path" in
      "$STAGE"/*) ;;
      "$SYSROOT"/lib64/*)
        echo "$base" | grep -Eq "^($GUEST_PROVIDED)$" || { echo "  LOAD-CHECK FAIL: $staged resolves $base from sysroot lib64 (not guest-provided, should be staged)"; bad=1; }
        ;;
      *) echo "  LOAD-CHECK FAIL: $staged resolves $base from $path (outside staging/sysroot)"; bad=1;;
    esac
  done < /tmp/dracos-guest-ldd.out
  [ "$bad" -eq 0 ] || exit 1
  echo "  load-check ok: $staged ($(grep "=>" /tmp/dracos-guest-ldd.out | grep -vc "ld-linux") libs, all from staging or guest-provided)"
done
rm -f /tmp/dracos-guest-ldd.out
sudo -n mkdir -p "$STAGE/usr/share/fonts/truetype/dejavu"
sudo -n cp /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf /usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf "$STAGE/usr/share/fonts/truetype/dejavu/"
echo "fonts packaged: $(du -h "$STAGE/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf" "$STAGE/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf" | tr '\n' ' ')"

# 7. xkb keymap database (M4 step 3 fix): libxkbcommon compiles the
#    default keymap from /usr/share/X11/xkb. Without it dracwm segfaults
#    inside libxkbcommon when the seat keyboard is created.
sudo -n mkdir -p "$STAGE/usr/share/X11"
sudo -n cp -a /usr/share/X11/xkb "$STAGE/usr/share/X11/xkb"
echo "xkb data packaged: $(du -sh "$STAGE/usr/share/X11/xkb" | cut -f1)"

# 7b. tzdata (Phase 13 M7 gate work — closes the Phase 12 D5
#     debt): the guest ships the host zoneinfo tree so dractime can
#     resolve named zones, and /etc/localtime points at Asia/Karachi
#     (the owner's zone). The files are IANA tzdata (public-domain
#     data); the staging had neither file until now.
sudo -n mkdir -p "$STAGE/usr/share/zoneinfo"
sudo -n cp -a /usr/share/zoneinfo/. "$STAGE/usr/share/zoneinfo/"
sudo -n ln -sf /usr/share/zoneinfo/Asia/Karachi "$STAGE/etc/localtime"
echo "zoneinfo packaged: $(du -sh "$STAGE/usr/share/zoneinfo" | cut -f1) ($(sudo -n find "$STAGE/usr/share/zoneinfo" | wc -l) entries); /etc/localtime -> $(readlink "$STAGE/etc/localtime")"

# 7c. btrfs test volume (Phase 13 M7 gate work — the backup live
#     list render needs a real btrfs guest volume): a 128 MB image
#     formatted on the host with the host mkfs.btrfs; the guest
#     driver attaches it as a virtio-blk drive (/dev/vda) and the
#     guest's own dracdisk creates the snapshots on it.
BTRFS_IMG=images/x86_64/btrfs-p13m7.img
rm -f "$BTRFS_IMG"
truncate -s 128M "$BTRFS_IMG"
mkfs.btrfs -f -L dracos-p13m7 "$BTRFS_IMG" > "$LOG.mkfs" 2>&1 || { echo "FAIL: mkfs.btrfs"; cat "$LOG.mkfs"; exit 1; }
echo "btrfs image: $(du -h "$BTRFS_IMG" | cut -f1) md5=$(md5sum "$BTRFS_IMG" | cut -d' ' -f1)"

# 8. Repack (same sudo cpio pattern as build-rootfs-p8.sh).
( sudo -n sh -c "cd \"$STAGE\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT" )
rc=$?
echo "cpio+gzip exit=$rc"
[ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
echo "initramfs: $(du -h "$OUT" | cut -f1)  md5=$(md5sum "$OUT" | cut -d' ' -f1)"
echo "staging entries: $(sudo -n find "$STAGE" | wc -l)"
echo "=== p13m7 package finished $(date -u +%FT%TZ) ==="
echo "P13M7-PACKAGE-EXIT=$rc"
