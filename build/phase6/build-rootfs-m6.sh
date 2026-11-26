#!/bin/bash
# dracOS Phase 6 M6 — assemble the package-management Core rootfs for QEMU
# integration testing.
#
# Base is the Phase 5 M6 rootfs staging (~/dracos/rootfs-p5m6/x86_64,
# untouched). On top of it this installs:
#   - the sysroot dracpkg at /usr/bin/dracpkg, dracdisk at
#     /usr/bin/dracdisk (sysupgrade's snapshot step shells out to it)
#     and the zstd CLI at /usr/bin/zstd (dracpkg shells out to it)
#   - the repo signing pubkey at /usr/share/dracpkg/dracos-repo-signing.pub
#     (dracpkg's default --pubkey path; install/update refuse without it)
#   - two signed test repos under /opt: dracpkg-test-repo-v2 (hello-drac
#     0.1.0 + 0.2.0, draclog 0.1.0) and dracpkg-test-repo-v3 (adds
#     hello-drac 0.3.0, a 4,000-file package whose apply takes tens of
#     seconds — the power-cut target; 1,200 files was too quick for
#     the driver poll to catch mid-apply, m6 run 2). Both are built +
#     indexed on the VPS with the real repo key (the private key never
#     leaves the VPS and never enters git); each also ships a signed
#     groups.toml (`drac-tui` = [draclog, hello-drac]) so the driver
#     can exercise `dracpkg group install/remove`. The driver switches
#     repos with --repo, so no re-signing is needed inside the guest.
#
# Shared libraries come from the sysroot via the readelf NEEDED loop,
# exactly as in Phase 4 M6 / Phase 5 M6 (libgcc_s falls back to the host
# multiarch dir, per the M4c comment — it is not part of the glibc
# sysroot). Output:
# ~/dracos/images/x86_64/initramfs-p6m6-6.18.65-dracos.cpio.gz
#
# Usage: build-rootfs-m6.sh build   (foreground, light; ~2-3 min)
set -uo pipefail
cd ~/dracos/build/phase6
SRC=~/dracos/rootfs-p5m6/x86_64
DST=~/dracos/rootfs-p6m6/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
KEY=~/dracos/.keys/dracos-repo-signing.key
PUB=~/dracos/repo/dracos-repo-signing.pub
WORK=$PWD/test-repo-build
LOG=$PWD/rootfs-p6m6-x86_64.log

