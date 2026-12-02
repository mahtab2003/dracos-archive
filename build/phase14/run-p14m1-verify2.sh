#!/bin/bash
# Phase 14 M1 step 1 verify run 2: drop unused dracpkg dep, full test totals.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
LOG=build/phase14/p14m1-build2.log
exec > >(tee "$LOG") 2>&1
echo "P14M1-VERIFY2-START $(date -u +%FT%TZ)"
cargo build -j2 -p dracinstall-gui
echo "P14M1-BUILD-EXIT=$?"
cargo test -j2 -p dracinstall 2>&1 | grep -E "test result|running" 
echo "P14M1-ENGINE-TEST-DONE"
cargo test -j2 -p dracinstall-gui 2>&1 | grep -E "test result|running"
echo "P14M1-GUI-TEST-DONE"
cargo fmt --check
echo "P14M1-FMT-EXIT=$?"
cargo build -j2 -p dracinstall-gui
echo "P14M1-BUILD2-EXIT=$?"
./target/debug/dracinstall-gui --selftest --out-dir build/phase14
echo "P14M1-SELFTEST-EXIT=$?"
echo "P14M1-VERIFY2-DONE $(date -u +%FT%TZ)"
