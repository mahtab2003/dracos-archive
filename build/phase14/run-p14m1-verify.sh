#!/bin/bash
# Phase 14 M1 step 1 VPS verification: build + tests + fmt + selftest.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
LOG=build/phase14/p14m1-build.log
exec > >(tee "$LOG") 2>&1
echo "P14M1-VERIFY-START $(date -u +%FT%TZ)"
FAIL=0
cargo build -j2 -p dracinstall -p dracinstall-gui
echo "P14M1-BUILD-EXIT=$?"
cargo test -j2 -p dracinstall 2>&1 | tail -3
cargo test -j2 -p dracinstall-gui 2>&1 | tail -3
cargo fmt --check
echo "P14M1-FMT-EXIT=$?"
cargo build -j2 -p dracinstall-gui
echo "P14M1-BUILD2-EXIT=$?"
./target/debug/dracinstall-gui --selftest --out-dir build/phase14
echo "P14M1-SELFTEST-EXIT=$?"
echo "P14M1-VERIFY-DONE $(date -u +%FT%TZ)"
