#!/bin/bash
# Phase 7 M5 e2e: audit log + dracpol.
# Usage: build/phase7/m5-audit-e2e.sh [drac-coreutils] [draclogin] [dracdo] [dracdod] [drackey] [dracpol] [draclog]
#
# Runs as the invoking user (NOT sudo except where noted): the
# passwd tests exercise the non-root self-change path (the invoking
# uid is the fake `drac` user). sudo -n is used only for the
# root-only account applets, the dracdod daemon, and the draclogin
# runs (root for setuid + a private mount namespace). Never touches
# the live /etc: account state lives under a mktemp root via
# DRAC_ACCOUNT_ROOT, draclogin sees it through bind mounts inside
# `unshare -m`, and every audit log is a temp file via
# DRAC_AUDIT_LOG (or --file). Audit files that root appends to are
# pre-created 0600 by the invoking user, so the user can still read
# them afterwards. All greps are fixed-string (`grep -F`): audit
# lines are `|`-separated, and a regex `|` would match any line.
#
# Exit 0 only when every check passes.
set -u
CU="$(readlink -f "${1:-./target/debug/drac-coreutils}")"
LOGIN="$(readlink -f "${2:-./target/debug/draclogin}")"
DO="$(readlink -f "${3:-./target/debug/dracdo}")"
DOD="$(readlink -f "${4:-./target/debug/dracdod}")"
KEY="$(readlink -f "${5:-./target/debug/drackey}")"
POL="$(readlink -f "${6:-./target/debug/dracpol}")"
LOG="$(readlink -f "${7:-./target/debug/draclog}")"
DRIVER="$(readlink -f build/phase7/m2-pty-driver.py)"
ROOT="$(mktemp -d /tmp/drac-m5-e2e.XXXXXX)"
export DRAC_ACCOUNT_ROOT="$ROOT"
export ROOT
# login_run is exported as a function and runs under `bash -c`, so the
# driver + login paths must be exported too (M2 pattern): without this,
# $DRIVER expands empty inside the child and python3 fails with
# "can't find '__main__' module in '<cwd>'" (verify2 §F).
export DRIVER LOGIN
PASS=0; FAIL=0
log() { echo "m5-e2e: $*"; }
check() { # check <desc> <cmd...>
    local desc="$1"; shift
    if "$@" >/tmp/m5-e2e.out 2>/tmp/m5-e2e.err; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (see /tmp/m5-e2e.out /tmp/m5-e2e.err)"
        cat /tmp/m5-e2e.out /tmp/m5-e2e.err | sed 's/^/    /'
    fi
}
check_rc() { # check_rc <desc> <expected-rc> <cmd...>
    local desc="$1" want="$2"; shift 2
    "$@" >/tmp/m5-e2e.out 2>/tmp/m5-e2e.err
    local rc=$?
    if [ "$rc" = "$want" ]; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (want rc $want, got $rc)"
        cat /tmp/m5-e2e.out /tmp/m5-e2e.err | sed 's/^/    /'
    fi
}
check_out() { # check_out <desc> <file> <grep-pattern> (fixed string)
    local desc="$1" file="$2" pat="$3"
    if grep -Fq -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (missing '$pat' in $file)"
        sed 's/^/    /' "$file" 2>/dev/null
    fi
}
check_no_out() { # check_no_out <desc> <file> <grep-pattern> (fixed string)
    local desc="$1" file="$2" pat="$3"
    if ! grep -Fq -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (unexpected '$pat' in $file)"
    fi
}

