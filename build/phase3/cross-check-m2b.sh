#!/bin/bash
# dracsh Phase 3 M2b cross-check: run each case under host bash and
# under the release dracsh, in fresh temp dirs, and compare stdout,
# stderr (program name stripped, whitespace squeezed) and exit code.
# Usage: cross-check-m2b.sh
set -u
DRACSH="$HOME/dracos/target/release/dracsh"
PASS=0
FAIL=0

# Strip the reporting shell's name (and line number) from stderr:
# bash reports top-level errors as `bash: line N: ...` but errors
# raised while running a function body as `environment: line N: ...`
# (the function's execution environment); dracsh reports `dracsh: ...`.
# The message text, stdout and exit code are what the cases compare.
norm() { sed -E 's/^(bash|dracsh|environment): (line [0-9]+: )?//; s/[[:space:]]+/ /g; s/^ //; s/ $//' ; }

# run_case NAME [stderr=ignore] — script on stdin.
run_case() {
    local name="$1" stderr_mode="${2:-strict}"
    local script
    script=$(cat)
    local db dd
    db=$(mktemp -d); dd=$(mktemp -d)
    # Non-interactive bash does not expand aliases unless
    # expand_aliases is set (verified: `type x` on an alias reports
    # "not found" without it). dracsh always expands aliases, so the
    # bash side runs with -O expand_aliases for a fair comparison.
    (cd "$db" && bash -O expand_aliases -c "$script" >out.txt 2>err.txt; echo $? > code.txt)
    (cd "$dd" && "$DRACSH" -c "$script" >out.txt 2>err.txt; echo $? > code.txt)
    local ok=1
    cmp -s "$db/out.txt" "$dd/out.txt" || ok=0
    cmp -s "$db/code.txt" "$dd/code.txt" || ok=0
    if [ "$stderr_mode" = strict ]; then
        diff <(norm <"$db/err.txt") <(norm <"$dd/err.txt") >/dev/null || ok=0
    fi
    if [ $ok -eq 1 ]; then
        PASS=$((PASS + 1))
    else
        FAIL=$((FAIL + 1))
        echo "FAIL: $name"
        echo "  script: $(echo "$script" | tr '\n' ';')"
        echo "  bash   out=[$(cat "$db/out.txt" | tr '\n' '|')] code=$(cat "$db/code.txt") err=[$(norm <"$db/err.txt" | tr '\n' '|')]"
        echo "  dracsh out=[$(cat "$dd/out.txt" | tr '\n' '|')] code=$(cat "$dd/code.txt") err=[$(norm <"$dd/err.txt" | tr '\n' '|')]"
    fi
    rm -rf "$db" "$dd"
}

# --- heredoc ---

run_case heredoc-basic <<'CASE'
cat <<EOF
hello
world
EOF
CASE

run_case heredoc-expansion <<'CASE'
x=world
cat <<EOF
hello $x $((1+2)) $(echo cmd)
EOF
CASE

run_case heredoc-quoted <<'CASE'
x=world
cat <<'EOF'
hello $x
EOF
CASE

run_case heredoc-strip-tabs <<'CASE'
cat <<-EOF
	hello
		world
	EOF
CASE

run_case heredoc-multiple <<'CASE'
cat <<A <<B
first
A
second
B
CASE

run_case heredoc-pipeline <<'CASE'
cat <<EOF | grep l
hello
world
EOF
CASE

run_case heredoc-redirect-file <<'CASE'
cat <<EOF > out.txt
hello
EOF
cat out.txt
CASE

run_case heredoc-unterminated <<'CASE'
cat <<EOF
hello
CASE

run_case heredoc-fd3 <<'CASE'
cat 3<<EOF <&3
hello
EOF
CASE

# --- herestring ---

run_case herestring-basic <<'CASE'
cat <<< "hello world"
CASE

run_case herestring-read <<'CASE'
read -r line <<< abc
echo "line=[$line]"
CASE

run_case herestring-expansion <<'CASE'
x=hi
cat <<< "$x there"
CASE

# --- alias ---

run_case alias-newline <<'CASE'
alias ll="echo hi"
ll
CASE

