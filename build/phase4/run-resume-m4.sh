#!/bin/bash
# dracOS Phase 4 M4b — resume runner: runs the named cryptsetup steps in
# order, continuing past individual failures (a single step failing must
# not abort the rest of the chain), then prints a staged-tools +
# sysroot-libs inventory. Appends everything to m4-all.log. Run in a
# named screen session:
#   screen -dmS dracos-cryptsetup-m4b ./run-resume-m4.sh M4B libgpgerror libgcrypt popt jsonc argon2 lvm2 cryptsetup verify
set -u
cd ~/dracos/build/phase4
TAG="$1"; shift
{
  echo "=== $TAG START: $(date -u '+%Y-%m-%d %H:%M UTC') ==="
  FAIL=0
  for s in "$@"; do
    echo "=== $TAG STEP: $s ==="
    ./build-cryptsetup.sh "$s" || { echo "M4-$TAG-FAIL at $s"; FAIL=1; }
  done
  echo "=== staged tools present ==="
  for t in usr/sbin/cryptsetup usr/sbin/veritysetup usr/sbin/integritysetup usr/sbin/cryptsetup-reencrypt; do
    [ -x "staging/crypt/$t" ] && echo "  OK $t" || echo "  MISSING $t"
  done
  echo "=== sysroot libraries present ==="
  for l in usr/lib64/libgcrypt.so.20 usr/lib64/libgpg-error.so.0 usr/lib64/libpopt.so.0 usr/lib64/libjson-c.so.5 usr/lib64/libargon2.so.1 usr/lib64/libdevmapper.so.1.02 usr/lib64/libcryptsetup.so.12; do
    [ -e "$HOME/dracos/sysroot/x86_64/$l" ] && echo "  OK $l" || echo "  MISSING $l"
  done
  echo "M4-$TAG-EXIT=$FAIL"
} >> m4-all.log 2>&1
