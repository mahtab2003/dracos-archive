#!/bin/bash
# Phase 6 M4 — CLI end-to-end check on the VPS (fake root + file:// repo).
# Exercises the real `dracpkg` binary: update -> install (with deps) ->
# list -> verify-installed (clean + drift) -> upgrade -> remove.
# Fails on the first unexpected result. Leaves its trees under /tmp for
# inspection; re-runnable (wipes them first).
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

BIN="$PWD/target/debug/dracpkg"
KEY="$PWD/.keys/dracos-repo-signing.key"
PUB="$PWD/repo/dracos-repo-signing.pub"
ROOT=/tmp/dracpkg-m4-cli-root
REPO=/tmp/dracpkg-m4-cli-repo
STATE="$ROOT/var/lib/dracpkg"

fail() { echo "M4-CLI-FAIL: $*" >&2; exit 1; }
ok() { echo "M4-CLI-OK: $*"; }
expect_ok() { # expect_ok <label> <cmd...>
  local label="$1"; shift
  if "$@" > /tmp/dracpkg-m4-cli-last.out 2>&1; then ok "$label"; else
    echo "--- output of: $*"; cat /tmp/dracpkg-m4-cli-last.out; fail "$label";
  fi
}
expect_fail() { # expect_fail <label> <cmd...>
  local label="$1"; shift
  if "$@" > /tmp/dracpkg-m4-cli-last.out 2>&1; then
    echo "--- output of: $*"; cat /tmp/dracpkg-m4-cli-last.out; fail "$label (unexpectedly succeeded)";
  else ok "$label (failed as expected)"; fi
}

[ -x "$BIN" ] || fail "binary $BIN not built (run cargo build -p dracpkg first)"
[ -f "$KEY" ] || fail "repo key $KEY missing"
[ -f "$PUB" ] || fail "repo pubkey $PUB missing"

rm -rf "$ROOT" "$REPO"
mkdir -p "$REPO/stable/x86_64/pool" "$ROOT"

# --- fixture packages (signed with the real repo key) -----------------------
mkpkg() { # mkpkg <name> <version> [depends...]
  local name="$1" ver="$2"; shift 2
  local dir="/tmp/dracpkg-m4-cli-src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"M4 CLI fixture\""; echo "license = \"GPL-3.0-or-later\""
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
mkpkg libfoo 1.0.0
mkpkg libfoo 2.0.0
mkpkg appfoo 1.0.0 "libfoo (>= 1.0.0)"
expect_ok "repo-index" "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26

# --- client: update / search / show -----------------------------------------
export DRACPKG_REPO="file://$REPO"
expect_ok "update" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
expect_ok "search appfoo" "$BIN" search appfoo --pubkey "$PUB" --state-dir "$STATE"
grep -q "appfoo 1.0.0" /tmp/dracpkg-m4-cli-last.out || fail "search output missing appfoo"
expect_ok "show libfoo" "$BIN" show libfoo --pubkey "$PUB" --state-dir "$STATE"

# --- install appfoo: pulls libfoo 2.0.0 (highest satisfying >= 1.0.0) --------
expect_ok "install appfoo" "$BIN" install appfoo --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "installed libfoo 2.0.0" /tmp/dracpkg-m4-cli-last.out || fail "libfoo 2.0.0 not installed"
grep -q "installed appfoo 1.0.0" /tmp/dracpkg-m4-cli-last.out || fail "appfoo not installed"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 2.0.0" ] || fail "libfoo content wrong"
[ "$(cat "$ROOT/usr/bin/appfoo")" = "appfoo 1.0.0" ] || fail "appfoo content wrong"
expect_ok "install appfoo again (already installed)" "$BIN" install appfoo --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "already installed" /tmp/dracpkg-m4-cli-last.out || fail "re-install did not report already-installed"

# --- list / verify-installed -------------------------------------------------
expect_ok "list" "$BIN" list --root "$ROOT" --state-dir "$STATE"
grep -q "appfoo 1.0.0 x86_64" /tmp/dracpkg-m4-cli-last.out || fail "list missing appfoo"
grep -q "libfoo 2.0.0 x86_64" /tmp/dracpkg-m4-cli-last.out || fail "list missing libfoo"
expect_ok "verify-installed clean" "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"
printf 'tampered\n' > "$ROOT/usr/bin/appfoo"
expect_fail "verify-installed detects tamper" "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"
grep -q "differs" /tmp/dracpkg-m4-cli-last.out || fail "drift not reported"
rm "$ROOT/usr/share/doc/libfoo/readme.txt"
expect_fail "verify-installed detects missing file" "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"
grep -q "missing" /tmp/dracpkg-m4-cli-last.out || fail "missing file not reported"

# --- reinstall repairs the drift --------------------------------------------
expect_ok "reinstall appfoo" "$BIN" install appfoo --reinstall --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
expect_ok "reinstall libfoo" "$BIN" install libfoo --reinstall --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
expect_ok "verify-installed clean again" "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"

# --- upgrade: publish libfoo 3.0.0, then upgrade ----------------------------
mkpkg libfoo 3.0.0
expect_ok "repo-index v2" "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
expect_ok "update v2" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
expect_ok "upgrade libfoo" "$BIN" upgrade libfoo --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "upgraded libfoo 2.0.0 -> 3.0.0" /tmp/dracpkg-m4-cli-last.out || fail "upgrade did not happen"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 3.0.0" ] || fail "libfoo content not upgraded"
expect_ok "upgrade (nothing to do)" "$BIN" upgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "up to date" /tmp/dracpkg-m4-cli-last.out || fail "upgrade-all did not report up to date"

# --- remove: dependent first, then the library ------------------------------
expect_fail "remove libfoo refused (appfoo depends on it)" "$BIN" remove libfoo --root "$ROOT" --state-dir "$STATE"
grep -q "appfoo" /tmp/dracpkg-m4-cli-last.out || fail "remove refusal did not name appfoo"
expect_ok "remove appfoo" "$BIN" remove appfoo --root "$ROOT" --state-dir "$STATE"
[ ! -e "$ROOT/usr/bin/appfoo" ] || fail "appfoo file still present after remove"
expect_ok "remove libfoo" "$BIN" remove libfoo --root "$ROOT" --state-dir "$STATE"
[ ! -e "$ROOT/usr/bin/libfoo" ] || fail "libfoo file still present after remove"
expect_ok "list empty" "$BIN" list --root "$ROOT" --state-dir "$STATE"
grep -q "no packages installed" /tmp/dracpkg-m4-cli-last.out || fail "list not empty after removes"

# --- local .drac install (no repo needed for the package itself) ------------
mkpkg localfoo 1.0.0
LOCAL="$REPO/stable/x86_64/pool/localfoo_1.0.0_x86_64.drac"
expect_ok "install local file" "$BIN" install "$LOCAL" --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
[ "$(cat "$ROOT/usr/bin/localfoo")" = "localfoo 1.0.0" ] || fail "local install content wrong"
expect_fail "install local file again" "$BIN" install "$LOCAL" --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
expect_ok "remove localfoo" "$BIN" remove localfoo --root "$ROOT" --state-dir "$STATE"

echo "M4-CLI-ALL-OK"
