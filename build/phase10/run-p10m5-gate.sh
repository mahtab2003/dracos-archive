#!/bin/bash
# dracOS Phase 10 M5 — gate runner (run inside screen `dracos-p10m5-gate`).
#
# Runs, in order, each step continuing past failures so one bad
# step does not hide the rest (the Phase 9 gate pattern):
#   1. fmt --check
#   2. full workspace test suite on the VPS toolchain (release)
#   3. sysroot verify per arch (i686, aarch64, armv7) — read-only:
#      readelf linkage, max GLIBC <= 2.44, sysroot-loader smokes
#   4. QEMU boot per arch (M1 i686, M2 aarch64 virt, M3 armv7 virt)
#   5. Pi boot armv7 (test-p10m4-boot.py --arch armv7)
#   6. Pi boot aarch64 — EXPECTED FAULT: the raspi3b PL011 RX fault
#      (diag7, 2026-11-30) stops the run at the password prompt,
#      4/5 checks. The gate treats exactly that shape (4 CHECK
#      PASS + "password prompt for root: FAIL", exit 1) as the
#      documented QEMU-side defect, NOT a gate failure; anything
#      else fails the gate. Real-Pi boot stays an owner checklist
#      item (plan §12.5).
#   7. break-it (test-p10m5-breakit.py): corrupt initramfs,
#      missing rootfs, QEMU kill mid-boot + reboot, wrong-arch exec
#   8. budgets (measured, not asserted): Pi image bytes, kernel
#      + initramfs bytes per arch
#
# DISK: each Pi boot copies a 1 GiB test image into its logdir and
# the boot scripts do NOT clean up after themselves (M4 lesson) —
# this runner deletes each Pi test copy right after its step.
# Peak extra disk during the gate is one 1 GiB copy at a time.
#
# EXIT REPORTING: every step's real exit is captured and OR-ed
# into FAIL; the script ends `exit $FAIL`.
#
# Usage: ./run-p10m5-gate.sh 2>&1 | tee build/phase10/p10m5-gate.log
# Exit 0 iff every step exits 0 (with the aarch64 Pi boot's
# documented 4/5 expected-fault counted as a pass).
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

overall=0
step() {
    local name="$1"; shift
    echo "=== P10M5-GATE STEP: $name ==="
    "$@"
    local rc=$?
    echo "P10M5-GATE-STEP $name EXIT=$rc"
    [ "$rc" -ne 0 ] && overall=1
    return 0
}

step fmt cargo fmt --all --check
step workspace cargo test --release --workspace

step sysroot-verify-i686 bash build/phase10/build-sysroot-i686.sh verify
step sysroot-verify-aarch64 bash build/phase10/build-sysroot-aarch64.sh verify
step sysroot-verify-armv7 bash build/phase10/build-sysroot-armv7.sh verify

step boot-i686 python3 build/phase10/test-p10m1-boot.py
step boot-aarch64-virt python3 build/phase10/test-p10m2-boot.py
step boot-armv7-virt python3 build/phase10/test-p10m3-boot.py

step boot-pi-armv7 python3 build/phase10/test-p10m4-boot.py --arch armv7
rm -f build/phase10/p10m4-boot-armv7/dracos-pi-armv7-test.img
echo "P10M5-GATE-CLEANUP pi-armv7 test copy deleted"

# --- Pi aarch64: expected fault (see header) ----------------------
echo "=== P10M5-GATE STEP: boot-pi-aarch64 (expected-fault) ==="
python3 build/phase10/test-p10m4-boot.py --arch aarch64 \
    > build/phase10/p10m5-gate-pi-aarch64.log 2>&1
pi_rc=$?
rm -f build/phase10/p10m4-boot-aarch64/dracos-pi-aarch64-test.img
echo "P10M5-GATE-CLEANUP pi-aarch64 test copy deleted"
pass_count=$(grep -c "^CHECK .*: PASS$" \
    build/phase10/p10m5-gate-pi-aarch64.log || true)
if [ "$pi_rc" -eq 1 ] && [ "$pass_count" -eq 4 ] \
   && grep -q "^CHECK password prompt for root: FAIL$" \
        build/phase10/p10m5-gate-pi-aarch64.log; then
    echo "P10M5-GATE-STEP boot-pi-aarch64 EXPECTED-FAULT 4/5 (QEMU raspi3b PL011 RX fault, diag7) — counted as pass"
elif [ "$pi_rc" -eq 0 ]; then
    echo "P10M5-GATE-STEP boot-pi-aarch64 EXIT=0 — the RX fault is GONE (unexpected improvement; gate still passes, report must be updated)"
else
    echo "P10M5-GATE-STEP boot-pi-aarch64 EXIT=$pi_rc — NOT the documented 4/5 fault"
    overall=1
fi

step breakit python3 build/phase10/test-p10m5-breakit.py

# --- budgets (measured, not asserted) ------------------------------
echo "=== P10M5-GATE BUDGETS ==="
for f in images/pi/dracos-pi-aarch64-0.1.0.img \
         images/pi/dracos-pi-armv7-0.1.0.img \
         images/aarch64/Image-6.18.65-dracos \
         images/armv7/zImage-6.18.65-dracos \
         images/aarch64/initramfs-p10m2-6.18.65-dracos.cpio.gz \
         images/armv7/initramfs-p10m3-6.18.65-dracos.cpio.gz; do
    if [ -f "$f" ]; then
        echo "P10M5-BUDGET $f $(stat -c %s "$f") bytes"
    else
        echo "P10M5-BUDGET $f MISSING"
        overall=1
    fi
done

echo "P10M5-GATE-EXIT=$overall"
exit "$overall"
