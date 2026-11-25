#!/bin/bash
# dracOS Phase 3 M4c — bash built from source (pinned) as /bin/bash.
#
# Pins: bash 5.3 (latest stable, 2025-07-16) + ncurses 6.6 (latest
# stable) — ncurses is a build dependency, not a user-facing choice:
# bash's bundled readline needs a termcap library, and the sysroot has
# none (glibc ships no termcap; the host ncurses is host-linked and
# must not leak into the sysroot build). ncurses is installed into the
# sysroot only (headers + shared libs); the terminfo database for the
# guest comes from the host's architecture-independent terminfo files
# (copied by build-rootfs-m4c.sh, not built).
#
# Build model follows M4a (build-sysroot.sh): cross-configure
# (--host != --build) so configure never tries to RUN a sysroot-linked
# test program (the host loader 2.35 cannot load glibc 2.44 binaries),
# CC is the sysroot wrapper (gcc-12 --sysroot + -L flags — load-bearing,
# see x86_64-dracos-gcc), CC_FOR_BUILD is the plain host gcc for the
# tools bash/ncurses build and run at build time (mksyntax, mkbuiltins).
# bash installs to a staging dir (DESTDIR), NOT into the sysroot: bash
# is a package, not a sysroot component; build-rootfs-m4c.sh copies
# /usr/bin/bash from the staging dir into the image.
#
# TERMINFO LESSON (2026-11-25, first bash build): ncurses 6.6 merges
# the terminfo code INTO libncursesw (tgetent etc. are exported there)
# and installs NO separate libtinfo/libtermcap. Bash's configure then
# searched -ltermcap first and LINKED THE HOST libtinfo 6.3 — because
# gcc-12's own multilib dir (/usr/lib/x86_64-linux-gnu) is NOT
# sysroot-prefixed, so a -l absent from the sysroot silently resolves
# to a host lib (same class of bug as the M4a -lc finding). The staged
# bash resolved libtinfo.so.6 => /lib/x86_64-linux-gnu/libtinfo.so.6
# and was REBUILT. The fix: force the termcap choice to the sysroot
# libncursesw (bash_cv_termcap_lib=libncursesw skips configure's
# search; TERMCAP_LIB becomes -lncursesw, resolved via the wrapper's
# -L into the sysroot). The verify step asserts every resolved lib
# path is under the sysroot — the general guard against this class
# of silent host linkage, for bash and any later package.
#
# Usage (runs on the VPS in ~/dracos):
#   build-bash.sh ncurses   fetch+verify+build+install ncurses 6.6
#   build-bash.sh bash      fetch+verify+build+install bash 5.3
#   build-bash.sh verify    linkage + loader corpus vs host bash
#   build-bash.sh all       all three, in order
set -uo pipefail
cd ~/dracos/build/phase3
SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
LIBPATH=$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib
STAGING=$PWD/staging/bash-5.3
LOG=$PWD/m4c-$1.log
NCURSES_VER=6.6
BASH_VER=5.3
WRAP="$PWD/x86_64-dracos-gcc"
export PATH="$HOME/.cargo/bin:$PATH"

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

