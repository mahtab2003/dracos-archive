#!/bin/bash
# Phase 9 M3 verification on the VPS (run in screen dracos-p9m3-verify).
# fmt -> dracinstall lib (release) -> dracinstall fuzz (5 tests:
# os-release/log/fstab/plan-json/layout-json) -> dracinit lib
# (release) -> dracinit fuzz_cmdline -> clippy (report only;
# cargo-clippy is not installed on the VPS) -> workspace check
# -> release build (dracinstall, dracpkg, dracinit) -> probe
# regression (M1) -> sysroot build + verify (build-sysroot.sh)
# -> sysroot smoke: dracinstall install --help + dracinit --help
# under the sysroot loader -> signed test repo (real Core +
# drac-tui packages from the sysroot binaries, drac-core +
# drac-tui groups) -> loop-image install e2e (sudo):
#   A UEFI ext4 TUI + root password (dry-run install first),
#   B UEFI LUKS btrfs TUI (root locked),
#   C BIOS xfs Core (root locked).
# Log: build/phase9/m3-verify.log
#
# EXIT REPORTING: this script MUST exit non-zero when any step
# fails. Every step's real exit is captured and OR-ed into FAIL —
# never the always-0 bare echo shape.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/dracos
FAIL=0
echo "M3-VERIFY-START $(date -u +%FT%TZ)"
cargo fmt --all --check
FMT_RC=$?
echo "FMT-EXIT=$FMT_RC"
[ "$FMT_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --lib 2>&1 | grep -E "test result"
ILIB_RC=${PIPESTATUS[0]}
echo "M3-DRACINSTALL-LIB-EXIT=$ILIB_RC"
[ "$ILIB_RC" -ne 0 ] && FAIL=1
cargo test -p dracinstall --release --test fuzz_parsers 2>&1 | grep -E "test result"
IFUZZ_RC=${PIPESTATUS[0]}
echo "M3-DRACINSTALL-FUZZ-EXIT=$IFUZZ_RC"
[ "$IFUZZ_RC" -ne 0 ] && FAIL=1
cargo test -p dracinit --release --lib 2>&1 | grep -E "test result"
DLIB_RC=${PIPESTATUS[0]}
echo "M3-DRACINIT-LIB-EXIT=$DLIB_RC"
[ "$DLIB_RC" -ne 0 ] && FAIL=1
cargo test -p dracinit --release --test fuzz_cmdline 2>&1 | grep -E "test result"
DFUZZ_RC=${PIPESTATUS[0]}
echo "M3-DRACINIT-FUZZ-EXIT=$DFUZZ_RC"
[ "$DFUZZ_RC" -ne 0 ] && FAIL=1
if cargo clippy --version >/dev/null 2>&1; then
  cargo clippy -p dracinstall -p dracinit --all-targets 2>&1 | tail -3
  CLIPPY_RC=${PIPESTATUS[0]}
  echo "M3-CLIPPY-EXIT=$CLIPPY_RC (report only; dracaccount failure is pre-existing debt)"
else
  echo "M3-CLIPPY-SKIPPED (cargo-clippy is not installed on the VPS toolchain; local run is the arbiter)"
fi
cargo check --workspace 2>&1 | tail -2
WS_RC=${PIPESTATUS[0]}
echo "WORKSPACE-CHECK-EXIT=$WS_RC"
[ "$WS_RC" -ne 0 ] && FAIL=1
cargo build -p dracinstall -p dracpkg -p dracinit --release 2>&1 | tail -2
BUILD_RC=${PIPESTATUS[0]}
echo "M3-BUILD-EXIT=$BUILD_RC"
[ "$BUILD_RC" -ne 0 ] && FAIL=1
# M1 regression: probe still lists the real disks.
./target/release/dracinstall probe > /tmp/p9m3-probe.out
PROBE_RC=$?
head -3 /tmp/p9m3-probe.out
echo "M3-CLI-PROBE-EXIT=$PROBE_RC"
[ "$PROBE_RC" -ne 0 ] && FAIL=1
grep -q "^sda — " /tmp/p9m3-probe.out
SDA_RC=$?
echo "M3-CLI-PROBE-SDA-EXIT=$SDA_RC"
[ "$SDA_RC" -ne 0 ] && FAIL=1
rm -f /tmp/p9m3-probe.out

# --- sysroot build + verify (the long step) ---
./build/phase3/build-sysroot.sh build > /tmp/p9m3-sysroot-build.out 2>&1
SYSBUILD_RC=$?
tail -3 /tmp/p9m3-sysroot-build.out
echo "M3-SYSROOT-BUILD-EXIT=$SYSBUILD_RC"
[ "$SYSBUILD_RC" -ne 0 ] && FAIL=1
./build/phase3/build-sysroot.sh verify > /tmp/p9m3-sysroot-verify.out 2>&1
SYSVER_RC=$?
tail -3 /tmp/p9m3-sysroot-verify.out
echo "M3-SYSROOT-VERIFY-EXIT=$SYSVER_RC"
[ "$SYSVER_RC" -ne 0 ] && FAIL=1
# Sysroot smoke for the new M3 entry points (the sysroot
# build script's own smokes are fixed at SMOKE8/9/10).
# `install` takes no --help of its own: the top-level --help
# must list it, and a bare `install` must refuse with exit 2
# (missing --layout).
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
LOADER="$SYSROOT/lib64/ld-linux-x86-64.so.2"
LIBPATH="$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib"
"$LOADER" --library-path "$LIBPATH" "$BIN/dracinstall" --help > /tmp/p9m3-smoke-install.out 2>&1
SMOKE_RC=$?
grep -q "dracinstall install" /tmp/p9m3-smoke-install.out
SMOKE_GREP_RC=$?
"$LOADER" --library-path "$LIBPATH" "$BIN/dracinstall" install > /tmp/p9m3-smoke-install2.out 2>&1
SMOKE2_RC=$?
grep -q "layout FILE is required" /tmp/p9m3-smoke-install2.out
SMOKE2_GREP_RC=$?
echo "M3-SMOKE-INSTALL-HELP-EXIT=$SMOKE_RC/$SMOKE_GREP_RC/$SMOKE2_RC/$SMOKE2_GREP_RC"
[ "$SMOKE_RC" -ne 0 ] || [ "$SMOKE_GREP_RC" -ne 0 ] || [ "$SMOKE2_RC" -ne 2 ] || [ "$SMOKE2_GREP_RC" -ne 0 ] && FAIL=1
"$LOADER" --library-path "$LIBPATH" "$BIN/dracinit" --help > /tmp/p9m3-smoke-init.out 2>&1
SMOKE2_RC=$?
grep -q "dracinit" /tmp/p9m3-smoke-init.out
SMOKE2_GREP_RC=$?
echo "M3-SMOKE-INIT-HELP-EXIT=$SMOKE2_RC/$SMOKE2_GREP_RC"
[ "$SMOKE2_RC" -ne 0 ] || [ "$SMOKE2_GREP_RC" -ne 0 ] && FAIL=1

# --- signed test repo: real Core + TUI packages ---------------
# The host glibc is 2.35 and cannot exec a sysroot-linked binary
# directly (Phase 3 quirk), so dracpkg runs via the sysroot loader
# and zstd via a shim in PATH — the same pattern as the Phase 8
# rootfs builder. The installer calls dracpkg through a wrapper
# script (absolute paths, sets its own PATH) so it also works
# under sudo, whose secure_path would otherwise hide the shim.
KEY=~/dracos/.keys/dracos-repo-signing.key
PUB=~/dracos/repo/dracos-repo-signing.pub
WORK=$PWD/build/phase9/test-repo-m3-build
REPO=$WORK/repo-m3
mkdir -p "$WORK/bin" "$REPO/stable/x86_64/pool"
cat > "$WORK/bin/zstd" <<EOS
#!/bin/sh
exec "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
chmod +x "$WORK/bin/zstd"
cat > "$WORK/dracpkg-sysroot" <<EOS
#!/bin/sh
# dracpkg via the sysroot loader; logs every invocation (the
# dry-run install must make NO call).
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
    echo "description = \"Phase 9 M3 test repo (real workspace-crate binary)\""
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
TUI_PKGS=""
for name in dracfm-tui dracedit dracmon-tui dracsettings-tui; do
  [ -x "$BIN/$name" ] || { echo "sysroot binary missing: $BIN/$name"; FAIL=1; continue; }
  mkpkg "$name" 0.1.0 "$BIN/$name" "usr/bin/$name" || continue
  cp "$WORK/${name}_0.1.0_x86_64.drac" "$REPO/stable/x86_64/pool/"
  TUI_PKGS="$TUI_PKGS $name"
done
# groups.toml is repo data: the REAL drac-core + drac-tui
# groups, members byte-sorted (repo-index requires strictly
# increasing members).
CORE_SORTED=$(printf '%s\n' $CORE_PKGS | sort | sed 's/^/"/;s/$/"/' | paste -sd, -)
TUI_SORTED=$(printf '%s\n' $TUI_PKGS | sort | sed 's/^/"/;s/$/"/' | paste -sd, -)
cat > "$REPO/stable/x86_64/groups.toml" <<EOF
# dracOS package groups — Phase 9 M3 test repo (real groups).
[drac-core]
packages = [$CORE_SORTED]
[drac-tui]
packages = [$TUI_SORTED]
EOF
echo "CORE: $CORE_PKGS"
echo "TUI: $TUI_PKGS"
$DRACPKG_RUN repo-index "$REPO/stable/x86_64" --key "$KEY" \
  --channel stable --generated 2026-11-27 \
  > "$WORK/repo-index.log" 2>&1 || { echo "repo-index failed:"; cat "$WORK/repo-index.log"; FAIL=1; }
grep -q "groups.*signed" "$WORK/repo-index.log" || { echo "repo-index did not sign groups.toml:"; cat "$WORK/repo-index.log"; FAIL=1; }
$DRACPKG_RUN verify-index "$REPO/stable/x86_64/index.json" --pubkey "$PUB" \
  > "$WORK/verify-index.log" 2>&1 || { echo "verify-index failed:"; cat "$WORK/verify-index.log"; FAIL=1; }
$DRACPKG_RUN verify-groups "$REPO/stable/x86_64/groups.toml" --pubkey "$PUB" \
  > "$WORK/verify-groups.log" 2>&1 || { echo "verify-groups failed:"; cat "$WORK/verify-groups.log"; FAIL=1; }
REPO_COUNT=$(python3 -c "import json;print(len(json.load(open('$REPO/stable/x86_64/index.json'))['packages']))")
echo "M3-REPO-PACKAGES=$REPO_COUNT (index signed + verified, groups signed + verified)"
[ "$REPO_COUNT" -ge 14 ] || { echo "M3-REPO-COUNT-FAIL: expected >= 14 packages, got $REPO_COUNT"; FAIL=1; }

# --- loop-image install e2e (needs sudo) ----------------------
mkdir -p /tmp/p9m3-check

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
    umount_tree "$2" || { echo "M3-CLEANUP-FAIL: mount still under $2"; rc=1; }
  fi
  [ -n "$3" ] && sudo cryptsetup close "$3" 2>/dev/null
  [ -n "$1" ] && sudo losetup -d "$1" 2>/dev/null
  return $rc
}

