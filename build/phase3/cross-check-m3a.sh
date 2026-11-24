#!/bin/bash
# drac-coreutils M3a parity cross-check: drac-coreutils vs busybox 1.36.1
# (the Phase 1/2 reference). Each case runs the same script twice — once
# with BIN=drac-coreutils, once with BIN=busybox — in fresh identical
# trees, and compares stdout, stderr, exit code and the resulting file
# tree. `case_loose` skips the stderr comparison (error wording differs
# between implementations); stderr is still shown on failure.
#
# Usage: build/phase3/cross-check-m3a.sh   (run on the VPS, from ~/dracos)
# Exit 0 when every case passes.
set -u
cd "$(dirname "$0")/../.." || exit 1

DC="$PWD/target/release/drac-coreutils"
BB="$PWD/rootfs/x86_64/bin/busybox"
[ -x "$DC" ] || { echo "drac-coreutils not built: $DC"; exit 1; }
[ -x "$BB" ] || { echo "busybox not found: $BB"; exit 1; }

WORK="$(mktemp -d /tmp/m3a-parity.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
cd "$WORK" || exit 1

PASS=0; FAIL=0; FAILED_CASES=()
setup_files() {
  printf 'hello world\nfoo bar\nFOO baz\nqux\n' > text.txt
  printf '10\n2\n1\n20\n2\n' > nums.txt
  printf 'a:b:c\nd:e:f\n' > colon.txt
  printf 'one\ntwo\nthree\nfour\nfive\n' > lines.txt
  mkdir -p dir/sub
  printf 'x' > dir/a.txt
  printf 'yy' > dir/b.txt
  printf 'z' > dir/sub/c.txt
}

run_one() { # $1=dir $2=bin $3=script
  rm -rf "$1"; mkdir -p "$1"
  ( cd "$1" && setup_files && BIN="$2" bash -c "$3" > ../"$1".out 2> ../"$1".err; echo $? > ../"$1".rc )
}

compare() { # $1=name $2=loose(0/1)
  local name="$1" loose="$2" ok=1
  cmp -s a.out b.out || ok=0
  cmp -s a.rc b.rc || ok=0
  if [ "$loose" = 0 ]; then cmp -s a.err b.err || ok=0; fi
  diff -r a b >/dev/null 2>&1 || ok=0
  if [ "$ok" = 1 ]; then
    PASS=$((PASS+1)); # echo "PASS $name"
  else
    FAIL=$((FAIL+1)); FAILED_CASES+=("$name")
    echo "FAIL $name"
    echo "--- stdout diff (a=drac-coreutils, b=busybox)"; diff a.out b.out | head -10
    echo "--- rc: a=$(cat a.rc) b=$(cat b.rc)"
    if [ "$loose" = 0 ]; then echo "--- stderr diff"; diff a.err b.err | head -10; else echo "--- stderr (drac-coreutils)"; head -5 a.err; echo "--- stderr (busybox)"; head -5 b.err; fi
    echo "--- tree diff"; diff -r a b | head -10
  fi
}

ck() { # $1=name $2=script
  run_one a "$DC" "$2"; run_one b "$BB" "$2"; compare "$1" 0
}
ck_loose() { # $1=name $2=script
  run_one a "$DC" "$2"; run_one b "$BB" "$2"; compare "$1" 1
}
# Like ck, but collapses runs of whitespace in stdout first: busybox
# and GNU pad wc/ls -l columns differently, so the padding is not the
# thing under test — the numbers, names and order are.
ck_norm() { # $1=name $2=script
  run_one a "$DC" "$2"; run_one b "$BB" "$2"
  sed -i -E 's/^[[:space:]]+//; s/[[:space:]]+/ /g; s/ $//' a.out b.out
  compare "$1" 0
}

# ---------------------------------------------------------------- cat ---
ck cat-basic          '$BIN cat text.txt'
ck cat-n              '$BIN cat -n text.txt'
ck cat-b              '$BIN cat -b text.txt'
ck cat-v              'printf "a\x01b\x7f\n" | $BIN cat -v'
ck cat-A              '$BIN cat -A text.txt'
ck cat-two-files      '$BIN cat text.txt nums.txt'
ck cat-stdin          '$BIN cat < text.txt'
ck_loose cat-missing  '$BIN cat nope.txt; echo rc=$?'