MYUID="$(id -u)"
export MYUID
SHELL_MARKER="/tmp/drac-m5-shell-$$.sh"
SOCK="$ROOT/run/dracdo.sock"
AUDIT_A="$ROOT/audit-a.log"
AUDIT_B="$ROOT/audit-b.log"
AUDIT_C="$ROOT/audit-c.log"
AUDIT_D="$ROOT/audit-d.log"
AUDIT_E="$ROOT/audit-e.log"
trap 'sudo -n pkill -f "dracdod --root $ROOT" 2>/dev/null; sudo -n rm -rf "$ROOT" 2>/dev/null; rm -rf "$ROOT" "$SHELL_MARKER" 2>/dev/null' EXIT
mkdir -p "$ROOT/etc/skel" "$ROOT/run/draclog" "$ROOT/home/drac" "$ROOT/run/user/$MYUID"
cp crates/dracpam/dracpam.conf "$ROOT/etc/dracpam.conf"
cat > "$SHELL_MARKER" <<'EOF'
#!/bin/sh
echo "LOGIN-OK-UID-$(id -u)"
exit 0
EOF
chmod +x "$SHELL_MARKER"

# Seed the account database with python crypt ($6$ hashes, known
# passwords): root "rootpass99", drac "correct horse battery staple"
# (the invoking uid), alice "alice password phrase", locked "!",
# bob "!" (locked; only resolved by name for the dracpol allow check).
# drac's home is the absolute scratch path (drackey uses it verbatim).
python3 - "$ROOT" "$MYUID" "$SHELL_MARKER" <<'PYEOF'
import crypt, sys
root, uid, shell = sys.argv[1:4]
def h(pw):
    return crypt.crypt(pw, crypt.mksalt(crypt.METHOD_SHA512))
passwd = (
    f"root:x:0:0:root:/root:{shell}\n"
    f"drac:x:{uid}:{uid}:Drac:{root}/home/drac:{shell}\n"
    f"alice:x:60004:60004:Alice:/home/alice:{shell}\n"
    f"locked:x:60001:60001:Locked:/home/locked:{shell}\n"
    f"bob:x:60002:60002:Bob:/home/bob:{shell}\n"
)
shadow = (
    f"root:{h('rootpass99')}:20000:0:99999:7:::\n"
    f"drac:{h('correct horse battery staple')}:20000:0:99999:7:::\n"
    f"alice:{h('alice password phrase')}:20000:0:99999:7:::\n"
    f"locked:!:20000:0:99999:7:::\n"
    f"bob:!:20000:0:99999:7:::\n"
)
group = "root:x:0:\nwheel:x:60000:drac\nops:x:60001:alice\ndrac:x:" + uid + ":\nbob:x:60002:\n"
open(root + "/etc/passwd", "w").write(passwd)
open(root + "/etc/shadow", "w").write(shadow)
open(root + "/etc/group", "w").write(group)
PYEOF
chmod 600 "$ROOT/etc/shadow"

