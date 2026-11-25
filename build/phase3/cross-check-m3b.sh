#!/bin/bash
# drac-coreutils M3b parity cross-check: drac-coreutils vs busybox 1.36.1
# (the Phase 1/2 reference). Each case runs the same script twice — once
# with BIN=drac-coreutils, once with BIN=busybox — in fresh identical
# trees, and compares stdout, stderr, exit code and the resulting file
# tree. `df`/`free`/`ps`/`date` read live system state, so those cases
# use tolerant comparisons (see compare_tol / ck_ps / ck_date below).
#
# Usage: build/phase3/cross-check-m3b.sh   (run on the VPS, from ~/dracos)
# Exit 0 when every case passes.
set -u
cd "$(dirname "$0")/../.." || exit 1

DC="$PWD/target/release/drac-coreutils"
BB="$PWD/rootfs/x86_64/bin/busybox"
[ -x "$DC" ] || { echo "drac-coreutils not built: $DC"; exit 1; }
[ -x "$BB" ] || { echo "busybox not found: $BB"; exit 1; }

WORK="$(mktemp -d /tmp/m3b-parity.XXXXXX)"
trap 'find "$WORK" -type d -exec chmod u+rwx {} + 2>/dev/null; rm -rf "$WORK"' EXIT
cd "$WORK" || exit 1

PASS=0; FAIL=0; FAILED_CASES=()
setup_files() {
  printf 'hello world\nfoo bar\nFOO baz\nqux\n' > text.txt
  printf 'a1 b22 c333\nfoo bar foobar\n' > words.txt
  printf 'abc' > abc.txt
  mkdir -p dir/sub
  printf 'x' > dir/a.txt
  printf 'yy' > dir/b.txt
  printf 'z' > dir/sub/c.txt
  ln -s a.txt dir/link.txt
}

