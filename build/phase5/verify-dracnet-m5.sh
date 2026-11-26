#!/usr/bin/env bash
# Phase 5 M5 — dracnet Wi-Fi VPS verification.
#
# 1. cargo build + test + fmt for the dracnet crate (VPS toolchain,
#    host-linked target/ — the sysroot build is a separate step).
# 2. CLI smoke: `dracnet wifi` argument handling, `genconf` from a
#    temp profile dir (PSK rendered as derived hex, passphrase never
#    printed), and the full control-interface flow against the fake
#    wpa_supplicant (build/phase5/fake-wpa-supplicant.py) — status,
#    scan-results, list, connect, disconnect.
#
# Log: build/phase5/dracnet-m5-verify.log   Exit 0 = all checks pass.
set -u
export PATH="$HOME/.cargo/bin:$PATH"  # non-login ssh has no cargo on PATH
cd ~/dracos || exit 1
LOG=build/phase5/dracnet-m5-verify.log
mkdir -p build/phase5
exec > >(tee "$LOG") 2>&1
echo "== dracnet M5 verify $(date -u '+%Y-%m-%d %H:%M UTC') =="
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

# CLI smoke: usage exits 2; wifi subcommands need arguments.
"$BIN" wifi >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet wifi (no subcommand) exits 2" || bad "dracnet wifi (no subcommand) exits 2"
"$BIN" wifi status >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet wifi status (no iface) exits 2" || bad "dracnet wifi status (no iface) exits 2"

# genconf from a temp profile dir (never the host /etc/dracnet).
TMPD=$(mktemp -d)
cat >"$TMPD/home.conf" <<'EOF'
interface = wlan0
mode = dhcp
wifi-ssid = home-net
wifi-psk = correct-horse-battery
EOF
cat >"$TMPD/cafe.conf" <<'EOF'
interface = wlan0
mode = dhcp
wifi-ssid = open-cafe
EOF
cat >"$TMPD/plain.conf" <<'EOF'
interface = eth0
mode = dhcp
EOF
export DRACNET_PROFILE_DIR="$TMPD"
GENCONF=$("$BIN" wifi genconf home 2>&1)
echo "$GENCONF" | grep -q "psk=dd9dae4ab2520f4dd4e58a8f26e9e0b252a42167c9699b44d44383d447c30810" \
  && ok "genconf renders derived hex PSK" || bad "genconf renders derived hex PSK"
echo "$GENCONF" | grep -q "correct-horse" \
  && bad "genconf never prints the passphrase" || ok "genconf never prints the passphrase"
echo "$GENCONF" | grep -q "key_mgmt=WPA-PSK" \
  && ok "genconf WPA2-PSK key_mgmt" || bad "genconf WPA2-PSK key_mgmt"
GENOPEN=$("$BIN" wifi genconf cafe 2>&1)
echo "$GENOPEN" | grep -q "key_mgmt=NONE" \
  && ok "genconf open network key_mgmt=NONE" || bad "genconf open network key_mgmt=NONE"
"$BIN" wifi genconf plain >/dev/null 2>&1
[ "$?" -ne 0 ] && ok "genconf without wifi-ssid fails" || bad "genconf without wifi-ssid fails"
"$BIN" wifi genconf missing >/dev/null 2>&1
[ "$?" -ne 0 ] && ok "genconf missing profile fails" || bad "genconf missing profile fails"

# Control-interface CLI flow against the fake daemon.
CTRLD=$(mktemp -d)
export DRACNET_WPA_CTRL_DIR="$CTRLD"
python3 build/phase5/fake-wpa-supplicant.py "$CTRLD" wlan0 2>"$CTRLD/fake.log" &
FAKEPID=$!
sleep 1
STATUS_OUT=$("$BIN" wifi status wlan0 2>&1)
echo "$STATUS_OUT" | grep -q "^wpa_state=COMPLETED$" \
  && ok "wifi status wpa_state=COMPLETED" || bad "wifi status wpa_state=COMPLETED"
echo "$STATUS_OUT" | grep -q "^ssid=home-net$" \
  && ok "wifi status ssid=home-net" || bad "wifi status ssid=home-net"
SCAN_OUT=$("$BIN" wifi scan-results wlan0 2>&1)
echo "$SCAN_OUT" | grep -q "home-net" \
  && ok "wifi scan-results lists home-net" || bad "wifi scan-results lists home-net"
echo "$SCAN_OUT" | grep -q "wpa2-psk" \
  && ok "wifi scan-results classifies wpa2-psk" || bad "wifi scan-results classifies wpa2-psk"
echo "$SCAN_OUT" | grep -q "open-cafe" \
  && ok "wifi scan-results lists open-cafe" || bad "wifi scan-results lists open-cafe"
LIST_OUT=$("$BIN" wifi list wlan0 2>&1)
echo "$LIST_OUT" | grep -q "home-net" \
  && ok "wifi list shows configured networks" || bad "wifi list shows configured networks"
CONNECT_OUT=$("$BIN" wifi connect wlan0 home 2>&1)
echo "$CONNECT_OUT" | grep -q "network 0 'home-net' enabled on wlan0" \
  && ok "wifi connect enables network 0" || bad "wifi connect enables network 0"
"$BIN" wifi disconnect wlan0 >/dev/null 2>&1
check "$?" "wifi disconnect"
kill "$FAKEPID" 2>/dev/null
wait "$FAKEPID" 2>/dev/null
# The fake daemon must have seen the exact connect sequence.
grep -q "SET_NETWORK 0 ssid \"home-net\"" "$CTRLD/fake.log" \
  && ok "fake saw SET_NETWORK ssid" || bad "fake saw SET_NETWORK ssid"
grep -q "SET_NETWORK 0 psk dd9dae4ab2520f4dd4e58a8f26e9e0b252a42167c9699b44d44383d447c30810" "$CTRLD/fake.log" \
  && ok "fake saw SET_NETWORK psk (hex, not passphrase)" || bad "fake saw SET_NETWORK psk (hex, not passphrase)"
grep -q "ENABLE_NETWORK 0" "$CTRLD/fake.log" \
  && ok "fake saw ENABLE_NETWORK 0" || bad "fake saw ENABLE_NETWORK 0"
rm -rf "$TMPD" "$CTRLD"

echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" -gt 0 ] && { echo "FAILED: ${FAILED_CASES[*]}"; exit 1; }
echo "ALL PASS"
