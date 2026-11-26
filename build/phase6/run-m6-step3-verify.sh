#!/bin/bash
# Phase 6 M6 step 3 — VPS verification: full workspace tests + fmt +
# M4/M5 CLI e2e regression + the new M6 group e2e. Run in screen
# (named dracos-p6m6s3-verify); the log is build/phase6/m6-step3-verify.log.
# Each step prints its own PASS/FAIL marker; the script stops at the
# first failure so the log shows exactly what broke.
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
LOG="$PWD/build/phase6/m6-step3-verify.log"
exec > >(tee -a "$LOG") 2>&1

step() { # step <label> <cmd...>
  local label="$1"; shift
  echo "=== $label ==="
  if "$@"; then echo "M6S3-VERIFY-OK: $label"; else echo "M6S3-VERIFY-FAIL: $label"; exit 1; fi
}

step "workspace tests" cargo test --workspace
step "fmt check" cargo fmt --all --check
step "debug build dracpkg" cargo build -p dracpkg
step "M4 CLI e2e (regression)" bash build/phase6/m4-cli-e2e.sh
step "M5 CLI e2e (regression)" bash build/phase6/m5-cli-e2e.sh
step "M6 group CLI e2e" bash build/phase6/m6-group-e2e.sh
echo "M6S3-VERIFY-ALL-OK"
