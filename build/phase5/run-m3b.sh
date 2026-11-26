#!/bin/bash
# dracOS Phase 5 M3b — resume runner: runs the named network-tool steps
# in order, continuing past individual failures, then prints a staged
# tools inventory. Appends everything to m3b-all.log. Run in a named
# screen session:
#   screen -dmS dracos-network-m3b ./run-m3b.sh M3B fetch libmnl libnftnl libedit nftables libnl elfutils iproute2 wgtools mbedtls libcapng openvpn dropbear wpa verify
# (Steps already DONE in an earlier run are omitted from the resume list.)
set -u
cd ~/dracos/build/phase5
TAG="$1"; shift
{
  echo "=== $TAG START: $(date -u '+%Y-%m-%d %H:%M UTC') ==="
  FAIL=0
  for s in "$@"; do
    echo "=== $TAG STEP: $s ==="
    ./build-network-tools.sh "$s" >> "m3b-$s.log" 2>&1 || { echo "M3B-$TAG-FAIL at $s"; FAIL=1; }
    tail -5 "m3b-$s.log"
  done
  echo "=== staged tools present ==="
  for t in usr/sbin/nft sbin/ip sbin/tc usr/bin/wg usr/sbin/openvpn usr/sbin/dropbear usr/bin/dbclient usr/bin/dropbearkey usr/sbin/wpa_supplicant usr/sbin/wpa_cli usr/sbin/wpa_passphrase; do
    [ -x "staging/network/$t" ] && echo "  OK $t" || echo "  MISSING $t"
  done
  echo "=== sysroot libs present ==="
  for l in libmnl.so.0 libnftnl.so.11 libnl-3.so.200 libnl-genl-3.so.200 libmbedtls.so libmbedx509.so libmbedcrypto.so; do
    ls "$HOME/dracos/sysroot/x86_64/usr/lib64/$l" >/dev/null 2>&1 && echo "  OK usr/lib64/$l" || echo "  MISSING usr/lib64/$l"
  done
  echo "M3B-$TAG-EXIT=$FAIL"
} >> m3b-all.log 2>&1
