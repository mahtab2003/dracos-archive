#!/bin/bash
# Phase 8 M5 e2e — `dracpkg tui` under a pty on the VPS host.
# Usage: m5-dracpkg-e2e.sh <path-to-dracpkg>
# Builds a signed file:// test repo (the Phase 6 M6 fixture
# pattern: libbar/appbar/appbaz/baz + needs-ghost, groups
# drac-tui + drac-gui), runs `dracpkg update` once with the CLI,
# then drives the TUI through the pty driver.
# §A basics (views, help, resize, quit marker)
# §B update via the TUI (u key)
# §C search + install via the TUI (real library result)
# §D remove via the TUI (cancel once, then confirm)
# §E group install + group remove via the TUI
# §F blocked group remove (outside dependent) via the TUI
# §G failed install shows the library error verbatim
# §H refusals + --help (non-tty, unknown TERM, too small, non-root)
# Per-check output lives under a mktemp ROOT (never fixed /tmp
# paths — the Phase 7 M7 gate lesson). Fixture trees are fixed
# /tmp/dracpkg-m5-* paths, wiped first (the M6 pattern).
# Exits non-zero when any check fails.
#
# NOTE on the Working dialog: a local install finishes in well
# under the driver's 0.5 s post-SEND drain, so a WAIT for the
# "installing …" frame would race the result frame — the e2e
# WAITs for the result text only. The Working dialog + progress
# bar render on every job (same dialog()/progress_bar() the M1
# tests cover); a slow repo would show them for longer.
#
# NOTE on selection order (do not "simplify" the Down presses
# away): the filter "baz" matches appbaz first (index order), so
# §C/§H press Down once to land on baz; the Groups view sorts
# drac-gui before drac-tui, so §E/§E2/§F press Down once to land
# on drac-tui.
set -u
BIN=${1:?usage: m5-dracpkg-e2e.sh <dracpkg>}
DRIVER=$(dirname "$0")/m5-pty-driver.py
ROOT=$(mktemp -d /tmp/dracpkg-m5-e2e.XXXXXX)
OUT="$ROOT/e2e.out"; ERR="$ROOT/e2e.err"
PASS=0; FAIL=0
log() { echo "$*" | tee -a "$OUT"; }
check() { # check <desc> <test...>
    local desc="$1"; shift
    if "$@" >/dev/null 2>&1; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc"
    fi
}
check_grep() { # check_grep <desc> <file> <pattern>
    local desc="$1" file="$2" pat="$3"
    if grep -qF -- "$pat" "$file"; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (missing '$pat' in $file)"
    fi
}
check_no_grep() { # check_no_grep <desc> <file> <pattern>
    local desc="$1" file="$2" pat="$3"
    if grep -qF -- "$pat" "$file"; then
        FAIL=$((FAIL+1)); log "FAIL: $desc (unexpected '$pat' in $file)"
    else
        PASS=$((PASS+1)); log "PASS: $desc"
    fi
}
check_empty() { # check_empty <desc> <file>
    local desc="$1" file="$2"
    if [ -s "$file" ]; then
        FAIL=$((FAIL+1)); log "FAIL: $desc (non-empty $file)"; cat "$file" >>"$OUT"
    else
        PASS=$((PASS+1)); log "PASS: $desc"
    fi
}
# pkg_case <tag> <script-file> — runs the TUI under the driver.
pkg_case() {
    local tag="$1" script="$2"; shift 2
    env TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- "$BIN" tui --root "$PKGROOT" --repo "file://$REPO" --pubkey "$PUB" --state-dir "$STATE" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script() { # script <tag> — reads the steps from stdin into $ROOT/<tag>.script
    cat >"$ROOT/$1.script"
}

echo "M5-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$BIN" ] || { echo "dracpkg binary missing: $BIN"; exit 1; }
chmod +x "$DRIVER"

