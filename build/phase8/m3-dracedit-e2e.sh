#!/bin/bash
# Phase 8 M3 e2e — dracedit under a pty on the VPS host.
# Usage: m3-dracedit-e2e.sh <path-to-dracedit>
# §A edit + save (cursor, typing, save flash, quit marker)
# §B undo (multi-step, incl. a newline)
# §C search (find, next, previous, not-found)
# §D save-as (new path, original untouched)
# §E read-only (banner, edits ignored, save refuses)
# §F refusals + --help (non-tty, unknown TERM, too small, binary)
# §G quit with unsaved changes (confirm dialog, cancel + confirm)
# §H help overlay
# Per-check output lives under a mktemp ROOT (never fixed /tmp paths —
# the Phase 7 M7 gate lesson). Exits non-zero when any check fails.
set -u
ED=${1:?usage: m3-dracedit-e2e.sh <dracedit>}
DRIVER=$(dirname "$0")/m3-pty-driver.py
ROOT=$(mktemp -d /tmp/dracedit-m3-e2e.XXXXXX)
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
# ed_case <tag> <file> <script-file> [extra env assignments...]
ed_case() {
    local tag="$1" file="$2" script="$3"; shift 3
    env "$@" TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- "$ED" "$file" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script() { # script <tag> — reads the steps from stdin into $ROOT/<tag>.script
    cat >"$ROOT/$1.script"
}

echo "M3-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$ED" ] || { echo "dracedit binary missing: $ED"; exit 1; }
chmod +x "$DRIVER"

# ---- fixtures ----
FIXA="$ROOT/f-a"; mkdir -p "$FIXA"
printf 'alpha\nbeta\n' >"$FIXA/a.txt"
FIXB="$ROOT/f-b"; mkdir -p "$FIXB"
printf 'one\ntwo\n' >"$FIXB/b.txt"
FIXC="$ROOT/f-c"; mkdir -p "$FIXC"
printf 'foo bar\nbaz foo\nqux\n' >"$FIXC/c.txt"
FIXD="$ROOT/f-d"; mkdir -p "$FIXD"
printf 'hi\n' >"$FIXD/d.txt"
FIXE="$ROOT/f-e"; mkdir -p "$FIXE"
printf 'locked\n' >"$FIXE/e.txt"; chmod 444 "$FIXE/e.txt"
FIXG="$ROOT/f-g"; mkdir -p "$FIXG"
printf 'keep\n' >"$FIXG/g.txt"
FIXH="$ROOT/f-h"; mkdir -p "$FIXH"
printf 'help me\n' >"$FIXH/h.txt"
FIXBIN="$ROOT/f-bin"; mkdir -p "$FIXBIN"
printf 'a\0b\0' >"$FIXBIN/bin.dat"

