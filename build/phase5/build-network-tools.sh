#!/bin/bash
# dracOS Phase 5 M3b — networking tools built from source (pinned).
#
# Pins (verified in M3a, 2026-11-26 00:10 UTC — fetch-network-tools.sh;
# the same SHA256 pins are re-verified here before any build):
#   iproute2        6.18.0     (kernel.org; matches kernel 6.18.65)
#   libmnl          1.0.5      (netfilter.org + Debian orig)
#   libnftnl        1.3.2      (netfilter.org + Debian orig)
#   nftables        1.1.7      (netfilter.org + Ubuntu orig)
#   libnl           3.12.0     (GitHub thom311/libnl, tag libnl3_12_0)
#   wpa_supplicant  2.12       (w1.fi + tag hostap_2_12)
#   wireguard-tools 1.0.20260223 (zx2c4 + FreeBSD distinfo pin)
#   dropbear        2026.94    (matt.ucc.asn.au + SHA256SUM.asc)
#   mbedtls         3.6.8      (GitHub Mbed-TLS/mbedtls, tag mbedtls-3.6.8)
#   openvpn         2.7.8      (swupdate.openvpn.org + Debian orig)
#   libedit         20260512-3.1 (Debian orig + Ubuntu orig, .dsc pin;
#                               nftables needs it — see below)
#   elfutils        0.196      (sourceware + Debian orig, .dsc pin;
#                               provides libelf — iproute2 needs it)
#   libcap-ng       0.8.5      (Debian orig + GitHub tag v0.8.5, .dsc
#                               pin; openvpn needs it — see below)
#
# Decisions (design doc M3): SSH = dropbear (no OpenSSL build — disk);
# OpenVPN = 2.7.8 + mbedTLS 3.6.8; wpa_supplicant = internal TLS
# (CONFIG_TLS=internal, CONFIG_CRYPTO=internal, bundled libtommath);
# NO OpenSSL anywhere in M3.
#
# Build model follows Phase 4 M3 (build-storage-tools.sh): cross-configure
# (--host != --build) so configure never tries to RUN a sysroot-linked
# test program (host loader 2.35 cannot load glibc 2.44 binaries), CC is
# the sysroot wrapper (gcc-12 --sysroot + -L flags — load-bearing, see
# build/phase3/x86_64-dracos-gcc), CC_FOR_BUILD is the plain host gcc.
#
# Install model: libraries go into the sysroot (build inputs for later
# packages — libmnl for libnftnl/nftables/iproute2, libnl for
# wpa_supplicant, mbedtls for openvpn); tools go into one shared staging
# dir build/phase5/staging/network/ (DESTDIR, --prefix=/usr), which a
# later rootfs script copies into the QEMU test image. Build
# intermediates are removed after each package installs (disk is the
# binding constraint: ~3.5 GB free at M3b start).
#
# Order is load-bearing: libmnl first (libnftnl + nftables + iproute2
# need it), then libnftnl, libedit (nftables needs it), nftables, libnl,
# elfutils (iproute2 needs libelf), iproute2, wireguard-tools (vendored
# mini-libmnl — no external dep, but built after libmnl anyway), mbedtls,
# libcap-ng (openvpn needs it), openvpn, dropbear, wpa_supplicant.
#
# Known configure facts (verified against the extracted tarballs on the
# VPS 2026-11-26 before writing this script):
# - nftables: --with-mini-gmp (builtin mini-gmp, no external gmp needed),
#   --without-xtables, --without-json (no libxtables/jansson in sysroot),
#   --disable-man-doc (no asciidoc). CORRECTION (M3b run 1, 2026-11-26):
#   the CLI is NOT auto-disabled when no readline is found — configure
#   HARD-FAILS with "No suitable version of libedit found". The nft
#   binary IS the CLI, so --without-cli is not an option either; the
#   chain builds libedit 20260512-3.1 into the sysroot first (its
#   tgetent check lands on -ltinfo, the Phase 4 termlib; the sysroot
#   has no plain libncurses, only libncursesw + libtinfo).
# - iproute2: ./configure takes NO CC= argument (it prints usage and
#   exits non-zero) — CC comes from the ENVIRONMENT, and configure
#   records it in config.mk. BUT the top-level Makefile sets
#   `CC := gcc` AFTER `-include config.mk`, so the recorded CC is lost
#   for the build — `make` MUST be given CC="$WRAP" on the command
#   line (and HOSTCC=gcc-12, so any build-time host tool is a host
#   binary). --libbpf_force=off: no libbpf in the sysroot.
#   libmnl is detected via pkg-config (HAVE_MNL=y). CORRECTION (M3b
#   run 2, 2026-11-26): configure reported "ELF support: yes" while
#   the sysroot had NO libelf — pkg-config searches its built-in
#   default path in ADDITION to PKG_CONFIG_PATH, so it found the HOST
#   libelf.pc (PKG_CONFIG_SYSROOT_DIR only prefixes the output paths,
#   it does not hide host .pc files). The build then died on the
#   missing libelf.h (bpf_legacy.o). Fixed two ways: (1) this script
#   now exports PKG_CONFIG_LIBDIR (replaces the default search path —
#   sysroot .pc files only) instead of PKG_CONFIG_PATH; (2) elfutils
#   is built into the sysroot first, so libelf really exists.
# - openvpn: --with-crypto-library=mbedtls, --disable-lzo --disable-lz4
#   (neither in the sysroot), --enable-iproute2 (uses `ip`, disables DCO
#   — no ovpn-dco module in the kernel). MBEDTLS_CFLAGS/MBEDTLS_LIBS are
#   passed explicitly (mbedtls ships no .pc file from its Makefile).
#   CORRECTION (M3b run 2): configure hard-fails without libcap-ng
#   ("libcap-ng package not found") — libcap-ng 0.8.5 is built into the
#   sysroot first (step_libcapng). CORRECTION (M3b run 4): configure
#   also hard-fails "libpam required but missing" — the auth-pam plugin
#   is enabled by default. --disable-plugin-auth-pam: PAM is Phase 7's
#   job and dracOS authenticates OpenVPN by certificate, not PAM.
# - dropbear: --enable-bundled-libtom (bundled libtomcrypt/libtommath),
#   zlib found in the sysroot (Phase 4 zlib 1.4, /usr/lib64 + headers).
#   --disable-utmp/--disable-wtmp/--disable-lastlog/--disable-loginfunc:
#   the guest has no utmp daemon; dracinit does not maintain utmp.
# - wpa_supplicant: .config starts from defconfig; the two dbus lines are
#   DELETED (no dbus in the sysroot) and CONFIG_TLS=internal +
#   CONFIG_CRYPTO=internal + CONFIG_INTERNAL_LIBTOMMATH=y are appended
#   (internal TLS bundles libtommath.c; -ltomcrypt/-ltfm belong to the
#   CONFIG_CRYPTO=libtomcrypt branch, not ours). The internal backend
#   has NO crypto_bignum_*/crypto_ec_*/crypto_ecdh_* (verified in
#   source: only crypto_openssl.c and crypto_wolfssl.c define them;
#   crypto_internal.c / crypto_internal-modexp.c provide only AES/SHA,
#   crypto_mod_exp and crypto_dh_*), so SAE (WPA3-Personal), EAP-PWD,
#   DPP and OWE are DISABLED in the .config — they cannot link
#   otherwise (M3b run 1: undefined crypto_bignum_*/crypto_ec_* from
#   sae.c, dragonfly.c, dpp.c, ieee802_11.c; M3b run 2: only OWE's
#   crypto_ecdh_* remained, from rsn_supp/wpa.c + ap/ieee802_11.c +
#   ap/sta_info.c — 15 refs, all OWE). WPA2-Personal +
#   EAP-TLS/PEAP/TTLS work; no SAE/OWE is a documented scope limit.
#   SAE + OWE need a real crypto backend (OpenSSL/wolfSSL) — future
#   decision, Phase 5 debt. driver_nl80211 links -lnl-3 -lnl-genl-3
#   and uses the hardcoded -I/usr/include/libnl3, which the --sysroot
#   wrapper remaps into the sysroot.
# - elfutils: only lib/ (libeu.a) + libelf/ are built — iproute2 needs
#   libelf.h + -lelf and nothing else from elfutils. The full build
#   pulls in libdw + the eu-* tools, and 0.196's eu-stackprof wants
#   C++20. libelf.pc is hand-written (upstream generates it only in
#   the top-level `make install`).
# - libcap-ng: the GitHub/Debian tag tarball is a git-archive export
#   with NO generated configure — autoreconf runs first (host
#   autoconf/automake/libtool installed on the VPS 2026-11-26).
#   --without-python3: no swig/python in the sysroot; the bindings
#   would otherwise probe the HOST python3.
# - nftables: libtool reads the .la files of the libs it links.
#   CORRECTION (M3b run 2, 2026-11-26): every sysroot install records
#   libdir='/usr/lib64' (the --prefix path, not the DESTDIR sysroot
#   path) in its .la, and libnftnl.la bakes '/usr/lib64/libmnl.la'
#   into dependency_libs — so nftables' link looked for
#   /usr/lib64/libmnl.la on the HOST and died. fix_la() rewrites those
#   recorded paths to the sysroot path after every install (and at the
#   start of step_nftables, repairing the already-installed libs).
# - mbedtls: the top-level Makefile has no .pc install and `make install`
#   would also copy demo programs into the sysroot; the libraries are
#   installed MANUALLY here (libs to /usr/lib64, headers to
#   /usr/include, plus a hand-written mbedtls.pc). `make lib` builds the
#   libraries only — and STATIC only: shared libs need SHARED=1
#   (M3b run 1: `make lib` produced .a files only, so the manual
#   install failed on the missing .so).
# - wireguard-tools vendors a minimal libmnl in src/netlink.h — no
#   external libmnl link.
# - iproute2: ./configure detects libmnl via pkg-config (HAVE_MNL=y);
#   SBINDIR is absolute /sbin, so DESTDIR staging lands in
#   staging/network/sbin/ip. libcap/libdb are absent from the sysroot
#   and are auto-disabled. NOTE (M3b run 2): PKG_CONFIG_SYSROOT_DIR
#   does NOT hide host .pc files — only PKG_CONFIG_LIBDIR does (see
#   the iproute2 note above); the exports below use LIBDIR.
#
# Usage (runs on the VPS in ~/dracos/build/phase5):
#   build-network-tools.sh fetch|libmnl|libnftnl|libedit|nftables|libnl|elfutils|iproute2|wgtools|mbedtls|libcapng|openvpn|dropbear|wpa|verify
#   build-network-tools.sh all        fetch + all builds + verify
set -uo pipefail
cd ~/dracos/build/phase5
SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
LIBPATH=$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib
STAGING=$PWD/staging/network
# Loader path for --version / functional-test runs: sysroot libs plus the
# staging lib dir (nftables installs libnftables.so.1 there, not in the
# sysroot — see assert_sysroot_only). Staging holds only our own libs.
LOADPATH="$LIBPATH:$STAGING/usr/lib64:$STAGING/usr/lib"
WRAP="$HOME/dracos/build/phase3/x86_64-dracos-gcc"
WRAPXX="$HOME/dracos/build/phase3/x86_64-dracos-g++"
LOG=$PWD/m3b-$1.log
IPROUTE2_VER=6.18.0
LIBMNL_VER=1.0.5
LIBNFTNL_VER=1.3.2
NFTABLES_VER=1.1.7
LIBNL_VER=3.12.0
WPA_VER=2.12
WGTOOLS_VER=1.0.20260223
DROPBEAR_VER=2026.94
MBEDTLS_VER=3.6.8
OPENVPN_VER=2.7.8
LIBEDIT_VER=20260512-3.1
ELFUTILS_VER=0.196
LIBCAPNG_VER=0.8.5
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
export PATH="$HOME/.cargo/bin:$PATH"
# PKG_CONFIG_LIBDIR (not PKG_CONFIG_PATH): LIBDIR REPLACES pkg-config's
# built-in default search path, so host .pc files are invisible to
# cross-configure. PKG_CONFIG_PATH only prepends — M3b run 2 proved it:
# iproute2 found the HOST libelf.pc and reported "ELF support: yes"
# with no libelf in the sysroot. PKG_CONFIG_SYSROOT_DIR stays: it
# sysroot-prefixes the -I/-L flags pkg-config returns.
export PKG_CONFIG_LIBDIR="$SYSROOT/usr/lib64/pkgconfig:$SYSROOT/usr/lib/pkgconfig"
unset PKG_CONFIG_PATH
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
export PKG_CONFIG=pkg-config

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1"; exit 1; }; }