# ---- fixture repo (signed with the real repo key) ----
KEY="$PWD/.keys/dracos-repo-signing.key"
PUB="$PWD/repo/dracos-repo-signing.pub"
[ -f "$KEY" ] || { echo "repo key $KEY missing"; exit 1; }
[ -f "$PUB" ] || { echo "repo pubkey $PUB missing"; exit 1; }
PKGROOT=/tmp/dracpkg-m5-root
REPO=/tmp/dracpkg-m5-repo
STATE="$PKGROOT/var/lib/dracpkg"
rm -rf "$PKGROOT" "$REPO"
mkdir -p "$REPO/stable/x86_64/pool" "$PKGROOT"
mkpkg() { # mkpkg <name> <version> [depends...]
  local name="$1" ver="$2"; shift 2
  local dir="/tmp/dracpkg-m5-src-$name-$ver"
  rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
  {
    echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"x86_64\""
    echo "description = \"M5 fixture\""; echo "license = \"GPL-3.0-or-later\""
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
    > /dev/null || { echo "M5-E2E: build $name $ver failed"; exit 1; }
  rm -rf "$dir"
}
mkpkg libbar 1.0.0
mkpkg appbar 1.0.0 "libbar (>= 1.0.0)"
mkpkg appbaz 1.0.0 "libbar (>= 1.0.0)"
mkpkg baz 1.0.0
mkpkg needs-ghost 1.0.0 "ghost (>= 1.0.0)"
cat > "$REPO/stable/x86_64/groups.toml" <<'EOF'
# dracOS package groups — M5 fixture.
[drac-gui]
packages = ["baz"]

[drac-tui]
packages = ["appbar", "libbar"]
EOF
"$BIN" repo-index "$REPO/stable/x86_64" --key "$KEY" --channel stable --generated 2026-11-27 \
  > /dev/null || { echo "M5-E2E: repo-index failed"; exit 1; }
export DRACPKG_REPO="file://$REPO"
"$BIN" update --pubkey "$PUB" --state-dir "$STATE" \
  > /dev/null || { echo "M5-E2E: update failed"; exit 1; }

# ---- §A basics ----
echo "--- §A basics ---" >>"$OUT"
script a <<'EOS'
WAIT dracpkg tui
WAIT appbar 1.0.0
WAIT libbar 1.0.0
SEND 1
WAIT nothing installed yet
SEND 3
WAIT drac-tui: appbar, libbar
SEND 2
RESIZE 100,30
WAIT dracpkg tui
SEND \x08
WAIT Help
SEND x
SEND q
EOS
pkg_case a "$ROOT/a.script"
check "§A driver exit 0" test "$(cat "$ROOT/a.rc")" -eq 0
check_empty "§A driver stderr empty (termios restored)" "$ROOT/a.err"
check_grep "§A quit marker printed" "$ROOT/a.out" "PKG-QUIT-OK"
check_grep "§A Available view lists repo packages" "$ROOT/a.out" "needs-ghost 1.0.0"

# ---- §B update via the TUI ----
echo "--- §B update ---" >>"$OUT"
script b <<'EOS'
WAIT dracpkg tui
SEND u
WAIT index updated: 5 package(s)
SEND x
SEND q
EOS
pkg_case b "$ROOT/b.script"
check "§B driver exit 0" test "$(cat "$ROOT/b.rc")" -eq 0
check_grep "§B quit marker printed" "$ROOT/b.out" "PKG-QUIT-OK"
check_grep "§B update result shown" "$ROOT/b.out" "index updated: 5 package(s)"

# ---- §C search + install ----
echo "--- §C search + install ---" >>"$OUT"
script c <<'EOS'
WAIT dracpkg tui
SEND /
SEND baz
SEND \r
WAIT baz 1.0.0
SEND \x1b[B
SEND i
WAIT installed baz 1.0.0
SEND x
SEND q
EOS
pkg_case c "$ROOT/c.script"
check "§C driver exit 0" test "$(cat "$ROOT/c.rc")" -eq 0
check_grep "§C quit marker printed" "$ROOT/c.out" "PKG-QUIT-OK"
check "§C baz is installed (CLI list)" sh -c "\"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'baz 1.0.0 x86_64'"
check "§C baz file content is the real payload" test "$(cat "$PKGROOT/usr/bin/baz")" = "baz 1.0.0"

# ---- §D remove (cancel once, then confirm) ----
echo "--- §D remove ---" >>"$OUT"
script d <<'EOS'
WAIT dracpkg tui
SEND 1
WAIT baz 1.0.0
SEND r
WAIT Remove baz
SEND n
WAIT dracpkg tui
SEND r
WAIT Remove baz
SEND y
WAIT removed baz 1.0.0
SEND x
SEND q
EOS
pkg_case d "$ROOT/d.script"
check "§D driver exit 0" test "$(cat "$ROOT/d.rc")" -eq 0
check_grep "§D quit marker printed" "$ROOT/d.out" "PKG-QUIT-OK"
check "§D baz is gone (CLI list)" sh -c "! \"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'baz 1.0.0'"
check "§D baz file removed from the root" test ! -e "$PKGROOT/usr/bin/baz"

# ---- §E group install + group remove ----
echo "--- §E group install + remove ---" >>"$OUT"
script e <<'EOS'
WAIT dracpkg tui
SEND 3
WAIT drac-tui: appbar, libbar
SEND \x1b[B
SEND i
WAIT installed appbar 1.0.0
WAIT installed libbar 1.0.0
SEND x
SEND q
EOS
pkg_case e "$ROOT/e.script"
check "§E driver exit 0" test "$(cat "$ROOT/e.rc")" -eq 0
check_grep "§E quit marker printed" "$ROOT/e.out" "PKG-QUIT-OK"
check "§E appbar installed (CLI list)" sh -c "\"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'appbar 1.0.0 x86_64'"
check "§E libbar installed (CLI list)" sh -c "\"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'libbar 1.0.0 x86_64'"
script e2 <<'EOS'
WAIT dracpkg tui
SEND 3
WAIT drac-tui: appbar, libbar
SEND \x1b[B
SEND r
WAIT Remove group drac-tui
SEND y
WAIT group drac-tui removed (2 package(s))
SEND x
SEND q
EOS
pkg_case e2 "$ROOT/e2.script"
check "§E2 driver exit 0" test "$(cat "$ROOT/e2.rc")" -eq 0
check_grep "§E2 quit marker printed" "$ROOT/e2.out" "PKG-QUIT-OK"
check "§E2 group members gone (CLI list)" sh -c "\"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'no packages installed'"

# ---- §F blocked group remove ----
echo "--- §F blocked group remove ---" >>"$OUT"
"$BIN" install appbaz --pubkey "$PUB" --state-dir "$STATE" --root "$PKGROOT" > /dev/null \
  || { echo "M5-E2E: CLI install appbaz failed"; exit 1; }
"$BIN" group install drac-tui --pubkey "$PUB" --state-dir "$STATE" --root "$PKGROOT" > /dev/null \
  || { echo "M5-E2E: CLI group install drac-tui failed"; exit 1; }
script f <<'EOS'
WAIT dracpkg tui
SEND 3
WAIT drac-tui: appbar, libbar
SEND \x1b[B
SEND r
WAIT Remove group drac-tui
SEND y
WAIT still required by
WAIT appbaz
SEND x
SEND q
EOS
pkg_case f "$ROOT/f.script"
check "§F driver exit 0" test "$(cat "$ROOT/f.rc")" -eq 0
check_grep "§F quit marker printed" "$ROOT/f.out" "PKG-QUIT-OK"
check "§F blocked remove removed nothing (appbar still installed)" sh -c "\"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'appbar 1.0.0 x86_64'"
check "§F blocked remove removed nothing (libbar still installed)" sh -c "\"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'libbar 1.0.0 x86_64'"

# ---- §G failed install shows the library error ----
echo "--- §G failed install ---" >>"$OUT"
script g <<'EOS'
WAIT dracpkg tui
SEND /
SEND needs-ghost
SEND \r
WAIT needs-ghost 1.0.0
SEND i
WAIT no package named "ghost"
SEND x
SEND q
EOS
pkg_case g "$ROOT/g.script"
check "§G driver exit 0" test "$(cat "$ROOT/g.rc")" -eq 0
check_grep "§G quit marker printed" "$ROOT/g.out" "PKG-QUIT-OK"
check "§G needs-ghost is NOT installed (CLI list)" sh -c "! \"$BIN\" list --root \"$PKGROOT\" --state-dir \"$STATE\" | grep -q 'needs-ghost'"

# ---- §H refusals + --help ----
echo "--- §H refusals ---" >>"$OUT"
TERM=xterm-256color "$BIN" tui --root "$PKGROOT" --repo "file://$REPO" --pubkey "$PUB" --state-dir "$STATE" < /dev/null >"$ROOT/h.out" 2>"$ROOT/h.err"
HRC=$?
check "§H non-tty exit 1" test "$HRC" -eq 1
check_grep "§H not-a-tty message" "$ROOT/h.err" "not ttys"
# Regression for the M5 sysroot-smoke failure: with a MISSING pubkey
# the key load used to fire first and shadow the refusal. The tty
# refusal must win even when the key file does not exist.
TERM=xterm-256color "$BIN" tui --root "$PKGROOT" --repo "file://$REPO" --pubkey "$ROOT/no-such-key.pub" --state-dir "$STATE" < /dev/null >"$ROOT/h-missing-key.out" 2>"$ROOT/h-missing-key.err"
check "§H non-tty with missing pubkey exit 1" test "$?" -eq 1
check_grep "§H non-tty with missing pubkey message" "$ROOT/h-missing-key.err" "not ttys"
check "§H non-tty with missing pubkey is not the key error" sh -c "! grep -q 'cannot read' \"$ROOT/h-missing-key.err\""
"$BIN" tui --help >"$ROOT/h2.out" 2>"$ROOT/h2.err"
check "§H --help exit 0" test "$?" -eq 0
check_grep "§H --help usage" "$ROOT/h2.out" "usage: dracpkg tui"
"$BIN" tui --version >"$ROOT/h2b.out" 2>"$ROOT/h2b.err"
check "§H --version exit 0" test "$?" -eq 0
check_grep "§H --version prints version" "$ROOT/h2b.out" "dracpkg tui 0.1.0"
script h-term <<'EOS'
WAIT does not know terminal type
EOS
TERM=dumb python3 "$DRIVER" 80 24 "$ROOT/h-term.script" -- "$BIN" tui --root "$PKGROOT" --repo "file://$REPO" --pubkey "$PUB" --state-dir "$STATE" >"$ROOT/h3.out" 2>"$ROOT/h3.err"
check "§H unknown TERM exit 1" test "$?" -eq 1
check_grep "§H unknown TERM message" "$ROOT/h3.out" "does not know terminal type"
script h-small <<'EOS'
WAIT terminal too small
EOS
TERM=xterm-256color python3 "$DRIVER" 20 5 "$ROOT/h-small.script" -- "$BIN" tui --root "$PKGROOT" --repo "file://$REPO" --pubkey "$PUB" --state-dir "$STATE" >"$ROOT/h4.out" 2>"$ROOT/h4.err"
check "§H too-small exit 1" test "$?" -eq 1
check_grep "§H too-small message" "$ROOT/h4.out" "terminal too small"
# Non-root refusal: the install root is root-owned, the state dir
# is the user's cached one — the probe must refuse before any
# solving, naming the CLI command to run instead. This case only
# runs as a non-root user: as root (this dev VM) the probe
# legitimately succeeds everywhere, so there is nothing to refuse
# — the VPS verify runs as ubuntu and exercises it for real.
if [ "$(id -u)" -ne 0 ]; then
RO_ROOT=/tmp/dracpkg-m5-ro-root
sudo -n rm -rf "$RO_ROOT" 2>/dev/null
sudo -n mkdir -p "$RO_ROOT" && sudo -n chown root:root "$RO_ROOT" \
  || { echo "M5-E2E: cannot create root-owned dir (sudo -n)"; exit 1; }
# The TUI runs with --root $RO_ROOT but --state-dir $STATE, so the
# cached index loads and the refusal is exercised at install time.
pkg_case_ro() {
    local tag="$1" script="$2"; shift 2
    env TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- "$BIN" tui --root "$RO_ROOT" --repo "file://$REPO" --pubkey "$PUB" --state-dir "$STATE" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script h-ro <<'EOS'
WAIT dracpkg tui
SEND /
SEND baz
SEND \r
WAIT baz 1.0.0
SEND \x1b[B
SEND i
WAIT needs root
WAIT dracpkg install baz
SEND x
SEND q
EOS
pkg_case_ro h-ro "$ROOT/h-ro.script"
check "§H non-root driver exit 0" test "$(cat "$ROOT/h-ro.rc")" -eq 0
check_grep "§H non-root quit marker printed" "$ROOT/h-ro.out" "PKG-QUIT-OK"
check "§H non-root install placed nothing under the root-owned dir" test -z "$(ls -A "$RO_ROOT" 2>/dev/null)"
sudo -n rm -rf "$RO_ROOT"
else
  log "SKIP: §H non-root refusal (running as root — the VPS verify runs as ubuntu)"
fi

echo "M5-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
