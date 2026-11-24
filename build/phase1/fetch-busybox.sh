#!/bin/bash
# dracOS Phase 1 — fetch busybox (shell for the Phase 1 QEMU boot-to-shell test).
# Phase 2/3 replace this with dracinit/dracsh; busybox is the honest interim
# shell, built from source like everything else — never a borrowed binary.
# Verification: SHA256 of the tarball from busybox.net must match the hash
# recorded in Yocto's scarthgap recipe for the same version (two independent
# sources agreeing — same standard as fetch-sources.sh's dual-mirror check).
# NOTE: no second tarball mirror carries 1.36.1 any more (Buildroot/Gentoo/
# Debian/Slackware all moved on or 404); the distro-recipe hash is the check.
set -u
cd ~/dracos/build/phase1
VER=1.36.1
FILE=busybox-$VER.tar.bz2
mkdir -p sources
cd sources
rm -f "$FILE" busybox_1.36.1.bb
curl -fsSL -o "$FILE" "https://busybox.net/downloads/$FILE"
curl -fsSL -o busybox_1.36.1.bb \
  "https://raw.githubusercontent.com/yoctoproject/poky/scarthgap/meta/recipes-core/busybox/busybox_1.36.1.bb"
expected=$(grep -oE 'tarball\.sha256sum\] = "[0-9a-f]+"' busybox_1.36.1.bb | grep -oE '[0-9a-f]{64}')
actual=$(sha256sum "$FILE" | cut -d' ' -f1)
echo "yocto-recorded: $expected"
echo "downloaded:    $actual"
if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
  echo "MISMATCH — refusing to use this tarball"; exit 1
fi
rm -f busybox_1.36.1.bb
echo "busybox $VER verified against Yocto-recorded hash: $actual"
ls -l "$FILE"