# assert_sysroot_only $binary — every NEEDED lib must resolve under
# the sysroot (the Phase 3 M4c guard against silent host linkage).
# The loader path also includes the STAGING lib dir: nftables installs
# libnftables.so.1 into staging (not the sysroot), and without it the
# loader falls through to Ubuntu's /lib/x86_64-linux-gnu/libnftables
# (which drags in host libxtables/libjansson/libgmp — M3b run 3).
# Staging holds only our own built libs, so it cannot mask host linkage.
assert_sysroot_only() {
  local bin="$1"
  [ -x "$bin" ] || { echo "missing binary: $bin"; exit 1; }
  "$LOADER" --library-path "$LOADPATH" --list "$bin" > /tmp/m3b-ldd.out 2>&1 \
    || { echo "sysroot-only ldd FAILED for $bin"; cat /tmp/m3b-ldd.out; exit 1; }
  awk -v sysroot="$SYSROOT" -v staging="$STAGING" '
    /=>/ { p=$3; if (index(p, sysroot) != 1 && index(p, staging) != 1) { print "  HOST-RESOLVED: " $0; bad=1 } }
    END { if (bad) exit 1 }
  ' /tmp/m3b-ldd.out || { echo "FAIL: $bin resolves a library outside the sysroot"; exit 1; }
  echo "  sysroot-only: $bin"
}