run_case alias-sameline <<'CASE'
alias ll="echo hi"; ll
CASE

run_case alias-semicolon-newline <<'CASE'
alias ll="echo hi";
ll
CASE

run_case alias-list <<'CASE'
alias x="echo X"
alias y="ls -l"
alias
CASE

run_case alias-type <<'CASE'
alias x="echo X"
type x
CASE

run_case alias-unalias <<'CASE'
alias a="echo A"
unalias a
a
CASE

run_case alias-unalias-all <<'CASE'
alias a="echo A"
alias b="echo B"
unalias -a
alias
CASE

run_case alias-trailing-space <<'CASE'
alias e="echo "
alias hi="echo HI"
e hi
CASE

run_case alias-cycle <<'CASE'
alias a="b"
alias b="a"
a
CASE

run_case alias-p-option <<'CASE'
alias x="echo X"
alias -p
CASE

run_case alias-in-compound <<'CASE'
if true; then alias q="echo Q"; fi
q
CASE

# --- trap ---

run_case trap-term <<'CASE'
trap 'echo trapped' TERM
kill -TERM $$
echo after=$?
CASE

run_case trap-exit-status <<'CASE'
trap 'echo exiting-$?' EXIT
exit 3
CASE

run_case trap-exit-normal <<'CASE'
trap 'echo exiting-$?' EXIT
false
echo after-false
CASE

run_case trap-ignore <<'CASE'
trap "" TERM
kill -TERM $$
echo survived
CASE

run_case trap-reset <<'CASE'
trap 'echo trapped' TERM
trap - TERM
kill -TERM $$
echo survived
CASE

run_case trap-err <<'CASE'
trap 'echo err-trap' ERR
false
echo after=$?
CASE

run_case trap-p <<'CASE'
trap 'echo hi' USR1
trap -p USR1
trap -p TERM
CASE

run_case trap-list <<'CASE'
trap 'echo bye' EXIT
trap 'echo hi' TERM
trap
CASE

run_case trap-l <<'CASE'
trap -l
CASE

run_case trap-invalid <<'CASE'
trap 'echo x' BOGUS
CASE

run_case trap-kill-noop <<'CASE'
trap 'echo x' KILL
echo rc=$?
CASE

run_case trap-subshell-exit <<'CASE'
x=$(trap 'echo sub-trap' EXIT; echo in-sub)
echo "got=[$x]"
CASE

run_case trap-multi <<'CASE'
trap 'echo got-it' USR1 USR2
kill -USR1 $$
kill -USR2 $$
echo done
CASE

# --- select ---

run_case select-basic <<'CASE'
select x in a b c; do echo "picked=[$x] reply=[$REPLY]"; break; done <<< "2"
CASE

run_case select-empty-line <<'CASE'
select x in a b; do echo "picked=[$x]"; break; done <<EOF

1
EOF
CASE

run_case select-invalid <<'CASE'
select x in a b; do echo "picked=[$x] reply=[$REPLY]"; break; done <<EOF
9
EOF
CASE

run_case select-nonnumeric <<'CASE'
select x in a b; do echo "picked=[$x] reply=[$REPLY]"; break; done <<EOF
abc
EOF
CASE

run_case select-no-in <<'CASE'
f() { select x; do echo "picked=[$x]"; break; done <<EOF
1
EOF
}
f a b
CASE

run_case select-ps3 <<'CASE'
PS3="pick> "
select x in a b; do echo "picked=[$x]"; break; done <<EOF
1
EOF
CASE

run_case select-break-after-false <<'CASE'
select x in a; do false; break; done <<EOF
1
EOF
echo rc=$?
CASE

run_case select-eof <<'CASE'
select x in a b; do echo "picked=[$x]"; done <<EOF
EOF
echo rc=$?
CASE

run_case select-eof-after-body <<'CASE'
select x in a; do true; done <<EOF
1
EOF
echo rc=$?
CASE

echo "M2b cross-check: $PASS passed, $FAIL failed"
exit "$([ "$FAIL" -eq 0 ] && echo 0 || echo 1)"
