#!/bin/bash
# dracOS Phase 4 M7 — gate runner (run inside screen `dracos-m7-gate`).
#
# Runs, in order, each step continuing past failures so one bad
# scenario does not hide the rest:
#   1. parser fuzz on the VPS toolchain (dracdisk tests/fuzz_parsers.rs)
#   2. QEMU resize-online (btrfs + xfs online grow)
#   3. QEMU breakit (adversarial suite)
#   4. QEMU powercut (kill mid-format + recovery)
#
# Usage: ./run-m7-gate.sh 2>&1 | tee build/phase4/m7-gate.log
# Exit 0 iff every step exits 0.
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

overall=0
step() {
    local name="$1"; shift
    echo "=== M7 STEP: $name ==="
    "$@"
    local rc=$?
    echo "M7-STEP $name EXIT=$rc"
    [ "$rc" -ne 0 ] && overall=1
    return 0
}

step fuzz cargo test -p dracdisk --release --test fuzz_parsers -- --nocapture
step resize-online python3 build/phase4/test-m7-boot.py --scenario resize-online
step breakit python3 build/phase4/test-m7-boot.py --scenario breakit
step powercut python3 build/phase4/test-m7-boot.py --scenario powercut

echo "M7-GATE-EXIT=$overall"
exit "$overall"
