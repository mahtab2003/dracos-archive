#!/bin/bash
# dracOS Phase 6 M7 — gate runner (run inside screen `dracos-p6m7-gateN`).
#
# Runs, in order, each step continuing past failures so one bad
# scenario does not hide the rest:
#   1. full workspace test suite on the VPS toolchain
#      (cargo test --release --workspace + fmt --check)
#   2. parser fuzz on the VPS toolchain (dracpkg fuzz_parsers,
#      fuzz_http, fuzz_install, fuzz_sysupgrade — manifest + tar
#      + version + index + HTTP/URL + install + marker parsers)
#   3. debug build of dracpkg (the host CLI e2e scripts run
#      target/debug/dracpkg)
#   4. host CLI e2e regression (M4 install/remove, M5 sysupgrade,
#      M6 group) + the M7 host break-it suite (corrupt / unsigned /
#      tampered index / traversal / setuid / conflicting deps /
#      write failure, EPIPE, build --key perms)
#   5. sysroot rebuild + verify + rootfs repack, so the QEMU
#      scenarios test the CURRENT dracpkg (the M5 lesson: a crate
#      verified on the host build is not in the guest until the
#      sysroot target is rebuilt and the rootfs repacked). The
#      rootfs step also stages the M7 adversarial repo + bad
#      packages into the image.
#   6. QEMU breakit (refusals + tampered index + conflicts +
#      full disk, in the guest, against the shipped binary)
#   7. QEMU powercut (SIGKILL mid-install, then boot2 recovery)
#
# Usage: ./run-m7-gate.sh 2>&1 | tee build/phase6/m7-gateN.log
# Exit 0 iff every step exits 0.
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

overall=0
step() {
    local name="$1"; shift
    echo "=== M7 STEP: $name ==="
    "$@"
    local rc=$?
    echo "M7-STEP $name EXIT=$rc"
    [ "$rc" -ne 0 ] && overall=1
    return 0
}

step workspace cargo test --release --workspace
step fmt cargo fmt --all --check
step fuzz-parsers cargo test -p dracpkg --release --test fuzz_parsers -- --nocapture
step fuzz-http cargo test -p dracpkg --release --test fuzz_http -- --nocapture
step fuzz-install cargo test -p dracpkg --release --test fuzz_install -- --nocapture
step fuzz-sysupgrade cargo test -p dracpkg --release --test fuzz_sysupgrade -- --nocapture
step debug-build cargo build -p dracpkg
step m4-e2e build/phase6/m4-cli-e2e.sh
step m5-e2e build/phase6/m5-cli-e2e.sh
step m6-group-e2e build/phase6/m6-group-e2e.sh
step m7-cli-e2e build/phase6/m7-cli-e2e.sh
step sysroot-build build/phase3/build-sysroot.sh build
step sysroot-verify build/phase3/build-sysroot.sh verify
step rootfs build/phase6/build-rootfs-m6.sh build
step breakit python3 build/phase6/test-m7-boot.py --scenario breakit
step powercut python3 build/phase6/test-m7-boot.py --scenario powercut

echo "M7-GATE-EXIT=$overall"
exit "$overall"
