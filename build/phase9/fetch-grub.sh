#!/bin/bash
# dracOS Phase 9 M4 — fetch + verify GRUB 2.14 source.
#
# Pin (latest stable, verified by web search this run):
#   GRUB 2.14, released 14 January 2026 (announce: Daniel Kiper,
#   grub-devel, "GRUB 2.14 released"; manual "version 2.14,
#   8 January 2026"). Highlights relevant to dracOS: Argon2 KDF
#   for LUKS2 (GRUB 2.12 could not unlock argon2 LUKS2 volumes —
#   ours use argon2id), TPM 2.0 key protector, EROFS, zstd.
#   Tarball: https://ftp.gnu.org/gnu/grub/grub-2.14.tar.xz
#   Signature: https://ftp.gnu.org/gnu/grub/grub-2.14.tar.xz.sig
#   Release signed with fingerprint:
#     BE5C 2320 9ACD DACE B20D  B0A2 8C81 89F1 988C 2166
#
# Verification model follows Phase 4 (fetch-cryptsetup.sh):
# two independent mirrors must serve byte-identical files, plus
# the GPG signature verified against the release key when the
# keyserver is reachable (a keyserver failure is recorded, not
# hidden, and the two-mirror check still guards the download).
#
# Usage (runs on the VPS in ~/dracos/build/phase9):
#   fetch-grub.sh
set -uo pipefail
cd ~/dracos/build/phase9
LOG=$PWD/m4-fetch.log

GRUB_VER=2.14
GRUB_FP="BE5C23209ACDDACEB20DB0A28C8189F1988C2166"

# fetch_two_mirrors $name $file $url1 $url2 — same method as
# Phase 1 M2 / Phase 4 M3.
fetch_two_mirrors() {
  local name="$1" file="$2" url1="$3" url2="$4"
  mkdir -p sources
  cd sources
  if [ ! -f "$file" ]; then
    curl -fL --max-time 600 -o "$file" "$url1" || { echo "$name download failed (mirror 1)"; exit 1; }
  fi
  local h1; h1=$(sha256sum "$file" | awk '{print $1}')
  curl -fL --max-time 600 -o "$file.mirror2" "$url2" || { echo "$name download failed (mirror 2)"; exit 1; }
  local h2; h2=$(sha256sum "$file.mirror2" | awk '{print $1}')
  rm -f "$file.mirror2"
  [ "$h1" = "$h2" ] || { echo "$name CHECKSUM MISMATCH between mirrors: $h1 vs $h2"; exit 1; }
  echo "$name SHA256 OK (both mirrors): $h1"
  cd ..
}

{
  echo "=== M4 fetch: $(date -u '+%Y-%m-%d %H:%M UTC') ==="

  fetch_two_mirrors "grub-$GRUB_VER" "grub-${GRUB_VER}.tar.xz" \
    "https://ftp.gnu.org/gnu/grub/grub-${GRUB_VER}.tar.xz" \
    "https://mirrors.kernel.org/gnu/grub/grub-${GRUB_VER}.tar.xz"

  # Release signature (single source — ftp.gnu.org only — so it
  # is a corroborating check, not the integrity anchor).
  cd sources
  curl -fL --max-time 120 -o "grub-${GRUB_VER}.tar.xz.sig" \
    "https://ftp.gnu.org/gnu/grub/grub-${GRUB_VER}.tar.xz.sig" \
    || { echo "GRUB signature download failed"; exit 1; }
  cd ..

  # GPG verification against the release key. The keyserver may
  # be unreachable from the VPS; that is recorded and the run
  # continues on the two-mirror check.
  if gpg --keyserver hkps://keys.openpgp.org --recv-keys "$GRUB_FP" 2>&1 | tail -2; then
    if gpg --verify "sources/grub-${GRUB_VER}.tar.xz.sig" "sources/grub-${GRUB_VER}.tar.xz" 2>&1; then
      echo "GRUB GPG signature OK (key $GRUB_FP)"
    else
      echo "GRUB GPG signature FAILED"
      exit 1
    fi
  else
    echo "GRUB GPG WARNING: keyserver unreachable — signature NOT verified; relying on two-mirror byte-identical check"
  fi

  echo "FETCH DONE: grub-${GRUB_VER}.tar.xz verified"
  ls -l sources/ | grep -E "grub-${GRUB_VER}"
} 2>&1 | tee "$LOG"
