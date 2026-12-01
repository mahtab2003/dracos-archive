#!/bin/bash
# dracOS Phase 11 M5 step 3 — package the lock test stack into a
# guest test initramfs (x86_64, virtio-gpu path).
#
# Base: the Phase 8 TUI rootfs staging (rootfs-p8/x86_64, 77M, full drac
# userland) — copied, NOT modified in place. The p8 staging predates the
# Phase 10 M5 rootfs-ownership normalize fix, so this TEST image inherits
# that defect; it runs as root in a throwaway QEMU guest and is never a
# deliverable — recorded as known debt, not a blocker.
#
# Packaged on top of the base (all from the current workspace build):
#   /sbin/dracinit         — rebuilt PID 1 (lock trigger: ctl lock,
#                            idle timer, SIGUSR1 suspend, greeter
#                            re-spawn after session end)
#   /usr/bin/dracwm        — stripped compositor (--lock-test-drm mode)
#   /usr/bin/dracwm-test-client — stripped xdg test client (the lock
#                            test spawns it next to dracwm, same dir)
#   /usr/bin/draclock      — stripped layer-shell lock screen
#   /usr/share/fonts/.../DejaVuSans.ttf — the lock screen's font
#   /usr/share/X11/xkb — xkb keymap database (M4 step 3 fix)
#   /etc/dracpam.conf      — current repo config (carries the
#                            `draclock` service; the p8 copy predates it)
#   /etc/dracinit/services/draclock.service + graphical-session.service
#                            + dracgreeter.service (current unit files)
#
# The guest has NO GUI libraries, so the .so closures for dracwm +
# dracwm-test-client + draclock (+ dracinit, which needs only libc)
# are copied from the Ubuntu host, minus the guest-provided set
# (libc, libm, libgcc_s, the loader). This is the same test-only
# packaging shortcut as M3 step 3 / M4 step 3: the from-source GUI-lib
# sysroot build is Phase 11 M7 debt (cross-arch GUI libs), recorded
# in the design doc.
#
# Usage: package-guest-lock.sh   (foreground, ~1 min)
# Output: images/x86_64/initramfs-p11m5s3-6.18.65-dracos.cpio.gz
# Log: build/phase11/p11m5s3-package.log
set -u
cd ~/dracos
LOG=build/phase11/p11m5s3-package.log
mkdir -p build/phase11 images/x86_64
exec > >(tee "$LOG") 2>&1
echo "=== p11m5s3 package started $(date -u +%FT%TZ) ==="

SRC=rootfs-p8/x86_64
STAGE=build/phase11/rootfs-p11m5s3
OUT=images/x86_64/initramfs-p11m5s3-6.18.65-dracos.cpio.gz

[ -d "$SRC" ] || { echo "FAIL: base staging $SRC missing"; exit 1; }
for b in target/debug/dracinit target/debug/dracwm target/debug/dracwm-test-client target/debug/draclock; do
  [ -x "$b" ] || { echo "FAIL: $b missing (build first)"; exit 1; }
done
[ -f crates/dracpam/dracpam.conf ] || { echo "FAIL: crates/dracpam/dracpam.conf missing"; exit 1; }
[ -f /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf ] || { echo "FAIL: DejaVuSans.ttf missing on host"; exit 1; }
[ -d /usr/share/X11/xkb ] || { echo "FAIL: /usr/share/X11/xkb missing on host"; exit 1; }
for u in etc/dracinit/services/draclock.service etc/dracinit/services/graphical-session.service etc/dracinit/services/dracgreeter.service; do
  [ -f "$u" ] || { echo "FAIL: $u missing"; exit 1; }
done
which cpio gzip readelf strip sudo >/dev/null 2>&1 || { echo "FAIL: cpio/gzip/readelf/strip/sudo missing"; exit 1; }
sudo -n true 2>/dev/null || { echo "FAIL: passwordless sudo unavailable"; exit 1; }

# 1. Copy the base staging (sudo: staging holds root-owned dirs, so a
#    plain rm cannot clear a previous staging — the 08:30 M4 re-run
#    failed exactly here, then cp -a copied the base INTO the stale
#    staging as rootfs-p11m4s3/x86_64).
sudo -n rm -rf "$STAGE" || { echo "FAIL: cannot clear staging $STAGE"; exit 1; }
sudo -n cp -a "$SRC" "$STAGE" || { echo "FAIL: cp -a staging"; exit 1; }
echo "staging copied: $(du -sh "$STAGE" | cut -f1)"

