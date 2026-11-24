#!/bin/bash
# dracOS Phase 1 — assemble the x86_64 rootfs and pack the initramfs.
# Layout: ~/dracos/rootfs/x86_64 is the staging dir (busybox installs there,
# kernel modules_install lands in lib/modules there); /init mounts proc/sys/dev
# and drops into a busybox shell on the serial console.
# Usage: build-rootfs.sh pack   (foreground, light)
set -u
cd ~/dracos/build/phase1
ROOTFS=~/dracos/rootfs/x86_64
OUT=~/dracos/images/x86_64
LOG=$PWD/rootfs-x86_64.log

pack() {
  [ -x "$ROOTFS/bin/busybox" ] || { echo "busybox not installed in rootfs (run build-busybox.sh)"; exit 1; }
  mkdir -p "$ROOTFS"/{proc,sys,dev,tmp,etc} "$OUT"
  cat > "$ROOTFS/init" <<'EOF'
#!/bin/sh
# dracOS Phase 1 init — busybox shell on the serial console.
# (Phase 2 replaces this with dracinit; this file exists only to prove the
# kernel + rootfs boot to a usable shell.)
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
echo ""
echo "dracOS 0.1.0 (Phase 1) — kernel $(uname -r)"
echo "Type 'poweroff' to shut down."
exec /bin/sh
EOF
  chmod +x "$ROOTFS/init"
  echo "rootfs entries: $(find "$ROOTFS" | wc -l), size: $(du -sh "$ROOTFS" | cut -f1)"
  echo "=== initramfs pack started $(date -u +%FT%TZ) ===" | tee "$LOG"
  ( cd "$ROOTFS" && find . -print0 | cpio --null -o --format=newc 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  echo "initramfs: $(du -h "$OUT/initramfs-6.18.65-dracos.cpio.gz" | cut -f1)"
  echo "cpio entries: $(grep -c . "$LOG.cpio" || true) (verbose listing in $LOG.cpio)"
  ls -l "$OUT"
  echo "=== initramfs pack finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  pack) pack ;;
  *) echo "usage: $0 pack"; exit 2 ;;
esac
