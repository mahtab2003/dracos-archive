#!/bin/bash
# Phase 7 M1 e2e: account tools against a fake root.
# Usage: build/phase7/m1-account-e2e.sh [path-to-drac-coreutils]
# Exit 0 only when every check passes. Never touches the live /etc:
# all state lives under a mktemp root via DRAC_ACCOUNT_ROOT.
set -u
BIN="${1:-./target/debug/drac-coreutils}"
ROOT="$(mktemp -d /tmp/drac-m1-e2e.XXXXXX)"
export DRAC_ACCOUNT_ROOT="$ROOT"
PASS=0; FAIL=0
log() { echo "m1-e2e: $*"; }
check() { # check <desc> <cmd...>
    local desc="$1"; shift
    if "$@" >/tmp/m1-e2e.out 2>/tmp/m1-e2e.err; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (see /tmp/m1-e2e.out /tmp/m1-e2e.err)"
        cat /tmp/m1-e2e.out /tmp/m1-e2e.err | sed 's/^/    /'
    fi
}
check_file() { # check_file <desc> <file> <grep-pattern>
    local desc="$1" file="$2" pat="$3"
    if grep -q -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (missing '$pat' in $file)"
        sed 's/^/    /' "$file" 2>/dev/null
    fi
}
check_no_file() { # check_no_file <desc> <file> <grep-pattern>
    local desc="$1" file="$2" pat="$3"
    if ! grep -q -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (unexpected '$pat' in $file)"
    fi
}

trap 'rm -rf "$ROOT"' EXIT
mkdir -p "$ROOT/etc/skel"
echo "skel-data" > "$ROOT/etc/skel/.welcome"
# Seed with the live image's account files (Phase 6 rootfs).
cat > "$ROOT/etc/passwd" <<'EOF'
root:x:0:0:root:/root:/bin/dracsh
drac:x:1000:1000:dracOS test user:/home/drac:/bin/dracsh
nobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin
EOF
cat > "$ROOT/etc/shadow" <<'EOF'
root:$6$dOF4PvhUJ8H4fzjX$utembSiToY/KTayG2h9LwuTE.2jpkSA8.KZAXvGf7gnoP96AWGkVv7thDTB5V9cVpA30c8/UaY32Zwi74aKKG/:20000:0:99999:7:::
drac::20000:0:99999:7:::
locked:!:20000:0:99999:7:::
EOF
cat > "$ROOT/etc/group" <<'EOF'
root:x:0:
drac:x:1000:
wheel:x:10:drac,root
EOF

CU="$BIN"
check "useradd alice -m" "$CU" useradd -m -c "Alice Liddell" alice
check_file "alice in passwd (uid 1001, home, shell)" "$ROOT/etc/passwd" "alice:x:1001:1001:Alice Liddell:/home/alice:/bin/dracsh"
check_file "alice locked in shadow" "$ROOT/etc/shadow" "^alice:!:[0-9]*:0:99999:7:::$"
check_file "alice private group" "$ROOT/etc/group" "^alice:x:1001:$"
check "alice home created" test -d "$ROOT/home/alice"
check "skel copied into home" test -f "$ROOT/home/alice/.welcome"
check "useradd duplicate rejected" bash -c "! $CU useradd alice"
check "useradd bad name rejected" bash -c "! $CU useradd 'Bad Name'"
check "groupadd devs" "$CU" groupadd devs
check_file "devs gid 1002" "$ROOT/etc/group" "^devs:x:1002:$"
check "useradd bob -G devs,wheel" "$CU" useradd -G devs,wheel bob
check_file "bob in devs + wheel" "$ROOT/etc/group" "^devs:x:1002:bob$"
check_file "bob in wheel" "$ROOT/etc/group" "^wheel:x:10:drac,root,bob$"
check "usermod -l alice alice2" "$CU" usermod -l alice2 alice
check_file "rename in passwd" "$ROOT/etc/passwd" "^alice2:x:1001:1001:"
check_no_file "old name gone from passwd" "$ROOT/etc/passwd" "^alice:"
check_file "rename in shadow" "$ROOT/etc/shadow" "^alice2:!:"
check_file "rename in private group" "$ROOT/etc/group" "^alice2:x:1001:$"
check "usermod -L bob locks" "$CU" usermod -L bob
check_file "bob locked" "$ROOT/etc/shadow" "^bob:!:"
check "usermod -U bob fails (no password to unlock with)" bash -c "! $CU usermod -U bob"
check "passwd -S alice2 shows L" bash -c "$CU passwd -S alice2 | grep -q '^alice2 L '"
check "passwd -l bob is idempotent" "$CU" passwd -l bob
check "passwd -S bob shows L" bash -c "$CU passwd -S bob | grep -q '^bob L '"
check "passwd -S drac shows NP" bash -c "$CU passwd -S drac | grep -q '^drac NP '"
check "passwd -S unknown user fails" bash -c "! $CU passwd -S ghost"

