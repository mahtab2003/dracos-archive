#!/bin/bash
# dracOS Phase 3 M4c — bash feature corpus.
#
# Run under three bashes and diffed: host /bin/bash (Ubuntu 22.04,
# bash 5.1), the staged bash 5.3 under the sysroot loader, and bash 5.3
# in the guest. Output must be IDENTICAL on all three — so no version
# strings, no PIDs, no paths that differ, no $RANDOM, no $EUID.
# Builtins + cat/true only (cat exists in the guest via drac-coreutils).
echo "BASH-CORPUS-BEGIN"
echo "CASE arrays"
a=(one two three)
echo "${a[1]} ${#a[@]} ${a[@]:1:2}"
declare -A m=([k]=v [j]=w)
echo "${m[k]} ${m[j]}"
echo "CASE regex"
[[ "abc123" =~ ([a-z]+)([0-9]+) ]] && echo "${BASH_REMATCH[1]}-${BASH_REMATCH[2]}"
echo "CASE brace"
echo {1..3} {a,b}{1,2}
echo "CASE procsubst"
cat <(echo ps-out)
while read -r l; do echo "got-$l"; done < <(printf 'a\nb\n')
echo "CASE pipefail"
set -o pipefail
false | true
echo "pipefail=$?"
set +o pipefail
echo "CASE stringops"
s=hello-world
echo "${s#hello-} ${s%-world} ${s^^} ${s/world/there} ${s:2:3}"
echo "CASE arith"
echo $(( (2+3)*4 )) $(( 1<<4 )) $(( 17 % 5 ))
echo "CASE mapfile"
mapfile -t lines < <(printf 'x\ny\n')
echo "${lines[1]} ${#lines[@]}"
echo "CASE printf-q"
printf '%q\n' 'a b'
echo "CASE shopt"
shopt -s nullglob
echo "nullglob-on"
shopt -s extglob
[[ foo123 == foo+([0-9]) ]] && echo extglob-ok
echo "CASE function-local"
f() { local x=inner; echo "$x"; }
f
echo "CASE dollar-quote"
echo $'a\tb'
echo "CASE v-test"
v=1
[[ -v v ]] && echo v-ok
[[ -v missing ]] || echo missing-ok
echo "CASE case-stmt"
for w in apple banana; do
  case "$w" in
    a*) echo "starts-a" ;;
    b*) echo "starts-b" ;;
  esac
done
echo "CASE until"
n=0
until [ "$n" -ge 2 ]; do n=$((n+1)); done
echo "until=$n"
echo "CASE select"
printf '2\n' | { select x in red green blue; do echo "picked=$x"; break; done; } 2>/dev/null
echo "CASE heredoc"
cat <<EOF
heredoc-line
EOF
echo "CASE subshell-scope"
(x=99); echo "outer-x=${x-unset}"
echo "CASE done"
echo "BASH-CORPUS-END"