# --- §A: audit log core (draclog CLI) -------------------------------
export DRAC_AUDIT_LOG="$AUDIT_A"
check_rc "audit append seq 1" 0 "$LOG" audit append --actor "root(0)" --event login.ok --subject drac --result ok --detail "tty1"
check_rc "audit append seq 2 (detail with pipe + backslash + spaces)" 0 "$LOG" audit append --actor "drac($MYUID)" --event dracdo.deny --subject drac --result deny --detail 'no rule: /bin/ls|arg\c'
check_rc "audit append seq 3" 0 "$LOG" audit append --actor "root(0)" --event account.useradd --subject bob --result ok --detail "uid=60002"
check_rc "audit verify OK (3 entries)" 0 "$LOG" audit verify
check_out "verify reports 3 entries" /tmp/m5-e2e.out "3 entries"
check "audit file is 0600" test "$(stat -c %a "$AUDIT_A")" = "600"
"$LOG" audit show --event login.ok > /tmp/m5-show.out
check "show --event filters to 1 line" test "$(wc -l < /tmp/m5-show.out)" = "1"
"$LOG" audit show --actor "drac($MYUID)" > /tmp/m5-show.out
check "show --actor filters to 1 line" test "$(wc -l < /tmp/m5-show.out)" = "1"
"$LOG" audit show --lines 1 > /tmp/m5-show.out
check "show --lines 1 shows only the last entry" bash -c 'grep -Fq "account.useradd" /tmp/m5-show.out'
check_rc "audit append with a bad event is refused" 1 "$LOG" audit append --actor "root(0)" --event "Bad Event" --subject drac --result ok
check_rc "audit verify on a missing file fails" 1 "$LOG" audit verify --file "$ROOT/no-such.log"
# Tamper: change one character in entry 2 -> hash mismatch.
cp "$AUDIT_A" "$AUDIT_A.tampered"
sed -i '2s/dracdo\.deny/dracdo.granx/' "$AUDIT_A.tampered"
check_rc "verify catches a tampered entry" 1 "$LOG" audit verify --file "$AUDIT_A.tampered"
# Delete entry 2 -> sequence gap + broken prev link.
head -1 "$AUDIT_A" > "$AUDIT_A.deleted"; tail -1 "$AUDIT_A" >> "$AUDIT_A.deleted"
check_rc "verify catches a deleted entry" 1 "$LOG" audit verify --file "$AUDIT_A.deleted"
# Corrupt tail: append refuses to extend a broken chain.
printf 'this is not an audit line\n' > "$AUDIT_A.corrupt"
check_rc "append refuses a corrupt tail" 1 "$LOG" audit append --file "$AUDIT_A.corrupt" --actor "root(0)" --event login.ok --subject drac --result ok
# The real log is untouched by the tamper tests.
check_rc "real audit log still verifies" 0 "$LOG" audit verify

# --- §B: dracpol check / ask / verify-config ------------------------
export DRAC_AUDIT_LOG="$AUDIT_B"
cat > "$ROOT/etc/dracpol.conf" <<'EOF'
reboot   %wheel  auth
shutdown %wheel  auth
backup   bob     allow
*        *       deny
EOF
check_rc "verify-config accepts the test policy" 0 "$POL" --root "$ROOT" verify-config
check_rc "verify-config accepts the shipped default" 0 "$POL" verify-config --file crates/dracpol/dracpol.conf
check_rc "check reboot drac -> auth-required (exit 2)" 2 "$POL" --root "$ROOT" check reboot drac
check_out "check prints auth-required" /tmp/m5-e2e.out "auth-required"
check_rc "check reboot bob -> deny (exit 1)" 1 "$POL" --root "$ROOT" check reboot bob
check_rc "check backup bob -> allow (exit 0)" 0 "$POL" --root "$ROOT" check backup bob
check_rc "check backup drac -> deny" 1 "$POL" --root "$ROOT" check backup drac
check_rc "check unknown action -> deny" 1 "$POL" --root "$ROOT" check frobnicate drac
check_rc "check unknown user fails" 1 "$POL" --root "$ROOT" check reboot ghost
check_rc "ask reboot, correct password -> granted" 0 python3 "$DRIVER" "correct horse battery staple" -- "$POL" --root "$ROOT" ask reboot
check_rc "ask reboot, wrong password -> denied" 1 python3 "$DRIVER" "wrong password" -- "$POL" --root "$ROOT" ask reboot
check_rc "ask backup as drac -> denied without prompting" 1 "$POL" --root "$ROOT" ask backup
check_out "audit has dracpol.auth lines" "$AUDIT_B" "dracpol.auth"
check_out "audit has dracpol.deny line" "$AUDIT_B" "dracpol.deny"
check_out "audit allow line names bob" "$AUDIT_B" "dracpol.allow|bob|allow|backup"
check_out "audit actor is the invoking user" "$AUDIT_B" "drac($MYUID)|dracpol"
check_rc "audit chain verifies after dracpol decisions" 0 "$LOG" audit verify --file "$AUDIT_B"
# Malformed config fails closed; missing config denies.
echo "reboot %wheel maybe" > "$ROOT/etc/dracpol.conf"
check_rc "verify-config rejects a malformed policy" 1 "$POL" --root "$ROOT" verify-config
check_rc "check refuses on a malformed policy" 1 "$POL" --root "$ROOT" check reboot drac
rm -f "$ROOT/etc/dracpol.conf"
check_rc "check denies with a missing policy" 1 "$POL" --root "$ROOT" check reboot drac
cp crates/dracpol/dracpol.conf "$ROOT/etc/dracpol.conf"

