#!/bin/bash
# Phase 8 M7 control-channel verification on the VPS (run in screen dracos-p8m7ctl-verify).
# fmt -> full workspace tests -> build dracinit + dracsettings-tui
# -> M7 dracsettings e2e (incl. §E control channel) -> M6 e2e
# regressions -> M5/M4/M3/M2/M1 e2e regressions ->
# Phase 7 M6/M5/M4/M3/M2 e2e regressions -> sysroot build+verify
# (incl. the dracinit ctl smoke).
# Log: build/phase8/m7ctl-verify.log
#
# NOTE: do not run this while a kernel build is going — 2 vCPUs,
# 956 MB RAM; the cargo build would fight it. No kernel build is
# running at M7 start.
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. Every step's real exit is captured (PIPESTATUS[0] for the
# piped cargo steps) and OR-ed into FAIL — never the always-0 bare
# echo shape of the old M1–M5 verify scripts.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
FAIL=0
echo "M7CTL-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo test --workspace --no-fail-fast 2>&1 | tee build/phase8/m7ctl-workspace-tests.log | grep -E "test result"
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-EXIT=$WS_RC"
[ "$WS_RC" -ne 0 ] && FAIL=1
cargo build -p dracsettings-tui -p dracinit 2>&1 | tail -2
BUILD_RC=${PIPESTATUS[0]}
echo "M7CTL-BUILD-EXIT=$BUILD_RC"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
chmod +x build/phase8/m7-dracsettings-e2e.sh build/phase8/m7-pty-driver.py build/phase8/m7ctl-fake-server.py
bash build/phase8/m7-dracsettings-e2e.sh ./target/debug/dracsettings-tui ./target/debug/dracinit
M7_RC=$?
echo "M7-E2E-EXIT=$M7_RC"
[ "$M7_RC" -ne 0 ] && FAIL=1
# DEBUG BUILD: the regression e2e scripts invoke plain binaries under
# target/debug/ (dracbox, draclog, dracinit, dracgetty, draclogin,
# dractui-demo, dracfm-tui, dracedit, dracmon-tui, dracnet, dracdisk).
# cargo test --workspace does NOT materialise all of them — after
# the Phase 8 cleanup deleted target/debug, M1 verify run 1 proved
# dracbox/draclog/draclogin were missing while the other crates'
# binaries were rebuilt by the test step. Build every debug binary
# explicitly here; never rely on the test step to populate
# target/debug/.
cargo build --workspace 2>&1 | tail -2
DEBUGBUILD_RC=${PIPESTATUS[0]}
echo "DEBUG-BUILD-EXIT=$DEBUGBUILD_RC"
[ "$DEBUGBUILD_RC" -ne 0 ] && FAIL=1
bash build/phase8/m6-dracnet-e2e.sh ./target/debug/dracnet
M6N_RC=$?
echo "M6-NET-E2E-REGRESSION-EXIT=$M6N_RC"
[ "$M6N_RC" -ne 0 ] && FAIL=1
bash build/phase8/m6-dracdisk-e2e.sh ./target/debug/dracdisk
M6D_RC=$?
echo "M6-DISK-E2E-REGRESSION-EXIT=$M6D_RC"
[ "$M6D_RC" -ne 0 ] && FAIL=1
bash build/phase8/m5-dracpkg-e2e.sh ./target/debug/dracpkg
M5_RC=$?
echo "M5-E2E-REGRESSION-EXIT=$M5_RC"
[ "$M5_RC" -ne 0 ] && FAIL=1
bash build/phase8/m4-dracmon-e2e.sh ./target/debug/dracmon-tui ./target/debug/draclog
M4_RC=$?
echo "M4-E2E-REGRESSION-EXIT=$M4_RC"
[ "$M4_RC" -ne 0 ] && FAIL=1
bash build/phase8/m3-dracedit-e2e.sh ./target/debug/dracedit
M3E_RC=$?
echo "M3-E2E-REGRESSION-EXIT=$M3E_RC"
[ "$M3E_RC" -ne 0 ] && FAIL=1
bash build/phase8/m2-dracfm-e2e.sh ./target/debug/dracfm-tui
M2_RC=$?
echo "M2-E2E-REGRESSION-EXIT=$M2_RC"
[ "$M2_RC" -ne 0 ] && FAIL=1
bash build/phase8/m1-dractui-e2e.sh ./target/debug/dractui-demo
M1_RC=$?
echo "M1-E2E-REGRESSION-EXIT=$M1_RC"
[ "$M1_RC" -ne 0 ] && FAIL=1
bash build/phase7/m6-dracbox-e2e.sh ./target/debug/dracbox ./target/debug/draclog
M6P7_RC=$?
echo "M6-E2E-REGRESSION-EXIT=$M6P7_RC"
[ "$M6P7_RC" -ne 0 ] && FAIL=1
bash build/phase7/m5-audit-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin ./target/debug/dracdo ./target/debug/dracdod ./target/debug/drackey ./target/debug/dracpol ./target/debug/draclog
M5P7_RC=$?
echo "M5-E2E-REGRESSION-EXIT=$M5P7_RC"
[ "$M5P7_RC" -ne 0 ] && FAIL=1
bash build/phase7/m4-drackey-e2e.sh ./target/debug/drackey
M4P7_RC=$?
echo "M4-E2E-REGRESSION-EXIT=$M4P7_RC"
[ "$M4P7_RC" -ne 0 ] && FAIL=1
bash build/phase7/m3-dracdo-e2e.sh ./target/debug/dracdo ./target/debug/dracdod
M3_RC=$?
echo "M3-E2E-REGRESSION-EXIT=$M3_RC"
[ "$M3_RC" -ne 0 ] && FAIL=1
bash build/phase7/m2-pam-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin
M2P_RC=$?
echo "M2-E2E-REGRESSION-EXIT=$M2P_RC"
[ "$M2P_RC" -ne 0 ] && FAIL=1
build/phase3/build-sysroot.sh build
SYSB_RC=$?
echo "SYSROOT-BUILD-EXIT=$SYSB_RC"
[ "$SYSB_RC" -ne 0 ] && FAIL=1
build/phase3/build-sysroot.sh verify
SYSV_RC=$?
echo "SYSROOT-VERIFY-EXIT=$SYSV_RC"
[ "$SYSV_RC" -ne 0 ] && FAIL=1
echo "M7CTL-VERIFY-END $(date -u +%FT%TZ)"
echo "M7CTL-VERIFY-EXIT=$FAIL"
exit "$FAIL"
