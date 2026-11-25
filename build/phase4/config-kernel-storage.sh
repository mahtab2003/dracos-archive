#!/bin/bash
# dracOS Phase 4 M1 — enable storage options in the 6.18.65-dracos kernel config.
# Applies tweaks ONTO the existing .config (no defconfig reset — the Phase 1
# tweaks stay); dependencies are resolved by olddefconfig.
# Usage: config-kernel-storage.sh   (foreground, light; run before the rebuild)
set -eu
cd ~/dracos/build/phase1
SRC=$PWD/src/linux-6.18.65
LOG=$PWD/kernel-p4-x86_64.log.config
[ -d "$SRC" ] || { echo "kernel source not present"; exit 1; }
cd "$SRC"
cp .config .config.p3
echo "backed up .config -> .config.p3"
./scripts/config \
  --enable BTRFS_FS --enable XFS_FS --enable NTFS3_FS \
  --enable DM_CRYPT --enable DM_THIN_PROVISIONING --enable DM_SNAPSHOT \
  --enable ZRAM --enable BLK_DEV_NVME \
  --enable CRYPTO_XTS --enable CRYPTO_CRC32C >"$LOG" 2>&1
make ARCH=x86_64 olddefconfig >>"$LOG" 2>&1
echo "config done:"
grep -E "^(CONFIG_BTRFS_FS|CONFIG_XFS_FS|CONFIG_NTFS3_FS|CONFIG_DM_CRYPT|CONFIG_DM_THIN_PROVISIONING|CONFIG_DM_SNAPSHOT|CONFIG_ZRAM|CONFIG_BLK_DEV_NVME|CONFIG_CRYPTO_XTS|CONFIG_CRYPTO_CRC32C|CONFIG_DM_PERSISTENT_DATA|CONFIG_ZSMALLOC)=" .config
grep -q "^# CONFIG_DEBUG_KERNEL is not set" .config && echo "DEBUG_KERNEL: off (unchanged)"
# Phase 1 options must survive the tweak pass:
grep -E "^(CONFIG_EXT4_FS|CONFIG_VFAT_FS|CONFIG_BLK_DEV_DM|CONFIG_QUOTA|CONFIG_VIRTIO_BLK|CONFIG_LOCALVERSION)=" .config
