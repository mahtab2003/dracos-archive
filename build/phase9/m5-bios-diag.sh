#!/bin/bash
# Phase 9 M5 — BIOS boot diagnostic (run-2 triage).
# Boots a live ISO under SeaBIOS exactly the way test-m5-live.py
# does (-m 512, virtio blank disk, -cdrom, -net none), but with the
# serial console on a plain FILE (no socket client, no driver
# timeouts) and an optional -d cpu_reset log, so a slow GRUB load
# and a triple-fault reboot loop are distinguishable:
#   - slow load: no resets, banner appears late
#   - reboot loop: cpu_reset.log grows with repeated resets, no banner
# Usage: m5-bios-diag.sh ISO TAG WATCH_SECONDS [cpu_reset]
# Exit 0 iff the kernel banner AND the login prompt both appear.
set -u
ISO="$1"; TAG="$2"; WATCH="${3:-240}"; RESETS="${4:-}"
SERIAL="/tmp/p9m5-diag-$TAG.serial"
IMG="/tmp/p9m5-diag-$TAG.img"
RLOG="/tmp/p9m5-diag-$TAG-resets.log"
rm -f "$SERIAL" "$RLOG" "$IMG"
truncate -s 6G "$IMG"
QARGS=(-m 512 -drive "file=$IMG,format=raw,if=virtio" -cdrom "$ISO"
       -display none -serial "file:$SERIAL" -monitor none -net none)
[ -n "$RESETS" ] && QARGS+=(-d cpu_reset -D "$RLOG")
qemu-system-x86_64 "${QARGS[@]}" &
QP=$!
BANNER=NO; LOGIN=NO
for ((t=0; t<WATCH; t+=15)); do
    sleep 15
    kill -0 "$QP" 2>/dev/null || break
    grep -q "Linux version 6.18.65-dracos" "$SERIAL" 2>/dev/null && BANNER=YES
    grep -q "dracos login:" "$SERIAL" 2>/dev/null && LOGIN=YES
    [ "$BANNER" = YES ] && [ "$LOGIN" = YES ] && break
done
kill "$QP" 2>/dev/null; wait "$QP" 2>/dev/null
grep -q "Linux version 6.18.65-dracos" "$SERIAL" 2>/dev/null && BANNER=YES
grep -q "dracos login:" "$SERIAL" 2>/dev/null && LOGIN=YES
BYTES=$(stat -c %s "$SERIAL" 2>/dev/null || echo 0)
NRST=0; [ -f "$RLOG" ] && NRST=$(grep -c "CPU Reset" "$RLOG" 2>/dev/null || echo 0)
echo "DIAG-$TAG-BANNER=$BANNER"
echo "DIAG-$TAG-LOGIN=$LOGIN"
echo "DIAG-$TAG-SERIAL-BYTES=$BYTES"
echo "DIAG-$TAG-CPU-RESETS=$NRST"
echo "DIAG-$TAG-SERIAL=$SERIAL"
rm -f "$IMG"
[ "$BANNER" = YES ] && [ "$LOGIN" = YES ]
