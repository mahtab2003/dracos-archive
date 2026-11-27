#!/bin/bash
# Phase 8 M6 e2e — `dracnet tui` under a pty on the VPS host.
# Usage: m6-dracnet-e2e.sh <path-to-dracnet>
# Fixture profiles live in /tmp/dracnet-m6-profiles (wiped first);
# DRACNET_PROFILE_DIR + DRACNET_RESOLV_CONF point the TUI at them,
# so no host file is read or written.
# §A basics (views, help, resize, quit marker)
# §B profiles view (fixture profiles + broken profile + detail)
# §C non-root refusals (link up, profile apply) — non-root only
# §D offline confirm + non-root refusal — non-root only
# §E firewall on/off as root (sudo -n + nft present) — else SKIP
# §F profile apply failure shows the library error (sudo -n) — else SKIP
# §G refusals + --help (non-tty, unknown TERM, too small)
# Per-check output lives under a mktemp ROOT (never fixed /tmp
# paths — the Phase 7 M7 gate lesson). Fixture trees are fixed
# /tmp/dracnet-m6-* paths, wiped first (the M6 pattern).
# Exits non-zero when any check fails.
#
# NOTE on the Working dialog: a local job finishes in well under
# the driver's 0.5 s post-SEND drain, so a WAIT for the
# "applying …" frame would race the result frame — the e2e WAITs
# for the result text only. The Working dialog + progress bar
# render on every job (same dialog()/progress_bar() the M1 tests
# cover); a slow job would show them for longer.
#
# NOTE on the privileged sections: link up/down and offline on
# are NEVER exercised as root here — they would disturb the live
# host network (the SSH session runs over it). The root sections
# only do the firewall toggle (default-deny allows SSH, and the
# trap removes the table afterwards) and a profile apply that
# fails before touching anything (loopback teardown refusal).
# The non-root refusals are the real gate for the dangerous ops.
set -u
BIN=${1:?usage: m6-dracnet-e2e.sh <dracnet>}
DRIVER=$(dirname "$0")/m6-pty-driver.py
ROOT=$(mktemp -d /tmp/dracnet-m6-e2e.XXXXXX)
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
check_empty() { # check_empty <desc> <file>
    local desc="$1" file="$2"
    if [ -s "$file" ]; then
        FAIL=$((FAIL+1)); log "FAIL: $desc (non-empty $file)"; cat "$file" >>"$OUT"
    else
        PASS=$((PASS+1)); log "PASS: $desc"
    fi
}
# net_case <tag> <script-file> [extra-env...] — runs the TUI under the driver.
net_case() {
    local tag="$1" script="$2"; shift 2
    env TERM=xterm-256color DRACNET_PROFILE_DIR="$PROFILES" DRACNET_RESOLV_CONF="$ROOT/resolv.conf" python3 "$DRIVER" 80 24 "$script" -- "$BIN" tui \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
# net_case_root <tag> <script-file> — the same, via sudo -n (root sections only).
# The env vars are passed through `env` on the sudo command line:
# sudo strips them from the caller's environment (env_reset), so
# setting them for python3 alone would leave the TUI with the
# real /etc/dracnet + /etc/resolv.conf.
net_case_root() {
    local tag="$1" script="$2"; shift 2
    env TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- sudo -n env DRACNET_PROFILE_DIR="$PROFILES" DRACNET_RESOLV_CONF="$ROOT/resolv.conf" "$BIN" tui \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script() { # script <tag> — reads the steps from stdin into $ROOT/<tag>.script
    cat >"$ROOT/$1.script"
}

echo "M6-NET-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$BIN" ] || { echo "dracnet binary missing: $BIN"; exit 1; }
chmod +x "$DRIVER"

# ---- fixtures ----
PROFILES=/tmp/dracnet-m6-profiles
rm -rf "$PROFILES"
mkdir -p "$PROFILES"
cat > "$PROFILES/home.conf" <<'EOF'
interface = eth0
mode = dhcp
EOF
cat > "$PROFILES/office.conf" <<'EOF'
interface = eth0
mode = static
address = 192.168.1.10/24
gateway = 192.168.1.1
dns = 8.8.8.8, 1.1.1.1
EOF
cat > "$PROFILES/lo-off.conf" <<'EOF'
interface = lo
mode = off
EOF
# A broken profile: no '=' on the line, so load_dir reports a parse error.
printf 'this line has no equals\n' > "$PROFILES/broken.conf"
printf 'nameserver 8.8.8.8\nnameserver 1.1.1.1\n' > "$ROOT/resolv.conf"
# Privileged sections leave the host firewall clean even on failure.
cleanup_wall() { sudo -n nft delete table inet dracwall >/dev/null 2>&1 || true; }
trap cleanup_wall EXIT

# ---- §A basics ----
echo "--- §A basics ---" >>"$OUT"
script a <<'EOS'
WAIT dracnet tui
WAIT lo
SEND 2
WAIT home
SEND 3
WAIT table inet dracwall
SEND 1
RESIZE 100,30
WAIT dracnet tui
SEND \x08
WAIT Help
SEND x
SEND q
EOS
net_case a "$ROOT/a.script"
check "§A driver exit 0" test "$(cat "$ROOT/a.rc")" -eq 0
check_empty "§A driver stderr empty (termios restored)" "$ROOT/a.err"
check_grep "§A quit marker printed" "$ROOT/a.out" "NET-QUIT-OK"
# NOTE: no transcript grep for the ruleset — the driver's WAIT for
# "table inet dracwall" already proved it on screen, and the diff
# renderer fragments on-screen text across writes, so grepping the
# raw transcript for it is the M4 lesson's failure mode.

# ---- §B profiles ----
echo "--- §B profiles ---" >>"$OUT"
script b <<'EOS'
WAIT dracnet tui
SEND 2
WAIT parse error
SEND \x1b[B
WAIT home
WAIT interface: eth0
SEND \x1b[B
SEND \x1b[B
WAIT office
WAIT 192.168.1.10/24
SEND q
EOS
net_case b "$ROOT/b.script"
check "§B driver exit 0" test "$(cat "$ROOT/b.rc")" -eq 0
check_grep "§B quit marker printed" "$ROOT/b.out" "NET-QUIT-OK"
check_grep "§B broken profile row shows the parse error" "$ROOT/b.out" "parse error"
check_grep "§B office detail shows the static address" "$ROOT/b.out" "192.168.1.10/24"

# ---- §C + §D non-root refusals ----
if [ "$(id -u)" -ne 0 ]; then
echo "--- §C non-root refusals ---" >>"$OUT"
script c <<'EOS'
WAIT dracnet tui
WAIT 127.0.0.1/8
SEND u
WAIT needs root
WAIT dracnet link set lo up
SEND x
SEND q
EOS
net_case c "$ROOT/c.script"
check "§C driver exit 0" test "$(cat "$ROOT/c.rc")" -eq 0
check_grep "§C quit marker printed" "$ROOT/c.out" "NET-QUIT-OK"
check_grep "§C link-up refusal names the CLI command" "$ROOT/c.out" "dracnet link set lo up"
script c2 <<'EOS'
WAIT dracnet tui
SEND 2
WAIT home
SEND \x1b[B
SEND p
WAIT needs root
WAIT dracnet profile apply home
SEND x
SEND q
EOS
net_case c2 "$ROOT/c2.script"
check "§C2 driver exit 0" test "$(cat "$ROOT/c2.rc")" -eq 0
check_grep "§C2 quit marker printed" "$ROOT/c2.out" "NET-QUIT-OK"
check_grep "§C2 profile-apply refusal names the CLI command" "$ROOT/c2.out" "dracnet profile apply home"
echo "--- §D offline confirm + refusal ---" >>"$OUT"
script d <<'EOS'
WAIT dracnet tui
SEND o
WAIT Go offline
SEND y
WAIT needs root
WAIT dracnet offline on
SEND x
SEND q
EOS
net_case d "$ROOT/d.script"
check "§D driver exit 0" test "$(cat "$ROOT/d.rc")" -eq 0
check_grep "§D quit marker printed" "$ROOT/d.out" "NET-QUIT-OK"
check_grep "§D offline refusal names the CLI command" "$ROOT/d.out" "dracnet offline on"
else
  log "SKIP: §C/§D non-root refusals (running as root — the VPS verify runs as ubuntu)"
fi

# ---- §E + §F privileged sections (root only) ----
# Guard is a real capability probe, not `command -v nft`: a nested
# VM can have the binary while the kernel refuses netlink (this dev
# VM: `nft check` fails EPERM). The VPS host runs nft fine.
if sudo -n nft list tables >/dev/null 2>&1; then
# Known starting state: the table must be absent, or `f` would
# offer to turn the firewall OFF instead of applying it.
sudo -n nft delete table inet dracwall >/dev/null 2>&1 || true
echo "--- §E firewall on/off as root ---" >>"$OUT"
script e <<'EOS'
WAIT dracnet tui
SEND 3
WAIT table inet dracwall
SEND f
WAIT firewall applied
SEND x
SEND f
WAIT Turn firewall off
SEND y
WAIT firewall removed
SEND x
SEND q
EOS
net_case_root e "$ROOT/e.script"
check "§E driver exit 0" test "$(cat "$ROOT/e.rc")" -eq 0
check_grep "§E quit marker printed" "$ROOT/e.out" "NET-QUIT-OK"
# The driver's WAITs for "firewall applied" / "firewall removed"
# are the checks (raw-transcript greps for diff-rendered result
# text are the M4 failure mode).
check "§E firewall table is gone afterwards (nft list)" sh -c "! sudo -n nft list table inet dracwall >/dev/null 2>&1"
echo "--- §F profile apply failure shows the library error ---" >>"$OUT"
script f <<'EOS'
WAIT dracnet tui
SEND 2
WAIT home
SEND \x1b[B
SEND \x1b[B
WAIT lo-off
SEND p
WAIT refusing to tear down the loopback interface
SEND x
SEND q
EOS
net_case_root f "$ROOT/f.script"
check "§F driver exit 0" test "$(cat "$ROOT/f.rc")" -eq 0
check_grep "§F quit marker printed" "$ROOT/f.out" "NET-QUIT-OK"
# The driver's WAIT for the loopback refusal is the check (see §E note).
else
  log "SKIP: §E/§F privileged sections (nft unusable here — the VPS verify runs as ubuntu with nft)"
fi

# ---- §G refusals + --help ----
echo "--- §G refusals ---" >>"$OUT"
TERM=xterm-256color DRACNET_PROFILE_DIR="$PROFILES" DRACNET_RESOLV_CONF="$ROOT/resolv.conf" "$BIN" tui < /dev/null >"$ROOT/g.out" 2>"$ROOT/g.err"
GRC=$?
check "§G non-tty exit 1" test "$GRC" -eq 1
check_grep "§G not-a-tty message" "$ROOT/g.err" "not ttys"
"$BIN" tui --help >"$ROOT/g2.out" 2>"$ROOT/g2.err"
check "§G --help exit 0" test "$?" -eq 0
check_grep "§G --help usage" "$ROOT/g2.out" "usage: dracnet tui"
"$BIN" tui --version >"$ROOT/g2b.out" 2>"$ROOT/g2b.err"
check "§G --version exit 0" test "$?" -eq 0
check_grep "§G --version prints version" "$ROOT/g2b.out" "dracnet tui 0.1.0"
script g-term <<'EOS'
WAIT does not know terminal type
EOS
TERM=dumb DRACNET_PROFILE_DIR="$PROFILES" DRACNET_RESOLV_CONF="$ROOT/resolv.conf" python3 "$DRIVER" 80 24 "$ROOT/g-term.script" -- "$BIN" tui >"$ROOT/g3.out" 2>"$ROOT/g3.err"
check "§G unknown TERM exit 1" test "$?" -eq 1
check_grep "§G unknown TERM message" "$ROOT/g3.out" "does not know terminal type"
script g-small <<'EOS'
WAIT terminal too small
EOS
TERM=xterm-256color DRACNET_PROFILE_DIR="$PROFILES" DRACNET_RESOLV_CONF="$ROOT/resolv.conf" python3 "$DRIVER" 20 5 "$ROOT/g-small.script" -- "$BIN" tui >"$ROOT/g4.out" 2>"$ROOT/g4.err"
check "§G too-small exit 1" test "$?" -eq 1
check_grep "§G too-small message" "$ROOT/g4.out" "terminal too small"

echo "M6-NET-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
