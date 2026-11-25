#!/bin/bash
# dracOS Phase 3 M4c — assemble the Core rootfs with dracsh as the login
# shell and drac-coreutils replacing the busybox applets it implements,
# PLUS bash 5.3 (built from source, M4c) as /bin/bash with the terminfo
# database readline needs. /bin/sh stays dracsh (the plan's default
# shell); bash is the compatibility package, available as /bin/bash.
#
# Base is the Phase 1 rootfs (busybox + kernel modules); on top of it this
# installs the sysroot-linked (glibc 2.44) Rust binaries from
# ~/dracos/target-sysroot/release, the sysroot runtime libs, the shipped
# unit files, and test-only account data (passwordless user `drac`; root
# password "dracos", test image only). dracinit replaces the Phase 1 /init
# shell script as PID 1.
#
# Busybox is NOT removed: it stays as /bin/busybox with its remaining
# applet symlinks (mount, sed, tar, vi, …) for the applets drac-coreutils
# does not implement yet. Every applet drac-coreutils DOES implement gets
# its /bin symlink repointed from busybox to drac-coreutils (list taken
# from `drac-coreutils --list`, run under the sysroot loader). /bin/sh
# points at dracsh; /bin/ash stays busybox.
#
# Usage: build-rootfs-m4c.sh build   (foreground, light; ~1 min)
set -uo pipefail
cd ~/dracos/build/phase3
SRC=~/dracos/rootfs/x86_64
DST=~/dracos/rootfs-m4c/x86_64
OUT=~/dracos/images/x86_64
BIN=~/dracos/target-sysroot/release
SYSROOT=~/dracos/sysroot/x86_64
UNITS=~/dracos/etc/dracinit/services
PARITY=$PWD/parity-m4b.sh
BASHCORPUS=$PWD/bash-corpus-m4c.sh
BASHSTAGE=$PWD/staging/bash-5.3
LOG=$PWD/rootfs-m4c-x86_64.log
ROOTPW="dracos"   # test image only; Phase 7 (PAM) replaces this policy

