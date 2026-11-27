#!/bin/bash
# Phase 7 M6 e2e: dracbox sandbox wrapper.
# Usage: build/phase7/m6-dracbox-e2e.sh [dracbox] [draclog]
#
# Runs as the invoking user (NOT sudo): the sandbox is unprivileged
# by design (user namespace, inner uid 0 mapped to the invoking
# uid). The audit log is a temp file via DRAC_AUDIT_LOG, never the
# live /var/log/dracaudit.log. The only host writes are a scratch
# file under a mktemp /tmp dir (the non-ro-root write check) and the
# audit temp file; both are removed by the trap.
#
# Exit 0 only when every check passes.
set -u
BOX="$(readlink -f "${1:-./target/debug/dracbox}")"
LOGCLI="$(readlink -f "${2:-./target/debug/draclog}")"
ROOT="$(mktemp -d /tmp/drac-m6-e2e.XXXXXX)"
export DRAC_AUDIT_LOG="$ROOT/audit.log"
trap 'rm -rf "$ROOT" /tmp/.dracbox-dev 2>/dev/null' EXIT
PASS=0; FAIL=0
log() { echo "m6-e2e: $*"; }
check() { # check <desc> <cmd...>
    local desc="$1"; shift
    if "$@" >/tmp/m6-e2e.out 2>/tmp/m6-e2e.err; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (see /tmp/m6-e2e.out /tmp/m6-e2e.err)"
        cat /tmp/m6-e2e.out /tmp/m6-e2e.err | sed 's/^/    /'
    fi
}
check_rc() { # check_rc <desc> <expected-rc> <cmd...>
    local desc="$1" want="$2"; shift 2
    "$@" >/tmp/m6-e2e.out 2>/tmp/m6-e2e.err
    local rc=$?
    if [ "$rc" = "$want" ]; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (want rc $want, got $rc)"
        cat /tmp/m6-e2e.out /tmp/m6-e2e.err | sed 's/^/    /'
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

# --- §A: CLI + exit-status propagation ---------------------------
check_rc "--help exits 0" 0 "$BOX" --help
check_out "--help mentions --net=none" /tmp/m6-e2e.out "--net=none"
check_rc "--version exits 0" 0 "$BOX" --version
check_rc "no command is a usage error" 2 "$BOX"
check_rc "unknown option is a usage error" 2 "$BOX" --nope -- /bin/true
check_rc "true exits 0" 0 "$BOX" -- /bin/true
check_rc "false exits 1" 1 "$BOX" -- /bin/false
check_rc "exit code 3 propagates" 3 "$BOX" -- /bin/sh -c 'exit 3'
# A SIGTERM to the sandboxed init itself (PID 1) is ignored: the
# kernel never delivers a fatal signal to PID 1 unless it installed
# a handler, so `kill -TERM $$` there exits 0. Kill a non-init
# child instead — the outer shell then reports 128+15.
check_rc "killed by SIGTERM propagates as 143" 143 "$BOX" -- /bin/sh -c 'sh -c "kill -TERM \$\$"'
check_rc "missing program exits 127" 127 "$BOX" -- /nonexistent-dracbox-probe

# --- §B: identity — uid 0, PID 1, hostname, /proc ---------------
check "$BOX sees inner uid 0" "$BOX" -- /bin/sh -c 'test "$(id -u)" = 0'
check "$BOX sees itself as PID 1" "$BOX" -- /bin/sh -c 'test "$$" = 1'
# /proc/self must be PID 1: run readlink as the sandboxed init
# itself. A $(...) substitution forks, so readlink would see PID 2
# (proven: `test "$(readlink /proc/self)" = 1` fails, it reads 2).
"$BOX" -- /usr/bin/readlink /proc/self >/tmp/m6-e2e.out 2>/tmp/m6-e2e.err
check_out "/proc/self is PID 1" /tmp/m6-e2e.out "1"
check "no PID 2 exists in the sandbox" "$BOX" -- /bin/sh -c 'test ! -e /proc/2'
check "hostname is dracbox" "$BOX" -- /bin/sh -c 'test "$(hostname)" = dracbox'
check "/proc/1 exists" "$BOX" -- /bin/sh -c 'test -d /proc/1'

# --- §C: /dev ------------------------------------------------------
check "/dev/null is a char device" "$BOX" -- /bin/sh -c 'test -c /dev/null'
check "/dev/zero is a char device" "$BOX" -- /bin/sh -c 'test -c /dev/zero'
check "/dev/full is a char device" "$BOX" -- /bin/sh -c 'test -c /dev/full'
check "/dev/random is a char device" "$BOX" -- /bin/sh -c 'test -c /dev/random'
check "/dev/urandom is a char device" "$BOX" -- /bin/sh -c 'test -c /dev/urandom'
check "/dev/fd is a symlink to /proc/self/fd" "$BOX" -- /bin/sh -c 'test -L /dev/fd'
check "write to /dev/null works" "$BOX" -- /bin/sh -c 'echo hi > /dev/null'
check "/dev/zero yields NUL bytes" "$BOX" -- /bin/sh -c 'test "$(head -c 1 /dev/zero | od -An -tx1 | tr -d " ")" = 00'
check "/dev/urandom yields a byte" "$BOX" -- /bin/sh -c 'test "$(head -c 1 /dev/urandom | wc -c)" = 1'

# --- §D: --ro-root --------------------------------------------------
# Positive check FIRST: a bare write-failure assertion is vacuous
# — dracbox exits 1 on setup failure too (the first M6 cut's
# self-bind EINVAL passed these checks that way). A command must
# genuinely run under --ro-root before the refusals mean anything.
check "a command runs under --ro-root" "$BOX" --ro-root -- /bin/true
# dash exits 2 (not 1) when a redirection fails, whatever the errno —
# proven on the VPS: `echo x > /proc/1/mem` under /bin/sh (dash) gives
# rc 2. The EROFS message in the log is the real proof the remount held.
check_rc "write to / fails under --ro-root" 2 "$BOX" --ro-root -- /bin/sh -c 'echo x > /dracbox-ro-probe 2>/dev/null'
if [ -e /dracbox-ro-probe ]; then
    FAIL=$((FAIL+1)); log "FAIL: /dracbox-ro-probe exists on the host"
else
    PASS=$((PASS+1)); log "PASS: /dracbox-ro-probe absent on the host"
fi
check_rc "write to /tmp fails under --ro-root too (/ is one fs)" 2 "$BOX" --ro-root -- /bin/sh -c 'echo x > /tmp/dracbox-ro-probe 2>/dev/null'
# Without --ro-root the sandbox CAN write (it shares the host /tmp):
# prove it with a scratch file inside the mktemp root, then clean it.
check "write to scratch works without --ro-root" "$BOX" -- /bin/sh -c "echo sandboxed-write > $ROOT/scratch && test -s $ROOT/scratch"
check_out "scratch file holds the sandboxed write" "$ROOT/scratch" "sandboxed-write"

# --- §E: --net=none --------------------------------------------------
check "no eth interface under --net=none" "$BOX" --net=none -- /bin/sh -c 'test "$(grep -c eth /proc/net/dev)" = 0'
check "only lo in /proc/net/dev under --net=none" "$BOX" --net=none -- /bin/sh -c 'test "$(grep -c : /proc/net/dev)" = 1'
check_rc "TCP connect fails under --net=none" 1 "$BOX" --net=none -- /bin/bash -c 'exec 3<>/dev/tcp/127.0.0.1/9'
# Without --net=none the host network is inherited: a TCP connect
# to the local sshd (port 22) succeeds (connect only, no auth).
check "TCP connect works without --net=none (host net inherited)" "$BOX" -- /bin/bash -c 'exec 3<>/dev/tcp/127.0.0.1/22'

# --- §F: seccomp — escapes die with SIGSYS (128+31 = 159) ---------
check_rc "mount inside dies SIGSYS" 159 "$BOX" -- /bin/sh -c 'mount -t proc proc /tmp 2>/dev/null'
check_rc "unshare inside dies SIGSYS" 159 "$BOX" -- /bin/sh -c 'unshare --mount /bin/true 2>/dev/null'
check_rc "chroot inside dies SIGSYS" 159 "$BOX" -- /bin/sh -c 'chroot / 2>/dev/null'
# And ordinary work still runs under the filter:
check "ls / works under the filter" "$BOX" -- /bin/sh -c 'ls / >/dev/null'
check "cat a host file works under the filter" "$BOX" -- /bin/sh -c 'cat /etc/hostname >/dev/null'
check "python3 runs under the filter" "$BOX" -- /usr/bin/python3 -c 'print(1+1)'
"$BOX" -- /usr/bin/python3 -c 'print(1+1)' > /tmp/m6-e2e.out 2>/tmp/m6-e2e.err
check_out "python3 printed 2 under the filter" /tmp/m6-e2e.out "2"

# --- §G: rlimits ------------------------------------------------------
"$BOX" --mem-mb=64 -- /bin/sh -c 'ulimit -v' > /tmp/m6-e2e.out 2>/tmp/m6-e2e.err
check_out "--mem-mb=64 sets RLIMIT_AS 65536 KiB" /tmp/m6-e2e.out "65536"
"$BOX" --cpu-sec=5 -- /bin/sh -c 'ulimit -t' > /tmp/m6-e2e.out 2>/tmp/m6-e2e.err
check_out "--cpu-sec=5 sets RLIMIT_CPU 5" /tmp/m6-e2e.out "5"
"$BOX" --nofile=32 -- /bin/sh -c 'ulimit -n' > /tmp/m6-e2e.out 2>/tmp/m6-e2e.err
check_out "--nofile=32 sets RLIMIT_NOFILE 32" /tmp/m6-e2e.out "32"
"$BOX" --mem-mb=64 -- /usr/bin/python3 -c 'import resource; print(resource.getrlimit(resource.RLIMIT_AS))' > /tmp/m6-e2e.out 2>/tmp/m6-e2e.err
check_out "python resource module reads back RLIMIT_AS 64 MiB" /tmp/m6-e2e.out "(67108864, 67108864)"

# --- §H: audit ---------------------------------------------------------
check "audit log has dracbox.run lines" /bin/sh -c "grep -Fq dracbox.run $ROOT/audit.log"
check_rc "audit chain verifies" 0 "$LOGCLI" audit verify --file "$ROOT/audit.log"
# The audit records flags only — a secret on the command line must
# never land in the log.
"$BOX" -- /bin/sh -c 'echo hunter2-secret >/dev/null' >/dev/null 2>&1
check_no_out "audit log never contains the command-line secret" "$ROOT/audit.log" "hunter2-secret"
check_no_out "audit log never contains the command itself" "$ROOT/audit.log" "echo hunter2"

# --- §I: hygiene --------------------------------------------------------
if [ -d /tmp/.dracbox-dev ]; then
    FAIL=$((FAIL+1)); log "FAIL: staging dir /tmp/.dracbox-dev leaked onto the host"
else
    PASS=$((PASS+1)); log "PASS: no staging dir leaked onto the host"
fi
if pgrep -x dracbox >/dev/null 2>&1; then
    FAIL=$((FAIL+1)); log "FAIL: a dracbox process is still running"
else
    PASS=$((PASS+1)); log "PASS: no dracbox process left running"
fi

echo "M6-DRACBOX-E2E: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" = 0 ]