step_ncurses() {
  need curl; need sha256sum; need make; need gcc-12
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "ncurses-$NCURSES_VER" "ncurses-${NCURSES_VER}.tar.gz" \
    "https://ftp.gnu.org/gnu/ncurses/ncurses-${NCURSES_VER}.tar.gz" \
    "https://ftpmirror.gnu.org/ncurses/ncurses-${NCURSES_VER}.tar.gz"
  mkdir -p src
  cd src
  rm -rf "ncurses-${NCURSES_VER}"
  tar xf "../sources/ncurses-${NCURSES_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "ncurses-${NCURSES_VER}"
  # --libdir=/usr/lib64: in the wrapper's -L list AND the sysroot
  # loader's compiled-in default search dirs (/lib64 + /usr/lib64).
  # --enable-widec: libncursesw (UTF-8); bash/readline link against it.
  # --without-progs: no tic/infocmp (target binaries we cannot run to
  # build the terminfo db on the host; the guest db is copied from the
  # host's arch-independent terminfo files by build-rootfs-m4c.sh).
  # BUILD_CC: ncurses builds host tools it runs during the build.
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib64 \
    --with-shared --without-debug --enable-widec \
    --without-ada --without-cxx-binding --without-tests \
    --without-manpages --without-progs \
    CC="$WRAP" BUILD_CC="gcc-12" || { echo "ncurses configure failed"; exit 1; }
  make -j2 || { echo "ncurses make failed"; exit 1; }
  make install DESTDIR="$SYSROOT" || { echo "ncurses install failed"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libncursesw.so.6" ] || { echo "libncursesw.so.6 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/curses.h" ] || { echo "curses.h not installed"; exit 1; }
  echo "libncursesw NEEDED: $(readelf -d "$SYSROOT/usr/lib64/libncursesw.so.6" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
  cd ../..
  rm -rf "src/ncurses-${NCURSES_VER}"
  echo "NCURSES DONE: libncursesw.so.6 + curses.h installed in sysroot"
}

step_bash() {
  need curl; need sha256sum; need make; need gcc-12; need bison
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  [ -f "$SYSROOT/usr/lib64/libncursesw.so.6" ] || { echo "libncursesw missing in sysroot — run 'ncurses' first"; exit 1; }
  [ -x "$WRAP" ] || { echo "linker wrapper missing: $WRAP"; exit 1; }
  fetch_two_mirrors "bash-$BASH_VER" "bash-${BASH_VER}.tar.gz" \
    "https://ftp.gnu.org/gnu/bash/bash-${BASH_VER}.tar.gz" \
    "https://ftpmirror.gnu.org/bash/bash-${BASH_VER}.tar.gz"
  mkdir -p src
  cd src
  rm -rf "bash-${BASH_VER}"
  tar xf "../sources/bash-${BASH_VER}.tar.gz" || { echo "extract failed"; exit 1; }
  cd "bash-${BASH_VER}"
  # --without-bash-malloc: use the glibc allocator (standard for
  # distros; bash's own malloc is a debugging aid). --disable-nls: no
  # gettext/libintl in the sysroot. --with-installed-readline=no:
  # bundled readline 8.x, linked against the sysroot ncurses.
  # CC_FOR_BUILD: bash builds mksyntax + mkbuiltins and RUNS them.
  # bash_cv_termcap_lib=libncursesw: see header (TERMINFO LESSON) —
  # without this, configure's -ltermcap search silently links the HOST
  # libtinfo 6.3 via gcc's unprefixed multilib dir.
  bash_cv_termcap_lib=libncursesw \
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --without-bash-malloc --disable-nls \
    --with-installed-readline=no --enable-readline \
    CC="$WRAP" CC_FOR_BUILD="gcc-12" || { echo "bash configure failed"; exit 1; }
  make -j2 || { echo "bash make failed"; exit 1; }
  rm -rf "$STAGING"
  mkdir -p "$STAGING"
  make install DESTDIR="$STAGING" || { echo "bash install failed"; exit 1; }
  [ -x "$STAGING/usr/bin/bash" ] || { echo "bash binary not installed in staging"; exit 1; }
  echo "bash staged: $STAGING/usr/bin/bash ($(stat -c %s "$STAGING/usr/bin/bash") bytes)"
  echo "bash NEEDED: $(readelf -d "$STAGING/usr/bin/bash" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
  cd ../..
  rm -rf "src/bash-${BASH_VER}"
  echo "BASH DONE: bash $BASH_VER staged at $STAGING"
}

step_verify() {
  need readelf
  [ -x "$STAGING/usr/bin/bash" ] || { echo "staged bash missing: $STAGING/usr/bin/bash (run 'bash' first)"; exit 1; }
  [ -x "$LOADER" ] || { echo "sysroot loader missing: $LOADER"; exit 1; }
  local BASHBIN="$STAGING/usr/bin/bash"
  echo "=== linkage (readelf -d NEEDED) ==="
  readelf -d "$BASHBIN" | awk '/NEEDED/ {print " ", $5}'
  echo "=== max GLIBC version required (must be <= 2.44) ==="
  local max; max=$(readelf -V "$BASHBIN" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
  echo "bash: max ${max:-none}"
  case "${max:-GLIBC_2.0}" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: requires $max > 2.44"; exit 1;; esac
  echo "=== sysroot-only resolution (host libs must NOT satisfy it) ==="
  # The loader is told ONLY sysroot dirs. If the link had picked up a
  # host lib (host ncurses, host libc), resolution fails here — this is
  # the link-time proof for bash (bash 5.3's max GLIBC requirement may
  # be <= 2.35, so the version-number proof used in M4a does not apply).
  "$LOADER" --library-path "$LIBPATH" --list "$BASHBIN" | tee /tmp/m4c-ldd.out || { echo "sysroot-only ldd FAILED"; exit 1; }
  echo "=== assert every resolved lib lives under the sysroot ==="
  # The loader's compiled-in default dirs are ABSOLUTE (/lib64,
  # /usr/lib64), so on the host it can still resolve a host lib there
  # (the first bash build resolved libtinfo from /lib/x86_64-linux-gnu
  # this way). A bare --list exit 0 is NOT proof — check the paths.
  awk -v sysroot="$SYSROOT" '
    /=>/ { p=$3; if (index(p, sysroot) != 1) { print "  HOST-RESOLVED: " $0; bad=1 } }
    END { if (bad) exit 1 }
  ' /tmp/m4c-ldd.out || { echo "FAIL: a library resolved outside the sysroot (host linkage)"; exit 1; }
  echo "all resolved libs are under $SYSROOT"
  echo "=== --version under sysroot loader ==="
  "$LOADER" --library-path "$LIBPATH" "$BASHBIN" --version | head -1 || { echo "bash --version FAILED"; exit 1; }
  echo "=== corpus: staged bash (sysroot loader) vs host bash ==="
  [ -f "$PWD/bash-corpus-m4c.sh" ] || { echo "corpus missing: $PWD/bash-corpus-m4c.sh"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$BASHBIN" "$PWD/bash-corpus-m4c.sh" > /tmp/m4c-corpus-sysroot.out 2>&1
  echo "sysroot bash corpus exit=$?"
  /bin/bash "$PWD/bash-corpus-m4c.sh" > /tmp/m4c-corpus-host.out 2>&1
  echo "host bash corpus exit=$?"
  if diff -u /tmp/m4c-corpus-host.out /tmp/m4c-corpus-sysroot.out; then
    echo "CORPUS IDENTICAL ($(wc -l < /tmp/m4c-corpus-sysroot.out) lines)"
  else
    echo "CORPUS DIFFERS — see above"; exit 1
  fi
  echo "=== SYSROOT VERIFY DONE ==="
}

case "${1:-all}" in
  ncurses) step_ncurses 2>&1 | tee "$LOG.ncurses" ;;
  bash)    step_bash    2>&1 | tee "$LOG.bash" ;;
  verify)  step_verify  2>&1 | tee "$LOG.verify" ;;
  all)     { step_ncurses; step_bash; step_verify; } 2>&1 | tee "$LOG.all" ;;
  *) echo "usage: $0 {ncurses|bash|verify|all}"; exit 1 ;;
esac
