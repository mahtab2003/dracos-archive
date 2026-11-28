#!/bin/bash
# Phase 9 M7 dual-boot: seed a blank 6 GiB image with a Windows+Ubuntu
# dual-boot disk for the matrix dual-boot scenario.
#
# Layout (512-byte sectors, 6 GiB = 12,582,912 sectors):
#   vda1  ESP          2048..1,050,623   (512 MiB, FAT32)
#         EFI/Microsoft/Boot/bootmgfw.efi  -> Windows (detector: ESP listing)
#         EFI/ubuntu/grubx64.efi          -> Ubuntu's loader on the SHARED
#                                            ESP (the detector reports only
#                                            ONE OS per ESP listing — Windows
#                                            wins — so this file documents the
#                                            shared-ESP case; see the driver)
#         NOTE: no EFI/BOOT/BOOTX64.EFI here on purpose. A real Windows
#         ESP carries one, but the seed's files are fake text, never
#         executed — and a fake at the firmware fallback path would test
#         OVMF's invalid-image handling, not dracOS. The only fallback
#         loader on the finished disk is dracOS's own, on its new ESP.
#   vda2  Ubuntu root  1,050,624..5,242,879 (2048 MiB, ext4)
#         /etc/os-release (ID=ubuntu) + /boot/vmlinuz-* + /boot/grub/grub.cfg
#         -> Linux (detector: mounted root), chainloaded only via its
#         ESP evidence, which the --other path never carries — so the
#         bootloader SKIPS it (documented behaviour, asserted by the
#         driver, not a defect).
#   free  5,244,928..12,582,878 (7,333,951 sectors, ~3581 MiB) — the
#         alongside install's region: EFI 512 + swap 1024 + min root
#         1536 + 1 slack = 3073 MiB needed, so it fits with room.
#
# SIZES MUST MATCH EXACTLY (run-10 lesson): a filesystem file even
# 1 MiB larger than its partition makes the guest kernel refuse the
# mount ("bad geometry: block count exceeds size of device") — the
# seed script aborts unless each fs file is exactly its partition's
# size in bytes (ESP 512 MiB = 1,048,576 sectors, Ubuntu 2048 MiB =
# 4,194,304 sectors).
#
# The fake .efi / vmlinuz files are a few bytes of text, not real
# binaries: nothing here is ever executed, only detected and listed.
# Usage: seed-dual-boot-disk.sh IMAGE
set -euo pipefail
IMG="${1:?usage: seed-dual-boot-disk.sh IMAGE}"
SEED_DIR="${SEED_DIR:-/tmp/p9m7-dualboot-seed}"
ESP_START=2048
ESP_SECTORS=1048576
UBUNTU_START=1050624
UBUNTU_SECTORS=4194304

rm -rf "$SEED_DIR"
mkdir -p "$SEED_DIR"
cat > "$SEED_DIR/os-release" <<'EOF'
NAME="Ubuntu"
VERSION="22.04.5 LTS (Jammy Jellyfish)"
ID=ubuntu
ID_LIKE=debian
PRETTY_NAME="Ubuntu 22.04.5 LTS"
VERSION_ID="22.04"
EOF
printf 'fake vmlinuz (seeded Ubuntu root, never executed)\n' > "$SEED_DIR/vmlinuz-6.18.65-dracos"
printf '# fake grub.cfg (seeded Ubuntu root, never executed)\n' > "$SEED_DIR/grub.cfg"
printf 'fake bootmgfw.efi (seeded ESP, never executed)\n' > "$SEED_DIR/bootmgfw.efi"
printf 'fake grubx64.efi (seeded ESP, never executed)\n' > "$SEED_DIR/grubx64.efi"

# --- GPT partition table (sfdisk works on the regular file). ---
sfdisk "$IMG" <<EOF
label: gpt
unit: sectors
first-lba: 2048
start=$ESP_START, size=$ESP_SECTORS, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="ESP"
start=$UBUNTU_START, size=$UBUNTU_SECTORS, type=0FC63DAF-8483-477D-8E79-3D69D8477DE4, name="Ubuntu"
EOF

# --- ESP filesystem (built as a file, then dd'd in at its offset). ---
ESP_IMG="$SEED_DIR/esp.img"
truncate -s 512M "$ESP_IMG"
# The fs file must be exactly its partition's size (see the header):
# a larger file mounts nowhere — the kernel refuses the geometry.
test "$(stat -c %s "$ESP_IMG")" -eq $((ESP_SECTORS * 512)) || { echo "SEED-FAIL: ESP file size"; exit 1; }
mkfs.vfat -F 32 "$ESP_IMG" >/dev/null
mmd -i "$ESP_IMG" ::/EFI
mmd -i "$ESP_IMG" ::/EFI/Microsoft
mmd -i "$ESP_IMG" ::/EFI/Microsoft/Boot
mmd -i "$ESP_IMG" ::/EFI/ubuntu
mcopy -i "$ESP_IMG" "$SEED_DIR/bootmgfw.efi" ::/EFI/Microsoft/Boot/bootmgfw.efi
mcopy -i "$ESP_IMG" "$SEED_DIR/grubx64.efi" ::/EFI/ubuntu/grubx64.efi
dd if="$ESP_IMG" of="$IMG" bs=512 seek=$ESP_START conv=notrunc status=none

# --- Ubuntu root filesystem (built as a file, then dd'd in). ---
UBUNTU_IMG="$SEED_DIR/ubuntu.img"
truncate -s 2048M "$UBUNTU_IMG"
test "$(stat -c %s "$UBUNTU_IMG")" -eq $((UBUNTU_SECTORS * 512)) || { echo "SEED-FAIL: Ubuntu file size"; exit 1; }
mkfs.ext4 -F -q "$UBUNTU_IMG"
debugfs -w -f /dev/stdin "$UBUNTU_IMG" <<EOF >/dev/null
mkdir etc
mkdir boot
mkdir boot/grub
write $SEED_DIR/os-release etc/os-release
write $SEED_DIR/vmlinuz-6.18.65-dracos boot/vmlinuz-6.18.65-dracos
write $SEED_DIR/grub.cfg boot/grub/grub.cfg
EOF
dd if="$UBUNTU_IMG" of="$IMG" bs=512 seek=$UBUNTU_START conv=notrunc status=none
rm -f "$ESP_IMG" "$UBUNTU_IMG"

# --- Verify what landed (host-side, before any guest sees it). ---
sfdisk -d "$IMG" | grep -q 'start= *2048, size= *1048576' || { echo "SEED-FAIL: ESP entry"; exit 1; }
sfdisk -d "$IMG" | grep -q 'start= *1050624, size= *4194304' || { echo "SEED-FAIL: Ubuntu entry"; exit 1; }
echo "SEED-OK $IMG (GPT: ESP 512M + Ubuntu 2048M + 3581M free)"
