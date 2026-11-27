#!/bin/bash
# Phase 7 M4 e2e: drackey keychain.
# Usage: build/phase7/m4-drackey-e2e.sh [path-to-drackey]
#
# Runs as the invoking user (NOT root), except the --login flows
# which run under sudo -n (they must run as root to chown the
# session key file to the fixture user). Never touches the live
# /etc or the live /run: the passwd database, homes and /run/user
# all live under a mktemp root, seen via DRACKEY_ROOT. The CLI runs
# under setsid (no controlling terminal) so password prompts fall
# back to stdin — deterministic without a pty driver.
#
# Exit 0 only when every check passes.
set -u
KEY="$(readlink -f "${1:-./target/debug/drackey}")"
ROOT="$(mktemp -d /tmp/drac-m4-e2e.XXXXXX)"
OUT="$ROOT/e2e.out"
ERR="$ROOT/e2e.err"
export OUT ERR
PASS=0; FAIL=0
log() { echo "m4-e2e: $*"; }
check() { # check <desc> <cmd...>
    local desc="$1"; shift
    if "$@" >$OUT 2>$ERR; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        local rc=$?
        FAIL=$((FAIL+1)); log "FAIL: $desc (rc=$rc, see $OUT $ERR)"
        cat $OUT $ERR | sed 's/^/    /'
    fi
}
check_out() { # check_out <desc> <file> <grep-pattern>
    local desc="$1" file="$2" pat="$3"
    if grep -q -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (missing '$pat' in $file)"
        sed 's/^/    /' "$file" 2>/dev/null
    fi
}
check_no_out() { # check_no_out <desc> <file> <grep-pattern>
    local desc="$1" file="$2" pat="$3"
    if ! grep -q -- "$pat" "$file" 2>/dev/null; then
        PASS=$((PASS+1)); log "PASS: $desc"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (unexpected '$pat' in $file)"
    fi
}
# check_rc <desc> <expected-rc> <cmd...> — the command must exit
# with exactly the expected code; stdout+stderr go to /tmp files.
check_rc() {
    local desc="$1" want="$2"; shift 2
    "$@" >$OUT 2>$ERR
    local rc=$?
    if [ "$rc" = "$want" ]; then
        PASS=$((PASS+1)); log "PASS: $desc (rc=$rc)"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (rc=$rc, want $want)"
        cat $OUT $ERR | sed 's/^/    /'
    fi
}
# check_file_sudo <desc> <path> <mode-octal> <uid-or-empty> — like
# check_file but stats as root: the session-key dir is 0700 owned by
# the fixture user, so the invoking user cannot stat through it (an
# unprivileged stat fails even when the file is exactly right).
check_file_sudo() {
    local desc="$1" path="$2" mode="$3" uid="$4"
    local got_mode got_uid
    got_mode="$(sudo -n stat -c %a "$path" 2>/dev/null)"
    got_uid="$(sudo -n stat -c %u "$path" 2>/dev/null)"
    if [ "$got_mode" = "$mode" ] && { [ -z "$uid" ] || [ "$got_uid" = "$uid" ]; }; then
        PASS=$((PASS+1)); log "PASS: $desc (mode=$got_mode uid=$got_uid)"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (mode=$got_mode want $mode, uid=$got_uid want ${uid:-any})"
    fi
}
# check_file <desc> <path> <mode-octal> <uid-or-empty>
check_file() {
    local desc="$1" path="$2" mode="$3" uid="$4"
    local got_mode got_uid
    got_mode="$(stat -c %a "$path" 2>/dev/null)"
    got_uid="$(stat -c %u "$path" 2>/dev/null)"
    if [ "$got_mode" = "$mode" ] && { [ -z "$uid" ] || [ "$got_uid" = "$uid" ]; }; then
        PASS=$((PASS+1)); log "PASS: $desc (mode=$got_mode uid=$got_uid)"
    else
        FAIL=$((FAIL+1)); log "FAIL: $desc (mode=$got_mode want $mode, uid=$got_uid want ${uid:-any})"
    fi
}

export DRACKEY_ROOT="$ROOT" DRACKEY_UID=60001
VAULT="$ROOT/home/drac/.drackey/vault"
KEYFILE="$ROOT/run/user/60001/drackey.key"
PW="correct horse battery staple"
NEWPW="a brand new vault password"