# ---- §A edit + save ----
echo "--- §A edit/save ---" >>"$OUT"
script a <<'EOS'
WAIT dracedit
SEND \x1b[F
SEND !
WAIT Ln 1, Col 7
SEND \x13
WAIT saved
SEND \x11
EOS
ed_case a "$FIXA/a.txt" "$ROOT/a.script"
check "§A driver exit 0" test "$(cat "$ROOT/a.rc")" -eq 0
check_empty "§A driver stderr empty (termios restored)" "$ROOT/a.err"
check_grep "§A quit marker printed" "$ROOT/a.out" "EDIT-QUIT-OK"
check "§A save wrote the edit" grep -q "alpha!" "$FIXA/a.txt"
check "§A second line untouched" grep -q "^beta$" "$FIXA/a.txt"

# ---- §B undo ----
echo "--- §B undo ---" >>"$OUT"
script b <<'EOS'
WAIT dracedit
SEND X
SEND \r
SEND Y
SEND \x1a
SEND \x1a
SEND \x1a
SEND \x13
WAIT saved
SEND \x11
EOS
ed_case b "$FIXB/b.txt" "$ROOT/b.script"
check "§B driver exit 0" test "$(cat "$ROOT/b.rc")" -eq 0
check "§B undo removed all three edits" cmp -s "$FIXB/b.txt" <(printf 'one\ntwo\n')
check_grep "§B quit marker printed" "$ROOT/b.out" "EDIT-QUIT-OK"

# ---- §C search ----
echo "--- §C search ---" >>"$OUT"
script c <<'EOS'
WAIT dracedit
SEND \x06
SEND foo
SEND \r
WAIT Ln 1, Col 1
SEND \x0e
WAIT Ln 2, Col 5
SEND \x10
WAIT Ln 1, Col 1
SEND \x06
SEND \x7f\x7f\x7f
SEND zzz
SEND \r
WAIT not found: zzz
SEND x
SEND \x11
EOS
ed_case c "$FIXC/c.txt" "$ROOT/c.script"
check "§C driver exit 0" test "$(cat "$ROOT/c.rc")" -eq 0
check "§C search left the file untouched" cmp -s "$FIXC/c.txt" <(printf 'foo bar\nbaz foo\nqux\n')
check_grep "§C quit marker printed" "$ROOT/c.out" "EDIT-QUIT-OK"

# ---- §D save-as ----
echo "--- §D save-as ---" >>"$OUT"
# Clear the prefilled path (N backspaces, one per char) then type
# the new absolute path. The step line is generated, not hand-written.
P="$FIXD/d.txt"
{
  echo "WAIT dracedit"
  echo "SEND X"
  echo "SEND \x17"
  printf 'SEND %s\n' "$(printf '\\x7f%.0s' $(seq 1 ${#P}))"
  echo "SEND $FIXD/copy.txt"
  echo "SEND \r"
  echo "WAIT saved as"
  echo "SEND \x11"
} >"$ROOT/d.script"
ed_case d "$FIXD/d.txt" "$ROOT/d.script"
check "§D driver exit 0" test "$(cat "$ROOT/d.rc")" -eq 0
check "§D save-as wrote the new file" grep -q "^Xhi$" "$FIXD/copy.txt"
check "§D original untouched" cmp -s "$FIXD/d.txt" <(printf 'hi\n')
check_grep "§D quit marker names the new path" "$ROOT/d.out" "EDIT-QUIT-OK $FIXD/copy.txt"

# ---- §E read-only ----
echo "--- §E read-only ---" >>"$OUT"
script e <<'EOS'
WAIT READ-ONLY
SEND x
SEND \x13
WAIT save failed
SEND x
SEND \x11
EOS
ed_case e "$FIXE/e.txt" "$ROOT/e.script"
check "§E driver exit 0" test "$(cat "$ROOT/e.rc")" -eq 0
check "§E edit ignored, file unchanged" cmp -s "$FIXE/e.txt" <(printf 'locked\n')
check_grep "§E quit marker printed" "$ROOT/e.out" "EDIT-QUIT-OK"

# ---- §F refusals + --help ----
echo "--- §F refusals ---" >>"$OUT"
TERM=xterm-256color "$ED" "$FIXA/a.txt" < /dev/null >"$ROOT/f.out" 2>"$ROOT/f.err"
FRC=$?
check "§F non-tty exit 1" test "$FRC" -eq 1
check_grep "§F not-a-tty message" "$ROOT/f.err" "not ttys"
# Regression (Phase 8 M3 verify): a directory argument must not
# shadow the non-tty refusal — the sysroot smoke runs
# `dracedit /tmp` with stdin /dev/null and expects "not ttys".
TERM=xterm-256color "$ED" /tmp < /dev/null >"$ROOT/f0.out" 2>"$ROOT/f0.err"
check "§F directory + non-tty exit 1" test "$?" -eq 1
check_grep "§F directory + non-tty message" "$ROOT/f0.err" "not ttys"
"$ED" --help >"$ROOT/f2.out" 2>"$ROOT/f2.err"
check "§F --help exit 0" test "$?" -eq 0
check_grep "§F --help usage" "$ROOT/f2.out" "usage: dracedit"
"$ED" --version >"$ROOT/f2b.out" 2>"$ROOT/f2b.err"
check "§F --version exit 0" test "$?" -eq 0
check_grep "§F --version prints version" "$ROOT/f2b.out" "dracedit 0.1.0"
"$ED" >"$ROOT/f2c.out" 2>"$ROOT/f2c.err"
check "§F no-arg exit 1" test "$?" -eq 1
check_grep "§F no-arg usage" "$ROOT/f2c.err" "usage: dracedit"
# The binary refusal is exercised under a pty: since the terminal
# is entered before the file is loaded, a non-tty run would report
# "not ttys" instead of "not a text file".
script f-bin <<'EOS'
WAIT not a text file
EOS
TERM=xterm-256color python3 "$DRIVER" 80 24 "$ROOT/f-bin.script" -- "$ED" "$FIXBIN/bin.dat" >"$ROOT/f3.out" 2>"$ROOT/f3.err"
check "§F binary file exit 1" test "$?" -eq 1
check_grep "§F binary refusal message" "$ROOT/f3.out" "not a text file"
script f-term <<'EOS'
WAIT does not know terminal type
EOS
TERM=dumb python3 "$DRIVER" 80 24 "$ROOT/f-term.script" -- "$ED" "$FIXA/a.txt" >"$ROOT/f4.out" 2>"$ROOT/f4.err"
check "§F unknown TERM exit 1" test "$?" -eq 1
check_grep "§F unknown TERM message" "$ROOT/f4.out" "does not know terminal type"
script f-small <<'EOS'
WAIT terminal too small
EOS
TERM=xterm-256color python3 "$DRIVER" 20 5 "$ROOT/f-small.script" -- "$ED" "$FIXA/a.txt" >"$ROOT/f5.out" 2>"$ROOT/f5.err"
check "§F too-small exit 1" test "$?" -eq 1
check_grep "§F too-small message" "$ROOT/f5.out" "terminal too small"

# ---- §G quit with unsaved changes ----
echo "--- §G quit confirm ---" >>"$OUT"
script g <<'EOS'
WAIT dracedit
SEND x
SEND \x11
WAIT Unsaved changes
SEND n
WAIT dracedit
SEND \x11
WAIT Unsaved changes
SEND y
EOS
ed_case g "$FIXG/g.txt" "$ROOT/g.script"
check "§G driver exit 0" test "$(cat "$ROOT/g.rc")" -eq 0
check "§G cancel kept the edit unsaved (file unchanged)" cmp -s "$FIXG/g.txt" <(printf 'keep\n')
check_grep "§G quit marker printed after confirm" "$ROOT/g.out" "EDIT-QUIT-OK"

# ---- §H help ----
echo "--- §H help ---" >>"$OUT"
script h <<'EOS'
WAIT dracedit
SEND \x08
WAIT Help
SEND x
SEND \x11
EOS
ed_case h "$FIXH/h.txt" "$ROOT/h.script"
check "§H driver exit 0" test "$(cat "$ROOT/h.rc")" -eq 0
check_grep "§H help lists save" "$ROOT/h.out" "Ctrl+S"
check_grep "§H quit marker printed" "$ROOT/h.out" "EDIT-QUIT-OK"

echo "M3-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
