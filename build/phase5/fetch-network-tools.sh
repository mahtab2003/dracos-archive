#!/bin/bash
# dracOS Phase 5 M3a — fetch + verify networking tools and their deps.
#
# Pins (latest stable 2026-11-26, verified by web search this run):
#   iproute2        6.18.0     (matches kernel 6.18.65; kernel.org)
#   libmnl          1.0.5      (2022-04-05, still latest; netfilter.org)
#   libnftnl        1.3.2      (2026-08-31; netfilter.org)
#   nftables        1.1.7      (2026-09-01; requires libnftnl >= 1.3.2,
#                               libmnl >= 1.0.4; netfilter.org)
#   libnl           3.12.0     (latest stable, Arch Dec 2025; GitHub
#                               thom311/libnl, tag libnl3_12_0.
#                               Single-source: no second mirror carries
#                               the identical release tarball; the
#                               build step diffs the extracted tree
#                               against a clone of the tag, as
#                               json-c/argon2 did in Phase 4 M4a.)
#   wpa_supplicant  2.12       (2026-08-07; supersedes 2.11, which has
#                               a security issue fixed in 2.12 —
#                               pkgsrc 2026-11-02; w1.fi. Single-source:
#                               no distro mirror carries 2.12 yet
#                               (Debian/Ubuntu pool 404, verified
#                               2026-11-26); tag hostap_2_12 =
#                               02fe3bc60ece6db85c0157cff08c187228c1d028,
#                               tree diff at build time. w1.fi also
#                               publishes wpa_supplicant-2.12.tar.gz.asc.)
#   wireguard-tools 1.0.20260223 (2026-07-08; FreeBSD distinfo SHA256
#                               af459827b80bfd31b83b08077f4b5843acb7d18ad9a33a2ef532d3090f291fbf,
#                               SIZE 100472)
#   dropbear        2026.94    (2026-07-23, latest per pkgsrc 2026-08-24;
#                               supersedes 2025.89, which fixed
#                               CVE-2025-14282 priv-esc via unix socket
#                               forwarding, affecting 2024.84-2025.88)
#   mbedtls         3.6.8      (2026-11-16, latest 3.6 LTS; GitHub
#                               Mbed-TLS/mbedtls, tag mbedtls-3.6.8)
#   openvpn         2.7.8      (2026-10-07, current stable line; 2.6 is
#                               winding down — 2.6.23 note. mbedTLS
#                               3.6 backend; 2.7 dropped mbedtls 2.x)
#   libedit         20260512-3.1 (2026-05-12, latest; thrysoee.dk.
#                               REQUIRED by nftables: its configure
#                               hard-fails without libedit/readline/
#                               linenoise (found in M3b run 1). The
#                               upstream host serves a bot-check page
#                               to curl (verified from this VM and the
#                               VPS, even with a browser UA), so the
#                               tarball comes from the Debian orig
#                               (primary) + Ubuntu orig (second mirror),
#                               byte-identical, with the Debian .dsc
#                               published SHA256 as the pin.)
#   elfutils        0.196      (latest stable 2026-11-26, sourceware
#                               NEWS; provides libelf, REQUIRED by
#                               iproute2's BPF build — found in M3b
#                               run 2. Only lib/ + libelf/ are built;
#                               the full build pulls libdw + eu-*
#                               tools and 0.196's eu-stackprof wants
#                               C++20. Debian orig + sourceware agree
#                               byte-identical, Debian .dsc cross-check.)
#   libcap-ng       0.8.5      (upstream latest per people.redhat.com;
#                               0.9.6 exists in Ubuntu 2026-09 but the
#                               upstream release tarball for it is
#                               unverified — 0.8.5 is what Debian 13
#                               ships and satisfies openvpn >= 0.6.6.
#                               REQUIRED by openvpn configure — found
#                               in M3b run 2. NOTE: the RedHat release
#                               tarball (460 KB, ships generated
#                               configure) and the GitHub tag tarball /
#                               Debian orig (59 KB, source only, needs
#                               autoreconf) DIFFER — the tag tarball is
#                               used: Debian .dsc + GitHub v0.8.5
#                               archive + Debian orig all agree on
#                               e4be07fd.)
#
# Decisions recorded in docs/PHASE5-DESIGN.md (M3):
#   SSH = dropbear (lightweight; OpenSSH needs an OpenSSL build the
#   VPS disk budget — 3.6 GB free — cannot afford; dropbear bundles
#   its own crypto and is a full SSH server+client, not a stub).
#   OpenVPN = 2.7.8 + mbedTLS 3.6.8 (no OpenSSL anywhere in M3).
#   wpa_supplicant = internal TLS (CONFIG_TLS=internal; covers
#   WPA2-Personal + EAP-TLS/PEAP/TTLS; avoids the OpenSSL build).
#
# Verification model follows Phase 4 M3/M4a (fetch-cryptsetup.sh):
# two independent mirrors must serve byte-identical files, plus a
# published hash where one exists. GitHub-only tarballs get a
# git ls-remote tag-commit check.
# Mirror notes (verified live from the VPS 2026-11-26): the MacPorts
# mirror 404s for libmnl/libnftnl and Gentoo distfiles 404s for
# wpa_supplicant-2.12, so the second mirrors there are the Debian
# orig tarballs (byte-identical upstream files); Gentoo gitweb
# returns 503, so no Manifest cross-checks are used in this script.
#
# Usage (runs on the VPS in ~/dracos/build/phase5):
#   fetch-network-tools.sh        fetch+verify all 13 tarballs
set -uo pipefail
cd ~/dracos/build/phase5
LOG=$PWD/m3a-fetch.log