trap 'sudo -n rm -rf "$ROOT" 2>/dev/null; rm -rf "$ROOT" 2>/dev/null' EXIT
mkdir -p "$ROOT/etc" "$ROOT/home/drac"
cat > "$ROOT/etc/passwd" <<EOF
root:x:0:0:root:/root:/bin/sh
drac:x:60001:60001:drac:$ROOT/home/drac:/bin/sh
EOF
cat > "$ROOT/etc/group" <<EOF
root:x:0:
drac:x:60001:
EOF

# The CLI under setsid --wait: no controlling terminal, so /dev/tty
# is unavailable and passwords come from stdin (one line per prompt).
# --wait is REQUIRED, not cosmetic: under sudo (which puts the child
# in its own process group) a bare setsid forks when it is a group
# leader and the parent exits 0 at once — the shell then measures a
# phantom rc=0 and races the real process, which is still deriving
# the key. Verified on the VPS: `sudo setsid sleep 5` under screen
# returned in 19 ms with rc=0, while `setsid --wait` took the full
# 5 s. (M3/M2 never hit this: they never combine sudo + setsid.)
# run_key feeds stdin from the given file (or /dev/null).
run_key() { # run_key <stdin-file> <args...>
    local in="$1"; shift
    setsid --wait "$KEY" "$@" < "$in"
}
run_key_sudo() { # run_key_sudo <stdin-file> <args...>
    local in="$1"; shift
    sudo -n env DRACKEY_ROOT="$ROOT" DRACKEY_UID=60001 setsid --wait "$KEY" "$@" < "$in"
}
feed() { # feed <file> <lines...>: write lines to a temp stdin file
    local f="$1"; shift
    : > "$f"
    for line in "$@"; do printf '%s\n' "$line" >> "$f"; done
}
IN="$ROOT/e2e.in"; : > "$IN"

# --- prerequisites -------------------------------------------------------
check "setsid exists" command -v setsid
check_rc "sudo env passthrough" 0 sudo -n env DRACKEY_ROOT="$ROOT" printenv DRACKEY_ROOT
check_rc "drackey --help" 0 setsid "$KEY" --help
check_rc "drackey --version" 0 setsid "$KEY" --version
check_rc "drackey bogus command is usage error" 2 setsid "$KEY" frobnicate

# --- before init: no vault ------------------------------------------------
feed "$IN" "$PW"
check_rc "get before init fails" 1 run_key "$IN" get wifi-home
check_rc "list before init fails" 1 run_key /dev/null list
check_rc "set before init fails" 1 run_key "$IN" set wifi-home
# unlock --login with no vault is a silent no-op (exit 0, no key file).
feed "$IN" "anything"
check_rc "unlock --login with no vault exits 0" 0 run_key_sudo "$IN" unlock --login drac
check "no key file after no-vault unlock" test ! -e "$KEYFILE"

# --- init ------------------------------------------------------------------
feed "$IN" "$PW" "different password"
check_rc "init with mismatched passwords fails" 1 run_key "$IN" init
check "no vault after failed init" test ! -e "$VAULT"
feed "$IN" "short" "short"
check_rc "init with short password fails" 1 run_key "$IN" init
feed "$IN" "$PW" "$PW"
check_rc "init succeeds" 0 run_key "$IN" init
check_file "vault mode 0600" "$VAULT" 600 ""
check_file "vault dir mode 0700" "$ROOT/home/drac/.drackey" 700 ""
check "vault magic DRACKEY1" test "$(head -c 8 "$VAULT")" = "DRACKEY1"
# Empty store: 4-byte count + 16-byte tag, plus 40 bytes header+nonce.
check "vault size is 60 for an empty store" test "$(stat -c %s "$VAULT")" = "60"
feed "$IN" "$PW" "$PW"
check_rc "init twice fails" 1 run_key "$IN" init

# --- entries via the password path ----------------------------------------
feed "$IN" "$PW" "home-wifi-psk"
check_rc "set wifi-home" 0 run_key "$IN" set wifi-home
feed "$IN" "$PW" "tok_123"
check_rc "set api-token" 0 run_key "$IN" set api-token
feed "$IN" "$PW"
run_key "$IN" list > $OUT 2>$ERR
check_out "list first line is api-token" $OUT "^api-token$"
check_out "list second line is wifi-home" $OUT "^wifi-home$"
feed "$IN" "$PW"
run_key "$IN" get wifi-home > $OUT 2>$ERR
check_out "get wifi-home exact value" $OUT "^home-wifi-psk$"
feed "$IN" "$PW"
check_rc "get missing entry fails" 1 run_key "$IN" get nope
feed "$IN" "wrong password"
check_rc "get with wrong password fails" 1 run_key "$IN" get wifi-home
check_no_out "wrong password prints no value" $OUT "home-wifi-psk"
# Overwrite an entry.
feed "$IN" "$PW" "new-wifi-psk"
check_rc "set wifi-home again (overwrite)" 0 run_key "$IN" set wifi-home
feed "$IN" "$PW"
run_key "$IN" get wifi-home > $OUT 2>$ERR
check_out "get returns the overwritten value" $OUT "^new-wifi-psk$"
# Delete.
feed "$IN" "$PW"
check_rc "delete api-token" 0 run_key "$IN" delete api-token
feed "$IN" "$PW"
run_key "$IN" list > $OUT 2>$ERR
check_no_out "list no longer shows api-token" $OUT "api-token"
check_out "list still shows wifi-home" $OUT "^wifi-home$"
feed "$IN" "$PW"
check_rc "delete missing entry fails" 1 run_key "$IN" delete api-token

