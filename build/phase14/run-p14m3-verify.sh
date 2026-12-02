#!/bin/bash
# Phase 14 M3 step 1 — parent verification of the builder's live-desktop work.
# Re-proves, with full logs (no tail truncation): 0-warning build of the
# fixed signal-handler code, fmt, lib test totals, and the honest-failure
# path for `dracwm --live-desktop` with /dev/dri hidden in a mount namespace.
# Runs on the VPS in screen dracos-p14m3-verify, log p14m3-verify.log.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
LOG=build/phase14/p14m3-verify.log
: > "$LOG"
FAIL=0
echo "P14M3-VERIFY-START $(date -u +%FT%TZ)" | tee -a "$LOG"

# 1. Explicit build (bin targets are rebuilt by cargo build, not cargo test).
touch crates/dracwm/src/session.rs
cargo build -p dracwm -p dracdesk -p dracinstall-gui -j2 > "$LOG.build" 2>&1
BUILD_RC=$?
echo "P14M3-BUILD-EXIT=$BUILD_RC" | tee -a "$LOG"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
WARN_COUNT=$(grep -c "^warning" "$LOG.build" || true)
echo "P14M3-BUILD-WARNINGS=$WARN_COUNT" | tee -a "$LOG"
[ "$WARN_COUNT" -ne 0 ] && { echo "warnings:"; grep -A 4 "^warning" "$LOG.build" | tee -a "$LOG"; FAIL=1; }
tail -2 "$LOG.build" | tee -a "$LOG"

# 2. fmt over the touched crates.
cargo fmt -p dracwm -p dracdesk --check > "$LOG.fmt" 2>&1
FMT_RC=$?
echo "P14M3-FMT-EXIT=$FMT_RC" | tee -a "$LOG"
[ "$FMT_RC" -ne 0 ] && FAIL=1

# 3. Lib tests (full totals, no tail truncation).
cargo test -p dracwm -p dracdesk > "$LOG.test" 2>&1
TEST_RC=$?
echo "P14M3-TEST-EXIT=$TEST_RC" | tee -a "$LOG"
[ "$TEST_RC" -ne 0 ] && FAIL=1
grep -h "test result" "$LOG.test" | tee -a "$LOG"

# 4. Honest failure: hide /dev/dri in a user+mount namespace, run
# --live-desktop, expect LIVE-DESKTOP-FAIL + non-zero exit, no frame.
# (The host HAS /dev/dri/card0, so a bare host run would try a real
# session — never run it unhidden.)
mkdir -p /tmp/dracos-nodri
unshare -rm sh -c 'mount -t tmpfs none /dev/dri && /home/ubuntu/dracos/target/debug/dracwm --live-desktop; echo LIVE-DESKTOP-HIDDEN-DRI-EXIT=$?' > "$LOG.honest" 2>&1
HONEST_RC=$?
echo "P14M3-HONEST-EXIT=$HONEST_RC" | tee -a "$LOG"
cat "$LOG.honest" | tee -a "$LOG"
grep -q "LIVE-DESKTOP-FAIL" "$LOG.honest" || { echo "P14M3-HONEST-MARKER-MISSING"; FAIL=1; }
grep -q "LIVE-DESKTOP-HIDDEN-DRI-EXIT=1" "$LOG.honest" || { echo "P14M3-HONEST-EXIT-NOT-1"; FAIL=1; }
[ -f frame-live-desktop.png ] && { echo "P14M3-HONEST-FRAME-FAIL: frame written on the failure path"; FAIL=1; }

echo "P14M3-VERIFY-EXIT=$FAIL" | tee -a "$LOG"
exit $FAIL
