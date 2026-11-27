#!/bin/bash
# Phase 9 M1 verification on the VPS (run in screen dracos-p9m1-verify).
# fmt -> dracinstall lib tests (release) -> fuzz (release) -> clippy
# (report only) -> workspace check (new member must not break the
# workspace build) -> CLI smoke (detect fixture + probe /sys).
# Log: build/phase9/m1-verify.log
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. Every step's real exit is captured and OR-ed into FAIL —
# never the always-0 bare echo shape.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
FAIL=0
echo "M1-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release 2>&1 | grep -E "test result"
LIB_RC=${PIPESTATUS[0]}
echo "M1-LIB-EXIT=$LIB_RC"
[ "$LIB_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --test fuzz_parsers 2>&1 | grep -E "test result"
FUZZ_RC=${PIPESTATUS[0]}
echo "M1-FUZZ-EXIT=$FUZZ_RC"
[ "$FUZZ_RC" -ne 0 ] && FAIL=1
if cargo clippy --version >/dev/null 2>&1; then
  cargo clippy -p dracinstall --all-targets 2>&1 | tail -3
  CLIPPY_RC=${PIPESTATUS[0]}
  echo "M1-CLIPPY-EXIT=$CLIPPY_RC (report only; dracinstall itself must stay clean)"
else
  echo "M1-CLIPPY-SKIPPED (cargo-clippy is not installed on the VPS toolchain; local run is the arbiter)"
fi
cargo check --workspace 2>&1 | tail -2
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-CHECK-EXIT=$WS_RC"
[ "$WS_RC" -ne 0 ] && FAIL=1
cargo build -p dracinstall --release 2>&1 | tail -2
BUILD_RC=${PIPESTATUS[0]}
echo "M1-BUILD-EXIT=$BUILD_RC"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
# CLI smoke: detect on a fixture dracOS root, probe the real /sys.
mkdir -p /tmp/p9m1-smoke/etc /tmp/p9m1-smoke/boot/grub
printf 'NAME="dracOS"\nID=dracos\nVERSION_ID="0.1.0"\n' > /tmp/p9m1-smoke/etc/os-release
printf '# stub\n' > /tmp/p9m1-smoke/boot/grub/grub.cfg
cargo run -q -p dracinstall -- detect --root /tmp/p9m1-smoke --partition vda2
SMOKE_RC=$?
echo "M1-CLI-DETECT-EXIT=$SMOKE_RC"
[ "$SMOKE_RC" -ne 0 ] && FAIL=1
# NOTE (run 1 lesson): never pipe probe into `head` — the binary
# lists every disk (14+ loop devices on the VPS) and `head` closing
# the pipe makes Rust's println! panic with EPIPE (exit 101). Write
# to a file, then inspect the file.
./target/release/dracinstall probe > /tmp/p9m1-probe.out
PROBE_RC=$?
head -5 /tmp/p9m1-probe.out
echo "M1-CLI-PROBE-EXIT=$PROBE_RC"
[ "$PROBE_RC" -ne 0 ] && FAIL=1
grep -q "^sda — " /tmp/p9m1-probe.out
SDA_RC=$?
echo "M1-CLI-PROBE-SDA-EXIT=$SDA_RC"
[ "$SDA_RC" -ne 0 ] && FAIL=1
rm -f /tmp/p9m1-probe.out
rm -rf /tmp/p9m1-smoke
echo "M1-VERIFY-EXIT=$FAIL"
exit $FAIL