IPROUTE2_VER=6.18.0
LIBMNL_VER=1.0.5
LIBNFTNL_VER=1.3.2
NFTABLES_VER=1.1.7
LIBNL_VER=3.12.0
LIBNL_TAG=libnl3_12_0
WPA_VER=2.12
WPA_TAG=hostap_2_12
WPA_TAG_COMMIT=02fe3bc60ece6db85c0157cff08c187228c1d028
WGTOOLS_VER=1.0.20260223
WGTOOLS_SHA256=af459827b80bfd31b83b08077f4b5843acb7d18ad9a33a2ef532d3090f291fbf
WGTOOLS_SIZE=100472
DROPBEAR_VER=2026.94
MBEDTLS_VER=3.6.8
OPENVPN_VER=2.7.8
LIBEDIT_VER=20260512-3.1
ELFUTILS_VER=0.196
LIBCAPNG_VER=0.8.5

# Verified SHA256 pins (M3a fetch 2026-11-26 00:10 UTC, all verified —
# two mirrors agree, or published hash / tag check as noted above).
# A re-run of this script re-verifies every tarball against its pin.
PIN_IPROUTE2=6ba520e1975e4c50dc931eeae91ea37c198b8a173744885f8895b84325f9d456
PIN_LIBMNL=274b9b919ef3152bfb3da3a13c950dd60d6e2bcd54230ffeca298d03b40d0525
PIN_LIBNFTNL=c97abc3409f8fa396b4462b2bb7f147a3a47a4ddc97cfa0b2f18890c9cfde8b0
PIN_NFTABLES=a6fbf060d8d4fff001517a2b94f356bb4366bfbf0ba366366f9d27cc38caa58f
PIN_LIBNL=fc51ca7196f1a3f5fdf6ffd3864b50f4f9c02333be28be4eeca057e103c0dd18
PIN_WPA=08e23937e16d0155e55cab2b51f51fbe10d80a1aa91c4e15442645059b737ef6
PIN_WGTOOLS=af459827b80bfd31b83b08077f4b5843acb7d18ad9a33a2ef532d3090f291fbf
PIN_DROPBEAR=e098034a843699200c8c977a991fff73159735bf795d5f72ef672c41a6b1ae81
PIN_MBEDTLS=bc54b818e87f49c0b3281dd85d24adaede0e63b4e822e3fbd49c005a38b9595b
PIN_OPENVPN=c070d1d2440b5a6fca6c2c68645c98cd492116ac36ef4f0946177115532c8e36
PIN_LIBEDIT=432d5e7ea8b0116dd39f2eca7bc11d0eed77faa6b77ea526ace89907c23ea4a0
PIN_ELFUTILS=fd5cc6b77ad6773cac93cb3f415f9318ac3b3455eecf801f6b4a742c4f6c7209
PIN_LIBCAPNG=e4be07fdd234f10b866433f224d183626003c65634ed0552b02e654a380244c2

