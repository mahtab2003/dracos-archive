#!/bin/bash
# Phase 7 M2 e2e: dracpam stacks + draclogin migration.
# Usage: build/phase7/m2-pam-e2e.sh [path-to-drac-coreutils] [path-to-draclogin]
#
# Runs as the invoking user (NOT sudo): the passwd tests exercise the
# non-root self-change path (the invoking uid is the fake `drac` user).
# sudo -n is used only for the draclogin runs, which need root for
# setuid + a private mount namespace. Never touches the live /etc:
# account state lives under a mktemp root via DRAC_ACCOUNT_ROOT, and
# draclogin sees it through bind mounts inside `unshare -m`.
#
# Exit 0 only when every check passes.
set -u
CU="$(readlink -f "${1:-./target/debug/drac-coreutils}")"
LOGIN="$(readlink -f "${2:-./target/debug/draclogin}")"
DRIVER="$(readlink -f build/phase7/m2-pty-driver.py)"
ROOT="$(mktemp -d /tmp/drac-m2-e2e.XXXXXX)"
export DRAC_ACCOUNT_ROOT="$ROOT"
export ROOT
PASS=0; FAIL=0
log() { echo "m2-e2e: $*"; }
check() { # check <desc> <cmd...>
    local desc="$1"; shift
    if "$@" >/tmp/m2-e2e.out 2>/tmp/m2-e2e.err; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (see /tmp/m2-e2e.out /tmp/m2-e2e.err)"
        cat /tmp/m2-e2e.out /tmp/m2-e2e.err | sed 's/^/    /'
    fi
}
check_out() { # check_out <desc> <file> <grep-pattern>
    local desc="$1" file="$2" pat="$3"
    if grep -q -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (missing '$pat' in $file)"
        sed 's/^/    /' "$file" 2>/dev/null
    fi
}
check_no_out() { # check_no_out <desc> <file> <grep-pattern>
    local desc="$1" file="$2" pat="$3"
    if ! grep -q -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (unexpected '$pat' in $file)"
    fi
}

MYUID="$(id -u)"
export MYUID
export DRIVER LOGIN
SHELL_MARKER="/tmp/drac-m2-shell-$$.sh"
trap 'rm -rf "$ROOT" "$SHELL_MARKER"' EXIT
mkdir -p "$ROOT/etc/skel" "$ROOT/run/draclog"
cp crates/dracpam/dracpam.conf "$ROOT/etc/dracpam.conf"
cat > "$SHELL_MARKER" <<'EOF'
#!/bin/sh
echo "LOGIN-OK-UID-$(id -u)"
exit 0
EOF
chmod +x "$SHELL_MARKER"

# Seed the account database with python crypt ($6$ hashes, known
# passwords): root "rootpass99", drac "correct horse battery staple".
# drac takes the invoking uid (the VPS user is uid 1001, NOT 1000 —
# hardcoding 1000/1001 here once produced a duplicate-uid fixture);
# locked/nopass use high uids that cannot collide with it. Every
# user's shell is the marker script: a draclogin outcome is only
# observable when the shell runs (a /bin/dracsh exec failure would
# look exactly like an auth refusal). `locked2` stays locked for the
# whole run — `locked` is the root-passwd target, and setting its
# password UNLOCKS it.
LOCKED_UID=60001
NOPASS_UID=60002
LOCKED2_UID=60003
python3 - "$ROOT" "$MYUID" "$SHELL_MARKER" "$LOCKED_UID" "$NOPASS_UID" "$LOCKED2_UID" <<'PYEOF'
import crypt, sys
root, uid, shell, locked_uid, nopass_uid, locked2_uid = sys.argv[1:7]
passwd = (
    f"root:x:0:0:root:/root:{shell}\n"
    f"drac:x:{uid}:{uid}:dracOS test user:/home/drac:{shell}\n"
    f"locked:x:{locked_uid}:{locked_uid}:Locked:/home/locked:{shell}\n"
    f"nopass:x:{nopass_uid}:{nopass_uid}:NoPass:/home/nopass:{shell}\n"
    f"locked2:x:{locked2_uid}:{locked2_uid}:Locked2:/home/locked2:{shell}\n"
)
shadow = (
    f"root:{crypt.crypt('rootpass99', crypt.mksalt(crypt.METHOD_SHA512))}:20000:0:99999:7:::\n"
    f"drac:{crypt.crypt('correct horse battery staple', crypt.mksalt(crypt.METHOD_SHA512))}:20000:0:99999:7:::\n"
    "locked:!:20000:0:99999:7:::\n"
    "nopass::20000:0:99999:7:::\n"
    "locked2:!:20000:0:99999:7:::\n"
)
group = f"root:x:0:\ndrac:x:{uid}:\nwheel:x:10:drac,root\n"
open(root + "/etc/passwd", "w").write(passwd)
open(root + "/etc/shadow", "w").write(shadow)
open(root + "/etc/group", "w").write(group)
PYEOF

