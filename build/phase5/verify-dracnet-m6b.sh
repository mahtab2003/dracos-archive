#!/usr/bin/env bash
# Phase 5 M6b — dracnet offline mode + profile switching, VPS verification.
#
# 1. cargo build + test + fmt for the dracnet crate (VPS toolchain,
#    host-linked target/ — the sysroot build is a separate step).
# 2. CLI smoke: `dracnet offline` / `dracnet offline bogus` exit 2;
#    `dracnet offline status` (read-only) exits 0.
# 3. Live tests in a throwaway network namespace `dracnet-m6b`
#    (NOT on the host's own interfaces — `offline on` tears down
#    every non-loopback interface, and the host's eth0 carries this
#    SSH session and the live WireGuard services):
#    - profile switching: static .2 -> static .3 (old address gone,
#      exactly one default route), then mode=off (address + route
#      gone, link down); loopback and missing-interface profiles
#      are refused and leave lo untouched.
#    - offline mode: dummy + WireGuard interfaces up, dracwall
#      applied (only if `nft` exists on the host); `offline on`
#      deletes the tunnel, downs the dummy, leaves lo up and the
#      dracwall rules in place; `offline off` restores the static
#      profile and leaves the tunnel down; a broken profile makes
#      restore exit 1 without blocking the good profiles.
#    The QEMU scenario (next step) repeats this in the guest, where
#    nft is always present (M3) and DHCP is available.
#
# Log: build/phase5/dracnet-m6b-verify.log   Exit 0 = all checks pass.
set -u
export PATH="$HOME/.cargo/bin:$PATH"  # non-login ssh has no cargo on PATH
cd ~/dracos || exit 1
LOG=build/phase5/dracnet-m6b-verify.log
mkdir -p build/phase5
exec > >(tee "$LOG") 2>&1
echo "== dracnet M6b verify $(date -u '+%Y-%m-%d %H:%M UTC') =="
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

# CLI smoke: usage exits 2; status is read-only and exits 0.
"$BIN" offline >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet offline (no subcommand) exits 2" || bad "dracnet offline (no subcommand) exits 2"
"$BIN" offline bogus >/dev/null 2>&1; [ "$?" -eq 2 ] && ok "dracnet offline bogus exits 2" || bad "dracnet offline bogus exits 2"
"$BIN" offline status >/dev/null 2>&1; [ "$?" -eq 0 ] && ok "dracnet offline status exits 0" || bad "dracnet offline status exits 0"

# Live tests need passwordless sudo + a network namespace.
sudo -n true 2>/dev/null && ok "passwordless sudo available" || bad "passwordless sudo available"
NETNS=dracnet-m6b
TMPD=$(mktemp -d)
TMPRESTORE=$(mktemp -d)
TMPV=""
export DRACNET_RESOLV_CONF="$TMPD/resolv.conf"
cleanup_ns() {
  sudo -n ip netns del "$NETNS" 2>/dev/null
  [ -n "$TMPV" ] && rm -rf "$TMPV"
  rm -rf "$TMPD" "$TMPRESTORE"
}
trap cleanup_ns EXIT
sudo -n ip netns del "$NETNS" 2>/dev/null
sudo -n ip netns add "$NETNS" 2>&1
check "$?" "netns $NETNS created"
# ns <cmd...>: run a command inside the namespace as root, with the
# given dracnet env. dn <cmd...>: run dracnet inside the namespace.
ns()  { sudo -n ip netns exec "$NETNS" "$@"; }
dn()  { sudo -n ip netns exec "$NETNS" env DRACNET_PROFILE_DIR="$TMPD" DRACNET_RESOLV_CONF="$TMPD/resolv.conf" "$PWD/$BIN" "$@"; }
dn_restore() { sudo -n ip netns exec "$NETNS" env DRACNET_PROFILE_DIR="$TMPRESTORE" DRACNET_RESOLV_CONF="$TMPD/resolv.conf" "$PWD/$BIN" "$@"; }

ns ip link set lo up
ns ip addr show lo | grep -q "127.0.0.1" && ok "netns loopback up with 127.0.0.1" || bad "netns loopback up with 127.0.0.1"
# Throwaway test interface: dummy preferred, veth fallback.
if ns ip link add dractest1 type dummy 2>/dev/null; then
  ok "dummy interface dractest1 created in netns"
else
  ns ip link add dractest1 type veth peer name dractest1p 2>&1
  check "$?" "veth interface dractest1 created in netns (dummy unavailable)"
fi
ns ip link set dractest1 up
ns ip addr add 10.99.98.1/24 dev dractest1 2>/dev/null