build() {
  [ -d "$SRC" ] || { echo "Phase 1 rootfs missing ($SRC)"; exit 1; }
  [ -x "$SRC/bin/busybox" ] || { echo "busybox not installed in Phase 1 rootfs"; exit 1; }
  for b in dracinit dracgetty draclogin dracdev draclog dracsh drac-coreutils; do
    [ -x "$BIN/$b" ] || { echo "sysroot binary missing: $BIN/$b (run build-sysroot.sh build)"; exit 1; }
  done
  [ -f "$UNITS/multi-user.target" ] || { echo "unit files missing ($UNITS)"; exit 1; }
  [ -f "$PARITY" ] || { echo "parity script missing ($PARITY)"; exit 1; }
  [ -x "$BASHSTAGE/usr/bin/bash" ] || { echo "staged bash missing ($BASHSTAGE/usr/bin/bash — run build-bash.sh bash)"; exit 1; }
  [ -f "$BASHCORPUS" ] || { echo "bash corpus missing ($BASHCORPUS)"; exit 1; }
  which cpio gzip python3 readelf >/dev/null 2>&1 || { echo "cpio/gzip/python3/readelf missing"; exit 1; }

  echo "=== rootfs-m4c build started $(date -u +%FT%TZ) ===" | tee "$LOG"

  # Fresh staging copy (dracOS artefact; the Phase 1 rootfs is untouched).
  rm -rf "$DST"
  mkdir -p "$(dirname "$DST")"
  cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from Phase 1 rootfs: $(find "$DST" | wc -l) entries" | tee -a "$LOG"

  # /tmp must be world-writable + sticky (standard Unix semantics).
  # The staging copy inherits the build host's 2775 mode (owner uid
  # 1001), which locks out the non-root test user drac: dracsh heredocs
  # live in /tmp/dracsh-heredoc-* and the parity corpus works in
  # /tmp/parity, so both fail without this (found 2026-11-25: the first
  # parity run died at `mkdir /tmp/parity: Permission denied`).
  chmod 1777 "$DST/tmp"
  echo "tmp mode: $(stat -c %a "$DST/tmp")" | tee -a "$LOG"

  # Sysroot binaries: dracinit is PID 1 via /init; dracsh is the login
  # shell; drac-coreutils is the multicall binary; the rest in /sbin,
  # the draclog reader in /usr/bin.
  mkdir -p "$DST/sbin" "$DST/usr/bin" "$DST/etc/dracinit/services" \
           "$DST/run/draclog" "$DST/root" "$DST/home/drac" "$DST/lib64" "$DST/lib"
  cp "$BIN/dracinit" "$BIN/dracgetty" "$BIN/draclogin" "$BIN/dracdev" "$DST/sbin/"
  cp "$BIN/draclog" "$DST/usr/bin/"
  cp "$BIN/dracsh" "$DST/bin/dracsh"
  cp "$BIN/drac-coreutils" "$DST/usr/bin/drac-coreutils"
  cp "$BASHSTAGE/usr/bin/bash" "$DST/bin/bash"
  rm -f "$DST/init"
  ln -s /sbin/dracinit "$DST/init"
  echo "binaries installed:" | tee -a "$LOG"
  ls -l "$DST/sbin/dracinit" "$DST/sbin/dracgetty" "$DST/sbin/draclogin" "$DST/sbin/dracdev" \
        "$DST/usr/bin/draclog" "$DST/bin/dracsh" "$DST/usr/bin/drac-coreutils" "$DST/bin/bash" | awk '{print " ", $9, $5}' | tee -a "$LOG"

  # Sysroot runtime libs (glibc 2.44). The loader goes to /lib64
  # (PT_INTERP path) and the libs go to /lib64 too: upstream x86_64
  # glibc's compiled-in default search dirs are /lib64 + /usr/lib64
  # ONLY — /lib is NOT searched (found 2026-11-25: the first M4b boot
  # failed with "libcrypt.so.1: cannot open shared object file" even
  # though the lib was present in /lib; reproduced in chroot). The
  # Phase 2 image worked with libs in /lib only because the Debian
  # host loader also searches /lib. libgcc_s comes from the host
  # compiler runtime (it is not part of the glibc sysroot); libcrypt
  # comes from the sysroot libxcrypt install.
  cp -L "$SYSROOT/lib64/ld-linux-x86-64.so.2" "$DST/lib64/"
  copy_lib() { # $1 = soname; searches sysroot dirs, then host multiarch
    local soname="$1" src=""
    for d in "$SYSROOT/lib64" "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib"; do
      [ -e "$d/$soname" ] && { src="$d/$soname"; break; }
    done
    [ -n "$src" ] || { [ -e "/usr/lib/x86_64-linux-gnu/$soname" ] && src="/usr/lib/x86_64-linux-gnu/$soname"; }
    [ -n "$src" ] || { echo "MISSING runtime lib: $soname"; exit 1; }
    cp -L "$src" "$DST/lib64/"
    echo "  lib $soname <- $src" | tee -a "$LOG"
  }
  # Every NEEDED entry of every installed binary must be present in a
  # directory the sysroot loader searches by default (/lib64).
  for b in dracinit dracgetty draclogin dracdev draclog dracsh drac-coreutils bash; do
    case "$b" in dracinit|dracgetty|draclogin|dracdev) p="$DST/sbin/$b";; draclog) p="$DST/usr/bin/$b";; dracsh|bash) p="$DST/bin/$b";; *) p="$DST/usr/bin/$b";; esac
    for lib in $(readelf -d "$p" | awk '/NEEDED/ {gsub(/[][]/, "", $5); print $5}'); do
      [ "$lib" = "ld-linux-x86-64.so.2" ] && continue
      [ -e "$DST/lib64/$lib" ] || copy_lib "$lib"
    done
  done
  echo "runtime libs in /lib64: $(ls "$DST/lib64" | tr '\n' ' ')" | tee -a "$LOG"
  echo "loader: $(ls -l "$DST/lib64/ld-linux-x86-64.so.2" | awk '{print $5}') bytes" | tee -a "$LOG"
  # Sanity: every installed binary must resolve under the sysroot loader
  # with NO --library-path, in exactly the guest's conditions. A plain
  # host-side --list would resolve against the HOST /lib64 (wrong libs),
  # so run it inside a chroot of the staging root (sudo is passwordless
  # on the build VPS; -n fails loudly if that ever changes). chroot only
  # executes the loader in list mode + one dracsh echo; nothing is
  # modified.
  for b in dracinit dracgetty draclogin dracdev draclog dracsh drac-coreutils bash; do
    case "$b" in dracinit|dracgetty|draclogin|dracdev) p="/sbin/$b";; draclog) p="/usr/bin/$b";; dracsh|bash) p="/bin/$b";; *) p="/usr/bin/$b";; esac
    sudo -n chroot "$DST" /lib64/ld-linux-x86-64.so.2 --list "$p" >/dev/null 2>"$LOG.ldd" || { echo "chroot loader check failed for $b:"; cat "$LOG.ldd"; exit 1; }
  done
  sudo -n chroot "$DST" /bin/dracsh -c 'echo M4B-CHROOT-DRACSH-OK' 2>"$LOG.chroot" | grep -q M4B-CHROOT-DRACSH-OK || { echo "chroot dracsh smoke test failed:"; cat "$LOG.chroot"; exit 1; }
  echo "chroot loader check: all 8 binaries resolve with no --library-path; dracsh runs" | tee -a "$LOG"
  sudo -n chroot "$DST" /bin/bash -c 'echo M4C-CHROOT-BASH-OK; echo "bash $BASH_VERSION"' >"$LOG.chroot-bash" 2>&1
  grep -q M4C-CHROOT-BASH-OK "$LOG.chroot-bash" || { echo "chroot bash smoke test failed:"; cat "$LOG.chroot-bash"; exit 1; }
  grep '^bash ' "$LOG.chroot-bash" | tee -a "$LOG"

  # Terminfo database for bash/readline (M4c). The host's /lib/terminfo
  # is architecture-independent data (compiled terminfo entries, 228K);
  # it goes to /usr/share/terminfo, one of ncurses' compiled-in
  # default search dirs. Without it, interactive bash has no entry for
  # the terminal type and readline line editing is disabled.
  mkdir -p "$DST/usr/share/terminfo"
  cp -a /lib/terminfo/. "$DST/usr/share/terminfo/" || { echo "terminfo copy failed"; exit 1; }
  echo "terminfo entries: $(find "$DST/usr/share/terminfo" -type f | wc -l) files" | tee -a "$LOG"

  # Applet symlinks: every applet drac-coreutils implements is repointed
  # from busybox to drac-coreutils; the rest stay busybox.
  APPLETS=$("$SYSROOT/lib64/ld-linux-x86-64.so.2" --library-path "$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib" "$BIN/drac-coreutils" --list)
  [ -n "$APPLETS" ] || { echo "drac-coreutils --list returned nothing"; exit 1; }
  N=0; STILL_BUSYBOX=0
  for a in $APPLETS; do
    [ "$a" = "drac-coreutils" ] && continue
    ln -sf /usr/bin/drac-coreutils "$DST/bin/$a"
    N=$((N+1))
  done
  echo "applets repointed to drac-coreutils: $N" | tee -a "$LOG"
  echo "applets: $APPLETS" | tee -a "$LOG"
  for link in "$DST/bin/"* "$DST/sbin/"* "$DST/usr/bin/"*; do
    [ -L "$link" ] || continue
    t=$(readlink "$link")
    [ "$t" = "busybox" ] && STILL_BUSYBOX=$((STILL_BUSYBOX+1))
  done
  echo "symlinks still pointing at busybox: $STILL_BUSYBOX (busybox retained for unimplemented applets)" | tee -a "$LOG"

  # /bin/sh is dracsh now; /bin/ash stays busybox.
  ln -sf /bin/dracsh "$DST/bin/sh"
  echo "sh -> $(readlink "$DST/bin/sh"); ash -> $(readlink "$DST/bin/ash")" | tee -a "$LOG"

  # Unit files (shipped in the repo, parsed by dracinit at boot).
  cp "$UNITS"/*.service "$UNITS"/*.target "$DST/etc/dracinit/services/"
  echo "units: $(ls "$DST/etc/dracinit/services" | tr '\n' ' ')" | tee -a "$LOG"

  # Account data (test image only — see header). Login shell is dracsh.
  cat > "$DST/etc/passwd" <<'EOF'
root:x:0:0:root:/root:/bin/dracsh
drac:x:1000:1000:dracOS test user:/home/drac:/bin/dracsh
EOF
  HASH=$(python3 -c "import crypt; print(crypt.crypt('$ROOTPW', crypt.mksalt(crypt.METHOD_SHA512)))")
  [ -n "$HASH" ] || { echo "failed to hash root password"; exit 1; }
  cat > "$DST/etc/shadow" <<EOF
root:$HASH:20000:0:99999:7:::
drac::20000:0:99999:7:::
EOF
  cat > "$DST/etc/group" <<'EOF'
root:x:0:
drac:x:1000:
EOF
  chmod 644 "$DST/etc/passwd" "$DST/etc/group"
  chmod 600 "$DST/etc/shadow"
  printf '/bin/dracsh\n/bin/sh\n/bin/bash\n' > "$DST/etc/shells"
  chmod 644 "$DST/etc/shells"
  echo "dracOS 0.3.0 (Phase 3) test image" > "$DST/etc/hostname"
  printf 'dracOS 0.3.0 (Phase 3) test image\n\n' > "$DST/etc/issue"
  echo "accounts: root (passworded, test-only) + drac (passwordless), shell /bin/dracsh" | tee -a "$LOG"

  # In-guest parity corpus (run by test-m4b-boot.py after login).
  cp "$PARITY" "$DST/root/parity-m4b.sh"
  chmod 755 "$DST/root/parity-m4b.sh"
  echo "parity script installed: /root/parity-m4b.sh" | tee -a "$LOG"
  cp "$BASHCORPUS" "$DST/root/bash-corpus-m4c.sh"
  chmod 755 "$DST/root/bash-corpus-m4c.sh"
  echo "bash corpus installed: /root/bash-corpus-m4c.sh" | tee -a "$LOG"

  # Pack the initramfs.
  mkdir -p "$OUT"
  echo "rootfs-m4c entries: $(find "$DST" | wc -l), size: $(du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( cd "$DST" && find . -print0 | cpio --null -o --format=newc 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-m4c-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  echo "initramfs-m4c: $(du -h "$OUT/initramfs-m4c-6.18.65-dracos.cpio.gz" | cut -f1)" | tee -a "$LOG"
  ls -l "$OUT"
  echo "=== rootfs-m4c build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
