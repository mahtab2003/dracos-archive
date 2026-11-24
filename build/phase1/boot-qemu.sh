#!/bin/bash
# dracOS Phase 1 — QEMU boot test: bzImage + initramfs, serial console, timeout.
# PASS = the dracOS banner appears on the serial console (kernel booted, /init
# ran, shell is up). The guest shell stays open, so QEMU is expected to be
# killed by `timeout` (exit 124); a fast non-124 exit means the guest died.
# Usage: boot-qemu.sh test   (foreground; ~2 min)
set -u
cd ~/dracos/build/phase1
IMG=~/dracos/images/x86_64
LOG=$PWD/boot-x86_64.log
K="$IMG/bzImage-6.18.65-dracos"
R="$IMG/initramfs-6.18.65-dracos.cpio.gz"
[ -f "$K" ] || { echo "bzImage missing (run build-kernel.sh build)"; exit 1; }
[ -f "$R" ] || { echo "initramfs missing (run build-rootfs.sh pack)"; exit 1; }
which qemu-system-x86_64 >/dev/null 2>&1 || { echo "qemu-system-x86_64 missing (apt install qemu-system-x86)"; exit 1; }
echo "=== boot test started $(date -u +%FT%TZ) ===" | tee "$LOG"
timeout 120 qemu-system-x86_64 -m 512 -kernel "$K" -initrd "$R" \
  -append "console=ttyS0 panic=-1" -nographic -serial file:"$LOG.serial" -monitor none \
  >>"$LOG" 2>&1
qrc=$?
echo "qemu exit=$qrc (124 = timeout, expected: guest keeps the shell open)" | tee -a "$LOG"
if grep -q "Kernel panic" "$LOG.serial" 2>/dev/null; then
  echo "RESULT: FAIL — kernel panic" | tee -a "$LOG"; grep "Kernel panic" "$LOG.serial" | head -5; exit 1
fi
if grep -q "dracOS 0.1.0" "$LOG.serial" 2>/dev/null; then
  echo "RESULT: PASS — dracOS banner on serial console" | tee -a "$LOG"
  grep -A2 "dracOS 0.1.0" "$LOG.serial" | head -5 | tee -a "$LOG"
  exit 0
fi
echo "RESULT: FAIL — no dracOS banner in serial log" | tee -a "$LOG"
echo "--- serial log tail ---"; tail -30 "$LOG.serial" 2>/dev/null
exit 1
