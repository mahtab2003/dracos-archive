#!/bin/bash
# dracOS Phase 5 M5 — incremental kernel rebuild with mac80211_hwsim.
# Same shape as build/phase5/build-kernel-network.sh, but Phase 5-Wi-Fi
# log names and a rollback copy of the M1 bzImage.
# Usage: build-kernel-wifi.sh   (meant for screen: screen -S dracos-kernel-p5wifi)
set -u
cd ~/dracos/build/phase1
SRC=$PWD/src/linux-6.18.65
LOG=$PWD/kernel-p5wifi-x86_64.log
OUT=~/dracos/images/x86_64
ROOTFS=~/dracos/rootfs/x86_64
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"
export CC=gcc-12 CXX=g++-12
export KBUILD_BUILD_TIMESTAMP="2026-11-24"
cd "$SRC"
echo "=== kernel-p5wifi make started $(date -u +%FT%TZ) ===" | tee -a "$LOG"
make ARCH=x86_64 -j2 bzImage modules >"$LOG.make" 2>&1
rc=$?
echo "make exit=$rc" | tee -a "$LOG"
if [ $rc -ne 0 ]; then tail -30 "$LOG.make"; echo "=== kernel-p5wifi make FAILED ===" | tee -a "$LOG"; exit 1; fi
mkdir -p "$OUT"
if [ -f "$OUT/bzImage-6.18.65-dracos" ]; then
  cp "$OUT/bzImage-6.18.65-dracos" "$OUT/bzImage-6.18.65-dracos-p5m1"
  echo "old bzImage kept as bzImage-6.18.65-dracos-p5m1"
fi
cp arch/x86/boot/bzImage "$OUT/bzImage-6.18.65-dracos"
echo "bzImage: $(du -h "$OUT/bzImage-6.18.65-dracos" | cut -f1)  $(file "$OUT/bzImage-6.18.65-dracos" | cut -d: -f2-)"
free_gb=$(df --output=avail -BG ~/dracos | tail -1 | tr -dc '0-9')
if [ "${free_gb:-0}" -ge 2 ]; then
  mkdir -p "$ROOTFS"
  make ARCH=x86_64 INSTALL_MOD_PATH="$ROOTFS" INSTALL_MOD_STRIP=1 modules_install >"$LOG.modules" 2>&1
  echo "modules_install exit=$? (log: $LOG.modules), modules: $(find "$ROOTFS/lib/modules" -name '*.ko*' 2>/dev/null | wc -l)"
else
  echo "SKIPPED modules_install: only ${free_gb}G free (<2G) — recorded as Phase 5 debt" | tee -a "$LOG"
fi
echo "=== kernel-p5wifi make finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