# --- tamper: every byte class is authenticated -----------------------------
cp "$VAULT" "$VAULT.bak"
tamper_get_fails() { # tamper_get_fails <desc> <offset>
    local desc="$1" off="$2"
    # Flip bit 0 of the target byte — a fixed-value write (the old
    # `printf '\xFF'`) is a NO-OP 1 time in 256 when the byte already
    # holds that value, and the check then passes vacuously. That is
    # exactly what gate run 4 hit on the nonce byte (offset 30):
    # rc=0 with the value printed, while the library unit test proves
    # an XOR-1 tamper at the same offset fails authentication.
    python3 - "$VAULT" "$off" <<'PYEOF'
import sys
path, off = sys.argv[1], int(sys.argv[2])
data = bytearray(open(path, "rb").read())
data[off] ^= 1
open(path, "wb").write(data)
PYEOF
    feed "$IN" "$PW"
    check_rc "$desc" 1 run_key "$IN" get wifi-home
    cp "$VAULT.bak" "$VAULT"
}
tamper_get_fails "tampered salt refused" 10
tamper_get_fails "tampered iterations refused" 27
tamper_get_fails "tampered nonce refused" 30
tamper_get_fails "tampered ciphertext refused" 50
tamper_get_fails "tampered tag refused" $(($(stat -c %s "$VAULT") - 1))
printf 'X' | dd of="$VAULT" bs=1 seek=0 conv=notrunc 2>/dev/null
feed "$IN" "$PW"
check_rc "bad magic refused" 1 run_key "$IN" get wifi-home
cp "$VAULT.bak" "$VAULT"
head -c 20 "$VAULT" > $ROOT/e2e.trunc; cp $ROOT/e2e.trunc "$VAULT"
feed "$IN" "$PW"
check_rc "truncated vault refused" 1 run_key "$IN" get wifi-home
cp "$VAULT.bak" "$VAULT"
feed "$IN" "$PW"
check_rc "vault restored after tamper checks" 0 run_key "$IN" get wifi-home

# --- login flow: --login writes the session key ---------------------------
feed "$IN" "$PW"
check_rc "unlock --login succeeds" 0 run_key_sudo "$IN" unlock --login drac
check_file_sudo "session key file mode 0600 owner 60001" "$KEYFILE" 600 60001
check_file_sudo "session key dir mode 0700 owner 60001" "$ROOT/run/user/60001" 700 60001
check "session key is 32 bytes" test "$(sudo -n stat -c %s "$KEYFILE" 2>/dev/null)" = "32"
# With a valid session key, commands must NOT prompt: stdin is
# /dev/null, so any password prompt would read EOF and fail.
run_key_sudo /dev/null get wifi-home > $OUT 2>$ERR
check_out "get via session key returns the value" $OUT "^new-wifi-psk$"
check_rc "list via session key (no prompt)" 0 run_key_sudo /dev/null list
# A failed --login must not clobber the good session key.
feed "$IN" "wrong password"
check_rc "unlock --login with wrong password fails" 1 run_key_sudo "$IN" unlock --login drac
check_rc "session key still works after failed unlock" 0 run_key_sudo /dev/null get wifi-home
# Lock removes the key; afterwards /dev/null stdin must fail.
check_rc "lock --login succeeds" 0 run_key_sudo /dev/null lock --login drac
check "key file gone after lock" test ! -e "$KEYFILE"
check_rc "get with no session key and no password fails" 1 run_key_sudo /dev/null get wifi-home
check_rc "lock --login twice succeeds (missing file is fine)" 0 run_key_sudo /dev/null lock --login drac