# --- §D: dracdo grant/deny audit ------------------------------------
export DRAC_AUDIT_LOG="$AUDIT_D"
: > "$AUDIT_D"; chmod 600 "$AUDIT_D"
cat > "$ROOT/etc/dracdo.conf" <<'EOF'
drac root nopass /usr/bin/id
drac drac nopass /usr/bin/id
EOF
sudo -n env DRAC_AUDIT_LOG="$AUDIT_D" "$DOD" --root "$ROOT" --socket "$SOCK" >"$ROOT/dracdod.out" 2>&1 &
for _ in $(seq 1 50); do [ -S "$SOCK" ] && break; sleep 0.2; done
check "daemon socket appears" test -S "$SOCK"
check_rc "nopass id as root (grant)" 0 "$DO" --socket "$SOCK" -u root /usr/bin/id
check_rc "no rule: /bin/ls denied" 1 "$DO" --socket "$SOCK" -u root /bin/ls
check_out "audit has dracdo.grant for /usr/bin/id" "$AUDIT_D" "dracdo.grant|root|ok|/usr/bin/id"
check_out "audit has dracdo.deny for /bin/ls" "$AUDIT_D" "dracdo.deny|root|deny|/bin/ls"
check_out "dracdo audit actor is the caller" "$AUDIT_D" "drac($MYUID)|dracdo"
check_rc "audit chain verifies after dracdo decisions" 0 "$LOG" audit verify --file "$AUDIT_D"
sudo -n pkill -f "dracdod --root $ROOT" 2>/dev/null; sleep 0.5

# --- §E: drackey audit ----------------------------------------------
export DRAC_AUDIT_LOG="$AUDIT_E" DRACKEY_ROOT="$ROOT" DRACKEY_UID="$MYUID"
check_rc "drackey init" 0 bash -c "printf 'vaultpass99\nvaultpass99\n' | $KEY init"
check "vault file exists" test -f "$ROOT/home/drac/.drackey/vault"
check_rc "drackey unlock" 0 bash -c "printf 'vaultpass99\n' | $KEY unlock"
check "session key file exists" test -f "$ROOT/run/user/$MYUID/drackey.key"
check_rc "drackey change-password" 0 bash -c "printf 'newvaultpass1\nnewvaultpass1\n' | $KEY change-password"
check_rc "drackey lock" 0 "$KEY" lock
check "session key file removed by lock" test ! -f "$ROOT/run/user/$MYUID/drackey.key"
check_out "audit has drackey.unlock" "$AUDIT_E" "drackey.unlock|drac|ok"
check_out "audit has drackey.change-password" "$AUDIT_E" "drackey.change-password|drac|ok"
check_out "audit has drackey.lock" "$AUDIT_E" "drackey.lock|drac|ok"
check_rc "audit chain verifies after drackey events" 0 "$LOG" audit verify --file "$AUDIT_E"
unset DRACKEY_ROOT DRACKEY_UID

# --- §F: draclogin audit (unshare bind-mount, like M2) --------------
# The audit log inside the namespace is /run/dracaudit.log, which is
# the bind-mounted $ROOT/run — entries land in $ROOT/run/dracaudit.log.
login_run() { # login_run <user> <password> — transcript to /tmp/m5-login.out, exit code in $?
    local user="$1" pw="$2"
    python3 "$DRIVER" "$pw" -- sudo -n unshare -m bash -c \
        "mount --make-rprivate /; mount --bind $ROOT/etc /etc; mount --bind $ROOT/run /run; DRAC_AUDIT_LOG=/run/dracaudit.log exec $LOGIN $user" \
        >/tmp/m5-login.out 2>/tmp/m5-login.err
    return $?
}
export -f login_run
check "draclogin drac correct password" bash -c \
    'login_run drac "correct horse battery staple" && grep -Fq "LOGIN-OK-UID-'"$MYUID"'" /tmp/m5-login.out'
