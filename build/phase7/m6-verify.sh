#!/bin/bash
# Phase 7 M6 verification on the VPS (run in screen dracos-p7m6-verify).
# fmt -> full workspace tests -> build M6 binaries -> M6 e2e ->
# M5/M4/M3/M2 e2e regressions -> sysroot build+verify.
# Log: build/phase7/m6-verify.log
#
# NOTE: do not run this while the kernel rebuild (screen
# dracos-kernel-p7m6) is still going — 2 vCPUs, 956 MB RAM; the
# cargo build would fight it. Check the kernel log first.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
echo "M6-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
echo "FMT-EXIT=$?"
cargo test --workspace --no-fail-fast 2>&1 | tee /tmp/m6-workspace-tests.log | grep -E "test result"
echo "WORKSPACE-TESTS-DONE"
cargo build -p dracbox -p draclog -p drac-coreutils -p dracinit -p dracdo -p drackey -p dracpol 2>&1 | tail -2
echo "M6-BUILD-EXIT=$?"
chmod +x build/phase7/m6-dracbox-e2e.sh
bash build/phase7/m6-dracbox-e2e.sh ./target/debug/dracbox ./target/debug/draclog
echo "M6-E2E-EXIT=$?"
bash build/phase7/m5-audit-e2e.sh ./target/debug/drac-coreutils ./target/debug/draclogin ./target/debug/dracdo ./target/debug/dracdod ./target/debug/drackey ./target/debug/dracpol ./target/debug/draclog
echo "M5-E2E-REGRESSION-EXIT=$?"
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
echo "M6-VERIFY-END $(date -u +%FT%TZ)"
