#!/bin/dracsh
# dracOS Phase 3 M4b — in-guest parity corpus.
#
# Runs under dracsh in the QEMU guest AND under busybox sh on the host
# (same file, same /tmp/parity working dir); the host driver diffs the
# two outputs between PARITY-BEGIN / PARITY-END. Deliberately POSIX-only
# (no [[ ]], no brace expansion — those are covered by the host
# cross-check suites). Non-deterministic outputs (hostname, ps, df, free,
# date with time, owner names) are reduced to -ok tokens or fixed fields.
set -u
# Fixed umask: the host runs with 002 (files 664), the guest shell
# with 022 (files 644). Without this, tools-ls-l disagrees.
umask 022
P=/tmp/parity
mkdir -p "$P"
cd "$P" || exit 1
printf 'apple\nBanana\napple\ncherry\nbanana\n' > fruit.txt
printf 'one two three\nfour five\n' > words.txt
echo "PARITY-BEGIN"
echo "CASE shell-for"
for f in a b c; do echo "for:$f"; done
echo "CASE shell-while"
i=0; while [ "$i" -lt 3 ]; do echo "while:$i"; i=$((i + 1)); done
echo "CASE shell-until"
j=0; until [ "$j" -ge 2 ]; do echo "until:$j"; j=$((j + 1)); done
echo "CASE shell-if"
if [ 1 -eq 1 ]; then echo if-yes; else echo if-no; fi
if [ 1 -eq 2 ]; then echo if2-yes; elif [ 2 -eq 2 ]; then echo if2-elif; else echo if2-no; fi
echo "CASE shell-fn"
greet() { echo "hello $1"; }
greet world
echo "CASE shell-arith"
echo $((6 * 7))
echo $((10 / 3))
echo $((2 + 3 * 4))
echo $(((5 - 1) * 3))
echo "CASE shell-cmdsubst"
echo "today is $(echo tuesday)"
echo "CASE shell-heredoc"
cat <<EOF
heredoc line one
heredoc line two
EOF
cat <<'QUOTED'
no $expansion here
QUOTED
echo "CASE shell-pipe"
printf 'b\na\nc\n' | sort
echo "CASE shell-case"
case x in
  a) echo case-A ;;
  x) echo case-X ;;
  *) echo case-other ;;
esac
echo "CASE shell-glob"
touch g1.txt g2.txt
echo g*.txt
echo "CASE shell-redirect"
echo redir-content > r.txt
cat r.txt
echo "CASE shell-trap"
( trap 'echo trap-ran' EXIT; echo in-subshell )
echo "CASE shell-read-eof"
if printf '' | read x; then echo read-FAIL; else echo read-ok; fi
echo "CASE shell-unterminated-quote"
if sh -c 'echo "oops' 2>/dev/null; then echo quote-FAIL; else echo quote-ok; fi
echo "CASE shell-bad-redirect"
# The redirect error itself is suppressed (the subshell's stderr goes
# to /dev/null): the two shells word it differently (busybox names the
# script/line, dracsh follows bash), so only the outcome is compared.
if ( echo x > /nonexistent-dir-xyz/f.txt ) 2>/dev/null; then echo redir-FAIL; else echo redir-ok; fi
echo "CASE shell-bad-cd"
if cd /nonexistent-dir-xyz 2>/dev/null; then echo cd-FAIL; else echo cd-ok; fi
cd "$P" || exit 1
echo "CASE shell-bad-subst"
if sh -c 'echo ${FOO' 2>/dev/null; then echo subst-FAIL; else echo subst-ok; fi
echo "CASE tools-ls"
# -1: the guest script runs with a tty stdout (serial console, so plain
# ls would use columns) while the host run is piped (one per line).
# Column layout is covered by the host M3a parity suite instead.
ls -1 fruit.txt words.txt
ls -1
echo "CASE tools-ls-l"
ls -l fruit.txt | tr -s ' ' | cut -d' ' -f1,5,9
echo "CASE tools-cat"
cat fruit.txt
echo "CASE tools-sort"
sort fruit.txt
echo "CASE tools-uniq"
sort fruit.txt | uniq
echo "CASE tools-wc"
wc -l fruit.txt
wc -w words.txt
wc -c fruit.txt
echo "CASE tools-head-tail"
head -2 fruit.txt
tail -1 fruit.txt
echo "CASE tools-cut"
cut -d' ' -f2 words.txt
echo "CASE tools-tr"
echo abc | tr a-z A-Z
echo "CASE tools-grep"
grep -w apple fruit.txt
grep -o an fruit.txt
grep -c apple fruit.txt
echo "CASE tools-basename-dirname"
basename /a/b/c.txt
dirname /a/b/c.txt
echo "CASE tools-seq"
seq 1 3
seq 0 2 6
echo "CASE tools-tee"
echo tee-test | tee t.txt
cat t.txt
echo "CASE tools-sha"
sha256sum fruit.txt
md5sum fruit.txt
echo "CASE tools-chmod"
touch mode.txt
chmod 600 mode.txt
ls -l mode.txt | tr -s ' ' | cut -d' ' -f1
echo "CASE tools-mktemp"
F=$(mktemp /tmp/parity/tmp.XXXXXX)
if [ -f "$F" ]; then echo mktemp-ok; else echo mktemp-FAIL; fi
rm -f "$F"
echo "CASE tools-readlink"
ln -sf fruit.txt link.txt
readlink link.txt
echo "CASE tools-realpath"
realpath fruit.txt
echo "CASE tools-env"
env | grep -c '^PATH='
echo "CASE tools-sleep"
sleep 0 && echo sleep-ok
echo "CASE tools-yes"
yes | head -1
echo "CASE tools-uname"
uname -s
uname -m
echo "CASE tools-date"
date -u +%Y-%m-%d
echo "CASE tools-id"
# uid differs host (1001) vs guest (1000); the value is checked by the
# driver main scenario (uid=1000(drac)). Here: the applet runs.
id -u >/dev/null 2>&1 && echo id-ok || echo id-FAIL
echo "CASE tools-hostname"
hostname >/dev/null 2>&1 && echo hostname-ok || echo hostname-FAIL
echo "CASE tools-df"
df / >/dev/null 2>&1 && echo df-ok || echo df-FAIL
echo "CASE tools-du"
du fruit.txt >/dev/null 2>&1 && echo du-ok || echo du-FAIL
echo "CASE tools-free"
free >/dev/null 2>&1 && echo free-ok || echo free-FAIL
echo "CASE tools-ps"
ps >/dev/null 2>&1 && echo ps-ok || echo ps-FAIL
echo "CASE tools-sync"
sync && echo sync-ok
echo "PARITY-END"
