#!/bin/bash
# Phase 6 M5 — CLI end-to-end check on the VPS (fake root + file:// repo).
# Exercises the real `dracpkg` binary: sysupgrade (transactional) ->
# status -> boot-check counting -> confirm-boot -> rollback ->
# incomplete-marker boot-check -> pending refusal -> breaking
# dependent refused -> up to date.
# Fails on the first unexpected result. Leaves its trees under /tmp for
# inspection; re-runnable (wipes them first).
set -u
cd ~/dracos || exit 1
export PATH="$HOME/.cargo/bin:$PATH"

BIN="$PWD/target/debug/dracpkg"
KEY="$PWD/.keys/dracos-repo-signing.key"
PUB="$PWD/repo/dracos-repo-signing.pub"
ROOT=/tmp/dracpkg-m5-cli-root
REPO=/tmp/dracpkg-m5-cli-repo
STATE="$ROOT/var/lib/dracpkg"
MARKER="$STATE/sysupgrade.pending"

fail() { echo "M5-CLI-FAIL: $*"; exit 1; }
ok() { echo "M5-CLI-OK: $*"; }
expect_ok() { # expect_ok <label> <cmd...>
  local label="$1"; shift
  if "$@" > /tmp/dracpkg-m5-cli-last.out 2>&1; then ok "$label"; else
    echo "--- output of: $*"; cat /tmp/dracpkg-m5-cli-last.out; fail "$label";
  fi
}
expect_fail() { # expect_fail <label> <cmd...>
  local label="$1"; shift
  if "$@" > /tmp/dracpkg-m5-cli-last.out 2>&1; then
    echo "--- output of: $*"; cat /tmp/dracpkg-m5-cli-last.out; fail "$label (unexpectedly succeeded)";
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
  local dir="/tmp/dracpkg-m5-cli-src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"M5 CLI fixture\""; echo "license = \"GPL-3.0-or-later\""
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
reindex() {
  "$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-26 \
    > /dev/null || fail "repo-index"
  expect_ok "update" "$BIN" update --pubkey "$PUB" --state-dir "$STATE"
}

export DRACPKG_REPO="file://$REPO"

# --- v1 installed -------------------------------------------------------------
mkpkg libfoo 1.0.0
mkpkg appfoo 1.0.0 "libfoo (>= 1.0.0)"
reindex
expect_ok "install appfoo (pulls libfoo 1.0.0)" "$BIN" install appfoo --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 1.0.0" ] || fail "libfoo v1 content wrong"

# --- v2: dry-run, then real sysupgrade ---------------------------------------
mkpkg libfoo 2.0.0
mkpkg appfoo 2.0.0 "libfoo (>= 1.0.0)"
reindex
expect_ok "sysupgrade --dry-run" "$BIN" sysupgrade --dry-run --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "would upgrade libfoo 1.0.0 -> 2.0.0" /tmp/dracpkg-m5-cli-last.out || fail "dry-run missing libfoo"
grep -q "would upgrade appfoo 1.0.0 -> 2.0.0" /tmp/dracpkg-m5-cli-last.out || fail "dry-run missing appfoo"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 1.0.0" ] || fail "dry-run changed files"
expect_ok "sysupgrade to v2" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "upgraded libfoo 1.0.0 -> 2.0.0" /tmp/dracpkg-m5-cli-last.out || fail "sysupgrade did not upgrade libfoo"
grep -q "upgraded appfoo 1.0.0 -> 2.0.0" /tmp/dracpkg-m5-cli-last.out || fail "sysupgrade did not upgrade appfoo"
grep -q "no btrfs snapshot" /tmp/dracpkg-m5-cli-last.out || fail "sysupgrade did not report the missing snapshot"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 2.0.0" ] || fail "libfoo content not upgraded"
[ -f "$MARKER" ] || fail "pending marker missing after sysupgrade"
grep -q 'status = "applied"' "$MARKER" || fail "marker is not applied"
grep -q "snapshot = \"none\"" "$MARKER" || fail "marker snapshot is not none (host root is not btrfs)"

# --- status / boot-check / confirm-boot ---------------------------------------
expect_ok "sysupgrade --status" "$BIN" sysupgrade --status --root "$ROOT" --state-dir "$STATE"
grep -q "status: applied" /tmp/dracpkg-m5-cli-last.out || fail "status did not show applied"
grep -q "libfoo 1.0.0 -> 2.0.0" /tmp/dracpkg-m5-cli-last.out || fail "status missing libfoo line"
expect_ok "sysupgrade --boot-check (boot 1)" "$BIN" sysupgrade --boot-check --root "$ROOT" --state-dir "$STATE"
grep -q "unconfirmed boot 1 of 3" /tmp/dracpkg-m5-cli-last.out || fail "boot-check did not count boot 1"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 2.0.0" ] || fail "boot-check rolled back too early"
expect_ok "sysupgrade --confirm-boot" "$BIN" sysupgrade --confirm-boot --root "$ROOT" --state-dir "$STATE"
grep -q "sysupgrade boot confirmed" /tmp/dracpkg-m5-cli-last.out || fail "confirm-boot did not confirm"
[ ! -f "$MARKER" ] || fail "marker still present after confirm-boot"
[ ! -d "$STATE/sysupgrade-backup" ] || fail "backup still present after confirm-boot"
expect_ok "sysupgrade --status (nothing pending)" "$BIN" sysupgrade --status --root "$ROOT" --state-dir "$STATE"
grep -q "no sysupgrade pending" /tmp/dracpkg-m5-cli-last.out || fail "status not clear after confirm"

# --- v3: upgrade then operator rollback ---------------------------------------
mkpkg libfoo 3.0.0
reindex
expect_ok "sysupgrade to v3 (libfoo only)" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 3.0.0" ] || fail "libfoo not at 3.0.0"
[ "$(cat "$ROOT/usr/bin/appfoo")" = "appfoo 2.0.0" ] || fail "appfoo changed unexpectedly"
expect_ok "sysupgrade --rollback" "$BIN" sysupgrade --rollback --root "$ROOT" --state-dir "$STATE"
grep -q "restored libfoo 2.0.0" /tmp/dracpkg-m5-cli-last.out || fail "rollback did not report libfoo restore"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 2.0.0" ] || fail "libfoo content not rolled back"
[ ! -f "$MARKER" ] || fail "marker still present after rollback"
expect_ok "verify-installed clean after rollback" "$BIN" verify-installed --root "$ROOT" --state-dir "$STATE"

# --- v3 again: unconfirmed boots roll back after the limit --------------------
expect_ok "sysupgrade to v3 again" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
for n in 1 2 3; do
  expect_ok "boot-check $n (still pending)" "$BIN" sysupgrade --boot-check --root "$ROOT" --state-dir "$STATE"
  grep -q "unconfirmed boot $n of 3" /tmp/dracpkg-m5-cli-last.out || fail "boot-check did not report boot $n"
  [ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 3.0.0" ] || fail "boot-check $n rolled back too early"
done
expect_ok "boot-check 4 (rolls back)" "$BIN" sysupgrade --boot-check --root "$ROOT" --state-dir "$STATE"
grep -q "unconfirmed sysupgrade rolled back" /tmp/dracpkg-m5-cli-last.out || fail "boot 4 did not roll back"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 2.0.0" ] || fail "libfoo not rolled back after 4th boot"
[ ! -f "$MARKER" ] || fail "marker still present after unconfirmed rollback"

# --- v3 again: power-cut simulation (in-progress marker) ----------------------
expect_ok "sysupgrade to v3 a third time" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
sed -i 's/status = "applied"/status = "in-progress"/' "$MARKER" || fail "could not craft in-progress marker"
expect_fail "confirm-boot refuses in-progress" "$BIN" sysupgrade --confirm-boot --root "$ROOT" --state-dir "$STATE"
grep -q "did not complete" /tmp/dracpkg-m5-cli-last.out || fail "confirm refusal did not explain itself"
expect_ok "boot-check rolls back incomplete upgrade" "$BIN" sysupgrade --boot-check --root "$ROOT" --state-dir "$STATE"
grep -q "incomplete sysupgrade rolled back" /tmp/dracpkg-m5-cli-last.out || fail "incomplete upgrade not rolled back"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 2.0.0" ] || fail "libfoo not restored after incomplete rollback"
[ ! -f "$MARKER" ] || fail "marker still present after incomplete rollback"

# --- pending refusal -----------------------------------------------------------
expect_ok "sysupgrade to v3 a fourth time" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
expect_fail "second sysupgrade refused while pending" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "already pending" /tmp/dracpkg-m5-cli-last.out || fail "pending refusal did not say already pending"
expect_ok "rollback to clean up" "$BIN" sysupgrade --rollback --root "$ROOT" --state-dir "$STATE"

# --- breaking dependent is refused --------------------------------------------
mkpkg capfoo 1.0.0 "libfoo (< 3.0.0)"
mkpkg libfoo 4.0.0
reindex
expect_ok "install capfoo (pins libfoo < 3.0.0)" "$BIN" install capfoo --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
expect_fail "sysupgrade to libfoo 4.0.0 refused (would break capfoo)" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "would break capfoo" /tmp/dracpkg-m5-cli-last.out || fail "conflict refusal did not name capfoo"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 2.0.0" ] || fail "libfoo changed despite refused sysupgrade"
[ ! -f "$MARKER" ] || fail "refused sysupgrade left a marker"
expect_ok "remove capfoo" "$BIN" remove capfoo --root "$ROOT" --state-dir "$STATE"
expect_ok "sysupgrade to v4 once capfoo is gone" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
[ "$(cat "$ROOT/usr/bin/libfoo")" = "libfoo 4.0.0" ] || fail "libfoo not at 4.0.0"
expect_ok "confirm-boot v4" "$BIN" sysupgrade --confirm-boot --root "$ROOT" --state-dir "$STATE"

# --- up to date -----------------------------------------------------------------
expect_ok "sysupgrade (up to date)" "$BIN" sysupgrade --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "system is up to date" /tmp/dracpkg-m5-cli-last.out || fail "up-to-date not reported"
expect_ok "sysupgrade --dry-run (up to date)" "$BIN" sysupgrade --dry-run --pubkey "$PUB" --state-dir "$STATE" --root "$ROOT"
grep -q "system is up to date" /tmp/dracpkg-m5-cli-last.out || fail "dry-run up-to-date not reported"

echo "M5-CLI-ALL-OK"
