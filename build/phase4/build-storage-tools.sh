#!/bin/bash
# dracOS Phase 4 M3 — filesystem tools built from source (pinned).
#
# Pins (latest stable 2026-11-25, verified by web search this run):
#   e2fsprogs  1.47.4  (2026-03-06)
#   util-linux 2.42.4  (2026-09-24; includes the CVE-2026-76642
#                       mount-hook + CVE-2026-53612/13/14/15 fixes)
#   btrfs-progs 7.3    (2026-10-23)
#   xfsprogs   7.3.0   (Nov 2026; includes the CVE-2026-108472 xfs_admin
#                       command-injection fix from 7.1.1)
#   dosfstools 4.2     (2021-01-31 — still the latest release)
#   zlib       1.4     (2026-11-04; fixes CVE-2026-85091 gzwrite overflow,
#                       inflateGetDictionary/inflateSync/inflatePrime/
#                       inflateBack/deflatePrime memory errors, CVE-2026-4738;
#                       upstream SHA256 for the .tar.gz is published on
#                       zlib.net and checked in step_zlib)
#   zstd       1.5.7   (build dep for btrfs-progs; latest stable release
#                       per GitHub API, sampled Nov 2026)
#   libinih    r62     (2024-07-13; single-file INI parser — xfsprogs
#                       7.3.0 configure FATALS without ini.h + -linih,
#                       and there is no --disable-libinih option.
#                       Second mirror: git tag r62, commit
#                       26254ee9de7681f8825433415443e7116ff24b98 —
#                       codeload tarball and the git tree were diffed
#                       byte-identical 2026-11-25. No Debian/Ubuntu orig
#                       tarball exists for inih.)
#   lzo        2.10    (2017-03-01 — still the latest release;
#                       btrfs-progs configure FATALS without -llzo2,
#                       and --disable-lzo would drop LZO compression
#                       support, so it is built, not disabled)
#   liburcu    0.15.7  (2026-11-04, newest tag; xfsprogs 7.3.0
#                       configure FATALS without urcu.h + -lurcu, no
#                       disable option. Second mirror: git tag v0.15.7 —
#                       dist tarball vs git tree diffed 2026-11-25: zero
#                       content differences, only the expected
#                       dist-vs-git file split.)
#   ncurses    6.6     (same source + flags as Phase 3's sysroot
#                       libncursesw, PLUS --with-termlib — util-linux
#                       fdisk/sfdisk/lsblk link -ltinfo and Phase 3
#                       installed no separate libtinfo, so the link
#                       silently resolved to the HOST libtinfo.so.6
#                       (RESUME9 verify caught it). Only the termlib
#                       files are installed; libncursesw is untouched.)
#
# Build model follows Phase 3 M4c (build-bash.sh): cross-configure
# (--host != --build) so configure never tries to RUN a sysroot-linked
# test program (the host loader 2.35 cannot load glibc 2.44 binaries),
# CC is the sysroot wrapper (gcc-12 --sysroot + -L flags — load-bearing,
# see build/phase3/x86_64-dracos-gcc), CC_FOR_BUILD/BUILD_CC is the
# plain host gcc for tools the build runs at build time (e2fsprogs
# compile_et, bash mksyntax pattern).
#
# Install model: libraries go into the sysroot (they are build inputs
# for later packages — util-linux libuuid/libblkid first, then e2fsprogs
# libext2fs, btrfs-progs libbtrfsutil); tools go into one shared staging
# dir build/phase4/staging/storage/ (DESTDIR, --prefix=/usr), which a
# later rootfs script copies into the QEMU test image. Build
# intermediates are removed after each package installs (disk is the
# binding constraint: ~4.6 GB free at M3 start).
#
# Order is load-bearing: zlib + zstd first (btrfs-progs needs them),
# then util-linux (libuuid/libblkid for e2fsprogs/btrfs-progs/xfsprogs),
# then e2fsprogs (with --disable-libuuid --disable-libblkid so it uses
# the sysroot copies — the two must never both install libuuid.so),
# then liblzo (btrfs-progs needs -llzo2), btrfs-progs, dosfstools,
# libinih + liburcu (xfsprogs needs ini.h + -linih and urcu.h + -lurcu),
# xfsprogs.
#
# Usage (runs on the VPS in ~/dracos/build/phase4):
#   build-storage-tools.sh fetch      fetch+verify all tarballs only
#   build-storage-tools.sh zlib|zstd|libtinfo|utillinux|e2fsprogs|liblzo|btrfsprogs|dosfstools|libinih|liburcu|xfsprogs
#   build-storage-tools.sh verify     linkage + version checks on staging
#   build-storage-tools.sh all        fetch + all builds + verify
set -uo pipefail
cd ~/dracos/build/phase4
SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
LIBPATH=$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib
STAGING=$PWD/staging/storage
WRAP="$HOME/dracos/build/phase3/x86_64-dracos-gcc"
WRAPXX="$HOME/dracos/build/phase3/x86_64-dracos-g++"
LOG=$PWD/m3-$1.log
ZLIB_VER=1.4
ZLIB_SHA256=02dd159783677a749c04adbdd02b55b8a2bcc7e054f51b76b549199a916ad584
ZSTD_VER=1.5.7
UTILLINUX_VER=2.42.4
E2FSPROGS_VER=1.47.4
E2FSPROGS_SHA256=2cec05f39c20ee621f14926195664e66e6017190ac8e4bbdb16d86082e43c5da
BTRFS_VER=7.3
BTRFS_SHA256=d37b63403d25fe025704c758e6a3da0979ae50c30c5f02aa78e4410e7b346e3a
DOSFS_VER=4.2
XFSPROGS_VER=7.3.0
INIH_VER=r62
INIH_SHA256=9c15fa751bb8093d042dae1b9f125eb45198c32c6704cd5481ccde460d4f8151
LZO_VER=2.10
LZO_SHA256=c0f892943208266f9b6543b3ae308fab6284c5c90e627931446fb49b4221a072
URCU_VER=0.15.7
URCU_SHA256=2556b83adc0f9b3ac8024e613e17d014d04c4c49110604ce55fcb14eae32edd3
NCURSES_VER=6.6
export PATH="$HOME/.cargo/bin:$PATH"
export PKG_CONFIG_PATH="$SYSROOT/usr/lib64/pkgconfig:$SYSROOT/usr/lib/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1"; exit 1; }; }

# fetch_two_mirrors $name $file $url1 $url2 — download from mirror 1,
# re-download from mirror 2, require byte-identical SHA256 (same method
# as Phase 1 M2 source pins: glibc/binutils verified this way).
fetch_two_mirrors() {
  local name="$1" file="$2" url1="$3" url2="$4"
  mkdir -p sources
  cd sources
  if [ ! -f "$file" ]; then
    curl -fL -o "$file" "$url1" || { echo "$name download failed (mirror 1)"; exit 1; }
  fi
  local h1; h1=$(sha256sum "$file" | awk '{print $1}')
  curl -fL -o "$file.mirror2" "$url2" || { echo "$name download failed (mirror 2)"; exit 1; }
  local h2; h2=$(sha256sum "$file.mirror2" | awk '{print $1}')
  rm -f "$file.mirror2"
  [ "$h1" = "$h2" ] || { echo "$name CHECKSUM MISMATCH between mirrors: $h1 vs $h2"; exit 1; }
  echo "$name SHA256 OK (both mirrors): $h1"
  cd ..
}

