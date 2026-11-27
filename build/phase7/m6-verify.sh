#!/bin/bash
# Phase 7 M6 verification on the VPS (run in screen dracos-p7m6-verify).
# fmt -> full workspace tests -> build M6 binaries -> M6 e2e ->
# M5/M4/M3/M2 e2e regressions -> sysroot build+verify.
# Log: build/phase7/m6-verify.log
#
# NOTE: do not run this while the kernel rebuild (screen
# dracos-kernel-p7m6) is still going — 2 vCPUs, 956 MB RAM; the
# cargo build would fight it. Check the kernel log first.
# NOTE: do not run this while the kernel rebuild (screen
# dracos-kernel-p7m6) is still going — 2 vCPUs, 956 MB RAM; the
# cargo build would fight it. Check the kernel log first.
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. The first M6 cut ended with a bare `echo`, so the script
# always exited 0 and both verify runs logged M6-VERIFY-EXIT=0
# despite failing steps; the build step's `$?` was also `tail`'s
# exit, not cargo's. Every step's real exit is captured below
# (PIPESTATUS[0] for the piped cargo steps) and OR-ed into FAIL.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
FAIL=0
echo "M6-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo test --workspace --no-fail-fast 2>&1 | tee /tmp/m6-workspace-tests.log | grep -E "test result"
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-EXIT=$WS_RC"
[ "$WS_RC" -ne 0 ] && FAIL=1
cargo build -p dracbox -p draclog -p drac-coreutils -p dracinit -p dracdo -p drackey -p dracpol 2>&1 | tail -2
BUILD_RC=${PIPESTATUS[0]}
echo "M6-BUILD-EXIT=$BUILD_RC"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
chmod +x build/phase7/m6-dracbox-e2e.sh
bash build/phase7/m6-dracbox-e2e.sh ./target/debug/dracbox ./target/debug/draclog
E2E_RC=$?
echo "M6-E2E-EXIT=$E2E_RC"
[ "$E2E_RC" -ne 0 ] && FAIL=1
bash build/phase7/m5-audit-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin ./target/debug/dracdo ./target/debug/dracdod ./target/debug/drackey ./target/debug/dracpol ./target/debug/draclog
M5_RC=$?
echo "M5-E2E-REGRESSION-EXIT=$M5_RC"
[ "$M5_RC" -ne 0 ] && FAIL=1
bash build/phase7/m4-drackey-e2e.sh ./target/debug/drackey
M4_RC=$?
echo "M4-E2E-REGRESSION-EXIT=$M4_RC"
[ "$M4_RC" -ne 0 ] && FAIL=1
bash build/phase7/m3-dracdo-e2e.sh ./target/debug/dracdo ./target/debug/dracdod
M3_RC=$?
echo "M3-E2E-REGRESSION-EXIT=$M3_RC"
[ "$M3_RC" -ne 0 ] && FAIL=1
bash build/phase7/m2-pam-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin
M2_RC=$?
echo "M2-E2E-REGRESSION-EXIT=$M2_RC"
[ "$M2_RC" -ne 0 ] && FAIL=1
build/phase3/build-sysroot.sh build
SYSB_RC=$?
echo "SYSROOT-BUILD-EXIT=$SYSB_RC"
[ "$SYSB_RC" -ne 0 ] && FAIL=1
build/phase3/build-sysroot.sh verify
SYSV_RC=$?
echo "SYSROOT-VERIFY-EXIT=$SYSV_RC"
[ "$SYSV_RC" -ne 0 ] && FAIL=1
echo "M6-VERIFY-END $(date -u +%FT%TZ)"
echo "M6-VERIFY-EXIT=$FAIL"
exit "$FAIL"
