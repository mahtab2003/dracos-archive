#!/usr/bin/env bash
# Phase 5 M4a — dracnet DHCP exchange + DNS resolver VPS verification.
#
# 1. cargo build + test + fmt for the dracnet crate (VPS toolchain,
#    host-linked target/ — the sysroot build is a separate step).
# 2. CLI smoke: `dracnet dns` against a fake loopback DNS server
#    (python, canned A reply) and `dracnet dhcp` against a fake
#    loopback DHCP server is NOT run here — both need a bound
#    privileged port / netlink writes; the fake-server exchange is
#    covered by the crate tests, and the live exchange is M4b QEMU.
#    The CLI smoke only checks argument handling that needs no
#    privileges: `dracnet` (usage, exit 2), `dracnet dns` with no
#    server and no /etc/resolv.conf nameserver is NOT safe to assert
#    on the host (the VPS has a nameserver), so the smoke asserts
#    the wrong-id/timeout path via a dead loopback server instead.
#
# Log: build/phase5/dracnet-m4a-verify.log   Exit 0 = all checks pass.
set -u
export PATH="$HOME/.cargo/bin:$PATH"  # non-login ssh has no cargo on PATH
cd ~/dracos || exit 1
LOG=build/phase5/dracnet-m4a-verify.log
mkdir -p build/phase5
exec > >(tee "$LOG") 2>&1
echo "== dracnet M4a verify $(date -u '+%Y-%m-%d %H:%M UTC') =="
PASS=0; FAIL=0; FAILED_CASES=()
ok()   { PASS=$((PASS+1)); echo "PASS $1"; }
bad()  { FAIL=$((FAIL+1)); FAILED_CASES+=("$1"); echo "FAIL $1"; }
check(){ if [ "$1" -eq 0 ]; then ok "$2"; else bad "$2"; fi; }

cargo build --release -p dracnet 2>&1 | tail -3
check "${PIPESTATUS[0]}" "cargo build -p dracnet"
cargo test --release -p dracnet 2>&1 | tail -8
check "${PIPESTATUS[0]}" "cargo test -p dracnet"
# The SO_BINDTODEVICE exchange test skips itself when unprivileged —
# run it under sudo so the bound path is actually exercised. A
# separate CARGO_TARGET_DIR keeps root-owned files out of the
# ubuntu-owned target/ tree. RUSTUP_HOME must point at the ubuntu
# user's rustup home: under sudo HOME=/root, rustup finds no
# default toolchain there and the shim errors out (found 2026-11-26).
sudo -n env "PATH=$HOME/.cargo/bin:$PATH" \
  RUSTUP_HOME="$HOME/.rustup" \
  CARGO_TARGET_DIR=/tmp/dracnet-sudo-target \
  cargo test --release -p dracnet --lib exchange_bound_to_device \
  2>&1 | tail -3
check "${PIPESTATUS[0]}" "cargo test exchange_bound_to_device (sudo)"
# sudo-owned: the sudo cargo run created root-owned files in the
# target dir, so an unprivileged rm cannot remove them (found
# 2026-11-26: rm -rf printed Permission denied lines on every run).
sudo -n rm -rf /tmp/dracnet-sudo-target
cargo fmt --check -p dracnet >/dev/null 2>&1
check "$?" "cargo fmt --check -p dracnet"
BIN=target/release/dracnet
[ -x "$BIN" ] && ok "release binary present" || bad "release binary present"

# CLI smoke: usage exits 2; dhcp/dns need arguments.
"$BIN" >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet (no args) exits 2" || bad "dracnet (no args) exits 2"
"$BIN" dhcp >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet dhcp (no iface) exits 2" || bad "dracnet dhcp (no iface) exits 2"
"$BIN" dns >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet dns (no name) exits 2" || bad "dracnet dns (no name) exits 2"
# Dead loopback DNS server: must fail (timeout), not hang or crash.
timeout 30 "$BIN" dns example.com 127.0.0.1:1 >/dev/null 2>&1
[ "$?" -ne 0 ] && [ "$?" -ne 124 ] && ok "dracnet dns vs dead server fails cleanly" || bad "dracnet dns vs dead server fails cleanly"

echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" -gt 0 ] && { echo "FAILED: ${FAILED_CASES[*]}"; exit 1; }
echo "ALL PASS"
