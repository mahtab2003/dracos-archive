#!/bin/bash
# dracOS Phase 5 M6 — assemble the network Core rootfs for QEMU
# integration testing.
#
# Base is the Phase 3 M4c rootfs staging (~/dracos/rootfs-m4c/x86_64,
# untouched). On top of it this installs:
#   - the NEW sysroot dracinit (with the /dev/pts devpts mount) at
#     /sbin/dracinit, and the NEW sysroot dracnet at /usr/bin/dracnet
#   - the M3 network tools from ~/dracos/build/phase5/staging/network
#     (iproute2, nftables, wireguard-tools, dropbear, openvpn,
#     wpa_supplicant) — curated, no man pages/docs/locales/headers
#   - /etc/dracnet/eth0.conf (DHCP profile for QEMU user-net)
#   - dropbear host keys (generated at build time with dropbearkey
#     in a chroot — TEST IMAGE ONLY; production must generate them
#     at first boot, recorded as debt in the design doc)
#   - an SSH test keypair (generated on the VPS at
#     build/phase5/ssh-test-key if absent — private key NEVER leaves
#     the VPS, never committed) whose public key goes into
#     /root/.ssh/authorized_keys and /home/drac/.ssh/authorized_keys
#
# Shared libraries come from the sysroot via the readelf NEEDED loop,
# exactly as in Phase 4 M6, so every binary resolves under the sysroot
# loader. Output: ~/dracos/images/x86_64/initramfs-p5m6-6.18.65-dracos.cpio.gz
#
# Usage: build-rootfs-m4.sh build   (foreground, light; ~1-2 min)
set -uo pipefail
cd ~/dracos/build/phase5
SRC=~/dracos/rootfs-m4c/x86_64
DST=~/dracos/rootfs-p5m6/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
STAGE=$PWD/staging/network
LOG=$PWD/rootfs-p5m6-x86_64.log

# Curated tool list (relative to the staging tree). Kept to what the
# M4 QEMU driver uses; the full staging tree stays on the VPS.
TOOLS="
sbin/ip sbin/tc sbin/ss sbin/bridge
usr/sbin/nft usr/sbin/dropbear usr/sbin/openvpn
usr/sbin/wpa_supplicant usr/sbin/wpa_cli usr/sbin/wpa_passphrase
usr/bin/wg usr/bin/wg-quick usr/bin/dbclient
usr/bin/dropbearkey usr/bin/dropbearconvert
"