# 2. Guest-provided libs must already exist in the staging tree — never
#    overwrite them with host copies.
for g in ld-linux-x86-64.so.2 libc.so.6 libm.so.6 libgcc_s.so.1; do
  [ -e "$STAGE/lib64/$g" ] || { echo "FAIL: guest is missing $g in lib64"; exit 1; }
done
echo "guest-provided libs present (ld-linux, libc, libm, libgcc_s)"

# 3. Stripped binaries into place (debug symbols stay in target/debug).
strip_copy() {
  local src="$1" dest="$2"
  cp "$src" /tmp/dracos-guest-strip
  strip /tmp/dracos-guest-strip
  echo "$(basename "$src") stripped: $(du -h /tmp/dracos-guest-strip | cut -f1) (debug was $(du -h "$src" | cut -f1))"
  sudo -n cp /tmp/dracos-guest-strip "$STAGE$dest"
  sudo -n chmod 0755 "$STAGE$dest"
  rm -f /tmp/dracos-guest-strip
}
strip_copy target/debug/dracinit /sbin/dracinit
strip_copy target/debug/dracwm /usr/bin/dracwm
strip_copy target/debug/dracwm-test-client /usr/bin/dracwm-test-client
strip_copy target/debug/draclock /usr/bin/draclock

# 4. .so closures from ldd, minus the guest-provided set. -L dereferences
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
copy_closure target/debug/dracwm
copy_closure target/debug/dracwm-test-client
copy_closure target/debug/draclock
copy_closure target/debug/dracinit

# 5. Verify every NEEDED entry of each staged binary resolves in lib64.
missing=0
for staged in /sbin/dracinit /usr/bin/dracwm /usr/bin/dracwm-test-client /usr/bin/draclock; do
  for need in $(readelf -d "$STAGE$staged" | grep NEEDED | sed 's/.*\[\(.*\)\]/\1/'); do
    if [ -e "$STAGE/lib64/$need" ]; then
      echo "  NEEDED ok: $staged needs $need"
    else
      echo "  NEEDED MISSING: $staged needs $need"
      missing=$((missing+1))
    fi
  done
done
[ "$missing" -eq 0 ] || { echo "FAIL: $missing NEEDED libs unresolved"; exit 1; }

# 6. DejaVu font (the lock screen loads it from a path, never embedded).
sudo -n mkdir -p "$STAGE/usr/share/fonts/truetype/dejavu"
sudo -n cp /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf "$STAGE/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
echo "font packaged: $(du -h "$STAGE/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf" | cut -f1)"

# 7. Current dracpam.conf (carries the `draclock` service) + units.
sudo -n cp crates/dracpam/dracpam.conf "$STAGE/etc/dracpam.conf"
grep -q "draclock" "$STAGE/etc/dracpam.conf" || { echo "FAIL: staged dracpam.conf has no draclock service"; exit 1; }
echo "dracpam.conf packaged (draclock service present)"
sudo -n cp etc/dracinit/services/draclock.service etc/dracinit/services/graphical-session.service etc/dracinit/services/dracgreeter.service "$STAGE/etc/dracinit/services/"
echo "units packaged: $(ls "$STAGE/etc/dracinit/services/" | tr '\n' ' ')"

# 7c. xkb keymap database (M4 step 3 fix): libxkbcommon compiles the
# default keymap from /usr/share/X11/xkb. Without it dracwm segfaults
# inside libxkbcommon when the seat keyboard is created.
sudo -n mkdir -p "$STAGE/usr/share/X11"
sudo -n cp -a /usr/share/X11/xkb "$STAGE/usr/share/X11/xkb"
echo "xkb data packaged: $(du -sh "$STAGE/usr/share/X11/xkb" | cut -f1)"

# 8. Repack (same sudo cpio pattern as build-rootfs-p8.sh).
( sudo -n sh -c "cd \"$STAGE\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT" )
rc=$?
echo "cpio+gzip exit=$rc"
[ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
echo "initramfs: $(du -h "$OUT" | cut -f1)  md5=$(md5sum "$OUT" | cut -d' ' -f1)"
echo "staging entries: $(sudo -n find "$STAGE" | wc -l)"
echo "=== p11m5s3 package finished $(date -u +%FT%TZ) ==="
echo "P11M5S3-PACKAGE-EXIT=$rc"
