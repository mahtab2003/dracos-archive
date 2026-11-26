#!/bin/bash
# dracOS Phase 5 M7 — gate runner (run inside screen `dracos-m7-gate`).
#
# Runs, in order, each step continuing past failures so one bad
# scenario does not hide the rest:
#   1. full workspace test suite on the VPS toolchain
#      (cargo test --release --workspace + fmt --check)
#   2. parser fuzz on the VPS toolchain (dracnet tests/fuzz_parsers.rs
#      — DHCP/DNS, M2 — and tests/fuzz_parsers_m7.rs — profiles, VPN
#      profiles, wifi replies, portal, SNTP, wall validation)
#   3. sysroot rebuild + verify + rootfs repack, so the QEMU
#      scenarios test the CURRENT dracnet (the M5 lesson: a crate
#      verified on the host build is not in the guest until the
#      sysroot target is rebuilt and the rootfs repacked)
#   4. QEMU breakit (malformed input, corrupt profiles, killed
#      dracnet, firewall bypass, panic sweep)
#   5. QEMU powercut (SIGKILL mid-lease + clean re-acquire)
#
# Usage: ./run-m7-gate.sh 2>&1 | tee build/phase5/m7-gate.log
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

step workspace cargo test --release --workspace
step fmt cargo fmt --check --workspace
step fuzz-m2 cargo test -p dracnet --release --test fuzz_parsers -- --nocapture
step fuzz-m7 cargo test -p dracnet --release --test fuzz_parsers_m7 -- --nocapture
step sysroot-build build/phase3/build-sysroot.sh build
step sysroot-verify build/phase3/build-sysroot.sh verify
step rootfs build/phase5/build-rootfs-m6.sh build
step breakit python3 build/phase5/test-m7-boot.py --scenario breakit
step powercut python3 build/phase5/test-m7-boot.py --scenario powercut

echo "M7-GATE-EXIT=$overall"
exit "$overall"
