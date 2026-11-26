#!/usr/bin/env bash
# Phase 5 M6a — dracnet VPN + captive-portal VPS verification.
#
# 1. cargo build + test + fmt for the dracnet crate (VPS toolchain,
#    host-linked target/ — the sysroot build is a separate step).
# 2. CLI smoke: `dracnet vpn` / `dracnet portal` argument handling,
#    `vpn show` (private key never printed) / `vpn genconf` from a
#    temp VPN dir, with a REAL keypair from the host `wg` binary
#    (cross-checks the crate's base64 key validation).
# 3. `dracnet portal` against the fake portal server
#    (build/phase5/fake-portal-server.py): 204 online, 302 redirect
#    portal, 200-without-marker portal, 200-with-marker online,
#    dead port offline, https rejected.
# 4. Live `vpn up`/`vpn down` under sudo on a throwaway interface
#    `dractest0` (10.99.99.0/24 — distinct from M4's 10.99.0.0/24):
#    interface created, address + routes applied, link up, `wg show`
#    sees it; `vpn down` deletes it. The peer endpoint is
#    unroutable (127.0.0.1:51899, nothing listening) — no handshake
#    is expected; the test proves the local bring-up path, the same
#    sequence the M4 QEMU scenario proved end-to-end.
#
# Log: build/phase5/dracnet-m6a-verify.log   Exit 0 = all checks pass.
set -u
export PATH="$HOME/.cargo/bin:$PATH"  # non-login ssh has no cargo on PATH
cd ~/dracos || exit 1
LOG=build/phase5/dracnet-m6a-verify.log
mkdir -p build/phase5
exec > >(tee "$LOG") 2>&1
echo "== dracnet M6a verify $(date -u '+%Y-%m-%d %H:%M UTC') =="
PASS=0; FAIL=0; FAILED_CASES=()
ok()   { PASS=$((PASS+1)); echo "PASS $1"; }
bad()  { FAIL=$((FAIL+1)); FAILED_CASES+=("$1"); echo "FAIL $1"; }
check(){ if [ "$1" -eq 0 ]; then ok "$2"; else bad "$2"; fi; }

cargo build --release -p dracnet 2>&1 | tail -3
check "${PIPESTATUS[0]}" "cargo build -p dracnet"
cargo test --release -p dracnet 2>&1 | tail -8
check "${PIPESTATUS[0]}" "cargo test -p dracnet"
cargo fmt --check -p dracnet >/dev/null 2>&1
check "$?" "cargo fmt --check -p dracnet"
BIN=target/release/dracnet
[ -x "$BIN" ] && ok "release binary present" || bad "release binary present"

# CLI smoke: usage exits 2.
"$BIN" vpn >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet vpn (no subcommand) exits 2" || bad "dracnet vpn (no subcommand) exits 2"
"$BIN" portal >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet portal (no url) exits 2" || bad "dracnet portal (no url) exits 2"

# Real keypair from the host wg binary. The peer needs a
# DIFFERENT keypair: WireGuard rejects a peer whose public key
# equals the interface's own key, so the peer key is generated
# separately (its private half is never needed on this side).
command -v wg >/dev/null 2>&1 && ok "host wg binary present" || bad "host wg binary present"
PRIV=$(wg genkey)
PEER_PRIV=$(wg genkey)
PUB=$(echo "$PEER_PRIV" | wg pubkey)
[ "${#PRIV}" -eq 44 ] && ok "wg genkey is 44 chars" || bad "wg genkey is 44 chars"

TMPV=$(mktemp -d)
export DRACNET_VPN_DIR="$TMPV"
cat >"$TMPV/test.conf" <<EOF
interface = dractest0
private-key = $PRIV
address = 10.99.99.2/24
peer-public-key = $PUB
endpoint = 127.0.0.1:51899
allowed-ips = 10.99.99.0/24
persistent-keepalive = 25
EOF
SHOW_OUT=$("$BIN" vpn show test 2>&1)
echo "$SHOW_OUT" | grep -q "dractest0" && ok "vpn show prints interface" || bad "vpn show prints interface"
echo "$SHOW_OUT" | grep -q "$PRIV" && bad "vpn show never prints the private key" || ok "vpn show never prints the private key"
GEN_OUT=$("$BIN" vpn genconf test 2>&1)
echo "$GEN_OUT" | grep -q "PrivateKey = $PRIV" && ok "vpn genconf renders the private key" || bad "vpn genconf renders the private key"
echo "$GEN_OUT" | grep -q "AllowedIPs = 10.99.99.0/24" && ok "vpn genconf renders AllowedIPs" || bad "vpn genconf renders AllowedIPs"
echo "$GEN_OUT" | grep -q "Address" && bad "vpn genconf has no Address line (wg setconf rejects it)" || ok "vpn genconf has no Address line (wg setconf rejects it)"
"$BIN" vpn show missing >/dev/null 2>&1
[ "$?" -ne 0 ] && ok "vpn show missing profile fails" || bad "vpn show missing profile fails"
# Bad profile: short key.
sed 's/^private-key = .*/private-key = short/' "$TMPV/test.conf" >"$TMPV/bad.conf"
"$BIN" vpn show bad >/dev/null 2>&1
[ "$?" -ne 0 ] && ok "vpn show rejects a malformed key" || bad "vpn show rejects a malformed key"

