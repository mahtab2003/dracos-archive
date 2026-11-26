#!/bin/bash
# Phase 7 M3 e2e: dracdo client + dracdod daemon.
# Usage: build/phase7/m3-dracdo-e2e.sh [path-to-dracdo] [path-to-dracdod]
#
# Runs as the invoking user (NOT root): the daemon is started with
# sudo -n (it must run as root to setuid to the target user). Never
# touches the live /etc: account state, dracpam.conf and dracdo.conf
# live under a mktemp root, and the daemon sees it via --root.
# The client runs as the invoking uid, which the fixture names
# `drac` (like the M2 e2e). Password prompts are answered by the
# M2 pty driver (the client reads its password from /dev/tty).
#
# Exit 0 only when every check passes.
set -u
DO="$(readlink -f "${1:-./target/debug/dracdo}")"
DOD="$(readlink -f "${2:-./target/debug/dracdod}")"
DRIVER="$(readlink -f build/phase7/m2-pty-driver.py)"
ROOT="$(mktemp -d /tmp/drac-m3-e2e.XXXXXX)"
SOCK="$ROOT/run/dracdo.sock"
PASS=0; FAIL=0
log() { echo "m3-e2e: $*"; }
check() { # check <desc> <cmd...>
    local desc="$1"; shift
    if "$@" >/tmp/m3-e2e.out 2>/tmp/m3-e2e.err; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (rc=$?, see /tmp/m3-e2e.out /tmp/m3-e2e.err)"
        cat /tmp/m3-e2e.out /tmp/m3-e2e.err | sed 's/^/    /'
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
# check_rc <desc> <expected-rc> <cmd...> — the command must exit
# with exactly the expected code; stdout+stderr go to /tmp files.
check_rc() {
    local desc="$1" want="$2"; shift 2
    "$@" >/tmp/m3-e2e.out 2>/tmp/m3-e2e.err
    local rc=$?
    if [ "$rc" = "$want" ]; then
        PASS=$((PASS+1)); log "PASS: $desc (rc=$rc)"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (rc=$rc, want $want)"
        cat /tmp/m3-e2e.out /tmp/m3-e2e.err | sed 's/^/    /'
    fi
}

MYUID="$(id -u)"
export MYUID
ROOT2=""
ROOT3=""
trap 'sudo -n pkill -f "dracdod --root $ROOT" 2>/dev/null; [ -n "$ROOT2" ] && sudo -n pkill -f "dracdod --root $ROOT2" 2>/dev/null; [ -n "$ROOT3" ] && sudo -n pkill -f "dracdod --root $ROOT3" 2>/dev/null; sudo -n rm -rf "$ROOT" "$ROOT2" "$ROOT3" 2>/dev/null; rm -rf "$ROOT" "$ROOT2" "$ROOT3" 2>/dev/null' EXIT
mkdir -p "$ROOT/etc" "$ROOT/run/draclog"
cp crates/dracpam/dracpam.conf "$ROOT/etc/dracpam.conf"

# Test policy (order matters — first match wins):
#  drac may id as root/drac, run false/printenv, sleep (2 s timeout),
#  echo as root with a password, hostname as root via %wheel.
cat > "$ROOT/etc/dracdo.conf" <<'EOF'
drac root nopass /usr/bin/id
drac drac nopass /usr/bin/id
drac root nopass /usr/bin/false
drac root nopass /bin/nonexistent
drac root nopass timeout=2 /bin/sleep *
drac root nopass /usr/bin/printenv
drac root nopass /bin/true only-this
drac root auth /bin/echo *
%wheel root auth /bin/hostname
EOF

# Seed the account database (python crypt, $6$ hashes): root
# "rootpass99", drac "correct horse battery staple" (the invoking
# uid, whatever it is — hardcoding 1000/1001 once produced a
# duplicate-uid fixture), alice "alice password phrase", locked "!".
python3 - "$ROOT" "$MYUID" <<'PYEOF'
import crypt, sys
root, uid = sys.argv[1:3]
def h(pw):
    return crypt.crypt(pw, crypt.mksalt(crypt.METHOD_SHA512))
passwd = (
    f"root:x:0:0:root:/root:/bin/dracsh\n"
    f"drac:x:{uid}:{uid}:Drac:/home/drac:/bin/dracsh\n"
    f"alice:x:60004:60004:Alice:/home/alice:/bin/dracsh\n"
    f"locked:x:60001:60001:Locked:/home/locked:/bin/dracsh\n"
)
shadow = (
    f"root:{h('rootpass99')}:20000:0:99999:7:::\n"
    f"drac:{h('correct horse battery staple')}:20000:0:99999:7:::\n"
    f"alice:{h('alice password phrase')}:20000:0:99999:7:::\n"
    f"locked:!:20000:0:99999:7:::\n"
)
group = "root:x:0:\nwheel:x:60000:drac\nops:x:60001:alice\ndrac:x:" + uid + ":\n"
open(root + "/etc/passwd", "w").write(passwd)
open(root + "/etc/shadow", "w").write(shadow)
open(root + "/etc/group", "w").write(group)
PYEOF
chmod 600 "$ROOT/etc/shadow"

# --- start the daemon (root, via sudo) -------------------------------
sudo -n "$DOD" --root "$ROOT" --socket "$SOCK" >"$ROOT/dracdod.out" 2>&1 &
for _ in $(seq 1 50); do [ -S "$SOCK" ] && break; sleep 0.2; done
check "daemon socket appears" test -S "$SOCK"
DAEMON_PID="$(pgrep -f "^${DOD} --root ${ROOT} --socket ${SOCK}" | head -1)"
check "daemon pid found" test -n "$DAEMON_PID"
SOCK_MODE="$(stat -c %a "$SOCK" 2>/dev/null)"
check "socket is 0666" test "$SOCK_MODE" = "666"

# --- nopass grants ----------------------------------------------------
check_rc "nopass id as root -> uid 0" 0 "$DO" --socket "$SOCK" -u root /usr/bin/id
check_out "id output is root" /tmp/m3-e2e.out "uid=0(root)"
check_rc "nopass id as drac -> own uid" 0 "$DO" --socket "$SOCK" -u drac /usr/bin/id
# NB: `id` resolves the name from the LIVE /etc/passwd (uid 1001 is
# `ubuntu` there), not the fixture — the numeric uid is the proof
# the daemon setuid correctly. The groups list also proves the
# daemon's setgroups: 60000 is `wheel` from the fixture group file.
check_out "id output is uid 1001" /tmp/m3-e2e.out "uid=1001"
check_out "id groups include fixture wheel gid" /tmp/m3-e2e.out "60000"
check_rc "nopass false propagates exit 1" 1 "$DO" --socket "$SOCK" -u root /usr/bin/false
check_no_out "false is not a denial" /tmp/m3-e2e.err "not allowed"

# --- auth grants / denials (pty driver answers the prompt) ------------
check_rc "auth echo as root, correct password" 0 python3 "$DRIVER" "correct horse battery staple" -- "$DO" --socket "$SOCK" -u root /bin/echo hello-dracdo
check_out "echo output reaches the caller" /tmp/m3-e2e.out "hello-dracdo"
check_rc "auth echo, wrong password x3 -> denied" 1 python3 "$DRIVER" "wrong password" -- "$DO" --socket "$SOCK" -u root /bin/echo hello-dracdo
check_rc "wheel group rule: hostname as root" 0 python3 "$DRIVER" "correct horse battery staple" -- "$DO" --socket "$SOCK" -u root /bin/hostname

# --- denials ----------------------------------------------------------
check_rc "no rule: /bin/ls denied" 1 "$DO" --socket "$SOCK" -u root /bin/ls
check_out "ls denial message" /tmp/m3-e2e.err "not allowed"
check_rc "arg glob mismatch: /bin/true something-else denied" 1 "$DO" --socket "$SOCK" -u root /bin/true something-else
check_rc "unknown target user denied" 1 "$DO" --socket "$SOCK" -u ghost /usr/bin/id
check_rc "target exists but no rule denied" 1 "$DO" --socket "$SOCK" -u alice /usr/bin/id
check_rc "exec failure propagates 127" 127 "$DO" --socket "$SOCK" -u root /bin/nonexistent
check_out "exec failure reported" /tmp/m3-e2e.err "cannot exec"

# --- timeout ----------------------------------------------------------
START=$SECONDS
check_rc "sleep 10 with timeout=2 -> 124" 124 "$DO" --socket "$SOCK" -u root /bin/sleep 10
ELAPSED=$((SECONDS - START))
check "timeout fires in <8 s (was ${ELAPSED}s)" test "$ELAPSED" -lt 8

# --- environment scrub ------------------------------------------------
check_rc "printenv as root" 0 env EVIL=secret "$DO" --socket "$SOCK" -u root /usr/bin/printenv
check_out "scrubbed PATH is the fixed safe PATH" /tmp/m3-e2e.out "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
check_out "DRACDO_USER is the caller" /tmp/m3-e2e.out "DRACDO_USER=drac"
check_out "HOME is the target home" /tmp/m3-e2e.out "HOME=/root"
check_no_out "caller env does not leak through" /tmp/m3-e2e.out "EVIL=secret"

# --- SIGHUP reload ----------------------------------------------------
cp "$ROOT/etc/dracdo.conf" "$ROOT/etc/dracdo.conf.good"
printf '# empty policy\n' > "$ROOT/etc/dracdo.conf"
sudo -n kill -HUP "$DAEMON_PID"
sleep 1
check_rc "after HUP to empty policy: id denied" 1 "$DO" --socket "$SOCK" -u root /usr/bin/id
printf 'this is not a policy\n' > "$ROOT/etc/dracdo.conf"
sudo -n kill -HUP "$DAEMON_PID"
sleep 1
check_rc "after HUP to malformed policy: id denied (fail closed)" 1 "$DO" --socket "$SOCK" -u root /usr/bin/id
cp "$ROOT/etc/dracdo.conf.good" "$ROOT/etc/dracdo.conf"
sudo -n kill -HUP "$DAEMON_PID"
sleep 1
check_rc "after HUP restoring the policy: id works again" 0 "$DO" --socket "$SOCK" -u root /usr/bin/id

# --- daemon log -------------------------------------------------------
check_out "daemon log records grants" "$ROOT/run/draclog/dracdo.log" "GRANTED drac"
check_out "daemon log records denials" "$ROOT/run/draclog/dracdo.log" "DENIED drac"

# --- startup edge cases ----------------------------------------------
ROOT2="$(mktemp -d /tmp/drac-m3-e2e2.XXXXXX)"
mkdir -p "$ROOT2/etc" "$ROOT2/run"
printf 'bogus policy line\n' > "$ROOT2/etc/dracdo.conf"
check_rc "daemon refuses to start on malformed policy" 1 sudo -n "$DOD" --root "$ROOT2" --socket "$ROOT2/run/dracdo.sock"
check_out "malformed startup names the policy" /tmp/m3-e2e.err "cannot load policy"
ROOT3="$(mktemp -d /tmp/drac-m3-e2e3.XXXXXX)"
mkdir -p "$ROOT3/etc" "$ROOT3/run"
sudo -n "$DOD" --root "$ROOT3" --socket "$ROOT3/run/dracdo.sock" >"$ROOT3/dracdod.out" 2>&1 &
for _ in $(seq 1 50); do [ -S "$ROOT3/run/dracdo.sock" ] && break; sleep 0.2; done
check "daemon starts with missing policy (deny-all)" test -S "$ROOT3/run/dracdo.sock"
check_rc "missing policy: request denied" 1 "$DO" --socket "$ROOT3/run/dracdo.sock" -u root /usr/bin/id

# --- client edge cases ------------------------------------------------
check_rc "no daemon listening -> clean error" 1 "$DO" --socket /tmp/drac-m3-no-such.sock -u root /usr/bin/id
check_out "connect error message" /tmp/m3-e2e.err "cannot connect"
check_rc "no command -> usage 2" 2 "$DO" --socket "$SOCK" -u root
check_rc "relative command with slash -> usage 2" 2 "$DO" --socket "$SOCK" -u root bin/echo hi
check_rc "--help exits 0" 0 "$DO" --help
check_rc "--version exits 0" 0 "$DO" --version
check_rc "dracdod --help exits 0" 0 "$DOD" --help
check_rc "unknown option -> usage 2" 2 "$DO" --socket "$SOCK" --bogus /usr/bin/id

echo "M3-E2E: $PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
