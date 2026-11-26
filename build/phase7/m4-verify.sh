#!/bin/bash
# Phase 7 M4 verification on the VPS (run in screen dracos-p7m4-verify).
# fmt -> full workspace tests -> build drackey/dracdo -> M4 e2e ->
# M3 e2e regression -> M2 e2e regression (draclogin changed in M4)
# -> sysroot build+verify.
# Log: build/phase7/m4-verify.log
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
echo "M4-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
echo "FMT-EXIT=$?"
cargo test --workspace --no-fail-fast 2>&1 | tee /tmp/m4-workspace-tests.log | grep -E "test result"
echo "WORKSPACE-TESTS-DONE"
cargo build -p drackey -p dracdo -p dracinit -p drac-coreutils 2>&1 | tail -2
echo "DRACKEY-BUILD-EXIT=$?"
chmod +x build/phase7/m4-drackey-e2e.sh
bash build/phase7/m4-drackey-e2e.sh ./target/debug/drackey
echo "M4-E2E-EXIT=$?"
bash build/phase7/m3-dracdo-e2e.sh ./target/debug/dracdo ./target/debug/dracdod
echo "M3-E2E-REGRESSION-EXIT=$?"
bash build/phase7/m2-pam-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin
echo "M2-E2E-REGRESSION-EXIT=$?"
build/phase3/build-sysroot.sh build
echo "SYSROOT-BUILD-EXIT=$?"
build/phase3/build-sysroot.sh verify
echo "SYSROOT-VERIFY-EXIT=$?"
echo "M4-VERIFY-END $(date -u +%FT%TZ)"
