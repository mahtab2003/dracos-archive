#!/bin/bash
# Phase 9 M2 verification on the VPS (run in screen dracos-p9m2-verify).
# fmt -> dracdisk lib (release) -> dracdisk fuzz -> gpt_write_tests
# (sgdisk/sfdisk byte-compare) -> dracinstall lib (release) -> fuzz
# -> clippy (report only; cargo-clippy is not installed on the VPS)
# -> workspace check -> release build -> probe regression (M1)
# -> loop-image apply-layout e2e (sudo): A UEFI ext4 (+ dry-run),
# B UEFI LUKS ext4, C BIOS btrfs/MBR.
# Log: build/phase9/m2-verify.log
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. Every step's real exit is captured and OR-ed into FAIL —
# never the always-0 bare echo shape.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
FAIL=0
echo "M2-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo test -p dracdisk --release --lib 2>&1 | grep -E "test result"
LIB_RC=${PIPESTATUS[0]}
echo "M2-DRACDISK-LIB-EXIT=$LIB_RC"
[ "$LIB_RC" -ne 0 ] && FAIL=1
cargo test -p dracdisk --release --test fuzz_parsers 2>&1 | grep -E "test result"
FUZZ_RC=${PIPESTATUS[0]}
echo "M2-DRACDISK-FUZZ-EXIT=$FUZZ_RC"
[ "$FUZZ_RC" -ne 0 ] && FAIL=1
cargo test -p dracdisk --release --test gpt_write_tests 2>&1 | tail -20
WRITE_RC=${PIPESTATUS[0]}
echo "M2-GPT-WRITE-EXIT=$WRITE_RC"
[ "$WRITE_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --lib 2>&1 | grep -E "test result"
ILIB_RC=${PIPESTATUS[0]}
echo "M2-DRACINSTALL-LIB-EXIT=$ILIB_RC"
[ "$ILIB_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --test fuzz_parsers 2>&1 | grep -E "test result"
IFUZZ_RC=${PIPESTATUS[0]}
echo "M2-DRACINSTALL-FUZZ-EXIT=$IFUZZ_RC"
[ "$IFUZZ_RC" -ne 0 ] && FAIL=1
if cargo clippy --version >/dev/null 2>&1; then
  cargo clippy -p dracdisk -p dracinstall --all-targets 2>&1 | tail -3
  CLIPPY_RC=${PIPESTATUS[0]}
  echo "M2-CLIPPY-EXIT=$CLIPPY_RC (report only; dracaccount failure is pre-existing debt)"
else
  echo "M2-CLIPPY-SKIPPED (cargo-clippy is not installed on the VPS toolchain; local run is the arbiter)"
fi
cargo check --workspace 2>&1 | tail -2
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-CHECK-EXIT=$WS_RC"
[ "$WS_RC" -ne 0 ] && FAIL=1
cargo build -p dracinstall --release 2>&1 | tail -2
BUILD_RC=${PIPESTATUS[0]}
echo "M2-BUILD-EXIT=$BUILD_RC"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
# M1 regression: probe still lists the real disks.
./target/release/dracinstall probe > /tmp/p9m2-probe.out
PROBE_RC=$?
head -3 /tmp/p9m2-probe.out
echo "M2-CLI-PROBE-EXIT=$PROBE_RC"
[ "$PROBE_RC" -ne 0 ] && FAIL=1
grep -q "^sda — " /tmp/p9m2-probe.out
SDA_RC=$?
echo "M2-CLI-PROBE-SDA-EXIT=$SDA_RC"
[ "$SDA_RC" -ne 0 ] && FAIL=1
rm -f /tmp/p9m2-probe.out

# --- loop-image e2e (needs sudo: losetup, /dev writes, mounts) ---
mkdir -p /tmp/p9m2-check

umount_tree() {
  # Unmount $1 and every mount stacked under it, deepest first.
  # `umount -R` left /boot behind in M2 run 2 (loop1p2 stayed
  # mounted on /tmp/p9m2-target-b/boot, loop1 stayed attached to
  # the deleted image, rm -rf failed) — do it explicitly and
  # prove nothing under the target remains mounted.
  local tgt="$1" mp
  for mp in $(mount | awk -v t="$tgt" '$3 == t || index($3, t "/") == 1 { print $3 }' | awk '{ print length, $0 }' | sort -rn | cut -d' ' -f2-); do
    sudo umount "$mp" || return 1
  done
  mount | grep -qE " $tgt( |/)" && return 1
  return 0
}

cleanup_case() {
  # $1=loop dev (or empty), $2=target root, $3=luks mapper name (or empty)
  local rc=0
  if [ -n "$2" ]; then
    umount_tree "$2" || { echo "M2-CLEANUP-FAIL: mount still under $2"; rc=1; }
  fi
  [ -n "$3" ] && sudo cryptsetup close "$3" 2>/dev/null
  [ -n "$1" ] && sudo losetup -d "$1" 2>/dev/null
  return $rc
}

check_marker_and_log() {
  # $1=target root, $2=root partition node
  local tgt="$1" rootdev="$2"
  mount | grep -q " on $tgt " || { echo "M2-MOUNT-CHECK: $tgt is not mounted"; return 1; }
  echo "p9m2-marker-ok" | sudo tee "$tgt/INSTALL-MARKER" >/dev/null
  [ -f "$tgt/var/log/dracinstall.log" ] || { echo "M2-LOG-CHECK: no log in target root"; return 1; }
  grep -q "partition-table" "$tgt/var/log/dracinstall.log" || { echo "M2-LOG-CHECK: no partition-table record"; return 1; }
  umount_tree "$tgt" || return 1
  sudo mount "$rootdev" /tmp/p9m2-check || return 1
  grep -q "p9m2-marker-ok" /tmp/p9m2-check/INSTALL-MARKER || { echo "M2-MARKER-CHECK: marker did not survive remount"; sudo umount /tmp/p9m2-check; return 1; }
  sudo umount /tmp/p9m2-check || return 1
  return 0
}

# --- Case A: UEFI, ext4, TUI edition (GPT: EFI + swap + root) ---
IMG=/tmp/p9m2-a.img; TGT=/tmp/p9m2-target-a; PLAN=/tmp/p9m2-plan-a.json; LOG=/tmp/p9m2-a.log
truncate -s 6G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M2-CASE-A-LOOP=$LOOP"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": true, "root_fs": "ext4", "edition": "tui",
 "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --target-root "$TGT" --dry-run --log "$LOG" > /tmp/p9m2-a-dry.out
DRY_RC=$?
echo "M2-DRYRUN-EXIT=$DRY_RC"
[ "$DRY_RC" -ne 0 ] && FAIL=1
# NOTE (run 1 lesson): `sgdisk -p` exits 0 even on a disk with
# no partition table at all (it prints read-error warnings and
# an empty listing), so it cannot prove a dry-run wrote nothing.
# `wipefs --no-act` lists signatures: any output means a table
# (or filesystem) is present; exit 1 + no output means clean.
if sudo wipefs --no-act "$LOOP" 2>/dev/null | grep -q .; then echo "M2-DRYRUN-CLEAN-FAIL: dry-run left signatures on the disk"; FAIL=1; else echo "M2-DRYRUN-CLEAN-OK"; fi
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --target-root "$TGT" --log "$LOG" > /tmp/p9m2-a-apply.out
A_RC=$?
echo "M2-APPLY-A-EXIT=$A_RC"
[ "$A_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m2-a-apply.out
grep -qE "uuid=[0-9a-f]{8}-[0-9a-f]{4}" /tmp/p9m2-a-apply.out
UUID_RC=$?
echo "M2-APPLY-A-UUID-EXIT=$UUID_RC"
[ "$UUID_RC" -ne 0 ] && FAIL=1
sudo sgdisk -p "$LOOP" > /tmp/p9m2-a-sgdisk.out
SG_RC=$?
echo "M2-SGDISK-A-EXIT=$SG_RC"
[ "$SG_RC" -ne 0 ] && FAIL=1
grep -q "EFI" /tmp/p9m2-a-sgdisk.out && grep -q "dracos-swap" /tmp/p9m2-a-sgdisk.out && grep -q "dracos-root" /tmp/p9m2-a-sgdisk.out
NAMES_RC=$?
echo "M2-SGDISK-A-NAMES-EXIT=$NAMES_RC"
[ "$NAMES_RC" -ne 0 ] && FAIL=1
sudo blkid "${LOOP}p1" | grep -q 'TYPE="vfat"'
VFAT_RC=$?
echo "M2-BLKID-A-EFI-EXIT=$VFAT_RC"
[ "$VFAT_RC" -ne 0 ] && FAIL=1
sudo blkid "${LOOP}p2" | grep -q 'TYPE="swap"'
SWAP_RC=$?
echo "M2-BLKID-A-SWAP-EXIT=$SWAP_RC"
[ "$SWAP_RC" -ne 0 ] && FAIL=1
sudo blkid "${LOOP}p3" | grep -q 'TYPE="ext4"'
EXT4_RC=$?
echo "M2-BLKID-A-ROOT-EXIT=$EXT4_RC"
[ "$EXT4_RC" -ne 0 ] && FAIL=1
check_marker_and_log "$TGT" "${LOOP}p3"
MARK_RC=$?
echo "M2-MARKER-A-EXIT=$MARK_RC"
[ "$MARK_RC" -ne 0 ] && FAIL=1
cleanup_case "$LOOP" "$TGT" "" || FAIL=1
rm -f "$IMG" "$PLAN" /tmp/p9m2-a-*.out; sudo rm -f "$LOG" # LOG is root-owned (sudo'd apply-layout wrote it)
sudo rm -rf "$TGT"

# --- Case B: UEFI, LUKS ext4 root (GPT: EFI + boot + swap + root) ---
IMG=/tmp/p9m2-b.img; TGT=/tmp/p9m2-target-b; PLAN=/tmp/p9m2-plan-b.json; LOG=/tmp/p9m2-b.log; PASS=/tmp/p9m2-pass.txt
truncate -s 6G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M2-CASE-B-LOOP=$LOOP"
printf 'correct-horse-luks-pass' > "$PASS"
chmod 600 "$PASS"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": true, "root_fs": "ext4", "edition": "tui", "encrypted": true,
 "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --passphrase-file "$PASS" --target-root "$TGT" --log "$LOG" > /tmp/p9m2-b-apply.out
B_RC=$?
echo "M2-APPLY-B-EXIT=$B_RC"
[ "$B_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m2-b-apply.out
sudo cryptsetup isLuks "${LOOP}p4"
LUKS_RC=$?
echo "M2-ISLUKS-B-EXIT=$LUKS_RC"
[ "$LUKS_RC" -ne 0 ] && FAIL=1
[ -b /dev/mapper/dracos-root ]
MAP_RC=$?
echo "M2-MAPPER-B-EXIT=$MAP_RC"
[ "$MAP_RC" -ne 0 ] && FAIL=1
sudo blkid /dev/mapper/dracos-root | grep -q 'TYPE="ext4"'
BEXT4_RC=$?
echo "M2-BLKID-B-ROOT-EXIT=$BEXT4_RC"
[ "$BEXT4_RC" -ne 0 ] && FAIL=1
sudo blkid "${LOOP}p2" | grep -q 'TYPE="ext4"'
BBOOT_RC=$?
echo "M2-BLKID-B-BOOT-EXIT=$BBOOT_RC"
[ "$BBOOT_RC" -ne 0 ] && FAIL=1
check_marker_and_log "$TGT" /dev/mapper/dracos-root
MARKB_RC=$?
echo "M2-MARKER-B-EXIT=$MARKB_RC"
[ "$MARKB_RC" -ne 0 ] && FAIL=1
cleanup_case "$LOOP" "$TGT" "dracos-root" || FAIL=1
rm -f "$IMG" "$PLAN" "$PASS" /tmp/p9m2-b-*.out; sudo rm -f "$LOG" # LOG is root-owned (sudo'd apply-layout wrote it)
sudo rm -rf "$TGT"

# --- Case C: BIOS, btrfs root (MBR: swap + root) ---
IMG=/tmp/p9m2-c.img; TGT=/tmp/p9m2-target-c; PLAN=/tmp/p9m2-plan-c.json; LOG=/tmp/p9m2-c.log
truncate -s 6G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M2-CASE-C-LOOP=$LOOP"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": false, "root_fs": "btrfs", "edition": "core",
 "hostname": "dracos", "timezone": "UTC", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --target-root "$TGT" --log "$LOG" > /tmp/p9m2-c-apply.out
C_RC=$?
echo "M2-APPLY-C-EXIT=$C_RC"
[ "$C_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m2-c-apply.out
sudo sfdisk --verify "$LOOP"
SFV_RC=$?
echo "M2-SFDISK-C-EXIT=$SFV_RC"
[ "$SFV_RC" -ne 0 ] && FAIL=1
sudo sfdisk -d "$LOOP" | grep -qE "label-id: 0x[0-9a-f]{8}" && ! sudo sfdisk -d "$LOOP" | grep -q "label-id: 0x00000000"
SIG_RC=$?
echo "M2-SFDISK-C-SIG-EXIT=$SIG_RC"
[ "$SIG_RC" -ne 0 ] && FAIL=1
sudo blkid "${LOOP}p1" | grep -q 'TYPE="swap"'
CSWAP_RC=$?
echo "M2-BLKID-C-SWAP-EXIT=$CSWAP_RC"
[ "$CSWAP_RC" -ne 0 ] && FAIL=1
sudo blkid "${LOOP}p2" | grep -q 'TYPE="btrfs"'
CBTRFS_RC=$?
echo "M2-BLKID-C-ROOT-EXIT=$CBTRFS_RC"
[ "$CBTRFS_RC" -ne 0 ] && FAIL=1
check_marker_and_log "$TGT" "${LOOP}p2"
MARKC_RC=$?
echo "M2-MARKER-C-EXIT=$MARKC_RC"
[ "$MARKC_RC" -ne 0 ] && FAIL=1
cleanup_case "$LOOP" "$TGT" "" || FAIL=1
rm -f "$IMG" "$PLAN" /tmp/p9m2-c-*.out; sudo rm -f "$LOG" # LOG is root-owned (sudo'd apply-layout wrote it)
sudo rm -rf "$TGT"
sudo rm -rf /tmp/p9m2-check

echo "M2-VERIFY-EXIT=$FAIL"
exit $FAIL