# --- passwd applet via the dracpam `passwd` service (self-change) ---
# pty driver: passwords are consumed in prompt order.
check "passwd self-change (correct current)" python3 "$DRIVER" \
    "correct horse battery staple" "brand new password phrase" "brand new password phrase" \
    -- "$CU" passwd
check "new hash verifies (python crypt)" python3 - <<'PYEOF'
import crypt, os
root = os.environ["DRAC_ACCOUNT_ROOT"]
line = [l for l in open(root + "/etc/shadow") if l.startswith("drac:")][0]
h = line.split(":")[1]
assert crypt.crypt("brand new password phrase", h) == h, "hash mismatch"
assert crypt.crypt("correct horse battery staple", h) != h, "old password still works"
PYEOF
check "passwd self-change wrong current refused" bash -c \
    "! python3 $DRIVER 'wrong password' 'another fresh phrase' 'another fresh phrase' -- $CU passwd >/tmp/m2-e2e.out 2>&1"
check "hash unchanged after wrong-current refusal" python3 - <<'PYEOF'
import crypt, os
root = os.environ["DRAC_ACCOUNT_ROOT"]
line = [l for l in open(root + "/etc/shadow") if l.startswith("drac:")][0]
h = line.split(":")[1]
assert crypt.crypt("brand new password phrase", h) == h
PYEOF
check "passwd self-change short new refused" bash -c \
    "! python3 $DRIVER 'brand new password phrase' 'short' 'short' -- $CU passwd >/tmp/m2-e2e.out 2>&1"
check "passwd self-change new==username refused" bash -c \
    "! python3 $DRIVER 'brand new password phrase' 'drac' 'drac' -- $CU passwd >/tmp/m2-e2e.out 2>&1"
check "passwd self-change mismatched retype refused" bash -c \
    "! python3 $DRIVER 'brand new password phrase' 'mismatched phrase one' 'mismatched phrase two' -- $CU passwd >/tmp/m2-e2e.out 2>&1"
# Root sets another user's password (no current-password proof).
# This UNLOCKS the account (hash "!" becomes a real $6$ hash) and the
# save rewrites shadow root-owned 0600, so hand the tree back to the
# invoking user afterwards — later non-root reads (and the .pwd.lock)
# must keep working.
check "root passwd locked succeeds" python3 "$DRIVER" \
    "locked user password phrase" "locked user password phrase" \
    -- sudo -n env DRAC_ACCOUNT_ROOT="$ROOT" "$CU" passwd locked
check "shadow handed back to invoking user" sudo -n chown -R "$(id -u):$(id -g)" "$ROOT"
check "passwd -S locked shows P (unlocked by the set)" bash -c \
    "$CU passwd -S locked | grep -q '^locked P '"
