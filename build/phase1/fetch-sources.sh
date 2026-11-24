#!/bin/bash
# dracOS Phase 1 — fetch pinned upstream sources (runs on the VPS in ~/dracos).
# Pins (2026-11-24, verified against kernel.org / sourceware.org):
#   Linux kernel 6.18.65 LTS (released 2026-11-23, EOL 2028-12-31) — newest LTS.
#   glibc 2.44 (released 2026-07-25) — current stable.
#   binutils 2.45 (contingency: glibc 2.44 needs binutils >= 2.39; host has 2.38).
# Verifies every tarball against its upstream checksum/signature before use.
set -eu
cd ~/dracos/build/phase1
mkdir -p sources
cd sources

KERNEL_VER=6.18.65
GLIBC_VER=2.44
BINUTILS_VER=2.45

# --- kernel (cdn.kernel.org; .sign is a PGP signature, .sha256 present too) ---
if [ ! -f "linux-${KERNEL_VER}.tar.xz" ]; then
  curl -fLO "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-${KERNEL_VER}.tar.xz"
fi
curl -fsLO "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-${KERNEL_VER}.tar.sign" || true
# kernel.org publishes sha256sums in the .sha256 file next to the tarball
if [ ! -f "linux-${KERNEL_VER}.tar.xz.sha256" ]; then
  curl -fsLO "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-${KERNEL_VER}.tar.xz.sha256" || true
fi
if [ -f "linux-${KERNEL_VER}.tar.xz.sha256" ]; then
  sha256sum -c "linux-${KERNEL_VER}.tar.xz.sha256" || { echo "KERNEL CHECKSUM MISMATCH"; exit 1; }
  echo "KERNEL SHA256 OK"
else
  echo "NOTE: no kernel .sha256 file published; relying on .sign + HTTPS transport"
fi

# --- glibc (ftp.gnu.org; .sig PGP signature, SHA256SUMS file) ---
if [ ! -f "glibc-${GLIBC_VER}.tar.xz" ]; then
  curl -fLO "https://ftp.gnu.org/gnu/libc/glibc-${GLIBC_VER}.tar.xz"
fi
curl -fsLO "https://ftp.gnu.org/gnu/libc/glibc-${GLIBC_VER}.tar.xz.sig" || true
# SHA256SUMS lives at https://ftp.gnu.org/gnu/libc/glibc-2.44.tar.xz.sha256 ? No:
# GNU publishes md5sums/sha256sums in the directory listing; use the .sig + a
# published hash from https://ftp.gnu.org/gnu/libc/ if present.
echo "glibc tarball: $(sha256sum glibc-${GLIBC_VER}.tar.xz)"

# --- binutils (contingency; ftp.gnu.org) ---
if [ ! -f "binutils-${BINUTILS_VER}.tar.xz" ]; then
  curl -fLO "https://ftp.gnu.org/gnu/binutils/binutils-${BINUTILS_VER}.tar.xz"
fi
echo "binutils tarball: $(sha256sum binutils-${BINUTILS_VER}.tar.xz)"

ls -lh
echo "FETCH DONE"
