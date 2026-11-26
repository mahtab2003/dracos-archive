#!/bin/bash
# Phase 6 M6 step 3 — CLI end-to-end check for `dracpkg group`
# (fake root + file:// repo). Exercises the real `dracpkg` binary:
# repo-index signs groups.toml, update caches it, group install /
# remove / list, blocked-remove refusal, tampered-groups refusal,
# unknown group, and a repo with no groups file at all.
# Fails on the first unexpected result. Leaves its trees under /tmp
# for inspection; re-runnable (wipes them first).
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

BIN="$PWD/target/debug/dracpkg"
KEY="$PWD/.keys/dracos-repo-signing.key"
PUB="$PWD/repo/dracos-repo-signing.pub"
ROOT=/tmp/dracpkg-m6-group-root
REPO=/tmp/dracpkg-m6-group-repo
REPO_NOGROUPS=/tmp/dracpkg-m6-group-repo-nogroups
STATE="$ROOT/var/lib/dracpkg"

fail() { echo "M6-GROUP-FAIL: $*" >&2; exit 1; }
ok() { echo "M6-GROUP-OK: $*"; }
expect_ok() { # expect_ok <label> <cmd...>
  local label="$1"; shift
  if "$@" > /tmp/dracpkg-m6-group-last.out 2>&1; then ok "$label"; else
    echo "--- output of: $*"; cat /tmp/dracpkg-m6-group-last.out; fail "$label";
  fi
}
expect_fail() { # expect_fail <label> <cmd...>
  local label="$1"; shift
  if "$@" > /tmp/dracpkg-m6-group-last.out 2>&1; then
    echo "--- output of: $*"; cat /tmp/dracpkg-m6-group-last.out; fail "$label (unexpectedly succeeded)";
  else ok "$label (failed as expected)"; fi
}

[ -x "$BIN" ] || fail "binary $BIN not built (run cargo build -p dracpkg first)"
[ -f "$KEY" ] || fail "repo key $KEY missing"
[ -f "$PUB" ] || fail "repo pubkey $PUB missing"

rm -rf "$ROOT" "$REPO" "$REPO_NOGROUPS"
mkdir -p "$REPO/stable/x86_64/pool" "$REPO_NOGROUPS/stable/x86_64/pool" "$ROOT"