# fetch_two_mirrors $name $file $url1 $url2 — download from mirror 1,
# re-download from mirror 2, require byte-identical SHA256 (same method
# as Phase 1 M2 / Phase 4 M3/M4a).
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
# and, when a pin is given, requires it to match.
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
    echo "$name SHA256 (single source): $h"
  fi
  cd ..
}

{
  echo "=== M3a fetch: $(date -u '+%Y-%m-%d %H:%M UTC') ==="

  fetch_two_mirrors "iproute2-$IPROUTE2_VER" "iproute2-${IPROUTE2_VER}.tar.xz" \
    "https://mirrors.edge.kernel.org/pub/linux/utils/net/iproute2/iproute2-${IPROUTE2_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/utils/net/iproute2/iproute2-${IPROUTE2_VER}.tar.xz"

  fetch_two_mirrors "libmnl-$LIBMNL_VER" "libmnl-${LIBMNL_VER}.tar.bz2" \
    "https://www.netfilter.org/pub/libmnl/libmnl-${LIBMNL_VER}.tar.bz2" \
    "http://deb.debian.org/debian/pool/main/libm/libmnl/libmnl_${LIBMNL_VER}.orig.tar.bz2"

  fetch_two_mirrors "libnftnl-$LIBNFTNL_VER" "libnftnl-${LIBNFTNL_VER}.tar.xz" \
    "https://www.netfilter.org/pub/libnftnl/libnftnl-${LIBNFTNL_VER}.tar.xz" \
    "http://deb.debian.org/debian/pool/main/libn/libnftnl/libnftnl_${LIBNFTNL_VER}.orig.tar.xz"

  fetch_two_mirrors "nftables-$NFTABLES_VER" "nftables-${NFTABLES_VER}.tar.xz" \
    "https://www.netfilter.org/pub/nftables/nftables-${NFTABLES_VER}.tar.xz" \
    "http://archive.ubuntu.com/ubuntu/pool/main/n/nftables/nftables_${NFTABLES_VER}.orig.tar.xz"

  fetch_single "libnl-$LIBNL_VER" "libnl-${LIBNL_VER}.tar.gz" \
    "https://github.com/thom311/libnl/releases/download/${LIBNL_TAG}/libnl-${LIBNL_VER}.tar.gz"
  # Tag check: the release tag must exist on the upstream repo.
  ln_remote=$(git ls-remote https://github.com/thom311/libnl.git "refs/tags/${LIBNL_TAG}" | awk '{print $1}')
  [ -n "$ln_remote" ] || { echo "libnl tag $LIBNL_TAG not found upstream"; exit 1; }
  echo "libnl tag $LIBNL_TAG resolves to $ln_remote"
  # Published-hash check: GitHub ships a .sha256sum asset with the release.
  ln_sum=$(curl -fsSL --max-time 120 "https://github.com/thom311/libnl/releases/download/${LIBNL_TAG}/libnl-${LIBNL_VER}.tar.gz.sha256sum" 2>/dev/null | awk '{print $1}') || {
    echo "libnl WARNING: .sha256sum asset unreachable, skipping published-hash check"; ln_sum=""
  }
  if [ -n "$ln_sum" ]; then
    ln_have=$(sha256sum "sources/libnl-${LIBNL_VER}.tar.gz" | awk '{print $1}')
    [ "$ln_have" = "$ln_sum" ] || { echo "libnl SHA256 MISMATCH vs release .sha256sum: $ln_have vs $ln_sum"; exit 1; }
    echo "libnl SHA256 OK vs release .sha256sum asset"
  fi

  fetch_single "wpa_supplicant-$WPA_VER" "wpa_supplicant-${WPA_VER}.tar.gz" \
    "https://w1.fi/releases/wpa_supplicant-${WPA_VER}.tar.gz"
  # Tag check: the release tag must resolve to the pinned commit.
  wpa_remote=$(git ls-remote https://git.w1.fi/hostap.git "refs/tags/${WPA_TAG}" | awk '{print $1}')
  [ "$wpa_remote" = "$WPA_TAG_COMMIT" ] || { echo "wpa_supplicant tag commit MISMATCH: $wpa_remote vs $WPA_TAG_COMMIT"; exit 1; }
  echo "wpa_supplicant tag $WPA_TAG resolves to pinned commit $WPA_TAG_COMMIT"

  fetch_single "wireguard-tools-$WGTOOLS_VER" "wireguard-tools-${WGTOOLS_VER}.tar.xz" \
    "https://git.zx2c4.com/wireguard-tools/snapshot/wireguard-tools-${WGTOOLS_VER}.tar.xz" \
    "$WGTOOLS_SHA256"
  wg_size=$(stat -c %s "sources/wireguard-tools-${WGTOOLS_VER}.tar.xz")
  [ "$wg_size" = "$WGTOOLS_SIZE" ] || { echo "wireguard-tools SIZE MISMATCH vs FreeBSD distinfo: $wg_size vs $WGTOOLS_SIZE"; exit 1; }
  echo "wireguard-tools SIZE OK vs FreeBSD distinfo ($WGTOOLS_SIZE bytes)"

  fetch_two_mirrors "dropbear-$DROPBEAR_VER" "dropbear-${DROPBEAR_VER}.tar.bz2" \
    "https://matt.ucc.asn.au/dropbear/releases/dropbear-${DROPBEAR_VER}.tar.bz2" \
    "https://dropbear.nl/mirror/dropbear-${DROPBEAR_VER}.tar.bz2"
  # Upstream publishes SHA256SUM.asc (signed checksum list) — cross-check.
  db_sums=$(curl -fsSL --max-time 120 "https://matt.ucc.asn.au/dropbear/releases/SHA256SUM.asc" 2>/dev/null) || {
    echo "dropbear WARNING: SHA256SUM.asc unreachable, skipping published-hash check"
    db_sums=""
  }
  if [ -n "$db_sums" ]; then
    db_want=$(printf '%s\n' "$db_sums" | awk -v f="dropbear-${DROPBEAR_VER}.tar.bz2" '$2==f {print $1}')
    [ -n "$db_want" ] || { echo "dropbear WARNING: no entry for dropbear-${DROPBEAR_VER}.tar.bz2 in SHA256SUM.asc"; db_want=""; }
    if [ -n "$db_want" ]; then
      db_have=$(sha256sum "sources/dropbear-${DROPBEAR_VER}.tar.bz2" | awk '{print $1}')
      [ "$db_have" = "$db_want" ] || { echo "dropbear SHA256 MISMATCH vs upstream SHA256SUM.asc: $db_have vs $db_want"; exit 1; }
      echo "dropbear SHA256 OK vs upstream SHA256SUM.asc"
    fi
  fi

  fetch_two_mirrors "mbedtls-$MBEDTLS_VER" "mbedtls-${MBEDTLS_VER}.tar.bz2" \
    "https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-${MBEDTLS_VER}/mbedtls-${MBEDTLS_VER}.tar.bz2" \
    "https://mirror.csclub.uwaterloo.ca/MacPorts/mpdistfiles/mbedtls3/mbedtls-${MBEDTLS_VER}.tar.bz2"
  # Tag check: the release tag must exist on the upstream repo.
  mb_remote=$(git ls-remote https://github.com/Mbed-TLS/mbedtls.git "refs/tags/mbedtls-${MBEDTLS_VER}" | awk '{print $1}')
  [ -n "$mb_remote" ] || { echo "mbedtls tag mbedtls-$MBEDTLS_VER not found upstream"; exit 1; }
  echo "mbedtls tag mbedtls-$MBEDTLS_VER resolves to $mb_remote"

  fetch_two_mirrors "openvpn-$OPENVPN_VER" "openvpn-${OPENVPN_VER}.tar.gz" \
    "https://swupdate.openvpn.org/community/releases/openvpn-${OPENVPN_VER}.tar.gz" \
    "http://deb.debian.org/debian/pool/main/o/openvpn/openvpn_${OPENVPN_VER}.orig.tar.gz"

  # libedit: upstream (thrysoee.dk) is bot-blocked for curl, so the
  # Debian orig tarball is the primary source and the Ubuntu pool copy
  # the second mirror (verified byte-identical 2026-11-26). The Debian
  # .dsc publishes the orig tarball's SHA256 — cross-check the pin.
  fetch_two_mirrors "libedit-$LIBEDIT_VER" "libedit-${LIBEDIT_VER}.tar.gz" \
    "http://deb.debian.org/debian/pool/main/libe/libedit/libedit_3.1-20260512.orig.tar.gz" \
    "http://archive.ubuntu.com/ubuntu/pool/main/libe/libedit/libedit_3.1-20260512.orig.tar.gz"
  le_dsc=$(curl -fsSL --max-time 120 "http://deb.debian.org/debian/pool/main/libe/libedit/libedit_3.1-20260512-1.dsc" 2>/dev/null) || {
    echo "libedit WARNING: .dsc unreachable, skipping published-hash check"; le_dsc=""
  }
  if [ -n "$le_dsc" ]; then
    # The .dsc has Sha1, Sha256 and Files sections all naming the same
    # file — match only inside the Checksums-Sha256 section.
    le_want=$(printf '%s\n' "$le_dsc" | awk '/^Checksums-Sha256:/{s=1;next} /^Files:/{s=0} s && $3=="libedit_3.1-20260512.orig.tar.gz" {print $1}')
    [ -n "$le_want" ] || { echo "libedit WARNING: no orig entry in .dsc"; le_want=""; }
    if [ -n "$le_want" ]; then
      le_have=$(sha256sum "sources/libedit-${LIBEDIT_VER}.tar.gz" | awk '{print $1}')
      [ "$le_have" = "$le_want" ] || { echo "libedit SHA256 MISMATCH vs Debian .dsc: $le_have vs $le_want"; exit 1; }
      echo "libedit SHA256 OK vs Debian .dsc published hash"
    fi
  fi

  # elfutils: sourceware (primary) + Debian orig (second mirror),
  # byte-identical 2026-11-26. The Debian .dsc publishes the orig
  # tarball's SHA256 — cross-check the pin.
  fetch_two_mirrors "elfutils-$ELFUTILS_VER" "elfutils-${ELFUTILS_VER}.tar.bz2" \
    "https://sourceware.org/elfutils/ftp/${ELFUTILS_VER}/elfutils-${ELFUTILS_VER}.tar.bz2" \
    "http://deb.debian.org/debian/pool/main/e/elfutils/elfutils_${ELFUTILS_VER}.orig.tar.bz2"
  eu_dsc=$(curl -fsSL --max-time 120 "http://deb.debian.org/debian/pool/main/e/elfutils/elfutils_${ELFUTILS_VER}-1.dsc" 2>/dev/null) || {
    echo "elfutils WARNING: .dsc unreachable, skipping published-hash check"; eu_dsc=""
  }
  if [ -n "$eu_dsc" ]; then
    eu_want=$(printf '%s\n' "$eu_dsc" | awk '/^Checksums-Sha256:/{s=1;next} /^Files:/{s=0} s && $3=="elfutils_'"${ELFUTILS_VER}"'.orig.tar.bz2" {print $1}')
    [ -n "$eu_want" ] || { echo "elfutils WARNING: no orig entry in .dsc"; eu_want=""; }
    if [ -n "$eu_want" ]; then
      eu_have=$(sha256sum "sources/elfutils-${ELFUTILS_VER}.tar.bz2" | awk '{print $1}')
      [ "$eu_have" = "$eu_want" ] || { echo "elfutils SHA256 MISMATCH vs Debian .dsc: $eu_have vs $eu_want"; exit 1; }
      echo "elfutils SHA256 OK vs Debian .dsc published hash"
    fi
  fi

  # libcap-ng: the Debian orig tarball is the primary source and the
  # GitHub tag archive (v0.8.5) the second mirror — verified
  # byte-identical 2026-11-26. Do NOT use the RedHat release tarball:
  # it is a different file (460 KB, ships generated configure) with no
  # second mirror. The Debian .dsc publishes the orig tarball's SHA256.
  fetch_two_mirrors "libcap-ng-$LIBCAPNG_VER" "libcap-ng-${LIBCAPNG_VER}.tar.gz" \
    "http://deb.debian.org/debian/pool/main/libc/libcap-ng/libcap-ng_${LIBCAPNG_VER}.orig.tar.gz" \
    "https://github.com/stevegrubb/libcap-ng/archive/refs/tags/v${LIBCAPNG_VER}.tar.gz"
  cn_dsc=$(curl -fsSL --max-time 120 "http://deb.debian.org/debian/pool/main/libc/libcap-ng/libcap-ng_${LIBCAPNG_VER}-4.dsc" 2>/dev/null) || {
    echo "libcap-ng WARNING: .dsc unreachable, skipping published-hash check"; cn_dsc=""
  }
  if [ -n "$cn_dsc" ]; then
    cn_want=$(printf '%s\n' "$cn_dsc" | awk '/^Checksums-Sha256:/{s=1;next} /^Files:/{s=0} s && $3=="libcap-ng_'"${LIBCAPNG_VER}"'.orig.tar.gz" {print $1}')
    [ -n "$cn_want" ] || { echo "libcap-ng WARNING: no orig entry in .dsc"; cn_want=""; }
    if [ -n "$cn_want" ]; then
      cn_have=$(sha256sum "sources/libcap-ng-${LIBCAPNG_VER}.tar.gz" | awk '{print $1}')
      [ "$cn_have" = "$cn_want" ] || { echo "libcap-ng SHA256 MISMATCH vs Debian .dsc: $cn_have vs $cn_want"; exit 1; }
      echo "libcap-ng SHA256 OK vs Debian .dsc published hash"
    fi
  fi

  echo "FETCH DONE: all 13 tarballs verified"
  # Re-verify every tarball against its recorded pin (guards a later
  # re-run against a changed file on disk).
  for spec in \
    "iproute2-${IPROUTE2_VER}.tar.xz:$PIN_IPROUTE2" \
    "libmnl-${LIBMNL_VER}.tar.bz2:$PIN_LIBMNL" \
    "libnftnl-${LIBNFTNL_VER}.tar.xz:$PIN_LIBNFTNL" \
    "nftables-${NFTABLES_VER}.tar.xz:$PIN_NFTABLES" \
    "libnl-${LIBNL_VER}.tar.gz:$PIN_LIBNL" \
    "wpa_supplicant-${WPA_VER}.tar.gz:$PIN_WPA" \
    "wireguard-tools-${WGTOOLS_VER}.tar.xz:$PIN_WGTOOLS" \
    "dropbear-${DROPBEAR_VER}.tar.bz2:$PIN_DROPBEAR" \
    "mbedtls-${MBEDTLS_VER}.tar.bz2:$PIN_MBEDTLS" \
    "openvpn-${OPENVPN_VER}.tar.gz:$PIN_OPENVPN" \
    "libedit-${LIBEDIT_VER}.tar.gz:$PIN_LIBEDIT" \
    "elfutils-${ELFUTILS_VER}.tar.bz2:$PIN_ELFUTILS" \
    "libcap-ng-${LIBCAPNG_VER}.tar.gz:$PIN_LIBCAPNG"; do
    f="${spec%%:*}"; want="${spec##*:}"
    have=$(sha256sum "sources/$f" | awk '{print $1}')
    [ "$have" = "$want" ] || { echo "PIN MISMATCH for $f: $have vs $want"; exit 1; }
  done
  echo "PIN CHECK DONE: all 13 tarballs match recorded pins"
  ls -l sources/ | grep -E "iproute2|libmnl|libnftnl|nftables|libnl|wpa_supplicant|wireguard-tools|dropbear|mbedtls|openvpn|libedit|elfutils|libcap-ng"
} 2>&1 | tee "$LOG"