# Live up/down under sudo (throwaway interface, cleaned up by trap).
cleanup_vpn() { sudo -n ip link del dractest0 2>/dev/null; rm -rf "$TMPV"; }
trap cleanup_vpn EXIT
sudo -n true 2>/dev/null && ok "passwordless sudo available" || bad "passwordless sudo available"
UP_OUT=$(sudo -n env DRACNET_VPN_DIR="$TMPV" "$PWD/$BIN" vpn up test 2>&1)
UP_RC=$?
echo "$UP_OUT"
[ "$UP_RC" -eq 0 ] && ok "vpn up exit 0" || bad "vpn up exit 0"
ip link show dractest0 2>/dev/null | grep -q "UP" && ok "dractest0 link is UP" || bad "dractest0 link is UP"
ip addr show dractest0 2>/dev/null | grep -q "10.99.99.2/24" && ok "dractest0 has 10.99.99.2/24" || bad "dractest0 has 10.99.99.2/24"
ip route show dev dractest0 2>/dev/null | grep -q "10.99.99.0/24" && ok "route 10.99.99.0/24 via dractest0" || bad "route 10.99.99.0/24 via dractest0"
WG_SHOW=$(sudo -n wg show dractest0 2>&1)
echo "$WG_SHOW" | grep -q "interface: dractest0" && ok "wg show sees dractest0" || bad "wg show sees dractest0"
echo "$WG_SHOW" | grep -q "peer: $PUB" && ok "wg show sees the peer" || bad "wg show sees the peer"
# `vpn up` is idempotent: re-running it re-applies the config
# instead of failing on the existing interface.
sudo -n env DRACNET_VPN_DIR="$TMPV" "$PWD/$BIN" vpn up test >/dev/null 2>&1
[ "$?" -eq 0 ] && ok "second vpn up succeeds (idempotent re-apply)" || bad "second vpn up succeeds (idempotent re-apply)"
ip link show dractest0 2>/dev/null | grep -q "UP" && ok "dractest0 still UP after second up" || bad "dractest0 still UP after second up"
DOWN_OUT=$(sudo -n env DRACNET_VPN_DIR="$TMPV" "$PWD/$BIN" vpn down dractest0 2>&1)
[ "$?" -eq 0 ] && ok "vpn down exit 0" || bad "vpn down exit 0"
ip link show dractest0 >/dev/null 2>&1 && bad "dractest0 deleted after vpn down" || ok "dractest0 deleted after vpn down"

# Portal CLI against fake servers (one-shot: start fresh per case).
portal_case() { # $1=mode $2=extra-args $3=want-rc $4=want-grep $5=label
  local port=$((18080 + RANDOM % 200))
  python3 build/phase5/fake-portal-server.py "$port" "$1" 2>/dev/null &
  local pid=$!
  sleep 0.5
  local out rc
  out=$("$BIN" portal "http://127.0.0.1:$port/" $2 2>&1); rc=$?
  wait "$pid" 2>/dev/null
  if [ "$rc" -eq "$3" ] && echo "$out" | grep -q "$4"; then ok "$5"; else bad "$5 (rc=$rc out=$out)"; fi
}
portal_case 204 "" 0 "verdict: online" "portal 204 -> online, exit 0"
portal_case redirect "" 1 "verdict: portal" "portal 302 redirect -> portal, exit 1"
portal_case login200 "--expect Success" 1 "verdict: portal" "portal 200 without marker -> portal, exit 1"
portal_case ok200 "--expect Success" 0 "verdict: online" "portal 200 with marker -> online, exit 0"
DEAD_PORT=$((19000 + RANDOM % 500))
"$BIN" portal "http://127.0.0.1:$DEAD_PORT/" >/dev/null 2>&1
[ "$?" -eq 1 ] && ok "portal dead port -> offline, exit 1" || bad "portal dead port -> offline, exit 1"
"$BIN" portal "https://example.com/" >/dev/null 2>&1
[ "$?" -ne 0 ] && ok "portal https rejected" || bad "portal https rejected"

echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" -gt 0 ] && { echo "FAILED: ${FAILED_CASES[*]}"; exit 1; }
echo "ALL PASS"
