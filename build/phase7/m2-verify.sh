#!/bin/bash
# Phase 7 M2 verification on the VPS (run in screen dracos-p7m2-verify).
# fmt -> full workspace tests -> build drac-coreutils + dracinit ->
# M1 e2e regression (sudo) -> M2 e2e -> sysroot build+verify.
# Log: build/phase7/m2-verify.log
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
echo "M2-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
echo "FMT-EXIT=$?"
cargo test --workspace --no-fail-fast 2>&1 | tee /tmp/m2-workspace-tests.log | grep -E "test result"
echo "WORKSPACE-TESTS-DONE"
cargo build -p drac-coreutils -p dracinit 2>&1 | tail -2
sudo -n bash build/phase7/m1-account-e2e.sh ./target/debug/drac-coreutils
echo "M1-E2E-REGRESSION-EXIT=$?"
bash build/phase7/m2-pam-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin
echo "M2-E2E-EXIT=$?"
build/phase3/build-sysroot.sh build
echo "SYSROOT-BUILD-EXIT=$?"
build/phase3/build-sysroot.sh verify
echo "SYSROOT-VERIFY-EXIT=$?"
echo "M2-VERIFY-END $(date -u +%FT%TZ)"
