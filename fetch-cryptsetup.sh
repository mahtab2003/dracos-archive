#!/bin/bash
# dracOS Phase 4 M4a — fetch + verify cryptsetup and its dependencies.
#
# Pins (latest stable 2026-11-25, verified by web search + live HEAD
# probes from the VPS this run):
#   cryptsetup   2.8.9   (2026-11-23, security bug-fix release —
#                        announce: "All users of cryptsetup must
#                        upgrade to this version". 2.8.7+ no longer
#                        depends on the AF_ALG kernel interface
#                        (CVE-2026-31431); our kernel is 6.18.65,
#                        which still has AF_ALG, so 2.8.9 works
#                        either way.)
#   LVM2         2.03.44 (2026-10-28; only libdevmapper is needed —
#                        cryptsetup links -ldevmapper. BLFS MD5
#                        4b27f144f039801df6b4b74c08bd09d2.)
#   libgcrypt    1.12.4  (2026-09-11 LTS; supersedes 1.12.3, which had
#                        a compiler-dependent build failure. SHA256
#                        d77f68f48879510e79a2f65977ccc68981781ea0923e5bdffac2a193ea3d660e
#                        per ptxdist; announce SHA-1
#                        2907251e1dc68001fcdbeb0b73c2233fdd2dd786.)
#   libgpg-error 1.61    (2026-05-07, current on gnupg.org download
#                        page; libgcrypt's only dependency.)
#   json-c       0.19    (release 2026-07-08; tag
#                        json-c-0.19-20260627, commit
#                        25602128ed580416222601b4da5a50cdb1bc2a58 —
#                        verified via git ls-remote this run. SHA256
#                        37ad0249902e301bd9052bf712e511fcc6acff4ecaad4b5900aad9ce564e26de
#                        (matches the GitHub release asset size
#                        462,232 bytes, verified via the API this
#                        run). The release tarball is
#                        autotools-generated, so the codeload tarball
#                        is NOT byte-identical; the build step diffs
#                        the extracted tree against a clone of the
#                        tag, as step_libinih/step_liburcu did in M3.)
#   argon2       20190702 (still the latest release; tag 20190702,
#                        commit 62358ba2123abd17fccf2a108a301d4b52c01a7c
#                        — verified via git ls-remote this run.
#                        SHA256
#                        daf972a89577f8772602bf2eb38b6a3dd3d922bf5724d45e7f9589b5e830442c.
#                        Same tag-diff verification at build time.)
#   popt         1.19    (2023 — still the latest release. NOTE: the
#                        canonical URL is
#                        ftp.rpm.org/popt/releases/popt-1.x/ (NOT
#                        popt-1.19/), and ftp.rpm.org's HTTPS cert
#                        does not match the hostname (verified
#                        2026-11-25), so the primary fetch is plain
#                        HTTP and integrity rests on the byte-identical
#                        MacPorts-mirror check. SECURITY: upstream
#                        1.19 is vulnerable to CVE-2026-18739
#                        (off-by-one in poptStuffArgs, local code
#                        execution via deep alias nesting); the fix is
#                        upstream commit
#                        14c42b415ba0c11640f7d4ee80920452d0287058
#                        (one line in src/popt.c) — the build step
#                        MUST apply it before building, and record the
#                        patched behaviour in the M4 report.)
#
# Verification model follows Phase 4 M3 (build-storage-tools.sh):
# two independent mirrors must serve byte-identical files, plus a
# published hash where one exists. json-c/argon2 are single-download
# (no second tarball mirror carries the identical file) with the
# tag-diff check deferred to their build steps.
#
# Usage (runs on the VPS in ~/dracos/build/phase4):
#   fetch-cryptsetup.sh        fetch+verify all 7 tarballs
set -uo pipefail
cd ~/dracos/build/phase4
LOG=$PWD/m4-fetch.log

CRYPTSETUP_VER=2.8.9
LVM2_VER=2.03.44
LVM2_MD5=4b27f144f039801df6b4b74c08bd09d2
GCRYPT_VER=1.12.4
GCRYPT_SHA256=d77f68f48879510e79a2f65977ccc68981781ea0923e5bdffac2a193ea3d660e
GCRYPT_SHA1=2907251e1dc68001fcdbeb0b73c2233fdd2dd786
GPGERROR_VER=1.61
JSONC_VER=0.19
JSONC_SHA256=37ad0249902e301bd9052bf712e511fcc6acff4ecaad4b5900aad9ce564e26de
JSONC_TAG=json-c-0.19-20260627
JSONC_TAG_COMMIT=25602128ed580416222601b4da5a50cdb1bc2a58
ARGON2_VER=20190702
ARGON2_SHA256=daf972a89577f8772602bf2eb38b6a3dd3d922bf5724d45e7f9589b5e830442c
ARGON2_TAG_COMMIT=62358ba2123abd17fccf2a108a301d4b52c01a7c
POPT_VER=1.19

# fetch_two_mirrors $name $file $url1 $url2 — download from mirror 1,
# re-download from mirror 2, require byte-identical SHA256 (same method
# as Phase 1 M2 / Phase 4 M3).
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

# fetch_single $name $file $url [$pin] — one download, no second mirror
# exists carrying the identical file; prints the SHA256 for the record
# and, when a pin is given, requires it to match; leaves the tag-diff
# check to the build step.
fetch_single() {
  local name="$1" file="$2" url="$3" pin="${4:-}"
  mkdir -p sources
  cd sources
  if [ ! -f "$file" ]; then
    curl -fL --max-time 600 -o "$file" "$url" || { echo "$name download failed"; exit 1; }
  fi
  local h; h=$(sha256sum "$file" | awk '{print $1}')
  if [ -n "$pin" ]; then
    [ "$h" = "$pin" ] || { echo "$name SHA256 MISMATCH vs pin: $h"; exit 1; }
    echo "$name SHA256 OK (pinned): $h"
  else
    echo "$name SHA256 (single source, tag-diff at build): $h"
  fi
  cd ..
}