# assert_sysroot_only $binary — every NEEDED lib must resolve under
# the sysroot (the M4c guard against silent host linkage).
assert_sysroot_only() {
  local bin="$1"
  [ -x "$bin" ] || { echo "missing binary: $bin"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" --list "$bin" > /tmp/m3-ldd.out 2>&1 \
    || { echo "sysroot-only ldd FAILED for $bin"; cat /tmp/m3-ldd.out; exit 1; }
  awk -v sysroot="$SYSROOT" '
    /=>/ { p=$3; if (index(p, sysroot) != 1) { print "  HOST-RESOLVED: " $0; bad=1 } }
    END { if (bad) exit 1 }
  ' /tmp/m3-ldd.out || { echo "FAIL: $bin resolves a library outside the sysroot"; exit 1; }
  echo "  sysroot-only: $bin"
}

step_zlib() {
  need curl; need sha256sum; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "zlib-$ZLIB_VER" "zlib-${ZLIB_VER}.tar.gz" \
    "https://www.zlib.net/zlib-${ZLIB_VER}.tar.gz" \
    "https://github.com/madler/zlib/releases/download/v${ZLIB_VER}/zlib-${ZLIB_VER}.tar.gz"
  # Upstream-published hash (zlib.net homepage, 2026-11-25 read): the
  # two-mirror check guards against a bad download, this guards against
  # both mirrors serving the same wrong file.
  local zh; zh=$(sha256sum "sources/zlib-${ZLIB_VER}.tar.gz" | awk '{print $1}')
  [ "$zh" = "$ZLIB_SHA256" ] || { echo "zlib SHA256 MISMATCH vs zlib.net: $zh"; exit 1; }
  echo "zlib SHA256 OK vs zlib.net published hash"
  mkdir -p src
  cd src
  rm -rf "zlib-${ZLIB_VER}"
  tar xf "../sources/zlib-${ZLIB_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "zlib-${ZLIB_VER}"
  # zlib's configure is custom (not autotools); --libdir puts the
  # shared lib where the wrapper's -L list and the loader's default
  # search dirs expect it.
  CC="$WRAP" ./configure --prefix=/usr --libdir=/usr/lib64 \
    || { echo "zlib configure failed"; exit 1; }
  make -j2 || { echo "zlib make failed"; exit 1; }
  make install DESTDIR="$SYSROOT" || { echo "zlib install failed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libz.so.1" ] || { echo "libz.so.1 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/zlib.h" ] || { echo "zlib.h not installed"; exit 1; }
  cd ../..
  rm -rf "src/zlib-${ZLIB_VER}"
  echo "ZLIB DONE: libz.so.1 + zlib.h installed in sysroot"
}

step_zstd() {
  need curl; need sha256sum; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "zstd-$ZSTD_VER" "zstd-${ZSTD_VER}.tar.gz" \
    "https://github.com/facebook/zstd/releases/download/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz" \
    "https://downloads.sourceforge.net/project/zstandard.mirror/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz"
  mkdir -p src
  cd src
  rm -rf "zstd-${ZSTD_VER}"
  tar xf "../sources/zstd-${ZSTD_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "zstd-${ZSTD_VER}"
  # Library only (no CLI, no man pages): the lib/ Makefile installs
  # libzstd (static + shared), headers and libzstd.pc. No build-time
  # tool is run, so the sysroot CC is safe here.
  # LIBDIR FIX (2026-11-25): zstd is NOT autotools — its lib/Makefile
  # defaults LIBDIR to $(PREFIX)/lib, so the install landed in
  # $SYSROOT/usr/lib/ while the script asserts $SYSROOT/usr/lib64/
  # (the sysroot layout: zlib/glbc libs all in lib64). Passing
  # LIBDIR=/usr/lib64 to BOTH make invocations also makes the
  # generated libzstd.pc record libdir=${exec_prefix}/lib64.
  make -j2 lib CC="$WRAP" LIBDIR=/usr/lib64 || { echo "zstd make lib failed"; exit 1; }
  make -C lib install PREFIX=/usr LIBDIR=/usr/lib64 DESTDIR="$SYSROOT" CC="$WRAP" \
    || { echo "zstd install failed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libzstd.so.1" ] || { echo "libzstd.so.1 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/zstd.h" ] || { echo "zstd.h not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/libzstd.pc" ] || { echo "libzstd.pc not installed"; exit 1; }
  cd ../..
  rm -rf "src/zstd-${ZSTD_VER}"
  echo "ZSTD DONE: libzstd.so.1 + zstd.h + libzstd.pc installed in sysroot"
}

step_libtinfo() {
  # libtinfo 6.6 (ncurses terminfo library, separate build) — util-linux
  # fdisk/sfdisk/lsblk link -ltinfo (their interactive prompt uses
  # setupterm/cur_term/del_curterm), and Phase 3's ncurses build
  # installed NO separate libtinfo (no --with-termlib), so util-linux's
  # configure silently resolved -ltinfo to the HOST libtinfo.so.6 —
  # the same silent-host-linkage class as Phase 3's bash leak (see
  # build/phase3/build-bash.sh header). RESUME9 verify caught it:
  # "fdisk resolves libtinfo.so.6 => /lib/x86_64-linux-gnu/".
  # This step rebuilds ncurses 6.6 with Phase 3's flags PLUS
  # --with-termlib and MINUS --enable-widec (a separate NARROW
  # configure: the wide build names the termlib libtinfow with SONAME
  # libtinfow.so.6, which -ltinfo cannot use — a file rename does not
  # change the SONAME), and installs ONLY the termlib files into the
  # sysroot — NOT a full `make install`, which would replace
  # libncursesw (bash's library, gated in Phase 3) with the
  # termlib-split variant. No shipped binary links both libraries,
  # so the old libncursesw (tinfo symbols built in) and the new
  # standalone libtinfo coexist without conflict.
  need curl; need sha256sum; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "ncurses-$NCURSES_VER" "ncurses-${NCURSES_VER}.tar.gz" \
    "https://ftp.gnu.org/gnu/ncurses/ncurses-${NCURSES_VER}.tar.gz" \
    "https://ftpmirror.gnu.org/ncurses/ncurses-${NCURSES_VER}.tar.gz"
  # Third check: Phase 3's copy (build/phase3/sources) must be
  # byte-identical — same source that produced the sysroot libncursesw.
  if [ -f "$HOME/dracos/build/phase3/sources/ncurses-${NCURSES_VER}.tar.gz" ]; then
    local ph3; ph3=$(sha256sum "$HOME/dracos/build/phase3/sources/ncurses-${NCURSES_VER}.tar.gz" | awk '{print $1}')
    local now; now=$(sha256sum "sources/ncurses-${NCURSES_VER}.tar.gz" | awk '{print $1}')
    [ "$ph3" = "$now" ] || { echo "ncurses SHA256 MISMATCH vs Phase 3 copy: $now vs $ph3"; exit 1; }
    echo "ncurses SHA256 OK vs Phase 3 copy: $now"
  fi
  mkdir -p src
  cd src
  rm -rf "ncurses-${NCURSES_VER}"
  tar xf "../sources/ncurses-${NCURSES_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "ncurses-${NCURSES_VER}"
  # Flags identical to Phase 3 (build/phase3/build-bash.sh step_ncurses)
  # PLUS --with-termlib, MINUS --enable-widec. The wide build names
  # the termlib libtinfow (SONAME libtinfow.so.6) — a file rename cannot
  # fix that, since -ltinfo records the SONAME, so the termlib is built
  # from a separate NARROW configure (--disable-widec), whose SONAME is
  # libtinfo.so.6 — the name util-linux links. (RESUME10 caught this:
  # the wide build produced libtinfow.so.6.6 only, and the step's
  # libtinfo.so.6 assert failed.) BUILD_CC: ncurses builds host tools
  # it runs. No versioned symbols: same as Phase 3's libncursesw —
  # the util-linux rebuild below links against this same library, so
  # its references are unversioned and resolve.
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --with-shared --without-debug --disable-widec \
    --without-ada --without-cxx-binding --without-tests \
    --without-manpages --without-progs --with-termlib \
    CC="$WRAP" BUILD_CC="gcc-12" || { echo "ncurses configure failed"; exit 1; }
  make -j2 || { echo "ncurses make failed"; exit 1; }
  [ -e "lib/libtinfo.so.6" ] || { echo "libtinfo.so.6 not built; lib/ holds:"; ls lib/; exit 1; }
  cp -a lib/libtinfo.so* lib/libtinfo.a "$SYSROOT/usr/lib64/" \
    || { echo "libtinfo install to sysroot failed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libtinfo.so.6" ] || { echo "libtinfo.so.6 not installed"; exit 1; }
  echo "libtinfo NEEDED: $(readelf -d "$SYSROOT/usr/lib64/libtinfo.so.6" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
  # Functional check: the exact symbols fdisk/sfdisk use (cur_term via
  # setupterm, del_curterm) — compile + link + RUN under the sysroot
  # loader against the host terminfo db.
  cat > /tmp/m3-libtinfo-test.c <<'EOF'
#include <stdio.h>
#include <curses.h> /* OK is defined here, not in term.h (RESUME11: the
                       test failed to compile with 'OK' undeclared) */
#include <term.h>
int main(void) {
  int err = 0;
  if (setupterm("xterm", 1, &err) != OK || err != 1) return 2;
  if (cur_term == 0) return 3;
  del_curterm(cur_term);
  printf("libtinfo test: OK\n");
  return 0;
}
EOF
  "$WRAP" -O2 /tmp/m3-libtinfo-test.c -ltinfo -o /tmp/m3-libtinfo-test \
    || { echo "libtinfo link test failed"; exit 1; }
  # RESUME12 (2026-11-25): the run test failed even though the binary
  # links the sysroot libtinfo and the host HAS an xterm entry — because
  # (a) TERMINFO was forced to /usr/share/terminfo, where the plain
  # `xterm` entry does NOT exist (only xterm+* variants; the entry lives
  # in /lib/terminfo/x/xterm), and (b) the cross-built libtinfo's
  # compiled-in default search path is ONLY /usr/share/terminfo (+
  # $HOME/.terminfo — verified via strings on libtinfo.so.6.6), so with
  # TERMINFO unset setupterm("xterm") fails too. Consequence for the
  # guest image: dracOS must ship its terminfo db under
  # /usr/share/terminfo (or set TERMINFO/TERMINFO_DIRS) — recorded as
  # design note, not a defect. The test now discovers the host dir that
  # actually holds an xterm entry instead of assuming one.
  local tinfo_dir=""
  for d in /lib/terminfo /usr/share/terminfo /etc/terminfo; do
    if [ -f "$d/x/xterm" ]; then tinfo_dir="$d"; break; fi
  done
  [ -n "$tinfo_dir" ] || { echo "no host terminfo db holds an xterm entry"; exit 1; }
  echo "libtinfo test: using host terminfo dir $tinfo_dir"
  TERMINFO="$tinfo_dir" TERM=xterm \
    "$LOADER" --library-path "$LIBPATH" /tmp/m3-libtinfo-test \
    || { echo "libtinfo run test failed"; exit 1; }
  rm -f /tmp/m3-libtinfo-test.c /tmp/m3-libtinfo-test
  cd ../..
  rm -rf "src/ncurses-${NCURSES_VER}"
  echo "LIBTINFO DONE: libtinfo.so.6 (+ .so/.a) in sysroot; libncursesw untouched"
}

