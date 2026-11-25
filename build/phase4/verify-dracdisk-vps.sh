#!/usr/bin/env bash
# Phase 4 M2 — dracdisk VPS verification (run on the VPS, ~/dracos).
#
# 1. cargo build + test + fmt for the dracdisk crate (VPS toolchain).
# 2. Independent cross-check: a GPT image and an MBR image are built
#    with Python (struct + binascii.crc32 — no shared code with the
#    Rust parsers) and parsed by dracdisk, fdisk and sgdisk; all three
#    tools must agree on start/end sectors, names and type codes.
# 3. Read-only smoke: dracdisk list / info sda / mounts / filesystems
#    against the live VPS /sys and /proc (nothing is written anywhere).
#
# Log: build/phase4/dracdisk-vps-verify.log   Exit 0 = all checks pass.
set -u
export PATH="$HOME/.cargo/bin:$PATH"  # non-login ssh has no cargo on PATH
cd ~/dracos || exit 1
LOG=build/phase4/dracdisk-vps-verify.log
mkdir -p build/phase4
exec > >(tee "$LOG") 2>&1
echo "== dracdisk VPS verify $(date -u '+%Y-%m-%d %H:%M UTC') =="
PASS=0; FAIL=0; FAILED_CASES=()
ok()   { PASS=$((PASS+1)); echo "PASS $1"; }
bad()  { FAIL=$((FAIL+1)); FAILED_CASES+=("$1"); echo "FAIL $1"; }
check(){ if [ "$1" -eq 0 ]; then ok "$2"; else bad "$2"; fi; }

# --- 1. Build + test on the VPS toolchain ---
cargo build --release -p dracdisk 2>&1 | tail -3
check "${PIPESTATUS[0]}" "cargo build -p dracdisk"
cargo test --release -p dracdisk 2>&1 | tail -5
check "${PIPESTATUS[0]}" "cargo test -p dracdisk"
cargo fmt --check -p dracdisk >/dev/null 2>&1
check "$?" "cargo fmt --check -p dracdisk"
BIN=target/release/dracdisk
[ -x "$BIN" ] && ok "release binary present" || bad "release binary present"

# --- 2. Crafted images (Python, independent of the Rust code) ---
IMGDIR=$(mktemp -d /tmp/dracdisk-verify.XXXXXX)
trap 'rm -rf "$IMGDIR"' EXIT
python3 - "$IMGDIR" <<'PYEOF'
import binascii, struct, sys
d = sys.argv[1]

def guid_bytes(s):
    # GPT mixed-endian: first three fields little-endian, rest as written.
    a, b, c, e, f = s.split("-")
    return (struct.pack("<IHH", int(a, 16), int(b, 16), int(c, 16))
            + bytes.fromhex(e) + bytes.fromhex(f))

def crc32(b):
    return binascii.crc32(b) & 0xFFFFFFFF

# --- GPT image: 2048 sectors, rootfs 34-1023, home 1024-2014 ---
total = 2048
img = bytearray(total * 512)
img[446] = 0x00
img[450] = 0xEE  # protective MBR
img[454:458] = struct.pack("<I", 1)
img[458:462] = struct.pack("<I", total - 1)
img[510:512] = b"\x55\xaa"
entries = bytearray(128 * 128)
def put_entry(idx, type_guid, name, first, last):
    off = idx * 128
    entries[off:off+16] = guid_bytes(type_guid)
    entries[off+16:off+32] = guid_bytes("11111111-2222-3333-4444-555555555555")
    entries[off+32:off+40] = struct.pack("<Q", first)
    entries[off+40:off+48] = struct.pack("<Q", last)
    for i, ch in enumerate(name.encode("utf-16-le")):
        entries[off+56+i] = ch
