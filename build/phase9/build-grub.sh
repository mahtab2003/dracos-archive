#!/bin/bash
# dracOS Phase 9 M4 — build GRUB 2.14 from source (two targets).
#
# Builds, from the verified tarball (fetch-grub.sh):
#   i386-pc    (BIOS: grub-install writes boot.img + core.img)
#   x86_64-efi (UEFI: grub-mkimage builds grubx64.efi)
# into ~/dracos/build/phase9/grub/{pc,efi} — a build prefix, NOT
# a system install: nothing lands in /usr, and the dracOS images
# carry only the built GRUB binaries (design decision 3).
#
# Configure notes:
#   --disable-werror: the build must not fail on warnings from a
#     toolchain newer/older than the one upstream tested with
#     (VPS gcc is 11.4; GRUB 2.14 was developed against newer).
#   --disable-grub-mount: needs libfuse; the installer never
#     mounts through GRUB (it mounts the ESP itself).
#   --disable-efiemu: BIOS emulation on EFI; not used.
# Build deps present on the VPS (checked this run): gcc, make,
# bison, flex, python3, gettext (msgfmt), pkg-config, xz.
# texinfo (makeinfo) is NOT installed: the release tarball ships
# prebuilt .info docs, and automake's `missing` stub only fails
# if a doc actually needs rebuilding (sources are not newer
# than the shipped .info files), so `make all` proceeds without
# texinfo. If a doc rebuild is ever triggered, the build fails
# loudly instead of silently skipping docs.
#
# Usage (runs on the VPS in ~/dracos/build/phase9):
#   build-grub.sh
set -uo pipefail
cd ~/dracos/build/phase9
LOG=$PWD/m4-build.log

GRUB_VER=2.14
SRC=$PWD/grub-${GRUB_VER}
PREFIX=$PWD/grub

{
  echo "=== M4 GRUB build: $(date -u '+%Y-%m-%d %H:%M UTC') ==="
  echo "tarball: $(sha256sum sources/grub-${GRUB_VER}.tar.xz | awk '{print $1}')"

  if [ ! -d "$SRC" ]; then
    tar -xf "sources/grub-${GRUB_VER}.tar.xz" || { echo "extract failed"; exit 1; }
  fi
  [ -x "$SRC/configure" ] || { echo "configure missing in $SRC"; exit 1; }

  build_one() {
    local target="$1" platform="$2" bdir="$3" prefix="$4"
    echo "--- build $platform ($target) ---"
    mkdir -p "$bdir" "$prefix"
    cd "$bdir"
    if [ ! -f Makefile ]; then
      "$SRC/configure" \
        --target="$target" --with-platform="$platform" \
        --prefix="$prefix" \
        --disable-werror --disable-grub-mount --disable-efiemu \
        || { echo "configure $platform FAILED"; exit 1; }
    fi
    make -j2 || { echo "make $platform FAILED"; exit 1; }
    make install || { echo "make install $platform FAILED"; exit 1; }
    cd "$OLDPWD"
    echo "$platform build OK"
  }

  build_one i386 pc "$PWD/build-pc" "$PREFIX/pc"
  build_one x86_64 efi "$PWD/build-efi" "$PREFIX/efi"

  echo "--- installed tools ---"
  "$PREFIX/pc/sbin/grub-install" --version
  "$PREFIX/pc/bin/grub-mkimage" --version
  "$PREFIX/efi/bin/grub-mkimage" --version
  echo "pc modules: $(ls "$PREFIX/pc/lib/grub/i386-pc"/*.mod 2>/dev/null | wc -l)"
  echo "efi modules: $(ls "$PREFIX/efi/lib/grub/x86_64-efi"/*.mod 2>/dev/null | wc -l)"
  du -sh "$PREFIX/pc" "$PREFIX/efi"
  echo "GRUB BUILD DONE"
} 2>&1 | tee "$LOG"
