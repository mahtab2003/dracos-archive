#!/bin/bash
# dracOS Phase 5 M1 — enable networking options in the 6.18.65-dracos kernel config.
# Applies tweaks ONTO the existing .config (no defconfig reset — the Phase 1
# and Phase 4 tweaks stay); dependencies are resolved by olddefconfig.
# Every symbol enabled here was verified to exist in the 6.18.65 Kconfig
# tree before this script was written (see docs/PHASE5-DESIGN.md):
#  - NFT_COUNTER does NOT exist in 6.18 (counter is core to nf_tables)
#  - NFT_CHAIN_NAT does not exist (NAT is NFT_NAT + base chains)
# Usage: config-kernel-network.sh   (foreground, light; run before the rebuild)
set -eu
cd ~/dracos/build/phase1
SRC=$PWD/src/linux-6.18.65
LOG=$PWD/kernel-p5-x86_64.log.config
[ -d "$SRC" ] || { echo "kernel source not present"; exit 1; }
cd "$SRC"
cp .config .config.p4
echo "backed up .config -> .config.p4"
./scripts/config \
  --enable WIREGUARD \
  --enable NF_TABLES --enable NF_TABLES_INET \
  --enable NF_TABLES_IPV4 --enable NF_TABLES_IPV6 \
  --enable NFT_CT --enable NFT_LOG --enable NFT_LIMIT \
  --enable NFT_MASQ --enable NFT_NAT \
  --enable NFT_REJECT --enable NFT_REJECT_INET \
  --enable NFT_COMPAT --enable NFT_FIB_INET --enable NFT_FIB_IPV4 \
  --enable NFT_FIB_IPV6 --enable TUN >"$LOG" 2>&1
make ARCH=x86_64 olddefconfig >>"$LOG" 2>&1
echo "config done:"
grep -E "^(CONFIG_WIREGUARD|CONFIG_NF_TABLES|CONFIG_NF_TABLES_INET|CONFIG_NF_TABLES_IPV4|CONFIG_NF_TABLES_IPV6|CONFIG_NFT_CT|CONFIG_NFT_LOG|CONFIG_NFT_LIMIT|CONFIG_NFT_MASQ|CONFIG_NFT_NAT|CONFIG_NFT_REJECT|CONFIG_NFT_REJECT_INET|CONFIG_NFT_COMPAT|CONFIG_NFT_FIB|CONFIG_NFT_FIB_INET|CONFIG_NFT_FIB_IPV4|CONFIG_NFT_FIB_IPV6|CONFIG_TUN|CONFIG_NET_UDP_TUNNEL|CONFIG_DST_CACHE|CONFIG_CRYPTO_LIB_CURVE25519|CONFIG_CRYPTO_LIB_CHACHA20POLY1305|CONFIG_CRYPTO_LIB_UTILS)=" .config
grep -q "^# CONFIG_DEBUG_KERNEL is not set" .config && echo "DEBUG_KERNEL: off (unchanged)"
# Phase 1 + Phase 4 options must survive the tweak pass:
grep -E "^(CONFIG_EXT4_FS|CONFIG_VFAT_FS|CONFIG_BLK_DEV_DM|CONFIG_QUOTA|CONFIG_VIRTIO_BLK|CONFIG_BTRFS_FS|CONFIG_XFS_FS|CONFIG_NTFS3_FS|CONFIG_DM_CRYPT|CONFIG_ZRAM|CONFIG_LOCALVERSION|CONFIG_CFG80211|CONFIG_MAC80211|CONFIG_IP_NF_IPTABLES)=" .config
