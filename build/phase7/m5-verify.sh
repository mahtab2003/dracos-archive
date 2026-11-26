#!/bin/bash
# Phase 7 M5 verification on the VPS (run in screen dracos-p7m5-verify).
# fmt -> full workspace tests -> build M5 binaries -> M5 e2e ->
# M4/M3/M2 e2e regressions (draclogin, dracdod, account applets and
# drackey all changed in M5) -> sysroot build+verify.
# Log: build/phase7/m5-verify.log
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
echo "M5-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
echo "FMT-EXIT=$?"
cargo test --workspace --no-fail-fast 2>&1 | tee /tmp/m5-workspace-tests.log | grep -E "test result"
echo "WORKSPACE-TESTS-DONE"
cargo build -p drac-coreutils -p dracinit -p dracdo -p drackey -p dracpol -p draclog 2>&1 | tail -2
echo "M5-BUILD-EXIT=$?"
chmod +x build/phase7/m5-audit-e2e.sh
bash build/phase7/m5-audit-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin ./target/debug/dracdo ./target/debug/dracdod ./target/debug/drackey ./target/debug/dracpol ./target/debug/draclog
echo "M5-E2E-EXIT=$?"
bash build/phase7/m4-drackey-e2e.sh ./target/debug/drackey
echo "M4-E2E-REGRESSION-EXIT=$?"
bash build/phase7/m3-dracdo-e2e.sh ./target/debug/dracdo ./target/debug/dracdod
echo "M3-E2E-REGRESSION-EXIT=$?"
bash build/phase7/m2-pam-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin
echo "M2-E2E-REGRESSION-EXIT=$?"
build/phase3/build-sysroot.sh build
echo "SYSROOT-BUILD-EXIT=$?"
build/phase3/build-sysroot.sh verify
echo "SYSROOT-VERIFY-EXIT=$?"
echo "M5-VERIFY-END $(date -u +%FT%TZ)"