# ---------------------------------------------------------- head / tail ---
ck head-n2            '$BIN head -n 2 lines.txt'
ck head-neg           '$BIN head -n -2 lines.txt'
ck head-c             '$BIN head -c 5 text.txt'
ck head-multi         '$BIN head -n 1 text.txt nums.txt'
ck tail-n2            '$BIN tail -n 2 lines.txt'
ck tail-plus          '$BIN tail -n +3 lines.txt'
ck tail-c             '$BIN tail -c 5 text.txt'
ck tail-multi         '$BIN tail -n 1 text.txt nums.txt'

# ------------------------------------------------------------------ wc ---
ck_norm wc-default         '$BIN wc text.txt'
ck_norm wc-l               '$BIN wc -l text.txt'
ck_norm wc-w               '$BIN wc -w text.txt'
ck_norm wc-c               '$BIN wc -c text.txt'
ck_norm wc-L               '$BIN wc -L text.txt'
ck_norm wc-multi           '$BIN wc text.txt nums.txt'
ck_norm wc-stdin           '$BIN wc -l < text.txt'

# ---------------------------------------------------------------- sort ---
ck sort-default       '$BIN sort nums.txt'
ck sort-r             '$BIN sort -r nums.txt'
ck sort-n             '$BIN sort -n nums.txt'
ck sort-u             '$BIN sort -u nums.txt'
ck sort-f             'printf "b\nA\na\n" | $BIN sort -f'
ck sort-key           '$BIN sort -t : -k 2n colon.txt'
ck sort-key2          '$BIN sort -t : -k 2 colon.txt'
ck sort-c-ok          'printf "1\n2\n3\n" | $BIN sort -c; echo rc=$?'
ck_loose sort-c-fail  '$BIN sort -c text.txt; echo rc=$?'
ck sort-o             '$BIN sort -o out.txt nums.txt; cat out.txt'

# ---------------------------------------------------------------- uniq ---
ck uniq-default       '$BIN uniq nums.txt'
ck uniq-c             '$BIN uniq -c nums.txt'
ck uniq-d             '$BIN uniq -d nums.txt'
ck uniq-u             '$BIN uniq -u nums.txt'
ck uniq-i             'printf "a\nA\na\n" | $BIN uniq -i'
ck uniq-f             'printf "x a\ny a\nz b\n" | $BIN uniq -f 1'
ck uniq-s             'printf "xxa\nxxa\nyyb\n" | $BIN uniq -s 2'
ck uniq-w             'printf "abc1\nabc2\nabd3\n" | $BIN uniq -w 3'

# ----------------------------------------------------------------- cut ---
ck cut-f              '$BIN cut -d : -f 2 colon.txt'
ck cut-f-list         '$BIN cut -d : -f 1,3 colon.txt'
ck cut-c              '$BIN cut -c 2-3 text.txt'
ck cut-s              '$BIN cut -d : -f 2 -s text.txt'

# ------------------------------------------------------------------ tr ---
ck tr-upper           '$BIN tr a-z A-Z < text.txt'
ck tr-delete          '$BIN tr -d 0-9 < nums.txt'
ck tr-squeeze         'printf "a  b   c\n" | $BIN tr -s " "'
ck tr-class           '$BIN tr -d "[:digit:]" < nums.txt'
ck tr-complement-del  '$BIN tr -c -d "a-z\n" < text.txt'
ck tr-escape          'printf "a\tb\n" | $BIN tr "\t" " "'

# ---------------------------------------------------------------- grep ---
ck grep-basic         '$BIN grep foo text.txt'
ck grep-i             '$BIN grep -i foo text.txt'
ck grep-v             '$BIN grep -v foo text.txt'
ck grep-n             '$BIN grep -n qux text.txt'
ck grep-c             '$BIN grep -c foo text.txt'
ck grep-l             '$BIN grep -l foo text.txt nums.txt'
ck grep-q             '$BIN grep -q foo text.txt; echo rc=$?'
ck grep-x             '$BIN grep -x qux text.txt'
ck grep-F             '$BIN grep -F "o b" text.txt'
ck grep-E             '$BIN grep -E "foo|qux" text.txt'
ck grep-e-multi       '$BIN grep -e foo -e qux text.txt'
ck grep-r             '$BIN grep -r "x" dir'
ck_loose grep-missing '$BIN grep foo nope.txt; echo rc=$?'
ck grep-nomatch       '$BIN grep zzz text.txt; echo rc=$?'

