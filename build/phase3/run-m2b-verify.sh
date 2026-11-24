#!/bin/bash
# Phase 3 M2b verification on the VPS (authority): build, fmt, tests,
# m2a cross-check (regression), m2b cross-check, REPL pty smoke test.
# Writes a FRESH log (plain redirection, no tee): the previous version
# used `exec > >(tee -a ...)` and its log lost FAIL blocks (5 shown
# for 10 counted failures), so its "41/41" claim could not be trusted.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
LOG=build/phase3/m2b-verify.log
: > "$LOG"
exec > "$LOG" 2>&1
echo "=== M2b verify started $(date -u +%FT%TZ) ==="
chmod +x build/phase3/cross-check-m2a.sh build/phase3/cross-check-m2b.sh build/phase3/pty-smoke.py
echo "--- cargo build --release --workspace"
cargo build --release --workspace 2>&1 | tail -3
echo "--- cargo fmt --check"
cargo fmt --check && echo "fmt clean"
echo "--- cargo test --release --workspace"
cargo test --release --workspace 2>&1 | grep -E "^test result|FAILED|failures:"
echo "--- cross-check-m2a (regression)"
./build/phase3/cross-check-m2a.sh 2>&1 | tail -25
echo "--- cross-check-m2b"
./build/phase3/cross-check-m2b.sh 2>&1 | tail -60
echo "--- pty smoke (REPL line editor + history)"
python3 build/phase3/pty-smoke.py ./target/release/dracsh 2>&1 | tail -12
echo "=== M2b verify finished $(date -u +%FT%TZ) ==="
