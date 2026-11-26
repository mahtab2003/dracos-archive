#!/bin/bash
# Phase 6 M7 — host-side break-it end-to-end check for `dracpkg`.
# Exercises the real `dracpkg` binary (fake root + file:// repo)
# against adversarial inputs the per-milestone suites did not
# cover (design §M7 breakit list):
#   corrupt package, unsigned package, tampered index,
#   path-traversal package, setuid package, full-disk / write
#   failure mid-install, conflicting dependencies, missing
#   dependency — every case must fail CLEANLY (non-zero exit, an
#   error message, no panic, no partial install left behind).
# Plus the two M7 hardening fixes: `info | head` must die on
# SIGPIPE instead of panicking on EPIPE, and `build --key` must
# refuse a group/other-readable key file (600 or stricter).
# Fails on the first unexpected result. Leaves its trees under /tmp
# for inspection; re-runnable (wipes them first).
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

BIN="$PWD/target/debug/dracpkg"
KEY="$PWD/.keys/dracos-repo-signing.key"
PUB="$PWD/repo/dracos-repo-signing.pub"
ROOT=/tmp/dracpkg-m7-root
REPO=/tmp/dracpkg-m7-repo
BAD=/tmp/dracpkg-m7-bad
STATE="$ROOT/var/lib/dracpkg"
LAST=/tmp/dracpkg-m7-last.out

fail() { echo "M7-FAIL: $* (see $LAST)" >&2; exit 1; }
ok() { echo "M7-OK: $*"; }
expect_ok() { # expect_ok <label> <cmd...>
  local label="$1"; shift
  if "$@" > "$LAST" 2>&1; then ok "$label"; else
    echo "--- output of: $*"; cat "$LAST"; fail "$label";
  fi
}
expect_fail() { # expect_fail <label> <cmd...>
  local label="$1"; shift
  if "$@" > "$LAST" 2>&1; then
    echo "--- output of: $*"; cat "$LAST"; fail "$label (unexpectedly succeeded)";
  else ok "$label (failed as expected)"; fi
}
# expect_fail_grep <label> <pattern> <cmd...> — must fail AND the
# combined output must contain the pattern (proves the refusal is
# the check it claims to be, not an unrelated error).
expect_fail_grep() {
  local label="$1" pat="$2"; shift 2
  if "$@" > "$LAST" 2>&1; then
    echo "--- output of: $*"; cat "$LAST"; fail "$label (unexpectedly succeeded)";
  elif grep -q "$pat" "$LAST"; then ok "$label (failed as expected: $pat)";
  else echo "--- output of: $*"; cat "$LAST"; fail "$label (failed, but without '$pat')"; fi
}

[ -x "$BIN" ] || fail "binary $BIN not built (run cargo build -p dracpkg first)"
[ -f "$KEY" ] || fail "repo key $KEY missing"
[ -f "$PUB" ] || fail "repo pubkey $PUB missing"

rm -rf "$ROOT" "$REPO" "$BAD"
mkdir -p "$REPO/stable/x86_64/pool" "$ROOT" "$BAD"

# --- fixture packages (signed with the real repo key) -----------------------
mkpkg() { # mkpkg <name> <version> [depends...]
  local name="$1" ver="$2"; shift 2
  local dir="/tmp/dracpkg-m7-src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"M7 fixture\""; echo "license = \"GPL-3.0-or-later\""
    if [ "$#" -gt 0 ]; then
      printf 'depends = ['
      local first=1
      for d in "$@"; do [ $first -eq 1 ] && first=0 || printf ', '; printf '"%s"' "$d"; done
      printf ']\n'
    fi
  } > "$dir/manifest.toml"
  printf '%s %s\n' "$name" "$ver" > "$dir/usr/bin/$name"
  printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
  "$BIN" build "$dir" --key "$KEY" --level 3 \
    -o "$REPO/stable/x86_64/pool/${name}_${ver}_x86_64.drac" \
    > /dev/null || fail "build $name $ver"
  rm -rf "$dir"
}
# Conflicting-dependency fixture: libbar pins libfoo < 2.0.0 while
# appconf needs libfoo >= 2.0.0; ghostdep needs a package that does
# not exist at all.
mkpkg libfoo 1.0.0
mkpkg libfoo 2.0.0
mkpkg libbar 1.0.0 "libfoo (< 2.0.0)"
mkpkg appconf 1.0.0 "libfoo (>= 2.0.0)"
mkpkg ghostdep 1.0.0 "ghost (>= 1.0.0)"
# One big package (a single 5 MiB file) for the write-failure test.
BIGDIR=/tmp/dracpkg-m7-src-bigfile-1.0.0
rm -rf "$BIGDIR"; mkdir -p "$BIGDIR/usr/share/bigfile"
{
  echo 'name = "bigfile"'; echo 'version = "1.0.0"'; echo 'arch = "x86_64"'
  echo 'description = "M7 fixture (5 MiB payload)"'; echo 'license = "GPL-3.0-or-later"'
} > "$BIGDIR/manifest.toml"
python3 -c "open('$BIGDIR/usr/share/bigfile/data','wb').write(b'x'*5*1024*1024)"
"$BIN" build "$BIGDIR" --key "$KEY" --level 3 \
  -o "$REPO/stable/x86_64/pool/bigfile_1.0.0_x86_64.drac" > /dev/null || fail "build bigfile"
