#!/bin/bash
# Phase 8 M6 e2e — `dracdisk tui` under a pty on the VPS host.
# Usage: m6-dracdisk-e2e.sh <path-to-dracdisk>
# Fabricated sysfs/proc/dev trees live in /tmp/dracdisk-m6-* (wiped
# first); the TUI is pointed at them with --sys-root/--proc-root/
# --dev-root, so no host disk state is read or changed.
# §A basics (views, help, resize, quit marker)
# §B mount prompt + non-root refusal — non-root only
# §C format gates (wrong name refused, right name → non-root refusal) — non-root only
# NOTE: devices sort by name (loop0, vda, zram0), so the Devices rows
# are loop0 / vda / vda1 / vda2 / zram0 — TWO Downs from the top land
# on vda1. One Down lands on vda (a whole device: `m` only flashes
# "select a partition"), which is exactly how verify run 1 failed.
# §D unmount confirm + non-root refusal — non-root only
# §E refusals + --help (non-tty, unknown TERM, too small)
# Per-check output lives under a mktemp ROOT (never fixed /tmp
# paths — the Phase 7 M7 gate lesson). Fixture trees are fixed
# /tmp/dracdisk-m6-* paths, wiped first (the M6 pattern).
# Exits non-zero when any check fails.
#
# NOTE on the Working dialog: a local job finishes in well under
# the driver's 0.5 s post-SEND drain, so a WAIT for the
# "mounting …" frame would race the result frame — the e2e WAITs
# for the result text only. The Working dialog + progress bar
# render on every job (same dialog()/progress_bar() the M1 tests
# cover); a slow job would show them for longer.
set -u
BIN=${1:?usage: m6-dracdisk-e2e.sh <dracdisk>}
DRIVER=$(dirname "$0")/m6-pty-driver.py
ROOT=$(mktemp -d /tmp/dracdisk-m6-e2e.XXXXXX)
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
# disk_case <tag> <script-file> — runs the TUI under the driver.
disk_case() {
    local tag="$1" script="$2"; shift 2
    env TERM=xterm-256color python3 "$DRIVER" 80 24 "$script" -- "$BIN" tui --sys-root "$SYS" --proc-root "$PROC" --dev-root "$DEV" \
        >"$ROOT/$tag.out" 2>"$ROOT/$tag.err"
    echo "$?" >"$ROOT/$tag.rc"
}
script() { # script <tag> — reads the steps from stdin into $ROOT/<tag>.script
    cat >"$ROOT/$1.script"
}

echo "M6-DISK-E2E-START $(date -u +%FT%TZ)" | tee "$OUT"
[ -x "$BIN" ] || { echo "dracdisk binary missing: $BIN"; exit 1; }
chmod +x "$DRIVER"

# ---- fabricated trees ----
SYS=/tmp/dracdisk-m6-sys
PROC=/tmp/dracdisk-m6-proc
DEV=/tmp/dracdisk-m6-dev
rm -rf "$SYS" "$PROC" "$DEV"
mkdir -p "$SYS/block/vda/vda1" "$SYS/block/vda/vda2" "$SYS/block/vda/queue" "$SYS/block/vda/device" "$SYS/block/loop0" "$SYS/block/zram0" "$PROC" "$DEV"
printf '20971520\n' > "$SYS/block/vda/size"
printf '253:0\n' > "$SYS/block/vda/dev"
printf '0\n' > "$SYS/block/vda/queue/rotational"
printf '0\n' > "$SYS/block/vda/removable"
printf 'QEMU HARDDISK\n' > "$SYS/block/vda/device/model"
touch "$SYS/block/vda/vda1/partition"
printf '2048\n' > "$SYS/block/vda/vda1/start"
printf '1048576\n' > "$SYS/block/vda/vda1/size"
printf '253:1\n' > "$SYS/block/vda/vda1/dev"
touch "$SYS/block/vda/vda2/partition"
printf '1050624\n' > "$SYS/block/vda/vda2/start"
printf '19922944\n' > "$SYS/block/vda/vda2/size"
printf '253:2\n' > "$SYS/block/vda/vda2/dev"
printf '2048\n' > "$SYS/block/loop0/size"
printf '7:0\n' > "$SYS/block/loop0/dev"
printf '268435456\n' > "$SYS/block/zram0/disksize"
printf 'lz4\n' > "$SYS/block/zram0/comp_algorithm"
printf '4096\n' > "$SYS/block/zram0/mem_used_total"
printf '8192\n' > "$SYS/block/zram0/orig_data_size"
printf '2048\n' > "$SYS/block/zram0/compr_data_size"
printf '/dev/vda1 / ext4 rw,relatime,usrquota 0 0\n/dev/vda2 /data xfs rw,relatime 0 0\n' > "$PROC/mounts"
printf 'Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n/dev/zram0\t\t\t\tpartition\t262140\t0\t-2\n' > "$PROC/swaps"

# ---- §A basics ----
echo "--- §A basics ---" >>"$OUT"
script a <<'EOS'
WAIT dracdisk tui
WAIT vda
WAIT vda1
SEND 2
WAIT /data
SEND 3
WAIT no btrfs mounts
SEND 4
WAIT 268435456
WAIT user quotas off
SEND 1
RESIZE 100,30
WAIT dracdisk tui
SEND \x08
WAIT Help
SEND x
SEND q
EOS
disk_case a "$ROOT/a.script"
check "§A driver exit 0" test "$(cat "$ROOT/a.rc")" -eq 0
check_empty "§A driver stderr empty (termios restored)" "$ROOT/a.err"
check_grep "§A quit marker printed" "$ROOT/a.out" "DISK-QUIT-OK"
# NOTE: no transcript greps for the zram/quota text — the driver's
# WAITs for "268435456" / "user quotas off" already proved them on
# screen, and the diff renderer fragments on-screen text across
# writes (the M4 lesson).

