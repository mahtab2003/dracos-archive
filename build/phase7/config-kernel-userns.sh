#!/bin/bash
# dracOS Phase 7 M6 — enable user namespaces in the 6.18.65-dracos kernel config.
# Design §8: M6 checks CONFIG_SECCOMP / CONFIG_USER_NS; SECCOMP is already
# y (verified 2026-11-27) but CONFIG_USER_NS is NOT set, so this enables it.
# Applies the tweak ONTO the existing .config (no defconfig reset — the
# Phase 1/4/5 tweaks stay); dependencies are resolved by olddefconfig.
# USER_NS exists in the 6.18.65 Kconfig tree (fs/Kconfig, `config USER_NS`).
# Usage: config-kernel-userns.sh   (foreground, light; run before the rebuild)
set -eu
cd ~/dracos/build/phase1
SRC=$PWD/src/linux-6.18.65
LOG=$PWD/kernel-p7m6-x86_64.log.config
[ -d "$SRC" ] || { echo "kernel source not present"; exit 1; }
cd "$SRC"
cp .config .config.p7m6
echo "backed up .config -> .config.p7m6"
./scripts/config --enable USER_NS >"$LOG" 2>&1
make ARCH=x86_64 olddefconfig >>"$LOG" 2>&1
echo "config done:"
grep -E "^(CONFIG_USER_NS|CONFIG_SECCOMP|CONFIG_SECCOMP_FILTER)=" .config
# Phase 1 + Phase 4 + Phase 5 options must survive the tweak pass:
grep -E "^(CONFIG_EXT4_FS|CONFIG_VFAT_FS|CONFIG_BLK_DEV_DM|CONFIG_QUOTA|CONFIG_VIRTIO_BLK|CONFIG_BTRFS_FS|CONFIG_XFS_FS|CONFIG_NTFS3_FS|CONFIG_DM_CRYPT|CONFIG_ZRAM|CONFIG_LOCALVERSION|CONFIG_CFG80211|CONFIG_MAC80211|CONFIG_WIREGUARD|CONFIG_NF_TABLES|CONFIG_TUN)=" .config