rm -rf "$BIGDIR"

expect_ok "repo-index v4" "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
expect_ok "verify-index v4" "$BIN" verify-index "$REPO/stable/x86_64/index.json" --pubkey "$PUB"
export DRACPKG_REPO="file://$REPO"
expect_ok "update v4" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"

# --- M7 hardening 1: EPIPE ---------------------------------------------------
# A 2,000-file package: `info` prints ~90 KiB, far more than the
# 64 KiB pipe buffer, so `head -1` closing the pipe must kill
# dracpkg with SIGPIPE (141) — not a Rust panic (101). The
# manifest + entries are built with python for speed.
BIGINFO_DIR=/tmp/dracpkg-m7-src-biginfo-1.0.0
rm -rf "$BIGINFO_DIR"; mkdir -p "$BIGINFO_DIR/usr/share/biginfo"
python3 - "$BIGINFO_DIR" <<'PYEOF'
import os, sys
d = sys.argv[1]
os.makedirs(os.path.join(d, "usr/share/biginfo"), exist_ok=True)
for i in range(2000):
    with open(os.path.join(d, "usr/share/biginfo", f"file-{i:04d}"), "w") as f:
        f.write(f"biginfo file {i:04d}\n")
PYEOF
{
  echo 'name = "biginfo"'; echo 'version = "1.0.0"'; echo 'arch = "x86_64"'
  echo 'description = "M7 fixture (2000 files, EPIPE probe)"'; echo 'license = "GPL-3.0-or-later"'
} > "$BIGINFO_DIR/manifest.toml"
"$BIN" build "$BIGINFO_DIR" --key "$KEY" --level 3 \
  -o /tmp/dracpkg-m7-biginfo.drac > /dev/null || fail "build biginfo"
rm -rf "$BIGINFO_DIR"
set -o pipefail
"$BIN" info /tmp/dracpkg-m7-biginfo.drac 2>/tmp/dracpkg-m7-epipe.err | head -1 > /dev/null
rc=$?
set +o pipefail
if [ "$rc" -eq 101 ] || grep -q "panicked" /tmp/dracpkg-m7-epipe.err; then
  echo "--- stderr:"; cat /tmp/dracpkg-m7-epipe.err; fail "info | head panicked (rc=$rc)"
elif [ "$rc" -eq 141 ]; then ok "info | head dies on SIGPIPE (rc=141, no panic)"
else fail "info | head exited rc=$rc (expected 141 SIGPIPE)"; fi

# --- M7 hardening 2: build --key permissions --------------------------------
SEED644=/tmp/dracpkg-m7-seed-644; SEED600=/tmp/dracpkg-m7-seed-600
python3 -c "open('$SEED644','wb').write(bytes(range(32)))"
cp "$SEED644" "$SEED600"
chmod 644 "$SEED644"; chmod 600 "$SEED600"
mkdir -p /tmp/dracpkg-m7-seed-src/usr/bin
printf 'name = "seedtest"\nversion = "1.0.0"\narch = "x86_64"\ndescription = "M7 fixture"\nlicense = "GPL-3.0-or-later"\n' > /tmp/dracpkg-m7-seed-src/manifest.toml
printf 'seedtest\n' > /tmp/dracpkg-m7-seed-src/usr/bin/seedtest
expect_fail_grep "build --key 644 refused" "mode 644" \
  "$BIN" build /tmp/dracpkg-m7-seed-src --key "$SEED644" -o /tmp/dracpkg-m7-seedtest.drac
expect_ok "build --key 600 works" \
  "$BIN" build /tmp/dracpkg-m7-seed-src --key "$SEED600" -o /tmp/dracpkg-m7-seedtest.drac
rm -rf /tmp/dracpkg-m7-seed-src "$SEED644" "$SEED600" /tmp/dracpkg-m7-seedtest.drac

# --- adversarial packages ----------------------------------------------------
python3 build/phase6/mk-bad-pkgs.py --key "$KEY" --out "$BAD" > "$LAST" 2>&1 \
  || { cat "$LAST"; fail "mk-bad-pkgs.py"; }
ok "crafted bad-corrupt / bad-unsigned / bad-traversal / bad-setuid"
for bad in bad-corrupt bad-unsigned bad-traversal bad-setuid; do
  expect_fail "verify $bad refused" \
    "$BIN" verify "$BAD/${bad}_1.0.0_x86_64.drac" --pubkey "$PUB"
  expect_fail "install $bad (local file) refused" \
    "$BIN" install "$BAD/${bad}_1.0.0_x86_64.drac" --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
done
# The refusals must not have left a partial install behind.
[ -d "$STATE/installed" ] && [ -n "$(ls -A "$STATE/installed" 2>/dev/null)" ] \
  && fail "a refused install left DB records behind"
