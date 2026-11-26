#!/bin/bash
# Phase 6 M5 verification on the VPS: workspace tests -> fmt -> M4 CLI
# e2e (regression) -> M5 CLI e2e. Run in screen `dracos-m5-verify`;
# progress lands in build/phase6/m5-verify.log.
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
LOG="$PWD/build/phase6/m5-verify.log"
: > "$LOG"
run() { # run <label> <cmd...>
  local label="$1"; shift
  echo "=== $label ===" >> "$LOG"
  "$@" >> "$LOG" 2>&1
  echo "M5-VERIFY $label EXIT=$?" >> "$LOG"
}
run workspace cargo test --workspace -j2
run fmt cargo fmt --all --check
run m4-e2e bash build/phase6/m4-cli-e2e.sh
run m5-e2e bash build/phase6/m5-cli-e2e.sh
echo "M5-VERIFY ALL-DONE" >> "$LOG"
