#!/bin/bash
# dracOS Phase 11 M3 step 3 — package dracwm + its shared-library closure
# into a guest test initramfs (x86_64, virtio-gpu path).
#
# Base: the Phase 8 TUI rootfs staging (rootfs-p8/x86_64, 77M, full drac
# userland) — copied, NOT modified in place. The p8 staging predates the
# Phase 10 M5 rootfs-ownership normalize fix, so this TEST image inherits
# that defect; it runs as root in a throwaway QEMU guest and is never a
# deliverable — recorded as known debt, not a blocker.
#
# dracwm is a Rust binary built on the VPS host (target/debug/dracwm, 91M
# debug). The guest has NO GUI libraries at all (no libwayland, libdrm,
# libgbm, libseat, libpixman, libxkbcommon, ...), so the .so closure is
# copied from the Ubuntu host. Those host libs were linked against Ubuntu
# glibc 2.35; the guest ships dracOS glibc 2.44, which satisfies them
# (glibc is backward compatible). Guest-provided libs (libc, libm,
# libgcc_s, the loader) are NEVER overwritten — the script fails if any
# of them is missing from the guest tree. This is a test-only packaging
# shortcut: the from-source GUI-lib sysroot build is Phase 11 M7 debt
# (cross-arch GUI libs), recorded in the design doc.
#
# The dracwm copy is stripped (debug symbols stay in target/debug on the
# host) to keep the initramfs lean: 91M -> ~10M.
#
# Usage: package-guest-drm-test.sh   (foreground, ~1 min)
# Output: images/x86_64/initramfs-p11m3s3-6.18.65-dracos.cpio.gz
# Log: build/phase11/p11m3s3-package.log
set -u
cd ~/dracos
LOG=build/phase11/p11m3s3-package.log
mkdir -p build/phase11 images/x86_64
exec > >(tee "$LOG") 2>&1
echo "=== p11m3s3 package started $(date -u +%FT%TZ) ==="

SRC=rootfs-p8/x86_64
STAGE=build/phase11/rootfs-p11m3s3
OUT=images/x86_64/initramfs-p11m3s3-6.18.65-dracos.cpio.gz
BIN=target/debug/dracwm

[ -d "$SRC" ] || { echo "FAIL: base staging $SRC missing"; exit 1; }
[ -x "$BIN" ] || { echo "FAIL: $BIN missing (build dracwm first)"; exit 1; }
which cpio gzip readelf strip sudo >/dev/null 2>&1 || { echo "FAIL: cpio/gzip/readelf/strip/sudo missing"; exit 1; }
sudo -n true 2>/dev/null || { echo "FAIL: passwordless sudo unavailable"; exit 1; }

# 1. Copy the base staging (sudo: staging holds root-owned dirs).
rm -rf "$STAGE"
sudo -n cp -a "$SRC" "$STAGE" || { echo "FAIL: cp -a staging"; exit 1; }
echo "staging copied: $(du -sh "$STAGE" | cut -f1)"

# 2. Guest-provided libs must already exist in the staging tree — never
#    overwrite them with host copies.
for g in ld-linux-x86-64.so.2 libc.so.6 libm.so.6 libgcc_s.so.1; do
  [ -e "$STAGE/lib64/$g" ] || { echo "FAIL: guest is missing $g in lib64"; exit 1; }
done
echo "guest-provided libs present (ld-linux, libc, libm, libgcc_s)"

# 3. Stripped dracwm copy -> /usr/bin/dracwm.
cp "$BIN" /tmp/dracwm-guest-strip
strip /tmp/dracwm-guest-strip
echo "dracwm stripped: $(du -h /tmp/dracwm-guest-strip | cut -f1) (debug was $(du -h "$BIN" | cut -f1))"
sudo -n cp /tmp/dracwm-guest-strip "$STAGE/usr/bin/dracwm"
sudo -n chmod 0755 "$STAGE/usr/bin/dracwm"
rm -f /tmp/dracwm-guest-strip

# 4. .so closure from ldd, minus the guest-provided set. -L dereferences
#    the versioned symlinks (libdrm.so.2 -> libdrm.so.2.4.0) so the file
#    lands under its soname.
SKIP="ld-linux-x86-64.so.2|libc.so.6|libm.so.6|libgcc_s.so.1|linux-vdso.so.1"
n=0
while read -r _ _ path _; do
  [ -n "$path" ] || continue
  base=$(basename "$path")
  echo "$base" | grep -Eq "^($SKIP)$" && { echo "  skip (guest-provided): $base"; continue; }
  sudo -n cp -L "$path" "$STAGE/lib64/$base" || { echo "FAIL: copying $path"; exit 1; }
  echo "  copied: $base <- $path"
  n=$((n+1))
done <<EOF
$(ldd "$BIN" | awk '{print $1, $2, $3, $4}')
EOF
echo "closure libs copied: $n"

# 5. Verify every NEEDED entry of the staged binary resolves in lib64.
missing=0
for need in $(readelf -d "$STAGE/usr/bin/dracwm" | grep NEEDED | sed 's/.*\[\(.*\)\]/\1/'); do
  if [ -e "$STAGE/lib64/$need" ]; then
    echo "  NEEDED ok: $need"
  else
    echo "  NEEDED MISSING: $need"
    missing=$((missing+1))
  fi
done
[ "$missing" -eq 0 ] || { echo "FAIL: $missing NEEDED libs unresolved"; exit 1; }

# 6. Repack (same sudo cpio pattern as build-rootfs-p8.sh).
( sudo -n sh -c "cd \"$STAGE\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT" )
rc=$?
echo "cpio+gzip exit=$rc"
[ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
echo "initramfs: $(du -h "$OUT" | cut -f1)  md5=$(md5sum "$OUT" | cut -d' ' -f1)"
echo "staging entries: $(sudo -n find "$STAGE" | wc -l)"
echo "=== p11m3s3 package finished $(date -u +%FT%TZ) ==="
echo "P11M3S3-PACKAGE-EXIT=$rc"
