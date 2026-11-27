#!/bin/bash
# Phase 9 M4 verification on the VPS (run in screen dracos-p9m4-verify).
# fmt -> dracinstall lib (release, 73 tests incl. bootloader) ->
# dracinstall fuzz (6 tests incl. fuzz_grub_cfg) -> workspace check
# -> release build -> probe regression (M1) -> GRUB trees check
# (both built tools report 2.14) -> sysroot build + verify
# (build-sysroot.sh) -> sysroot smoke: dracinstall bootloader --help
# -> signed Core-only test repo (real Core packages from the sysroot
# binaries, drac-core group) -> loop-image bootloader e2e (sudo):
#   A UEFI ext4 Core: dry-run (writes nothing) + bootloader install
#     (grubx64.efi MZ header, BOOTX64.EFI fallback, grub.cfg contents)
#     + dual-boot re-run with a fake Windows ESP (chainloader entry)
#     and an os-release-only root (skipped, never guessed)
#     + QEMU boot from the installed disk (UEFI/OVMF) to a login prompt
#   B BIOS xfs Core: bootloader install (core.img, non-zero MBR,
#     grub.cfg contents) + plan/layout firmware-mismatch refusal
#     + QEMU boot from the installed disk (BIOS/SeaBIOS) to a login prompt
#   C UEFI LUKS ext4, kernel staged WITHOUT an initrd: bootloader must
#     refuse ("encrypted root needs an initrd").
# The kernel + initramfs staged into each target /boot are the real
# 6.18.65-dracos kernel and the p8 initramfs; console=ttyS0 is appended
# to the installed cmdline so the serial console shows the boot (the
# QEMU-serial requirement — the installed cmdline itself is untouched
# apart from that). The p8 initramfs predates the M3 early-boot code,
# so its dracinit ignores root= and the guest logs in with the p8
# fixture (root / dracos); the full installed-root boot is the M7
# gate's proof. QEMU gets NO -kernel/-initrd: the kernel can only
# have come from GRUB on the disk.
# Log: build/phase9/m4-verify.log
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. Every step's real exit is captured and OR-ed into FAIL —
# never the always-0 bare echo shape.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
FAIL=0
echo "M4-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --lib 2>&1 | grep -E "test result"
ILIB_RC=${PIPESTATUS[0]}
echo "M4-DRACINSTALL-LIB-EXIT=$ILIB_RC"
[ "$ILIB_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --test fuzz_parsers 2>&1 | grep -E "test result"
IFUZZ_RC=${PIPESTATUS[0]}
echo "M4-DRACINSTALL-FUZZ-EXIT=$IFUZZ_RC"
[ "$IFUZZ_RC" -ne 0 ] && FAIL=1
if cargo clippy --version >/dev/null 2>&1; then
  cargo clippy -p dracinstall --all-targets 2>&1 | tail -3
  CLIPPY_RC=${PIPESTATUS[0]}
  echo "M4-CLIPPY-EXIT=$CLIPPY_RC (report only; dracaccount failure is pre-existing debt)"
else
  echo "M4-CLIPPY-SKIPPED (cargo-clippy is not installed on the VPS toolchain; local run is the arbiter)"
fi
cargo check --workspace 2>&1 | tail -2
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-CHECK-EXIT=$WS_RC"
[ "$WS_RC" -ne 0 ] && FAIL=1
cargo build -p dracinstall -p dracpkg -p dracinit --release 2>&1 | tail -2
BUILD_RC=$?
echo "M4-BUILD-EXIT=$BUILD_RC"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
# M1 regression: probe still lists the real disks.
./target/release/dracinstall probe > /tmp/p9m4-probe.out
PROBE_RC=$?
head -3 /tmp/p9m4-probe.out
echo "M4-CLI-PROBE-EXIT=$PROBE_RC"
[ "$PROBE_RC" -ne 0 ] && FAIL=1
grep -q "^sda — " /tmp/p9m4-probe.out
SDA_RC=$?
echo "M4-CLI-PROBE-SDA-EXIT=$SDA_RC"
[ "$SDA_RC" -ne 0 ] && FAIL=1
rm -f /tmp/p9m4-probe.out

# --- GRUB trees built from source (M4 build step) -------------
GRUB_PC=~/dracos/build/phase9/grub/pc
GRUB_EFI=~/dracos/build/phase9/grub/efi
"$GRUB_PC/sbin/grub-install" --version
GRUB_PC_RC=$?
echo "M4-GRUB-PC-EXIT=$GRUB_PC_RC"
[ "$GRUB_PC_RC" -ne 0 ] && FAIL=1
"$GRUB_PC/sbin/grub-install" --version | grep -q "2.14" || { echo "M4-GRUB-PC-VERSION-FAIL: expected 2.14"; FAIL=1; }
"$GRUB_EFI/bin/grub-mkimage" --version
GRUB_EFI_RC=$?
echo "M4-GRUB-EFI-EXIT=$GRUB_EFI_RC"
[ "$GRUB_EFI_RC" -ne 0 ] && FAIL=1
"$GRUB_EFI/bin/grub-mkimage" --version | grep -q "2.14" || { echo "M4-GRUB-EFI-VERSION-FAIL: expected 2.14"; FAIL=1; }
PC_MODS=$(ls "$GRUB_PC/lib/grub/i386-pc"/*.mod 2>/dev/null | wc -l)
EFI_MODS=$(ls "$GRUB_EFI/lib/grub/x86_64-efi"/*.mod 2>/dev/null | wc -l)
echo "M4-GRUB-MODULES pc=$PC_MODS efi=$EFI_MODS"
[ "$PC_MODS" -gt 100 ] || { echo "M4-GRUB-PC-MODS-FAIL: only $PC_MODS modules"; FAIL=1; }
[ "$EFI_MODS" -gt 100 ] || { echo "M4-GRUB-EFI-MODS-FAIL: only $EFI_MODS modules"; FAIL=1; }

# --- sysroot build + verify (the long step) ---
./build/phase3/build-sysroot.sh build > /tmp/p9m4-sysroot-build.out 2>&1
SYSBUILD_RC=$?
tail -3 /tmp/p9m4-sysroot-build.out
echo "M4-SYSROOT-BUILD-EXIT=$SYSBUILD_RC"
[ "$SYSBUILD_RC" -ne 0 ] && FAIL=1
./build/phase3/build-sysroot.sh verify > /tmp/p9m4-sysroot-verify.out 2>&1
SYSVER_RC=$?
tail -3 /tmp/p9m4-sysroot-verify.out
echo "M4-SYSROOT-VERIFY-EXIT=$SYSVER_RC"
[ "$SYSVER_RC" -ne 0 ] && FAIL=1
# Sysroot smoke for the new M4 entry point.
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
LOADER="$SYSROOT/lib64/ld-linux-x86-64.so.2"
LIBPATH="$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib"
"$LOADER" --library-path "$LIBPATH" "$BIN/dracinstall" bootloader --help > /tmp/p9m4-smoke-boot.out 2>&1
SMOKE_RC=$?
grep -q "dracinstall bootloader --plan" /tmp/p9m4-smoke-boot.out
SMOKE_GREP_RC=$?
"$LOADER" --library-path "$LIBPATH" "$BIN/dracinstall" bootloader > /tmp/p9m4-smoke-boot2.out 2>&1
SMOKE2_RC=$?
grep -q "layout FILE is required" /tmp/p9m4-smoke-boot2.out
SMOKE2_GREP_RC=$?
echo "M4-SMOKE-BOOTLOADER-HELP-EXIT=$SMOKE_RC/$SMOKE_GREP_RC/$SMOKE2_RC/$SMOKE2_GREP_RC"
[ "$SMOKE_RC" -ne 0 ] || [ "$SMOKE_GREP_RC" -ne 0 ] || [ "$SMOKE2_RC" -ne 2 ] || [ "$SMOKE2_GREP_RC" -ne 0 ] && FAIL=1

# --- signed test repo: real Core packages (Core only) ---------
# The host glibc is 2.35 and cannot exec a sysroot-linked binary
# directly (Phase 3 quirk), so dracpkg runs via the sysroot loader
# and zstd via a shim in PATH — the same pattern as the Phase 8
# rootfs builder. The installer calls dracpkg through a wrapper
# script (absolute paths, sets its own PATH) so it also works
# under sudo, whose secure_path would otherwise hide the shim.
KEY=~/dracos/.keys/dracos-repo-signing.key
PUB=~/dracos/repo/dracos-repo-signing.pub
WORK=$PWD/build/phase9/test-repo-m4-build
REPO=$WORK/repo-m4
mkdir -p "$WORK/bin" "$REPO/stable/x86_64/pool"
cat > "$WORK/bin/zstd" <<EOS
#!/bin/sh
exec "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
chmod +x "$WORK/bin/zstd"
cat > "$WORK/dracpkg-sysroot" <<EOS
#!/bin/sh
# dracpkg via the sysroot loader; logs every invocation.
echo "\$@" >> "$WORK/dracpkg-calls.log"
PATH="$WORK/bin:\$PATH"
exec "$LOADER" --library-path "$LIBPATH" "$BIN/dracpkg" "\$@"
EOS
chmod +x "$WORK/dracpkg-sysroot"
rm -f "$WORK/dracpkg-calls.log"
DRACPKG_RUN="env PATH=$WORK/bin:$SYSROOT/usr/bin:$PATH $LOADER --library-path $LIBPATH $BIN/dracpkg"

mkpkg() { # mkpkg <name> <version> <binary> <dest-in-package>
  local name="$1" ver="$2" bin="$3" dest="$4"
  local dir="$WORK/src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/$(dirname "$dest")" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"Phase 9 M4 test repo (real workspace-crate binary)\""
    echo "license = \"GPL-3.0-or-later\""
  } > "$dir/manifest.toml"
  cp "$bin" "$dir/$dest"
  chmod 755 "$dir/$dest"
  printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
  $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
    -o "$WORK/${name}_${ver}_x86_64.drac" \
    > "$WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$WORK/build-$name-$ver.log"; FAIL=1; return 1; }
  echo "built $name $ver: $(stat -c %s "$WORK/${name}_${ver}_x86_64.drac") bytes" | tee -a "$WORK/repo-build.log"
  rm -rf "$dir"
}
rm -f "$WORK/repo-build.log"
CORE_PKGS=""
for spec in "dracinit:sbin/dracinit" "dracgetty:sbin/dracgetty" "draclogin:sbin/draclogin" "dracdev:sbin/dracdev" "dracsh:bin/dracsh" "drac-coreutils:usr/bin/drac-coreutils" "dracpkg:usr/bin/dracpkg" "dracnet:usr/bin/dracnet" "dracdisk:usr/bin/dracdisk" "draclog:usr/bin/draclog" "dracbuild:usr/bin/dracbuild" "drackey:usr/bin/drackey" "dracpol:usr/bin/dracpol" "dracbox:usr/bin/dracbox"; do
  name="${spec%%:*}"; dest="${spec#*:}"
  [ -x "$BIN/$name" ] || { echo "sysroot binary missing: $BIN/$name"; FAIL=1; continue; }
  mkpkg "$name" 0.1.0 "$BIN/$name" "$dest" || continue
  cp "$WORK/${name}_0.1.0_x86_64.drac" "$REPO/stable/x86_64/pool/"
  CORE_PKGS="$CORE_PKGS $name"
done
# dracdo/dracdod ride in Core when the workspace build produced
# them (they are not in the sysroot build's checked list).
for spec in "dracdo:usr/bin/dracdo" "dracdod:usr/sbin/dracdod"; do
  name="${spec%%:*}"; dest="${spec#*:}"
  if [ -x "$BIN/$name" ]; then
    mkpkg "$name" 0.1.0 "$BIN/$name" "$dest" || continue
    cp "$WORK/${name}_0.1.0_x86_64.drac" "$REPO/stable/x86_64/pool/"
    CORE_PKGS="$CORE_PKGS $name"
  else
    echo "note: sysroot binary missing, skipping: $BIN/$name"
  fi
done
# groups.toml is repo data: the REAL drac-core group, members
# byte-sorted (repo-index requires strictly increasing members).
CORE_SORTED=$(printf '%s\n' $CORE_PKGS | sort | sed 's/^/"/;s/$/"/' | paste -sd, -)
cat > "$REPO/stable/x86_64/groups.toml" <<EOF
# dracOS package groups — Phase 9 M4 test repo (real group).
[drac-core]
packages = [$CORE_SORTED]
EOF
echo "CORE: $CORE_PKGS"
$DRACPKG_RUN repo-index "$REPO/stable/x86_64" --key "$KEY" \
  --channel stable --generated 2026-11-27 \
  > "$WORK/repo-index.log" 2>&1 || { echo "repo-index failed:"; cat "$WORK/repo-index.log"; FAIL=1; }
grep -q "groups.*signed" "$WORK/repo-index.log" || { echo "repo-index did not sign groups.toml:"; cat "$WORK/repo-index.log"; FAIL=1; }
$DRACPKG_RUN verify-index "$REPO/stable/x86_64/index.json" --pubkey "$PUB" \
  > "$WORK/verify-index.log" 2>&1 || { echo "verify-index failed:"; cat "$WORK/verify-index.log"; FAIL=1; }
$DRACPKG_RUN verify-groups "$REPO/stable/x86_64/groups.toml" --pubkey "$PUB" \
  > "$WORK/verify-groups.log" 2>&1 || { echo "verify-groups failed:"; cat "$WORK/verify-groups.log"; FAIL=1; }
REPO_COUNT=$(python3 -c "import json;print(len(json.load(open('$REPO/stable/x86_64/index.json'))['packages']))")
echo "M4-REPO-PACKAGES=$REPO_COUNT (index signed + verified, groups signed + verified)"
[ "$REPO_COUNT" -ge 14 ] || { echo "M4-REPO-COUNT-FAIL: expected >= 14 packages, got $REPO_COUNT"; FAIL=1; }

# --- loop-image bootloader e2e (needs sudo) ------------------
KERNEL_IMG=~/dracos/images/x86_64/bzImage-6.18.65-dracos
INITRD_IMG=~/dracos/images/x86_64/initramfs-p8-6.18.65-dracos.cpio.gz
[ -f "$KERNEL_IMG" ] || { echo "M4-KERNEL-MISSING: $KERNEL_IMG"; FAIL=1; }
[ -f "$INITRD_IMG" ] || { echo "M4-INITRD-MISSING: $INITRD_IMG"; FAIL=1; }
mkdir -p /tmp/p9m4-check

umount_tree() {
  # Unmount $1 and every mount stacked under it, deepest first
  # (the M2 run 2 lesson: `umount -R` left /boot behind).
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
    umount_tree "$2" || { echo "M4-CLEANUP-FAIL: mount still under $2"; rc=1; }
  fi
  [ -n "$3" ] && sudo cryptsetup close "$3" 2>/dev/null
  [ -n "$1" ] && sudo losetup -d "$1" 2>/dev/null
  return $rc
}

stage_kernel() {
  # $1=target root: stage the real kernel + initramfs into /boot
  # (the M5 live media's job in production) and append console=ttyS0
  # to the installed cmdline so the QEMU serial console shows the boot.
  # The cmdline is rewritten whole (no trailing newline) so a stray
  # newline can never reach grub.cfg's linux line.
  local tgt="$1" root_uuid="$2"
  # /boot may be a plain directory in the target root: the guided
  # layout creates a separate /boot partition only for encrypted
  # installs, so a BIOS/unencrypted target has no /boot mountpoint
  # and the directory must be created before staging (the M5 live
  # media must do the same when it stages the kernel).
  sudo mkdir -p "$tgt/boot" || return 1
  sudo cp "$KERNEL_IMG" "$tgt/boot/vmlinuz-6.18.65-dracos" || return 1
  sudo cp "$INITRD_IMG" "$tgt/boot/initrd.img-6.18.65-dracos" || return 1
  printf 'root=UUID=%s ro console=ttyS0' "$root_uuid" | sudo tee "$tgt/etc/dracos/cmdline" >/dev/null || return 1
  [ "$(sudo cat "$tgt/etc/dracos/cmdline")" = "root=UUID=$root_uuid ro console=ttyS0" ] || return 1
  return 0
}

check_grub_cfg() {
  # $1=grub.cfg path (host path, target still mounted),
  # $2=expected root UUID, $3=expected kernel grub path
  # (/boot/vmlinuz-... on the root partition, /vmlinuz-... on a
  # separate /boot partition).
  local cfg="$1" uuid="$2" kpath="$3"
  local rc=0
  sudo grep -q "set timeout=5" "$cfg" || { echo "M4-CFG-TIMEOUT-FAIL"; rc=1; }
  sudo grep -q "set default=0" "$cfg" || { echo "M4-CFG-DEFAULT-FAIL"; rc=1; }
  sudo grep -q "menuentry 'dracOS' {" "$cfg" || { echo "M4-CFG-ENTRY-FAIL"; rc=1; }
  sudo grep -q "search --no-floppy --fs-uuid --set=root $uuid" "$cfg" || { echo "M4-CFG-SEARCH-FAIL"; rc=1; }
  sudo grep -q "linux $kpath root=UUID=$uuid ro console=ttyS0" "$cfg" || { echo "M4-CFG-LINUX-FAIL: want linux $kpath root=UUID=$uuid ro console=ttyS0"; sudo cat "$cfg"; rc=1; }
  sudo grep -q "initrd ${kpath%/*}/initrd.img-6.18.65-dracos" "$cfg" || { echo "M4-CFG-INITRD-FAIL"; rc=1; }
  [ "$(sudo grep -c '^    linux ' "$cfg")" = "1" ] || { echo "M4-CFG-LINUX-COUNT-FAIL: expected exactly one linux line"; rc=1; }
  # dracOS stays the default: its menuentry comes first.
  DRAC_LINE=$(sudo grep -n "menuentry 'dracOS'" "$cfg" | cut -d: -f1)
  FIRST_LINE=$(sudo grep -n "^menuentry " "$cfg" | head -1 | cut -d: -f1)
  [ "$DRAC_LINE" = "$FIRST_LINE" ] || { echo "M4-CFG-ORDER-FAIL: dracOS is not the first menuentry"; rc=1; }
  return $rc
}

run_install() {
  # $1=plan, $2=layout, $3=log, $4...=extra dracinstall args
  local plan="$1" layout="$2" log="$3"; shift 3
  sudo ./target/release/dracinstall install --plan "$plan" --layout "$layout" \
    --repo "file://$REPO" --pubkey "$PUB" --dracpkg-bin "$WORK/dracpkg-sysroot" \
    --log "$log" "$@"
}

run_bootloader() {
  # $1=plan, $2=layout, $3=log, $4...=extra dracinstall args
  local plan="$1" layout="$2" log="$3"; shift 3
  sudo ./target/release/dracinstall bootloader --plan "$plan" --layout "$layout" \
    --grub-pc-dir "$GRUB_PC" --grub-efi-dir "$GRUB_EFI" --log "$log" "$@"
}

# --- Case A: UEFI, ext4, Core edition, root locked ------------
IMG=/tmp/p9m4-a.img; TGT=/tmp/p9m4-target-a; PLAN=/tmp/p9m4-plan-a.json; LOG=/tmp/p9m4-a.log; LAYOUT=/tmp/p9m4-layout-a.json
truncate -s 6G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M4-CASE-A-LOOP=$LOOP"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": true, "root_fs": "ext4", "edition": "core",
 "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --target-root "$TGT" --log "$LOG" --layout-out "$LAYOUT" > /tmp/p9m4-a-apply.out
A_RC=$?
echo "M4-APPLY-A-EXIT=$A_RC"
[ "$A_RC" -ne 0 ] && FAIL=1
run_install "$PLAN" "$LAYOUT" "$LOG" > /tmp/p9m4-a-install.out
AINST_RC=$?
echo "M4-INSTALL-A-EXIT=$AINST_RC"
[ "$AINST_RC" -ne 0 ] && FAIL=1
ROOT_UUID_A=$(sudo blkid "${LOOP}p3" -s UUID -o value)
stage_kernel "$TGT" "$ROOT_UUID_A"
STAGE_RC=$?
echo "M4-STAGE-A-EXIT=$STAGE_RC"
[ "$STAGE_RC" -ne 0 ] && FAIL=1
# Dry-run first: must exit 0 and write nothing (no EFI/dracos dir).
run_bootloader "$PLAN" "$LAYOUT" "$LOG" --dry-run > /tmp/p9m4-a-dry.out
DRY_RC=$?
echo "M4-DRYRUN-BOOTLOADER-A-EXIT=$DRY_RC"
[ "$DRY_RC" -ne 0 ] && FAIL=1
grep -q "DRY-RUN" /tmp/p9m4-a-dry.out || { echo "M4-DRYRUN-OUTPUT-FAIL"; FAIL=1; }
[ -e "$TGT/boot/efi/EFI/dracos" ] && { echo "M4-DRYRUN-WRITE-FAIL: dry-run created EFI/dracos"; FAIL=1; }
run_bootloader "$PLAN" "$LAYOUT" "$LOG" > /tmp/p9m4-a-boot.out
ABOOT_RC=$?
echo "M4-BOOTLOADER-A-EXIT=$ABOOT_RC"
[ "$ABOOT_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m4-a-boot.out
grep -q "BOOTLOADER uefi" /tmp/p9m4-a-boot.out || { echo "M4-BOOTLOADER-A-MODE-FAIL"; FAIL=1; }
grep -q "KERNEL vmlinuz-6.18.65-dracos initrd initrd.img-6.18.65-dracos" /tmp/p9m4-a-boot.out || { echo "M4-BOOTLOADER-A-KERNEL-FAIL"; FAIL=1; }
grep -q "ENTRIES 1" /tmp/p9m4-a-boot.out || { echo "M4-BOOTLOADER-A-ENTRIES-FAIL"; FAIL=1; }
CFG_A="$TGT/boot/efi/EFI/dracos/grub.cfg"
# grubx64.efi must be a PE binary (MZ header); the fallback must exist.
sudo dd if="$TGT/boot/efi/EFI/dracos/grubx64.efi" bs=1 count=2 2>/dev/null | grep -q MZ
MZ_RC=$?
echo "M4-UEFI-MZ-EXIT=$MZ_RC"
[ "$MZ_RC" -ne 0 ] && FAIL=1
[ -f "$TGT/boot/efi/EFI/BOOT/BOOTX64.EFI" ] || { echo "M4-UEFI-FALLBACK-FAIL: EFI/BOOT/BOOTX64.EFI missing"; FAIL=1; }
check_grub_cfg "$CFG_A" "$ROOT_UUID_A" "/boot/vmlinuz-6.18.65-dracos"
CFGA_RC=$?
echo "M4-CFG-A-EXIT=$CFGA_RC"
[ "$CFGA_RC" -ne 0 ] && FAIL=1
# Dual-boot: a fake Windows ESP on a second loop image, plus an
# os-release-only root (no boot evidence) that must be skipped.
IMG2=/tmp/p9m4-win.img; ESPDIR=/tmp/p9m4-other-esp; OTHERROOT=/tmp/p9m4-other-root
truncate -s 512M "$IMG2"
LOOP2=$(sudo losetup -f --show "$IMG2")
echo "M4-CASE-A-WIN-LOOP=$LOOP2"
sudo mkfs.vfat -F 32 "${LOOP2}" >/dev/null 2>&1
sudo mkdir -p "$ESPDIR"
sudo mount "${LOOP2}" "$ESPDIR"
sudo mkdir -p "$ESPDIR/EFI/Microsoft/Boot"
printf 'MZfake-bootmgfw' | sudo tee "$ESPDIR/EFI/Microsoft/Boot/bootmgfw.efi" >/dev/null
sudo mkdir -p "$OTHERROOT/etc"
printf 'NAME="Ubuntu"\nID=ubuntu\nVERSION_ID="22.04"\n' | sudo tee "$OTHERROOT/etc/os-release" >/dev/null
run_bootloader "$PLAN" "$LAYOUT" "$LOG" \
  --other-esp "$(basename "$LOOP2"):$ESPDIR" \
  --other "loop9:$OTHERROOT" > /tmp/p9m4-a-dual.out
DUAL_RC=$?
echo "M4-DUALBOOT-A-EXIT=$DUAL_RC"
[ "$DUAL_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m4-a-dual.out
grep -q "DETECTED.*Windows" /tmp/p9m4-a-dual.out || { echo "M4-DUALBOOT-DETECT-FAIL: Windows not detected"; FAIL=1; }
grep -q "SKIPPED.*no bootable EFI file" /tmp/p9m4-a-dual.out || { echo "M4-DUALBOOT-SKIP-FAIL: os-release-only root was not reported skipped"; FAIL=1; }
sudo grep -q "menuentry 'Windows (on $(basename "$LOOP2"))' {" "$CFG_A" || { echo "M4-DUALBOOT-ENTRY-FAIL"; FAIL=1; }
sudo grep -q "chainloader /EFI/Microsoft/Boot/bootmgfw.efi" "$CFG_A" || { echo "M4-DUALBOOT-CHAIN-FAIL"; FAIL=1; }
sudo grep -q "Ubuntu" "$CFG_A" && { echo "M4-DUALBOOT-GUESS-FAIL: os-release-only root got a menu entry"; FAIL=1; }
check_grub_cfg "$CFG_A" "$ROOT_UUID_A" "/boot/vmlinuz-6.18.65-dracos"
CFGA2_RC=$?
echo "M4-CFG-A2-EXIT=$CFGA2_RC (dracOS still first after dual-boot re-run)"
[ "$CFGA2_RC" -ne 0 ] && FAIL=1
# Save the generated config + install log before QEMU reads the image.
sudo cp "$CFG_A" /tmp/p9m4-grub-a.cfg
sudo cp "$TGT/var/log/dracinstall.log" /tmp/p9m4-install-a.log 2>/dev/null || true
# Unmount + detach BEFORE QEMU so it reads a quiescent image.
sudo umount "$ESPDIR"
sudo losetup -d "$LOOP2" 2>/dev/null
sudo rm -rf "$OTHERROOT" "$ESPDIR"
cleanup_case "$LOOP" "$TGT" "" || FAIL=1
rm -f "$IMG2"
sync
python3 build/phase9/test-m4-boot.py --image "$IMG" --mode uefi \
  --logdir /tmp/p9m4-qemu-a --root-uuid "$ROOT_UUID_A" > /tmp/p9m4-qemu-a.out 2>&1
QEMU_A_RC=$?
tail -20 /tmp/p9m4-qemu-a.out
echo "M4-QEMU-UEFI-A-EXIT=$QEMU_A_RC"
[ "$QEMU_A_RC" -ne 0 ] && FAIL=1
if [ "$QEMU_A_RC" -eq 0 ]; then rm -f "$IMG"; else echo "M4-KEEP-IMAGE-A: $IMG (UEFI QEMU boot failed, kept for triage)"; fi
rm -f "$PLAN"; sudo rm -f "$LAYOUT" /tmp/p9m4-a-*.out; sudo rm -f "$LOG"
sudo rm -rf "$TGT"

# --- Case B: BIOS, xfs, Core edition, root locked ------------
IMG=/tmp/p9m4-b.img; TGT=/tmp/p9m4-target-b; PLAN=/tmp/p9m4-plan-b.json; LOG=/tmp/p9m4-b.log; LAYOUT=/tmp/p9m4-layout-b.json
truncate -s 6G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M4-CASE-B-LOOP=$LOOP"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": false, "root_fs": "xfs", "edition": "core",
 "hostname": "dracos", "timezone": "UTC", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --target-root "$TGT" --log "$LOG" --layout-out "$LAYOUT" > /tmp/p9m4-b-apply.out
B_RC=$?
echo "M4-APPLY-B-EXIT=$B_RC"
[ "$B_RC" -ne 0 ] && FAIL=1
run_install "$PLAN" "$LAYOUT" "$LOG" > /tmp/p9m4-b-install.out
BINST_RC=$?
echo "M4-INSTALL-B-EXIT=$BINST_RC"
[ "$BINST_RC" -ne 0 ] && FAIL=1
ROOT_UUID_B=$(sudo blkid "${LOOP}p2" -s UUID -o value)
stage_kernel "$TGT" "$ROOT_UUID_B"
STAGE_RC=$?
echo "M4-STAGE-B-EXIT=$STAGE_RC"
[ "$STAGE_RC" -ne 0 ] && FAIL=1
run_bootloader "$PLAN" "$LAYOUT" "$LOG" > /tmp/p9m4-b-boot.out
BBOOT_RC=$?
echo "M4-BOOTLOADER-B-EXIT=$BBOOT_RC"
[ "$BBOOT_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m4-b-boot.out
grep -q "BOOTLOADER bios" /tmp/p9m4-b-boot.out || { echo "M4-BOOTLOADER-B-MODE-FAIL"; FAIL=1; }
grep -q "ENTRIES 1" /tmp/p9m4-b-boot.out || { echo "M4-BOOTLOADER-B-ENTRIES-FAIL"; FAIL=1; }
CFG_B="$TGT/boot/grub/grub.cfg"
[ -f "$TGT/boot/grub/i386-pc/core.img" ] || { echo "M4-BIOS-COREIMG-FAIL: /boot/grub/i386-pc/core.img missing"; FAIL=1; }
sudo dd if="$LOOP" bs=1 count=446 2>/dev/null | python3 -c "import sys; sys.exit(0 if any(sys.stdin.buffer.read()) else 1)"
MBR_RC=$?
echo "M4-BIOS-MBR-EXIT=$MBR_RC (MBR boot code non-zero)"
[ "$MBR_RC" -ne 0 ] && FAIL=1
check_grub_cfg "$CFG_B" "$ROOT_UUID_B" "/boot/vmlinuz-6.18.65-dracos"
CFGB_RC=$?
echo "M4-CFG-B-EXIT=$CFGB_RC"
[ "$CFGB_RC" -ne 0 ] && FAIL=1
# Negative: the UEFI plan (case A) against this BIOS layout must refuse.
# (The case A plan file was removed above, so rebuild it from the loop name.)
cat > /tmp/p9m4-plan-a2.json <<EOF
{"disk": "$(basename "$LOOP")", "efi": true, "root_fs": "ext4", "edition": "core",
 "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
run_bootloader /tmp/p9m4-plan-a2.json "$LAYOUT" "$LOG" > /tmp/p9m4-b-mismatch.out 2>&1
MISM_RC=$?
grep -q "plan is UEFI but the layout is MBR" /tmp/p9m4-b-mismatch.out
MISM_GREP_RC=$?
echo "M4-MISMATCH-EXIT=$MISM_RC/$MISM_GREP_RC (expect 1/0)"
[ "$MISM_RC" -ne 1 ] || [ "$MISM_GREP_RC" -ne 0 ] && FAIL=1
rm -f /tmp/p9m4-plan-a2.json
sudo cp "$CFG_B" /tmp/p9m4-grub-b.cfg
cleanup_case "$LOOP" "$TGT" "" || FAIL=1
sync
python3 build/phase9/test-m4-boot.py --image "$IMG" --mode bios \
  --logdir /tmp/p9m4-qemu-b --root-uuid "$ROOT_UUID_B" > /tmp/p9m4-qemu-b.out 2>&1
QEMU_B_RC=$?
tail -20 /tmp/p9m4-qemu-b.out
echo "M4-QEMU-BIOS-B-EXIT=$QEMU_B_RC"
[ "$QEMU_B_RC" -ne 0 ] && FAIL=1
if [ "$QEMU_B_RC" -eq 0 ]; then rm -f "$IMG"; else echo "M4-KEEP-IMAGE-B: $IMG (BIOS QEMU boot failed, kept for triage)"; fi
rm -f "$PLAN"; sudo rm -f "$LAYOUT" /tmp/p9m4-b-*.out; sudo rm -f "$LOG"
sudo rm -rf "$TGT"

# --- Case C: UEFI LUKS, kernel staged WITHOUT an initrd ------
# The bootloader must refuse: the LUKS unlock prompt lives in the
# initramfs. No install runs here; a fake cmdline is written so the
# refusal fires at the initrd check, not at the cmdline read.
IMG=/tmp/p9m4-c.img; TGT=/tmp/p9m4-target-c; PLAN=/tmp/p9m4-plan-c.json; LOG=/tmp/p9m4-c.log; LAYOUT=/tmp/p9m4-layout-c.json; PASS=/tmp/p9m4-pass.txt
truncate -s 8G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M4-CASE-C-LOOP=$LOOP"
printf 'correct-horse-luks-pass' > "$PASS"; chmod 600 "$PASS"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": true, "root_fs": "ext4", "edition": "core", "encrypted": true,
 "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --passphrase-file "$PASS" --target-root "$TGT" --log "$LOG" --layout-out "$LAYOUT" > /tmp/p9m4-c-apply.out
C_RC=$?
echo "M4-APPLY-C-EXIT=$C_RC"
[ "$C_RC" -ne 0 ] && FAIL=1
sudo mkdir -p "$TGT/etc/dracos"
printf 'root=/dev/mapper/dracos-root dracos.root=UUID=FAKE ro' | sudo tee "$TGT/etc/dracos/cmdline" >/dev/null
sudo mkdir -p "$TGT/boot"
sudo cp "$KERNEL_IMG" "$TGT/boot/vmlinuz-6.18.65-dracos"
run_bootloader "$PLAN" "$LAYOUT" "$LOG" > /tmp/p9m4-c-boot.out 2>&1
CBOOT_RC=$?
grep -q "encrypted root needs an initrd" /tmp/p9m4-c-boot.out
CBOOT_GREP_RC=$?
echo "M4-LUKS-NOINITRD-EXIT=$CBOOT_RC/$CBOOT_GREP_RC (expect 1/0)"
[ "$CBOOT_RC" -ne 1 ] || [ "$CBOOT_GREP_RC" -ne 0 ] && FAIL=1
cleanup_case "$LOOP" "$TGT" "dracos-root" || FAIL=1
rm -f "$IMG" "$PLAN"; sudo rm -f "$LAYOUT" "$PASS" /tmp/p9m4-c-*.out; sudo rm -f "$LOG"
sudo rm -rf "$TGT"

# --- leftovers -------------------------------------------------
sudo rm -rf /tmp/p9m4-check
if mount | grep -q "/tmp/p9m4-"; then echo "M4-LEFTOVER-MOUNT-FAIL:"; mount | grep "/tmp/p9m4-"; FAIL=1; else echo "M4-LEFTOVER-MOUNT-OK"; fi
if sudo losetup -a | grep -q "p9m4-"; then echo "M4-LEFTOVER-LOOP-FAIL:"; sudo losetup -a | grep "p9m4-"; FAIL=1; else echo "M4-LEFTOVER-LOOP-OK"; fi
# WireGuard must be untouched: the verify never leaves ~/dracos.
ss -uln 2>/dev/null | grep -qE ":(51820|51821) " && echo "M4-WIREGUARD-OK (UDP 51820/51821 listening)" || echo "M4-WIREGUARD-CHECK: UDP 51820/51821 not seen (report, not fail)"

echo "M4-VERIFY-EXIT=$FAIL"
exit $FAIL
