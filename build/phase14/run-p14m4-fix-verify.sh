#!/bin/bash
# Phase 14 M4 fix verification (run 1 triage fixes): EmptyFrame no-op in
# dracwm drm.rs render_frame + driver repo-path fix.
# Runs on the VPS in screen dracos-p14m4-fix-verify; log build/phase14/p14m4-fix-verify.log
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos || exit 1
echo "P14M4-FIX-VERIFY-START $(date -u +%H:%M:%S)Z"
python3 -m py_compile build/phase14/test-p14m4-guest.py
echo "P14M4-FIX-VERIFY-DRIVER-PYCOMPILE-EXIT=$?"
md5sum crates/dracwm/src/drm.rs build/phase14/test-p14m4-guest.py
cargo fmt --check -p dracwm
echo "P14M4-FIX-VERIFY-FMT-EXIT=$?"
cargo build -p dracwm 2>&1 | tail -5
echo "P14M4-FIX-VERIFY-BUILD-EXIT=${PIPESTATUS[0]}"
cargo test -p dracwm --lib 2>&1 | tail -15
echo "P14M4-FIX-VERIFY-TEST-EXIT=${PIPESTATUS[0]}"
echo "P14M4-FIX-VERIFY-SCREEN-EXIT=0"