put_entry(0, "0FC63DAF-8483-4772-8E79-3D69D8477DE4", "rootfs", 34, 1023)
put_entry(1, "933AC7E1-2EB4-4F13-B844-0E14E2AEF915", "home", 1024, 2014)
ecrc = crc32(bytes(entries))
img[1024:1024+len(entries)] = entries
hdr = bytearray(512)
hdr[0:8] = b"EFI PART"
hdr[8:12] = struct.pack("<I", 0x00010000)
hdr[12:16] = struct.pack("<I", 92)
hdr[24:32] = struct.pack("<Q", 1)
hdr[32:40] = struct.pack("<Q", total - 1)
hdr[40:48] = struct.pack("<Q", 34)
hdr[48:56] = struct.pack("<Q", total - 34)
hdr[56:72] = guid_bytes("A0B1C2D3-E4F5-4678-89AB-CDEF01234567")
hdr[72:80] = struct.pack("<Q", 2)
hdr[80:84] = struct.pack("<I", 128)
hdr[84:88] = struct.pack("<I", 128)
hdr[88:92] = struct.pack("<I", ecrc)
hdr[16:20] = struct.pack("<I", crc32(bytes(hdr[:92])))
img[512:1024] = hdr
open(d + "/gpt.img", "wb").write(img)

# --- MBR image: 32 MiB, p1 bootable 0x83 2048-22527, p2 0x82 22528-30719 ---
total = 65536
img = bytearray(total * 512)
def put_mbr(idx, boot, typ, first, sectors):
    off = 446 + idx * 16
    img[off] = boot
    img[off+4] = typ
    img[off+8:off+12] = struct.pack("<I", first)
    img[off+12:off+16] = struct.pack("<I", sectors)
put_mbr(0, 0x80, 0x83, 2048, 20480)
put_mbr(1, 0x00, 0x82, 22528, 8192)
img[510:512] = b"\x55\xaa"
open(d + "/mbr.img", "wb").write(img)
print("images written:", d)
PYEOF
check "$?" "python builds gpt.img + mbr.img"

# --- GPT: dracdisk vs fdisk vs sgdisk ---
"$BIN" partitions "$IMGDIR/gpt.img" > "$IMGDIR/dracdisk-gpt.txt" 2>&1
check "$?" "dracdisk partitions gpt.img"
grep -q "A0B1C2D3-E4F5-4678-89AB-CDEF01234567" "$IMGDIR/dracdisk-gpt.txt" \
  && ok "dracdisk: disk GUID" || bad "dracdisk: disk GUID"
grep -q "rootfs" "$IMGDIR/dracdisk-gpt.txt" \
  && grep -q "34" "$IMGDIR/dracdisk-gpt.txt" \
  && grep -q "1023" "$IMGDIR/dracdisk-gpt.txt" \
  && ok "dracdisk: rootfs 34-1023" || bad "dracdisk: rootfs 34-1023"
grep -q "home" "$IMGDIR/dracdisk-gpt.txt" \
  && grep -q "1024" "$IMGDIR/dracdisk-gpt.txt" \
  && grep -q "2014" "$IMGDIR/dracdisk-gpt.txt" \
  && ok "dracdisk: home 1024-2014" || bad "dracdisk: home 1024-2014"
grep -qi "0FC63DAF-8483-4772-8E79-3D69D8477DE4" "$IMGDIR/dracdisk-gpt.txt" \
  && ok "dracdisk: rootfs type GUID" || bad "dracdisk: rootfs type GUID"
grep -qi "933AC7E1-2EB4-4F13-B844-0E14E2AEF915" "$IMGDIR/dracdisk-gpt.txt" \
  && ok "dracdisk: home type GUID" || bad "dracdisk: home type GUID"

fdisk -l "$IMGDIR/gpt.img" > "$IMGDIR/fdisk-gpt.txt" 2>&1
check "$?" "fdisk -l gpt.img"
# fdisk prints GPT *type* names ("Linux filesystem", "Linux home"), never
# partition names — so it can only cross-check sectors here; names are
# sgdisk's job below ("home" used to pass spuriously via "Linux home").
grep -qE "(^|[^0-9])34([^0-9]|$)" "$IMGDIR/fdisk-gpt.txt" \
  && grep -qE "(^|[^0-9])1023([^0-9]|$)" "$IMGDIR/fdisk-gpt.txt" \
  && ok "fdisk: rootfs 34-1023" || bad "fdisk: rootfs 34-1023"
grep -qE "(^|[^0-9])1024([^0-9]|$)" "$IMGDIR/fdisk-gpt.txt" \
  && grep -qE "(^|[^0-9])2014([^0-9]|$)" "$IMGDIR/fdisk-gpt.txt" \
  && ok "fdisk: home 1024-2014" || bad "fdisk: home 1024-2014"

