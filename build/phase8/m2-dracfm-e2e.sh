#!/bin/bash
# Phase 8 M2 e2e — dracfm-tui under a pty on the VPS host.
# Usage: m2-dracfm-e2e.sh <path-to-dracfm-tui>
# §A navigate (enter subdir, back to parent, quit)
# §B symlink loop refused with a message, never followed
# §C ops: mkdir, rename, copy, move, delete file, delete tree (typed yes), delete cancel
# §D hidden toggle, sort cycle, help overlay
# §E non-tty refusal, --help, unknown TERM, too small
# §F open a text file in dracedit (stub in PATH), binary file refused
# Per-check output lives under a mktemp ROOT (never fixed /tmp paths —
# the Phase 7 M7 gate lesson). Exits non-zero when any check fails.
set -u
FM=${1:?usage: m2-dracfm-e2e.sh <dracfm-tui>}
DRIVER=$(dirname "$0")/m2-pty-driver.py
ROOT=$(mktemp -d /tmp/dracfm-m2-e2e.XXXXXX)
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
# fm_case <tag> <fixture-dir> <script-file> [extra env assignments...]
# Runs the driver; transcript in $ROOT/<tag>.out, stderr in $ROOT/<tag>.err,
# driver rc in $ROOT/<tag>.rc.
fm_case() {
    local tag="$1" fix="$2" script="$3"; shift 3
    env "$@" TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- "$FM" "$fix" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script() { # script <tag> — reads the steps from stdin into $ROOT/<tag>.script
    cat >"$ROOT/$1.script"
}

echo "M2-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$FM" ] || { echo "dracfm-tui binary missing: $FM"; exit 1; }
chmod +x "$DRIVER"

# ---- fixtures ----
FIXA="$ROOT/fix-a"; mkdir -p "$FIXA/subdir"
printf 'hello a\n' >"$FIXA/a.txt"
printf 'inner\n' >"$FIXA/subdir/inner.txt"
FIXB="$ROOT/fix-b"; mkdir -p "$FIXB/loopdir"
ln -s .. "$FIXB/loopdir/loop"
FIXDEL="$ROOT/fix-del"; mkdir -p "$FIXDEL"; printf 'x\n' >"$FIXDEL/victim.txt"
FIXMK="$ROOT/fix-mkdir"; mkdir -p "$FIXMK"
FIXREN="$ROOT/fix-ren"; mkdir -p "$FIXREN"; printf 'x\n' >"$FIXREN/old.txt"
FIXCP="$ROOT/fix-cp"; mkdir -p "$FIXCP"; printf 'x\n' >"$FIXCP/src.txt"
FIXMV="$ROOT/fix-mv"; mkdir -p "$FIXMV"; printf 'x\n' >"$FIXMV/mv.txt"
FIXTREE="$ROOT/fix-tree"; mkdir -p "$FIXTREE/tree"; printf 'x\n' >"$FIXTREE/tree/inner.txt"
FIXTREE2="$ROOT/fix-tree2"; mkdir -p "$FIXTREE2/tree2"; printf 'x\n' >"$FIXTREE2/tree2/inner.txt"
FIXHID="$ROOT/fix-hid"; mkdir -p "$FIXHID"; printf 'v\n' >"$FIXHID/visible.txt"; printf 'h\n' >"$FIXHID/.hidden"
FIXEDIT="$ROOT/fix-edit"; mkdir -p "$FIXEDIT"; printf 'note\n' >"$FIXEDIT/note.txt"
FIXBIN="$ROOT/fix-bin"; mkdir -p "$FIXBIN"; printf 'a\0b\0' >"$FIXBIN/bin.dat"
# dracedit stub for §F: records its arguments, exits at once.
mkdir -p "$ROOT/stubbin"
printf '#!/bin/sh\necho "EDITED: $@" >> "%s/edit-marker"\n' "$ROOT" >"$ROOT/stubbin/dracedit"
chmod +x "$ROOT/stubbin/dracedit"