build() {
  [ -d "$SRC" ] || { echo "p5m6 rootfs missing ($SRC)"; exit 1; }
  [ -x "$BIN/dracpkg" ] || { echo "sysroot dracpkg missing ($BIN/dracpkg — run build-sysroot.sh build)"; exit 1; }
  [ -x "$BIN/dracdisk" ] || { echo "sysroot dracdisk missing ($BIN/dracdisk — run build-sysroot.sh build)"; exit 1; }
  [ -x "$BIN/draclog" ] || { echo "sysroot draclog missing ($BIN/draclog — run build-sysroot.sh build)"; exit 1; }
  [ -x "$SYSROOT/usr/bin/zstd" ] || { echo "sysroot zstd missing ($SYSROOT/usr/bin/zstd — run build-zstd-cli.sh)"; exit 1; }
  [ -f "$KEY" ] || { echo "repo key missing ($KEY)"; exit 1; }
  [ -f "$PUB" ] || { echo "repo pubkey missing ($PUB)"; exit 1; }
  which cpio gzip python3 readelf >/dev/null 2>&1 || { echo "cpio/gzip/python3/readelf missing"; exit 1; }

  echo "=== rootfs-p6m6 build started $(date -u +%FT%TZ) ===" | tee "$LOG"

  # Fresh staging copy (dracOS artefact; the p5m6 rootfs is untouched).
  # rm runs under sudo: a previous run leaves 0700 root-owned dirs
  # (.ssh, /etc/dropbear) that an unprivileged rm cannot remove
  # (found 2026-11-26 in the p5m6 build).
  sudo -n rm -rf "$DST"
  mkdir -p "$(dirname "$DST")"
  # Copy under sudo: the p5m6 staging contains 0700 root-owned dirs
  # (/root/.ssh, /etc/dropbear — dropbear requires them) that an
  # unprivileged cp -a cannot read, so a plain copy dies with
  # "Permission denied" (found 2026-11-26, first p6m6 run). cp -a
  # preserves ownership, so ubuntu-owned dirs stay writable by the
  # build user; the pack step already runs under sudo for the same
  # reason (p5m6 build).
  sudo -n cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from p5m6 rootfs: $(sudo -n find "$DST" | wc -l) entries" | tee -a "$LOG"

  # Guard for the cp-dereference bug (found 2026-11-25 in Phase 4):
  # plain `cp -a` FOLLOWS a destination symlink and overwrites the
  # target file. Record busybox's size now and verify it after.
  BUSYBOX_SIZE=$(stat -c %s "$DST/bin/busybox")

  # New binaries (--remove-destination: the target paths may be
  # busybox symlinks in the base image; the symlink itself must be
  # replaced, not the file it points at).
  cp --remove-destination "$BIN/dracpkg" "$DST/usr/bin/dracpkg"
  cp --remove-destination "$BIN/dracdisk" "$DST/usr/bin/dracdisk"
  cp --remove-destination "$SYSROOT/usr/bin/zstd" "$DST/usr/bin/zstd"
  echo "dracpkg: $(stat -c %s "$DST/usr/bin/dracpkg") bytes" | tee -a "$LOG"
  echo "dracdisk: $(stat -c %s "$DST/usr/bin/dracdisk") bytes" | tee -a "$LOG"
  echo "zstd: $(stat -c %s "$DST/usr/bin/zstd") bytes" | tee -a "$LOG"
  [ "$(stat -c %s "$DST/bin/busybox")" = "$BUSYBOX_SIZE" ] || { echo "BUSYBOX CORRUPTED by binary copy (size changed)"; exit 1; }
  echo "busybox intact: $BUSYBOX_SIZE bytes" | tee -a "$LOG"

  # Repo signing pubkey at dracpkg's default path.
  mkdir -p "$DST/usr/share/dracpkg"
  cp "$PUB" "$DST/usr/share/dracpkg/dracos-repo-signing.pub"
  cmp "$PUB" "$DST/usr/share/dracpkg/dracos-repo-signing.pub" || { echo "pubkey copy mismatch"; exit 1; }
  echo "pubkey installed: /usr/share/dracpkg/dracos-repo-signing.pub" | tee -a "$LOG"

  # --- Test repos (built on the VPS with the real repo key) --------------
  # The host glibc is 2.35 and cannot exec a sysroot-linked binary
  # directly (Phase 3 quirk), so dracpkg runs via the sysroot loader
  # and zstd via a shim in PATH — the same pattern as the M6 step-1
  # sysroot smoke. This exercises the exact binary that ships in
  # the image (not the debug build).
  LOADER="$SYSROOT/lib64/ld-linux-x86-64.so.2"
  LIBPATH="$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib"
  rm -rf "$WORK"
  mkdir -p "$WORK/bin" "$WORK/repo-v2/stable/x86_64/pool" "$WORK/repo-v3/stable/x86_64/pool"
  cat > "$WORK/bin/zstd" <<EOS
#!/bin/sh
exec "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
  chmod +x "$WORK/bin/zstd"
  DRACPKG_RUN="env PATH=$WORK/bin:$SYSROOT/usr/bin:$PATH $LOADER --library-path $LIBPATH $BIN/dracpkg"

  mkpkg() { # mkpkg <name> <version> <big: 0|1>
    local name="$1" ver="$2" big="$3"
    local dir="$WORK/src-$name-$ver"
    rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
    {
      echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
      echo "description = \"Phase 6 M6 QEMU fixture\""
      echo "license = \"GPL-3.0-or-later\""
    } > "$dir/manifest.toml"
    printf '%s %s\n' "$name" "$ver" > "$dir/usr/bin/$name"
    printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
    if [ "$big" = "1" ]; then
      python3 - "$dir/usr/share/$name/data" <<'PYEOF'
import os, sys
d = sys.argv[1]
os.makedirs(d, exist_ok=True)
for i in range(1, 4001):
    with open(os.path.join(d, "file-%04d" % i), "w") as f:
        f.write(("hello-drac 0.3.0 data file %04d\n" % i) * 300)
PYEOF
    fi
    $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
      -o "$WORK/${name}_${ver}_x86_64.drac" \
      > "$WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$WORK/build-$name-$ver.log"; exit 1; }
    echo "built $name $ver: $(stat -c %s "$WORK/${name}_${ver}_x86_64.drac") bytes" | tee -a "$LOG"
    rm -rf "$dir"
  }
  mkpkg_bin() { # mkpkg_bin <name> <version> <binary> — a real package
    # built from a workspace crate (the sysroot binary), not a text
    # fixture: the payload is the compiled binary itself.
    local name="$1" ver="$2" bin="$3"
    local dir="$WORK/src-$name-$ver"
    rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
    {
      echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
      echo "description = \"Phase 6 M6 QEMU fixture (real workspace-crate binary)\""
      echo "license = \"GPL-3.0-or-later\""
    } > "$dir/manifest.toml"
    cp "$bin" "$dir/usr/bin/$name"
    chmod 755 "$dir/usr/bin/$name"
    printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
    $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
      -o "$WORK/${name}_${ver}_x86_64.drac" \
      > "$WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$WORK/build-$name-$ver.log"; exit 1; }
    echo "built $name $ver: $(stat -c %s "$WORK/${name}_${ver}_x86_64.drac") bytes (real binary: $(stat -c %s "$bin") bytes)" | tee -a "$LOG"
    rm -rf "$dir"
  }
  mkpkg hello-drac 0.1.0 0
  mkpkg hello-drac 0.2.0 0
  mkpkg hello-drac 0.3.0 1
  mkpkg_bin draclog 0.1.0 "$BIN/draclog"
  cp "$WORK/hello-drac_0.1.0_x86_64.drac" "$WORK/hello-drac_0.2.0_x86_64.drac" \
    "$WORK/draclog_0.1.0_x86_64.drac" "$WORK/repo-v2/stable/x86_64/pool/"
  cp "$WORK/hello-drac_0.1.0_x86_64.drac" "$WORK/hello-drac_0.2.0_x86_64.drac" \
    "$WORK/hello-drac_0.3.0_x86_64.drac" "$WORK/draclog_0.1.0_x86_64.drac" \
    "$WORK/repo-v3/stable/x86_64/pool/"
  for v in v2 v3; do
    # groups.toml is repo data: the same test group in both repos
    # (drac-tui = [draclog, hello-drac]); repo-index signs it and
    # refuses a member that is not in the index.
    cat > "$WORK/repo-$v/stable/x86_64/groups.toml" <<'EOF'
