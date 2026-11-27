#!/bin/bash
# dracOS Phase 7 M6 — assemble the Phase 7 Core rootfs for QEMU
# integration testing.
#
# Base is the Phase 6 M6 rootfs staging (~/dracos/rootfs-p6m6/x86_64,
# untouched). On top of it this installs:
#   - the CURRENT sysroot binaries for every Phase 7 crate:
#     /sbin/dracinit, /sbin/dracgetty, /sbin/draclogin, /sbin/dracdev,
#     /sbin/dracdod, /bin/dracsh, /usr/bin/drac-coreutils,
#     /usr/bin/draclog, /usr/bin/dracnet, /usr/bin/dracpkg,
#     /usr/bin/dracdisk, /usr/bin/zstd, /usr/bin/dracdo,
#     /usr/bin/drackey, /usr/bin/dracpol, /usr/bin/dracbox
#   - the Phase 7 account applets as drac-coreutils symlinks in
#     /usr/bin (useradd/usermod/userdel/groupadd/groupmod/groupdel/
#     passwd/shred). /usr/bin/passwd and /usr/bin/shred currently
#     point at busybox; they are replaced — the Phase 7 passwd is
#     the one draclogin/dracpam expect. Other busybox applets are
#     NOT replaced (out of scope for M6).
#   - ALL unit files from the repo (etc/dracinit/services): this is
#     what pulls dracdod.service + zram.service into the image.
#     The p6m6 image predates both files, so neither service ran
#     there. core.target now Wants dracdod.service: dracinit's
#     boot_order follows only Requires/Wants ([Install] WantedBy
#     is informational), so without the Wants edge the daemon
#     would never start (found 2026-11-27, M6 QEMU prep).
#   - the shipped configs: /etc/dracpam.conf, /etc/dracdo.conf,
#     /etc/dracpol.conf (from the crates; the binaries also carry
#     the same text as built-in defaults, so installing the files
#     tests the shipped files, not the fallback).
#   - accounts: `wheel` group (gid 60000, member drac — the M3
#     fixture gid) + a REAL password for `drac` (M2 behaviour
#     change: pam_unix rejects empty hashes, so the passwordless
#     drac from the Phase 2 images can no longer log in). The test
#     password is `dracos42` — 8 chars, because the boot test uses
#     it as the drackey vault password and drackey enforces minimum
#     length 8 (run 2 failed on 6-char `dracos`). Root keeps the
#     documented `dracos` test password. Hashed with SHA-512 crypt
#     at build time. The driver (build/phase7/test-p7-boot.py)
#     logs in with it.
#   - the p6m6 test repos under /opt are inherited unchanged from
#     the base copy (no rebuild).
#
# Shared libraries come from the sysroot via the readelf NEEDED loop,
# exactly as in Phase 4 M6 / Phase 5 M6 / Phase 6 M6 (libgcc_s falls
# back to the host multiarch dir). Output:
# ~/dracos/images/x86_64/initramfs-p7m6-6.18.65-dracos.cpio.gz
# plus the corrupt-account variant for the bad-passwd scenario:
# ~/dracos/images/x86_64/initramfs-p7m6-bad-passwd-6.18.65-dracos.cpio.gz
# (same image with /etc/passwd truncated mid-line — the Phase 2
# bad-passwd pattern).
#
# Usage: build-rootfs-p7m6.sh build   (foreground, light; ~2-4 min)
set -uo pipefail
cd ~/dracos/build/phase7
SRC=~/dracos/rootfs-p6m6/x86_64
DST=~/dracos/rootfs-p7m6/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
UNITS=~/dracos/etc/dracinit/services
LOG=$PWD/rootfs-p7m6-x86_64.log

