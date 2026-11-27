#!/bin/bash
# Phase 8 M1 e2e — dractui framework under a pty on the VPS host.
# Usage: m1-dractui-e2e.sh <path-to-dractui-demo>
# §A pty navigation + termios restore, §B NO_COLOR, §C unknown TERM,
# §D terminal too small, §E non-tty refusal, §F 16-colour TERM,
# §G mid-run resize.
# Per-check output lives under a mktemp ROOT (never fixed /tmp paths —
# the Phase 7 M7 gate lesson: a stale root-owned /tmp file breaks
# every later run). Exits non-zero when any check fails.
set -u
DEMO=${1:?usage: m1-dractui-e2e.sh <dractui-demo>}
DRIVER=$(dirname "$0")/m1-pty-driver.py
ROOT=$(mktemp -d /tmp/dractui-m1-e2e.XXXXXX)
OUT="$ROOT/e2e.out"; ERR="$ROOT/e2e.err"
PASS=0; FAIL=0
log() { echo "$*" | tee -a "$OUT"; }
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

echo "M1-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$DEMO" ] || { echo "demo binary missing: $DEMO"; exit 1; }

# §A — pty navigation: title, two Downs, q. The driver verifies
# termios restoration itself (DRIVER-FAIL on stderr forces rc 1).
echo "--- §A pty navigation ---" >>"$OUT"
TERM=xterm-256color python3 "$DRIVER" 80 24 -- "$DEMO" >"$ROOT/a.out" 2>"$ROOT/a.err"
ARC=$?
# The rc is asserted directly (not via check_rc) so the transcript
# files are the ones this section produced.
if [ "$ARC" -eq 0 ]; then PASS=$((PASS+1)); log "PASS: §A driver exit 0";
else FAIL=$((FAIL+1)); log "FAIL: §A driver exit $ARC (see $ROOT/a.err)"; fi
check_empty "§A driver stderr empty (no DRIVER-FAIL)" "$ROOT/a.err"
check_grep "§A title shown" "$ROOT/a.out" "dractui demo"
check_grep "§A alternate screen entered" "$ROOT/a.out" "$(printf '\x1b[?1049h')"
check_grep "§A alternate screen left" "$ROOT/a.out" "$(printf '\x1b[?1049l')"
check_grep "§A two Downs land on item 3" "$ROOT/a.out" "DEMO-QUIT-OK selected: item 3"
check_grep "§A selection marker present" "$ROOT/a.out" "> item 3"

# §B — NO_COLOR: no SGR sequences at all (cursor moves are fine).
echo "--- §B NO_COLOR ---" >>"$OUT"
NO_COLOR=1 TERM=xterm-256color python3 "$DRIVER" 80 24 -- "$DEMO" >"$ROOT/b.out" 2>"$ROOT/b.err"
BRC=$?
if [ "$BRC" -eq 0 ]; then PASS=$((PASS+1)); log "PASS: §B driver exit 0";
else FAIL=$((FAIL+1)); log "FAIL: §B driver exit $BRC"; fi
check_empty "§B driver stderr empty" "$ROOT/b.err"
check_no_grep "§B no 256-colour SGR" "$ROOT/b.out" "38;5"
check_no_grep "§B no bold SGR" "$ROOT/b.out" "[1m"
check_grep "§B UI still renders" "$ROOT/b.out" "DEMO-QUIT-OK selected: item 3"

# §C — unknown TERM refuses before touching the terminal.
echo "--- §C unknown TERM ---" >>"$OUT"
TERM=dumb python3 "$DRIVER" 80 24 -- "$DEMO" >"$ROOT/c2.out" 2>"$ROOT/c2.err"
CRC=$?
if [ "$CRC" -eq 1 ]; then PASS=$((PASS+1)); log "PASS: §C exit 1";
else FAIL=$((FAIL+1)); log "FAIL: §C exit $CRC (want 1)"; fi
check_grep "§C TERM refusal message" "$ROOT/c2.out" "does not know terminal type"
check_no_grep "§C no alternate screen on refusal" "$ROOT/c2.out" "$(printf '\x1b[?1049h')"

# §D — terminal too small refuses.
echo "--- §D too small ---" >>"$OUT"
TERM=xterm-256color python3 "$DRIVER" 20 5 -- "$DEMO" >"$ROOT/d.out" 2>"$ROOT/d.err"
DRC=$?
if [ "$DRC" -eq 1 ]; then PASS=$((PASS+1)); log "PASS: §D exit 1";
else FAIL=$((FAIL+1)); log "FAIL: §D exit $DRC (want 1)"; fi
check_grep "§D too-small message" "$ROOT/d.out" "terminal too small"

# §E — non-tty stdin/stdout refuses.
echo "--- §E non-tty ---" >>"$OUT"
TERM=xterm-256color "$DEMO" < /dev/null >"$ROOT/e.out" 2>"$ROOT/e.err"
ERC=$?
if [ "$ERC" -eq 1 ]; then PASS=$((PASS+1)); log "PASS: §E exit 1";
else FAIL=$((FAIL+1)); log "FAIL: §E exit $ERC (want 1)"; fi
check_grep "§E not-a-tty message" "$ROOT/e.err" "not ttys"

# §F — 16-colour TERM renders (linux console).
echo "--- §F 16-colour TERM ---" >>"$OUT"
TERM=linux python3 "$DRIVER" 80 24 -- "$DEMO" >"$ROOT/f.out" 2>"$ROOT/f.err"
FRC=$?
if [ "$FRC" -eq 0 ]; then PASS=$((PASS+1)); log "PASS: §F driver exit 0";
else FAIL=$((FAIL+1)); log "FAIL: §F driver exit $FRC"; fi
check_grep "§F UI renders on linux TERM" "$ROOT/f.out" "DEMO-QUIT-OK selected: item 3"

# §G — mid-run resize: title renders again at the new size.
echo "--- §G resize ---" >>"$OUT"
DRIVER_RESIZE=100,30 TERM=xterm-256color python3 "$DRIVER" 80 24 -- "$DEMO" >"$ROOT/g.out" 2>"$ROOT/g.err"
GRC=$?
if [ "$GRC" -eq 0 ]; then PASS=$((PASS+1)); log "PASS: §G driver exit 0";
else FAIL=$((FAIL+1)); log "FAIL: §G driver exit $GRC"; fi
check_grep "§G still quits cleanly after resize" "$ROOT/g.out" "DEMO-QUIT-OK selected: item 3"
# The title is drawn at least twice: once at 80x24, once after the
# resize to 100x30 (a second full render).
TITLE_COUNT=$(grep -ao "dractui demo" "$ROOT/g.out" | wc -l)
if [ "$TITLE_COUNT" -ge 2 ]; then PASS=$((PASS+1)); log "PASS: §G title rendered $TITLE_COUNT times (resize redraw)";
else FAIL=$((FAIL+1)); log "FAIL: §G title rendered $TITLE_COUNT times (want >= 2)"; fi

echo "M1-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