check "draclogin drac wrong password refused" bash -c \
    '! login_run drac "wrong password" && ! grep -Fq "LOGIN-OK" /tmp/m5-login.out'
# The login audit file is created 0600 by root-run draclogin, so
# the invoking user cannot read it — these checks run via sudo.
check "audit has login.ok for drac" sudo -n grep -Fq "login.ok|drac|ok" "$ROOT/run/dracaudit.log"
check "login.ok actor carries the uid" sudo -n grep -Fq "drac($MYUID)|login.ok" "$ROOT/run/dracaudit.log"
check "audit has 3 login.fail lines (3 attempts)" test "$(sudo -n grep -cF 'login.fail' "$ROOT/run/dracaudit.log")" = "3"
check_rc "login audit chain verifies (as root)" 0 sudo -n "$LOG" audit verify --file "$ROOT/run/dracaudit.log"

# --- §C: account applets audit (root applets via sudo) --------------
# Last: the passwd self-change rewrites drac's hash, and §F above
# needs the original password.
export DRAC_AUDIT_LOG="$AUDIT_C"
: > "$AUDIT_C"; chmod 600 "$AUDIT_C"
check_rc "sudo useradd newuser" 0 sudo -n env DRAC_ACCOUNT_ROOT="$ROOT" DRAC_AUDIT_LOG="$AUDIT_C" "$CU" useradd -m newuser
check_out "audit has account.useradd newuser" "$AUDIT_C" "account.useradd|newuser|ok"
check_out "useradd audit actor is root(0)" "$AUDIT_C" "root(0)|account.useradd|newuser"
check_rc "sudo groupadd newgroup" 0 sudo -n env DRAC_ACCOUNT_ROOT="$ROOT" DRAC_AUDIT_LOG="$AUDIT_C" "$CU" groupadd newgroup
check_out "audit has account.groupadd newgroup" "$AUDIT_C" "account.groupadd|newgroup|ok"
check_rc "sudo passwd -l newuser" 0 sudo -n env DRAC_ACCOUNT_ROOT="$ROOT" DRAC_AUDIT_LOG="$AUDIT_C" "$CU" passwd -l newuser
check_out "audit has account.passwd lock for newuser" "$AUDIT_C" "account.passwd|newuser|ok|lock"
check_rc "sudo userdel newuser" 0 sudo -n env DRAC_ACCOUNT_ROOT="$ROOT" DRAC_AUDIT_LOG="$AUDIT_C" "$CU" userdel -r newuser
check_out "audit has account.userdel newuser" "$AUDIT_C" "account.userdel|newuser|ok"
# The sudo steps above saved the DB as root (.pwd.lock + shadow +
# passwd/group root-owned), so hand the tree back to the invoking user
# afterwards — the non-root passwd self-change below must be able to
# lock the DB (M2 pattern; verify2 §C failed EACCES on .pwd.lock).
check "tree handed back to invoking user" sudo -n chown -R "$(id -u):$(id -g)" "$ROOT"
# Self-change via pty (invoking user, no sudo): current + new + retype.
check_rc "passwd self-change via pty" 0 python3 "$DRIVER" "correct horse battery staple" "brand new password phrase" "brand new password phrase" -- "$CU" passwd
check_out "audit has account.passwd change for drac" "$AUDIT_C" "account.passwd|drac|ok|change"
check_out "passwd-change audit actor is drac" "$AUDIT_C" "drac($MYUID)|account.passwd|drac"
check_rc "audit chain verifies after account changes" 0 "$LOG" audit verify --file "$AUDIT_C"

echo "M5-AUDIT-E2E: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