# dracOS package groups — Phase 6 M6 test fixture.
[drac-tui]
packages = ["draclog", "hello-drac"]
EOF
    $DRACPKG_RUN repo-index "$WORK/repo-$v/stable/x86_64" --key "$KEY" \
      --channel stable --generated 2026-11-26 \
      > "$WORK/repo-index-$v.log" 2>&1 || { echo "repo-index failed for $v:"; cat "$WORK/repo-index-$v.log"; exit 1; }
    grep -q "groups.*signed" "$WORK/repo-index-$v.log" || { echo "repo-index did not sign groups.toml for $v:"; cat "$WORK/repo-index-$v.log"; exit 1; }
    $DRACPKG_RUN verify-index "$WORK/repo-$v/stable/x86_64/index.json" --pubkey "$PUB" \
      > "$WORK/verify-index-$v.log" 2>&1 || { echo "verify-index failed for $v:"; cat "$WORK/verify-index-$v.log"; exit 1; }
    $DRACPKG_RUN verify-groups "$WORK/repo-$v/stable/x86_64/groups.toml" --pubkey "$PUB" \
      > "$WORK/verify-groups-$v.log" 2>&1 || { echo "verify-groups failed for $v:"; cat "$WORK/verify-groups-$v.log"; exit 1; }
    echo "repo-$v index signed + verified: $(python3 -c "import json;print(len(json.load(open('$WORK/repo-$v/stable/x86_64/index.json'))['packages']))") packages, groups.toml signed + verified" | tee -a "$LOG"
  done

  mkdir -p "$DST/opt"
  cp -a "$WORK/repo-v2" "$DST/opt/dracpkg-test-repo-v2"
  cp -a "$WORK/repo-v3" "$DST/opt/dracpkg-test-repo-v3"
  echo "test repos installed: /opt/dracpkg-test-repo-v2 (0.1.0+0.2.0+draclog), /opt/dracpkg-test-repo-v3 (+0.3.0, 4000 files), both with signed groups.toml (drac-tui)" | tee -a "$LOG"

  # --- M7 adversarial staging (Phase 6 M7 gate) ---------------------------
  # repo-v4: conflicting-dependency fixtures (libbar pins libfoo
  # < 2.0.0, appconf needs libfoo >= 2.0.0, ghostdep needs a package
  # that does not exist) + the unsigned package in its pool (it
  # indexes fine — signatures are checked at install/download time,
  # not at index time). /opt/dracpkg-bad holds the four crafted
  # adversarial packages (corrupt / unsigned / traversal / setuid)
  # for local-file install refusals. repo-v4-tampered is a copy of
  # repo-v4 with one byte flipped in index.json (signature
  # untouched) for the tampered-index refusal.
  mkdir -p "$WORK/repo-v4/stable/x86_64/pool" "$WORK/bad"
  mkpkg_dep() { # mkpkg_dep <name> <version> [depends...] -> repo-v4 pool
    local name="$1" ver="$2"; shift 2
    local dir="$WORK/src-$name-$ver"
    rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
    {
      echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
      echo "description = \"Phase 6 M7 QEMU fixture\""
      echo "license = \"GPL-3.0-or-later\""
      if [ "$#" -gt 0 ]; then
        printf 'depends = ['
        local first=1
        for d in "$@"; do [ $first -eq 1 ] && first=0 || printf ', '; printf '"%s"' "$d"; done
        printf ']\n'
      fi
    } > "$dir/manifest.toml"
    printf '%s %s\n' "$name" "$ver" > "$dir/usr/bin/$name"
    printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
    $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
      -o "$WORK/repo-v4/stable/x86_64/pool/${name}_${ver}_x86_64.drac" \
      > "$WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$WORK/build-$name-$ver.log"; exit 1; }
    rm -rf "$dir"
  }
  mkpkg_dep libfoo 1.0.0
  mkpkg_dep libfoo 2.0.0
  mkpkg_dep libbar 1.0.0 "libfoo (< 2.0.0)"
  mkpkg_dep appconf 1.0.0 "libfoo (>= 2.0.0)"
  mkpkg_dep ghostdep 1.0.0 "ghost (>= 1.0.0)"
  python3 "$PWD/mk-bad-pkgs.py" --key "$KEY" --out "$WORK/bad" \
    > "$WORK/mk-bad-pkgs.log" 2>&1 || { echo "mk-bad-pkgs.py failed:"; cat "$WORK/mk-bad-pkgs.log"; exit 1; }
  cat "$WORK/mk-bad-pkgs.log" | tee -a "$LOG"
  # hello-drac 0.4.0: 12,000 files — the M7 power-cut target. The
  # 4,000-file 0.3.0 stages too fast to catch reliably; staging
  # 12,000 files (write + digest read-back) keeps the driver poll
  # inside the window. It lives in repo-v4 only, so the M6
  # sysupgrade assertions (0.2.0 -> 0.3.0 in repo-v3) are unaffected.
  BIG4_DIR="$WORK/src-hello-drac-0.4.0"
  rm -rf "$BIG4_DIR"; mkdir -p "$BIG4_DIR/usr/bin" "$BIG4_DIR/usr/share/doc/hello-drac" "$BIG4_DIR/usr/share/hello-drac"
  {
    echo 'name = "hello-drac"'; echo 'version = "0.4.0"'; echo 'arch = "x86_64"'
    echo 'description = "Phase 6 M7 QEMU fixture (12000 files, power-cut target)"'
    echo 'license = "GPL-3.0-or-later"'
  } > "$BIG4_DIR/manifest.toml"
  printf 'hello-drac 0.4.0\n' > "$BIG4_DIR/usr/bin/hello-drac"
  printf 'readme hello-drac 0.4.0\n' > "$BIG4_DIR/usr/share/doc/hello-drac/readme.txt"
  python3 - "$BIG4_DIR/usr/share/hello-drac" <<'PYEOF'
