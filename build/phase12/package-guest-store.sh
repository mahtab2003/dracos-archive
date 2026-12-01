#!/bin/bash
# dracOS Phase 12 M5 step 2 — package the software-centre guest test
# initramfs (x86_64, plain serial boot, no compositor).
#
# Base: the Phase 8 TUI rootfs staging (rootfs-p8/x86_64, 77M, full drac
# userland) — copied, NOT modified in place. The p8 staging predates the
# Phase 10 M5 rootfs-ownership normalize fix, so this TEST image inherits
# that defect; it runs as root in a throwaway QEMU guest and is never a
# deliverable — recorded as known debt, not a blocker.
#
# Packaged on top of the base (all from the current workspace build):
#   /usr/bin/dracstore-gui — stripped debug binary (--index mode; the
#                         live client is NOT run in the guest)
#   /lib64/libxkbcommon.so.0 — the binary's only non-guest NEEDED
#                         (the live client links xkbcommon; the --index
#                         binary is the same binary, so the loader wants
#                         it even in --index mode)
#   /usr/share/fonts/.../DejaVuSans.ttf — the store's font
#   /opt/dracstore-test/index.json — the repo's own index (1 package,
#                         hello-drac 0.1.0)
#   /opt/dracstore-test/pool/hello-drac_0.1.0_x86_64.drac — the repo's
#                         own package file (signed with the repo key;
#                         the base staging already carries the repo
#                         pubkey at /usr/share/dracpkg/, so a local
#                         `dracpkg install` verifies it with no network
#                         and no extra key handling)
#
# The guest has no other GUI libraries because the --index mode needs
# none: no compositor, no xkb keymap database (no wl_keyboard is ever
# created). This is the same test-only packaging shortcut as M5 step 3
# / M7: the debug binary is host glibc 2.35-linked and runs on the
# guest glibc 2.44 (forward compatible); the from-source sysroot build
# of the new code is M6-gate work.
#
# Usage: package-guest-store.sh   (foreground, ~1 min)
# Output: images/x86_64/initramfs-p12m5-6.18.65-dracos.cpio.gz
# Log: build/phase12/p12m5-package.log
set -u
cd ~/dracos
LOG=build/phase12/p12m5-package.log
mkdir -p build/phase12 images/x86_64
exec > >(tee "$LOG") 2>&1
echo "=== p12m5 package started $(date -u +%FT%TZ) ==="

SRC=rootfs-p8/x86_64
STAGE=build/phase12/rootfs-p12m5
OUT=images/x86_64/initramfs-p12m5-6.18.65-dracos.cpio.gz

[ -d "$SRC" ] || { echo "FAIL: base staging $SRC missing"; exit 1; }
[ -x target/debug/dracstore-gui ] || { echo "FAIL: target/debug/dracstore-gui missing (build first)"; exit 1; }
[ -f /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf ] || { echo "FAIL: DejaVuSans.ttf missing on host"; exit 1; }
[ -f repo/stable/x86_64/index.json ] || { echo "FAIL: repo index missing"; exit 1; }
[ -f repo/stable/x86_64/pool/hello-drac_0.1.0_x86_64.drac ] || { echo "FAIL: hello-drac .drac missing"; exit 1; }
[ -f "$SRC/usr/share/dracpkg/dracos-repo-signing.pub" ] || { echo "FAIL: guest pubkey missing in base staging"; exit 1; }
which cpio gzip readelf strip sudo >/dev/null 2>&1 || { echo "FAIL: cpio/gzip/readelf/strip/sudo missing"; exit 1; }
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
echo "guest pubkey present: $SRC/usr/share/dracpkg/dracos-repo-signing.pub"

# 3. Stripped binary into place (debug symbols stay in target/debug).
strip_copy() {
  local src="$1" dest="$2"
  cp "$src" /tmp/dracos-guest-strip
  strip /tmp/dracos-guest-strip
  echo "$(basename "$src") stripped: $(du -h /tmp/dracos-guest-strip | cut -f1) (debug was $(du -h "$src" | cut -f1))"
  sudo -n cp /tmp/dracos-guest-strip "$STAGE$dest"
  sudo -n chmod 0755 "$STAGE$dest"
  rm -f /tmp/dracos-guest-strip
}
strip_copy target/debug/dracstore-gui /usr/bin/dracstore-gui

# 4. .so closure from ldd, minus the guest-provided set. -L dereferences
#    the versioned symlinks so the file lands under its soname.
SKIP="ld-linux-x86-64.so.2|libc.so.6|libm.so.6|libgcc_s.so.1|linux-vdso.so.1"
copy_closure() {
  local bin="$1" n=0
  while read -r _ _ path _; do
    [ -n "$path" ] || continue
    base=$(basename "$path")
    echo "$base" | grep -Eq "^($SKIP)$" && { echo "  skip (guest-provided): $base"; continue; }
    sudo -n cp -L "$path" "$STAGE/lib64/$base" || { echo "FAIL: copying $path"; exit 1; }
    echo "  copied: $base <- $path"
    n=$((n+1))
  done <<EOF
$(ldd "$bin" | awk '{print $1, $2, $3, $4}')
EOF
  echo "closure libs for $(basename "$bin"): $n"
}
copy_closure target/debug/dracstore-gui

# 5. Verify every NEEDED entry of the staged binary resolves in lib64.
missing=0
for need in $(readelf -d "$STAGE/usr/bin/dracstore-gui" | grep NEEDED | sed 's/.*\[\(.*\)\]/\1/'); do
  if [ -e "$STAGE/lib64/$need" ]; then
    echo "  NEEDED ok: dracstore-gui needs $need"
  else
    echo "  NEEDED MISSING: dracstore-gui needs $need"
    missing=$((missing+1))
  fi
done
[ "$missing" -eq 0 ] || { echo "FAIL: $missing NEEDED libs unresolved"; exit 1; }

# 6. DejaVu font (the store loads it from a path, never embedded).
sudo -n mkdir -p "$STAGE/usr/share/fonts/truetype/dejavu"
sudo -n cp /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf "$STAGE/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
echo "font packaged: $(du -h "$STAGE/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf" | cut -f1)"

# 7. Test repo files: the repo's own index + package (no signing work
#    here — both are the repo's own artefacts, already signed).
sudo -n mkdir -p "$STAGE/opt/dracstore-test/pool"
sudo -n cp repo/stable/x86_64/index.json "$STAGE/opt/dracstore-test/index.json"
sudo -n cp repo/stable/x86_64/pool/hello-drac_0.1.0_x86_64.drac "$STAGE/opt/dracstore-test/pool/hello-drac_0.1.0_x86_64.drac"
echo "test repo packaged: index.json + pool/hello-drac_0.1.0_x86_64.drac"

# 8. Repack (same sudo cpio pattern as build-rootfs-p8.sh).
( sudo -n sh -c "cd \"$STAGE\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT" )
rc=$?
echo "cpio+gzip exit=$rc"
[ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
echo "initramfs: $(du -h "$OUT" | cut -f1)  md5=$(md5sum "$OUT" | cut -d' ' -f1)"
echo "staging entries: $(sudo -n find "$STAGE" | wc -l)"
echo "=== p12m5 package finished $(date -u +%FT%TZ) ==="
echo "P12M5-PACKAGE-EXIT=$rc"
