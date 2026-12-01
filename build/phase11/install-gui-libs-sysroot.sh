#!/bin/bash
# dracOS Phase 11 M7 (extended Phase 12 M6) — install the GUI
# shared-library closure into the x86_64 sysroot so dracwm links
# against it. M6 adds the four Phase 12 GUI binaries (dracdesk,
# dracfm-gui, dracterm, dracstore-gui) to the ldd union; the script
# is idempotent (sysroot-provided sonames are skipped), so re-running
# it only copies what the new crates add.
#
# Problem (proven 2026-12-01, build2): the sysroot build links every
# crate except dracwm. The final dracwm link fails with undefined
# references from the HOST libseat.so / libgbm.so
# (sd_bus_*@LIBSYSTEMD, drmIoctl, XML_*) because under
# `gcc --sysroot=...` the linker does NOT resolve a shared library's
# DT_NEEDED entries from -L directories — ld says "not found (try
# using -rpath or -rpath-link)". Reproduced standalone (t2.c/t3.c):
# `-lseat` alone fails; adding `-Wl,-rpath-link,<dir>` links cleanly.
#
# Fix (two parts, both in this script + the linker wrapper):
#   1. This script copies the GUI .so closure (ldd of the host-built
#      GUI binaries — dracwm + test client + greeter + lock + the four
#      Phase 12 apps) into
#      $SYSROOT/usr/lib/x86_64-linux-gnu, skipping any soname the
#      sysroot already provides from source (from-source wins), plus
#      the .pc files for the libs the -sys build scripts probe
#      (libseat, gbm, libdrm, pixman-1, xkbcommon, wayland-client,
#      wayland-server) with libdir rewritten to the sysroot dir
#      (includedir stays /usr/include — the headers only exist on
#      the host, and no bindgen runs in this build, so they are
#      never compiled against).
#   2. build/phase3/x86_64-dracos-gcc gains
#      -Wl,-rpath-link for the closure dir (and the other sysroot
#      lib dirs), so ld finds the indirect deps at link time.
#   3. build/phase3/build-sysroot.sh step_build puts the sysroot
#      pkgconfig dirs first on PKG_CONFIG_PATH so the copied .pc
#      files win over the host ones.
#
# Honesty: these are Ubuntu host binaries (glibc 2.35-linked), the
# SAME class as the M3 step-3 guest .so closure — the guest already
# runs them on dracOS glibc 2.44. Building libseat/libdrm/libgbm/
# libsystemd/libexpat from source into the sysroot is still future
# work (recorded as M7 debt in the design doc); this script only
# makes the sysroot build complete and reproducible from one tree.
# The copied libs are NEVER a deliverable on their own — they ride
# in the guest the same way the M3S3 packaging already ships them.
#
# Usage (on the VPS, from ~/dracos):
#   build/phase11/install-gui-libs-sysroot.sh
# Log: build/phase11/p11m7-gui-libs-sysroot.log
set -u
cd ~/dracos
LOG=build/phase11/p12m6-gui-libs-sysroot.log
mkdir -p build/phase11
exec > >(tee "$LOG") 2>&1
echo "=== p11m7 gui-libs-sysroot started $(date -u +%FT%TZ) ==="

SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
DEST="$SYSROOT/usr/lib/x86_64-linux-gnu"
HOSTLIB=/usr/lib/x86_64-linux-gnu
[ -d "$SYSROOT/lib64" ] || { echo "FAIL: sysroot missing: $SYSROOT"; exit 1; }
mkdir -p "$DEST" "$DEST/pkgconfig"

# Guest-provided libs are never copied (same rule as the M3S3 guest
# packaging): the guest/sysroot provides the loader, libc, libm and
# libgcc_s, and overwriting them with host copies would be wrong.
SKIP="ld-linux-x86-64.so.2|libc.so.6|libm.so.6|libgcc_s.so.1|linux-vdso.so.1"

sysroot_has() {
  local soname="$1"
  for d in "$SYSROOT/lib64" "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib" "$DEST"; do
    [ -e "$d/$soname" ] && return 0
  done
  return 1
}

