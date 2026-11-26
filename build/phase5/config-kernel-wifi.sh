#!/bin/bash
# dracOS Phase 5 M5 — enable mac80211_hwsim (virtual Wi-Fi radios) in the
# 6.18.65-dracos kernel config, for the M5 QEMU Wi-Fi scenario.
# Applies ONTO the existing .config (no defconfig reset — Phase 1/4/5-M1
# tweaks stay); dependencies resolved by olddefconfig.
# Symbol verified to exist before this script was written:
#   drivers/net/wireless/virtual/Kconfig: `config MAC80211_HWSIM`,
#   `depends on MAC80211` (already =y); no other deps. The driver is a
#   test tool, not a production radio — it exists ONLY so the real
#   wpa_supplicant + dracnet wifi path can be exercised in QEMU, where
#   no physical radio exists. Real-radio testing stays owner-side debt
#   (plan §12.5). Built-in (=y): dracOS has no module autoload yet.
# Usage: config-kernel-wifi.sh   (foreground, light; run before the rebuild)
set -eu
cd ~/dracos/build/phase1
SRC=$PWD/src/linux-6.18.65
LOG=$PWD/kernel-p5wifi-x86_64.log.config
[ -d "$SRC" ] || { echo "kernel source not present"; exit 1; }
cd "$SRC"
cp .config .config.p5
echo "backed up .config -> .config.p5"
./scripts/config --enable MAC80211_HWSIM >"$LOG" 2>&1
make ARCH=x86_64 olddefconfig >>"$LOG" 2>&1
echo "config done:"
grep -E "^CONFIG_MAC80211_HWSIM=" .config
# Phase 1 + Phase 4 + Phase 5-M1 options must survive the tweak pass:
grep -E "^(CONFIG_WIREGUARD|CONFIG_NF_TABLES|CONFIG_NFT_MASQ|CONFIG_TUN|CONFIG_EXT4_FS|CONFIG_BTRFS_FS|CONFIG_XFS_FS|CONFIG_NTFS3_FS|CONFIG_DM_CRYPT|CONFIG_ZRAM|CONFIG_CFG80211|CONFIG_MAC80211|CONFIG_LOCALVERSION)=" .config