# --- change-password -------------------------------------------------------
feed "$IN" "$PW" "$NEWPW" "$NEWPW"
check_rc "change-password succeeds" 0 run_key "$IN" change-password
feed "$IN" "$PW"
check_rc "old password fails after change-password" 1 run_key "$IN" get wifi-home
feed "$IN" "$NEWPW"
run_key "$IN" get wifi-home > $OUT 2>$ERR
check_out "get with new password returns the value" $OUT "^new-wifi-psk$"
feed "$IN" "$NEWPW" "$NEWPW" "different"
check_rc "change-password with mismatched new fails" 1 run_key "$IN" change-password
feed "$IN" "$NEWPW"
check_rc "password unchanged after failed change-password" 0 run_key "$IN" get wifi-home
# The session key is refreshed by change-password: unlock, change
# again under the session key, and the new key still works.
feed "$IN" "$NEWPW"
check_rc "unlock --login with new password" 0 run_key_sudo "$IN" unlock --login drac
feed "$IN" "$PW" "$PW"
# run_key_sudo, not run_key: change-password authenticates via the
# session key (obtain_key tries the key file first), and the key file
# is 0600 owned by the fixture uid 60001 — the invoking user (1001)
# cannot read it, so run_key falls back to the password prompt, reads
# the first fed line as the CURRENT password, and fails. Every other
# session-key check already uses run_key_sudo for the same reason.
check_rc "change-password back to the first password" 0 run_key_sudo "$IN" change-password
# write_vault chowns the vault dir + file to the fixture uid (60001)
# when run as root, by design — so hand ownership back to the
# invoking user before the non-sudo interop steps read the vault
# directly (same pattern as the M2 e2e after its sudo step).
sudo -n chown -R "$(id -u):$(id -g)" "$ROOT/home/drac/.drackey"
check_rc "session key refreshed after change-password" 0 run_key_sudo /dev/null get wifi-home
check_rc "lock --login at the end" 0 run_key_sudo /dev/null lock --login drac

# --- two-way interop: Python decrypts our vault, we decrypt Python's ------
cat > "$ROOT/interop.py" <<'PYEOF'
import hashlib, sys
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
vault = open(sys.argv[1], "rb").read()
password = sys.argv[2].encode()
assert vault[:8] == b"DRACKEY1", "bad magic"
salt, iters = vault[8:24], int.from_bytes(vault[24:28], "little")
nonce = vault[28:40]
key = hashlib.pbkdf2_hmac("sha256", password, salt, iters, 32)
aad = vault[:40]
plain = ChaCha20Poly1305(key).decrypt(nonce, vault[40:], aad)
# Parse the entry store: count u32 LE, then name/value pairs.
import struct
n, off = struct.unpack_from("<I", plain, 0)[0], 4
entries = {}
for _ in range(n):
    nl, = struct.unpack_from("<I", plain, off); off += 4
    name = plain[off:off+nl].decode(); off += nl
    vl, = struct.unpack_from("<I", plain, off); off += 4
    entries[name] = plain[off:off+vl].decode(); off += vl
assert off == len(plain), "trailing bytes in entry store"
print(entries)
assert entries == {"wifi-home": "new-wifi-psk"}, entries
# Now build a vault the Rust side must decrypt: one entry, known
# salt/nonce, same format.
salt2 = bytes(range(16))
nonce2 = bytes(range(12))
key2 = hashlib.pbkdf2_hmac("sha256", password, salt2, 100000, 32)
store = struct.pack("<I", 1)
store += struct.pack("<I", 8) + b"py-entry"
store += struct.pack("<I", 9) + b"py-value!"
header = b"DRACKEY1" + salt2 + (100000).to_bytes(4, "little")
ct = ChaCha20Poly1305(key2).encrypt(nonce2, store, header + nonce2)
open(sys.argv[3], "wb").write(header + nonce2 + ct)
print("interop-vault-written")
PYEOF
check "python decrypts the Rust vault (independent implementation)" python3 "$ROOT/interop.py" "$VAULT" "$PW" "$ROOT/py-vault.drac"
cp "$VAULT" "$VAULT.bak2"
cp "$ROOT/py-vault.drac" "$VAULT"
feed "$IN" "$PW"
run_key "$IN" get py-entry > $OUT 2>$ERR
check_out "python vault entry value" $OUT "^py-value!$"
cp "$VAULT.bak2" "$VAULT"
feed "$IN" "$PW"
check_rc "original vault restored after interop" 0 run_key "$IN" get wifi-home

# --- dracpam wiring ---------------------------------------------------------
check "default dracpam.conf ships the pam_drackey session line" grep -q "login.*session.*optional.*pam_drackey.so" crates/dracpam/dracpam.conf

log "M4-E2E: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