# 1. .so closure: union of ldd over the eight GUI binaries (Phase 11
# four + Phase 12 four).
n_copied=0; n_skipped=0
for bin in target/debug/dracwm target/debug/dracwm-test-client target/debug/dracgreeter target/debug/draclock target/debug/dracdesk target/debug/dracfm-gui target/debug/dracterm target/debug/dracstore-gui; do
  [ -x "$bin" ] || { echo "FAIL: $bin missing (build the workspace first)"; exit 1; }
  while read -r _ _ path _; do
    [ -n "$path" ] || continue
    base=$(basename "$path")
    echo "$base" | grep -Eq "^($SKIP)$" && continue
    # Only copy real files under the host lib dir. ldd prints
    # /lib/x86_64-linux-gnu/... (on Ubuntu /lib is a symlink to
    # /usr/lib), so accept both spellings of the same directory.
    case "$path" in "$HOSTLIB/"*|/lib/x86_64-linux-gnu/*) ;; *) echo "  skip (not a host lib): $path"; continue;; esac
    if sysroot_has "$base"; then
      echo "  skip (sysroot already provides): $base"
      n_skipped=$((n_skipped+1)); continue
    fi
    cp -L "$path" "$DEST/$base" || { echo "FAIL: copying $path"; exit 1; }
    echo "  copied: $base <- $path"
    n_copied=$((n_copied+1))
    # Unversioned linker name, if the host dev package provides one.
    stem=${base%%.so.*}
    if [ -e "$HOSTLIB/$stem.so" ] && [ ! -e "$DEST/$stem.so" ]; then
      ln -sf "$base" "$DEST/$stem.so"
      echo "  link: $stem.so -> $base"
    fi
  done <<EOF
$(ldd "$bin" | awk '{print $1, $2, $3, $4}')
EOF
done
echo "closure libs copied: $n_copied, skipped (sysroot-provided): $n_skipped"

# 2. .pc files for the libs the -sys build scripts probe. Only copy a
# .pc if the sysroot has no same-named one anywhere (from-source wins).
# libdir is rewritten to the sysroot closure dir; includedir is left
# alone (host headers — no bindgen runs in this build).
for pc in libseat gbm libdrm pixman-1 xkbcommon wayland-client wayland-server; do
  if [ -e "$SYSROOT/usr/lib64/pkgconfig/$pc.pc" ] || [ -e "$SYSROOT/usr/lib/pkgconfig/$pc.pc" ] || [ -e "$DEST/pkgconfig/$pc.pc" ]; then
    echo "  skip .pc (sysroot already provides): $pc.pc"
    continue
  fi
  [ -f "$HOSTLIB/pkgconfig/$pc.pc" ] || { echo "FAIL: host .pc missing: $pc.pc"; exit 1; }
  sed "s|^libdir=.*|libdir=$DEST|" "$HOSTLIB/pkgconfig/$pc.pc" > "$DEST/pkgconfig/$pc.pc" \
    || { echo "FAIL: rewriting $pc.pc"; exit 1; }
  echo "  copied .pc: $pc.pc (libdir -> $DEST)"
done

# 3. Verify: pkg-config must now resolve the probed libs to the sysroot.
export PKG_CONFIG_PATH="$DEST/pkgconfig:$SYSROOT/usr/lib64/pkgconfig:$SYSROOT/usr/lib/pkgconfig:/usr/lib/x86_64-linux-gnu/pkgconfig:/usr/lib/pkgconfig"
for pc in libseat gbm libdrm pixman-1 xkbcommon wayland-client wayland-server; do
  libs=$(pkg-config --libs "$pc" 2>&1) || { echo "FAIL: pkg-config --libs $pc: $libs"; exit 1; }
  echo "  pkg-config $pc: $libs"
  case "$libs" in *"$DEST"*) ;; *) echo "FAIL: $pc did not resolve to the sysroot dir"; exit 1;; esac
done
echo "=== GUI LIBS INSTALLED: $DEST ($(ls "$DEST"/*.so.* 2>/dev/null | wc -l) versioned libs, $(ls "$DEST/pkgconfig"/*.pc 2>/dev/null | wc -l) .pc files) ==="
echo "P12M6-GUI-LIBS-SYSROOT-EXIT=0"
