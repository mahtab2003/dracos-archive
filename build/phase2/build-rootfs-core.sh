#!/bin/bash
# dracOS Phase 2 M3 — assemble the Core test rootfs and pack the initramfs.
#
# Base is the Phase 1 rootfs (busybox + kernel modules); on top of it this
# installs the Phase 2 Rust binaries (built on the VPS host against host
# glibc 2.35 — the Phase 1 sysroot glibc 2.44 is used from Phase 3, see
# docs/PHASE2-DESIGN.md), the shipped unit files, and test-only account
# data (passwordless user `drac`; root password "dracos", test image only).
# dracinit replaces the Phase 1 /init shell script as PID 1.
#
# Usage: build-rootfs-core.sh build   (foreground, light; ~1 min)
set -u
cd ~/dracos/build/phase2
SRC=~/dracos/rootfs/x86_64
DST=~/dracos/rootfs-core/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target/release
UNITS=~/dracos/etc/dracinit/services
LOG=$PWD/rootfs-core-x86_64.log
ROOTPW="dracos"   # test image only; Phase 7 (PAM) replaces this policy

build() {
  [ -d "$SRC" ] || { echo "Phase 1 rootfs missing ($SRC)"; exit 1; }
  [ -x "$SRC/bin/busybox" ] || { echo "busybox not installed in Phase 1 rootfs"; exit 1; }
  for b in dracinit dracgetty draclogin dracdev draclog; do
    [ -x "$BIN/$b" ] || { echo "release binary missing: $BIN/$b (run cargo build --release --workspace)"; exit 1; }
  done
  [ -f "$UNITS/multi-user.target" ] || { echo "unit files missing ($UNITS)"; exit 1; }
  which cpio gzip python3 >/dev/null 2>&1 || { echo "cpio/gzip/python3 missing"; exit 1; }

  echo "=== rootfs-core build started $(date -u +%FT%TZ) ===" | tee "$LOG"
  # Fresh staging copy (dracOS artefact; the Phase 1 rootfs is untouched).
  rm -rf "$DST"
  mkdir -p "$(dirname "$DST")"
  cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from Phase 1 rootfs: $(find "$DST" | wc -l) entries" | tee -a "$LOG"

  # Binaries: dracinit is PID 1 via /init; the rest live in /sbin, the
  # draclog reader in /usr/bin.
  mkdir -p "$DST/sbin" "$DST/usr/bin" "$DST/etc/dracinit/services" \
           "$DST/run/draclog" "$DST/root" "$DST/home/drac" "$DST/lib64" "$DST/lib"
  cp "$BIN/dracinit" "$BIN/dracgetty" "$BIN/draclogin" "$BIN/dracdev" "$DST/sbin/"
  cp "$BIN/draclog" "$DST/usr/bin/"
  rm -f "$DST/init"
  ln -s /sbin/dracinit "$DST/init"
  echo "binaries installed: $(ls -l "$DST/sbin/dracinit" "$DST/sbin/dracgetty" "$DST/sbin/draclogin" "$DST/sbin/dracdev" "$DST/usr/bin/draclog" | awk '{print $9, $5}') " | tee -a "$LOG"

  # Host glibc runtime libs (the binaries are dynamic, host glibc 2.35).
  # The loader goes to /lib64 (PT_INTERP path); the libs to /lib.
  cp -L /lib64/ld-linux-x86-64.so.2 "$DST/lib64/"
  for b in dracinit dracgetty draclogin dracdev draclog; do
    ldd "$BIN/$b" | awk '/=>/ {print $3}' | while read -r lib; do
      [ -n "$lib" ] && cp -Ln "$lib" "$DST/lib/" 2>/dev/null || true
    done
  done
  echo "runtime libs in /lib: $(ls "$DST/lib" | tr '\n' ' ')" | tee -a "$LOG"
  echo "loader: $(ls -l "$DST/lib64/ld-linux-x86-64.so.2" | awk '{print $5}') bytes" | tee -a "$LOG"

  # Unit files (shipped in the repo, parsed by dracinit at boot).
  cp "$UNITS"/*.service "$UNITS"/*.target "$DST/etc/dracinit/services/"
  echo "units: $(ls "$DST/etc/dracinit/services" | tr '\n' ' ')" | tee -a "$LOG"

  # Account data (test image only — see header).
  cat > "$DST/etc/passwd" <<'EOF'
root:x:0:0:root:/root:/bin/sh
drac:x:1000:1000:dracOS test user:/home/drac:/bin/sh
EOF
  HASH=$(python3 -c "import crypt; print(crypt.crypt('$ROOTPW', crypt.mksalt(crypt.METHOD_SHA512)))")
  [ -n "$HASH" ] || { echo "failed to hash root password"; exit 1; }
  cat > "$DST/etc/shadow" <<EOF
root:$HASH:20000:0:99999:7:::
drac::20000:0:99999:7:::
EOF
  cat > "$DST/etc/group" <<'EOF'
root:x:0:
drac:x:1000:
EOF
  chmod 644 "$DST/etc/passwd" "$DST/etc/group"
  chmod 600 "$DST/etc/shadow"
  echo "dracOS 0.2.0 (Phase 2) test image" > "$DST/etc/hostname"
  printf 'dracOS 0.2.0 (Phase 2) test image\n\n' > "$DST/etc/issue"
  echo "accounts: root (passworded, test-only) + drac (passwordless)" | tee -a "$LOG"

  # Pack the initramfs.
  mkdir -p "$OUT"
  echo "rootfs-core entries: $(find "$DST" | wc -l), size: $(du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( cd "$DST" && find . -print0 | cpio --null -o --format=newc 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-core-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  echo "initramfs-core: $(du -h "$OUT/initramfs-core-6.18.65-dracos.cpio.gz" | cut -f1)" | tee -a "$LOG"
  ls -l "$OUT"
  echo "=== rootfs-core build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