build() {
  [ -d "$SRC" ] || { echo "M4c rootfs missing ($SRC)"; exit 1; }
  [ -x "$BIN/dracnet" ] || { echo "sysroot dracnet missing ($BIN/dracnet — run build-sysroot.sh build)"; exit 1; }
  [ -x "$BIN/dracinit" ] || { echo "sysroot dracinit missing ($BIN/dracinit — run build-sysroot.sh build)"; exit 1; }
  [ -d "$STAGE" ] || { echo "network staging missing ($STAGE — run build-network-tools.sh)"; exit 1; }
  for t in $TOOLS; do
    [ -e "$STAGE/$t" ] || { echo "staged tool missing: $STAGE/$t"; exit 1; }
  done
  which cpio gzip python3 readelf ssh-keygen >/dev/null 2>&1 || { echo "cpio/gzip/python3/readelf/ssh-keygen missing"; exit 1; }

  echo "=== rootfs-p5m6 build started $(date -u +%FT%TZ) ===" | tee "$LOG"

  # Fresh staging copy (dracOS artefact; the M4c rootfs is untouched).
  # rm runs under sudo: a previous run leaves 0700 root-owned dirs
  # (.ssh, /etc/dropbear) that an unprivileged rm cannot remove
  # (found 2026-11-26 — the rebuild died on a poisoned stale tree).
  sudo -n rm -rf "$DST"
  mkdir -p "$(dirname "$DST")"
  cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from M4c rootfs: $(find "$DST" | wc -l) entries" | tee -a "$LOG"

  # Guard for the cp-dereference bug (found 2026-11-25 in Phase 4):
  # plain `cp -a` FOLLOWS a destination symlink and overwrites the
  # target file. Record busybox's size now and verify it after.
  BUSYBOX_SIZE=$(stat -c %s "$DST/bin/busybox")
  OLD_INIT_SIZE=$(stat -c %s "$DST/sbin/dracinit")

  # New dracinit (devpts mount) + dracnet (DHCP/DNS client).
  cp --remove-destination "$BIN/dracinit" "$DST/sbin/dracinit"
  cp "$BIN/dracnet" "$DST/usr/bin/dracnet"
  echo "dracinit: $OLD_INIT_SIZE -> $(stat -c %s "$DST/sbin/dracinit") bytes" | tee -a "$LOG"
  echo "dracnet: $(stat -c %s "$DST/usr/bin/dracnet") bytes" | tee -a "$LOG"
  # The new dracinit must contain the devpts mount (not the M4c one).
  # NOTE: `strings ... | grep -q` is WRONG under `set -o pipefail` —
  # grep -q exits on the first match, strings then dies on SIGPIPE
  # (exit 141) and pipefail reports the pipeline as failed even
  # though the string is present (found 2026-11-26, first p5m4 run).
  # grep directly on the binary instead: no pipe, no SIGPIPE.
  grep -qa "/dev/pts" "$DST/sbin/dracinit" || { echo "dracinit lacks /dev/pts (stale sysroot build?)"; exit 1; }
  echo "dracinit contains /dev/pts" | tee -a "$LOG"

  # Network tools (--remove-destination: /bin/ip etc. may be busybox
  # symlinks in the base image; the symlink itself must be replaced).
  N=0
  for t in $TOOLS; do
    mkdir -p "$DST/$(dirname "$t")"
    cp -a --remove-destination "$STAGE/$t" "$DST/$t" || { echo "copy failed: $t"; exit 1; }
    N=$((N+1))
  done
  echo "network tools installed: $N" | tee -a "$LOG"
  [ "$(stat -c %s "$DST/bin/busybox")" = "$BUSYBOX_SIZE" ] || { echo "BUSYBOX CORRUPTED by tools copy (size changed)"; exit 1; }
  echo "busybox intact: $BUSYBOX_SIZE bytes" | tee -a "$LOG"

  # /etc/dracnet/eth0.conf — DHCP profile for QEMU user-net
  # (10.0.2.0/24: guest .15, gateway .2, DNS .3).
  mkdir -p "$DST/etc/dracnet"
  cat > "$DST/etc/dracnet/eth0.conf" <<'EOF'
# QEMU user-net wired profile — dracnet DHCP (Phase 5 M4).
interface = eth0
mode = dhcp
dns = 10.0.2.3
EOF
  echo "profile: /etc/dracnet/eth0.conf (dhcp)" | tee -a "$LOG"

  # /etc/dracnet/vpn — the M6 QEMU driver writes the test VPN profile
  # here at runtime (keys are generated per-run on the host); the
  # directory itself must exist or `dracnet vpn up` fails on the
  # missing profile dir.
  mkdir -p "$DST/etc/dracnet/vpn"
  echo "vpn profile dir: /etc/dracnet/vpn" | tee -a "$LOG"

  # Runtime libs: every NEEDED entry of every installed binary must be
  # present in /lib64, copied from the sysroot — same fixed-point loop
  # as Phase 4 M6 (transitive deps are only found by rescanning the
  # libraries themselves until a pass adds nothing).
  copy_lib() { # $1 = soname; searches sysroot dirs, then staging
    local soname="$1" src=""
    # Staging last: libnftables.so.1 is installed into the staging
    # tree, not the sysroot (M3B3 — nft links against the staging
    # lib); everything else comes from the sysroot.
    for d in "$SYSROOT/lib64" "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib" \
             "$STAGE/usr/lib64" "$STAGE/usr/lib" "$STAGE/lib64"; do
      [ -e "$d/$soname" ] && { src="$d/$soname"; break; }
    done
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
  for t in $TOOLS; do
    copy_needed_of "$DST/$t" >/dev/null
  done
  copy_needed_of "$DST/usr/bin/dracnet" >/dev/null
  copy_needed_of "$DST/sbin/dracinit" >/dev/null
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
  NEWBINS="dracnet ip tc ss nft dropbear openvpn wpa_supplicant wpa_cli wg dbclient dropbearkey"
  for b in $NEWBINS; do
    case "$b" in
      dracnet) p="/usr/bin/dracnet";;
      ip|tc|ss|bridge) p="/sbin/$b";;
      nft|dropbear|openvpn|wpa_supplicant|wpa_cli|wpa_passphrase) p="/usr/sbin/$b";;
      wg|wg-quick|dbclient|dropbearkey|dropbearconvert) p="/usr/bin/$b";;
    esac
    sudo -n chroot "$DST" /lib64/ld-linux-x86-64.so.2 --list "$p" >/dev/null 2>"$LOG.ldd" || { echo "chroot loader check failed for $b:"; cat "$LOG.ldd"; exit 1; }
  done
  echo "chroot loader check: all $(echo $NEWBINS | wc -w) new binaries resolve with no --library-path" | tee -a "$LOG"

  # Functional smoke (chroot, host netns — read-only where it matters).
  sudo -n chroot "$DST" /usr/bin/dracnet link >"$LOG.dracnet" 2>&1
  grep -q "lo" "$LOG.dracnet" || { echo "chroot dracnet link smoke failed:"; cat "$LOG.dracnet"; exit 1; }
  sudo -n chroot "$DST" /usr/sbin/nft --version >"$LOG.nft" 2>&1
  grep -q "nftables v1.1.7" "$LOG.nft" || { echo "chroot nft smoke failed:"; cat "$LOG.nft"; exit 1; }
  sudo -n chroot "$DST" /sbin/ip -V >"$LOG.ip" 2>&1
  grep -q "iproute2" "$LOG.ip" || { echo "chroot ip smoke failed:"; cat "$LOG.ip"; exit 1; }
  sudo -n chroot "$DST" /usr/bin/wg --version >"$LOG.wg" 2>&1
  grep -q "wireguard-tools" "$LOG.wg" || { echo "chroot wg smoke failed:"; cat "$LOG.wg"; exit 1; }
  sudo -n chroot "$DST" /usr/sbin/openvpn --version >"$LOG.ovpn" 2>&1
  grep -q "OpenVPN 2.7.8" "$LOG.ovpn" || { echo "chroot openvpn smoke failed:"; cat "$LOG.ovpn"; exit 1; }
  sudo -n chroot "$DST" /usr/sbin/wpa_supplicant -v >"$LOG.wpa" 2>&1
  grep -q "wpa_supplicant v2.12" "$LOG.wpa" || { echo "chroot wpa smoke failed:"; cat "$LOG.wpa"; exit 1; }
  sudo -n chroot "$DST" /usr/bin/dracnet wall show >"$LOG.wall" 2>&1
  grep -q "dracwall" "$LOG.wall" || grep -q "table inet" "$LOG.wall" || { echo "chroot dracnet wall show smoke failed:"; cat "$LOG.wall"; exit 1; }
  echo "chroot smoke: dracnet link + nft 1.1.7 + ip + wg + openvpn 2.7.8 + wpa_supplicant 2.12 + dracnet wall show all run" | tee -a "$LOG"
  # M6 subcommands in the shipped binary (read-only on the host:
  # offline status lists host interfaces, vpn status lists wg
  # interfaces — neither changes host state). Two harness gaps
  # found 2026-11-26, both fixed here (the GUEST is unaffected:
  # dracinit mounts /proc, /dev and /dev/pts at boot):
  # (1) `dracnet` resolves `wg`/`nft` via PATH, and the chroot
  # inherits a minimal PATH from the build shell — set it
  # explicitly with env.
  # (2) Without /proc and /dev mounted inside the chroot, dracnet
  # cannot spawn children at all ("cannot run 'wg'", ENOENT
  # before any fork — proven by strace: Rust/glibc posix_spawn
  # reads /proc/self/exe and /dev/null, both absent in a bare
  # chroot). Bind-mount them for these two checks only, then
  # unmount — the mounts must not leak into the packed image's
  # staging tree.
  sudo -n mount --bind /proc "$DST/proc" || { echo "bind /proc failed"; exit 1; }
  sudo -n mount --bind /dev "$DST/dev" || { sudo -n umount "$DST/proc"; echo "bind /dev failed"; exit 1; }
  SMOKE_RC=0
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracnet offline status >"$LOG.offline" 2>&1 || SMOKE_RC=1
  grep -q "offline:" "$LOG.offline" || SMOKE_RC=1
  grep -q "firewall: up\|firewall: not applied" "$LOG.offline" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracnet vpn status >"$LOG.vpn" 2>&1 || SMOKE_RC=1
  sudo -n umount "$DST/proc" "$DST/dev" || { echo "WARNING: could not unmount chroot /proc + /dev" | tee -a "$LOG"; SMOKE_RC=1; }
  [ "$SMOKE_RC" = "0" ] || { echo "chroot dracnet offline/vpn status smoke failed:"; cat "$LOG.offline" "$LOG.vpn"; exit 1; }
  echo "chroot smoke: dracnet offline status + vpn status run" | tee -a "$LOG"

  # Dropbear host keys (test image only — production generates these
  # at first boot). Generated in the chroot so the keys are created by
  # the exact binary the guest will run.
  mkdir -p "$DST/etc/dropbear"
  sudo -n chroot "$DST" /usr/bin/dropbearkey -t rsa -f /etc/dropbear/dropbear_rsa_host_key >"$LOG.dk-rsa" 2>&1 || { echo "dropbearkey rsa failed:"; cat "$LOG.dk-rsa"; exit 1; }
  sudo -n chroot "$DST" /usr/bin/dropbearkey -t ed25519 -f /etc/dropbear/dropbear_ed25519_host_key >"$LOG.dk-ed" 2>&1 || { echo "dropbearkey ed25519 failed:"; cat "$LOG.dk-ed"; exit 1; }
  sudo -n chown 0:0 "$DST/etc/dropbear"
  # The globs below must expand UNDER sudo: /etc/dropbear is 0700
  # root-owned, so an unprivileged glob sees nothing and sudo gets a
  # literal `*` (the 03:45 build's `chmod: cannot access ... *`).
  sudo -n sh -c "chown 0:0 $DST/etc/dropbear/*"
  sudo -n chmod 700 "$DST/etc/dropbear"
  sudo -n sh -c "chmod 600 $DST/etc/dropbear/*"
  # GNU chmod with a numeric mode does NOT clear the setgid bit on
  # directories (verified on this host: `chmod 700` on a 2775 dir
  # yields 2700) — the staging tree inherits setgid from its
  # setgid parents. Clear it explicitly (see the home-dir fix below).
  sudo -n chmod g-s "$DST/etc/dropbear"
  echo "dropbear host keys: rsa + ed25519 generated" | tee -a "$LOG"

  # SSH test keypair (VPS-only; private key never leaves the VPS and
  # is never committed). Public key into root's and drac's
  # authorized_keys; dropbear refuses keys with wrong ownership, so
  # chown/chmod with sudo.
  KEY=$PWD/ssh-test-key
  if [ ! -f "$KEY" ]; then
    ssh-keygen -t ed25519 -N '' -f "$KEY" -C 'dracos-m4-test' >"$LOG.sshkey" 2>&1 || { echo "ssh-keygen failed"; exit 1; }
    echo "ssh test keypair generated: $KEY" | tee -a "$LOG"
  else
    echo "ssh test keypair reused: $KEY" | tee -a "$LOG"
  fi
  mkdir -p "$DST/root/.ssh" "$DST/home/drac/.ssh"
  cp "$KEY.pub" "$DST/root/.ssh/authorized_keys"
  cp "$KEY.pub" "$DST/home/drac/.ssh/authorized_keys"
  sudo -n chown -R 0:0 "$DST/root/.ssh"
  sudo -n chown -R 1000:1000 "$DST/home/drac/.ssh"
  sudo -n chmod 700 "$DST/root/.ssh" "$DST/home/drac/.ssh"
  sudo -n chmod g-s "$DST/root/.ssh" "$DST/home/drac/.ssh"
  sudo -n chmod 600 "$DST/root/.ssh/authorized_keys" "$DST/home/drac/.ssh/authorized_keys"
  echo "authorized_keys installed for root + drac" | tee -a "$LOG"

  # Test keypair private half, for the guest-side loopback SSH check
  # (dbclient from the guest to 127.0.0.1, in the M4 QEMU driver).
  # Test image only — the key is a throwaway generated on the VPS,
  # and the image itself never leaves the VPS or enters git.
  # NOTE (2026-11-26): the plain `cp` here used to run AFTER the
  # chown/chmod above made /root/.ssh root-owned 0700, so it died
  # with Permission denied — and with no `set -e` the build printed
  # "installed" anyway and packed an image with no private key
  # (wall run 1: dbclient "Failed loading keyfile"). Copy with sudo.
  sudo -n cp "$KEY" "$DST/root/.ssh/id_ed25519"
  sudo -n chown 0:0 "$DST/root/.ssh/id_ed25519"
  sudo -n chmod 600 "$DST/root/.ssh/id_ed25519"
  # The existence check must run under sudo too: /root/.ssh is 0700
  # root-owned, so an unprivileged test cannot see through it and
  # reports a present file as missing.
  sudo -n test -f "$DST/root/.ssh/id_ed25519" || { echo "FATAL: private key missing from staging" | tee -a "$LOG"; exit 1; }
  echo "test private key installed at /root/.ssh/id_ed25519 (test image only)" | tee -a "$LOG"

  # Dropbear-format copy of the same key: dbclient cannot parse the
  # OpenSSH PEM and dies with "String too long" (wall run 2), so the
  # guest-side loopback SSH check uses this one. Converted fresh
  # every build with the sysroot dropbearconvert (never committed —
  # a throwaway derived from the test keypair, like the key itself).
  # dropbearconvert refuses to overwrite an existing output file, so
  # a stale .db from a previous build must go first (found
  # 2026-11-26: the rebuild died here with "File exists").
  rm -f "$PWD/ssh-test-key.db"
  "$SYSROOT/lib64/ld-linux-x86-64.so.2" --library-path "$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib" \
    "$STAGE/usr/bin/dropbearconvert" openssh dropbear "$KEY" "$PWD/ssh-test-key.db" \
    >"$LOG.dbconvert" 2>&1 || { echo "dropbearconvert failed:"; cat "$LOG.dbconvert"; exit 1; }
  sudo -n cp "$PWD/ssh-test-key.db" "$DST/root/.ssh/id_dropbear"
  sudo -n chown 0:0 "$DST/root/.ssh/id_dropbear"
  sudo -n chmod 600 "$DST/root/.ssh/id_dropbear"
  sudo -n test -f "$DST/root/.ssh/id_dropbear" || { echo "FATAL: dropbear key missing from staging" | tee -a "$LOG"; exit 1; }
  echo "dropbear-format key installed at /root/.ssh/id_dropbear (test image only)" | tee -a "$LOG"

  # Home directories: dropbear refuses pubkey auth when the user's
  # home is group-writable or owned by someone else, and the M4c
  # staging homes ship as 2775 ubuntu:ubuntu (setgid inherited from
  # the build host's home dirs). Wall run 1: host SSH got
  # "Permission denied (publickey,password)" for root AND drac even
  # though authorized_keys was correct. Own them properly.
  sudo -n chown 0:0 "$DST/root"
  sudo -n chmod 700 "$DST/root"
  sudo -n chown 1000:1000 "$DST/home/drac"
  sudo -n chmod 755 "$DST/home/drac"
  # Numeric chmod does NOT clear the setgid bit on directories (this
  # host's GNU coreutils 8.32: `chmod 700` on a 2775 dir yields 2700;
  # only a symbolic `g-s` clears it). The staging tree inherits
  # setgid from its setgid parents, so clear it explicitly — the
  # mode check below compares exact modes.
  sudo -n chmod g-s "$DST/root" "$DST/home/drac"
  echo "home dirs fixed: /root 0700 root, /home/drac 0755 drac" | tee -a "$LOG"
  # Verify the SSH layout before packing (fail loudly, never again
  # silently ship a broken image): private key present, .ssh dirs
  # 0700 with the right owners, homes not group-writable.
  sudo -n stat -c '%a %u:%g %n' "$DST/root" "$DST/root/.ssh" "$DST/root/.ssh/id_ed25519" \
    "$DST/home/drac" "$DST/home/drac/.ssh" | tee -a "$LOG"
  [ "$(sudo -n stat -c %a "$DST/root")" = "700" ] || { echo "FATAL: /root mode wrong" | tee -a "$LOG"; exit 1; }
  [ "$(sudo -n stat -c %a "$DST/home/drac")" = "755" ] || { echo "FATAL: /home/drac mode wrong" | tee -a "$LOG"; exit 1; }

  # Pack the initramfs. find|cpio runs under sudo: the .ssh and
  # /etc/dropbear dirs are 0700 root-owned (dropbear requires it),
  # so an unprivileged find cannot descend into them (found
  # 2026-11-26: the first pack died on Permission denied). gzip
  # runs as the user, so the output file stays user-owned.
  mkdir -p "$OUT"
  echo "rootfs-p5m6 entries: $(sudo -n find "$DST" | wc -l), size: $(sudo -n du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( sudo -n sh -c "cd \"$DST\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-p5m6-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  # The packed archive is the truth: assert the SSH test keys made
  # it in (a staging-only check missed the missing key once already).
  zcat "$OUT/initramfs-p5m6-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -q 'root/\.ssh/id_ed25519$' \
    || { echo "FATAL: id_ed25519 missing from packed initramfs" | tee -a "$LOG"; exit 1; }
  zcat "$OUT/initramfs-p5m6-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -q 'root/\.ssh/id_dropbear$' \
    || { echo "FATAL: id_dropbear missing from packed initramfs" | tee -a "$LOG"; exit 1; }
  echo "packed initramfs contains /root/.ssh/id_ed25519 + id_dropbear" | tee -a "$LOG"
  echo "initramfs-p5m6: $(du -h "$OUT/initramfs-p5m6-6.18.65-dracos.cpio.gz" | cut -f1)" | tee -a "$LOG"
  echo "=== rootfs-p5m6 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
