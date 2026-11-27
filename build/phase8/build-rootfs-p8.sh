#!/bin/bash
# dracOS Phase 8 M7 (gate) — assemble the Phase 8 TUI rootfs for QEMU
# integration testing.
#
# Base is the Phase 7 M6 rootfs staging (~/dracos/rootfs-p7m6/x86_64,
# untouched). On top of it this installs:
#   - NOTHING new in /usr/bin. The four TUI binaries (dracfm-tui,
#     dracedit, dracmon-tui, dracsettings-tui) are deliberately ABSENT
#     from the image: the guest installs them from the signed test
#     repo below, so the gate tests the real edition mechanism
#     (design decision 12) — Core state first, `group install
#     drac-tui` installs them, `group remove drac-tui` returns the
#     guest to Core. The driver asserts the absence before install.
#     Their runtime libs ARE copied into /lib64 (the NEEDED loop
#     below runs over the sysroot binaries): a binary that is not
#     itself in the image never gets its libs from the loop over
#     installed binaries (the Phase 6 M6 draclog precedent), and
#     the guest install would fail at first exec without them.
#   - a signed test repo under /opt/dracpkg-test-repo-tui: real
#     `.drac` packages for the four TUI binaries (built with
#     `dracpkg build` from the sysroot binaries, the mkpkg_bin
#     pattern from Phase 6 M6) + a signed groups.toml with the REAL
#     group: `drac-tui = [dracedit, dracfm-tui, dracmon-tui,
#     dracsettings-tui]` — byte-sorted, as repo-index requires
#     (finish_group: strictly increasing members; "dracedit" <
#     "dracfm-tui" because 'e' < 'f'). The old test-only group ([draclog,
#     hello-drac]) is replaced by the real one in this repo; the
#     p6m6 repos under /opt are inherited unchanged from the base.
#     The subcommand TUIs (dracpkg/dracnet/dracdisk tui, draclog
#     view) ride in their Core host packages, so they are NOT group
#     members (repo-index refuses a member that is not in the index)
#     — but those host packages are REFRESHED from the fresh sysroot
#     build below: the p7m6 staging predates Phase 8 M4–M7, and gate
#     run 2 proved its dracinit/dracpkg/dracnet/dracdisk/draclog are
#     stale (no `dracinit ctl`, no `tui` subcommands at all).
#   - the repo signing pubkey is inherited from the p6m6 base
#     (/usr/share/dracpkg/dracos-repo-signing.pub) and asserted here.
#
# The bad-passwd variant is NOT rebuilt: /etc/passwd is identical
# to the p7m6 image and draclogin is unchanged in Phase 8, so the
# gate driver reuses initramfs-p7m6-bad-passwd for that scenario.
#
# Output: ~/dracos/images/x86_64/initramfs-p8-6.18.65-dracos.cpio.gz
#
# Usage: build-rootfs-p8.sh build   (foreground, light; ~2-4 min)
set -uo pipefail
cd ~/dracos/build/phase8
SRC=~/dracos/rootfs-p7m6/x86_64
DST=~/dracos/rootfs-p8/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
KEY=~/dracos/.keys/dracos-repo-signing.key
PUB=~/dracos/repo/dracos-repo-signing.pub
WORK=$PWD/test-repo-tui-build
LOG=$PWD/rootfs-p8-x86_64.log