# check_pin $file $pin — tarball already fetched in M3a; re-verify.
check_pin() {
  local file="$1" pin="$2"
  [ -f "sources/$file" ] || { echo "MISSING tarball: sources/$file (M3a fetch?)"; exit 1; }
  local h; h=$(sha256sum "sources/$file" | awk '{print $1}')
  [ "$h" = "$pin" ] || { echo "SHA256 MISMATCH for $file: $h != $pin"; exit 1; }
  echo "  SHA256 OK: $file"
}

# unpack $file $dir — extract into src/, fresh each time.
unpack() {
  local file="$1" dir="$2"
  mkdir -p src
  rm -rf "src/$dir"
  tar xf "sources/$file" -C src || { echo "extract failed: $file"; exit 1; }
  [ -d "src/$dir" ] || { echo "extract produced no src/$dir"; exit 1; }
}

# clean_src $dir — remove the extracted tree after a successful install.
clean_src() { rm -rf "src/$1"; echo "  cleaned src/$1"; }

# autotools cross-configure helper: $1=srcdir $2=extra configure args...
# Runs ./configure --host/--build/--prefix/--libdir/--sysconfdir with CC.
cross_configure() {
  local dir="$1"; shift
  ( cd "src/$dir" && ./configure \
      --host=x86_64-dracos-linux-gnu --build=x86_64-linux-gnu \
      --prefix=/usr --libdir=/usr/lib64 --sysconfdir=/etc \
      CC="$WRAP" "$@" ) || { echo "configure FAILED in src/$dir"; exit 1; }
}

# fix_la — rewrite DESTDIR-stripped absolute paths in installed .la files.
# libtool records libdir='/usr/lib64' (the --prefix path, not the DESTDIR
# sysroot path) in every installed .la, and bakes '/usr/lib64/libfoo.la'
# into other libs' dependency_libs — so a later libtool link looks for
# /usr/lib64/libfoo.la on the HOST and dies (M3b run 2: nftables).
# Rewriting the recorded paths to the sysroot path keeps libtool's
# dependency resolution working. Idempotent: the negative lookbehind
# skips paths already prefixed with $SYSROOT.
fix_la() {
  find "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib" -name '*.la' -print0 2>/dev/null | while IFS= read -r -d '' la; do
    perl -pi -e "s#(?<!\Q$SYSROOT\E)/usr/lib64#$SYSROOT/usr/lib64#g; s#(?<!\Q$SYSROOT\E)/usr/lib/#$SYSROOT/usr/lib/#g" "$la"
  done
}

step_fetch() {
  need curl; need sha256sum; need make; need gcc-12; need tar
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  check_pin "libmnl-${LIBMNL_VER}.tar.bz2" "$PIN_LIBMNL"
  check_pin "libnftnl-${LIBNFTNL_VER}.tar.xz" "$PIN_LIBNFTNL"
  check_pin "nftables-${NFTABLES_VER}.tar.xz" "$PIN_NFTABLES"
  check_pin "libnl-${LIBNL_VER}.tar.gz" "$PIN_LIBNL"
  check_pin "iproute2-${IPROUTE2_VER}.tar.xz" "$PIN_IPROUTE2"
  check_pin "wireguard-tools-${WGTOOLS_VER}.tar.xz" "$PIN_WGTOOLS"
  check_pin "mbedtls-${MBEDTLS_VER}.tar.bz2" "$PIN_MBEDTLS"
  check_pin "openvpn-${OPENVPN_VER}.tar.gz" "$PIN_OPENVPN"
  check_pin "dropbear-${DROPBEAR_VER}.tar.bz2" "$PIN_DROPBEAR"
  check_pin "wpa_supplicant-${WPA_VER}.tar.gz" "$PIN_WPA"
  check_pin "libedit-${LIBEDIT_VER}.tar.gz" "$PIN_LIBEDIT"
  check_pin "elfutils-${ELFUTILS_VER}.tar.bz2" "$PIN_ELFUTILS"
  check_pin "libcap-ng-${LIBCAPNG_VER}.tar.gz" "$PIN_LIBCAPNG"
  echo "FETCH DONE: all 13 tarballs re-verified against M3a pins"
}