sgdisk -p "$IMGDIR/gpt.img" > "$IMGDIR/sgdisk-gpt.txt" 2>&1
check "$?" "sgdisk -p gpt.img"
grep -q "8300" "$IMGDIR/sgdisk-gpt.txt" \
  && grep -q "rootfs" "$IMGDIR/sgdisk-gpt.txt" \
  && ok "sgdisk: rootfs code 8300" || bad "sgdisk: rootfs code 8300"
grep -q "8302" "$IMGDIR/sgdisk-gpt.txt" \
  && grep -q "home" "$IMGDIR/sgdisk-gpt.txt" \
  && ok "sgdisk: home code 8302" || bad "sgdisk: home code 8302"
# All three tools must agree on the same start/end sectors for both partitions.
for tool in dracdisk-gpt fdisk-gpt sgdisk-gpt; do
  grep -qE "(^|[^0-9])34([^0-9]|$)" "$IMGDIR/$tool.txt" \
    && grep -qE "(^|[^0-9])1023([^0-9]|$)" "$IMGDIR/$tool.txt" \
    && grep -qE "(^|[^0-9])1024([^0-9]|$)" "$IMGDIR/$tool.txt" \
    && grep -qE "(^|[^0-9])2014([^0-9]|$)" "$IMGDIR/$tool.txt" \
    && ok "$tool: all four boundaries" || bad "$tool: all four boundaries"
done

# --- MBR: dracdisk vs fdisk ---
"$BIN" partitions "$IMGDIR/mbr.img" > "$IMGDIR/dracdisk-mbr.txt" 2>&1
check "$?" "dracdisk partitions mbr.img"
grep -qE "(^|[^0-9])2048([^0-9]|$)" "$IMGDIR/dracdisk-mbr.txt" \
  && grep -qE "(^|[^0-9])22527([^0-9]|$)" "$IMGDIR/dracdisk-mbr.txt" \
  && grep -qE "(^|[^0-9])22528([^0-9]|$)" "$IMGDIR/dracdisk-mbr.txt" \
  && grep -qE "(^|[^0-9])30719([^0-9]|$)" "$IMGDIR/dracdisk-mbr.txt" \
  && ok "dracdisk: MBR boundaries" || bad "dracdisk: MBR boundaries"
grep -q "\*" "$IMGDIR/dracdisk-mbr.txt" \
  && ok "dracdisk: p1 bootable flag" || bad "dracdisk: p1 bootable flag"
fdisk -l "$IMGDIR/mbr.img" > "$IMGDIR/fdisk-mbr.txt" 2>&1
check "$?" "fdisk -l mbr.img"
grep -qE "(^|[^0-9])2048([^0-9]|$)" "$IMGDIR/fdisk-mbr.txt" \
  && grep -qE "(^|[^0-9])22527([^0-9]|$)" "$IMGDIR/fdisk-mbr.txt" \
  && grep -qE "(^|[^0-9])22528([^0-9]|$)" "$IMGDIR/fdisk-mbr.txt" \
  && grep -qE "(^|[^0-9])30719([^0-9]|$)" "$IMGDIR/fdisk-mbr.txt" \
  && ok "fdisk: MBR boundaries" || bad "fdisk: MBR boundaries"
grep -q "83" "$IMGDIR/fdisk-mbr.txt" && grep -q "82" "$IMGDIR/fdisk-mbr.txt" \
  && ok "fdisk: MBR types 83/82" || bad "fdisk: MBR types 83/82"

# --- 3. Read-only smoke on the live host ---
"$BIN" list > "$IMGDIR/list.txt" 2>&1
check "$?" "dracdisk list (live /sys)"
grep -q "sda" "$IMGDIR/list.txt" && ok "list shows sda" || bad "list shows sda"
"$BIN" info sda > "$IMGDIR/info.txt" 2>&1
check "$?" "dracdisk info sda"
"$BIN" mounts > "$IMGDIR/mounts.txt" 2>&1
check "$?" "dracdisk mounts"
grep -q " / " "$IMGDIR/mounts.txt" && ok "mounts shows /" || bad "mounts shows /"
"$BIN" filesystems > "$IMGDIR/filesystems.txt" 2>&1
check "$?" "dracdisk filesystems"
grep -q "ext4" "$IMGDIR/filesystems.txt" && ok "filesystems shows ext4" || bad "filesystems shows ext4"

echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" -gt 0 ] && { echo "FAILED: ${FAILED_CASES[*]}"; exit 1; }
echo "ALL PASS"