build() {
  [ -d "$SRC" ] || { echo "p7m6 rootfs missing ($SRC)"; exit 1; }
  for b in dracfm-tui dracedit dracmon-tui dracsettings-tui; do
    [ -x "$BIN/$b" ] || { echo "sysroot $b missing ($BIN/$b — run build-sysroot.sh build)"; exit 1; }
  done
  [ -x "$BIN/dracpkg" ] || { echo "sysroot dracpkg missing ($BIN/dracpkg — run build-sysroot.sh build)"; exit 1; }
  [ -x "$SYSROOT/usr/bin/zstd" ] || { echo "sysroot zstd missing ($SYSROOT/usr/bin/zstd — run build-zstd-cli.sh)"; exit 1; }
  [ -f "$KEY" ] || { echo "repo key missing ($KEY)"; exit 1; }
  [ -f "$PUB" ] || { echo "repo pubkey missing ($PUB)"; exit 1; }
  which cpio gzip python3 readelf >/dev/null 2>&1 || { echo "cpio/gzip/python3/readelf missing"; exit 1; }

  echo "=== rootfs-p8 build started $(date -u +%FT%TZ) ===" | tee "$LOG"

  # Fresh staging copy (dracOS artefact; the p7m6 rootfs is untouched).
  # rm/cp run under sudo: a previous run leaves 0700 root-owned dirs
  # (.ssh, /etc/dropbear) that an unprivileged rm cannot remove
  # (found 2026-11-26 in the p5m6 build).
  sudo -n rm -rf "$DST"
  mkdir -p "$(dirname "$DST")"
  sudo -n cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from p7m6 rootfs: $(sudo -n find "$DST" | wc -l) entries" | tee -a "$LOG"

  # Guard for the cp-dereference bug (found 2026-11-25 in Phase 4):
  # plain `cp -a` FOLLOWS a destination symlink and overwrites the
  # target file. Record busybox's size now and verify it after.
  BUSYBOX_SIZE=$(stat -c %s "$DST/bin/busybox")

  # Refresh the Core workspace binaries from the fresh sysroot
  # build (the gate's sysroot-build step runs before this one). The
  # p7m6 staging predates Phase 8 M4–M7, so its dracinit, dracpkg,
  # dracnet, dracdisk, draclog and the other workspace binaries are
  # stale — gate run 2 proved it in the guest ("dracinit: unknown
  # argument 'ctl'"; dracpkg/dracnet usage with no `tui` line). The
  # refresh copies ONLY over a regular file that already exists in
  # the staging: it never creates a new entry (so the four TUI
  # binaries stay absent — the Core-state invariant below) and it
  # never follows a destination symlink (busybox applets are
  # symlinks; plain cp would clobber the busybox target — the same
  # cp-dereference class as the guard above). md5 is logged per
  # file so a stale binary can never slip through silently again.
  REFRESHED=""
  for src in "$BIN"/*; do
    [ -f "$src" ] || continue
    [ -x "$src" ] || continue
    name="$(basename "$src")"
    for d in usr/bin sbin bin usr/sbin; do
      dst="$DST/$d/$name"
      if [ -f "$dst" ] && [ ! -L "$dst" ]; then
        old_md5=$(sudo -n md5sum "$dst" | cut -d' ' -f1)
        sudo -n cp "$src" "$dst" || { echo "refresh copy failed: $name -> $d"; exit 1; }
        sudo -n chmod 755 "$dst"
        new_md5=$(sudo -n md5sum "$dst" | cut -d' ' -f1)
        sys_md5=$(md5sum "$src" | cut -d' ' -f1)
        [ "$new_md5" = "$sys_md5" ] || { echo "FATAL: refreshed $d/$name does not match sysroot ($new_md5 != $sys_md5)"; exit 1; }
        if [ "$old_md5" = "$new_md5" ]; then
          echo "  refresh $d/$name: unchanged ($old_md5)" >> "$LOG"
        else
          echo "  refresh $d/$name: $old_md5 -> $new_md5" >> "$LOG"
          REFRESHED="$REFRESHED $name"
        fi
        break
      fi
    done
  done
  echo "refreshed Core binaries from sysroot:$REFRESHED" | tee -a "$LOG"

  # The four TUI binaries are NOT installed in the image (see header):
  # assert the base does not already carry them, so the driver's
  # Core-state check cannot pass vacuously on a stale copy.
  for b in dracfm-tui dracedit dracmon-tui dracsettings-tui; do
    [ ! -e "$DST/usr/bin/$b" ] || { echo "FATAL: base image already contains /usr/bin/$b"; exit 1; }
  done
  echo "Core-state invariant holds: no TUI binary in the base image" | tee -a "$LOG"

  # Repo signing pubkey at dracpkg's default path (inherited from
  # the p6m6 base via p7m6 — assert it, do not assume it).
  [ -f "$DST/usr/share/dracpkg/dracos-repo-signing.pub" ] || { echo "pubkey missing from base image"; exit 1; }
  cmp "$PUB" "$DST/usr/share/dracpkg/dracos-repo-signing.pub" || { echo "pubkey in base image differs from repo pubkey"; exit 1; }
  echo "pubkey present: /usr/share/dracpkg/dracos-repo-signing.pub" | tee -a "$LOG"

  # Runtime libs for the four TUI binaries: they are not in the
  # image, so the loop over installed binaries never sees them —
  # run the NEEDED loop over the sysroot binaries directly (the
  # Phase 6 M6 draclog precedent). libgcc_s falls back to the host
  # multiarch dir (M4c).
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
  # NEEDED libs for the four TUI binaries AND every refreshed Core
  # binary (a refreshed binary may need a lib the staging lacks —
  # same rule as the TUI binaries: run the loop over the sysroot
  # binary directly, never over the installed copy).
  for b in dracfm-tui dracedit dracmon-tui dracsettings-tui $REFRESHED; do
    copy_needed_of "$BIN/$b" >/dev/null
  done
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
  [ "$(stat -c %s "$DST/bin/busybox")" = "$BUSYBOX_SIZE" ] || { echo "BUSYBOX CORRUPTED (size changed)"; exit 1; }
  echo "busybox intact: $BUSYBOX_SIZE bytes" | tee -a "$LOG"

  # --- TUI test repo (built on the VPS with the real repo key) ---------
  # The host glibc is 2.35 and cannot exec a sysroot-linked binary
  # directly (Phase 3 quirk), so dracpkg runs via the sysroot loader
  # and zstd via a shim in PATH — the same pattern as the M6 step-1
  # sysroot smoke. This exercises the exact binary that ships in
  # the image (not the debug build).
  LOADER="$SYSROOT/lib64/ld-linux-x86-64.so.2"
  LIBPATH="$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib"
  rm -rf "$WORK"
  mkdir -p "$WORK/bin" "$WORK/repo-tui/stable/x86_64/pool"
  cat > "$WORK/bin/zstd" <<EOS
#!/bin/sh
exec "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
  chmod +x "$WORK/bin/zstd"
  DRACPKG_RUN="env PATH=$WORK/bin:$SYSROOT/usr/bin:$PATH $LOADER --library-path $LIBPATH $BIN/dracpkg"

  mkpkg_bin() { # mkpkg_bin <name> <version> <binary> — a real package
    # built from a workspace crate (the sysroot binary), not a text
    # fixture: the payload is the compiled binary itself.
    local name="$1" ver="$2" bin="$3"
    local dir="$WORK/src-$name-$ver"
    rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
    {
      echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
      echo "description = \"Phase 8 gate fixture (real workspace-crate binary)\""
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
  mkpkg_bin dracfm-tui 0.1.0 "$BIN/dracfm-tui"
  mkpkg_bin dracedit 0.1.0 "$BIN/dracedit"
  mkpkg_bin dracmon-tui 0.1.0 "$BIN/dracmon-tui"
  mkpkg_bin dracsettings-tui 0.1.0 "$BIN/dracsettings-tui"
  cp "$WORK/dracfm-tui_0.1.0_x86_64.drac" "$WORK/dracedit_0.1.0_x86_64.drac" \
    "$WORK/dracmon-tui_0.1.0_x86_64.drac" "$WORK/dracsettings-tui_0.1.0_x86_64.drac" \
    "$WORK/repo-tui/stable/x86_64/pool/"
  # groups.toml is repo data: the REAL drac-tui group (design
  # decision 12). Members are sorted; repo-index signs it and
  # refuses a member that is not in the index.
  cat > "$WORK/repo-tui/stable/x86_64/groups.toml" <<'EOF'
# dracOS package groups — Phase 8 gate fixture (real drac-tui group).
[drac-tui]
packages = ["dracedit", "dracfm-tui", "dracmon-tui", "dracsettings-tui"]
EOF
  $DRACPKG_RUN repo-index "$WORK/repo-tui/stable/x86_64" --key "$KEY" \
    --channel stable --generated 2026-11-27 \
    > "$WORK/repo-index-tui.log" 2>&1 || { echo "repo-index failed for tui:"; cat "$WORK/repo-index-tui.log"; exit 1; }
  grep -q "groups.*signed" "$WORK/repo-index-tui.log" || { echo "repo-index did not sign groups.toml for tui:"; cat "$WORK/repo-index-tui.log"; exit 1; }
  $DRACPKG_RUN verify-index "$WORK/repo-tui/stable/x86_64/index.json" --pubkey "$PUB" \
    > "$WORK/verify-index-tui.log" 2>&1 || { echo "verify-index failed for tui:"; cat "$WORK/verify-index-tui.log"; exit 1; }
  $DRACPKG_RUN verify-groups "$WORK/repo-tui/stable/x86_64/groups.toml" --pubkey "$PUB" \
    > "$WORK/verify-groups-tui.log" 2>&1 || { echo "verify-groups failed for tui:"; cat "$WORK/verify-groups-tui.log"; exit 1; }
  echo "repo-tui index signed + verified: $(python3 -c "import json;print(len(json.load(open('$WORK/repo-tui/stable/x86_64/index.json'))['packages']))") packages, groups.toml signed + verified" | tee -a "$LOG"

  mkdir -p "$DST/opt"
  cp -a "$WORK/repo-tui" "$DST/opt/dracpkg-test-repo-tui"
  echo "test repo installed: /opt/dracpkg-test-repo-tui (4 real TUI packages, signed drac-tui group)" | tee -a "$LOG"

  # Functional smoke (chroot). dracpkg shells out to `zstd` and
  # Rust's posix_spawn needs /proc/self/exe + /dev/null, so
  # bind-mount /proc and /dev for these checks only, then unmount
  # — the mounts must not leak into the packed image's staging tree
  # (p5m6 lesson).
  sudo -n mount --bind /proc "$DST/proc" || { echo "bind /proc failed"; exit 1; }
  sudo -n mount --bind /dev "$DST/dev" || { sudo -n umount "$DST/proc"; echo "bind /dev failed"; exit 1; }
  SMOKE_RC=0
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg info /opt/dracpkg-test-repo-tui/stable/x86_64/pool/dracfm-tui_0.1.0_x86_64.drac \
    >"$LOG.info" 2>&1 || SMOKE_RC=1
  grep -q "dracfm-tui" "$LOG.info" || SMOKE_RC=1
  grep -q "0.1.0" "$LOG.info" || SMOKE_RC=1
  # The repo path end to end: update + search against the file://
  # repo in the image, verifying the index signature with the
  # installed default pubkey. State goes to a scratch dir that is
  # removed before packing, so no smoke residue ships.
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg update --repo file:///opt/dracpkg-test-repo-tui \
    --state-dir /tmp/p8-smoke-state >"$LOG.update" 2>&1 || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg search dracfm-tui --state-dir /tmp/p8-smoke-state \
    >"$LOG.search" 2>&1 || SMOKE_RC=1
  grep -q "dracfm-tui" "$LOG.search" || SMOKE_RC=1
  # The update above also fetched the signed groups.toml; group list
  # must show the real group from the cached groups file.
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg group list --state-dir /tmp/p8-smoke-state \
    >"$LOG.group" 2>&1 || SMOKE_RC=1
  grep -q "drac-tui: dracedit, dracfm-tui, dracmon-tui, dracsettings-tui" "$LOG.group" || SMOKE_RC=1
  sudo -n rm -rf "$DST/tmp/p8-smoke-state"
  sudo -n umount "$DST/proc" "$DST/dev" || { echo "WARNING: could not unmount chroot /proc + /dev" | tee -a "$LOG"; SMOKE_RC=1; }
  [ "$SMOKE_RC" = "0" ] || { echo "chroot TUI repo smoke failed:"; cat "$LOG.info" "$LOG.update" "$LOG.search" "$LOG.group"; exit 1; }
  echo "chroot smoke: dracpkg info (dracfm-tui 0.1.0) + update/search (file:// TUI repo, default pubkey) + group list (real drac-tui, 4 members) all run" | tee -a "$LOG"

  # Pack the initramfs. find|cpio runs under sudo: the .ssh and
  # /etc/dropbear dirs are 0700 root-owned (dropbear requires it),
  # so an unprivileged find cannot descend into them (found
  # 2026-11-26 in the p5m6 build). gzip runs as the user, so the
  # output file stays user-owned.
  mkdir -p "$OUT"
  echo "rootfs-p8 entries: $(sudo -n find "$DST" | wc -l), size: $(sudo -n du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( sudo -n sh -c "cd \"$DST\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-p8-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  # The packed archive is the truth: assert the new pieces made it
  # in — and that the TUI binaries did NOT (the Core-state invariant
  # the guest driver relies on). Count with grep -c, NOT grep -q:
  # -q exits on the first match, cpio then dies on SIGPIPE (141),
  # and `set -o pipefail` reports the pipeline as failed even though
  # the entry is present (the p6m6 lesson).
  for entry in opt/dracpkg-test-repo-tui/stable/x86_64/index.json \
      opt/dracpkg-test-repo-tui/stable/x86_64/groups.toml \
      opt/dracpkg-test-repo-tui/stable/x86_64/pool/dracfm-tui_0.1.0_x86_64.drac \
      opt/dracpkg-test-repo-tui/stable/x86_64/pool/dracedit_0.1.0_x86_64.drac \
      opt/dracpkg-test-repo-tui/stable/x86_64/pool/dracmon-tui_0.1.0_x86_64.drac \
      opt/dracpkg-test-repo-tui/stable/x86_64/pool/dracsettings-tui_0.1.0_x86_64.drac; do
    n=$(zcat "$OUT/initramfs-p8-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -F -x -c "$entry")
    [ "${n:-0}" -ge 1 ] \
      || { echo "FATAL: $entry missing from packed initramfs" | tee -a "$LOG"; exit 1; }
  done
  for entry in usr/bin/dracfm-tui usr/bin/dracedit usr/bin/dracmon-tui usr/bin/dracsettings-tui; do
    n=$(zcat "$OUT/initramfs-p8-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -F -x -c "$entry")
    [ "${n:-0}" -eq 0 ] \
      || { echo "FATAL: $entry present in packed initramfs (Core-state invariant broken)" | tee -a "$LOG"; exit 1; }
  done
  echo "packed initramfs contains the TUI repo + signed real drac-tui group and no TUI binaries" | tee -a "$LOG"
  echo "initramfs-p8: $(du -h "$OUT/initramfs-p8-6.18.65-dracos.cpio.gz" | cut -f1) ($(stat -c %s "$OUT/initramfs-p8-6.18.65-dracos.cpio.gz") bytes)" | tee -a "$LOG"
  echo "=== rootfs-p8 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
