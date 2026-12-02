#!/bin/bash
# Phase 14 M3 step 2 fix round 2 — parent verification of the
# guest-run-2 fixes (dracwm live work area below the desk panel,
# compositor frame check for the installer ember bar, dracinit
# ctl stop cancels a pending restart). Re-proves, with full logs
# (no tail truncation): 0-warning build, fmt, lib+bin test totals
# incl. the new control_stop test, and the two compositor
# regressions (--desk-test, --install-test).
# Runs on the VPS in screen dracos-p14m3-fix2-verify, log
# p14m3-fix2-verify.log.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
LOG=build/phase14/p14m3-fix2-verify.log
: > "$LOG"
FAIL=0
echo "P14M3-FIX2-VERIFY-START $(date -u +%FT%TZ)" | tee -a "$LOG"

# 1. Explicit build (bin targets are rebuilt by cargo build, not cargo test).
cargo build -p dracwm -p dracdesk -p dracinstall-gui -p dracinit -j2 > "$LOG.build" 2>&1
BUILD_RC=$?
echo "P14M3-FIX2-BUILD-EXIT=$BUILD_RC" | tee -a "$LOG"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
WARN_COUNT=$(grep -c "^warning" "$LOG.build" || true)
echo "P14M3-FIX2-BUILD-WARNINGS=$WARN_COUNT" | tee -a "$LOG"
[ "$WARN_COUNT" -ne 0 ] && { echo "warnings:"; grep -A 4 "^warning" "$LOG.build" | tee -a "$LOG"; FAIL=1; }
tail -2 "$LOG.build" | tee -a "$LOG"

# 2. fmt over the touched crates.
cargo fmt -p dracwm -p dracinit --check > "$LOG.fmt" 2>&1
FMT_RC=$?
echo "P14M3-FIX2-FMT-EXIT=$FMT_RC" | tee -a "$LOG"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cat "$LOG.fmt" | tee -a "$LOG"

# 3. Lib + bin tests (full totals, no tail truncation).
cargo test -p dracwm -p dracdesk -p dracinstall-gui -p dracinit > "$LOG.test" 2>&1
TEST_RC=$?
echo "P14M3-FIX2-TEST-EXIT=$TEST_RC" | tee -a "$LOG"
[ "$TEST_RC" -ne 0 ] && FAIL=1
grep -h "test result" "$LOG.test" | tee -a "$LOG"
grep -q "control_stop_cancels_pending_restart" "$LOG.test" || { echo "P14M3-FIX2-NEW-TEST-MISSING"; FAIL=1; }

# 4. Compositor regressions: desk-test (launcher default unchanged)
# and install-test (installer keys still work with the keymap read).
./target/debug/dracwm --desk-test > "$LOG.desk" 2>&1
DESK_RC=$?
echo "P14M3-FIX2-DESK-EXIT=$DESK_RC" | tee -a "$LOG"
[ "$DESK_RC" -ne 0 ] && FAIL=1
grep -q "SESSION-TEST-OK" "$LOG.desk" || { echo "P14M3-FIX2-DESK-NO-OK"; FAIL=1; }
./target/debug/dracwm --install-test > "$LOG.install" 2>&1
INSTALL_RC=$?
echo "P14M3-FIX2-INSTALL-EXIT=$INSTALL_RC" | tee -a "$LOG"
[ "$INSTALL_RC" -ne 0 ] && FAIL=1
grep -q "SESSION-TEST-OK" "$LOG.install" || { echo "P14M3-FIX2-INSTALL-NO-OK"; FAIL=1; }
grep -q "INSTALL-KEYMAP-OK" "$LOG.install" || { echo "P14M3-FIX2-INSTALL-NO-KEYMAP-OK"; FAIL=1; }

echo "P14M3-FIX2-VERIFY-EXIT=$FAIL" | tee -a "$LOG"
exit $FAIL