# ---- §A navigate ----
echo "--- §A navigate ---" >>"$OUT"
script a <<'EOS'
WAIT dracfm
SEND \r
WAIT 1 items
SEND \x7f
WAIT 2 items
SEND q
EOS
fm_case a "$FIXA" "$ROOT/a.script"
check "§A driver exit 0" test "$(cat "$ROOT/a.rc")" -eq 0
check_empty "§A driver stderr empty (termios restored)" "$ROOT/a.err"
check_grep "§A title shown" "$ROOT/a.out" "dracfm"
# Entry/return are proven by the driver's screen WAITs ("1 items"
# inside subdir, "2 items" back in the parent — the diff renderer
# never re-emits an unchanged row, so those counts are not greppable
# in the raw transcript) plus the quit marker below.
check_grep "§A back to parent" "$ROOT/a.out" "FM-QUIT-OK"
check_grep "§A quit marker names the parent dir" "$ROOT/a.out" "FM-QUIT-OK $FIXA"

# ---- §B symlink loop ----
echo "--- §B symlink loop ---" >>"$OUT"
script b <<'EOS'
WAIT dracfm
SEND \r
SEND \r
WAIT symlink loop
SEND x
SEND q
EOS
fm_case b "$FIXB" "$ROOT/b.script"
check "§B driver exit 0" test "$(cat "$ROOT/b.rc")" -eq 0
check_empty "§B driver stderr empty" "$ROOT/b.err"
check_grep "§B loop refused with a message" "$ROOT/b.out" "symlink loop"
check_grep "§B still quits cleanly after the refusal" "$ROOT/b.out" "FM-QUIT-OK"

# ---- §C ops ----
echo "--- §C ops ---" >>"$OUT"
script c-mkdir <<'EOS'
WAIT dracfm
SEND m
SEND mydir
SEND \r
WAIT created mydir
SEND q
EOS
fm_case c-mkdir "$FIXMK" "$ROOT/c-mkdir.script"
check "§C mkdir driver exit 0" test "$(cat "$ROOT/c-mkdir.rc")" -eq 0
check "§C mkdir created the directory" test -d "$FIXMK/mydir"

script c-del <<'EOS'
WAIT dracfm
SEND d
WAIT Delete victim.txt?
SEND y
WAIT deleted victim.txt
SEND q
EOS
fm_case c-del "$FIXDEL" "$ROOT/c-del.script"
check "§C delete driver exit 0" test "$(cat "$ROOT/c-del.rc")" -eq 0
check "§C delete removed the file" test ! -e "$FIXDEL/victim.txt"

script c-ren <<'EOS'
WAIT dracfm
SEND r
SEND \x7f\x7f\x7f\x7f\x7f\x7f\x7f
SEND new.txt
SEND \r
WAIT renamed to new.txt
SEND q
EOS
fm_case c-ren "$FIXREN" "$ROOT/c-ren.script"
check "§C rename driver exit 0" test "$(cat "$ROOT/c-ren.rc")" -eq 0
check "§C rename produced new.txt" test -f "$FIXREN/new.txt"
check "§C rename removed old.txt" test ! -e "$FIXREN/old.txt"

script c-cp <<'EOS'
WAIT dracfm
SEND c
SEND \x7f\x7f\x7f\x7f\x7f\x7f\x7f
SEND dst.txt
SEND \r
WAIT copied to dst.txt
SEND q
EOS
fm_case c-cp "$FIXCP" "$ROOT/c-cp.script"
check "§C copy driver exit 0" test "$(cat "$ROOT/c-cp.rc")" -eq 0
check "§C copy produced dst.txt" test -f "$FIXCP/dst.txt"
check "§C copy kept src.txt" test -f "$FIXCP/src.txt"

script c-mv <<'EOS'
WAIT dracfm
SEND x
SEND \x7f\x7f\x7f\x7f\x7f\x7f
SEND gone.txt
SEND \r
WAIT moved to gone.txt
SEND q
EOS
fm_case c-mv "$FIXMV" "$ROOT/c-mv.script"
check "§C move driver exit 0" test "$(cat "$ROOT/c-mv.rc")" -eq 0
check "§C move produced gone.txt" test -f "$FIXMV/gone.txt"
check "§C move removed mv.txt" test ! -e "$FIXMV/mv.txt"

script c-tree <<'EOS'
WAIT dracfm
SEND d
WAIT is not empty
SEND yes
SEND \r
WAIT deleted tree
SEND q
EOS
fm_case c-tree "$FIXTREE" "$ROOT/c-tree.script"
check "§C tree-delete driver exit 0" test "$(cat "$ROOT/c-tree.rc")" -eq 0
check "§C tree-delete removed the tree" test ! -e "$FIXTREE/tree"