# --- fixture packages (signed with the real repo key) -----------------------
mkpkg() { # mkpkg <name> <version> [depends...]
  local name="$1" ver="$2"; shift 2
  local dir="/tmp/dracpkg-m6-group-src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"M6 group fixture\""; echo "license = \"GPL-3.0-or-later\""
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
mkpkg libbar 1.0.0
mkpkg appbar 1.0.0 "libbar (>= 1.0.0)"
mkpkg appbaz 1.0.0 "libbar (>= 1.0.0)"
mkpkg baz 1.0.0

# --- groups.toml: repo-index must sign it, and refuse a bad member ---------
cat > "$REPO/stable/x86_64/groups.toml" <<'EOF'
# dracOS package groups — M6 group fixture.
[drac-gui]
packages = ["baz"]

[drac-tui]
packages = ["appbar", "libbar"]
EOF
expect_ok "repo-index signs groups.toml" "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
grep -q "groups.*signed" /tmp/dracpkg-m6-group-last.out || fail "repo-index did not report signing groups.toml"
[ -f "$REPO/stable/x86_64/groups.toml.sig" ] || fail "groups.toml.sig missing after repo-index"
expect_ok "verify-groups" "$BIN" verify-groups "$REPO/stable/x86_64/groups.toml" --pubkey "$PUB"
grep -q "2 group(s), 3 member(s)" /tmp/dracpkg-m6-group-last.out || fail "verify-groups counts wrong"

# A group listing a package that is not in the index must fail closed.
cp "$REPO/stable/x86_64/groups.toml" /tmp/dracpkg-m6-group-groups.bak
printf '[drac-tui]\npackages = ["appbar", "ghost"]\n' > "$REPO/stable/x86_64/groups.toml"
expect_fail "repo-index refuses a group member missing from the index" "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
cp /tmp/dracpkg-m6-group-groups.bak "$REPO/stable/x86_64/groups.toml"
expect_ok "repo-index again (restored groups.toml)" "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26

# --- client: update caches the signed groups file ---------------------------
export DRACPKG_REPO="file://$REPO"
expect_ok "update" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
[ -f "$STATE/indexes/stable-x86_64/groups.toml" ] || fail "groups.toml not cached by update"
[ -f "$STATE/indexes/stable-x86_64/groups.toml.sig" ] || fail "groups.toml.sig not cached by update"
expect_ok "group list" "$BIN" group list --pubkey "$PUB" --state-dir "$STATE"
grep -q "drac-tui: appbar, libbar" /tmp/dracpkg-m6-group-last.out || fail "group list missing drac-tui"
grep -q "drac-gui: baz" /tmp/dracpkg-m6-group-last.out || fail "group list missing drac-gui"
expect_fail "group install unknown group" "$BIN" group install drac-nope --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -qi "unknown group" /tmp/dracpkg-m6-group-last.out || fail "unknown-group error not reported"
expect_fail "group install bad group name" "$BIN" group install gui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"

# --- group install: both members, dependency order handled by solver -------
expect_ok "group install drac-tui" "$BIN" group install drac-tui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "installed appbar 1.0.0" /tmp/dracpkg-m6-group-last.out || fail "appbar not installed by group install"
grep -q "installed libbar 1.0.0" /tmp/dracpkg-m6-group-last.out || fail "libbar not installed by group install"
[ "$(cat "$ROOT/usr/bin/appbar")" = "appbar 1.0.0" ] || fail "appbar content wrong"
[ "$(cat "$ROOT/usr/bin/libbar")" = "libbar 1.0.0" ] || fail "libbar content wrong"
expect_ok "group install drac-tui again (already installed)" "$BIN" group install drac-tui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "already installed" /tmp/dracpkg-m6-group-last.out || fail "re-install did not report already-installed"
expect_ok "list" "$BIN" list --root "$ROOT" --state-dir "$STATE"
grep -q "appbar 1.0.0 x86_64" /tmp/dracpkg-m6-group-last.out || fail "list missing appbar"
grep -q "libbar 1.0.0 x86_64" /tmp/dracpkg-m6-group-last.out || fail "list missing libbar"
expect_ok "verify-installed clean" "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"

# --- group remove blocked by a package outside the group --------------------
expect_ok "install appbaz (depends on libbar, outside the group)" "$BIN" install appbaz --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
expect_fail "group remove drac-tui blocked by appbaz" "$BIN" group remove drac-tui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "appbaz" /tmp/dracpkg-m6-group-last.out || fail "blocked remove did not name appbaz"
[ -e "$ROOT/usr/bin/appbar" ] || fail "blocked group remove removed appbar anyway"
[ -e "$ROOT/usr/bin/libbar" ] || fail "blocked group remove removed libbar anyway"
expect_ok "remove appbaz" "$BIN" remove appbaz --root "$ROOT" --state-dir "$STATE"

# --- group remove: dependents first (appbar before libbar), DB clean --------
expect_ok "group remove drac-tui" "$BIN" group remove drac-tui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "group drac-tui removed (2 package(s))" /tmp/dracpkg-m6-group-last.out || fail "group remove did not report 2 packages"
[ ! -e "$ROOT/usr/bin/appbar" ] || fail "appbar file still present after group remove"
[ ! -e "$ROOT/usr/bin/libbar" ] || fail "libbar file still present after group remove"
expect_ok "list empty" "$BIN" list --root "$ROOT" --state-dir "$STATE"
grep -q "no packages installed" /tmp/dracpkg-m6-group-last.out || fail "list not empty after group remove"
expect_ok "verify-installed clean after group remove" "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"
expect_ok "group remove drac-tui again (not installed)" "$BIN" group remove drac-tui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "not installed" /tmp/dracpkg-m6-group-last.out || fail "re-remove did not report not-installed"

# --- the other group, then tampered groups refused by update ----------------
expect_ok "group install drac-gui" "$BIN" group install drac-gui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "installed baz 1.0.0" /tmp/dracpkg-m6-group-last.out || fail "baz not installed by group install"
expect_ok "group remove drac-gui" "$BIN" group remove drac-gui --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
printf 'x' >> "$REPO/stable/x86_64/groups.toml"
expect_fail "update refuses tampered groups.toml" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
grep -qi "signature" /tmp/dracpkg-m6-group-last.out || fail "tampered-groups error does not mention the signature"
cp /tmp/dracpkg-m6-group-groups.bak "$REPO/stable/x86_64/groups.toml"
expect_ok "update again (restored groups.toml)" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
expect_ok "group list still works after restore" "$BIN" group list --pubkey "$PUB" --state-dir "$STATE"

# --- a repo with no groups file: update succeeds, groups cache is dropped ---
cp "$REPO/stable/x86_64/pool/"*.drac "$REPO_NOGROUPS/stable/x86_64/pool/"
expect_ok "repo-index (no-groups repo)" "$BIN" repo-index "$REPO_NOGROUPS/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26
[ -f "$REPO_NOGROUPS/stable/x86_64/groups.toml.sig" ] && fail "no-groups repo unexpectedly has a groups sig"
export DRACPKG_REPO="file://$REPO_NOGROUPS"
expect_ok "update (no-groups repo)" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
[ ! -f "$STATE/indexes/stable-x86_64/groups.toml" ] || fail "stale groups.toml survived an update to a groups-less repo"
expect_fail "group list (no groups cached)" "$BIN" group list --pubkey "$PUB" --state-dir "$STATE"
export DRACPKG_REPO="file://$REPO"
expect_ok "update back to the groups repo" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
expect_ok "group list works again" "$BIN" group list --pubkey "$PUB" --state-dir "$STATE"

echo "M6-GROUP-ALL-OK"