run_one() { # $1=dir $2=bin $3=script
  # A previous case may have left mode-600 directories (e.g.
  # `chmod -R 600 dir`); without +x the tree cannot be removed or
  # diffed, so restore traversal on directories first — and again
  # after the run, before the tree comparison below.
  if [ -d "$1" ]; then find "$1" -type d -exec chmod u+rwx {} + 2>/dev/null; fi
  rm -rf "$1"; mkdir -p "$1"
  ( cd "$1" && setup_files && BIN="$2" bash -c "$3" > ../"$1".out 2> ../"$1".err; echo $? > ../"$1".rc )
  find "$1" -type d -exec chmod u+rwx {} + 2>/dev/null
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
# Like ck, but collapses runs of whitespace in stdout first.
ck_norm() { # $1=name $2=script
  run_one a "$DC" "$2"; run_one b "$BB" "$2"
  sed -i -E 's/^[[:space:]]+//; s/[[:space:]]+/ /g; s/ $//' a.out b.out
  compare "$1" 0
}
# Like ck_norm, but also replaces the random mktemp suffix with XXXXXX.
ck_mktemp() { # $1=name $2=script
  run_one a "$DC" "$2"; run_one b "$BB" "$2"
  sed -i -E 's/[A-Za-z0-9]{6}$/XXXXXX/' a.out b.out
  compare "$1" 0
}

# Tolerant comparison for df/free: same rows in the same order; the
# device/mountpoint/total columns must match exactly, Used/Available
# may drift by up to 1% (live filesystem), Use% by 1 point.
compare_tol() { # $1=name $2=kind(df|free)
  local name="$1" kind="$2" ok=1
  if ! cmp -s a.rc b.rc; then ok=0; echo "rc differs: a=$(cat a.rc) b=$(cat b.rc)"; fi
  python3 - "$kind" <<'PYEOF' || ok=0
import sys
kind = sys.argv[1]
def rows(fn):
    out = []
    for line in open(fn).read().splitlines():
        out.append(line.split())
    return out
a, b = rows('a.out'), rows('b.out')
if len(a) != len(b):
    print(f"row count differs: {len(a)} vs {len(b)}")
    sys.exit(1)
def num(s):
    # Parse a human size (12.0K, 95.7M, 4.0G) or a plain number.
    if s[-1] in 'KMGTPE':
        return float(s[:-1]) * {'K': 1024, 'M': 1024**2, 'G': 1024**3,
                                'T': 1024**4, 'P': 1024**5, 'E': 1024**6}[s[-1]]
    return float(s)
for i, (ra, rb) in enumerate(zip(a, b)):
    if i == 0:
        if ra != rb:
            print(f"header differs: {ra} vs {rb}"); sys.exit(1)
        continue
    if kind == 'df':
        # Filesystem [Type] blocks Used Available Use% Mounted on
        if ra[0] != rb[0] or ra[-1] != rb[-1]:
            print(f"row {i} device/mount differs: {ra} vs {rb}"); sys.exit(1)
        fa, fb = ra[1:-1], rb[1:-1]
        # Drop the Type column (df -T) and the Use% column.
        if len(fa) == 5: fa, fb = fa[1:], fb[1:]
        fa, fb = fa[:-1], fb[:-1]
        nums_a = [num(x) for x in fa]
        nums_b = [num(x) for x in fb]
        # blocks (first number) must match exactly; the rest within 1%
        if nums_a[0] != nums_b[0]:
            print(f"row {i} blocks differ: {ra} vs {rb}"); sys.exit(1)
        for x, y in zip(nums_a[1:], nums_b[1:]):
            if abs(x - y) > max(0.01 * max(x, y), 1):
                print(f"row {i} value differs: {ra} vs {rb}"); sys.exit(1)
        # Use% (last numeric before mount) within 1 point
        pa = ra[-2].rstrip('%'); pb = rb[-2].rstrip('%')
        if pa != '-' and pb != '-' and abs(float(pa) - float(pb)) > 1:
            print(f"row {i} use% differs: {ra} vs {rb}"); sys.exit(1)
    else:  # free
        if ra[0] != rb[0]:
            print(f"row {i} label differs: {ra} vs {rb}"); sys.exit(1)
        for j, (x, y) in enumerate(zip(ra[1:], rb[1:])):
            xa, yb = num(x), num(y)
            # total (first number) must match exactly; the rest within 2%
            if j == 0:
                if xa != yb:
                    print(f"row {i} total differs: {ra} vs {rb}"); sys.exit(1)
            elif abs(xa - yb) > max(0.02 * max(xa, yb), 1):
                print(f"row {i} value differs: {ra} vs {rb}"); sys.exit(1)
PYEOF
  if [ "$ok" = 1 ]; then
    PASS=$((PASS+1))
  else
    FAIL=$((FAIL+1)); FAILED_CASES+=("$name")
    echo "FAIL $name"
    echo "--- a.out"; head -5 a.out; echo "--- b.out"; head -5 b.out
  fi
}

ck_tol() { # $1=name $2=kind $3=script
  run_one a "$DC" "$3"; run_one b "$BB" "$3"; compare_tol "$1" "$2"
}

# Like ck, but strips the $WORK/a and $WORK/b prefixes from both
# outputs first (readlink/realpath print absolute paths, which
# legitimately differ between the two trees).
ck_abs() { # $1=name $2=script
  run_one a "$DC" "$2"; run_one b "$BB" "$2"
  sed -i "s|$WORK/a|WORK|g; s|$WORK/b|WORK|g" a.out b.out a.err b.err
  compare "$1" 0
}

# Like ck, but the reference is the GNU tool itself (for options
# busybox lacks: --reference, --apparent-size, realpath -m /
# --relative-to) or where busybox disagrees with GNU (grep -o -w/-F).
# The GNU script names the tool directly instead of using $BIN.
# Absolute paths are normalised as in ck_abs.
ck_gnu() { # $1=name $2=drac-script $3=gnu-script
  run_one a "$DC" "$2"; run_one b "true" "$3"
  sed -i "s|$WORK/a|WORK|g; s|$WORK/b|WORK|g" a.out b.out a.err b.err
  compare "$1" 0
}

# ps: PIDs differ between runs, so each case starts a known `sleep`,
# greps its line and normalises the PID (and, for etime, the time).
# Whitespace is collapsed first: the two headers pad TIME by one.
# The grep keeps only the header (^PID) and the sleep line itself
# (^ *$SP) — the old "PID| $SP" pattern also matched the pipeline's
# own bash/grep/sed processes, whose PIDs differ every run.
ck_ps() { # $1=name $2=script-with-$SP
  run_one a "$DC" "$2"; run_one b "$BB" "$2"
  sed -i -E 's/^[[:space:]]+//; s/[[:space:]]+/ /g; s/ $//' a.out b.out
  compare "$1" 0
}

# date (no args): both outputs must parse as the default format and
# be within 3 seconds of each other.
ck_date() { # $1=name $2=script
  run_one a "$DC" "$2"; run_one b "$BB" "$2"
  python3 - <<'PYEOF' || { FAIL=$((FAIL+1)); FAILED_CASES+=("$1"); echo "FAIL $1"; diff a.out b.out | head -5; return; }
import datetime, sys
def parse(fn):
    s = open(fn).read().strip()
    return datetime.datetime.strptime(s, "%a %b %d %H:%M:%S %Z %Y")
try:
    ta, tb = parse('a.out'), parse('b.out')
except Exception as e:
    print("unparsable:", e); sys.exit(1)
if abs((ta - tb).total_seconds()) > 3:
    print(f"times differ by more than 3s: {ta} vs {tb}"); sys.exit(1)
if open('a.rc').read().strip() != open('b.rc').read().strip():
    print("rc differs"); sys.exit(1)
PYEOF
  PASS=$((PASS+1))
}

# --------------------------------------------------------------- uname ---
ck uname-s            '$BIN uname -s'
ck uname-n            '$BIN uname -n'
ck uname-r            '$BIN uname -r'
ck uname-m            '$BIN uname -m'
ck uname-a            '$BIN uname -a'
ck uname-o            '$BIN uname -o'
ck uname-p            '$BIN uname -p'
ck uname-i            '$BIN uname -i'
ck uname-v            '$BIN uname -v'
ck uname-none         '$BIN uname'

# ------------------------------------------------------------ hostname ---
ck hostname           '$BIN hostname'
ck hostname-s         '$BIN hostname -s'
ck hostname-f         '$BIN hostname -f'
ck hostname-d         '$BIN hostname -d'
ck_loose hostname-set '$BIN hostname newname123; echo rc=$?'

# ------------------------------------------------------------------ id ---
ck id-default         '$BIN id'
ck id-u               '$BIN id -u'
ck id-g               '$BIN id -g'
ck id-G               '$BIN id -G'
ck id-un              '$BIN id -un'
ck id-gn              '$BIN id -gn'
ck id-Gn              '$BIN id -Gn'
ck id-user            '$BIN id ubuntu'
ck id-user-u          '$BIN id -u ubuntu'
ck id-user-G          '$BIN id -G ubuntu'
ck_loose id-unknown   '$BIN id nosuchuser123; echo rc=$?'
ck_loose id-n-alone   '$BIN id -n; echo rc=$?'

# ---------------------------------------------------------------- date ---
ck date-ymd           '$BIN date +%Y-%m-%d'
ck date-epoch         '$BIN date -d @0'
ck date-epoch-fmt     '$BIN date -d @0 +%Y-%m-%d_%H:%M:%S'
ck date-parse         '$BIN date -d "2026-01-02 03:04:05" +%Y-%m-%d_%H:%M:%S'
ck date-parse-date    '$BIN date -d "2026-01-02" +%s'
ck date-parse-short   '$BIN date -d "2026-01-02 03:04" +%H:%M:%S'
ck date-rfc           '$BIN date -R -d @0'
ck date-u             '$BIN date -u +%Y'
ck date-ref           '$BIN date -r text.txt +%Y-%m-%d; stat -c %y text.txt | cut -c1-10'
ck_loose date-bad      '$BIN date -d tomorrow; echo rc=$?'
ck_loose date-bad2     '$BIN date -d "2026-13-01"; echo rc=$?'
ck_loose date-bad3     '$BIN date -d @-1; echo rc=$?'
ck_loose date-set      '$BIN date -s "2026-01-02 03:04:05"; echo rc=$?'
ck_date date-default   '$BIN date'

# --------------------------------------------------------------- chmod ---
ck chmod-octal        '$BIN chmod 644 text.txt; stat -c %a text.txt'
ck chmod-symbolic     '$BIN chmod 644 text.txt; $BIN chmod u+x,g-w text.txt; stat -c %a text.txt'
ck chmod-eq           '$BIN chmod 755 text.txt; $BIN chmod =r text.txt; stat -c %a text.txt'
ck chmod-X            '$BIN chmod 644 text.txt; $BIN chmod a+X text.txt; stat -c %a text.txt; $BIN chmod a+X dir; stat -c %a dir'
ck chmod-comma        '$BIN chmod 600 text.txt; $BIN chmod u=rwx,go=rx text.txt; stat -c %a text.txt'
ck chmod-verbose      '$BIN chmod -v 600 text.txt'
ck chmod-changes      '$BIN chmod -c 600 text.txt; $BIN chmod -c 600 text.txt'
ck chmod-recursive    '$BIN chmod -R 600 dir; stat -c %a dir/a.txt; stat -c %a dir/sub/c.txt'
ck_gnu chmod-reference    '$BIN chmod 640 text.txt; $BIN chmod --reference text.txt dir/a.txt; stat -c %a dir/a.txt' \
                          'chmod 640 text.txt; chmod --reference text.txt dir/a.txt; stat -c %a dir/a.txt'
ck_loose chmod-missing '$BIN chmod 644 nope.txt; echo rc=$?'
ck_loose chmod-badmode '$BIN chmod u+z text.txt; echo rc=$?; stat -c %a text.txt'

# ------------------------------------------------------------------ df ---
ck_tol df-default df '$BIN df'
ck_tol df-root df '$BIN df /'
ck_tol df-h df '$BIN df -h /'
ck_tol df-m df '$BIN df -m /'
ck_tol df-T df '$BIN df -T /'
ck_tol df-i df '$BIN df -i /'
ck_tol df-B df '$BIN df -B 4096 /'
ck_tol df-file df '$BIN df text.txt'
ck_loose df-missing '$BIN df /no-such-path-xyz; echo rc=$?'

# ------------------------------------------------------------------ du ---
ck du-s               '$BIN du -s dir'
ck du-h-s             '$BIN du -h -s dir'
ck du-a               '$BIN du -a dir'
ck du-c               '$BIN du -c dir/a.txt dir/sub'
ck du-d0              '$BIN du -d 0 dir'
ck du-d1              '$BIN du -d 1 dir'
ck du-b               '$BIN du -b dir/a.txt'
ck_gnu du-apparent        '$BIN du --apparent-size -s dir' 'du --apparent-size -s dir'
ck du-m               '$BIN du -m -s dir'
ck du-file            '$BIN du dir/a.txt'
ck du-h-file          '$BIN du -h dir/a.txt'
ck_loose du-missing   '$BIN du nope; echo rc=$?'

# ---------------------------------------------------------------- free ---
ck_tol free-default free '$BIN free'
ck_tol free-m free '$BIN free -m'
ck_tol free-h free '$BIN free -h'
ck_tol free-b free '$BIN free -b'

# ------------------------------------------------------------------ ps ---
ck_ps ps-default      'sleep 300 & SP=$!; $BIN ps | grep -E "^PID|^ *$SP " | sed "s/$SP/PID/"; kill $SP'
ck_ps ps-o-basic      'sleep 300 & SP=$!; $BIN ps -o pid,ppid,user,comm | grep -E "^PID|^ *$SP " | sed "s/$SP/PID/; s/$$/PPID/"; kill $SP'
ck_ps ps-o-vsz        'sleep 300 & SP=$!; $BIN ps -o pid,stat,vsz,rss,args | grep -E "^PID|^ *$SP " | sed "s/$SP/PID/"; kill $SP'
ck_ps ps-o-tty-etime 'sleep 300 & SP=$!; $BIN ps -o pid,tty,etime,args | grep -E "^PID|^ *$SP " | sed -E "s/$SP/PID/; s/[0-9]+:[0-9]{2}(:[0-9]{2})?/ETIME/; s/^PID +[^ ]+ +ETIME/PID TTY ETIME/"; kill $SP'
ck_ps ps-o-nice       'sleep 300 & SP=$!; $BIN ps -o pid,nice,user,group,pgid,sid,args | grep -E "^PID|^ *$SP " | sed "s/$SP/PID/"; kill $SP'
ck_loose ps-bad-o     '$BIN ps -o pid,pcpu; echo rc=$?'

# ---------------------------------------------------------- sync/clear ---
ck sync               '$BIN sync; echo rc=$?'
ck sync-file          '$BIN sync text.txt; echo rc=$?'
ck_loose sync-missing '$BIN sync nope.txt; echo rc=$?'
ck clear              '$BIN clear | od -An -tx1'
ck tty                '$BIN tty; echo rc=$?'
ck tty-s              '$BIN tty -s; echo rc=$?'

# -------------------------------------------------------------- mktemp ---
ck_mktemp mktemp-basic    'F=$($BIN mktemp); test -f "$F" && echo file-ok; echo "$F" | sed -E "s/[A-Za-z0-9]{6}$/XXXXXX/"; rm -f "$F"'
ck_mktemp mktemp-dir      'D=$($BIN mktemp -d); test -d "$D" && echo dir-ok; echo "$D" | sed -E "s/[A-Za-z0-9]{6}$/XXXXXX/"; rmdir "$D"'
ck_mktemp mktemp-template 'F=$($BIN mktemp ./t-XXXXXX); test -f "$F" && echo file-ok; echo "$F"; rm -f "$F"'
ck_mktemp mktemp-u        '$BIN mktemp -u ./u-XXXXXX | sed -E "s/[A-Za-z0-9]{6}$/XXXXXX/"; ls u-* 2>&1 | head -1'
ck_loose mktemp-nox       '$BIN mktemp ./nox; echo rc=$?'

# ------------------------------------------------------- readlink/realpath ---
ck_abs readlink-basic     '$BIN readlink dir/link.txt'
ck_abs readlink-f         '$BIN readlink -f dir/link.txt'
ck_abs readlink-f-missing '$BIN readlink -f dir/nope'
ck_loose readlink-plain '$BIN readlink dir/a.txt; echo rc=$?'
ck_loose readlink-missing '$BIN readlink -f no-dir/file; echo rc=$?'
ck_abs realpath-basic      '$BIN realpath dir/link.txt'
ck_abs realpath-dotdot     '$BIN realpath dir/../dir/a.txt'
ck_abs realpath-missing    '$BIN realpath dir/nope'
ck_gnu realpath-m         '$BIN realpath -m no-dir/file' 'realpath -m no-dir/file'
ck_loose realpath-mid  '$BIN realpath no-dir/file; echo rc=$?'
ck_gnu realpath-relative   '$BIN realpath --relative-to dir dir/a.txt' 'realpath --relative-to dir dir/a.txt'
ck_gnu realpath-relative2  '$BIN realpath --relative-to . dir/a.txt' 'realpath --relative-to . dir/a.txt'

# ------------------------------------------------------------ sha/md5sum ---
ck sum-sha-stdin      'printf "abc" | $BIN sha256sum'
ck sum-md5-stdin      'printf "abc" | $BIN md5sum'
ck sum-sha-file       '$BIN sha256sum abc.txt'
ck sum-md5-file       '$BIN md5sum abc.txt'
ck sum-check          '$BIN sha256sum abc.txt > sums.txt; $BIN sha256sum -c sums.txt'
ck sum-check-md5      '$BIN md5sum abc.txt > sums.txt; $BIN md5sum -c sums.txt; printf "abd" > abc.txt; $BIN md5sum -c sums.txt; echo rc=$?'
ck sum-check-fail     '$BIN sha256sum abc.txt > sums.txt; printf "abd" > abc.txt; $BIN sha256sum -c sums.txt; echo rc=$?'
ck_loose sum-missing   '$BIN sha256sum nope.txt; echo rc=$?'

# ------------------------------------------------------------ grep -w/-o ---
ck grep-w             '$BIN grep -w foo words.txt'
ck grep-w-no          '$BIN grep -w fo words.txt; echo rc=$?'
ck grep-w-foobar      '$BIN grep -w foobar words.txt'
ck grep-o             '$BIN grep -o "[0-9]*" words.txt'
ck_gnu grep-o-w           '$BIN grep -o -w foo words.txt' 'grep -o -w foo words.txt'
ck_gnu grep-o-F           '$BIN grep -o -F bar words.txt' 'grep -o -F bar words.txt'
ck grep-o-n           '$BIN grep -o -n "[0-9]*" words.txt'
ck grep-o-c           '$BIN grep -o -c "[0-9]" words.txt'

# -------------------------------------------------------------- ls -s ---
ck_norm ls-s               '$BIN ls -s dir'
ck_norm ls-ls              '$BIN ls -ls dir'
ck_norm ls-s-file          '$BIN ls -s dir/a.txt'
ck basename-z-skip         '$BIN basename /a/b/c'

echo
echo "M3b parity: $PASS passed, $FAIL failed"
if [ "$FAIL" -gt 0 ]; then
  printf 'Failed cases: %s\n' "${FAILED_CASES[@]}"
  exit 1
fi
exit 0