import os, sys
d = sys.argv[1]
os.makedirs(d, exist_ok=True)
for i in range(1, 12001):
    with open(os.path.join(d, "file-%05d" % i), "w") as f:
        f.write(("hello-drac 0.4.0 data file %05d\n" % i) * 300)
PYEOF
  $DRACPKG_RUN build "$BIG4_DIR" --key "$KEY" --level 3 \
    -o "$WORK/repo-v4/stable/x86_64/pool/hello-drac_0.4.0_x86_64.drac" \
    > "$WORK/build-hello-drac-0.4.0.log" 2>&1 || { echo "dracpkg build failed for hello-drac 0.4.0:"; cat "$WORK/build-hello-drac-0.4.0.log"; exit 1; }
  echo "built hello-drac 0.4.0: $(stat -c %s "$WORK/repo-v4/stable/x86_64/pool/hello-drac_0.4.0_x86_64.drac") bytes (12000 files)" | tee -a "$LOG"
  rm -rf "$BIG4_DIR"
  cp "$WORK/bad/bad-unsigned_1.0.0_x86_64.drac" "$WORK/repo-v4/stable/x86_64/pool/"
  $DRACPKG_RUN repo-index "$WORK/repo-v4/stable/x86_64" --key "$KEY" \
    --channel stable --generated 2026-11-26 \
    > "$WORK/repo-index-v4.log" 2>&1 || { echo "repo-index failed for v4:"; cat "$WORK/repo-index-v4.log"; exit 1; }
  $DRACPKG_RUN verify-index "$WORK/repo-v4/stable/x86_64/index.json" --pubkey "$PUB" \
    > "$WORK/verify-index-v4.log" 2>&1 || { echo "verify-index failed for v4:"; cat "$WORK/verify-index-v4.log"; exit 1; }
  echo "repo-v4 index signed + verified: $(python3 -c "import json;print(len(json.load(open('$WORK/repo-v4/stable/x86_64/index.json'))['packages']))") packages (libfoo 1.0.0/2.0.0, libbar, appconf, ghostdep, bad-unsigned, hello-drac 0.4.0)" | tee -a "$LOG"
  cp -a "$WORK/repo-v4" "$WORK/repo-v4-tampered"
  python3 - "$WORK/repo-v4-tampered/stable/x86_64/index.json" <<'PYEOF'