step_libmnl() {
  unpack "libmnl-${LIBMNL_VER}.tar.bz2" "libmnl-${LIBMNL_VER}"
  cross_configure "libmnl-${LIBMNL_VER}" --disable-static
  ( cd "src/libmnl-${LIBMNL_VER}" && make -j2 ) || { echo "libmnl make FAILED"; exit 1; }
  ( cd "src/libmnl-${LIBMNL_VER}" && make DESTDIR="$SYSROOT" install ) || { echo "libmnl install FAILED"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libmnl.so.0" ] || { echo "libmnl.so.0 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libmnl.pc" ] || { echo "libmnl.pc not installed"; exit 1; }
  fix_la
  echo "LIBMNL DONE"
  clean_src "libmnl-${LIBMNL_VER}"
}

step_libnftnl() {
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libmnl.pc" ] || { echo "libmnl.pc missing — run libmnl first"; exit 1; }
  unpack "libnftnl-${LIBNFTNL_VER}.tar.xz" "libnftnl-${LIBNFTNL_VER}"
  cross_configure "libnftnl-${LIBNFTNL_VER}" --disable-static
  ( cd "src/libnftnl-${LIBNFTNL_VER}" && make -j2 ) || { echo "libnftnl make FAILED"; exit 1; }
  ( cd "src/libnftnl-${LIBNFTNL_VER}" && make DESTDIR="$SYSROOT" install ) || { echo "libnftnl install FAILED"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libnftnl.so.11" ] || { echo "libnftnl.so.11 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libnftnl.pc" ] || { echo "libnftnl.pc not installed"; exit 1; }
  fix_la
  echo "LIBNFTNL DONE"
  clean_src "libnftnl-${LIBNFTNL_VER}"
}

step_libedit() {
  check_pin "libedit-${LIBEDIT_VER}.tar.gz" "$PIN_LIBEDIT"
  unpack "libedit-${LIBEDIT_VER}.tar.gz" "libedit-${LIBEDIT_VER}"
  # configure probes tgetent in -lncurses, -lcurses, -ltermcap, -ltinfo
  # in that order; the sysroot holds only libncursesw + libtinfo, so it
  # lands on -ltinfo (Phase 4 termlib). --disable-examples: the example
  # programs are not shipped.
  cross_configure "libedit-${LIBEDIT_VER}" --disable-static --disable-examples
  ( cd "src/libedit-${LIBEDIT_VER}" && make -j2 ) || { echo "libedit make FAILED"; exit 1; }
  ( cd "src/libedit-${LIBEDIT_VER}" && make DESTDIR="$SYSROOT" install ) || { echo "libedit install FAILED"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libedit.so.0" ] || { echo "libedit.so.0 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libedit.pc" ] || { echo "libedit.pc not installed"; exit 1; }
  # Functional test: history_init() must return a live History handle,
  # run under the sysroot loader. el_init needs a tty so it is not run
  # here — the exported-symbol check below plus nftables' own -ledit
  # configure probe cover it.
  cat > /tmp/m3b-libedit-test.c <<'EOF'
#include <stdio.h>
#include <histedit.h>
int main(void) {
  History *h = history_init();
  if (!h) { printf("history_init returned NULL\n"); return 1; }
  history_end(h);
  printf("libedit history test: OK\n");
  return 0;
}
EOF
  "$WRAP" -I"$SYSROOT/usr/include" /tmp/m3b-libedit-test.c -o /tmp/m3b-libedit-test \
    -L"$SYSROOT/usr/lib64" -ledit -ltinfo || { echo "libedit functional test COMPILE FAILED"; exit 1; }
  "$LOADER" --library-path "$LOADPATH" /tmp/m3b-libedit-test || { echo "libedit functional test FAILED"; exit 1; }
  nm -D "$SYSROOT/usr/lib64/libedit.so.0" | grep -q " T el_init" || { echo "el_init not exported by libedit.so.0"; exit 1; }
  rm -f /tmp/m3b-libedit-test /tmp/m3b-libedit-test.c
  fix_la
  echo "LIBEDIT DONE"
  clean_src "libedit-${LIBEDIT_VER}"
}

step_nftables() {
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libnftnl.pc" ] || { echo "libnftnl.pc missing — run libnftnl first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libedit.pc" ] || { echo "libedit.pc missing — run libedit first"; exit 1; }
  # Repair the .la files installed by earlier runs (libmnl/libnftnl/
  # libedit were installed before fix_la existed — their .la files
  # still record libdir='/usr/lib64' and break libtool's link).
  fix_la
  unpack "nftables-${NFTABLES_VER}.tar.xz" "nftables-${NFTABLES_VER}"
  cross_configure "nftables-${NFTABLES_VER}" --disable-static --disable-man-doc \
    --without-xtables --without-json --with-mini-gmp
  ( cd "src/nftables-${NFTABLES_VER}" && make -j2 ) || { echo "nftables make FAILED"; exit 1; }
  mkdir -p "$STAGING"
  ( cd "src/nftables-${NFTABLES_VER}" && make DESTDIR="$STAGING" install ) || { echo "nftables install FAILED"; exit 1; }
  [ -x "$STAGING/usr/sbin/nft" ] || { echo "nft not staged"; exit 1; }
  assert_sysroot_only "$STAGING/usr/sbin/nft"
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/sbin/nft" --version || { echo "nft --version FAILED under sysroot loader"; exit 1; }
  echo "NFTABLES DONE"
  clean_src "nftables-${NFTABLES_VER}"
}

step_libnl() {
  unpack "libnl-${LIBNL_VER}.tar.gz" "libnl-${LIBNL_VER}"
  cross_configure "libnl-${LIBNL_VER}" --disable-static
  ( cd "src/libnl-${LIBNL_VER}" && make -j2 ) || { echo "libnl make FAILED"; exit 1; }
  ( cd "src/libnl-${LIBNL_VER}" && make DESTDIR="$SYSROOT" install ) || { echo "libnl install FAILED"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libnl-3.so.200" ] || { echo "libnl-3.so.200 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libnl-genl-3.so.200" ] || { echo "libnl-genl-3.so.200 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/libnl3/netlink/netlink.h" ] || { echo "libnl3 headers not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libnl-3.0.pc" ] || { echo "libnl-3.0.pc not installed"; exit 1; }
  fix_la
  echo "LIBNL DONE"
  clean_src "libnl-${LIBNL_VER}"
}

step_elfutils() {
  [ -f "$SYSROOT/usr/lib64/pkgconfig/zlib.pc" ] || { echo "zlib.pc missing from sysroot (Phase 4)"; exit 1; }
  check_pin "elfutils-${ELFUTILS_VER}.tar.bz2" "$PIN_ELFUTILS"
  unpack "elfutils-${ELFUTILS_VER}.tar.bz2" "elfutils-${ELFUTILS_VER}"
  # libelf only: iproute2 needs libelf.h + -lelf (BPF). The full elfutils
  # build pulls in libdw + the eu-* tools, and 0.196's eu-stackprof
  # wants C++20 — lib/ (libeu.a, which libelf links) + libelf/ is all
  # iproute2 needs. --disable-debuginfod/--disable-libdebuginfod: no
  # libcurl in the sysroot. --without-lzma/--without-zstd: libdwfl-only
  # options. --disable-nls: no gettext in the sysroot.
  ( cd "src/elfutils-${ELFUTILS_VER}" && \
    ./configure --host=x86_64-dracos-linux-gnu --build=x86_64-linux-gnu \
      --prefix=/usr --libdir=/usr/lib64 --sysconfdir=/etc \
      --disable-debuginfod --disable-libdebuginfod \
      --without-lzma --without-zstd --disable-nls \
      CC="$WRAP" ) || { echo "elfutils configure FAILED"; exit 1; }
  ( cd "src/elfutils-${ELFUTILS_VER}" && make -j2 -C lib ) || { echo "elfutils lib make FAILED"; exit 1; }
  ( cd "src/elfutils-${ELFUTILS_VER}" && make -j2 -C libelf ) || { echo "elfutils libelf make FAILED"; exit 1; }
  ( cd "src/elfutils-${ELFUTILS_VER}" && make -C libelf DESTDIR="$SYSROOT" install ) || { echo "elfutils libelf install FAILED"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libelf.so.1" ] || { echo "libelf.so.1 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/libelf.h" ] || { echo "libelf.h not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/gelf.h" ] || { echo "gelf.h not installed"; exit 1; }
  # Hand-written .pc (upstream generates config/libelf.pc, but only the
  # top-level `make install` copies it; the libelf-only install does not).
  cat > "$SYSROOT/usr/lib64/pkgconfig/libelf.pc" <<'EOF'
prefix=/usr
exec_prefix=${prefix}
libdir=${exec_prefix}/lib64
includedir=${prefix}/include
Name: libelf
Description: ELF object file access library (hand-written .pc — libelf-only install ships none)
Version: 0.196
Libs: -L${libdir} -lelf
Cflags: -I${includedir}
EOF
  # Functional test: elf_version(EV_CURRENT) must return EV_CURRENT,
  # run under the sysroot loader (same model as the libedit test).
  cat > /tmp/m3b-elfutils-test.c <<'EOF'
#include <stdio.h>
#include <libelf.h>
int main(void) {
  if (elf_version(EV_CURRENT) == EV_NONE) { printf("elf_version failed\n"); return 1; }
  printf("libelf version test: OK\n");
  return 0;
}
EOF
  "$WRAP" -I"$SYSROOT/usr/include" /tmp/m3b-elfutils-test.c -o /tmp/m3b-elfutils-test \
    -L"$SYSROOT/usr/lib64" -lelf || { echo "elfutils functional test COMPILE FAILED"; exit 1; }
  "$LOADER" --library-path "$LOADPATH" /tmp/m3b-elfutils-test || { echo "elfutils functional test FAILED"; exit 1; }
  rm -f /tmp/m3b-elfutils-test /tmp/m3b-elfutils-test.c
  fix_la
  echo "ELFUTILS DONE"
  clean_src "elfutils-${ELFUTILS_VER}"
}

step_iproute2() {
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libmnl.pc" ] || { echo "libmnl.pc missing — run libmnl first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libelf.pc" ] || { echo "libelf.pc missing — run elfutils first"; exit 1; }
  need flex; need bison
  unpack "iproute2-${IPROUTE2_VER}.tar.xz" "iproute2-${IPROUTE2_VER}"
  # configure takes NO CC= argument (usage + exit 1); CC comes from the
  # environment and is recorded in config.mk — but the Makefile sets
  # `CC := gcc` after including config.mk, so make MUST be given
  # CC="$WRAP" on the command line (HOSTCC=gcc-12 for build-time tools).
  ( cd "src/iproute2-${IPROUTE2_VER}" && CC="$WRAP" ./configure --prefix=/usr --libdir=/usr/lib64 --libbpf_force=off ) || { echo "iproute2 configure FAILED"; exit 1; }
  grep -q "HAVE_MNL.*y" "src/iproute2-${IPROUTE2_VER}/config.mk" 2>/dev/null \
    || grep -q "HAVE_LIBMNL" "src/iproute2-${IPROUTE2_VER}/Config" 2>/dev/null \
    || { echo "NOTE: libmnl not detected by iproute2 configure (check Config)"; grep -i mnl "src/iproute2-${IPROUTE2_VER}/Config" || true; }
  ( cd "src/iproute2-${IPROUTE2_VER}" && make -j2 CC="$WRAP" HOSTCC=gcc-12 ) || { echo "iproute2 make FAILED"; exit 1; }
  mkdir -p "$STAGING"
  ( cd "src/iproute2-${IPROUTE2_VER}" && make DESTDIR="$STAGING" install ) || { echo "iproute2 install FAILED"; exit 1; }
  [ -x "$STAGING/sbin/ip" ] || { echo "ip not staged"; exit 1; }
  assert_sysroot_only "$STAGING/sbin/ip"
  [ -x "$STAGING/sbin/tc" ] && assert_sysroot_only "$STAGING/sbin/tc"
  "$LOADER" --library-path "$LOADPATH" "$STAGING/sbin/ip" -V || { echo "ip -V FAILED under sysroot loader"; exit 1; }
  echo "IPROUTE2 DONE"
  clean_src "iproute2-${IPROUTE2_VER}"
}

step_wgtools() {
  unpack "wireguard-tools-${WGTOOLS_VER}.tar.xz" "wireguard-tools-${WGTOOLS_VER}"
  ( cd "src/wireguard-tools-${WGTOOLS_VER}/src" && make -j2 CC="$WRAP" WITH_SYSTEMDUNITS= ) \
    || { echo "wireguard-tools make FAILED"; exit 1; }
  mkdir -p "$STAGING"
  ( cd "src/wireguard-tools-${WGTOOLS_VER}/src" && make DESTDIR="$STAGING" PREFIX=/usr install CC="$WRAP" WITH_SYSTEMDUNITS= ) \
    || { echo "wireguard-tools install FAILED"; exit 1; }
  [ -x "$STAGING/usr/bin/wg" ] || { echo "wg not staged"; exit 1; }
  assert_sysroot_only "$STAGING/usr/bin/wg"
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/bin/wg" --version || { echo "wg --version FAILED under sysroot loader"; exit 1; }
  echo "WGTOOLS DONE"
  clean_src "wireguard-tools-${WGTOOLS_VER}"
}

step_mbedtls() {
  unpack "mbedtls-${MBEDTLS_VER}.tar.bz2" "mbedtls-${MBEDTLS_VER}"
  # SHARED=1: `make lib` alone builds static libs only — the manual
  # install below needs the .so files.
  ( cd "src/mbedtls-${MBEDTLS_VER}" && make -j2 lib SHARED=1 CC="$WRAP" ) || { echo "mbedtls make lib FAILED"; exit 1; }
  # Manual install (the Makefile's `make install` would also copy demo
  # programs into the sysroot and installs no .pc file).
  mkdir -p "$SYSROOT/usr/include/mbedtls" "$SYSROOT/usr/include/psa" \
    "$SYSROOT/usr/lib64" "$SYSROOT/usr/lib64/pkgconfig"
  cp -r "src/mbedtls-${MBEDTLS_VER}/include/mbedtls/." "$SYSROOT/usr/include/mbedtls/"
  cp -r "src/mbedtls-${MBEDTLS_VER}/include/psa/." "$SYSROOT/usr/include/psa/"
  for lib in mbedtls mbedx509 mbedcrypto; do
    cp -P "src/mbedtls-${MBEDTLS_VER}/library/lib${lib}.so"* "$SYSROOT/usr/lib64/" \
      || { echo "lib${lib}.so missing after make lib"; exit 1; }
    cp "src/mbedtls-${MBEDTLS_VER}/library/lib${lib}.a" "$SYSROOT/usr/lib64/" \
      || { echo "lib${lib}.a missing after make lib"; exit 1; }
  done
  cat > "$SYSROOT/usr/lib64/pkgconfig/mbedtls.pc" <<'EOF'
prefix=/usr
exec_prefix=${prefix}
libdir=${exec_prefix}/lib64
includedir=${prefix}/include
Name: mbedtls
Description: Mbed TLS (hand-written .pc — upstream Makefile installs none)
Version: 3.6.8
Libs: -L${libdir} -lmbedtls -lmbedx509 -lmbedcrypto
Cflags: -I${includedir}
EOF
  # Functional test: SHA-256("abc") must be the FIPS 180-4 vector, run
  # under the sysroot loader (same model as Phase 4 libinih/liblzo tests).
  cat > /tmp/m3b-mbedtls-test.c <<'EOF'
#include <stdio.h>
#include <string.h>
#include <mbedtls/sha256.h>
#include <mbedtls/version.h>
int main(void) {
  unsigned char out[32];
  const char *want = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
  char hex[65];
  mbedtls_sha256((const unsigned char *)"abc", 3, out, 0);
  for (int i = 0; i < 32; i++) sprintf(hex + 2*i, "%02x", out[i]);
  hex[64] = 0;
  /* mbedtls 3.x: mbedtls_version_get_string(char *) fills a buffer —
     it does NOT return a string (the 2.x form). M3b run 2 failed to
     compile the test with the 2.x call. */
  char ver[32];
  mbedtls_version_get_string(ver);
  printf("mbedtls %s sha256(abc)=%s\n", ver, hex);
  return strcmp(hex, want) ? 1 : 0;
}
EOF
  "$WRAP" -I"$SYSROOT/usr/include" /tmp/m3b-mbedtls-test.c -o /tmp/m3b-mbedtls-test \
    -L"$SYSROOT/usr/lib64" -lmbedcrypto || { echo "mbedtls functional test COMPILE FAILED"; exit 1; }
  "$LOADER" --library-path "$LOADPATH" /tmp/m3b-mbedtls-test || { echo "mbedtls functional test FAILED"; exit 1; }
  rm -f /tmp/m3b-mbedtls-test /tmp/m3b-mbedtls-test.c
  echo "MBEDTLS DONE"
  clean_src "mbedtls-${MBEDTLS_VER}"
}

step_libcapng() {
  check_pin "libcap-ng-${LIBCAPNG_VER}.tar.gz" "$PIN_LIBCAPNG"
  unpack "libcap-ng-${LIBCAPNG_VER}.tar.gz" "libcap-ng-${LIBCAPNG_VER}"
  # The GitHub/Debian tag tarball is a git-archive export: NO generated
  # configure — autoreconf runs first (host autoconf/automake/libtool,
  # installed on the VPS 2026-11-26). The export also lacks the NEWS
  # file automake requires in GNU strictness — touch it into existence
  # (empty; upstream ships no NEWS in the tag export either).
  # --without-python3: no swig/python in the sysroot; the bindings
  # would otherwise probe the HOST python3.
  need autoreconf
  ( cd "src/libcap-ng-${LIBCAPNG_VER}" && touch NEWS && autoreconf -fi ) || { echo "libcap-ng autoreconf FAILED"; exit 1; }
  cross_configure "libcap-ng-${LIBCAPNG_VER}" --disable-static --without-python3
  ( cd "src/libcap-ng-${LIBCAPNG_VER}" && make -j2 ) || { echo "libcap-ng make FAILED"; exit 1; }
  ( cd "src/libcap-ng-${LIBCAPNG_VER}" && make DESTDIR="$SYSROOT" install ) || { echo "libcap-ng install FAILED"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libcap-ng.so.0" ] || { echo "libcap-ng.so.0 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libcap-ng.pc" ] || { echo "libcap-ng.pc not installed"; exit 1; }
  # Functional test: capng_get_caps_process() reads /proc/self/status —
  # no privilege needed, returns 0 on success. Run under the loader.
  cat > /tmp/m3b-libcapng-test.c <<'EOF'
#include <stdio.h>
#include <linux/capability.h>
#include <cap-ng.h>
int main(void) {
  if (capng_get_caps_process() != 0) { printf("capng_get_caps_process failed\n"); return 1; }
  printf("libcap-ng caps test: OK (have CAP_CHOWN=%d)\n",
    capng_have_capability(CAPNG_EFFECTIVE, CAP_CHOWN));
  return 0;
}
EOF
  "$WRAP" -I"$SYSROOT/usr/include" /tmp/m3b-libcapng-test.c -o /tmp/m3b-libcapng-test \
    -L"$SYSROOT/usr/lib64" -lcap-ng || { echo "libcap-ng functional test COMPILE FAILED"; exit 1; }
  "$LOADER" --library-path "$LOADPATH" /tmp/m3b-libcapng-test || { echo "libcap-ng functional test FAILED"; exit 1; }
  rm -f /tmp/m3b-libcapng-test /tmp/m3b-libcapng-test.c
  fix_la
  echo "LIBCAPNG DONE"
  clean_src "libcap-ng-${LIBCAPNG_VER}"
}

step_openvpn() {
  [ -f "$SYSROOT/usr/lib64/pkgconfig/mbedtls.pc" ] || { echo "mbedtls.pc missing — run mbedtls first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libcap-ng.pc" ] || { echo "libcap-ng.pc missing — run libcapng first"; exit 1; }
  unpack "openvpn-${OPENVPN_VER}.tar.gz" "openvpn-${OPENVPN_VER}"
  ( cd "src/openvpn-${OPENVPN_VER}" && \
    MBEDTLS_CFLAGS="-I$SYSROOT/usr/include" \
    MBEDTLS_LIBS="-L$SYSROOT/usr/lib64 -lmbedtls -lmbedx509 -lmbedcrypto" \
    ./configure --host=x86_64-dracos-linux-gnu --build=x86_64-linux-gnu \
      --prefix=/usr --libdir=/usr/lib64 --sysconfdir=/etc \
      --disable-static --with-crypto-library=mbedtls \
      --disable-lzo --disable-lz4 --enable-iproute2 \
      --disable-plugin-auth-pam \
      CC="$WRAP" ) || { echo "openvpn configure FAILED"; exit 1; }
  ( cd "src/openvpn-${OPENVPN_VER}" && make -j2 ) || { echo "openvpn make FAILED"; exit 1; }
  mkdir -p "$STAGING"
  ( cd "src/openvpn-${OPENVPN_VER}" && make DESTDIR="$STAGING" install ) || { echo "openvpn install FAILED"; exit 1; }
  [ -x "$STAGING/usr/sbin/openvpn" ] || { echo "openvpn not staged"; exit 1; }
  assert_sysroot_only "$STAGING/usr/sbin/openvpn"
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/sbin/openvpn" --version | head -2 \
    || { echo "openvpn --version FAILED under sysroot loader"; exit 1; }
  echo "OPENVPN DONE"
  clean_src "openvpn-${OPENVPN_VER}"
}

step_dropbear() {
  [ -f "$SYSROOT/usr/include/zlib.h" ] || { echo "zlib.h missing from sysroot (Phase 4)"; exit 1; }
  unpack "dropbear-${DROPBEAR_VER}.tar.bz2" "dropbear-${DROPBEAR_VER}"
  cross_configure "dropbear-${DROPBEAR_VER}" --enable-bundled-libtom \
    --disable-utmp --disable-wtmp --disable-lastlog --disable-loginfunc
  ( cd "src/dropbear-${DROPBEAR_VER}" && make -j2 ) || { echo "dropbear make FAILED"; exit 1; }
  mkdir -p "$STAGING"
  ( cd "src/dropbear-${DROPBEAR_VER}" && make DESTDIR="$STAGING" install ) || { echo "dropbear install FAILED"; exit 1; }
  [ -x "$STAGING/usr/sbin/dropbear" ] || { echo "dropbear not staged"; exit 1; }
  [ -x "$STAGING/usr/bin/dbclient" ] || { echo "dbclient not staged"; exit 1; }
  [ -x "$STAGING/usr/bin/dropbearkey" ] || { echo "dropbearkey not staged"; exit 1; }
  assert_sysroot_only "$STAGING/usr/sbin/dropbear"
  assert_sysroot_only "$STAGING/usr/bin/dbclient"
  # Functional test: generate an ed25519 host key under the sysroot loader.
  rm -f /tmp/m3b-dropbear-testkey
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/bin/dropbearkey" \
    -t ed25519 -f /tmp/m3b-dropbear-testkey || { echo "dropbearkey FAILED under sysroot loader"; exit 1; }
  [ -s /tmp/m3b-dropbear-testkey ] || { echo "dropbearkey produced no key"; exit 1; }
  # (Do NOT print the key: it is binary and would corrupt the build log.)
  wc -c < /tmp/m3b-dropbear-testkey
  rm -f /tmp/m3b-dropbear-testkey
  echo "DROPBEAR DONE"
  clean_src "dropbear-${DROPBEAR_VER}"
}

step_wpa() {
  [ -f "$SYSROOT/usr/lib64/libnl-3.so.200" ] || { echo "libnl-3 missing — run libnl first"; exit 1; }
  unpack "wpa_supplicant-${WPA_VER}.tar.gz" "wpa_supplicant-${WPA_VER}"
  local wdir="src/wpa_supplicant-${WPA_VER}/wpa_supplicant"
  cp "$wdir/defconfig" "$wdir/.config"
  # No dbus in the sysroot: delete (not comment — `ifdef` is true even
  # for an empty definition) the dbus lines defconfig enables.
  sed -i '/^CONFIG_CTRL_IFACE_DBUS_NEW=y$/d;/^CONFIG_CTRL_IFACE_DBUS_INTRO=y$/d' "$wdir/.config"
  grep -q "CONFIG_CTRL_IFACE_DBUS" "$wdir/.config" && { echo "dbus lines still in .config"; exit 1; }
  # Upstream gap (verified in source, not assumed): the internal crypto
  # backend defines NO crypto_bignum_* / crypto_ec_* / crypto_ecdh_*
  # — only the OpenSSL and wolfSSL backends do (src/crypto/
  # crypto_openssl.c, crypto_wolfssl.c; the internal backend provides
  # only AES/SHA, crypto_mod_exp and crypto_dh_*). The defconfig
  # features that call them — SAE (WPA3-Personal), EAP-PWD, DPP and
  # OWE — therefore cannot link against the internal backend (M3b run 1:
  # undefined crypto_bignum_init/crypto_ec_get_prime/... from sae.c,
  # dragonfly.c, dpp.c, ieee802_11.c; M3b run 2: only OWE's
  # crypto_ecdh_* remained, from rsn_supp/wpa.c + ap/ieee802_11.c +
  # ap/sta_info.c). They are disabled here by commenting them out, so
  # `ifdef` is false: no WPA3-SAE, no EAP-PWD, no DPP, no OWE in this
  # build. This is a documented scope limit of the internal-TLS
  # decision (design doc M3 — WPA2-Personal + EAP-TLS/PEAP/TTLS all
  # work), not a stub. SAE + OWE need a real crypto backend
  # (OpenSSL/wolfSSL) — future decision, Phase 5 debt.
  sed -i 's/^CONFIG_SAE=y$/#CONFIG_SAE=y/;s/^CONFIG_EAP_PWD=y$/#CONFIG_EAP_PWD=y/;s/^CONFIG_DPP=y$/#CONFIG_DPP=y/;s/^CONFIG_DPP2=y$/#CONFIG_DPP2=y/;s/^CONFIG_OWE=y$/#CONFIG_OWE=y/' "$wdir/.config"
  grep -q "^CONFIG_SAE=y\|^CONFIG_EAP_PWD=y\|^CONFIG_DPP=y\|^CONFIG_DPP2=y\|^CONFIG_OWE=y" "$wdir/.config" && { echo "SAE/EAP-PWD/DPP/OWE still enabled in .config"; exit 1; }
  cat >> "$wdir/.config" <<'EOF'
CONFIG_TLS=internal
CONFIG_CRYPTO=internal
CONFIG_INTERNAL_LIBTOMMATH=y
EOF
  ( cd "$wdir" && make -j2 CC="$WRAP" ) || { echo "wpa_supplicant make FAILED"; exit 1; }
  mkdir -p "$STAGING/usr/sbin"
  for b in wpa_supplicant wpa_cli wpa_passphrase; do
    [ -x "$wdir/$b" ] || { echo "$b not built"; exit 1; }
    cp "$wdir/$b" "$STAGING/usr/sbin/$b"
    assert_sysroot_only "$STAGING/usr/sbin/$b"
  done
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/sbin/wpa_supplicant" -v \
    || { echo "wpa_supplicant -v FAILED under sysroot loader"; exit 1; }
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/sbin/wpa_cli" -v \
    || { echo "wpa_cli -v FAILED under sysroot loader"; exit 1; }
  echo "WPA DONE"
  clean_src "wpa_supplicant-${WPA_VER}"
}

step_verify() {
  echo "=== STAGED NETWORK TOOLS INVENTORY ==="
  ( cd "$STAGING" && find . -type f | sort )
  echo "=== LINKAGE + VERSION CHECKS ==="
  local fail=0
  for b in usr/sbin/nft sbin/ip usr/bin/wg usr/sbin/openvpn usr/sbin/dropbear usr/bin/dbclient usr/bin/dropbearkey usr/sbin/wpa_supplicant usr/sbin/wpa_cli usr/sbin/wpa_passphrase; do
    [ -x "$STAGING/$b" ] || { echo "MISSING staged binary: $b"; fail=1; continue; }
    assert_sysroot_only "$STAGING/$b" || fail=1
  done
  [ -x "$STAGING/sbin/tc" ] && assert_sysroot_only "$STAGING/sbin/tc"
  echo "--- versions (under sysroot loader) ---"
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/sbin/nft" --version
  "$LOADER" --library-path "$LOADPATH" "$STAGING/sbin/ip" -V
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/bin/wg" --version
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/sbin/openvpn" --version | head -1
  "$LOADER" --library-path "$LOADPATH" "$STAGING/usr/sbin/wpa_supplicant" -v
  [ "$fail" = 0 ] || { echo "VERIFY FAILED"; exit 1; }
  echo "NETWORK VERIFY DONE"
}

case "${1:-all}" in
  fetch)      step_fetch ;;
  libmnl)     step_libmnl ;;
  libnftnl)   step_libnftnl ;;
  libedit)    step_libedit ;;
  nftables)   step_nftables ;;
  libnl)      step_libnl ;;
  elfutils)   step_elfutils ;;
  iproute2)   step_iproute2 ;;
  wgtools)    step_wgtools ;;
  mbedtls)    step_mbedtls ;;
  libcapng)   step_libcapng ;;
  openvpn)    step_openvpn ;;
  dropbear)   step_dropbear ;;
  wpa)        step_wpa ;;
  verify)     step_verify ;;
  all)
    step_fetch
    step_libmnl
    step_libnftnl
    step_libedit
    step_nftables
    step_libnl
    step_elfutils
    step_iproute2
    step_wgtools
    step_mbedtls
    step_libcapng
    step_openvpn
    step_dropbear
    step_wpa
    step_verify
    echo "M3B-ALL-EXIT=0"
    ;;
  *) echo "usage: $0 fetch|libmnl|libnftnl|libedit|nftables|libnl|elfutils|iproute2|wgtools|mbedtls|libcapng|openvpn|dropbear|wpa|verify|all"; exit 1 ;;
esac
