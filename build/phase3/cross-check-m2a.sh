#!/bin/bash
# dracsh Phase 3 M2a cross-check: run each case under host bash and
# under the release dracsh, in fresh temp dirs, and compare stdout,
# stderr (program name stripped, whitespace squeezed) and exit code.
# Usage: cross-check-m2a.sh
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
    (cd "$db" && bash -c "$script" >out.txt 2>err.txt; echo $? > code.txt)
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

run_case if-basic <<'EOF'
if true; then echo yes; else echo no; fi
EOF

run_case if-elif <<'EOF'
if false; then echo a; elif true; then echo b; else echo c; fi
EOF

run_case if-no-branch-status <<'EOF'
if false; then echo a; fi; echo rc=$?
EOF

run_case if-then-fails-status <<'EOF'
if true; then false; fi; echo rc=$?
EOF

run_case for-basic <<'EOF'
for i in a b c; do echo $i; done
EOF

run_case for-glob <<'EOF'
touch f1.txt f2.txt f.md
for f in *.txt; do echo $f; done
EOF

run_case for-nomatch-literal <<'EOF'
for f in *.nomatch; do echo $f; done
EOF

run_case for-positionals <<'EOF'
set -- x y
for i; do echo $i; done
EOF

run_case for-break <<'EOF'
for i in 1 2 3; do if [ $i -eq 2 ]; then break; fi; echo $i; done
EOF

run_case for-continue <<'EOF'
for i in 1 2 3; do if [ $i -eq 2 ]; then continue; fi; echo $i; done
EOF

run_case for-break2 <<'EOF'
for i in 1 2 3; do for j in a b; do if [ $j = b ]; then break 2; fi; echo $i$j; done; echo inner; done; echo outer
EOF

run_case for-continue2 <<'EOF'
for i in 1 2; do for j in a b c; do if [ $j = b ]; then continue 2; fi; echo $i$j; done; done
EOF

run_case while-basic <<'EOF'
n=0; while [ $n -lt 3 ]; do n=$((n+1)); echo $n; done
EOF

run_case while-never-status <<'EOF'
while false; do echo x; done; echo rc=$?
EOF

run_case until-basic <<'EOF'
n=0; until [ $n -ge 2 ]; do n=$((n+1)); done; echo $n
EOF

run_case while-break <<'EOF'
n=0; while true; do n=$((n+1)); if [ $n -ge 2 ]; then break; fi; done; echo $n
EOF

run_case while-body-status <<'EOF'
while true; do false; break; done; echo rc=$?
EOF

run_case case-basic <<'EOF'
case abc in a*) echo a-star;; b*) echo b-star;; *) echo other;; esac
EOF

run_case case-multi-pattern <<'EOF'
case z in y|z) echo yz;; *) echo other;; esac
EOF

run_case case-nomatch-status <<'EOF'
case q in a) echo a;; esac; echo rc=$?
EOF

run_case case-brace-literal <<'EOF'
case b in {a,b}) echo match;; *) echo no;; esac
EOF

