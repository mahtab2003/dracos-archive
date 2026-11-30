#!/bin/bash
# dracOS Phase 10 M5 — normalize a rootfs staging tree's ownership
# and permissions before it is packed (initramfs cpio or Pi ext4
# image). Shared by build-rootfs-{i686,aarch64,armv7}.sh.
#
# WHY (M5 security review, 2026-12-01): the staging trees were
# built as the unprivileged VPS user under a setgid parent with
# umask 002, so they shipped as ubuntu:ubuntu (uid 1000) 2775 —
# /bin, /sbin, /lib, /lib64, /usr and /etc all owned by uid 1000
# with group+owner write. In the guest uid 1000 IS drac, so the
# unprivileged drac user could write /bin, /sbin, /usr/bin, /lib
# and /etc — replace system binaries and, via directory write,
# replace /etc/shadow itself (its 0600 file mode does not protect
# it when the directory is writable). The same defect is in the
# x86_64 staging (rootfs/x86_64) and therefore the Phase 9 live
# ISO — project-wide debt, recorded in the Phase 10 report; this
# script fixes every arch built from here on.
#
# RULES (standard rootfs ownership):
#   everything root:root, except /home/drac (1000:1000);
#   dirs 0755, except /tmp + /var/tmp (1777), /root + /root/.ssh
#   + /home/drac/.ssh (0700); files 0644, or 0755 when any exec
#   bit is set; NO setuid/setgid bits anywhere;
#   /etc/shadow + /etc/gshadow 0600, /etc/passwd + /etc/group 0644;
#   /home/drac/.ssh/authorized_keys 0600.
# Also removes the Phase 5 test scripts that rode along in /root
# (bash-corpus-m4c.sh, parity-m4b.sh) — test artefacts, not product.
#
# The script VERIFIES after normalizing and exits non-zero on any
# violation, so a bad tree fails the build instead of shipping.
#
# Usage: normalize-rootfs.sh <staging-dir>
# Must run as a user with passwordless sudo (the VPS ubuntu user).
set -euo pipefail

DST="${1:-}"
[ -n "$DST" ] || { echo "usage: $0 <staging-dir>"; exit 2; }
[ -d "$DST" ] || { echo "normalize-rootfs: no such dir: $DST"; exit 2; }

fail=0
check() { # check <desc> <test...>
    local desc="$1"; shift
    if "$@"; then echo "NORMALIZE-OK $desc"; else echo "NORMALIZE-FAIL $desc"; fail=1; fi
}

echo "normalize-rootfs: $DST"

# 1. Drop test artefacts that rode along in /root (Phase 5 scripts).
sudo -n rm -f "$DST/root/bash-corpus-m4c.sh" "$DST/root/parity-m4b.sh" 2>/dev/null || true

# 2. Ownership: everything root, except drac's home.
sudo -n chown -R 0:0 "$DST"
if [ -d "$DST/home/drac" ]; then
    sudo -n chown -R 1000:1000 "$DST/home/drac"
fi

# 3. Strip every setuid/setgid bit (files AND directories).
sudo -n find "$DST" \( -perm -4000 -o -perm -2000 \) -exec chmod a-s {} + 2>/dev/null || true

# 4. Modes: dirs 0755, files 0644 / 0755 by exec bit.
sudo -n find "$DST" -type d -exec chmod 0755 {} +
sudo -n find "$DST" -type f -perm /111 -exec chmod 0755 {} +
sudo -n find "$DST" -type f ! -perm /111 -exec chmod 0644 {} +

# 5. Special modes.
[ -d "$DST/tmp" ] && sudo -n chmod 1777 "$DST/tmp"
[ -d "$DST/var/tmp" ] && sudo -n chmod 1777 "$DST/var/tmp"
[ -d "$DST/root" ] && sudo -n chmod 0700 "$DST/root"
[ -d "$DST/root/.ssh" ] && sudo -n chmod 0700 "$DST/root/.ssh"
[ -d "$DST/home/drac/.ssh" ] && sudo -n chmod 0700 "$DST/home/drac/.ssh"
[ -f "$DST/etc/shadow" ] && sudo -n chmod 0600 "$DST/etc/shadow"
[ -f "$DST/etc/gshadow" ] && sudo -n chmod 0600 "$DST/etc/gshadow"
[ -f "$DST/etc/passwd" ] && sudo -n chmod 0644 "$DST/etc/passwd"
[ -f "$DST/etc/group" ] && sudo -n chmod 0644 "$DST/etc/group"
[ -f "$DST/home/drac/.ssh/authorized_keys" ] && sudo -n chmod 0600 "$DST/home/drac/.ssh/authorized_keys"
if [ -d "$DST/root/.ssh" ]; then
    sudo -n find "$DST/root/.ssh" -type f -exec chmod 0600 {} + 2>/dev/null || true
fi

# 6. Verify — any violation fails the build.
echo "normalize-rootfs: verifying $DST"
n_suid=$(sudo -n find "$DST" \( -perm -4000 -o -perm -2000 \) 2>/dev/null | wc -l)
check "0 setuid/setgid entries (found $n_suid)" [ "$n_suid" = "0" ]
for d in bin sbin lib lib64 usr etc; do
    [ -d "$DST/$d" ] || continue
    got=$(sudo -n stat -c '%u:%g:%a' "$DST/$d")
    check "/$d is 0:0:755 (got $got)" [ "$got" = "0:0:755" ]
done
[ -d "$DST/tmp" ] && check "/tmp is 0:0:1777 (got $(sudo -n stat -c '%u:%g:%a' "$DST/tmp"))" \
    [ "$(sudo -n stat -c '%u:%g:%a' "$DST/tmp")" = "0:0:1777" ]
[ -d "$DST/root" ] && check "/root is 0:0:700 (got $(sudo -n stat -c '%u:%g:%a' "$DST/root"))" \
    [ "$(sudo -n stat -c '%u:%g:%a' "$DST/root")" = "0:0:700" ]
if [ -d "$DST/home/drac" ]; then
    check "/home/drac is 1000:1000:755 (got $(sudo -n stat -c '%u:%g:%a' "$DST/home/drac"))" \
        [ "$(sudo -n stat -c '%u:%g:%a' "$DST/home/drac")" = "1000:1000:755" ]
fi
if [ -f "$DST/etc/shadow" ]; then
    check "/etc/shadow is 0:0:600 (got $(sudo -n stat -c '%u:%g:%a' "$DST/etc/shadow"))" \
        [ "$(sudo -n stat -c '%u:%g:%a' "$DST/etc/shadow")" = "0:0:600" ]
fi
check "test scripts gone from /root" test ! -e "$DST/root/bash-corpus-m4c.sh" -a ! -e "$DST/root/parity-m4b.sh"
n_dirs=$(sudo -n find "$DST" -type d 2>/dev/null | wc -l)
n_files=$(sudo -n find "$DST" -type f 2>/dev/null | wc -l)
echo "normalize-rootfs: $n_dirs dirs, $n_files files normalized"

if [ "$fail" -ne 0 ]; then
    echo "NORMALIZE-RESULT FAIL"
    exit 1
fi
echo "NORMALIZE-RESULT OK"
