#!/bin/bash
# Phase 9 M5 verification on the VPS (run in screen dracos-p9m5-verify).
# fmt -> dracinstall lib (73 tests incl. bootloader) ->
# dracinstall fuzz (6 tests incl. fuzz_grub_cfg) -> workspace check
# -> live boot + offline install proof (test-m5-live.py):
#   A BIOS ext4 Core: boot the live ISO (SeaBIOS), install Core
#     from the signed on-media repo with -net none, reboot from
#     the installed disk to a login prompt
#   B UEFI ext4 Core: same via OVMF
# The installer runs INSIDE the live guest over the serial console
# (root/dracos on the live media); the driver types the install
# commands, stages the kernel + live initramfs into the target
# /boot, installs GRUB from the trees on the ISO, and reboots the
# installed disk. No sudo, no loop devices: QEMU reads the raw
# images directly as the ubuntu user.
# Log: build/phase9/m5-verify.log
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. Every step's real exit is captured and OR-ed into FAIL —
# never the always-0 bare echo shape.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
FAIL=0
echo "M5-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --lib 2>&1 | grep -E "test result"
ILIB_RC=${PIPESTATUS[0]}
echo "M5-DRACINSTALL-LIB-EXIT=$ILIB_RC"
[ "$ILIB_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --test fuzz_parsers 2>&1 | grep -E "test result"
IFUZZ_RC=${PIPESTATUS[0]}
echo "M5-DRACINSTALL-FUZZ-EXIT=$IFUZZ_RC"
[ "$IFUZZ_RC" -ne 0 ] && FAIL=1
cargo check --workspace 2>&1 | tail -2
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-CHECK-EXIT=$WS_RC"
[ "$WS_RC" -ne 0 ] && FAIL=1

# --- preconditions: the run-6 ISO + OVMF ------------------------
ISO=~/dracos/images/x86_64/dracos-live-0.1.0-x86_64.iso
[ -f "$ISO" ] || { echo "M5-ISO-MISSING: $ISO"; exit 1; }
ISO_BYTES=$(stat -c %s "$ISO")
echo "M5-ISO-BYTES=$ISO_BYTES ($(du -h "$ISO" | cut -f1))"
[ "$ISO_BYTES" -eq 257499136 ] || echo "M5-ISO-SIZE-NOTE: not the run-6 size 257499136 (a rebuild landed?)"
[ -f /usr/share/OVMF/OVMF_CODE.fd ] && [ -f /usr/share/OVMF/OVMF_VARS.fd ] \
  || { echo "M5-OVMF-MISSING: /usr/share/OVMF/"; FAIL=1; }
which qemu-system-x86_64 python3 >/dev/null 2>&1 \
  || { echo "M5-TOOLS-MISSING: need qemu-system-x86_64 python3"; exit 1; }
echo "M5-PRECONDITIONS-OK"

# --- Case A: BIOS, ext4, Core ----------------------------------
IMG=/tmp/p9m5-a.img; LOGDIR=/tmp/p9m5-qemu-a
# rm -f first: truncate -s on an EXISTING same-size file is a
# no-op, so a kept image from a failed run survives with its stale
# table — SeaBIOS then tries to boot the disk's MBR instead of the
# CD (verify run 2: the stale 0x55AA made SeaBIOS execute the
# zeroed boot-code area and spin forever, zero serial output).
rm -f "$IMG"
truncate -s 6G "$IMG"
python3 build/phase9/test-m5-live.py --iso "$ISO" --image "$IMG" --mode bios \
  --logdir "$LOGDIR" > /tmp/p9m5-live-a.out 2>&1
A_RC=$?
tail -30 /tmp/p9m5-live-a.out
echo "M5-LIVE-BIOS-EXIT=$A_RC"
[ "$A_RC" -ne 0 ] && FAIL=1
if [ "$A_RC" -eq 0 ]; then rm -f "$IMG"; else echo "M5-KEEP-IMAGE-A: $IMG (BIOS live+install failed, kept for triage)"; fi

# --- Case B: UEFI, ext4, Core ----------------------------------
IMG=/tmp/p9m5-b.img; LOGDIR=/tmp/p9m5-qemu-b
rm -f "$IMG"  # same stale-image trap as case A (see above)
truncate -s 6G "$IMG"
python3 build/phase9/test-m5-live.py --iso "$ISO" --image "$IMG" --mode uefi \
  --logdir "$LOGDIR" > /tmp/p9m5-live-b.out 2>&1
B_RC=$?
tail -30 /tmp/p9m5-live-b.out
echo "M5-LIVE-UEFI-EXIT=$B_RC"
[ "$B_RC" -ne 0 ] && FAIL=1
if [ "$B_RC" -eq 0 ]; then rm -f "$IMG"; else echo "M5-KEEP-IMAGE-B: $IMG (UEFI live+install failed, kept for triage)"; fi

# --- leftovers ---------------------------------------------------
# The verify uses QEMU only (raw images, no loop devices, no
# mounts on the host), so nothing should remain.
if mount | grep -q "/tmp/p9m5-"; then echo "M5-LEFTOVER-MOUNT-FAIL:"; mount | grep "/tmp/p9m5-"; FAIL=1; else echo "M5-LEFTOVER-MOUNT-OK"; fi
if ls /tmp/p9m5-*.img >/dev/null 2>&1; then echo "M5-LEFTOVER-IMAGE-FAIL:"; ls -la /tmp/p9m5-*.img; FAIL=1; else echo "M5-LEFTOVER-IMAGE-OK"; fi
# WireGuard must be untouched: the verify never leaves ~/dracos.
ss -uln 2>/dev/null | grep -qE ":(51820|51821) " && echo "M5-WIREGUARD-OK (UDP 51820/51821 listening)" || echo "M5-WIREGUARD-CHECK: UDP 51820/51821 not seen (report, not fail)"

echo "M5-VERIFY-EXIT=$FAIL"
exit $FAIL