check_installed_target() {
  # $1=target root, $2=root partition node or mapper path,
  # $3=expected cmdline, $4=edition (core|tui), $5=root password
  # (empty = locked), $6=expected timezone
  local tgt="$1" rootdev="$2" want_cmdline="$3" edition="$4" rootpass="$5" want_tz="$6"
  local rc=0
  mount | grep -q " on $tgt " || { echo "M3-MOUNT-CHECK: $tgt is not mounted"; return 1; }
  echo "M3-CHECK: target $tgt (edition $edition)"
  # Packages: every Core package listed, TUI group per edition.
  local list_out
  list_out=$(sudo "$WORK/dracpkg-sysroot" list --root "$tgt" --state-dir "$tgt/var/lib/dracpkg" 2>&1) || { echo "M3-PKG-LIST-FAIL: $list_out"; return 1; }
  for pkg in $CORE_PKGS; do
    echo "$list_out" | grep -q "^$pkg " || { echo "M3-PKG-MISSING: $pkg not installed"; echo "$list_out"; rc=1; }
  done
  if [ "$edition" = "tui" ]; then
    for pkg in $TUI_PKGS; do
      echo "$list_out" | grep -q "^$pkg " || { echo "M3-PKG-MISSING: $pkg not installed"; rc=1; }
    done
  else
    for pkg in $TUI_PKGS; do
      echo "$list_out" | grep -q "^$pkg " && { echo "M3-PKG-UNEXPECTED: $pkg installed in a Core install"; rc=1; }
    done
  fi
  # Installed files verify against the repo hashes.
  sudo "$WORK/dracpkg-sysroot" verify-installed --root "$tgt" --state-dir "$tgt/var/lib/dracpkg" > /tmp/p9m3-verify-installed.out 2>&1 || { echo "M3-VERIFY-INSTALLED-FAIL:"; cat /tmp/p9m3-verify-installed.out; rc=1; }
  # Base config files.
  [ "$(sudo cat "$tgt/etc/hostname")" = "dracos" ] || { echo "M3-HOSTNAME-FAIL"; rc=1; }
  [ "$(sudo cat "$tgt/etc/timezone")" = "$want_tz" ] || { echo "M3-TIMEZONE-FAIL: want $want_tz"; rc=1; }
  [ "$(sudo cat "$tgt/etc/locale.conf")" = "LANG=en_GB.UTF-8" ] || { echo "M3-LOCALE-FAIL"; rc=1; }
  [ "$(sudo cat "$tgt/etc/vconsole.conf")" = "KEYMAP=us" ] || { echo "M3-KEYBOARD-FAIL"; rc=1; }
  [ "$(sudo cat "$tgt/etc/dracos/cmdline")" = "$want_cmdline" ] || { echo "M3-CMDLINE-FAIL: want [$want_cmdline] got [$(sudo cat "$tgt/etc/dracos/cmdline")]"; rc=1; }
  sudo awk -F'\t' '$2 == "/" && $1 ~ /^UUID=/ {found=1} END {exit !found}' "$tgt/etc/fstab" || { echo "M3-FSTAB-ROOT-FAIL"; rc=1; }
  sudo awk -F'\t' '$2 == "none" && $3 == "swap" {found=1} END {exit !found}' "$tgt/etc/fstab" || { echo "M3-FSTAB-SWAP-FAIL"; rc=1; }
  sudo grep -q "generated by dracinstall" "$tgt/etc/fstab" || { echo "M3-FSTAB-MARKER-FAIL"; rc=1; }
  # Accounts: drac exists with a verifying password; root is
  # locked, or verifies when a root password was set.
  sudo grep -q "^drac:x:1000:1000:" "$tgt/etc/passwd" || { echo "M3-PASSWD-DRAC-FAIL"; rc=1; }
  sudo grep -q "^root:x:0:0:" "$tgt/etc/passwd" || { echo "M3-PASSWD-ROOT-FAIL"; rc=1; }
  HASH=$(sudo grep "^drac:" "$tgt/etc/shadow" | cut -d: -f2)
  HASH="$HASH" python3 -c 'import crypt,os,sys; h=os.environ["HASH"]; sys.exit(0 if crypt.crypt("correct-horse", h) == h else 1)' || { echo "M3-SHADOW-DRAC-FAIL: user password does not verify"; rc=1; }
  ROOTHASH=$(sudo grep "^root:" "$tgt/etc/shadow" | cut -d: -f2)
  if [ -n "$rootpass" ]; then
    ROOTHASH="$ROOTHASH" ROOTPASS="$rootpass" python3 -c 'import crypt,os,sys; h=os.environ["ROOTHASH"]; sys.exit(0 if crypt.crypt(os.environ["ROOTPASS"], h) == h else 1)' || { echo "M3-SHADOW-ROOT-FAIL: root password does not verify"; rc=1; }
    case "$ROOTHASH" in '!'*) echo "M3-SHADOW-ROOT-FAIL: root is locked but a password was set"; rc=1;; esac
  else
    case "$ROOTHASH" in '!'*) ;; *) echo "M3-SHADOW-ROOT-FAIL: root is not locked"; rc=1;; esac
  fi
  # /sbin/init -> dracinit; repo pubkey present + identical;
  # home dir owned by the new user (uid 1000); install log.
  [ "$(sudo readlink "$tgt/sbin/init")" = "dracinit" ] || { echo "M3-INIT-LINK-FAIL"; rc=1; }
  sudo cmp -s "$PUB" "$tgt/usr/share/dracpkg/dracos-repo-signing.pub" || { echo "M3-PUBKEY-FAIL"; rc=1; }
  [ "$(sudo stat -c %u "$tgt/home/drac")" = "1000" ] || { echo "M3-HOME-UID-FAIL"; rc=1; }
  sudo grep -q "packages-install" "$tgt/var/log/dracinstall.log" || { echo "M3-LOG-PACKAGES-FAIL"; rc=1; }
  sudo grep -q "config-users" "$tgt/var/log/dracinstall.log" || { echo "M3-LOG-USERS-FAIL"; rc=1; }
  sudo grep -q "config-cmdline" "$tgt/var/log/dracinstall.log" || { echo "M3-LOG-CMDLINE-FAIL"; rc=1; }
  # Marker survives a remount of the root partition.
  echo "p9m3-marker-ok" | sudo tee "$tgt/INSTALL-MARKER" >/dev/null
  umount_tree "$tgt" || return 1
  sudo mount "$rootdev" /tmp/p9m3-check || return 1
  grep -q "p9m3-marker-ok" /tmp/p9m3-check/INSTALL-MARKER || { echo "M3-MARKER-CHECK: marker did not survive remount"; sudo umount /tmp/p9m3-check; return 1; }
  sudo umount /tmp/p9m3-check || return 1
  return $rc
}