run_case case-glob-slash <<'EOF'
case /usr/bin/sh in /usr/*) echo usr;; *) echo no;; esac
EOF

run_case case-in-loop <<'EOF'
for w in one two three; do case $w in one) echo 1;; two) echo 2;; *) echo x;; esac; done
EOF

run_case func-basic <<'EOF'
g() { echo "hi $1"; }; g bob
EOF

run_case func-return <<'EOF'
f() { return 3; }; f; echo rc=$?
EOF

run_case func-positional-restore <<'EOF'
set -- outer
f() { echo "in:$1"; }; f inner; echo "out:$1"
EOF

run_case func-in-loop-break <<'EOF'
stop() { break; }; for i in 1 2 3; do stop; echo $i; done; echo done
EOF

run_case func-overrides-builtin <<'EOF'
echo() { printf 'fake\n'; }; echo hi; command echo hi
EOF

run_case func-redirect-at-call <<'EOF'
f() { echo out; } > redir.txt; f; cat redir.txt
EOF

run_case func-in-pipeline <<'EOF'
f() { echo hi; }; f | cat
EOF

run_case func-return-in-source <<'EOF'
printf 'echo sourced\necho after-return\nreturn 5\necho never\n' > s.sh
source s.sh; echo rc=$?
EOF

run_case test2-pattern <<'EOF'
x=hello.txt; [[ $x == *.txt ]] && echo y || echo n
EOF

run_case test2-quoted-pattern <<'EOF'
x=hello.txt; [[ $x == "*.txt" ]] && echo y || echo n
EOF

run_case test2-regex <<'EOF'
v=v1.2.3; [[ $v =~ ^v[0-9]+\.[0-9]+ ]] && echo y || echo n
EOF

run_case test2-regex-quoted-part <<'EOF'
v=v1.2.3; [[ $v =~ "v1."[0-9] ]] && echo y || echo n
EOF

run_case test2-logic <<'EOF'
[[ -d /tmp && -f /etc/passwd ]] && echo ok
EOF

run_case test2-not-group <<'EOF'
[[ ! -f /tmp ]] && echo y || echo n
[[ ( 1 -eq 1 || 2 -eq 3 ) && 4 -gt 3 ]] && echo grouped
EOF

run_case test2-int-ops <<'EOF'
[[ 5 -gt 3 && 5 -le 5 ]] && echo y
[[ a < b && b > a ]] && echo str
EOF

run_case test2-v-o <<'EOF'
[[ -v HOME ]] && echo v-home
[[ -v NOPE_XYZ ]] && echo y || echo v-nope
[[ -o nounset ]] && echo o-on || echo o-off
EOF

run_case test2-nt-ot <<'EOF'
touch -d '2020-01-01' old.txt; touch new.txt
[[ new.txt -nt old.txt ]] && echo newer
[[ old.txt -ot new.txt ]] && echo older
[[ new.txt -ef new.txt ]] && echo same
EOF

run_case test2-brace-literal <<'EOF'
x=b; [[ $x == {a,b} ]] && echo match || echo no
EOF

run_case set-e-basic <<'EOF'
set -e; echo a; false; echo b
EOF

run_case set-e-tested <<'EOF'
set -e; false || echo caught; echo ok
EOF

run_case set-e-if <<'EOF'
set -e; if false; then echo t; fi; echo ok
EOF

run_case set-e-while <<'EOF'
set -e; while false; do echo x; done; echo ok
EOF

run_case set-e-cmdsubst <<'EOF'
set -e; x=$(false); echo after
EOF

run_case set-e-negation <<'EOF'
set -e; ! true; echo after
EOF

run_case set-e-func-cond <<'EOF'
set -e
f() { false; echo in-f; }
if f; then echo yes; fi; echo ok
EOF

run_case set-u-default <<'EOF'
set -u; echo ${UNSET_XYZ:-dflt}
EOF

run_case set-u-abort <<'EOF'
set -u; echo $UNSET_XYZ; echo after
EOF

run_case set-u-positional <<'EOF'
set -u; echo $1; echo after
EOF

run_case set-x-trace <<'EOF'
set -x; echo hi; set +x; echo plain
EOF

run_case dollar-dash <<'EOF'
set -e; echo "opts=$-"
EOF

run_case set-o-list <<'EOF'
set -o errexit; set -o | grep errexit
EOF

run_case brace-basic <<'EOF'
echo {a,b,c} {1..3} f{1..2}.txt
EOF

run_case brace-nested <<'EOF'
echo {a,b}{c,d}
EOF

run_case brace-range-pad <<'EOF'
echo {01..03} {3..1} {a..c}
EOF

run_case brace-quoted <<'EOF'
echo '{a,b}'
EOF

run_case brace-assign-literal <<'EOF'
x={a,b}; echo $x
EOF

run_case brace-arg-assign-word <<'EOF'
echo x={a,b}
EOF

run_case brace-redirect-ambiguous <<'EOF'
echo hi > f{1,2}.txt; echo rc=$?
EOF

run_case substr-basic <<'EOF'
s=hello; echo ${s:1:3} ${s: -2} ${s:0:-1} ${s:9}
EOF

run_case substr-positional <<'EOF'
set -- one two three; echo ${@:2} ${@:2:1} ${2:1}
EOF

run_case substr-arith <<'EOF'
s=hello; echo ${s:1+1:2}
EOF

run_case command-v <<'EOF'
command -v echo; command -v ls
EOF

run_case command-V <<'EOF'
command -V echo
EOF

run_case command-run <<'EOF'
command echo hi
EOF

run_case command-p <<'EOF'
PATH=/nonexistent command -p ls /dev/null; echo rc=$?
EOF

run_case hash-basic <<'EOF'
hash ls; hash
EOF

run_case getopts-basic <<'EOF'
set -- -a -b val -c -- x y
while getopts ":ab:c" opt; do case $opt in a) echo got-a;; b) echo "got-b:$OPTARG";; c) echo got-c;; :) echo "missing:$OPTARG";; \?) echo "bad:$OPTARG";; esac; done
shift $((OPTIND-1)); echo "rest:$@"
EOF

run_case getopts-cluster <<'EOF'
set -- -ac
while getopts ":ab:c" opt; do echo "opt:$opt"; done
echo "rest-optind:$OPTIND"
EOF

run_case getopts-invalid <<'EOF'
set -- -z
while getopts ":ab:c" opt; do echo "opt:$opt arg:$OPTARG"; done
EOF

run_case getopts-missing-arg <<'EOF'
set -- -b
while getopts ":ab:c" opt; do echo "opt:$opt arg:$OPTARG"; done
EOF

run_case getopts-nonoption <<'EOF'
set -- -a foo
while getopts ":ab:c" opt; do echo "opt:$opt"; done
echo "stopped-at:$OPTIND rest:$1"
EOF

run_case nested-loops <<'EOF'
for i in 1 2; do for j in a b; do echo $i$j; done; done
EOF

run_case pipeline-of-control-flow <<'EOF'
for i in 1 2 3; do echo $i; done | cat
EOF

run_case if-in-pipeline <<'EOF'
if true; then echo yes; fi | cat
EOF

run_case break-outside-loop <<'EOF'
break; echo after
EOF

run_case return-outside-func <<'EOF'
return 1; echo after
EOF

run_case arith-div-zero-continues <<'EOF'
echo $((1/0)); echo after
EOF

run_case arith-div-zero-expr <<'EOF'
echo $((10/(5-5))); echo after
EOF

run_case arith-mod-zero <<'EOF'
echo $((10%0)); echo after
EOF

run_case func-in-loop-continue <<'EOF'
next() { continue; }; for i in 1 2 3; do next; echo $i; done; echo done
EOF

run_case set-e-negation-false <<'EOF'
set -e; ! false; echo after
EOF

run_case set-e-negation-chain <<'EOF'
set -e; ! false && false; echo after
EOF

run_case dollar-dash-eu <<'EOF'
set -eu; echo "opts=$-"
EOF

run_case command-p-v <<'EOF'
PATH=/nonexistent command -p -v ls
EOF

run_case bad-subst-continues <<'EOF'
echo ${BAD_SUBST:-}; echo after
EOF

echo "M2a cross-check: $PASS passed, $FAIL failed"
exit $((FAIL > 0 ? 1 : 0))