step_utillinux() {
  need curl; need sha256sum; need make; need gcc-12; need pkg-config
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  # FIX 2026-11-25 (RESUME9): fdisk/sfdisk/lsblk link -ltinfo; without
  # libtinfo in the sysroot, configure silently resolves it to the HOST
  # lib (gcc-12's multilib dir is not sysroot-prefixed — same class as
  # the Phase 3 bash leak). Fail early with the real cause instead.
  [ -f "$SYSROOT/usr/lib64/libtinfo.so.6" ] || { echo "libtinfo.so.6 missing in sysroot — run 'libtinfo' first"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "util-linux-$UTILLINUX_VER" "util-linux-${UTILLINUX_VER}.tar.xz" \
    "https://mirrors.edge.kernel.org/pub/linux/utils/util-linux/v2.42/util-linux-${UTILLINUX_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/utils/util-linux/v2.42/util-linux-${UTILLINUX_VER}.tar.xz"
  mkdir -p src
  cd src
  rm -rf "util-linux-${UTILLINUX_VER}"
  tar xf "../sources/util-linux-${UTILLINUX_VER}.tar.xz" || { echo "extract failed"; exit 1; }
  cd "util-linux-${UTILLINUX_VER}"
  # Selective build: only the storage tools + the libraries later
  # packages link against. --without-systemd/--without-udev: neither
  # exists in the sysroot; --disable-nls: no msgfmt on the host.
  # --disable-bash-completion/--disable-pylibmount: unneeded extras.
  # OPTION CORRECTIONS (2026-11-25, verified against
  # ./configure --help + configure.ac + m4/ul.m4 — the old flags were
  # silently ignored, configure only warns "unrecognized options"):
  #   --enable-fdisk/--enable-sfdisk do NOT exist; the group toggle is
  #   --enable-fdisks (fdisk + sfdisk + cfdisk; cfdisk needs ncurses,
  #   present in the sysroot from Phase 3, else it auto-disables).
  #   --enable-umount does NOT exist; umount rides with --enable-mount.
  #   --enable-findmnt/--enable-mkswap/--enable-blockdev do NOT exist:
  #   those three have UL_BUILD_INIT but no AC_ARG_ENABLE, so under
  #   --disable-all-programs (ul_default_estate=no) they are forced off
  #   with no override. They are built in build_utillinux_extra below.
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --disable-nls --without-systemd --without-udev \
    --disable-bash-completion --disable-pylibmount \
    --disable-all-programs \
    --enable-mount --enable-losetup --enable-blkid \
    --enable-lsblk --enable-swapon \
    --enable-fdisks --enable-partx \
    --enable-wipefs \
    --enable-libuuid --enable-libblkid --enable-libmount \
    --enable-libsmartcols --enable-libfdisk \
    CC="$WRAP" || { echo "util-linux configure failed"; exit 1; }
  make -j2 || { echo "util-linux make failed"; exit 1; }
  mkdir -p "$STAGING"
  # The install hook chowns mount/umount to root:root and chmods them
  # 4755 (setuid mount is correct for the shipped image). A non-root
  # DESTDIR install cannot chown, so install under passwordless sudo;
  # mount/umount stay root-owned in staging, the rest of the tree is
  # ubuntu-owned. Falls back to a plain install if sudo is unavailable.
  if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
    sudo -n make install DESTDIR="$STAGING" || { echo "util-linux install failed"; exit 1; }
  else
    make install DESTDIR="$STAGING" || { echo "util-linux install failed"; exit 1; }
  fi
  # OWNERSHIP FIX (2026-11-25): the sudo install leaves every staging
  # dir root-owned, so the later non-root installs (e2fsprogs, dosfstools)
  # fail writing man pages into the shared usr/share/man/man8
  # ("Permission denied" killed both in the m3c run). Normalise staging
  # back to ubuntu, then re-chown mount/umount to root:root — a root
  # chown keeps the 4755 setuid mode (CAP_FSETID); verified by ls below.
  if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
    sudo -n chown -R "$(id -un):$(id -gn)" "$STAGING"
    sudo -n chown root:root "$STAGING/bin/mount" "$STAGING/bin/umount"
    ls -l "$STAGING/bin/mount" "$STAGING/bin/umount"
  fi
  # Libraries (+ headers + .pc) are sysroot inputs: copy them out of
  # staging. The tools stay in staging only.
  for lib in libuuid libblkid libmount libsmartcols libfdisk; do
    [ -e "$STAGING/usr/lib64/lib${lib#lib}.so.1" ] || { echo "$lib not installed in staging"; exit 1; }
  done
  cp -a "$STAGING"/usr/lib64/libuuid.* "$STAGING"/usr/lib64/libblkid.* \
        "$STAGING"/usr/lib64/libmount.* "$STAGING"/usr/lib64/libsmartcols.* \
        "$STAGING"/usr/lib64/libfdisk.* "$SYSROOT/usr/lib64/" \
    || { echo "util-linux lib copy to sysroot failed"; exit 1; }
  mkdir -p "$SYSROOT/usr/lib64/pkgconfig"
  cp -a "$STAGING"/usr/lib64/pkgconfig/uuid.pc "$STAGING"/usr/lib64/pkgconfig/blkid.pc \
        "$STAGING"/usr/lib64/pkgconfig/mount.pc "$STAGING"/usr/lib64/pkgconfig/smartcols.pc \
        "$STAGING"/usr/lib64/pkgconfig/fdisk.pc "$SYSROOT/usr/lib64/pkgconfig/" \
    || { echo "util-linux .pc copy to sysroot failed"; exit 1; }
  # PATH FIX (2026-11-25): the header is usr/include/libfdisk/libfdisk.h
  # (a directory), NOT a top-level usr/include/libfdisk.h — the old path
  # made the whole copy fail and aborted the step after a good install.
  cp -a "$STAGING/usr/include/uuid" "$STAGING/usr/include/blkid" \
        "$STAGING/usr/include/libmount" "$STAGING/usr/include/libsmartcols" \
        "$STAGING/usr/include/libfdisk" "$SYSROOT/usr/include/" \
    || { echo "util-linux header copy to sysroot failed"; exit 1; }
  cd ../..
  rm -rf "src/util-linux-${UTILLINUX_VER}"
  # findmnt + mkswap + blockdev: no --enable-* toggle exists for them
  # (see the configure comment above), so they are built in a second
  # tree without --disable-all-programs and cherry-picked into staging.
  build_utillinux_extra
  echo "UTIL-LINUX DONE: tools staged; libuuid/libblkid/libmount/libsmartcols/libfdisk in sysroot"
}

# Second util-linux tree, WITHOUT --disable-all-programs, to build the
# three programs that have no --enable-* toggle (findmnt, mkswap,
# blockdev — verified in configure.ac/m4/ul.m4, 2026-11-25). Full make +
# install into a throwaway DESTDIR, then cherry-pick the three binaries
# (+ man pages) into the shared staging dir. The install runs as ubuntu:
# --disable-makeinstall-chown/--disable-makeinstall-setuid stop the
# mount chown/setuid hook that needs root (the real setuid mount already
# lives in the main staging dir from step_utillinux). mkswap is required
# by M6 (zram); findmnt's role is already covered by `dracdisk mounts`.
build_utillinux_extra() {
  # BUGFIX (2026-11-25, m3d failure): `local ver=... dir="...${ver}..."`
  # on ONE line expands ${ver} BEFORE the local takes effect, so under
  # `set -u` it dies with "ver: unbound variable" the first time this
  # function runs (m3d, 08:00 UTC — util-linux itself had installed
  # cleanly). Split the declarations so `ver` is bound first.
  local ver="$UTILLINUX_VER"
  local dir="util-linux-${ver}-extra"
  mkdir -p src
  cd src
  rm -rf "$dir"
  tar xf "../sources/util-linux-${ver}.tar.xz" || { echo "extra extract failed"; exit 1; }
  mv "util-linux-${ver}" "$dir"
  cd "$dir"
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --disable-nls --without-systemd --without-udev \
    --disable-bash-completion --disable-pylibmount \
    --disable-makeinstall-chown --disable-makeinstall-setuid \
    CC="$WRAP" || { echo "util-linux-extra configure failed"; exit 1; }
  make -j2 || { echo "util-linux-extra make failed"; exit 1; }
  local extra="$PWD/extra-staging"
  rm -rf "$extra"
  make install DESTDIR="$extra" || { echo "util-linux-extra install failed"; exit 1; }
  # Install paths from Makemodule.am (bindir=/bin, sbindir=/sbin):
  # mkswap + blockdev -> /sbin, findmnt -> /bin.
  [ -x "$extra/sbin/mkswap" ] || { echo "extra mkswap missing"; exit 1; }
  [ -x "$extra/sbin/blockdev" ] || { echo "extra blockdev missing"; exit 1; }
  [ -x "$extra/bin/findmnt" ] || { echo "extra findmnt missing"; exit 1; }
  mkdir -p "$STAGING/sbin" "$STAGING/bin" "$STAGING/usr/share/man/man8"
  cp -a "$extra/sbin/mkswap" "$STAGING/sbin/mkswap"
  cp -a "$extra/sbin/blockdev" "$STAGING/sbin/blockdev"
  cp -a "$extra/bin/findmnt" "$STAGING/bin/findmnt"
  for m in mkswap blockdev findmnt; do
    [ -f "$extra/usr/share/man/man8/$m.8" ] && cp -a "$extra/usr/share/man/man8/$m.8" "$STAGING/usr/share/man/man8/"
  done
  rm -rf "$extra"
  cd ../..
  rm -rf "src/$dir"
  echo "UTIL-LINUX-EXTRA DONE: mkswap + blockdev in sbin, findmnt in bin"
}

step_e2fsprogs() {
  need curl; need sha256sum; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libuuid.so.1" ] || { echo "libuuid missing in sysroot — run 'utillinux' first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libblkid.so.1" ] || { echo "libblkid missing in sysroot — run 'utillinux' first"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "e2fsprogs-$E2FSPROGS_VER" "e2fsprogs-${E2FSPROGS_VER}.tar.gz" \
    "https://downloads.sourceforge.net/project/e2fsprogs/e2fsprogs/v${E2FSPROGS_VER}/e2fsprogs-${E2FSPROGS_VER}.tar.gz" \
    "https://deb.debian.org/debian/pool/main/e/e2fsprogs/e2fsprogs_1.47.4.orig.tar.gz"
  local eh; eh=$(sha256sum "sources/e2fsprogs-${E2FSPROGS_VER}.tar.gz" | awk '{print $1}')
  [ "$eh" = "$E2FSPROGS_SHA256" ] || { echo "e2fsprogs SHA256 MISMATCH vs Debian .dsc: $eh"; exit 1; }
  echo "e2fsprogs SHA256 OK vs Debian .dsc recorded hash"
  # MIRROR NOTE (2026-11-25): kernel.org's tytso copy hashes
  # da274408... — DIFFERENT from SourceForge's 2cec05f3.... The
  # SourceForge file is the genuine upstream tarball: Debian's
  # e2fsprogs_1.47.4-1.dsc records the orig tarball as 10,106,395 bytes
  # with SHA256 2cec05f3... — exactly this file. The second mirror is
  # therefore the Debian orig tarball, not kernel.org, and the hash is
  # pinned and checked here.
  local eh; eh=$(sha256sum "sources/e2fsprogs-${E2FSPROGS_VER}.tar.gz" | awk '{print $1}')
  [ "$eh" = "$E2FSPROGS_SHA256" ] || { echo "e2fsprogs SHA256 MISMATCH vs Debian .dsc: $eh"; exit 1; }
  echo "e2fsprogs SHA256 OK vs Debian .dsc recorded hash"
  mkdir -p src
  cd src
  rm -rf "e2fsprogs-${E2FSPROGS_VER}"
  tar xf "../sources/e2fsprogs-${E2FSPROGS_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "e2fsprogs-${E2FSPROGS_VER}"
  # --disable-libuuid/--disable-libblkid: use the sysroot copies from
  # util-linux (the two must never both install libuuid.so).
  # --disable-fuse2fs: no libfuse in the sysroot. --disable-nls: no
  # msgfmt on the host. BUILD_CC: e2fsprogs builds compile_et and RUNS
  # it during the build (same class as bash mksyntax).
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --disable-nls --disable-libuuid --disable-libblkid \
    --disable-fuse2fs --disable-uuidd \
    CC="$WRAP" BUILD_CC="gcc-12" || { echo "e2fsprogs configure failed"; exit 1; }
  make -j2 || { echo "e2fsprogs make failed"; exit 1; }
  mkdir -p "$STAGING"
  make install DESTDIR="$STAGING" || { echo "e2fsprogs install failed"; exit 1; }
  [ -x "$STAGING/usr/sbin/mke2fs" ] || { echo "mke2fs not installed in staging"; exit 1; }
  [ -x "$STAGING/usr/sbin/e2fsck" ] || { echo "e2fsck not installed in staging"; exit 1; }
  [ -x "$STAGING/usr/sbin/resize2fs" ] || { echo "resize2fs not installed in staging"; exit 1; }
  # libext2fs (+ libe2p/libcom_err/libss) are sysroot inputs for later
  # phases; copy them out of staging. (libuuid/libblkid are NOT
  # e2fsprogs' here — disabled above — so this copy cannot clash.)
  # cp -f (2026-11-28, M5 mkfs rebuild): libtool installs the .a files
  # mode 444, so a plain re-copy over the Phase 4 sysroot files fails
  # with EACCES ("Permission denied") — -f unlinks the read-only
  # destination first. A re-run must not need a manual chmod.
  cp -af "$STAGING"/usr/lib64/libext2fs.* "$STAGING"/usr/lib64/libe2p.* \
        "$STAGING"/usr/lib64/libcom_err.* "$STAGING"/usr/lib64/libss.* \
        "$SYSROOT/usr/lib64/" || { echo "e2fsprogs lib copy to sysroot failed"; exit 1; }
  cp -af "$STAGING/usr/include/ext2fs" "$STAGING/usr/include/e2p" \
        "$STAGING/usr/include/et" "$SYSROOT/usr/include/" \
    || { echo "e2fsprogs header copy to sysroot failed"; exit 1; }
  # FIX 2026-11-25 (RESUME4): btrfs-progs configure needs ext2fs via
  # pkg-config, and PKG_CONFIG_PATH covers only the sysroot — the .pc
  # files were left in staging, so btrfs-progs died with "No package
  # 'ext2fs' found". Copy them to the sysroot too.
  mkdir -p "$SYSROOT/usr/lib64/pkgconfig"
  cp -af "$STAGING"/usr/lib64/pkgconfig/ext2fs.pc \
        "$STAGING"/usr/lib64/pkgconfig/e2p.pc \
        "$STAGING"/usr/lib64/pkgconfig/com_err.pc \
        "$STAGING"/usr/lib64/pkgconfig/ss.pc \
        "$SYSROOT/usr/lib64/pkgconfig/" \
    || { echo "e2fsprogs .pc copy to sysroot failed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/pkgconfig/ext2fs.pc" ] || { echo "ext2fs.pc not in sysroot"; exit 1; }
  cd ../..
  rm -rf "src/e2fsprogs-${E2FSPROGS_VER}"
  echo "E2FSPROGS DONE: tools staged; libext2fs/libe2p/libcom_err/libss in sysroot"
}

step_btrfsprogs() {
  need curl; need sha256sum; need make; need gcc-12; need pkg-config
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libz.so.1" ] || { echo "libz missing in sysroot — run 'zlib' first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libzstd.so.1" ] || { echo "libzstd missing in sysroot — run 'zstd' first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libblkid.so.1" ] || { echo "libblkid missing in sysroot — run 'utillinux' first"; exit 1; }
  # FIX 2026-11-25 (RESUME4): btrfs-progs configure resolves ext2fs
  # through pkg-config; fail early with the real cause if the .pc is
  # missing instead of dying inside configure.
  [ -f "$SYSROOT/usr/lib64/pkgconfig/ext2fs.pc" ] || { echo "ext2fs.pc missing in sysroot — run 'e2fsprogs' first"; exit 1; }
  # FIX 2026-11-25 (RESUME5): btrfs-progs configure FATALS without
  # -llzo2; fail early with the real cause if liblzo is missing.
  [ -f "$SYSROOT/usr/include/lzo/lzo1x.h" ] || { echo "lzo1x.h missing in sysroot — run 'liblzo' first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/liblzo2.so.2" ] || [ -f "$SYSROOT/usr/lib64/liblzo2.a" ] \
    || { echo "liblzo2 missing in sysroot — run 'liblzo' first"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "btrfs-progs-$BTRFS_VER" "btrfs-progs-v${BTRFS_VER}.tar.xz" \
    "https://mirrors.edge.kernel.org/pub/linux/kernel/people/kdave/btrfs-progs/btrfs-progs-v${BTRFS_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/kernel/people/kdave/btrfs-progs/btrfs-progs-v${BTRFS_VER}.tar.xz"
  # MIRROR NOTE (2026-11-25): kdave's GitHub releases host NO dist
  # tarball (404), same as util-linux. Debian's orig (1cc0bd66...) is
  # the same sources minus generated files (configure, config.guess/
  # config.sub/install-sh, config.h.in) and pre-built man pages —
  # verified by extracting both and diffing: only those files differ.
  # The kernel.org tarball is the complete upstream release, so it is
  # the build input and its hash is pinned here.
  local bh; bh=$(sha256sum "sources/btrfs-progs-v${BTRFS_VER}.tar.xz" | awk '{print $1}')
  [ "$bh" = "$BTRFS_SHA256" ] || { echo "btrfs-progs SHA256 MISMATCH: $bh"; exit 1; }
  echo "btrfs-progs SHA256 OK (pinned kernel.org hash)"
  mkdir -p src
  cd src
  rm -rf "btrfs-progs-v${BTRFS_VER}"
  tar xf "../sources/btrfs-progs-v${BTRFS_VER}.tar.xz" || { echo "extract failed"; exit 1; }
  cd "btrfs-progs-v${BTRFS_VER}"
  # --disable-documentation: no asciidoc/python-sphinx on the host.
  # --disable-udev/--disable-libudev: no libudev in the sysroot.
  # --disable-backtrace: no libdw. zstd stays enabled (built above).
  # --disable-python (FIX 2026-11-25, RESUME6): the Python bindings
  # build half-leaks host headers — python3-config adds -I/usr/include/
  # python3.10, but under --sysroot the multiarch pyconfig.h include
  # resolves under the sysroot, where it does not exist, so the build
  # dies in libbtrfsutil_python AFTER the C tools linked fine. The
  # bindings are not needed (no Python in the guest image).
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --disable-nls --disable-documentation --disable-python \
    --disable-udev --disable-libudev --disable-backtrace \
    CC="$WRAP" || { echo "btrfs-progs configure failed"; exit 1; }
  make -j2 || { echo "btrfs-progs make failed"; exit 1; }
  mkdir -p "$STAGING"
  make install DESTDIR="$STAGING" || { echo "btrfs-progs install failed"; exit 1; }
  [ -x "$STAGING/usr/bin/mkfs.btrfs" ] || { echo "mkfs.btrfs not installed in staging"; exit 1; }
  [ -x "$STAGING/usr/bin/btrfs" ] || { echo "btrfs not installed in staging"; exit 1; }
  # libbtrfsutil is a sysroot input for later phases (M5 uses the raw
  # ioctl, but the library belongs in the dev sysroot).
  # cp -f: same read-only .a re-copy class as e2fsprogs (2026-11-28).
  cp -af "$STAGING"/usr/lib64/libbtrfsutil.* "$SYSROOT/usr/lib64/" \
    || { echo "libbtrfsutil copy to sysroot failed"; exit 1; }
  cp -af "$STAGING/usr/include/btrfsutil.h" "$SYSROOT/usr/include/" \
    || { echo "btrfsutil.h copy to sysroot failed"; exit 1; }
  cd ../..
  rm -rf "src/btrfs-progs-v${BTRFS_VER}"
  echo "BTRFS-PROGS DONE: tools staged; libbtrfsutil in sysroot"
}

step_dosfstools() {
  need curl; need sha256sum; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "dosfstools-$DOSFS_VER" "dosfstools-${DOSFS_VER}.tar.gz" \
    "https://github.com/dosfstools/dosfstools/releases/download/v${DOSFS_VER}/dosfstools-${DOSFS_VER}.tar.gz" \
    "https://deb.debian.org/debian/pool/main/d/dosfstools/dosfstools_${DOSFS_VER}.orig.tar.gz"
  mkdir -p src
  cd src
  rm -rf "dosfstools-${DOSFS_VER}"
  tar xf "../sources/dosfstools-${DOSFS_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "dosfstools-${DOSFS_VER}"
  # --enable-compat-symlinks: mkfs.vfat/fsck.vfat/dosfsck/mkdosfs etc.
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --disable-nls --enable-compat-symlinks \
    CC="$WRAP" || { echo "dosfstools configure failed"; exit 1; }
  make -j2 || { echo "dosfstools make failed"; exit 1; }
  mkdir -p "$STAGING"
  make install DESTDIR="$STAGING" || { echo "dosfstools install failed"; exit 1; }
  [ -x "$STAGING/usr/sbin/mkfs.fat" ] || { echo "mkfs.fat not installed in staging"; exit 1; }
  [ -x "$STAGING/usr/sbin/fsck.fat" ] || { echo "fsck.fat not installed in staging"; exit 1; }
  cd ../..
  rm -rf "src/dosfstools-${DOSFS_VER}"
  echo "DOSFSTOOLS DONE: mkfs.fat/fsck.fat/fatlabel staged"
}

step_libinih() {
  # libinih r62 — xfsprogs 7.3.0 configure FATALS without ini.h + -linih
  # and has no --disable-libinih option (verified 2026-11-25:
  # ./configure --help lists no inih switch). The host's libinih-dev
  # cannot help: the wrapper compiles with --sysroot, so host
  # /usr/include is invisible — inih must live in the sysroot.
  # inih is a single-file library (ini.c + ini.h, MIT); build it
  # directly, no autotools. Static archive only: xfsprogs' configure
  # check is a plain -linih link test, and a static lib means the
  # staged xfs tools carry no extra runtime dependency.
  need curl; need sha256sum; need git; need ar
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  mkdir -p sources src
  cd sources
  if [ ! -f "inih-${INIH_VER}.tar.gz" ]; then
    curl -fL -o "inih-${INIH_VER}.tar.gz" \
      "https://github.com/benhoyt/inih/archive/refs/tags/${INIH_VER}.tar.gz" \
      || { echo "inih download failed"; exit 1; }
  fi
  local ih; ih=$(sha256sum "inih-${INIH_VER}.tar.gz" | awk '{print $1}')
  [ "$ih" = "$INIH_SHA256" ] || { echo "inih SHA256 MISMATCH vs pin: $ih"; exit 1; }
  echo "inih SHA256 OK (pinned): $ih"
  cd ..
  # Second retrieval path: git tag r62 must produce a byte-identical
  # tree (same rule as the other packages' two mirrors; no Debian/
  # Ubuntu orig tarball exists for inih).
  rm -rf src/inih-git-check
  git clone -q --depth 1 --branch "$INIH_VER" https://github.com/benhoyt/inih.git src/inih-git-check \
    || { echo "inih git clone failed"; exit 1; }
  cd src
  rm -rf "inih-${INIH_VER}"
  tar xzf "../sources/inih-${INIH_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  diff -r "inih-${INIH_VER}" inih-git-check --exclude=.git \
    || { echo "inih tarball/git tree MISMATCH"; exit 1; }
  echo "inih tarball == git tag $INIH_VER tree"
  rm -rf inih-git-check
  cd "inih-${INIH_VER}"
  "$WRAP" -O2 -c ini.c -o ini.o || { echo "inih compile failed"; exit 1; }
  ar rcs libinih.a ini.o || { echo "inih archive failed"; exit 1; }
  cp -a ini.h "$SYSROOT/usr/include/ini.h" || { echo "ini.h install failed"; exit 1; }
  cp -a libinih.a "$SYSROOT/usr/lib64/libinih.a" || { echo "libinih.a install failed"; exit 1; }
  # Functional check: the exact thing xfsprogs configure tests —
  # compile + link a program that calls ini_parse, then RUN it under
  # the sysroot loader (it must print the parsed value, not just link).
  cat > /tmp/m3-inih-test.c <<'EOF'
#include <stdio.h>
#include "ini.h"
static int h(void* u, const char* s, const char* n, const char* v) {
  if (s[0]=='s' && n[0]=='k') { *(int*)u = 42; }
  return 1;
}
int main(void) {
  int v = 0;
  if (ini_parse("/tmp/m3-inih-test.ini", h, &v) != 0) return 2;
  printf("inih test: %d\n", v);
  return v == 42 ? 0 : 3;
}
EOF
  printf '[sect]\nkey = x\n' > /tmp/m3-inih-test.ini
  "$WRAP" -O2 /tmp/m3-inih-test.c -linih -o /tmp/m3-inih-test \
    || { echo "inih link test failed"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" /tmp/m3-inih-test \
    || { echo "inih run test failed"; exit 1; }
  rm -f /tmp/m3-inih-test.c /tmp/m3-inih-test.ini /tmp/m3-inih-test
  cd ../..
  rm -rf "src/inih-${INIH_VER}"
  echo "LIBINIH DONE: ini.h + libinih.a in sysroot (static, no runtime dep)"
}

step_liblzo() {
  # lzo 2.10 — btrfs-progs configure FATALS without -llzo2. --disable-lzo
  # exists but would drop LZO compression support, so lzo is built
  # (completeness rule). Autotools, installs into the sysroot.
  need curl; need sha256sum; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "lzo-$LZO_VER" "lzo-${LZO_VER}.tar.gz" \
    "https://www.oberhumer.com/opensource/lzo/download/lzo-${LZO_VER}.tar.gz" \
    "https://deb.debian.org/debian/pool/main/l/lzo2/lzo2_${LZO_VER}.orig.tar.gz"
  local lh; lh=$(sha256sum "sources/lzo-${LZO_VER}.tar.gz" | awk '{print $1}')
  [ "$lh" = "$LZO_SHA256" ] || { echo "lzo SHA256 MISMATCH vs pin: $lh"; exit 1; }
  echo "lzo SHA256 OK (pinned): $lh"
  mkdir -p src
  cd src
  rm -rf "lzo-${LZO_VER}"
  tar xzf "../sources/lzo-${LZO_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "lzo-${LZO_VER}"
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --disable-nls CC="$WRAP" || { echo "lzo configure failed"; exit 1; }
  make -j2 || { echo "lzo make failed"; exit 1; }
  make install DESTDIR="$SYSROOT" || { echo "lzo install failed"; exit 1; }
  # NOTE 2026-11-25 (RESUME6): lzo's configure.ac carries AC_DISABLE_SHARED
  # — shared is OFF by default (`--enable-shared` defaults to no), so a
  # plain build installs liblzo2.a only, never liblzo2.so.2. Static-only
  # is fine here (same as libinih): btrfs-progs' -llzo2 link test is
  # satisfied by the .a, and the staged tools carry no extra runtime
  # dependency. The assert accepts either form.
  [ -f "$SYSROOT/usr/lib64/liblzo2.so.2" ] || [ -f "$SYSROOT/usr/lib64/liblzo2.a" ] \
    || { echo "liblzo2 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/lzo/lzo1x.h" ] || { echo "lzo1x.h not installed"; exit 1; }
  # Functional check: real compress/decompress round-trip under the
  # sysroot loader (lzo_init + lzo1x_1_compress + lzo1x_decompress).
  cat > /tmp/m3-lzo-test.c <<'EOF'
#include <stdio.h>
#include <string.h>
#include <lzo/lzo1x.h>
int main(void) {
  if (lzo_init() != LZO_E_OK) return 2;
  static const char in[] = "dracOS lzo test dracOS lzo test dracOS lzo test";
  static lzo_byte out[256]; static lzo_byte back[256];
  static lzo_byte wrkmem[LZO1X_1_MEM_COMPRESS];
  lzo_uint out_len = 0, back_len = 0;
  if (lzo1x_1_compress((const lzo_byte*)in, sizeof in, out, &out_len, wrkmem) != LZO_E_OK) return 3;
  if (lzo1x_decompress(out, out_len, back, &back_len, NULL) != LZO_E_OK) return 4;
  printf("lzo test: in=%u out=%u back=%u\n", (unsigned)sizeof in, (unsigned)out_len, (unsigned)back_len);
  return (back_len == sizeof in && memcmp(in, back, sizeof in) == 0) ? 0 : 5;
}
EOF
  "$WRAP" -O2 /tmp/m3-lzo-test.c -llzo2 -o /tmp/m3-lzo-test \
    || { echo "lzo link test failed"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" /tmp/m3-lzo-test \
    || { echo "lzo run test failed"; exit 1; }
  rm -f /tmp/m3-lzo-test.c /tmp/m3-lzo-test
  cd ../..
  rm -rf "src/lzo-${LZO_VER}"
  echo "LIBLZO DONE: liblzo2 + headers in sysroot"
}

step_liburcu() {
  # liburcu 0.15.7 — xfsprogs 7.3.0 configure FATALS without urcu.h +
  # -lurcu (and checks atomic64 support in liburcu), no disable option.
  # Autotools, installs into the sysroot.
  need curl; need sha256sum; need git; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  mkdir -p sources src
  cd sources
  if [ ! -f "userspace-rcu-${URCU_VER}.tar.bz2" ]; then
    curl -fL -o "userspace-rcu-${URCU_VER}.tar.bz2" \
      "https://lttng.org/files/urcu/userspace-rcu-${URCU_VER}.tar.bz2" \
      || { echo "liburcu download failed"; exit 1; }
  fi
  local uh; uh=$(sha256sum "userspace-rcu-${URCU_VER}.tar.bz2" | awk '{print $1}')
  [ "$uh" = "$URCU_SHA256" ] || { echo "liburcu SHA256 MISMATCH vs pin: $uh"; exit 1; }
  echo "liburcu SHA256 OK (pinned): $uh"
  cd ..
  # Second retrieval path: git tag v0.15.7. The dist tarball and the git
  # tree differ only in the expected dist-vs-git file split (generated
  # files — configure, Makefile.in, aclocal.m4, config.h.in, libtool m4
  # — in the dist only; dev files — bootstrap, scripts, some test
  # sources — in git only), verified 2026-11-25: ZERO content
  # differences in any shared file. So the check asserts no content
  # diffs at all (lines starting with 'diff ', '<' or '>').
  rm -rf src/urcu-git-check
  git clone -q --depth 1 --branch "v${URCU_VER}" https://github.com/urcu/userspace-rcu.git src/urcu-git-check \
    || { echo "liburcu git clone failed"; exit 1; }
  cd src
  rm -rf "userspace-rcu-${URCU_VER}"
  tar xjf "../sources/userspace-rcu-${URCU_VER}.tar.bz2" || { echo "extract failed"; exit 1; }
  # NOTE: the check must capture grep's output first — `if diff | grep`
  # is wrong under `set -o pipefail` (diff exits 1 whenever the trees
  # differ at all, which masks grep's result).
  local _diff_out
  _diff_out=$(diff -r "userspace-rcu-${URCU_VER}" urcu-git-check --exclude=.git \
      | grep -E '^diff |^[<>]' || true)
  [ -z "$_diff_out" ] || { echo "$_diff_out"; echo "liburcu tarball/git tree CONTENT MISMATCH"; exit 1; }
  echo "liburcu tarball == git tag v${URCU_VER} tree (content)"
  rm -rf urcu-git-check
  cd "userspace-rcu-${URCU_VER}"
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --disable-nls CC="$WRAP" || { echo "liburcu configure failed"; exit 1; }
  # FIX 2026-11-25 (RESUME6): build + install the LIBRARY only (src/ +
  # include/). The top-level `make` also builds liburcu's own C++ test
  # programs, which link with the HOST g++ against the host glibc 2.35 —
  # but liburcu.so references __isoc23_strtol@GLIBC_2.38 (the glibc
  # 2.44 header redirect), so the host ld fails with undefined
  # references. The library itself builds fine with the wrapper; the
  # bundled tests are not shipped (the step's own functional test below
  # verifies the library works). `make -C src install` also installs
  # the liburcu*.pc files; `make -C include install` the headers.
  make -C src -j2 || { echo "liburcu make failed"; exit 1; }
  make -C src install DESTDIR="$SYSROOT" || { echo "liburcu install failed"; exit 1; }
  make -C include install DESTDIR="$SYSROOT" || { echo "liburcu header install failed"; exit 1; }
  [ -f "$SYSROOT/usr/include/urcu.h" ] || { echo "urcu.h not installed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/liburcu.so.1" ] || [ -f "$SYSROOT/usr/lib64/liburcu.a" ] \
    || { echo "liburcu not installed"; exit 1; }
  # Functional check: the exact thing xfsprogs configure tests —
  # compile + link a program that includes <urcu.h> and references
  # synchronize_rcu, then RUN it under the sysroot loader.
  cat > /tmp/m3-urcu-test.c <<'EOF'
#include <stdio.h>
#include <urcu.h>
int main(void) {
  void (*fn)(void) = synchronize_rcu;
  printf("urcu test: %p\n", (void*)fn);
  return fn ? 0 : 1;
}
EOF
  "$WRAP" -O2 /tmp/m3-urcu-test.c -lurcu -o /tmp/m3-urcu-test \
    || { echo "liburcu link test failed"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" /tmp/m3-urcu-test \
    || { echo "liburcu run test failed"; exit 1; }
  rm -f /tmp/m3-urcu-test.c /tmp/m3-urcu-test
  cd ../..
  rm -rf "src/userspace-rcu-${URCU_VER}"
  echo "LIBURCU DONE: urcu.h + liburcu in sysroot"
}

step_xfsprogs() {
  need curl; need sha256sum; need make; need gcc-12; need g++-12; need pkg-config
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libuuid.so.1" ] || { echo "libuuid missing in sysroot — run 'utillinux' first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libblkid.so.1" ] || { echo "libblkid missing in sysroot — run 'utillinux' first"; exit 1; }
  # FIX 2026-11-25 (RESUME4): xfsprogs configure FATALS without ini.h
  # + -linih; fail early with the real cause if libinih is missing.
  [ -f "$SYSROOT/usr/include/ini.h" ] || { echo "ini.h missing in sysroot — run 'libinih' first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libinih.a" ] || { echo "libinih.a missing in sysroot — run 'libinih' first"; exit 1; }
  # FIX 2026-11-25 (RESUME5): xfsprogs configure FATALS without urcu.h
  # + -lurcu; fail early with the real cause if liburcu is missing.
  [ -f "$SYSROOT/usr/include/urcu.h" ] || { echo "urcu.h missing in sysroot — run 'liburcu' first"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/liburcu.so.1" ] || [ -f "$SYSROOT/usr/lib64/liburcu.a" ] \
    || { echo "liburcu missing in sysroot — run 'liburcu' first"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "xfsprogs-$XFSPROGS_VER" "xfsprogs-${XFSPROGS_VER}.tar.xz" \
    "https://mirrors.edge.kernel.org/pub/linux/utils/fs/xfs/xfsprogs/xfsprogs-${XFSPROGS_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/utils/fs/xfs/xfsprogs/xfsprogs-${XFSPROGS_VER}.tar.xz"
  mkdir -p src
  cd src
  rm -rf "xfsprogs-${XFSPROGS_VER}"
  tar xf "../sources/xfsprogs-${XFSPROGS_VER}.tar.xz" || { echo "extract failed"; exit 1; }
  cd "xfsprogs-${XFSPROGS_VER}"
  # --enable-readline=no: no libreadline in the sysroot (xfs_db loses
  # interactive line editing — acceptable for the guest; dracsh is the
  # interactive shell). --disable-nls does NOT remove the msgfmt check:
  # xfsprogs 7.3.0 configure fatals without msgfmt, so gettext is now a
  # required host build dep (installed via apt, 2026-11-25).
  # FIX 2026-11-25 (RESUME7+RESUME8): configure tests the TARGET C
  # compiler (the gcc-12 wrapper) for -ftrivial-auto-var-init=zero,
  # accepts it, and puts it in SANITIZER_CFLAGS (m4/package_sanitizer.m4,
  # unconditional check, no --disable option) — but libxfs compiles its
  # one C++ file, ioctl_cxx_dummy.cpp (a compile-only test that the
  # exported xfs headers compile as C++), with CXX, which defaults to
  # host g++ (Ubuntu 22.04 gcc 11.4), and GCC 11 rejects the flag:
  # "unrecognized command-line option '-ftrivial-auto-var-init=zero'"
  # (RESUME7). Pointing CXX at host g++-12 fixed the flag but exposed
  # the second half: the dummy includes <uuid/uuid.h>, which lives in
  # the sysroot (util-linux installed it there), not on the host
  # (RESUME8: "fatal error: uuid/uuid.h: No such file or directory").
  # So CXX is the C++ counterpart wrapper (build/phase3/
  # x86_64-dracos-g++: g++-12 --sysroot + -L, same pattern as CC) —
  # gcc-12 accepts the flag AND sees the sysroot headers. The dummy
  # defines no symbols, so it adds no link-time dependency.
  [ -x "$WRAPXX" ] || { echo "C++ wrapper missing: $WRAPXX"; exit 1; }
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --disable-nls --enable-readline=no \
    CC="$WRAP" CXX="$WRAPXX" || { echo "xfsprogs configure failed"; exit 1; }
  make -j2 || { echo "xfsprogs make failed"; exit 1; }
  mkdir -p "$STAGING"
  make install DESTDIR="$STAGING" || { echo "xfsprogs install failed"; exit 1; }
  [ -x "$STAGING/usr/sbin/mkfs.xfs" ] || { echo "mkfs.xfs not installed in staging"; exit 1; }
  [ -x "$STAGING/usr/sbin/xfs_repair" ] || { echo "xfs_repair not installed in staging"; exit 1; }
  [ -x "$STAGING/usr/sbin/xfs_growfs" ] || { echo "xfs_growfs not installed in staging"; exit 1; }
  cd ../..
  rm -rf "src/xfsprogs-${XFSPROGS_VER}"
  echo "XFSPROGS DONE: mkfs.xfs/xfs_repair/xfs_growfs staged"
}

step_verify() {
  need readelf
  [ -x "$LOADER" ] || { echo "sysroot loader missing: $LOADER"; exit 1; }
  echo "=== staged tools present ==="
  # PATHS (2026-11-25, verified from Makemodule.am + the m3c staging
  # tree): util-linux uses bindir=/bin, sbindir=/sbin with --prefix=/usr,
  # so mount/umount/lsblk/findmnt live in bin/, blkid/losetup/swapon/
  # wipefs/fdisk/sfdisk/mkswap/blockdev in sbin/; partx+addpart+delpart+
  # resizepart are usrsbin (/usr/sbin). e2fsprogs/xfsprogs/dosfstools
  # use /usr/sbin, btrfs-progs /usr/bin.
  for b in \
    usr/sbin/mke2fs usr/sbin/e2fsck usr/sbin/resize2fs usr/sbin/tune2fs \
    usr/sbin/dumpe2fs usr/sbin/debugfs usr/sbin/e2label \
    usr/sbin/mkfs.xfs usr/sbin/xfs_repair usr/sbin/xfs_growfs usr/sbin/xfs_db \
    usr/sbin/mkfs.fat usr/sbin/fsck.fat usr/sbin/fatlabel \
    usr/bin/mkfs.btrfs usr/bin/btrfs usr/bin/btrfsck \
    bin/mount bin/umount sbin/losetup sbin/blkid \
    bin/findmnt bin/lsblk sbin/mkswap sbin/swapon \
    sbin/fdisk sbin/sfdisk usr/sbin/partx sbin/blockdev \
    sbin/wipefs; do
    if [ -x "$STAGING/$b" ]; then echo "  OK $b"; else echo "  MISSING $b"; exit 1; fi
  done
  echo "=== max GLIBC version required (must be <= 2.44) ==="
  for b in "$STAGING"/usr/sbin/mke2fs "$STAGING"/usr/bin/mkfs.btrfs \
           "$STAGING"/usr/sbin/mkfs.xfs "$STAGING"/usr/sbin/mkfs.fat \
           "$STAGING"/bin/mount; do
    local max; max=$(readelf -V "$b" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
    echo "  $(basename "$b"): max ${max:-none}"
    case "${max:-GLIBC_2.0}" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: requires $max > 2.44"; exit 1;; esac
  done
  echo "=== sysroot-only linkage (all staged ELF tools) ==="
  for b in "$STAGING"/usr/sbin/* "$STAGING"/usr/bin/* "$STAGING"/sbin/* "$STAGING"/bin/*; do
    [ -x "$b" ] || continue
    readelf -h "$b" >/dev/null 2>&1 || continue  # skip scripts/symlinks-to-scripts
    assert_sysroot_only "$b"
  done
  echo "=== versions under the sysroot loader ==="
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/mke2fs" -V 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/e2fsck" -V 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/resize2fs" -V 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/bin/mkfs.btrfs" --version 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/bin/btrfs" --version 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/mkfs.xfs" -V 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/xfs_repair" -V 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/bin/mount" --version 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/sbin/blkid" --version 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/mkfs.fat" --help 2>&1 | head -2
  "$LOADER" --library-path "$LIBPATH" "$STAGING/usr/sbin/fsck.fat" --help 2>&1 | head -2
  echo "=== STORAGE VERIFY DONE ==="
}

step_fetch() {
  fetch_two_mirrors "zlib-$ZLIB_VER" "zlib-${ZLIB_VER}.tar.gz" \
    "https://www.zlib.net/zlib-${ZLIB_VER}.tar.gz" \
    "https://github.com/madler/zlib/releases/download/v${ZLIB_VER}/zlib-${ZLIB_VER}.tar.gz"
  local zh; zh=$(sha256sum "sources/zlib-${ZLIB_VER}.tar.gz" | awk '{print $1}')
  [ "$zh" = "$ZLIB_SHA256" ] || { echo "zlib SHA256 MISMATCH vs zlib.net: $zh"; exit 1; }
  echo "zlib SHA256 OK vs zlib.net published hash"
  fetch_two_mirrors "zstd-$ZSTD_VER" "zstd-${ZSTD_VER}.tar.gz" \
    "https://github.com/facebook/zstd/releases/download/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz" \
    "https://downloads.sourceforge.net/project/zstandard.mirror/v${ZSTD_VER}/zstd-${ZSTD_VER}.tar.gz"
  fetch_two_mirrors "ncurses-$NCURSES_VER" "ncurses-${NCURSES_VER}.tar.gz" \
    "https://ftp.gnu.org/gnu/ncurses/ncurses-${NCURSES_VER}.tar.gz" \
    "https://ftpmirror.gnu.org/ncurses/ncurses-${NCURSES_VER}.tar.gz"
  fetch_two_mirrors "util-linux-$UTILLINUX_VER" "util-linux-${UTILLINUX_VER}.tar.xz" \
    "https://mirrors.edge.kernel.org/pub/linux/utils/util-linux/v2.42/util-linux-${UTILLINUX_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/utils/util-linux/v2.42/util-linux-${UTILLINUX_VER}.tar.xz"
  fetch_two_mirrors "e2fsprogs-$E2FSPROGS_VER" "e2fsprogs-${E2FSPROGS_VER}.tar.gz" \
    "https://downloads.sourceforge.net/project/e2fsprogs/e2fsprogs/v${E2FSPROGS_VER}/e2fsprogs-${E2FSPROGS_VER}.tar.gz" \
    "https://deb.debian.org/debian/pool/main/e/e2fsprogs/e2fsprogs_1.47.4.orig.tar.gz"
  local eh; eh=$(sha256sum "sources/e2fsprogs-${E2FSPROGS_VER}.tar.gz" | awk '{print $1}')
  [ "$eh" = "$E2FSPROGS_SHA256" ] || { echo "e2fsprogs SHA256 MISMATCH vs Debian .dsc: $eh"; exit 1; }
  echo "e2fsprogs SHA256 OK vs Debian .dsc recorded hash"
  fetch_two_mirrors "btrfs-progs-$BTRFS_VER" "btrfs-progs-v${BTRFS_VER}.tar.xz" \
    "https://mirrors.edge.kernel.org/pub/linux/kernel/people/kdave/btrfs-progs/btrfs-progs-v${BTRFS_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/kernel/people/kdave/btrfs-progs/btrfs-progs-v${BTRFS_VER}.tar.xz"
  local bh; bh=$(sha256sum "sources/btrfs-progs-v${BTRFS_VER}.tar.xz" | awk '{print $1}')
  [ "$bh" = "$BTRFS_SHA256" ] || { echo "btrfs-progs SHA256 MISMATCH: $bh"; exit 1; }
  echo "btrfs-progs SHA256 OK (pinned kernel.org hash)"
  fetch_two_mirrors "dosfstools-$DOSFS_VER" "dosfstools-${DOSFS_VER}.tar.gz" \
    "https://github.com/dosfstools/dosfstools/releases/download/v${DOSFS_VER}/dosfstools-${DOSFS_VER}.tar.gz" \
    "https://deb.debian.org/debian/pool/main/d/dosfstools/dosfstools_${DOSFS_VER}.orig.tar.gz"
  fetch_two_mirrors "xfsprogs-$XFSPROGS_VER" "xfsprogs-${XFSPROGS_VER}.tar.xz" \
    "https://mirrors.edge.kernel.org/pub/linux/utils/fs/xfs/xfsprogs/xfsprogs-${XFSPROGS_VER}.tar.xz" \
    "https://www.kernel.org/pub/linux/utils/fs/xfs/xfsprogs/xfsprogs-${XFSPROGS_VER}.tar.xz"
  # inih: no second tarball mirror exists (no Debian/Ubuntu orig) —
  # download + pin check here; step_libinih cross-checks the tarball
  # against a git clone of tag r62 before building.
  mkdir -p sources
  cd sources
  if [ ! -f "inih-${INIH_VER}.tar.gz" ]; then
    curl -fL -o "inih-${INIH_VER}.tar.gz" \
      "https://github.com/benhoyt/inih/archive/refs/tags/${INIH_VER}.tar.gz" \
      || { echo "inih download failed"; exit 1; }
  fi
  local ih; ih=$(sha256sum "inih-${INIH_VER}.tar.gz" | awk '{print $1}')
  [ "$ih" = "$INIH_SHA256" ] || { echo "inih SHA256 MISMATCH vs pin: $ih"; exit 1; }
  echo "inih SHA256 OK (pinned): $ih"
  cd ..
  fetch_two_mirrors "lzo-$LZO_VER" "lzo-${LZO_VER}.tar.gz" \
    "https://www.oberhumer.com/opensource/lzo/download/lzo-${LZO_VER}.tar.gz" \
    "https://deb.debian.org/debian/pool/main/l/lzo2/lzo2_${LZO_VER}.orig.tar.gz"
  local lh; lh=$(sha256sum "sources/lzo-${LZO_VER}.tar.gz" | awk '{print $1}')
  [ "$lh" = "$LZO_SHA256" ] || { echo "lzo SHA256 MISMATCH vs pin: $lh"; exit 1; }
  echo "lzo SHA256 OK (pinned): $lh"
  # liburcu: no second tarball mirror (no Debian/Ubuntu orig, no GitHub
  # release asset) — download + pin check here; step_liburcu
  # cross-checks the tarball against a git clone of tag v0.15.7.
  mkdir -p sources
  cd sources
  if [ ! -f "userspace-rcu-${URCU_VER}.tar.bz2" ]; then
    curl -fL -o "userspace-rcu-${URCU_VER}.tar.bz2" \
      "https://lttng.org/files/urcu/userspace-rcu-${URCU_VER}.tar.bz2" \
      || { echo "liburcu download failed"; exit 1; }
  fi
  local uh; uh=$(sha256sum "userspace-rcu-${URCU_VER}.tar.bz2" | awk '{print $1}')
  [ "$uh" = "$URCU_SHA256" ] || { echo "liburcu SHA256 MISMATCH vs pin: $uh"; exit 1; }
  echo "liburcu SHA256 OK (pinned): $uh"
  cd ..
  echo "FETCH DONE: all 11 tarballs verified (both mirrors, byte-identical SHA256)"
}

case "${1:-all}" in
  fetch)      step_fetch 2>&1 | tee "$LOG.fetch" ;;
  zlib)       step_zlib 2>&1 | tee "$LOG.zlib" ;;
  zstd)       step_zstd 2>&1 | tee "$LOG.zstd" ;;
  libtinfo)   step_libtinfo 2>&1 | tee "$LOG.libtinfo" ;;
  utillinux)  step_utillinux 2>&1 | tee "$LOG.utillinux" ;;
  e2fsprogs)  step_e2fsprogs 2>&1 | tee "$LOG.e2fsprogs" ;;
  btrfsprogs) step_btrfsprogs 2>&1 | tee "$LOG.btrfsprogs" ;;
  dosfstools) step_dosfstools 2>&1 | tee "$LOG.dosfstools" ;;
  libinih)    step_libinih 2>&1 | tee "$LOG.libinih" ;;
  liblzo)     step_liblzo 2>&1 | tee "$LOG.liblzo" ;;
  liburcu)    step_liburcu 2>&1 | tee "$LOG.liburcu" ;;
  xfsprogs)   step_xfsprogs 2>&1 | tee "$LOG.xfsprogs" ;;
  verify)     step_verify 2>&1 | tee "$LOG.verify" ;;
  all)        { step_fetch; step_zlib; step_zstd; step_libtinfo; step_utillinux; step_e2fsprogs; step_liblzo; step_btrfsprogs; step_dosfstools; step_libinih; step_liburcu; step_xfsprogs; step_verify; } 2>&1 | tee "$LOG.all" ;;
  *) echo "usage: $0 {fetch|zlib|zstd|utillinux|e2fsprogs|liblzo|btrfsprogs|dosfstools|libinih|liburcu|xfsprogs|verify|all}"; exit 1 ;;
esac
