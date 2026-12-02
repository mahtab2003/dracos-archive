#!/bin/bash
# Phase 13 M7 gate — cybersecurity review (read-only; the only writes are
# the log itself and a temp extraction under /tmp, deleted at the end).
# Run on the VPS: bash build/phase13/p13m7-secreview.sh 2>&1 | tee build/phase13/p13m7-secreview.log
set -u
cd ~/dracos || exit 1
echo "=== P13M7 security review $(date -u '+%F %T UTC') ==="
echo "--- A. tree identity ---"
md5sum Cargo.lock
git -C ~/workspace 2>/dev/null status --porcelain 2>/dev/null | head -3
git status --porcelain 2>/dev/null | head -5 || echo "(no git repo on VPS)"
echo "--- B. secrets scan: Phase 13 crates + phase13 scripts ---"
P13="dracdesk dracicons draccalc-gui dracedit-gui dracimage-gui dracarchive-gui dractask-gui draclog-gui dracdisk-gui dracupdate-gui dracbackup-gui dracnet-gui dracnotify-gui drackey-gui draccal-gui draccontacts-gui dracclip-gui dracfont-gui dracshot-gui dracmedia-gui dracpdf-gui"
for c in $P13; do
  grep -rnI -E 'BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY|api[_-]?key\s*=\s*"[^"]{4,}|password\s*=\s*"[^"]+"|secret\s*=\s*"[^"]{4,}"' crates/$c/src 2>/dev/null
done
echo "(B1 done — hits above, if any)"
echo "--- B2. private-key / credential files in the repo tree (excl. target) ---"
find crates build docs -path '*/target/*' -prune -o \( -name 'id_*' -o -name '*_host_key*' -o -name '*.pem' -o -name '.keys' \) -print 2>/dev/null | grep -v '^$' || true
echo "(B2 done)"
echo "--- B3. test-password fixtures in Phase 13 crates (must be test-only) ---"
for c in $P13; do
  grep -rnI -i -E 'test[_-]?password|hunter2|password123|let .*password.*=.*"[a-z]' crates/$c/src 2>/dev/null | head -5
done
echo "(B3 done)"
echo "--- C. setuid/setgid/world-writable in the sysroot tree ---"
find sysroot \( -perm -4000 -o -perm -2000 -o -perm -0002 \) -printf '%m %u:%g %p\n' 2>/dev/null | sort > /tmp/p13m7-sysroot-perms.txt
echo "total flagged entries: $(wc -l < /tmp/p13m7-sysroot-perms.txt)"
echo "setuid files: $(awk '$1 ~ /^4/ {c++} END {print c+0}' /tmp/p13m7-sysroot-perms.txt)"
echo "world-writable FILES: $(find sysroot -type f -perm -0002 2>/dev/null | wc -l)"
echo "world-writable DIRS: $(find sysroot -type d -perm -0002 2>/dev/null | wc -l)"
echo "setgid DIRS: $(find sysroot -type d -perm -2000 2>/dev/null | wc -l)"
echo "--- D. network use in Phase 13 crates ---"
for c in $P13; do
  grep -rn -E 'std::net|TcpStream|UdpSocket|TcpListener|reqwest|ureq|curl::' crates/$c/src 2>/dev/null
done
echo "(D done — hits above, if any)"
echo "--- E. unsafe blocks in Phase 13 crates ---"
for c in $P13; do
  n=$(grep -rn 'unsafe' crates/$c/src 2>/dev/null | wc -l); echo "$c: $n"
done
echo "--- F. guest image scan (initramfs-p13m7) ---"
IMG=images/x86_64/initramfs-p13m7-6.18.65-dracos.cpio.gz
md5sum $IMG
rm -rf /tmp/p13m7-secreview && mkdir -p /tmp/p13m7-secreview
(cd /tmp/p13m7-secreview && zcat ~/dracos/$IMG | cpio -id --quiet 2>/dev/null)
echo "entries: $(find /tmp/p13m7-secreview | wc -l)"
echo "setuid/setgid/world-writable FILES in image:"
find /tmp/p13m7-secreview -type f \( -perm -4000 -o -perm -2000 -o -perm -0002 \) -printf '%m %u:%g %p\n' 2>/dev/null
echo "(F1 done)"
echo "setgid DIRS in image: $(find /tmp/p13m7-secreview -type d -perm -2000 2>/dev/null | wc -l)"
echo "world-writable DIRS in image: $(find /tmp/p13m7-secreview -type d -perm -0002 2>/dev/null | wc -l)"
echo "ownership of top dirs:"
ls -ld /tmp/p13m7-secreview/bin /tmp/p13m7-secreview/etc /tmp/p13m7-secreview/usr /tmp/p13m7-secreview/sbin /tmp/p13m7-secreview/lib /tmp/p13m7-secreview/lib64 2>/dev/null
echo "/etc/shadow:"; ls -l /tmp/p13m7-secreview/etc/shadow 2>/dev/null || echo "(absent)"
echo "/etc/passwd:"; ls -l /tmp/p13m7-secreview/etc/passwd 2>/dev/null || echo "(absent)"
echo "SSH material in image:"
find /tmp/p13m7-secreview \( -name 'id_*' -o -name '*_host_key*' -o -name 'authorized_keys' -o -name 'dropbear*' \) 2>/dev/null
echo "(F2 done — hits above, if any)"
echo "drac home:"; ls -la /tmp/p13m7-secreview/home/drac/ 2>/dev/null || echo "(no /home/drac)"
echo "GUI binaries in image:"
ls /tmp/p13m7-secreview/usr/bin/ | grep -c -E 'drac.*-gui|dracwm|dracdesk' || true
ls /tmp/p13m7-secreview/usr/bin/ | grep -E 'drac.*-gui|dracwm|dracdesk' | sort
echo "--- G. dracnotifyd socket + daemon surface (from source) ---"
grep -rn -E 'SOCKET|/run/dracnotify|UnixListener|SO_PEERCRED|peer_cred' crates/dracnotify/src crates/dracnotify-gui/src 2>/dev/null | head -20
echo "--- H. keychain vault crypto (from source) ---"
grep -rn -E 'PBKDF2|iterations|AES|ChaCha|argon2|scrypt' crates/drackey/src crates/drackey-gui/src 2>/dev/null | head -15
echo "--- I. archive extraction guards (from source) ---"
grep -rn -E 'traversal|\.\.|starts_with|canonicalize|escape' crates/dracarchive-gui/src/lib.rs 2>/dev/null | head -15
echo "--- J. image decode caps (from source) ---"
grep -n -E 'load_from_memory|decode\(\)|max_|limit|width|height' crates/dracimage-gui/src/lib.rs 2>/dev/null | head -15
echo "--- K. update index verification path (from source) ---"
grep -rn -E 'load_verified|verify|signature|parse-only|parse_only' crates/dracupdate-gui/src/lib.rs crates/dracstore-gui/src/lib.rs 2>/dev/null | head -15
rm -rf /tmp/p13m7-secreview /tmp/p13m7-sysroot-perms.txt
echo "=== P13M7-SECREVIEW-ALL-DONE ==="