run_install() {
  # $1=plan, $2=layout, $3=log, $4...=extra dracinstall args
  local plan="$1" layout="$2" log="$3"; shift 3
  sudo ./target/release/dracinstall install --plan "$plan" --layout "$layout" \
    --repo "file://$REPO" --pubkey "$PUB" --dracpkg-bin "$WORK/dracpkg-sysroot" \
    --log "$log" "$@"
}

# --- Case A: UEFI, ext4, TUI edition, root password set ------
IMG=/tmp/p9m3-a.img; TGT=/tmp/p9m3-target-a; PLAN=/tmp/p9m3-plan-a.json; LOG=/tmp/p9m3-a.log; LAYOUT=/tmp/p9m3-layout-a.json; ROOTPASS=/tmp/p9m3-rootpass.txt
truncate -s 6G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M3-CASE-A-LOOP=$LOOP"
printf 'root-secret-1' > "$ROOTPASS"; chmod 600 "$ROOTPASS"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": true, "root_fs": "ext4", "edition": "tui",
 "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse",
 "root_password_set": true}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --target-root "$TGT" --log "$LOG" --layout-out "$LAYOUT" > /tmp/p9m3-a-apply.out
A_RC=$?
echo "M3-APPLY-A-EXIT=$A_RC"
[ "$A_RC" -ne 0 ] && FAIL=1
[ -f "$LAYOUT" ] || { echo "M3-LAYOUT-A-FAIL: no layout file"; FAIL=1; }
# Dry-run install first: must exit 0, call dracpkg zero times,
# and write no config file.
sudo sh -c ": > $WORK/dracpkg-calls.log"
sudo ./target/release/dracinstall install --plan "$PLAN" --layout "$LAYOUT" \
  --repo "file://$REPO" --pubkey "$PUB" --dracpkg-bin "$WORK/dracpkg-sysroot" \
  --log "$LOG" --root-password-file "$ROOTPASS" --dry-run > /tmp/p9m3-a-dry.out
