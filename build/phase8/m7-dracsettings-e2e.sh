#!/bin/bash
# Phase 8 M7 e2e — `dracsettings-tui` under a pty on the VPS host.
# Usage: m7-dracsettings-e2e.sh <path-to-dracsettings-tui>
# The whole system lives in a fixture root /tmp/dracsettings-m7-root
# (wiped first); DRACSETTINGS_ROOT + DRAC_AUDIT_LOG +
# DRAC_ACCOUNT_ROOT point the TUI at it, so no host file is read
# or written — including the hostname, which the TUI applies live
# only when its root is the real "/".
# §A basics (views, help, resize, quit marker)
# §B non-root refusals (hostname, add user, service enable)
# §C root mutations via sudo -n (fixture root only): hostname,
#    timezone, add user, change password, disable/enable unit,
#    add/remove group, remove user — verified in the fixture files
#    after the TUI quits, not from the transcript.
# §D refusals + --help (non-tty, unknown TERM, too small)
# §E control channel: `dracinit ctl` against no server (rc 1 +
# a clear message) and against a fake server on the real
# /run/dracinit.sock (sudo), plus the TUI's s/x keys through
# that server and the no-server flash. The fake server only
# ever runs on the socket path dracinit itself owns; it is
# killed and the socket removed at the end of the section.
# Per-check output lives under a mktemp ROOT (never fixed /tmp
# paths — the Phase 7 M7 gate lesson). Fixture trees are fixed
# /tmp/dracsettings-m7-* paths, wiped first (the M6 pattern).
# Exits non-zero when any check fails.
#
# NOTE (M4/M6 lesson): never grep the raw transcript for
# diff-rendered on-screen text — the driver's WAIT on the
# reconstructed screen is the check. Transcript greps are kept
# only for post-exit output (quit marker, --help, refusal
# messages on stderr). The driver WAITs below ARE the assertions
# for every flash/dialog text.
set -u
BIN=${1:?usage: m7-dracsettings-e2e.sh <dracsettings-tui> [dracinit]}
CTL=${2:-./target/debug/dracinit}
DRIVER=$(dirname "$0")/m7-pty-driver.py
ROOT=$(mktemp -d /tmp/dracsettings-m7-e2e.XXXXXX)
OUT="$ROOT/e2e.out"; ERR="$ROOT/e2e.err"
PASS=0; FAIL=0
log() { echo "$*" | tee -a "$OUT"; }
check() { # check <desc> <test...>
    local desc="$1"; shift
    if "$@" >/dev/null 2>&1; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc"
    fi
}
check_grep() { # check_grep <desc> <file> <pattern>
    local desc="$1" file="$2" pat="$3"
    if grep -qF -- "$pat" "$file"; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (missing '$pat' in $file)"
    fi
}
check_empty() { # check_empty <desc> <file>
    local desc="$1" file="$2"
    if [ -s "$file" ]; then
        FAIL=$((FAIL+1)); log "FAIL: $desc (non-empty $file)"; cat "$file" >>"$OUT"
    else
        PASS=$((PASS+1)); log "PASS: $desc"
    fi
}
# set_case <tag> <script-file> — runs the TUI under the driver as
# the current user (non-root sections).
set_case() {
    local tag="$1" script="$2"; shift 2
    env TERM=xterm-256color DRACSETTINGS_ROOT="$FIXTURE" DRAC_AUDIT_LOG="$FIXTURE/var/log/dracaudit.log" DRAC_ACCOUNT_ROOT="$FIXTURE" python3 "$DRIVER" 80 24 "$script" -- "$BIN" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
# set_case_root <tag> <script-file> — the same, via sudo -n (root
# sections only). sudo strips env (env_reset), so the fixture
# variables are passed on the sudo command line.
set_case_root() {
    local tag="$1" script="$2"; shift 2
    env TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- sudo -n env DRACSETTINGS_ROOT="$FIXTURE" DRAC_AUDIT_LOG="$FIXTURE/var/log/dracaudit.log" DRAC_ACCOUNT_ROOT="$FIXTURE" "$BIN" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script() { # script <tag> — reads the steps from stdin into $ROOT/<tag>.script
    cat >"$ROOT/$1.script"
}

echo "M7-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$BIN" ] || { echo "dracsettings-tui binary missing: $BIN"; exit 1; }
chmod +x "$DRIVER"

# ---- fixtures ----
FIXTURE=/tmp/dracsettings-m7-root
rm -rf "$FIXTURE"
mkdir -p "$FIXTURE/etc/dracinit/services" "$FIXTURE/var/log" "$FIXTURE/usr/share/zoneinfo/Asia" "$FIXTURE/usr/share/zoneinfo/Europe"
printf 'drac-test\n' > "$FIXTURE/etc/hostname"
printf 'Asia/Karachi\n' > "$FIXTURE/etc/timezone"
printf 'TZif-fixture' > "$FIXTURE/usr/share/zoneinfo/Asia/Karachi"
printf 'TZif-fixture' > "$FIXTURE/usr/share/zoneinfo/Europe/London"
printf 'root:x:0:0:root:/root:/bin/dracsh\ndrac:x:1000:1000:drac:/home/drac:/bin/dracsh\n' > "$FIXTURE/etc/passwd"
printf 'root:$6$rounds=1$salt$hash:20000:0:99999:7:::\ndrac:!:20000:0:99999:7:::\n' > "$FIXTURE/etc/shadow"
printf 'root:x:0:\nwheel:x:1000:drac\ndrac:x:1001:\n' > "$FIXTURE/etc/group"
cat > "$FIXTURE/etc/dracinit/services/dracdod.service" <<'EOF'
[Unit]
Description=dracdo daemon

[Service]
ExecStart=/usr/bin/dracdod
Restart=always

[Install]
WantedBy=multi-user.target
EOF
cat > "$FIXTURE/etc/dracinit/services/idle.service" <<'EOF'
[Unit]
Description=Idle thing

[Service]
ExecStart=/usr/bin/idle-thing
EOF

# ---- §A basics ----
echo "--- §A basics ---" >>"$OUT"
script a <<'EOS'
WAIT dracsettings-tui
WAIT Hostname: drac-test
WAIT Timezone: Asia/Karachi
SEND 2
WAIT drac
WAIT locked
SEND 3
WAIT dracdod.service
WAIT enabled
SEND 4
WAIT no vault
SEND 1
WAIT Hostname: drac-test
RESIZE 100,30
WAIT dracsettings-tui
SEND ?
WAIT Help
SEND x
SEND q
EOS
set_case a "$ROOT/a.script"
check "§A driver exit 0" test "$(cat "$ROOT/a.rc")" -eq 0
check_empty "§A driver stderr empty (termios restored)" "$ROOT/a.err"
check_grep "§A quit marker printed" "$ROOT/a.out" "SET-QUIT-OK"

# ---- §B non-root refusals ----
# Only meaningful as a non-root user: root skips this section
# (the TUI legitimately accepts root's mutations).
if [ "$(id -u)" -ne 0 ]; then
    echo "--- §B non-root refusals ---" >>"$OUT"
    script b <<'EOS'
WAIT dracsettings-tui
SEND h
WAIT needs root
SEND 2
SEND a
WAIT needs root
SEND 3
SEND e
WAIT needs root
SEND q
EOS
    set_case b "$ROOT/b.script"
    check "§B driver exit 0" test "$(cat "$ROOT/b.rc")" -eq 0
    check_grep "§B quit marker printed" "$ROOT/b.out" "SET-QUIT-OK"
else
    echo "--- §B skipped (running as root) ---" >>"$OUT"
fi

# ---- §C root mutations (fixture root only) ----
# sudo -n must exist for this section; without it the section is
# skipped, not faked — the VPS has passwordless sudo for ubuntu.
if sudo -n true 2>/dev/null; then
    echo "--- §C root mutations ---" >>"$OUT"
    # The hostname/timezone fields are prefilled: clear with
    # backspaces before typing the new value.
    script c1 <<'EOS'
WAIT dracsettings-tui
SEND h
SEND \x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f
SEND m7-host
SEND \r
WAIT Hostname set to m7-host
SEND t
SEND \x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f\x7f
SEND Europe/London
SEND \r
WAIT Timezone set to Europe/London
SEND q
EOS
    set_case_root c1 "$ROOT/c1.script"
    check "§C1 driver exit 0" test "$(cat "$ROOT/c1.rc")" -eq 0
    check_grep "§C1 quit marker printed" "$ROOT/c1.out" "SET-QUIT-OK"
    check_grep "§C1 hostname file updated" "$FIXTURE/etc/hostname" "m7-host"
    check_grep "§C1 timezone file updated" "$FIXTURE/etc/timezone" "Europe/London"
    check "§C1 localtime symlink points at the zone" test "$(readlink "$FIXTURE/etc/localtime")" = "/usr/share/zoneinfo/Europe/London"

    script c2 <<'EOS'
WAIT dracsettings-tui
SEND 2
SEND a
SEND m7user
SEND \r
WAIT User m7user added
SEND \x1b[B
SEND \x1b[B
SEND p
SEND correct horse battery staple
SEND \r
SEND correct horse battery staple
SEND \r
WAIT Password for m7user changed
SEND q
EOS
    set_case_root c2 "$ROOT/c2.script"
    check "§C2 driver exit 0" test "$(cat "$ROOT/c2.rc")" -eq 0
    check_grep "§C2 quit marker printed" "$ROOT/c2.out" "SET-QUIT-OK"
    check_grep "§C2 user in fixture passwd" "$FIXTURE/etc/passwd" "m7user:x:1001:1002"
    check "§C2 shadow hash set (not locked)" sudo -n grep -q "^m7user:\\\$6\\\$" "$FIXTURE/etc/shadow"
    check "§C2 audit recorded the user add" sudo -n grep -qF -- "settings.user.add" "$FIXTURE/var/log/dracaudit.log"
    check "§C2 audit recorded the password change" sudo -n grep -qF -- "settings.user.passwd" "$FIXTURE/var/log/dracaudit.log"

    script c3 <<'EOS'
WAIT dracsettings-tui
SEND 3
SEND e
WAIT Confirm
SEND y
WAIT Service 'dracdod.service' disabled
SEND e
WAIT Service 'dracdod.service' enabled
SEND q
EOS
    set_case_root c3 "$ROOT/c3.script"
    check "§C3 driver exit 0" test "$(cat "$ROOT/c3.rc")" -eq 0
    check_grep "§C3 quit marker printed" "$ROOT/c3.out" "SET-QUIT-OK"
    check "§C3 unit re-enabled in the fixture" grep -q "WantedBy=multi-user.target" "$FIXTURE/etc/dracinit/services/dracdod.service"

    script c4 <<'EOS'
WAIT dracsettings-tui
SEND 2
SEND G
SEND a
SEND m7group
SEND \r
WAIT Group m7group added
SEND \x1b[B
SEND \x1b[B
SEND \x1b[B
SEND \x1b[B
SEND d
WAIT Confirm
SEND y
WAIT Group m7group removed
SEND G
SEND \x1b[B
SEND \x1b[B
SEND d
WAIT Confirm
SEND y
WAIT User m7user removed
SEND q
EOS
    set_case_root c4 "$ROOT/c4.script"
    check "§C4 driver exit 0" test "$(cat "$ROOT/c4.rc")" -eq 0
    check_grep "§C4 quit marker printed" "$ROOT/c4.out" "SET-QUIT-OK"
    check "§C4 group gone from fixture" test "$(grep -c "^m7group:" "$FIXTURE/etc/group" || true)" -eq 0
    check "§C4 user gone from fixture" test "$(grep -c "^m7user:" "$FIXTURE/etc/passwd" || true)" -eq 0
else
    echo "--- §C skipped (no passwordless sudo) ---" >>"$OUT"
fi

# ---- §D refusals + --help ----
echo "--- §D refusals ---" >>"$OUT"
TERM=xterm-256color DRACSETTINGS_ROOT="$FIXTURE" "$BIN" < /dev/null >"$ROOT/d.out" 2>"$ROOT/d.err"
DRC=$?
check "§D non-tty exit 1" test "$DRC" -eq 1
check_grep "§D not-a-tty message" "$ROOT/d.err" "not ttys"
"$BIN" --help >"$ROOT/d2.out" 2>"$ROOT/d2.err"
check "§D --help exit 0" test "$?" -eq 0
check_grep "§D --help usage" "$ROOT/d2.out" "usage: dracsettings-tui"
"$BIN" --version >"$ROOT/d2b.out" 2>"$ROOT/d2b.err"
check "§D --version exit 0" test "$?" -eq 0
check_grep "§D --version prints version" "$ROOT/d2b.out" "dracsettings-tui 0.1.0"
script d-term <<'EOS'
WAIT does not know terminal type
EOS
TERM=dumb DRACSETTINGS_ROOT="$FIXTURE" python3 "$DRIVER" 80 24 "$ROOT/d-term.script" -- "$BIN" >"$ROOT/d3.out" 2>"$ROOT/d3.err"
check "§D unknown TERM exit 1" test "$?" -eq 1
check_grep "§D unknown TERM message" "$ROOT/d3.out" "does not know terminal type"
script d-small <<'EOS'
WAIT terminal too small
EOS
TERM=xterm-256color DRACSETTINGS_ROOT="$FIXTURE" python3 "$DRIVER" 20 5 "$ROOT/d-small.script" -- "$BIN" >"$ROOT/d4.out" 2>"$ROOT/d4.err"
check "§D too-small exit 1" test "$?" -eq 1
check_grep "§D too-small message" "$ROOT/d4.out" "terminal too small"

# ---- §E control channel ----
echo "--- §E control channel ---" >>"$OUT"
[ -x "$CTL" ] || { echo "dracinit binary missing: $CTL"; FAIL=$((FAIL+1)); }
# E1: no server listening — the client must say so plainly.
"$CTL" ctl status >"$ROOT/e1.out" 2>"$ROOT/e1.err"
check "§E ctl status with no server exits 1" test "$?" -eq 1
check_grep "§E ctl no-server message" "$ROOT/e1.err" "is dracinit (PID 1) running?"
"$CTL" ctl bogus >"$ROOT/e1b.out" 2>"$ROOT/e1b.err"
check "§E ctl unknown command exits 2" test "$?" -eq 2
check_grep "§E ctl usage on error" "$ROOT/e1b.err" "usage: dracinit ctl"
"$CTL" ctl start >"$ROOT/e1c.out" 2>"$ROOT/e1c.err"
check "§E ctl start without a unit exits 2" test "$?" -eq 2

if sudo -n true 2>/dev/null; then
    FAKE_LOG="$ROOT/ctl-server.log"
    : > "$FAKE_LOG"
    chmod +x "$(dirname "$0")/m7ctl-fake-server.py"
    # The fake server binds the real socket path; only root can
    # create /run/dracinit.sock, so it runs under sudo -n.
    sudo -n python3 "$(dirname "$0")/m7ctl-fake-server.py" "$FAKE_LOG" >"$ROOT/ctl-server.out" 2>"$ROOT/ctl-server.err" &
    FAKE_PID=$!
    # Wait for the socket to appear (the server binds at once).
    for _ in $(seq 1 50); do [ -S /run/dracinit.sock ] && break; sleep 0.1; done
    check "§E fake control server bound the socket" test -S /run/dracinit.sock
    # E2: the real client against the fake server (sudo: the
    # socket is 0600 root-only, so a non-root client cannot even
    # connect — that is the first auth layer).
    sudo -n "$CTL" ctl status >"$ROOT/e2.out" 2>"$ROOT/e2.err"
    check "§E ctl status via fake server exits 0" test "$?" -eq 0
    check_grep "§E ctl status lists the fake services" "$ROOT/e2.out" "dracdod.service running pid 1234"
    sudo -n "$CTL" ctl start dracdod.service >"$ROOT/e2b.out" 2>"$ROOT/e2b.err"
    check "§E ctl start via fake server exits 0" test "$?" -eq 0
    check_grep "§E ctl start reply" "$ROOT/e2b.out" "started (pid 4321)"
    check_grep "§E fake server saw STATUS" "$FAKE_LOG" "STATUS"
    check_grep "§E fake server saw START" "$FAKE_LOG" "START dracdod.service"
    # E3: the TUI's s/x keys through the same server (root, so
    # the need_root flash does not fire). dracdod.service is the
    # first row (sorted), so it is selected already.
    script e3 <<'EOS'
WAIT dracsettings-tui
SEND 3
WAIT dracdod.service
SEND s
WAIT started (pid 4321)
SEND x
WAIT dracdod.service: stopped
SEND q
EOS
    set_case_root e3 "$ROOT/e3.script"
    check "§E TUI start/stop driver exit 0" test "$(cat "$ROOT/e3.rc")" -eq 0
    check_grep "§E TUI quit marker printed" "$ROOT/e3.out" "SET-QUIT-OK"
    check_grep "§E fake server saw TUI START" "$FAKE_LOG" "START dracdod.service"
    check_grep "§E fake server saw TUI STOP" "$FAKE_LOG" "STOP dracdod.service"
    check "§E audit recorded the service start" sudo -n grep -qF -- "settings.service.start" "$FIXTURE/var/log/dracaudit.log"
    check "§E audit recorded the service stop" sudo -n grep -qF -- "settings.service.stop" "$FIXTURE/var/log/dracaudit.log"
    # E4: the TUI with no server — the flash reports the missing
    # channel. The status bar left-truncates a long flash, so the
    # driver waits on the tail that survives ("is dracinit (PID
    # 1) running?"), the same class as the §B needs-root wait.
    sudo -n kill "$FAKE_PID" 2>/dev/null
    wait "$FAKE_PID" 2>/dev/null
    check "§E fake server removed the socket on exit" test ! -S /run/dracinit.sock
    script e4 <<'EOS'
WAIT dracsettings-tui
SEND 3
WAIT dracdod.service
SEND s
WAIT is dracinit (PID 1) running?
SEND q
EOS
    set_case_root e4 "$ROOT/e4.script"
    check "§E TUI no-server driver exit 0" test "$(cat "$ROOT/e4.rc")" -eq 0
    check_grep "§E TUI no-server quit marker" "$ROOT/e4.out" "SET-QUIT-OK"
else
    echo "--- §E fake-server parts skipped (no passwordless sudo) ---" >>"$OUT"
fi

echo "M7-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