# ---- §B/§C/§D non-root refusals ----
if [ "$(id -u)" -ne 0 ]; then
echo "--- §B mount prompt + refusal ---" >>"$OUT"
script b <<'EOS'
WAIT dracdisk tui
SEND \x1b[B
SEND \x1b[B
WAIT mounted on / (ext4)
SEND m
WAIT Mountpoint for /dev/vda1
SEND \r
WAIT needs root
WAIT dracdisk mount /dev/vda1 /mnt/vda1
SEND x
SEND q
EOS
disk_case b "$ROOT/b.script"
check "§B driver exit 0" test "$(cat "$ROOT/b.rc")" -eq 0
check_grep "§B quit marker printed" "$ROOT/b.out" "DISK-QUIT-OK"
# NOTE: no transcript grep for the mount-refusal text — the driver's
# WAIT for "dracdisk mount /dev/vda1 /mnt/vda1" already proved it on
# the reconstructed screen (and the driver exits non-zero on a WAIT
# timeout, so "driver exit 0" above is the assertion). The diff
# renderer fragments result-overlay text across writes, so a raw
# grep is timing-dependent (the M4 lesson; verify run 2 failed
# exactly this way while the WAIT had passed).
echo "--- §C format gates ---" >>"$OUT"
script c <<'EOS'
WAIT dracdisk tui
SEND \x1b[B
SEND \x1b[B
SEND f
WAIT Filesystem type for /dev/vda1
SEND \r
WAIT Type the device name
SEND vda2
SEND \r
WAIT does not match
WAIT format refused
SEND x
SEND f
SEND \r
WAIT Type the device name
SEND vda1
SEND \r
WAIT needs root
WAIT dracdisk mkfs ext4 /dev/vda1 --force
SEND x
SEND q
EOS
disk_case c "$ROOT/c.script"
check "§C driver exit 0" test "$(cat "$ROOT/c.rc")" -eq 0
check_grep "§C quit marker printed" "$ROOT/c.out" "DISK-QUIT-OK"
# NOTE: no transcript greps for the format-gate texts — the driver's
# WAITs for "does not match" and "dracdisk mkfs ext4 /dev/vda1
# --force" already proved them on the reconstructed screen (same
# M4-lesson reason as §B; verify run 2 failed both greps while the
# WAITs had passed).
echo "--- §D unmount confirm + refusal ---" >>"$OUT"
script d <<'EOS'
WAIT dracdisk tui
SEND 2
WAIT /data
SEND u
WAIT Unmount /
SEND y
WAIT needs root
WAIT dracdisk umount /
SEND x
SEND q
EOS
disk_case d "$ROOT/d.script"
check "§D driver exit 0" test "$(cat "$ROOT/d.rc")" -eq 0
check_grep "§D quit marker printed" "$ROOT/d.out" "DISK-QUIT-OK"
# NOTE: no transcript grep for the unmount-refusal text — the
# driver's WAIT for "dracdisk umount /" already proved it on the
# reconstructed screen (same M4-lesson reason as §B; §D's grep only
# passed in run 2 by write-coalescing luck).
else
  log "SKIP: §B/§C/§D non-root refusals (running as root — the VPS verify runs as ubuntu)"
fi

# ---- §E refusals + --help ----
echo "--- §E refusals ---" >>"$OUT"
TERM=xterm-256color "$BIN" tui --sys-root "$SYS" --proc-root "$PROC" --dev-root "$DEV" < /dev/null >"$ROOT/e.out" 2>"$ROOT/e.err"
ERC=$?
check "§E non-tty exit 1" test "$ERC" -eq 1
check_grep "§E not-a-tty message" "$ROOT/e.err" "not ttys"
"$BIN" tui --help >"$ROOT/e2.out" 2>"$ROOT/e2.err"
check "§E --help exit 0" test "$?" -eq 0
check_grep "§E --help usage" "$ROOT/e2.out" "usage: dracdisk tui"
"$BIN" tui --version >"$ROOT/e2b.out" 2>"$ROOT/e2b.err"
check "§E --version exit 0" test "$?" -eq 0
check_grep "§E --version prints version" "$ROOT/e2b.out" "dracdisk tui"
script e-term <<'EOS'
WAIT does not know terminal type
EOS
TERM=dumb python3 "$DRIVER" 80 24 "$ROOT/e-term.script" -- "$BIN" tui --sys-root "$SYS" --proc-root "$PROC" --dev-root "$DEV" >"$ROOT/e3.out" 2>"$ROOT/e3.err"
check "§E unknown TERM exit 1" test "$?" -eq 1
check_grep "§E unknown TERM message" "$ROOT/e3.out" "does not know terminal type"
script e-small <<'EOS'
WAIT terminal too small
EOS
TERM=xterm-256color python3 "$DRIVER" 20 5 "$ROOT/e-small.script" -- "$BIN" tui --sys-root "$SYS" --proc-root "$PROC" --dev-root "$DEV" >"$ROOT/e4.out" 2>"$ROOT/e4.err"
check "§E too-small exit 1" test "$?" -eq 1
check_grep "§E too-small message" "$ROOT/e4.out" "terminal too small"

echo "M6-DISK-E2E-END $(date -u +%FT%TZ) PASS=$PASS FAIL=$FAIL" | tee -a "$OUT"
[ "$FAIL" -eq 0 ]