DRY_RC=$?
echo "M3-DRYRUN-INSTALL-A-EXIT=$DRY_RC"
[ "$DRY_RC" -ne 0 ] && FAIL=1
grep -q "DRY-RUN" /tmp/p9m3-a-dry.out || { echo "M3-DRYRUN-OUTPUT-FAIL"; FAIL=1; }
if [ -s "$WORK/dracpkg-calls.log" ]; then echo "M3-DRYRUN-CALLS-FAIL: dry-run called dracpkg:"; cat "$WORK/dracpkg-calls.log"; FAIL=1; else echo "M3-DRYRUN-CALLS-OK (no dracpkg call)"; fi
[ -e "$TGT/etc/hostname" ] && { echo "M3-DRYRUN-WRITE-FAIL: dry-run wrote /etc/hostname"; FAIL=1; }
sudo sh -c ": > $WORK/dracpkg-calls.log"
run_install "$PLAN" "$LAYOUT" "$LOG" --root-password-file "$ROOTPASS" > /tmp/p9m3-a-install.out
AINST_RC=$?
echo "M3-INSTALL-A-EXIT=$AINST_RC"
[ "$AINST_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m3-a-install.out
grep -q "update" "$WORK/dracpkg-calls.log" || { echo "M3-CALLS-A-UPDATE-FAIL"; FAIL=1; }
grep -q "group install drac-core" "$WORK/dracpkg-calls.log" || { echo "M3-CALLS-A-CORE-FAIL"; FAIL=1; }
grep -q "group install drac-tui" "$WORK/dracpkg-calls.log" || { echo "M3-CALLS-A-TUI-FAIL"; FAIL=1; }
ROOT_UUID_A=$(sudo blkid "${LOOP}p3" -s UUID -o value)
check_installed_target "$TGT" "${LOOP}p3" "root=UUID=$ROOT_UUID_A ro" "tui" "root-secret-1" "Asia/Karachi"
MARKA_RC=$?
echo "M3-CHECK-A-EXIT=$MARKA_RC"
[ "$MARKA_RC" -ne 0 ] && FAIL=1
cleanup_case "$LOOP" "$TGT" "" || FAIL=1
rm -f "$IMG" "$PLAN"; sudo rm -f "$LAYOUT" "$ROOTPASS" /tmp/p9m3-a-*.out; sudo rm -f "$LOG"
sudo rm -rf "$TGT"

# --- Case B: UEFI, LUKS btrfs, TUI edition, root locked -------
IMG=/tmp/p9m3-b.img; TGT=/tmp/p9m3-target-b; PLAN=/tmp/p9m3-plan-b.json; LOG=/tmp/p9m3-b.log; LAYOUT=/tmp/p9m3-layout-b.json; PASS=/tmp/p9m3-pass.txt
truncate -s 8G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M3-CASE-B-LOOP=$LOOP"
printf 'correct-horse-luks-pass' > "$PASS"; chmod 600 "$PASS"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": true, "root_fs": "btrfs", "edition": "tui", "encrypted": true,
 "hostname": "dracos", "timezone": "Asia/Karachi", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --passphrase-file "$PASS" --target-root "$TGT" --log "$LOG" --layout-out "$LAYOUT" > /tmp/p9m3-b-apply.out
B_RC=$?
echo "M3-APPLY-B-EXIT=$B_RC"
[ "$B_RC" -ne 0 ] && FAIL=1
sudo cryptsetup isLuks "${LOOP}p4"
LUKS_RC=$?
echo "M3-ISLUKS-B-EXIT=$LUKS_RC"
[ "$LUKS_RC" -ne 0 ] && FAIL=1
run_install "$PLAN" "$LAYOUT" "$LOG" --passphrase-file "$PASS" > /tmp/p9m3-b-install.out
BINST_RC=$?
echo "M3-INSTALL-B-EXIT=$BINST_RC"
[ "$BINST_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m3-b-install.out
LUKS_UUID_B=$(sudo blkid "${LOOP}p4" -s UUID -o value)
check_installed_target "$TGT" /dev/mapper/dracos-root "root=/dev/mapper/dracos-root dracos.root=UUID=$LUKS_UUID_B ro" "tui" "" "Asia/Karachi"
MARKB_RC=$?
echo "M3-CHECK-B-EXIT=$MARKB_RC"
[ "$MARKB_RC" -ne 0 ] && FAIL=1
cleanup_case "$LOOP" "$TGT" "dracos-root" || FAIL=1
rm -f "$IMG" "$PLAN"; sudo rm -f "$LAYOUT" "$PASS" /tmp/p9m3-b-*.out; sudo rm -f "$LOG"
sudo rm -rf "$TGT"

# --- Case C: BIOS, xfs, Core edition, root locked ------------
IMG=/tmp/p9m3-c.img; TGT=/tmp/p9m3-target-c; PLAN=/tmp/p9m3-plan-c.json; LOG=/tmp/p9m3-c.log; LAYOUT=/tmp/p9m3-layout-c.json
truncate -s 6G "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
echo "M3-CASE-C-LOOP=$LOOP"
cat > "$PLAN" <<'EOF'
{"disk": "LOOPDEV", "efi": false, "root_fs": "xfs", "edition": "core",
 "hostname": "dracos", "timezone": "UTC", "locale": "en_GB.UTF-8",
 "keyboard": "us", "username": "drac", "user_password": "correct-horse"}
EOF
sed -i "s/LOOPDEV/$(basename "$LOOP")/" "$PLAN"
sudo ./target/release/dracinstall apply-layout --plan "$PLAN" --target-root "$TGT" --log "$LOG" --layout-out "$LAYOUT" > /tmp/p9m3-c-apply.out
C_RC=$?
echo "M3-APPLY-C-EXIT=$C_RC"
[ "$C_RC" -ne 0 ] && FAIL=1
run_install "$PLAN" "$LAYOUT" "$LOG" > /tmp/p9m3-c-install.out
CINST_RC=$?
echo "M3-INSTALL-C-EXIT=$CINST_RC"
[ "$CINST_RC" -ne 0 ] && FAIL=1
cat /tmp/p9m3-c-install.out
ROOT_UUID_C=$(sudo blkid "${LOOP}p2" -s UUID -o value)
check_installed_target "$TGT" "${LOOP}p2" "root=UUID=$ROOT_UUID_C ro" "core" "" "UTC"
MARKC_RC=$?
echo "M3-CHECK-C-EXIT=$MARKC_RC"
[ "$MARKC_RC" -ne 0 ] && FAIL=1
cleanup_case "$LOOP" "$TGT" "" || FAIL=1
rm -f "$IMG" "$PLAN"; sudo rm -f "$LAYOUT" /tmp/p9m3-c-*.out; sudo rm -f "$LOG"
sudo rm -rf "$TGT"
sudo rm -rf /tmp/p9m3-check

echo "M3-VERIFY-EXIT=$FAIL"
exit $FAIL