# Interactive password set via a pty (also exercises read_password_tty).
check "passwd sets alice2 password via pty" python3 - "$CU" <<'PYEOF'
import pty, os, sys, select
cu = sys.argv[1]
pw = "correct horse battery staple"
pid, fd = pty.fork()
if pid == 0:
    os.environ["DRAC_ACCOUNT_ROOT"] = os.environ["DRAC_ACCOUNT_ROOT"]
    os.execv(cu, [cu, "passwd", "alice2"])
out = b""
def drain():
    global out
    while True:
        r, _, _ = select.select([fd], [], [], 5)
        if not r:
            break
        try:
            chunk = os.read(fd, 4096)
        except OSError:
            break
        if not chunk:
            break
        out += chunk
        if b"New password:" in out and out.count(b"password:") == 1:
            os.write(fd, (pw + "\n").encode())
        elif b"Retype new password:" in out:
            os.write(fd, (pw + "\n").encode())
            break
drain()
_, status = os.waitpid(pid, 0)
sys.exit(0 if os.waitstatus_to_exitcode(status) == 0 else 1)
PYEOF
check "alice2 shadow hash verifies (python crypt)" python3 - <<'PYEOF'
import crypt, os
root = os.environ["DRAC_ACCOUNT_ROOT"]
line = [l for l in open(root + "/etc/shadow") if l.startswith("alice2:")][0]
h = line.split(":")[1]
assert h.startswith("$6$"), h
assert crypt.crypt("correct horse battery staple", h) == h, "hash mismatch"
assert crypt.crypt("wrong password", h) != h
PYEOF
check "passwd -S alice2 shows P after set" bash -c "$CU passwd -S alice2 | grep -q '^alice2 P '"
check "passwd -d alice2 clears password" "$CU" passwd -d alice2
check "passwd -S alice2 shows NP after delete" bash -c "$CU passwd -S alice2 | grep -q '^alice2 NP '"

check "groupmod -n hackers devs" "$CU" groupmod -n hackers devs
check_file "hackers renamed" "$ROOT/etc/group" "^hackers:x:1002:bob$"
check "groupdel hackers" "$CU" groupdel hackers
check_no_file "hackers gone" "$ROOT/etc/group" "^hackers:"
check "groupdel primary group refused" bash -c "! $CU groupdel drac"
check "userdel -r alice2 removes home" "$CU" userdel -r alice2
check "alice2 home gone" bash -c "! test -e $ROOT/home/alice2"
check_no_file "alice2 gone from passwd" "$ROOT/etc/passwd" "^alice2:"
check_no_file "alice2 private group gone" "$ROOT/etc/group" "^alice2:"
check "userdel root refused" bash -c "! $CU userdel root"

# shred: overwrite + remove.
SECRET="$ROOT/secret.txt"
printf 'TOPSECRET-12345' > "$SECRET"
check "shred -n 2 -u removes file" "$CU" shred -n 2 -u -v "$SECRET"
check "shredded file gone" bash -c "! test -e $SECRET"
printf 'TOPSECRET-67890' > "$SECRET"
cp "$SECRET" "$ROOT/secret.orig"
check "shred without -u keeps file" "$CU" shred -n 1 "$SECRET"
check "shredded content differs from original" bash -c "! cmp -s $SECRET $ROOT/secret.orig"
check "shred refuses a directory" bash -c "! $CU shred $ROOT/home"

# Modes after a save: shadow 0600, passwd/group 0644.
check "shadow mode 0600" bash -c "[ \"$(stat -c %a $ROOT/etc/shadow)\" = 600 ]"
check "passwd mode 0644" bash -c "[ \"$(stat -c %a $ROOT/etc/passwd)\" = 644 ]"

echo "M1-ACCOUNT-E2E: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