ok "no DB records after the four refused installs"
# repo-index must refuse a pool holding a traversal / setuid
# package (its structural validation runs read_tar), while an
# unsigned package indexes fine (signatures are checked at
# install/download time, not at index time).
for bad in bad-traversal bad-setuid; do
  POOL=/tmp/dracpkg-m7-pool-$bad
  rm -rf "$POOL"; mkdir -p "$POOL/stable/x86_64/pool"
  cp "$BAD/${bad}_1.0.0_x86_64.drac" "$POOL/stable/x86_64/pool/"
  expect_fail "repo-index refuses pool with $bad" \
    "$BIN" repo-index "$POOL/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
  rm -rf "$POOL"
done
cp "$BAD/bad-unsigned_1.0.0_x86_64.drac" "$REPO/stable/x86_64/pool/"
expect_ok "repo-index accepts unsigned package (sig checked later)" \
  "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
expect_ok "update (index now lists bad-unsigned)" \
  "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
expect_fail "install bad-unsigned by name refused at download-verify" \
  "$BIN" install bad-unsigned --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
rm "$REPO/stable/x86_64/pool/bad-unsigned_1.0.0_x86_64.drac"
expect_ok "repo-index (unsigned removed)" \
  "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
expect_ok "update (unsigned gone)" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"

# --- tampered index -----------------------------------------------------------
TAMPERED=/tmp/dracpkg-m7-tampered
rm -rf "$TAMPERED"; cp -a "$REPO" "$TAMPERED"
python3 - "$TAMPERED/stable/x86_64/index.json" <<'PYEOF'
import sys
p = sys.argv[1]
b = bytearray(open(p, "rb").read())
b[100] ^= 0x01  # one flipped byte, signature untouched
open(p, "wb").write(bytes(b))
PYEOF
expect_fail "verify-index refuses tampered index" \
  "$BIN" verify-index "$TAMPERED/stable/x86_64/index.json" --pubkey "$PUB"
CACHE_BEFORE=$(sha256sum "$STATE"/index.json 2>/dev/null | cut -d' ' -f1)
expect_fail "update from tampered repo fails closed" \
  "$BIN" update --repo "file://$TAMPERED" --pubkey "$PUB" --state-dir "$STATE"
CACHE_AFTER=$(sha256sum "$STATE"/index.json 2>/dev/null | cut -d' ' -f1)
[ "$CACHE_BEFORE" = "$CACHE_AFTER" ] || fail "tampered update replaced the cached index"
ok "cached index unchanged after tampered update"
rm -rf "$TAMPERED"

# --- conflicting / missing dependencies ---------------------------------------
expect_ok "install libbar (pulls libfoo 1.0.0)" \
  "$BIN" install libbar --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
expect_fail "install appconf refused (libfoo >= 2.0.0 conflicts with libbar < 2.0.0)" \
  "$BIN" install appconf --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
expect_fail "upgrade libfoo refused (would break libbar)" \
  "$BIN" upgrade libfoo --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
expect_fail "install ghostdep refused (dependency ghost does not exist)" \
  "$BIN" install ghostdep --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
expect_ok "remove libbar" "$BIN" remove libbar --root "$ROOT" --state-dir "$STATE"
expect_ok "install appconf works once libbar is gone" \
  "$BIN" install appconf --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
expect_ok "verify-installed clean after conflict round-trip" \
  "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"

# --- write failure mid-install (full-disk proxy) ------------------------------
# RLIMIT_FSIZE (ulimit -f) with SIGXFSZ ignored: the 5 MiB file
# cannot be written, so the install must fail cleanly with no DB
# record and no panic — the same code path a full disk hits.
rm -rf "$ROOT" && mkdir -p "$ROOT"
# NOTE: $STATE lives inside $ROOT, so the wipe above also deleted
# the cached index — re-populate it before the bigfile installs,
# or the ulimit failure below would be "no cached index" (a vacuous
# pass) and the no-limit install would fail for the same reason.
expect_ok "update (re-populate cache after root wipe)" \
  "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
(
  trap '' XFSZ
  ulimit -f 512
  "$BIN" install bigfile --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE" \
    > "$LAST" 2>&1
  echo $? > /tmp/dracpkg-m7-fsize.rc
)
rc=$(cat /tmp/dracpkg-m7-fsize.rc)
if [ "$rc" -eq 0 ]; then cat "$LAST"; fail "install bigfile under ulimit -f unexpectedly succeeded";
elif grep -q "panicked" "$LAST"; then cat "$LAST"; fail "install bigfile under ulimit -f panicked";
elif [ -f "$STATE/installed/bigfile.db" ]; then fail "failed bigfile install left a DB record";
else ok "install bigfile under ulimit -f fails cleanly (rc=$rc), no DB record"; fi
# And the same install succeeds with no limit (the failure was the
# disk, not the package).
expect_ok "install bigfile with no limit" \
  "$BIN" install bigfile --pubkey "$PUB" --root "$ROOT" --state-dir "$STATE"
expect_ok "verify-installed clean after bigfile" \
  "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"

echo "M7-CLI-E2E-EXIT=0"