# --- route add/del round-trip (M2 gap: deleting a route dracnet
# added was never tested — route_del sent protocol 2, which the
# kernel never matches on delete; see lib.rs route_del docs). ---
dn route add default via 10.99.98.1 dev dractest1 >/dev/null 2>&1
check "$?" "route add default exit 0"
ns ip route show | grep -q "default via 10.99.98.1 dev dractest1" && ok "dracnet-added default route visible" || bad "dracnet-added default route visible"
ns ip route show | grep "default via 10.99.98.1" | grep -q "proto kernel" && bad "dracnet-added route is not proto kernel" || ok "dracnet-added route is not proto kernel"
dn route del default via 10.99.98.1 dev dractest1 >/dev/null 2>&1
check "$?" "route del (dracnet-added) exit 0"
ns ip route show | grep -q "default via 10.99.98.1" && bad "dracnet-added default route deleted" || ok "dracnet-added default route deleted"
ns ip route add default via 10.99.98.1 dev dractest1 2>/dev/null
dn route del default via 10.99.98.1 dev dractest1 >/dev/null 2>&1
check "$?" "route del (ip-added) exit 0"
ns ip route show | grep -q "default via 10.99.98.1" && bad "ip-added default route deleted by dracnet" || ok "ip-added default route deleted by dracnet"
ns ip addr del 10.99.98.1/24 dev dractest1 2>/dev/null
ns ip link set dractest1 down

cat >"$TMPD/test1.conf" <<EOF
interface = dractest1
mode = static
address = 10.99.98.2/24
gateway = 10.99.98.1
dns = 10.99.98.1
EOF
cat >"$TMPD/test1b.conf" <<EOF
interface = dractest1
mode = static
address = 10.99.98.3/24
gateway = 10.99.98.1
dns = 10.99.98.1
EOF
cat >"$TMPD/test1off.conf" <<EOF
interface = dractest1
mode = off
EOF
cat >"$TMPD/looff.conf" <<EOF
interface = lo
mode = off
EOF
cat >"$TMPD/missing.conf" <<EOF
interface = dracmissing
mode = static
address = 10.99.98.9/24
EOF
cp "$TMPD/test1.conf" "$TMPRESTORE/test1.conf"

# --- profile switching: static .2 -> static .3 -> off ---
dn profile apply test1 >/dev/null 2>&1
check "$?" "profile apply test1 exit 0"
ns ip addr show dractest1 | grep -q "10.99.98.2/24" && ok "dractest1 has 10.99.98.2/24" || bad "dractest1 has 10.99.98.2/24"
ns ip route show | grep -q "default via 10.99.98.1 dev dractest1" && ok "default route via dractest1" || bad "default route via dractest1"
dn profile apply test1b >/dev/null 2>&1
check "$?" "profile apply test1b (switch) exit 0"
ns ip addr show dractest1 | grep -q "10.99.98.3/24" && ok "switch: dractest1 has 10.99.98.3/24" || bad "switch: dractest1 has 10.99.98.3/24"
ns ip addr show dractest1 | grep -q "10.99.98.2/24" && bad "switch: old 10.99.98.2/24 is gone" || ok "switch: old 10.99.98.2/24 is gone"
[ "$(ns ip route show | grep -c 'default via 10.99.98.1 dev dractest1')" -eq 1 ] && ok "switch: exactly one default route" || bad "switch: exactly one default route"
dn profile apply test1off >/dev/null 2>&1
check "$?" "profile apply test1off exit 0"
ns ip addr show dractest1 | grep -q "10.99.98" && bad "off: no addresses left on dractest1" || ok "off: no addresses left on dractest1"
ns ip link show dractest1 | grep -q "state DOWN" && ok "off: dractest1 link is DOWN" || bad "off: dractest1 link is DOWN"
ns ip route show | grep -q "dractest1" && bad "off: no routes via dractest1 left" || ok "off: no routes via dractest1 left"

# --- refusals: loopback and missing interface ---
dn profile apply looff >/dev/null 2>&1
[ "$?" -ne 0 ] && ok "profile apply lo refused" || bad "profile apply lo refused"
ns ip addr show lo | grep -q "127.0.0.1" && ok "lo still has 127.0.0.1 after refused apply" || bad "lo still has 127.0.0.1 after refused apply"
dn profile apply missing >/dev/null 2>&1
[ "$?" -ne 0 ] && ok "profile apply missing interface fails" || bad "profile apply missing interface fails"

