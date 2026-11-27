#!/bin/bash
# dracOS Phase 8 M7 — gate runner (run inside screen `dracos-p8-gateN`).
#
# Runs, in order, each step continuing past failures so one bad
# scenario does not hide the rest:
#   1. full workspace test suite on the VPS toolchain (release)
#   2. fmt --check
#   3. parser fuzz on the VPS toolchain — account-DB parsers
#      (dracaccount), dracdo policy, drackey vault, dracpam config,
#      dracpol config (the Phase 7 gate set) + dractui input-parser
#      fuzz (new in Phase 8)
#   4. debug build of the whole workspace (the host e2e scripts run
#      target/debug binaries; cargo test --workspace does NOT
#      materialise all of them — the M1 verify run 1 lesson)
#   5. host e2e regressions M1–M7 (dractui, dracfm-tui, dracedit,
#      dracmon-tui + draclog view, dracpkg tui, dracnet/dracdisk tui,
#      dracsettings-tui incl. §E control channel) + Phase 7 M6/M5/
#      M4/M3/M2 regressions (dracbox, audit, drackey, dracdo, pam)
#   6. sysroot rebuild + verify, so the QEMU scenarios test the
#      CURRENT Phase 8 binaries (the Phase 6 M7 lesson: a crate
#      verified on the host build is not in the guest until the
#      sysroot target is rebuilt and the rootfs repacked)
#   7. TUI rootfs build (real .drac packages + signed drac-tui group)
#   8. QEMU — `--scenario main`: boot, `dracinit ctl` against the
#      real PID 1, Core-state check, group install drac-tui, all
#      eight TUI entry points open/navigate/quit in-guest, group
#      remove back to Core, budgets measured
#   9. QEMU powercut (account-DB cut, Phase 7 regression on the p8
#      image) + bad-passwd (p7m6 variant: draclogin unchanged)
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. The M1–M5 verify scripts all ended with a bare `echo`,
# so they always exited 0 even with failing steps — do NOT copy
# that shape. Every step's real exit is captured below and OR-ed
# into FAIL; the script ends `exit $FAIL`.
#
# Usage: ./run-p8-gate.sh 2>&1 | tee build/phase8/p8-gateN.log
# Exit 0 iff every step exits 0.
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

overall=0
step() {
    local name="$1"; shift
    echo "=== P8-GATE STEP: $name ==="
    "$@"
    local rc=$?
    echo "P8-GATE-STEP $name EXIT=$rc"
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
step fuzz-dractui cargo test -p dractui --release --test fuzz_parsers -- --nocapture
step debug-build cargo build --workspace
step m1-e2e bash build/phase8/m1-dractui-e2e.sh ./target/debug/dractui-demo
step m2-e2e bash build/phase8/m2-dracfm-e2e.sh ./target/debug/dracfm-tui
step m3-e2e bash build/phase8/m3-dracedit-e2e.sh ./target/debug/dracedit
step m4-e2e bash build/phase8/m4-dracmon-e2e.sh ./target/debug/dracmon-tui ./target/debug/draclog
step m5-e2e bash build/phase8/m5-dracpkg-e2e.sh ./target/debug/dracpkg
step m6-net-e2e bash build/phase8/m6-dracnet-e2e.sh ./target/debug/dracnet
step m6-disk-e2e bash build/phase8/m6-dracdisk-e2e.sh ./target/debug/dracdisk
step m7-e2e bash build/phase8/m7-dracsettings-e2e.sh ./target/debug/dracsettings-tui ./target/debug/dracinit
# Phase 7 regressions. M1 runs under sudo -n: the account applets
# refuse non-root ("must be run as root"); every verify script
# invokes m1-e2e that way. Do NOT drop the sudo (gate run 3 lesson).
step p7-m6-e2e bash build/phase7/m6-dracbox-e2e.sh ./target/debug/dracbox ./target/debug/draclog
step p7-m5-e2e bash build/phase7/m5-audit-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin ./target/debug/dracdo ./target/debug/dracdod ./target/debug/drackey ./target/debug/dracpol ./target/debug/draclog
step p7-m4-e2e bash build/phase7/m4-drackey-e2e.sh ./target/debug/drackey
step p7-m3-e2e bash build/phase7/m3-dracdo-e2e.sh ./target/debug/dracdo ./target/debug/dracdod
step p7-m2-e2e bash build/phase7/m2-pam-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin
step p7-m1-e2e sudo -n bash build/phase7/m1-account-e2e.sh ./target/debug/drac-coreutils
step sysroot-build build/phase3/build-sysroot.sh build
step sysroot-verify build/phase3/build-sysroot.sh verify
step rootfs build/phase8/build-rootfs-p8.sh build
step qemu python3 build/phase8/test-p8-boot.py --scenario all

echo "P8-GATE-EXIT=$overall"
exit "$overall"