build() {
  [ -d "$SRC" ] || { echo "p6m6 rootfs missing ($SRC)"; exit 1; }
  for b in dracinit dracgetty draclogin dracdev dracdod dracsh drac-coreutils draclog dracnet dracpkg dracdisk dracdo drackey dracpol dracbox; do
    [ -x "$BIN/$b" ] || { echo "sysroot $b missing ($BIN/$b — run build-sysroot.sh build)"; exit 1; }
  done
  [ -x "$SYSROOT/usr/bin/zstd" ] || { echo "sysroot zstd missing ($SYSROOT/usr/bin/zstd — run build-zstd-cli.sh)"; exit 1; }
  for c in "$UNITS/core.target" "$UNITS/dracdod.service" "$UNITS/zram.service"; do
    [ -f "$c" ] || { echo "unit missing: $c"; exit 1; }
  done
  for c in ~/dracos/crates/dracpam/dracpam.conf ~/dracos/crates/dracdo/dracdo.conf ~/dracos/crates/dracpol/dracpol.conf; do
    [ -f "$c" ] || { echo "config missing: $c"; exit 1; }
  done
  which cpio gzip python3 readelf >/dev/null 2>&1 || { echo "cpio/gzip/python3/readelf missing"; exit 1; }

  echo "=== rootfs-p7m6 build started $(date -u +%FT%TZ) ===" | tee "$LOG"

  # Fresh staging copy (dracOS artefact; the p6m6 rootfs is untouched).
  # rm/cp run under sudo: a previous run leaves 0700 root-owned dirs
  # (.ssh, /etc/dropbear) that an unprivileged rm cannot remove
  # (found 2026-11-26 in the p5m6 build).
  sudo -n rm -rf "$DST"
  mkdir -p "$(dirname "$DST")"
  sudo -n cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from p6m6 rootfs: $(sudo -n find "$DST" | wc -l) entries" | tee -a "$LOG"

  # Guard for the cp-dereference bug (found 2026-11-25 in Phase 4):
  # plain `cp -a` FOLLOWS a destination symlink and overwrites the
  # target file. Record busybox's size now and verify it after.
  BUSYBOX_SIZE=$(stat -c %s "$DST/bin/busybox")

  # New binaries (--remove-destination: the target paths may be
  # busybox symlinks in the base image; the symlink itself must be
  # replaced, not the file it points at).
  cp --remove-destination "$BIN/dracinit" "$DST/sbin/dracinit"
  cp --remove-destination "$BIN/dracgetty" "$DST/sbin/dracgetty"
  cp --remove-destination "$BIN/draclogin" "$DST/sbin/draclogin"
  cp --remove-destination "$BIN/dracdev" "$DST/sbin/dracdev"
  cp --remove-destination "$BIN/dracdod" "$DST/sbin/dracdod"
  cp --remove-destination "$BIN/dracsh" "$DST/bin/dracsh"
  cp --remove-destination "$BIN/drac-coreutils" "$DST/usr/bin/drac-coreutils"
  cp --remove-destination "$BIN/draclog" "$DST/usr/bin/draclog"
  cp --remove-destination "$BIN/dracnet" "$DST/usr/bin/dracnet"
  cp --remove-destination "$BIN/dracpkg" "$DST/usr/bin/dracpkg"
  cp --remove-destination "$BIN/dracdisk" "$DST/usr/bin/dracdisk"
  cp --remove-destination "$SYSROOT/usr/bin/zstd" "$DST/usr/bin/zstd"
  cp --remove-destination "$BIN/dracdo" "$DST/usr/bin/dracdo"
  cp --remove-destination "$BIN/drackey" "$DST/usr/bin/drackey"
  cp --remove-destination "$BIN/dracpol" "$DST/usr/bin/dracpol"
  cp --remove-destination "$BIN/dracbox" "$DST/usr/bin/dracbox"
  for b in dracinit dracgetty draclogin dracdev dracdod dracsh drac-coreutils draclog dracnet dracpkg dracdisk zstd dracdo drackey dracpol dracbox; do
    case "$b" in
      dracinit|dracgetty|draclogin|dracdev|dracdod) p="$DST/sbin/$b" ;;
      dracsh) p="$DST/bin/$b" ;;
      *) p="$DST/usr/bin/$b" ;;
    esac
    echo "$b: $(stat -c %s "$p") bytes" | tee -a "$LOG"
  done
  [ "$(stat -c %s "$DST/bin/busybox")" = "$BUSYBOX_SIZE" ] || { echo "BUSYBOX CORRUPTED by binary copy (size changed)"; exit 1; }
  echo "busybox intact: $BUSYBOX_SIZE bytes" | tee -a "$LOG"

  # Phase 7 account applets as drac-coreutils symlinks (multicall
  # dispatches on argv[0]). passwd + shred replace busybox links.
  for a in useradd usermod userdel groupadd groupmod groupdel passwd shred; do
    ln -sf drac-coreutils "$DST/usr/bin/$a"
    [ "$(readlink "$DST/usr/bin/$a")" = "drac-coreutils" ] || { echo "applet link failed: $a"; exit 1; }
  done
  echo "account applets linked: useradd usermod userdel groupadd groupmod groupdel passwd shred -> drac-coreutils" | tee -a "$LOG"

  # Unit files: the whole shipped set (this is what adds
  # dracdod.service + zram.service over the p6m6 image).
  cp "$UNITS"/*.service "$UNITS"/*.target "$DST/etc/dracinit/services/"
  echo "units: $(ls "$DST/etc/dracinit/services" | tr '\n' ' ')" | tee -a "$LOG"
  grep -q "dracdod.service" "$DST/etc/dracinit/services/core.target" \
    || { echo "core.target does not Want dracdod.service"; exit 1; }
  echo "core.target Wants dracdod.service (daemon starts at boot)" | tee -a "$LOG"

  # Shipped configs. The crate files are 0660 in the repo, and plain
  # `cp` carries that mode into the image — so `dracpol check` run as
  # a non-root user died "cannot read /etc/dracpol.conf: Permission
  # denied" in the QEMU boot test (run 2), and the two RC=1 checks
  # passed vacuously on the load failure. These configs hold no
  # secrets — the policy is public, enforcement is in the daemon /
  # root — and they must be readable by any user: `dracpol check`
  # runs as the invoking user, and `passwd` self-change reads
  # dracpam.conf as a non-root user. 0644, asserted.
  cp ~/dracos/crates/dracpam/dracpam.conf "$DST/etc/dracpam.conf"
  cp ~/dracos/crates/dracdo/dracdo.conf "$DST/etc/dracdo.conf"
  cp ~/dracos/crates/dracpol/dracpol.conf "$DST/etc/dracpol.conf"
  cmp ~/dracos/crates/dracpam/dracpam.conf "$DST/etc/dracpam.conf" || { echo "dracpam.conf copy mismatch"; exit 1; }
  cmp ~/dracos/crates/dracdo/dracdo.conf "$DST/etc/dracdo.conf" || { echo "dracdo.conf copy mismatch"; exit 1; }
  cmp ~/dracos/crates/dracpol/dracpol.conf "$DST/etc/dracpol.conf" || { echo "dracpol.conf copy mismatch"; exit 1; }
  chmod 0644 "$DST/etc/dracpam.conf" "$DST/etc/dracdo.conf" "$DST/etc/dracpol.conf"
  for c in dracpam.conf dracdo.conf dracpol.conf; do
    [ "$(stat -c %a "$DST/etc/$c")" = "644" ] || { echo "/etc/$c mode is not 0644"; exit 1; }
  done
  echo "configs installed: /etc/dracpam.conf + /etc/dracdo.conf + /etc/dracpol.conf (0644)" | tee -a "$LOG"

  # Accounts: wheel group (gid 60000, the M3 fixture gid) + a real
  # password for drac. The test password is `dracos42` — 8 chars,
  # because the vault password must satisfy drackey's minimum
  # length 8 and the boot test uses the login password as the vault
  # password (pam_drackey unlocks at login). Root keeps the
  # documented `dracos` test password. The hash is generated at
  # build time and never leaves this script's process substitution.
  # The /etc files in staging are build-user-owned (1001), so no
  # sudo is needed.
  if ! grep -q "^wheel:" "$DST/etc/group"; then
    echo "wheel:x:60000:drac" >> "$DST/etc/group"
  fi
  grep -q "^wheel:x:60000:drac$" "$DST/etc/group" || { echo "wheel group wrong"; exit 1; }
  echo "wheel group: $(grep '^wheel:' "$DST/etc/group")" | tee -a "$LOG"
  DRAC_HASH=$(python3 -c "import crypt; print(crypt.crypt('dracos42', crypt.mksalt(crypt.METHOD_SHA512)))")
  [ -n "$DRAC_HASH" ] || { echo "password hash generation failed"; exit 1; }
  python3 - "$DST/etc/shadow" "$DRAC_HASH" <<'PYEOF'
import sys
path, newhash = sys.argv[1], sys.argv[2]
lines = open(path).read().splitlines()
out = []
for line in lines:
    f = line.split(":")
    if f[0] == "drac":
        assert f[1] == "", "drac already has a password hash — refusing to overwrite blindly"
        f[1] = newhash
    out.append(":".join(f))
open(path, "w").write("\n".join(out) + "\n")
PYEOF
  grep -q "^drac:\\\$6\\\$" "$DST/etc/shadow" || { echo "drac shadow hash not set"; exit 1; }
  echo "drac password set (SHA-512 crypt, test password 'dracos42')" | tee -a "$LOG"

  # Runtime libs: every NEEDED entry of every new binary must be
  # present in /lib64, copied from the sysroot — same fixed-point
  # loop as Phase 4 M6 / Phase 5 M6 / Phase 6 M6. libgcc_s is not
  # part of the glibc sysroot, so fall back to the host multiarch
  # dir (M4c).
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
  for b in /sbin/dracinit /sbin/dracgetty /sbin/draclogin /sbin/dracdev /sbin/dracdod \
           /bin/dracsh /usr/bin/drac-coreutils /usr/bin/draclog /usr/bin/dracnet \
           /usr/bin/dracpkg /usr/bin/dracdisk /usr/bin/zstd /usr/bin/dracdo \
           /usr/bin/drackey /usr/bin/dracpol /usr/bin/dracbox; do
    copy_needed_of "$DST$b" >/dev/null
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

  # Sanity: every new binary resolves under the sysroot loader with NO
  # --library-path, in exactly the guest's conditions (chroot).
  for b in dracinit dracgetty draclogin dracdev dracdod dracsh drac-coreutils draclog dracnet dracpkg dracdisk zstd dracdo drackey dracpol dracbox; do
    case "$b" in
      dracinit|dracgetty|draclogin|dracdev|dracdod) p="/sbin/$b" ;;
      dracsh) p="/bin/$b" ;;
      *) p="/usr/bin/$b" ;;
    esac
    sudo -n chroot "$DST" /lib64/ld-linux-x86-64.so.2 --list "$p" >/dev/null 2>"$LOG.ldd" || { echo "chroot loader check failed for $b:"; cat "$LOG.ldd"; exit 1; }
  done
  echo "chroot loader check: all 16 new binaries resolve with no --library-path" | tee -a "$LOG"

  # Functional smoke (chroot). Rust's posix_spawn needs /proc/self/exe
  # + /dev/null, so bind-mount /proc and /dev for these checks only,
  # then unmount — the mounts must not leak into the packed image's
  # staging tree (p5m6 lesson).
  sudo -n mount --bind /proc "$DST/proc" || { echo "bind /proc failed"; exit 1; }
  sudo -n mount --bind /dev "$DST/dev" || { sudo -n umount "$DST/proc"; echo "bind /dev failed"; exit 1; }
  SMOKE_RC=0
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracbox --version >"$LOG.box" 2>&1 || SMOKE_RC=1
  grep -q "dracbox" "$LOG.box" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracdo --version >"$LOG.do" 2>&1 || SMOKE_RC=1
  grep -q "dracdo" "$LOG.do" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/drackey --version >"$LOG.key" 2>&1 || SMOKE_RC=1
  grep -q "drackey" "$LOG.key" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpol --version >"$LOG.pol" 2>&1 || SMOKE_RC=1
  grep -q "dracpol" "$LOG.pol" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/drac-coreutils --list >"$LOG.cu" 2>&1 || SMOKE_RC=1
  grep -q "^useradd$" "$LOG.cu" || SMOKE_RC=1
  grep -q "^passwd$" "$LOG.cu" || SMOKE_RC=1
  # dracpol against the shipped files: wheel/drac gets `auth` for
  # reboot, an unknown action gets `deny` (the `* * deny` rule).
  # (No alice check here: she is not in the image's /etc/passwd —
  # `check` would fail "no such user", not "deny". The guest
  # driver checks alice after creating her.)
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpol check reboot drac >"$LOG.pol1" 2>&1
  # NOTE: `check` exits 2 for auth-required (0 allow, 1 deny, 2
  # auth) — a bare `|| SMOKE_RC=1` here is WRONG (it failed run 2:
  # the "auth-required" print was correct but the exit 2 tripped
  # the check). Assert the exact code.
  [ $? -eq 2 ] || SMOKE_RC=1
  grep -q "auth-required" "$LOG.pol1" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpol check nosuchaction drac >"$LOG.pol2" 2>&1
  [ $? -eq 1 ] || SMOKE_RC=1
  grep -q "deny" "$LOG.pol2" || SMOKE_RC=1
  # dracbox runs a command in the chroot (namespaces + seccomp under
  # the host kernel — the same smoke the sysroot verify runs).
  # NOTE: REMOVED 2026-11-27 — the chroot `dracbox -- /bin/true`
  # step can never pass here: `unshare(CLONE_NEWUSER)` is refused
  # EPERM inside a chroot on this kernel (proven with a static C
  # probe + busybox `unshare -U`: OK on the host as root and as
  # uid 1001, EPERM in the chroot for both — the kernel refuses
  # userns creation from inside a chroot, since a new userns
  # would let the process escape it). dracbox is already proven
  # by the M6 host e2e (52/52) and the sysroot smoke; the QEMU
  # guest — where dracbox runs on the dracOS kernel, not in a
  # chroot — is the arbiter. Do NOT re-add this step.
  sudo -n umount "$DST/proc" "$DST/dev" || { echo "WARNING: could not unmount chroot /proc + /dev" | tee -a "$LOG"; SMOKE_RC=1; }
  [ "$SMOKE_RC" = "0" ] || { echo "chroot Phase 7 smoke failed:"; cat "$LOG.box" "$LOG.do" "$LOG.key" "$LOG.pol" "$LOG.cu" "$LOG.pol1" "$LOG.pol2"; exit 1; }
  echo "chroot smoke: dracbox/dracdo/drackey/dracpol --version + drac-coreutils --list (useradd/passwd) + dracpol check reboot drac=auth / nosuchaction=deny all run (dracbox -- /bin/true deliberately NOT run in chroot: userns is EPERM in a chroot on this kernel, see note above)" | tee -a "$LOG"

  # Pack the initramfs. find|cpio runs under sudo: the .ssh and
  # /etc/dropbear dirs are 0700 root-owned (dropbear requires it),
  # so an unprivileged find cannot descend into them (found
  # 2026-11-26 in the p5m6 build). gzip runs as the user, so the
  # output file stays user-owned.
  mkdir -p "$OUT"
  echo "rootfs-p7m6 entries: $(sudo -n find "$DST" | wc -l), size: $(sudo -n du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( sudo -n sh -c "cd \"$DST\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-p7m6-6.18.65-dracos.cpio.gz" )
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
  # script's `strings | grep -q` comment warns about.
  for entry in sbin/dracinit sbin/dracgetty sbin/draclogin sbin/dracdev sbin/dracdod \
      bin/dracsh usr/bin/drac-coreutils usr/bin/draclog usr/bin/dracnet \
      usr/bin/dracpkg usr/bin/dracdisk usr/bin/zstd usr/bin/dracdo \
      usr/bin/drackey usr/bin/dracpol usr/bin/dracbox \
      usr/bin/useradd usr/bin/passwd usr/bin/shred \
      etc/dracinit/services/dracdod.service etc/dracinit/services/zram.service \
      etc/dracinit/services/core.target \
      etc/dracpam.conf etc/dracdo.conf etc/dracpol.conf \
      opt/dracpkg-test-repo-v2/stable/x86_64/index.json \
      opt/dracpkg-test-repo-v3/stable/x86_64/pool/hello-drac_0.3.0_x86_64.drac; do
    n=$(zcat "$OUT/initramfs-p7m6-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -F -x -c "$entry")
    [ "${n:-0}" -ge 1 ] \
      || { echo "FATAL: $entry missing from packed initramfs" | tee -a "$LOG"; exit 1; }
  done
  echo "packed initramfs contains all Phase 7 binaries + applets + units + configs + inherited p6m6 test repos" | tee -a "$LOG"
  echo "initramfs-p7m6: $(du -h "$OUT/initramfs-p7m6-6.18.65-dracos.cpio.gz" | cut -f1)" | tee -a "$LOG"

  # Bad-passwd variant: the same image with /etc/passwd truncated
  # mid-line (Phase 2 pattern — draclogin must fail loudly, getty
  # re-prompts, PID 1 stays alive). Unpack under sudo (root-owned
  # 0700 dirs inside), truncate, repack; gzip runs as the user.
  BADDIR="$PWD/bad-passwd-staging"
  sudo -n rm -rf "$BADDIR"
  mkdir -p "$BADDIR"
  ( cd "$BADDIR" && sudo -n sh -c "zcat \"$OUT/initramfs-p7m6-6.18.65-dracos.cpio.gz\" | cpio -id --quiet" ) 2>"$LOG.badcpio" || { cat "$LOG.badcpio"; echo "bad-passwd unpack failed"; exit 1; }
  sudo -n sh -c "head -c 20 \"$BADDIR/etc/passwd\" > \"$BADDIR/etc/passwd.trunc\" && mv \"$BADDIR/etc/passwd.trunc\" \"$BADDIR/etc/passwd\"" || { echo "bad-passwd truncate failed"; exit 1; }
  [ "$(sudo -n stat -c %s "$BADDIR/etc/passwd")" = "20" ] || { echo "bad-passwd truncate wrong size"; exit 1; }
  ( sudo -n sh -c "cd \"$BADDIR\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.badcpio2" | gzip -9 > "$OUT/initramfs-p7m6-bad-passwd-6.18.65-dracos.cpio.gz" )
  rc=$?
  [ $rc -eq 0 ] || { tail -20 "$LOG.badcpio2"; echo "bad-passwd pack failed"; exit 1; }
  sudo -n rm -rf "$BADDIR"
  echo "bad-passwd variant: $(du -h "$OUT/initramfs-p7m6-bad-passwd-6.18.65-dracos.cpio.gz" | cut -f1) (/etc/passwd truncated to 20 bytes)" | tee -a "$LOG"
  echo "=== rootfs-p7m6 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
