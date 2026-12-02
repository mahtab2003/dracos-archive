#!/bin/bash
# Phase 14 M4a: fmt + build + lib tests for the dracwm libinput backend.
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos || exit 1
{
  cargo fmt -p dracwm
  echo P14M4A-FMT-APPLY-EXIT=$?
  cargo fmt -p dracwm -- --check
  echo P14M4A-FMT-EXIT=$?
  cargo build -p dracwm -j2
  echo P14M4A-BUILD-EXIT=$?
  cargo test -p dracwm --lib -j2
  echo P14M4A-TEST-EXIT=$?
} > build/phase14/p14m4a-build.log 2>&1
echo P14M4A-BUILD-SCREEN-EXIT=$?
