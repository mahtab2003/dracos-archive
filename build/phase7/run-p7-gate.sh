#!/bin/bash
# dracOS Phase 7 M7 — gate runner (run inside screen `dracos-p7m7-gateN`).
#
# Runs, in order, each step continuing past failures so one bad
# scenario does not hide the rest:
#   1. full workspace test suite on the VPS toolchain (release)
#   2. fmt --check
#   3. parser fuzz on the VPS toolchain — account-DB parsers
#      (dracaccount, NEW in M7: the design doc claimed them fuzzed
#      but no fuzz test existed), dracdo policy, drackey vault,
#      dracpam config, dracpol config
#   4. debug build of the Phase 7 crates (the host e2e scripts run
#      target/debug binaries)
#   5. host e2e regressions M1–M6 (account, pam, dracdo, drackey,
#      audit/dracpol, dracbox)
#   6. sysroot rebuild + verify + rootfs repack, so the QEMU
#      scenarios test the CURRENT Phase 7 binaries (the Phase 6 M7
#      lesson: a crate verified on the host build is not in the
#      guest until the sysroot target is rebuilt and the rootfs
#      repacked)
#   7. QEMU breakit — `--scenario main`: the main scenario IS the
#      Phase 7 break-it suite (corrupt /etc/passwd, full disk,
#      dracbox escapes, killed children, power cut mid-useradd,
#      dracdo grant/deny, vault unlock at login, audit verify)
#   8. QEMU powercut (SIGKILL mid-useradd, then boot2 recovery)
#   9. QEMU bad-passwd (wrong-password login refused)
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. The M1–M5 verify scripts all ended with a bare `echo`,
# so they always exited 0 even with failing steps — do NOT copy
# that shape. Every step's real exit is captured below and OR-ed
# into FAIL; the script ends `exit $FAIL`.
#
# Usage: ./run-p7-gate.sh 2>&1 | tee build/phase7/p7-gateN.log
# Exit 0 iff every step exits 0.
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

overall=0
step() {
    local name="$1"; shift
    echo "=== P7-GATE STEP: $name ==="
    "$@"
    local rc=$?
    echo "P7-GATE-STEP $name EXIT=$rc"
    [ "$rc" -ne 0 ] && overall=1
    return 0
}

step workspace cargo test --release --workspace
step fmt cargo fmt --all --check
step fuzz-account cargo test -p dracaccount --release --test fuzz_parsers -- --nocapture
step fuzz-dracdo cargo test -p dracdo --release --test fuzz_policy -- --nocapture
step fuzz-drackey cargo test -p drackey --release --test fuzz_vault -- --nocapture
step fuzz-dracpam cargo test -p dracpam --release --test fuzz_config -- --nocapture
step fuzz-dracpol cargo test -p dracpol --release --test fuzz_config -- --nocapture
step debug-build cargo build -p dracbox -p draclog -p drac-coreutils -p dracinit -p dracdo -p drackey -p dracpol
# M1 runs under sudo -n: the account applets refuse non-root
# ("must be run as root"); every verify script invokes m1-e2e
# that way. Do NOT drop the sudo (gate run 3 lesson).
step m1-e2e sudo -n bash build/phase7/m1-account-e2e.sh ./target/debug/drac-coreutils
step m2-e2e build/phase7/m2-pam-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin
step m3-e2e build/phase7/m3-dracdo-e2e.sh ./target/debug/dracdo ./target/debug/dracdod
step m4-e2e build/phase7/m4-drackey-e2e.sh ./target/debug/drackey
step m5-e2e build/phase7/m5-audit-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin ./target/debug/dracdo ./target/debug/dracdod ./target/debug/drackey ./target/debug/dracpol ./target/debug/draclog
step m6-e2e build/phase7/m6-dracbox-e2e.sh ./target/debug/dracbox ./target/debug/draclog
step sysroot-build build/phase3/build-sysroot.sh build
step sysroot-verify build/phase3/build-sysroot.sh verify
step rootfs build/phase7/build-rootfs-p7m6.sh build
step breakit python3 build/phase7/test-p7-boot.py --scenario main
step powercut python3 build/phase7/test-p7-boot.py --scenario powercut
step bad-passwd python3 build/phase7/test-p7-boot.py --scenario bad-passwd

echo "P7-GATE-EXIT=$overall"
exit "$overall"