script c-cancel <<'EOS'
WAIT dracfm
SEND d
WAIT is not empty
SEND no
SEND \r
WAIT delete cancelled
SEND x
SEND q
EOS
fm_case c-cancel "$FIXTREE2" "$ROOT/c-cancel.script"
check "§C cancel driver exit 0" test "$(cat "$ROOT/c-cancel.rc")" -eq 0
check "§C cancel kept the tree" test -f "$FIXTREE2/tree2/inner.txt"

# ---- §D hidden, sort, help ----
echo "--- §D hidden/sort/help ---" >>"$OUT"
script d1 <<'EOS'
WAIT dracfm
SEND q
EOS
fm_case d1 "$FIXHID" "$ROOT/d1.script"
check "§D hidden-off driver exit 0" test "$(cat "$ROOT/d1.rc")" -eq 0
check_no_grep "§D hidden file not listed by default" "$ROOT/d1.out" ".hidden"
script d2 <<'EOS'
WAIT dracfm
SEND h
WAIT .hidden
SEND s
WAIT sort:size
SEND ?
WAIT Help
SEND x
SEND q
EOS
fm_case d2 "$FIXHID" "$ROOT/d2.script"
check "§D toggle driver exit 0" test "$(cat "$ROOT/d2.rc")" -eq 0
check_grep "§D hidden file listed after toggle" "$ROOT/d2.out" ".hidden"
# The sort cycle is proven by the driver's screen WAIT "sort:size"
# (the status bar count only changes one digit, so "sort:size" is
# not contiguous in the raw transcript).
check_grep "§D help overlay shown" "$ROOT/d2.out" "Help"

# ---- §E refusals + --help ----
echo "--- §E refusals ---" >>"$OUT"
TERM=xterm-256color "$FM" "$FIXA" < /dev/null >"$ROOT/e.out" 2>"$ROOT/e.err"
ERC=$?
check "§E non-tty exit 1" test "$ERC" -eq 1
check_grep "§E not-a-tty message" "$ROOT/e.err" "not ttys"
"$FM" --help >"$ROOT/e2.out" 2>"$ROOT/e2.err"
check "§E --help exit 0" test "$?" -eq 0
check_grep "§E --help usage" "$ROOT/e2.out" "usage: dracfm-tui"
script e-term <<'EOS'
WAIT does not know terminal type
EOS
TERM=dumb python3 "$DRIVER" 80 24 "$ROOT/e-term.script" -- "$FM" "$FIXA" >"$ROOT/e3.out" 2>"$ROOT/e3.err"
check "§E unknown TERM exit 1" test "$?" -eq 1
check_grep "§E unknown TERM message" "$ROOT/e3.out" "does not know terminal type"
script e-small <<'EOS'
WAIT terminal too small
EOS
TERM=xterm-256color python3 "$DRIVER" 20 5 "$ROOT/e-small.script" -- "$FM" "$FIXA" >"$ROOT/e4.out" 2>"$ROOT/e4.err"
check "§E too-small exit 1" test "$?" -eq 1
check_grep "§E too-small message" "$ROOT/e4.out" "terminal too small"

# ---- §F open in dracedit ----
echo "--- §F dracedit ---" >>"$OUT"
script f-edit <<'EOS'
WAIT dracfm
SEND \r
SLEEP 1
WAIT dracfm
SEND q
EOS
fm_case f-edit "$FIXEDIT" "$ROOT/f-edit.script" "PATH=$ROOT/stubbin:/usr/bin:/bin"
check "§F edit driver exit 0" test "$(cat "$ROOT/f-edit.rc")" -eq 0
check_grep "§F stub dracedit was execed with the file" "$ROOT/edit-marker" "$FIXEDIT/note.txt"
check_grep "§F FM resumed after the editor" "$ROOT/f-edit.out" "FM-QUIT-OK"
script f-bin <<'EOS'
WAIT dracfm
SEND \r
WAIT not a text file
SEND x
SEND q
EOS
fm_case f-bin "$FIXBIN" "$ROOT/f-bin.script"
check "§F binary driver exit 0" test "$(cat "$ROOT/f-bin.rc")" -eq 0
check_grep "§F binary file refused with a message" "$ROOT/f-bin.out" "not a text file"

echo "M2-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