# ------------------------------------------------------ basename/dirname ---
ck basename-basic     '$BIN basename /a/b/c.txt'
ck basename-suffix    '$BIN basename /a/b/c.txt .txt'
ck basename-a         '$BIN basename -a /a/x /b/y'
ck dirname-basic      '$BIN dirname /a/b/c'
ck dirname-plain      '$BIN dirname foo'
ck dirname-root       '$BIN dirname /'

# ----------------------------------------------------------------- seq ---
ck seq-1              '$BIN seq 3'
ck seq-2              '$BIN seq 2 5'
ck seq-3              '$BIN seq 2 2 6'
ck seq-s              '$BIN seq -s , 3'
ck seq-w              '$BIN seq -w 8 10'
ck seq-float          '$BIN seq 0.5 0.5 1.5'

# ----------------------------------------------------------- env/printenv ---
ck env-assign         '$BIN env FOO=bar42 printenv FOO'
ck env-print          '$BIN env FOO=bar42 | grep FOO'
ck printenv-missing   '$BIN printenv DRAC_NO_SUCH_VAR_XYZ; echo rc=$?'

# ---------------------------------------------------------------- sleep ---
ck sleep-zero         '$BIN sleep 0; echo rc=$?'
ck_loose sleep-bad    '$BIN sleep x; echo rc=$?'

# ------------------------------------------------------------------ ls ---
ck ls-basic           '$BIN ls dir'
ck_norm ls-l               '$BIN ls -l dir'
ck ls-a               '$BIN ls -a dir'
ck ls-1               '$BIN ls -1 dir'
ck_norm ls-h               '$BIN ls -lh dir'
ck ls-R               '$BIN ls -R dir'
ck ls-t               '$BIN ls -t dir'
ck ls-S               '$BIN ls -S dir'
ck ls-r               '$BIN ls -r dir'
ck ls-F               '$BIN ls -F dir'
ck_norm ls-file            '$BIN ls -l dir/a.txt'
ck ls-multi           '$BIN ls dir/a.txt dir/b.txt'
ck_loose ls-missing   '$BIN ls nope; echo rc=$?'

# ------------------------------------------------------- cp/mv/rm/mkdir ---
ck cp-file            '$BIN cp text.txt copy.txt; cat copy.txt'
ck cp-verbose         '$BIN cp -v text.txt copy.txt'
ck cp-recursive       '$BIN cp -r dir dircopy; find dircopy -type f | sort'
ck cp-a               '$BIN cp -a dir dircopy; ls -l dircopy'
ck cp-noclobber       '$BIN cp -n text.txt nums.txt; cat nums.txt'
ck mv-file            '$BIN mv text.txt moved.txt; ls; cat moved.txt'
ck mv-into-dir        '$BIN mv text.txt dir/; ls dir'
ck rm-file            '$BIN rm text.txt; ls'
ck rm-r               '$BIN rm -r dir; ls'
ck rm-f-missing       '$BIN rm -f nope.txt; echo rc=$?'
ck mkdir-p            '$BIN mkdir -p new/deep/dir; ls new/deep'
ck mkdir-mode         '$BIN mkdir -m 700 priv; ls -ld priv'
ck rmdir-p            '$BIN mkdir -p x/y/z; $BIN rmdir -p x/y/z; ls'
ck touch-new          '$BIN touch newfile; ls -l newfile'
ck touch-epoch        '$BIN touch -d @0 text.txt; stat -c %Y text.txt'
ck ln-symlink         '$BIN ln -s text.txt link.txt; ls -l link.txt; cat link.txt'
ck ln-hard            '$BIN ln text.txt hard.txt; ls -l hard.txt'

# ----------------------------------------------------------------- tee ---
ck tee-basic          '$BIN tee out.txt < text.txt; cat out.txt'
ck tee-append         '$BIN tee out.txt < text.txt; $BIN tee -a out.txt < nums.txt; cat out.txt'

# ----------------------------------------------------------------- yes ---
ck yes-head           '$BIN yes | head -3'

echo
echo "M3a parity: $PASS passed, $FAIL failed"
if [ "$FAIL" -gt 0 ]; then
  printf 'Failed cases: %s\n' "${FAILED_CASES[@]}"
  exit 1
fi
exit 0