check "locked shadow hash verifies" python3 - <<'PYEOF'
import crypt, os
root = os.environ["DRAC_ACCOUNT_ROOT"]
line = [l for l in open(root + "/etc/shadow") if l.startswith("locked:")][0]
h = line.split(":")[1]
assert crypt.crypt("locked user password phrase", h) == h
PYEOF
# minlen= from the config is honoured by the password facility.
sed -i 's/^passwd[[:space:]]\+password[[:space:]]\+required[[:space:]]\+pam_unix.so.*/passwd     password  required   pam_unix.so minlen=12/' "$ROOT/etc/dracpam.conf"
check "minlen=12 rejects 10-char new password" bash -c \
    "! python3 $DRIVER 'brand new password phrase' 'ten_chars!' 'ten_chars!' -- $CU passwd >/tmp/m2-e2e.out 2>&1"
check "minlen=12 accepts 12-char new password" python3 "$DRIVER" \
    "brand new password phrase" "twelve_chars" "twelve_chars" \
    -- "$CU" passwd
cp crates/dracpam/dracpam.conf "$ROOT/etc/dracpam.conf"
# Malformed config fails closed for password changes too.
echo "login auth bogus pam_unix.so" > "$ROOT/etc/dracpam.conf"
check "malformed config refuses passwd change" bash -c \
    "! python3 $DRIVER 'twelve_chars' 'another fresh phrase' 'another fresh phrase' -- $CU passwd >/tmp/m2-e2e.out 2>&1"
cp crates/dracpam/dracpam.conf "$ROOT/etc/dracpam.conf"

# --- draclogin via a private mount namespace ---
# The fake /etc (and a scratch /run for the log) are bind-mounted over
# the live ones inside `unshare -m`; nothing on the host changes.
login_run() { # login_run <user> <password> — transcript to /tmp/m2-login.out, exit code in $?
    local user="$1" pw="$2"
    python3 "$DRIVER" "$pw" -- sudo -n unshare -m bash -c \
        "mount --make-rprivate /; mount --bind $ROOT/etc /etc; mount --bind $ROOT/run /run; exec $LOGIN $user" \
        >/tmp/m2-login.out 2>/tmp/m2-login.err
    return $?
}
export -f login_run
check "draclogin drac correct password" bash -c \
    'login_run drac "twelve_chars" && grep -q "LOGIN-OK-UID-'"$MYUID"'" /tmp/m2-login.out'
check "draclogin drac wrong password refused" bash -c \
    '! login_run drac "wrong password" && ! grep -q "LOGIN-OK" /tmp/m2-login.out'
check "draclogin locked2 refused (stays locked all run)" bash -c \
    '! login_run locked2 "anything" && ! grep -q "LOGIN-OK" /tmp/m2-login.out'
check "draclogin nopass refused (no nullok in v1)" bash -c \
    '! login_run nopass "" && ! grep -q "LOGIN-OK" /tmp/m2-login.out'
check "draclogin unknown user prompts once then refuses" bash -c \
    '! login_run ghost "anything" && [ "$(grep -c "Password:" /tmp/m2-login.out)" = 1 ]'
# /etc/nologin blocks non-root, exempts root.
echo "System maintenance." > "$ROOT/etc/nologin"
check "draclogin drac refused while nologin present" bash -c \
    '! login_run drac "twelve_chars" && ! grep -q "LOGIN-OK" /tmp/m2-login.out'
check "draclogin root allowed while nologin present" bash -c \
    'login_run root "rootpass99" && grep -q "LOGIN-OK-UID-0" /tmp/m2-login.out'
rm -f "$ROOT/etc/nologin"
# Malformed config fails closed; missing config falls back to the
# built-in default stack.
echo "login auth bogus pam_unix.so" > "$ROOT/etc/dracpam.conf"
check "draclogin refused on malformed config" bash -c \
    '! login_run drac "twelve_chars" && ! grep -q "LOGIN-OK" /tmp/m2-login.out'
cp crates/dracpam/dracpam.conf "$ROOT/etc/dracpam.conf"
rm -f "$ROOT/etc/dracpam.conf"
check "draclogin works with missing config (built-in default)" bash -c \
    'login_run drac "twelve_chars" && grep -q "LOGIN-OK-UID-'"$MYUID"'" /tmp/m2-login.out'
cp crates/dracpam/dracpam.conf "$ROOT/etc/dracpam.conf"

echo "M2-PAM-E2E: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
