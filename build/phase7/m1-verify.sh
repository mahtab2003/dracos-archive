#!/bin/bash
# Phase 7 M1 verification on the VPS (run in screen dracos-p7m1-verify).
# fmt -> full workspace tests -> M1 e2e (under sudo: the account tools
# require root; DRAC_ACCOUNT_ROOT keeps everything in a scratch dir).
# Log: build/phase7/m1-verify.log
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
echo "M1-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
echo "FMT-EXIT=$?"
cargo test --workspace --no-fail-fast 2>&1 | tee /tmp/m1-workspace-tests.log | grep -E "test result"
echo "WORKSPACE-TESTS-DONE"
cargo build -p drac-coreutils 2>&1 | tail -2
sudo -n bash build/phase7/m1-account-e2e.sh ./target/debug/drac-coreutils
echo "M1-E2E-EXIT=$?"
echo "M1-VERIFY-END $(date -u +%FT%TZ)"