# --- offline mode: bring the interfaces up, then go offline ---
dn profile apply test1 >/dev/null 2>&1
check "$?" "profile apply test1 (re-up before offline)"
command -v wg >/dev/null 2>&1 && ok "host wg binary present" || bad "host wg binary present"
PRIV=$(wg genkey); PEER_PRIV=$(wg genkey); PUB=$(echo "$PEER_PRIV" | wg pubkey)
TMPV=$(mktemp -d)
cat >"$TMPV/test.conf" <<EOF
interface = dractest0
private-key = $PRIV
address = 10.99.99.2/24
peer-public-key = $PUB
endpoint = 127.0.0.1:51899
allowed-ips = 10.99.99.0/24
EOF
sudo -n ip netns exec "$NETNS" env DRACNET_VPN_DIR="$TMPV" "$PWD/$BIN" vpn up test >/dev/null 2>&1
check "$?" "vpn up dractest0 in netns"
ns ip link show dractest0 | grep -q "UP" && ok "dractest0 link is UP" || bad "dractest0 link is UP"
# DHCP replies must pass the default wall (M6 QEMU run 1: `offline off`
# failed with EAGAIN — the OFFER was dropped by the input chain).
# Render-level check: needs no nft on the host.
"$PWD/$BIN" wall show 2>/dev/null | grep -q "udp sport 67 udp dport 68 accept" \
  && ok "wall show renders the DHCP-reply rule" \
  || bad "wall show renders the DHCP-reply rule"
# Firewall: apply inside the netns only when nft exists on the host.
# (Never on the host itself — its eth0 carries this SSH session.)
if command -v nft >/dev/null 2>&1; then
  ns "$PWD/$BIN" wall apply >/dev/null 2>&1
  check "$?" "wall apply in netns"
  ns nft list ruleset 2>/dev/null | grep -q "table inet dracwall" && ok "dracwall rules present before offline" || bad "dracwall rules present before offline"
  HAVE_NFT=1
else
  echo "SKIP firewall checks: no nft on host (QEMU scenario covers it)"
  HAVE_NFT=0
fi

dn offline on >/dev/null 2>&1
check "$?" "offline on exit 0"
ns ip link show dractest0 >/dev/null 2>&1 && bad "offline: dractest0 tunnel deleted" || ok "offline: dractest0 tunnel deleted"
ns ip link show dractest1 | grep -q "state DOWN" && ok "offline: dractest1 DOWN" || bad "offline: dractest1 DOWN"
ns ip addr show dractest1 | grep -q "10.99.98" && bad "offline: no addresses on dractest1" || ok "offline: no addresses on dractest1"
ns ip addr show lo | grep -q "127.0.0.1" && ok "offline: lo untouched" || bad "offline: lo untouched"
OFF_STATUS=$(dn offline status 2>&1)
echo "$OFF_STATUS" | grep -q "offline: yes" && ok "offline status reports yes" || bad "offline status reports yes (got: $OFF_STATUS)"
if [ "$HAVE_NFT" -eq 1 ]; then
  ns nft list ruleset 2>/dev/null | grep -q "table inet dracwall" && ok "offline: dracwall rules still present" || bad "offline: dracwall rules still present"
  echo "$OFF_STATUS" | grep -q "firewall: up" && ok "offline status reports firewall up" || bad "offline status reports firewall up"
fi
dn offline on >/dev/null 2>&1
check "$?" "offline on again (idempotent) exit 0"

dn_restore offline off >/dev/null 2>&1
check "$?" "offline off exit 0"
ns ip addr show dractest1 | grep -q "10.99.98.2/24" && ok "restore: dractest1 has 10.99.98.2/24 again" || bad "restore: dractest1 has 10.99.98.2/24 again"
ns ip link show dractest1 | grep -q "UP" && ok "restore: dractest1 UP" || bad "restore: dractest1 UP"
ns ip link show dractest0 >/dev/null 2>&1 && bad "restore: VPN tunnel stays down" || ok "restore: VPN tunnel stays down"
OFF_STATUS2=$(dn_restore offline status 2>&1)
echo "$OFF_STATUS2" | grep -q "offline: no" && ok "offline status reports no after restore" || bad "offline status reports no after restore (got: $OFF_STATUS2)"

# A broken profile makes restore fail without blocking the good one.
cat >"$TMPRESTORE/bad.conf" <<EOF
interface = dractest1
mode = static
EOF
dn_restore offline on >/dev/null 2>&1
RESTORE_OUT=$(dn_restore offline off 2>&1); RESTORE_RC=$?
[ "$RESTORE_RC" -ne 0 ] && ok "restore with a bad profile exits 1" || bad "restore with a bad profile exits 1"
echo "$RESTORE_OUT" | grep -q "bad" && ok "restore failure names the bad profile" || bad "restore failure names the bad profile"
ns ip addr show dractest1 | grep -q "10.99.98.2/24" && ok "restore: good profile still applied despite bad one" || bad "restore: good profile still applied despite bad one"
rm -f "$TMPRESTORE/bad.conf"
rm -rf "$TMPV"

echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" -gt 0 ] && { echo "FAILED: ${FAILED_CASES[*]}"; exit 1; }
echo "ALL PASS"