{
  echo "=== M4a fetch: $(date -u '+%Y-%m-%d %H:%M UTC') ==="

  fetch_two_mirrors "cryptsetup-$CRYPTSETUP_VER" "cryptsetup-${CRYPTSETUP_VER}.tar.xz" \
    "https://cdn.kernel.org/pub/linux/utils/cryptsetup/v2.8/cryptsetup-${CRYPTSETUP_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/utils/cryptsetup/v2.8/cryptsetup-${CRYPTSETUP_VER}.tar.xz"

  fetch_two_mirrors "LVM2-$LVM2_VER" "LVM2.2.03.44.tgz" \
    "https://sourceware.org/ftp/lvm2/LVM2.2.03.44.tgz" \
    "https://mirrors.kernel.org/sourceware/lvm2/LVM2.2.03.44.tgz"
  # Published-hash check (BLFS): the two-mirror check guards against a
  # bad download, this guards against both mirrors serving the same
  # wrong file.
  lvm_md5=$(md5sum "sources/LVM2.2.03.44.tgz" | awk '{print $1}')
  [ "$lvm_md5" = "$LVM2_MD5" ] || { echo "LVM2 MD5 MISMATCH vs BLFS: $lvm_md5"; exit 1; }
  echo "LVM2 MD5 OK vs BLFS published hash"

  fetch_two_mirrors "libgcrypt-$GCRYPT_VER" "libgcrypt-${GCRYPT_VER}.tar.bz2" \
    "https://gnupg.org/ftp/gcrypt/libgcrypt/libgcrypt-${GCRYPT_VER}.tar.bz2" \
    "https://mirror.csclub.uwaterloo.ca/MacPorts/mpdistfiles/libgcrypt/libgcrypt-${GCRYPT_VER}.tar.bz2"
  gc_h=$(sha256sum "sources/libgcrypt-${GCRYPT_VER}.tar.bz2" | awk '{print $1}')
  [ "$gc_h" = "$GCRYPT_SHA256" ] || { echo "libgcrypt SHA256 MISMATCH vs ptxdist pin: $gc_h"; exit 1; }
  echo "libgcrypt SHA256 OK vs ptxdist pin"
  gc_s1=$(sha1sum "sources/libgcrypt-${GCRYPT_VER}.tar.bz2" | awk '{print $1}')
  [ "$gc_s1" = "$GCRYPT_SHA1" ] || { echo "libgcrypt SHA-1 MISMATCH vs announce: $gc_s1"; exit 1; }
  echo "libgcrypt SHA-1 OK vs release announce"

  fetch_two_mirrors "libgpg-error-$GPGERROR_VER" "libgpg-error-${GPGERROR_VER}.tar.bz2" \
    "https://gnupg.org/ftp/gcrypt/libgpg-error/libgpg-error-${GPGERROR_VER}.tar.bz2" \
    "https://mirror.csclub.uwaterloo.ca/MacPorts/mpdistfiles/libgpg-error/libgpg-error-${GPGERROR_VER}.tar.bz2"

  fetch_two_mirrors "popt-$POPT_VER" "popt-${POPT_VER}.tar.gz" \
    "http://ftp.rpm.org/popt/releases/popt-1.x/popt-${POPT_VER}.tar.gz" \
    "https://mirror.csclub.uwaterloo.ca/MacPorts/mpdistfiles/popt/popt-${POPT_VER}.tar.gz"

  fetch_single "json-c-$JSONC_VER" "json-c-${JSONC_VER}.tar.gz" \
    "https://github.com/json-c/json-c/releases/download/${JSONC_TAG}/json-c-${JSONC_VER}.tar.gz" \
    "$JSONC_SHA256"
  # Tag-commit check: the release tag must resolve to the pinned commit.
  jc_remote=$(git ls-remote https://github.com/json-c/json-c.git "refs/tags/${JSONC_TAG}" | awk '{print $1}')
  [ "$jc_remote" = "$JSONC_TAG_COMMIT" ] || { echo "json-c tag commit MISMATCH: $jc_remote vs $JSONC_TAG_COMMIT"; exit 1; }
  echo "json-c tag $JSONC_TAG resolves to pinned commit $JSONC_TAG_COMMIT"

  fetch_single "argon2-$ARGON2_VER" "argon2-${ARGON2_VER}.tar.gz" \
    "https://github.com/P-H-C/phc-winner-argon2/archive/${ARGON2_VER}/argon2-${ARGON2_VER}.tar.gz" \
    "$ARGON2_SHA256"
  ar_remote=$(git ls-remote https://github.com/P-H-C/phc-winner-argon2.git "refs/tags/${ARGON2_VER}" | awk '{print $1}')
  [ "$ar_remote" = "$ARGON2_TAG_COMMIT" ] || { echo "argon2 tag commit MISMATCH: $ar_remote vs $ARGON2_TAG_COMMIT"; exit 1; }
  echo "argon2 tag $ARGON2_VER resolves to pinned commit $ARGON2_TAG_COMMIT"

  echo "FETCH DONE: all 7 tarballs verified"
  ls -l sources/ | grep -E "cryptsetup|LVM2|libgcrypt|libgpg-error|json-c|argon2|popt"
} 2>&1 | tee "$LOG"
