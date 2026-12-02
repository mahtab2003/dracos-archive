#!/bin/bash
# Phase 14 M4a regression: every dracwm --*-test mode must stay
# SESSION-TEST-OK after the libinput backend lands (the backend is
# LiveDesktop-only, so no session-test outcome may change).
# Explicit cargo build first (cargo test does not rebuild bin targets).
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos || exit 1
{
  cargo build -j2
  echo P14M4A-REBUILD-EXIT=$?
  for mode in session-test greeter-test lock-test desk-test fm-test term-test store-test calc-test edit-test image-test archive-test task-test log-test disk-test update-test backup-test key-test net-test cal-test contacts-test clip-test font-test shot-test media-test pdf-test install-test drm-test drm-session-test lock-test-drm greeter-test-drm; do
    ./target/debug/dracwm --$mode
    echo "P14M4A-REGRESS-$mode-EXIT=$?"
  done
} > build/phase14/p14m4a-regress.log 2>&1
echo P14M4A-REGRESS-SCREEN-EXIT=$?