import sys
p = sys.argv[1]
b = bytearray(open(p, "rb").read())
b[100] ^= 0x01
open(p, "wb").write(bytes(b))
PYEOF
  mkdir -p "$DST/opt/dracpkg-bad"
  cp -a "$WORK/repo-v4" "$DST/opt/dracpkg-test-repo-v4"
  cp -a "$WORK/repo-v4-tampered" "$DST/opt/dracpkg-test-repo-v4-tampered"
  cp "$WORK/bad/"*.drac "$DST/opt/dracpkg-bad/"
  echo "M7 adversarial staging: /opt/dracpkg-test-repo-v4 (conflicts + bad-unsigned), /opt/dracpkg-test-repo-v4-tampered (flipped index), /opt/dracpkg-bad (corrupt/unsigned/traversal/setuid)" | tee -a "$LOG"

  # Runtime libs: every NEEDED entry of every new binary must be
  # present in /lib64, copied from the sysroot — same fixed-point
  # loop as Phase 4 M6 / Phase 5 M6. libgcc_s is not part of the
  # glibc sysroot, so fall back to the host multiarch dir (M4c).
  copy_lib() { # $1 = soname; searches sysroot dirs, then host multiarch
    local soname="$1" src=""
    for d in "$SYSROOT/lib64" "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib"; do
      [ -e "$d/$soname" ] && { src="$d/$soname"; break; }
    done
    [ -n "$src" ] || { [ -e "/usr/lib/x86_64-linux-gnu/$soname" ] && src="/usr/lib/x86_64-linux-gnu/$soname"; }
    [ -n "$src" ] || { echo "MISSING runtime lib: $soname"; exit 1; }
    cp -L "$src" "$DST/lib64/"
    echo "  lib $soname <- $src" >> "$LOG"
  }
  copy_needed_of() { # $1 = file; copies each missing NEEDED lib; prints 1 if any copied
    local f="$1" added=0
    for lib in $(readelf -d "$f" 2>/dev/null | awk '/NEEDED/ {gsub(/[][]/, "", $5); print $5}'); do
      [ "$lib" = "ld-linux-x86-64.so.2" ] && continue
      if [ ! -e "$DST/lib64/$lib" ]; then
        copy_lib "$lib"
        added=1
      fi
    done
    echo "$added"
  }
  for b in /usr/bin/dracpkg /usr/bin/dracdisk /usr/bin/zstd; do
    copy_needed_of "$DST$b" >/dev/null
  done
  # The packaged draclog binary runs from the installed root in the
  # guest, so its NEEDED libs must be in the base image's /lib64 too
  # (it is not itself in the image, so the loop above never sees it).
  copy_needed_of "$BIN/draclog" >/dev/null
  while true; do
    added_any=0
    for libfile in "$DST/lib64/"*.so*; do
      [ -f "$libfile" ] || continue
      if [ "$(copy_needed_of "$libfile")" = "1" ]; then
        added_any=1
      fi
    done
    [ "$added_any" = "0" ] && break
  done
  echo "runtime libs in /lib64: $(ls "$DST/lib64" | tr '\n' ' ')" | tee -a "$LOG"

  # Sanity: every new binary resolves under the sysroot loader with NO
  # --library-path, in exactly the guest's conditions (chroot).
  for b in dracpkg dracdisk zstd; do
    sudo -n chroot "$DST" /lib64/ld-linux-x86-64.so.2 --list "/usr/bin/$b" >/dev/null 2>"$LOG.ldd" || { echo "chroot loader check failed for $b:"; cat "$LOG.ldd"; exit 1; }
  done
  echo "chroot loader check: dracpkg + dracdisk + zstd resolve with no --library-path" | tee -a "$LOG"

  # Functional smoke (chroot). dracpkg shells out to `zstd` and Rust's
  # posix_spawn needs /proc/self/exe + /dev/null, so bind-mount /proc
  # and /dev for these checks only, then unmount — the mounts must not
  # leak into the packed image's staging tree (p5m6 lesson).
  sudo -n mount --bind /proc "$DST/proc" || { echo "bind /proc failed"; exit 1; }
  sudo -n mount --bind /dev "$DST/dev" || { sudo -n umount "$DST/proc"; echo "bind /dev failed"; exit 1; }
  SMOKE_RC=0
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/zstd --version >"$LOG.zstd" 2>&1 || SMOKE_RC=1
  grep -q "1.5.7" "$LOG.zstd" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg info /opt/dracpkg-test-repo-v2/stable/x86_64/pool/hello-drac_0.2.0_x86_64.drac \
    >"$LOG.info" 2>&1 || SMOKE_RC=1
  grep -q "hello-drac" "$LOG.info" || SMOKE_RC=1
  grep -q "0.2.0" "$LOG.info" || SMOKE_RC=1
  grep -q "zstd" "$LOG.info" || SMOKE_RC=1
  # The repo path end to end: update + search against the file://
  # repo in the image, verifying the index signature with the
  # installed default pubkey. State goes to a scratch dir that is
  # removed before packing, so no smoke residue ships.
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg update --repo file:///opt/dracpkg-test-repo-v2 \
    --state-dir /tmp/p6m6-smoke-state >"$LOG.update" 2>&1 || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg search hello-drac --state-dir /tmp/p6m6-smoke-state \
    >"$LOG.search" 2>&1 || SMOKE_RC=1
  grep -q "hello-drac" "$LOG.search" || SMOKE_RC=1
  # The update above also fetched the signed groups.toml; group list
  # must show the test group from the cached groups file.
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg group list --state-dir /tmp/p6m6-smoke-state \
    >"$LOG.group" 2>&1 || SMOKE_RC=1
  grep -q "drac-tui: draclog, hello-drac" "$LOG.group" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracdisk >"$LOG.dracdisk" 2>&1
  grep -q "dracdisk 0.1.0" "$LOG.dracdisk" || SMOKE_RC=1
  sudo -n rm -rf "$DST/tmp/p6m6-smoke-state"
  sudo -n umount "$DST/proc" "$DST/dev" || { echo "WARNING: could not unmount chroot /proc + /dev" | tee -a "$LOG"; SMOKE_RC=1; }
  [ "$SMOKE_RC" = "0" ] || { echo "chroot dracpkg/zstd/dracdisk smoke failed:"; cat "$LOG.zstd" "$LOG.info" "$LOG.update" "$LOG.search" "$LOG.group" "$LOG.dracdisk"; exit 1; }
  echo "chroot smoke: zstd 1.5.7 + dracpkg info (hello-drac 0.2.0, zstd) + update/search (file:// repo, default pubkey) + group list (drac-tui) + dracdisk banner all run" | tee -a "$LOG"

  # Pack the initramfs. find|cpio runs under sudo: the .ssh and
  # /etc/dropbear dirs are 0700 root-owned (dropbear requires it),
  # so an unprivileged find cannot descend into them (found
  # 2026-11-26 in the p5m6 build). gzip runs as the user, so the
  # output file stays user-owned.
  mkdir -p "$OUT"
  echo "rootfs-p6m6 entries: $(sudo -n find "$DST" | wc -l), size: $(sudo -n du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( sudo -n sh -c "cd \"$DST\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-p6m6-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  # The packed archive is the truth: assert the new pieces made it in.
  # NOTE: GNU cpio strips a leading `./` when listing (`cpio -t`
  # shows `usr/bin/dracpkg`, not `./usr/bin/dracpkg`), so match the
  # exact listed name with -F -x (found 2026-11-26: the first p6m6
  # run failed this assertion with `^./$entry$` even though every
  # entry was present). Count with grep -c, NOT grep -q: -q exits on
  # the first match, cpio then dies on SIGPIPE (141), and `set -o
  # pipefail` reports the pipeline as failed even though the entry
  # is present — the same SIGPIPE-under-pipefail trap the p5m6
  # script's `strings | grep -q` comment warns about (found
  # 2026-11-26, second p6m6 run: pipeline-exit=141, cpio-exit=0).
  for entry in usr/bin/dracpkg usr/bin/dracdisk usr/bin/zstd \
      usr/share/dracpkg/dracos-repo-signing.pub \
      opt/dracpkg-test-repo-v2/stable/x86_64/index.json \
      opt/dracpkg-test-repo-v3/stable/x86_64/index.json \
      opt/dracpkg-test-repo-v2/stable/x86_64/groups.toml \
      opt/dracpkg-test-repo-v2/stable/x86_64/groups.toml.sig \
      opt/dracpkg-test-repo-v3/stable/x86_64/groups.toml \
      opt/dracpkg-test-repo-v3/stable/x86_64/groups.toml.sig \
      opt/dracpkg-test-repo-v2/stable/x86_64/pool/hello-drac_0.2.0_x86_64.drac \
      opt/dracpkg-test-repo-v2/stable/x86_64/pool/draclog_0.1.0_x86_64.drac \
      opt/dracpkg-test-repo-v3/stable/x86_64/pool/hello-drac_0.3.0_x86_64.drac \
      opt/dracpkg-test-repo-v3/stable/x86_64/pool/draclog_0.1.0_x86_64.drac \
      opt/dracpkg-test-repo-v4/stable/x86_64/index.json \
      opt/dracpkg-test-repo-v4/stable/x86_64/pool/libfoo_2.0.0_x86_64.drac \
      opt/dracpkg-test-repo-v4/stable/x86_64/pool/bad-unsigned_1.0.0_x86_64.drac \
      opt/dracpkg-test-repo-v4/stable/x86_64/pool/hello-drac_0.4.0_x86_64.drac \
      opt/dracpkg-test-repo-v4-tampered/stable/x86_64/index.json \
      opt/dracpkg-bad/bad-corrupt_1.0.0_x86_64.drac \
      opt/dracpkg-bad/bad-traversal_1.0.0_x86_64.drac \
      opt/dracpkg-bad/bad-setuid_1.0.0_x86_64.drac; do
    n=$(zcat "$OUT/initramfs-p6m6-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -F -x -c "$entry")
    [ "${n:-0}" -ge 1 ] \
      || { echo "FATAL: $entry missing from packed initramfs" | tee -a "$LOG"; exit 1; }
  done
  echo "packed initramfs contains dracpkg + dracdisk + zstd + pubkey + both test repos (incl. draclog package + signed groups.toml)" | tee -a "$LOG"
  echo "initramfs-p6m6: $(du -h "$OUT/initramfs-p6m6-6.18.65-dracos.cpio.gz" | cut -f1)" | tee -a "$LOG"
  echo "=== rootfs-p6m6 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
