#!/bin/bash
# Phase 8 M4 e2e — dracmon-tui + draclog view under a pty on the VPS host.
# Usage: m4-dracmon-e2e.sh <path-to-dracmon-tui> <path-to-draclog>
# §A monitor basics (open, sort keys, help, quit marker)
# §B kill flow (filter to a spawned sleep, cancel once, SIGTERM for real)
# §C log view (journal + audit, chain OK, filter, level, source, quit)
# §D log view, broken chain (tampered audit file shows BROKEN)
# §E refusals + --help (non-tty, unknown TERM, too small)
# Per-check output lives under a mktemp ROOT (never fixed /tmp paths —
# the Phase 7 M7 gate lesson). Exits non-zero when any check fails.
set -u
MON=${1:?usage: m4-dracmon-e2e.sh <dracmon-tui> <draclog>}
LOG=${2:?usage: m4-dracmon-e2e.sh <dracmon-tui> <draclog>}
DRIVER=$(dirname "$0")/m4-pty-driver.py
ROOT=$(mktemp -d /tmp/dracmon-m4-e2e.XXXXXX)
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
check_no_grep() { # check_no_grep <desc> <file> <pattern>
    local desc="$1" file="$2" pat="$3"
    if grep -qF -- "$pat" "$file"; then
        FAIL=$((FAIL+1)); log "FAIL: $desc (unexpected '$pat' in $file)"
    else
        PASS=$((PASS+1)); log "PASS: $desc"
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
# mon_case <tag> <script-file> [extra env assignments...]
mon_case() {
    local tag="$1" script="$2"; shift 2
    env "$@" TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- "$MON" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
# view_case <tag> <script-file> <journal> <audit>
view_case() {
    local tag="$1" script="$2" journal="$3" audit="$4"; shift 4
    env "$@" TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- "$LOG" view --file "$journal" --audit-file "$audit" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script() { # script <tag> — reads the steps from stdin into $ROOT/<tag>.script
    cat >"$ROOT/$1.script"
}

echo "M4-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$MON" ] || { echo "dracmon-tui binary missing: $MON"; exit 1; }
[ -x "$LOG" ] || { echo "draclog binary missing: $LOG"; exit 1; }
chmod +x "$DRIVER"

# ---- fixtures: journal + audit log ----
FIXJ="$ROOT/journal.log"
printf '%s\n' \
  '2026-11-27T10:00:00.000000Z [INFO] dracinit: boot done' \
  '2026-11-27T10:00:01.000000Z [WARN] dracdev: slow uevent, retrying' \
  '2026-11-27T10:00:02.000000Z [ERROR] dracdev: uevent failed for /devices/pci' \
  >"$FIXJ"
FIXA="$ROOT/audit.log"
"$LOG" audit append --actor drac --event login.ok --subject drac --result ok --file "$FIXA" >/dev/null
"$LOG" audit append --actor drac --event dracdo.grant --subject drac --result allow --file "$FIXA" >/dev/null
"$LOG" audit append --actor root --event test.event --subject drac --result ok --detail "probe-one" --file "$FIXA" >/dev/null
chmod 600 "$FIXA"
# Broken-chain copy: flip one hex digit in the last entry's hash.
FIXB="$ROOT/audit-broken.log"
cp --preserve=mode "$FIXA" "$FIXB"
python3 - "$FIXB" <<'PYEOF'
import sys
p = sys.argv[1]
lines = open(p).read().splitlines()
last = lines[-1]
# The hash is the final field; flip its first hex digit.
head, _, tail = last.rpartition("|")
flip = ("0" if tail[0] != "0" else "1") + tail[1:]
open(p, "w").write("\n".join(lines[:-1] + [head + "|" + flip]) + "\n")
PYEOF

# ---- §A monitor basics ----
echo "--- §A monitor basics ---" >>"$OUT"
script a <<'EOS'
WAIT dracmon-tui
WAIT PID
SEND m
WAIT mem
SEND p
WAIT pid
SEND \x08
WAIT Help
SEND x
SEND q
EOS
mon_case a "$ROOT/a.script"
check "§A driver exit 0" test "$(cat "$ROOT/a.rc")" -eq 0
check_empty "§A driver stderr empty (termios restored)" "$ROOT/a.err"
check_grep "§A quit marker printed" "$ROOT/a.out" "MON-QUIT-OK"
check_grep "§A header shows CPU" "$ROOT/a.out" "CPU"
check_grep "§A header shows Mem" "$ROOT/a.out" "MEM"

# ---- §B kill flow ----
echo "--- §B kill flow ---" >>"$OUT"
sleep 600 &
SLEEP_PID=$!
# Give the kernel a moment to register the process before the
# monitor's first snapshot.
sleep 0.2
script b <<'EOS'
WAIT dracmon-tui
SEND /
SEND sleep
SEND \r
WAIT sleep 600
SEND k
WAIT Kill process
SEND \x1b
WAIT dracmon-tui
SEND k
WAIT Kill process
SEND 1
WAIT Confirm kill
SEND n
WAIT dracmon-tui
SEND k
WAIT Kill process
SEND 1
WAIT Confirm kill
SEND y
EOS
# The kill flash names the pid. WAIT matches the reconstructed
# screen, where the text is contiguous — the raw transcript
# cannot be grepped for it: the diff renderer only emits changed
# cells, so "killed" arrives split across writes ("k" … "led").
printf 'WAIT killed %s\n' "$SLEEP_PID" >>"$ROOT/b.script"
printf 'SEND q\n' >>"$ROOT/b.script"
mon_case b "$ROOT/b.script"
check "§B driver exit 0" test "$(cat "$ROOT/b.rc")" -eq 0
check_grep "§B quit marker printed" "$ROOT/b.out" "MON-QUIT-OK"
check "§B sleep process is actually gone" sh -c "test ! -e /proc/$SLEEP_PID || awk '{print \$3}' /proc/$SLEEP_PID/stat | grep -qx Z"
# Reap whatever is left (a zombie if the kill landed, a live
# sleep if it did not — SIGTERM ends it, then wait reaps it).
kill "$SLEEP_PID" 2>/dev/null; wait "$SLEEP_PID" 2>/dev/null

# ---- §C log view ----
echo "--- §C log view ---" >>"$OUT"
script c <<'EOS'
WAIT draclog view
WAIT audit chain OK: 3 entries
WAIT login.ok
WAIT dracdo.grant
SEND l
SEND l
WAIT level INFO+
SEND /
SEND dracdo
SEND \r
WAIT dracdo.grant
SEND \x7f\x7f\x7f\x7f\x7f\x7f
SEND \r
WAIT login.ok
SEND \x09
WAIT view journal
SEND q
EOS
view_case c "$ROOT/c.script" "$FIXJ" "$FIXA"
check "§C driver exit 0" test "$(cat "$ROOT/c.rc")" -eq 0
check_empty "§C driver stderr empty (termios restored)" "$ROOT/c.err"
check_grep "§C quit marker printed" "$ROOT/c.out" "LOGVIEW-QUIT-OK"
check_grep "§C journal line shown" "$ROOT/c.out" "boot done"
check_grep "§C error line shown" "$ROOT/c.out" "uevent failed"

# ---- §D broken chain ----
echo "--- §D broken chain ---" >>"$OUT"
script d <<'EOS'
WAIT draclog view
WAIT audit chain BROKEN
WAIT login.ok
SEND q
EOS
view_case d "$ROOT/d.script" "$FIXJ" "$FIXB"
check "§D driver exit 0" test "$(cat "$ROOT/d.rc")" -eq 0
check_grep "§D quit marker printed" "$ROOT/d.out" "LOGVIEW-QUIT-OK"
check_grep "§D broken chain shown, entries still listed" "$ROOT/d.out" "dracdo.grant"

# ---- §E refusals + --help ----
echo "--- §E refusals ---" >>"$OUT"
TERM=xterm-256color "$MON" < /dev/null >"$ROOT/e.out" 2>"$ROOT/e.err"
ERC=$?
check "§E dracmon non-tty exit 1" test "$ERC" -eq 1
check_grep "§E dracmon not-a-tty message" "$ROOT/e.err" "not ttys"
TERM=xterm-256color "$LOG" view --file "$FIXJ" --audit-file "$FIXA" < /dev/null >"$ROOT/e2.out" 2>"$ROOT/e2.err"
ERC=$?
check "§E view non-tty exit 1" test "$ERC" -eq 1
check_grep "§E view not-a-tty message" "$ROOT/e2.err" "not ttys"
"$MON" --help >"$ROOT/e3.out" 2>"$ROOT/e3.err"
check "§E dracmon --help exit 0" test "$?" -eq 0
check_grep "§E dracmon --help usage" "$ROOT/e3.out" "usage: dracmon-tui"
"$MON" --version >"$ROOT/e3b.out" 2>"$ROOT/e3b.err"
check "§E dracmon --version exit 0" test "$?" -eq 0
check_grep "§E dracmon --version prints version" "$ROOT/e3b.out" "dracmon-tui 0.1.0"
"$LOG" view --help >"$ROOT/e4.out" 2>"$ROOT/e4.err"
check "§E view --help exit 0" test "$?" -eq 0
check_grep "§E view --help usage" "$ROOT/e4.out" "usage: draclog view"
"$LOG" view --bogus >"$ROOT/e4b.out" 2>"$ROOT/e4b.err"
check "§E view unknown arg exit 1" test "$?" -eq 1
script e-term <<'EOS'
WAIT does not know terminal type
EOS
TERM=dumb python3 "$DRIVER" 80 24 "$ROOT/e-term.script" -- "$MON" >"$ROOT/e5.out" 2>"$ROOT/e5.err"
check "§E unknown TERM exit 1" test "$?" -eq 1
check_grep "§E unknown TERM message" "$ROOT/e5.out" "does not know terminal type"
script e-small <<'EOS'
WAIT terminal too small
EOS
TERM=xterm-256color python3 "$DRIVER" 20 5 "$ROOT/e-small.script" -- "$MON" >"$ROOT/e6.out" 2>"$ROOT/e6.err"
check "§E too-small exit 1" test "$?" -eq 1
check_grep "§E too-small message" "$ROOT/e6.out" "terminal too small"

echo "M4-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
