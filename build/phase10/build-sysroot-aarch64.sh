#!/bin/bash
# dracOS Phase 10 M2 — build libxcrypt + the Rust workspace against the
# Phase 10 aarch64 sysroot glibc 2.44 and verify the result.
#
# Mirrors build/phase10/build-sysroot-i686.sh (M1); the aarch64 deltas:
#   - SYSROOT ~/dracos/sysroot/aarch64; the loader is
#     ld-linux-aarch64.so.1 in lib/ or lib64/ — DETECTED, not assumed
#     (see build-glibc-aarch64.sh), and LIBPATH covers both lib dirs.
#   - CC is aarch64-linux-gnu-gcc-12 with the sysroot + -L flags; the
#     toolchain binutils 2.45 (~/dracos/toolchain/bin, built in M2)
#     is first in PATH so configure/collect2 never see the Ubuntu
#     cross ld 2.38 (glibc 2.44 rejects it; same M1 finding).
#   - libxcrypt tarball is REUSED from build/phase3/sources/ (already
#     on the VPS, checksum-verified there); downloaded only if missing.
#   - cargo builds --target aarch64-unknown-linux-gnu into the SHARED
#     target-sysroot dir (cargo separates by triple); the linker is
#     the aarch64-dracos-gcc wrapper in this directory (env var overrides
#     the .cargo/config.toml aarch64-linux-gnu-gcc pin).
#   - The sysroot loader does NOT run directly on the x86_64 VPS host —
#     aarch64 binaries exec only under qemu-aarch64-static (present on
#     the VPS; binfmt qemu-aarch64 is also registered, but the explicit
#     qemu invocation keeps the smokes independent of host config).
#     Every smoke below runs as `qemu-aarch64-static $LOADER
#     --library-path $LIBPATH <binary>`. The dracpkg smoke needs the
#     aarch64 zstd CLI in the sysroot
#     (build/phase10/build-zstd-cli-aarch64.sh) — same dependency as x86_64.
#   - DRACBOX PORT PENDING (M2 known blocker): dracbox's seccomp path has
#     no aarch64 definitions yet — SYS_SECCOMP (277), AUDIT_ARCH_AARCH64
#     (0xC00000B7), CLONE_NR (220), ALLOWLIST_AARCH64/DENYLIST_AARCH64
#     (generic ABI numbers, to be generated from the x86_64 lists by a
#     gen-aarch64-allowlist.py mirroring gen-i386-allowlist.py). The
#     cargo `build` step FAILS at dracbox until the port lands, and the
#     verify's dracbox section fails with it. Port it (in code, never by
#     stubbing) before the sysroot build can go green — same pattern as
#     the M1 i386 port (commit 69c0117).
#
#   - libgcc_s.so.1 is NOT part of glibc, so the aarch64 sysroot has none —
#     and unlike x86_64 the host loader has no AArch64 fallback dir, so
#     the sysroot loader cannot resolve the libgcc_s NEEDED entry every
#     Rust binary carries. The aarch64 cross runtime ships it at
#     /usr/aarch64-linux-gnu/lib/libgcc_s.so.1 (libgcc-s1-arm64-cross, a
#     dependency of gcc-12-aarch64-linux-gnu, already on the VPS); the
#     `libgcc` step copies it into the sysroot (into $LIBDIR, next to
#     libc.so.6), and the aarch64 rootfs build will take it from there —
#     the x86_64 rootfs takes the same file from the host multiarch dir
#     (build-rootfs-m4b.sh copy_lib).
#
# Usage (runs on the VPS in ~/dracos):
#   build-sysroot-aarch64.sh libxcrypt   build+install libxcrypt 4.5.2
#   build-sysroot-aarch64.sh libgcc      install libgcc_s.so.1 into the sysroot
#   build-sysroot-aarch64.sh build       cargo build --release --workspace (sysroot, aarch64)
#   build-sysroot-aarch64.sh verify      linkage + loader smoke tests
#   build-sysroot-aarch64.sh all         all three, in order
# Do NOT run while the aarch64 kernel build is running (2 vCPU / 956 MB RAM).
set -uo pipefail
cd ~/dracos/build/phase10 || exit 1
SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/aarch64}
# The aarch64 libdir is detected, not assumed (glibc may install to
# lib/ or lib64/ — see build-glibc-aarch64.sh). LIBPATH covers both
# lib dirs so the loader finds the libs wherever they landed.
if [ -f "$SYSROOT/lib64/ld-linux-aarch64.so.1" ]; then LIBDIR=lib64; else LIBDIR=lib; fi
LOADER=$SYSROOT/$LIBDIR/ld-linux-aarch64.so.1
LIBPATH=$SYSROOT/lib:$SYSROOT/usr/lib:$SYSROOT/lib64:$SYSROOT/usr/lib64
QEMU=qemu-aarch64-static
OUT=$HOME/dracos/target-sysroot/aarch64-unknown-linux-gnu/release
LOG=$PWD/m2-${1:-all}.log
XCRYPT_VER=4.5.2
XCRYPT_TARBALL="$HOME/dracos/build/phase3/sources/libxcrypt-${XCRYPT_VER}.tar.xz"
XCRYPT_SUM="$HOME/dracos/build/phase3/sources/libxcrypt-${XCRYPT_VER}.tar.xz.sha256sum"
XCRYPT_URL="https://github.com/besser82/libxcrypt/releases/download/v${XCRYPT_VER}/libxcrypt-${XCRYPT_VER}.tar.xz"
XCRYPT_SUM_URL="https://github.com/besser82/libxcrypt/releases/download/v${XCRYPT_VER}/libxcrypt-${XCRYPT_VER}.tar.xz.sha256sum"
export PATH="$HOME/dracos/toolchain/bin:$HOME/.cargo/bin:$PATH"

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1"; exit 1; }; }

step_libxcrypt() {
  need curl; need sha256sum; need make; need perl
  need aarch64-linux-gnu-gcc-12
  [ -d "$SYSROOT/$LIBDIR" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  mkdir -p src
  if [ ! -f "$XCRYPT_TARBALL" ]; then
    echo "libxcrypt tarball missing — downloading"
    mkdir -p "$(dirname "$XCRYPT_TARBALL")"
    curl -fL -o "$XCRYPT_TARBALL" "$XCRYPT_URL" || { echo "libxcrypt download failed"; exit 1; }
    curl -fsL -o "$XCRYPT_SUM" "$XCRYPT_SUM_URL" || { echo "sha256sum file download failed"; exit 1; }
  fi
  # The published .sha256sum also lists the .asc signature file, which we
  # do not download — verify the tarball line only. sha256sum -c reads
  # relative filenames, so run it from the tarball's directory.
  (cd "$(dirname "$XCRYPT_TARBALL")" && grep "libxcrypt-${XCRYPT_VER}.tar.xz$" "$(basename "$XCRYPT_SUM")" | sha256sum -c -) || { echo "LIBXCRYPT CHECKSUM MISMATCH"; exit 1; }
  echo "LIBXCRYPT SHA256 OK: $(sha256sum "$XCRYPT_TARBALL")"
  cd src || exit 1
  rm -rf "libxcrypt-${XCRYPT_VER}"
  tar xf "$XCRYPT_TARBALL" || { echo "extract failed"; exit 1; }
  cd "libxcrypt-${XCRYPT_VER}" || exit 1
  # Cross-configure (--host != --build) so configure never tries to RUN a
  # test program linked against the sysroot glibc. --libdir=/usr/lib: that
  # dir is in the aarch64 gcc-12 --sysroot search list. The -L flags are
  # load-bearing (see aarch64-dracos-gcc): without them -lc resolves to the
  # host glibc 2.35, which lacks __isoc23_strtoul.
  ./configure --host=aarch64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib --disable-static --disable-werror \
    CC="aarch64-linux-gnu-gcc-12 --sysroot=$SYSROOT -L$SYSROOT/usr/lib -L$SYSROOT/lib" || { echo "libxcrypt configure failed"; exit 1; }
  make -j2 || { echo "libxcrypt make failed"; exit 1; }
  make install DESTDIR="$SYSROOT" || { echo "libxcrypt install failed"; exit 1; }
  # Verify the install is sysroot-linked, not host-linked.
  [ -f "$SYSROOT/usr/lib/libcrypt.so.1" ] || { echo "libcrypt.so.1 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/crypt.h" ] || { echo "crypt.h not installed"; exit 1; }
  echo "libcrypt NEEDED: $(readelf -d "$SYSROOT/usr/lib/libcrypt.so.1" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
  "$QEMU" "$LOADER" --library-path "$LIBPATH" --list "$SYSROOT/usr/lib/libcrypt.so.1" 2>&1 | head -5
  cd "$PWD/../.." || exit 1 # back to build/phase10/
  rm -rf "src/libxcrypt-${XCRYPT_VER}"
  echo "LIBXCRYPT DONE: libcrypt.so.1 + crypt.h installed in sysroot"
}

step_libgcc() {
  # Every Rust binary NEEDEDs libgcc_s.so.1 (unwinding runtime). It is
  # not part of glibc, so the sysroot has none — and unlike x86_64 the
  # host loader has no 64-bit AArch64 fallback dir, so the verify's sysroot
  # loader cannot resolve it (verify failed 2026-11-29: "libgcc_s.so.1:
  # cannot open shared object file"). Source is the aarch64 cross runtime
  # dir, /usr/aarch64-linux-gnu/lib (libgcc-s1-arm64-cross, a dependency of
  # gcc-12-aarch64-linux-gnu — already on the VPS, no install needed).
  local src=/usr/aarch64-linux-gnu/lib/libgcc_s.so.1
  [ -f "$src" ] || { echo "libgcc_s.so.1 missing: $src (libgcc-s1-arm64-cross?)"; exit 1; }
  [ -d "$SYSROOT/$LIBDIR" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  cp -L "$src" "$SYSROOT/$LIBDIR/libgcc_s.so.1" || { echo "libgcc_s copy failed"; exit 1; }
  readelf -h "$SYSROOT/$LIBDIR/libgcc_s.so.1" | grep -q "Class:.*ELF64" || { echo "libgcc_s is not 64-bit AArch64"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" --list "$SYSROOT/$LIBDIR/libgcc_s.so.1" 2>&1 | head -3
  echo "LIBGCC DONE: libgcc_s.so.1 installed in sysroot $LIBDIR/"
}

step_build() {
  need cargo; need rustc; need qemu-aarch64-static
  [ -x "$PWD/aarch64-dracos-gcc" ] || { echo "linker wrapper missing: $PWD/aarch64-dracos-gcc"; exit 1; }
  [ -f "$SYSROOT/usr/lib/libcrypt.so.1" ] || { echo "libcrypt missing in sysroot — run 'libxcrypt' first"; exit 1; }
  [ -f "$SYSROOT/$LIBDIR/libgcc_s.so.1" ] || { echo "libgcc_s missing in sysroot — run 'libgcc' first"; exit 1; }
  cd ~/dracos || exit 1
  echo "=== sysroot cargo build (aarch64) started $(date -u +%FT%TZ) ==="
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$PWD/build/phase10/aarch64-dracos-gcc" \
    CARGO_TARGET_DIR="$HOME/dracos/target-sysroot" \
    cargo build --release --workspace --target aarch64-unknown-linux-gnu 2>&1 | tee "$LOG.build"
  test "${PIPESTATUS[0]}" -eq 0 || { echo "CARGO BUILD FAILED"; exit 1; }
  echo "=== cargo build exit 0 ==="
  for b in dracsh drac-coreutils dracinit dracgetty draclogin dracdev draclog dracbuild dracpkg drackey dracpol dracbox dracnet dracdisk dracfm-tui dracedit dracmon-tui dracsettings-tui; do
    [ -x "$OUT/$b" ] || { echo "binary missing: $OUT/$b"; exit 1; }
    echo "$b: $(stat -c %s "$OUT/$b") bytes"
  done
  echo "SYSROOT BUILD DONE"
}

step_verify() {
  need readelf; need qemu-aarch64-static
  [ -d "$OUT" ] || { echo "sysroot build missing: $OUT (run 'build' first)"; exit 1; }
  [ -x "$LOADER" ] || { echo "sysroot loader missing: $LOADER"; exit 1; }
  echo "=== linkage (readelf -d NEEDED) ==="
  for b in dracsh drac-coreutils dracinit dracgetty draclogin dracdev draclog dracpkg drackey dracpol dracbox dracnet dracdisk dracfm-tui dracedit dracmon-tui dracsettings-tui; do
    echo "-- $b: $(readelf -d "$OUT/$b" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
  done
  echo "=== max GLIBC version required (must be <= 2.44) ==="
  for b in dracsh drac-coreutils dracinit dracgetty draclogin dracdev draclog dracpkg drackey dracpol dracbox dracnet dracdisk dracfm-tui dracedit dracmon-tui dracsettings-tui; do
    max=$(readelf -V "$OUT/$b" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
    echo "$b: max $max"
    case "$max" in GLIBC_2.4[5-9]*|GLIBC_2.[5-9]*|GLIBC_[3-9]*) echo "  FAIL: requires $max > 2.44"; exit 1;; esac
  done
  echo "=== link-time proof: some binary must require GLIBC > 2.35 ==="
  # The host glibc is 2.35, so a requirement above 2.35 can only have come
  # from linking against the sysroot glibc 2.44 — a binary whose max
  # requirement is <= 2.35 is indistinguishable from a host-linked one.
  found_newer=0
  for b in dracsh drac-coreutils dracinit dracgetty draclogin dracdev draclog; do
    max=$(readelf -V "$OUT/$b" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
    case "$max" in
      GLIBC_2.3[6-9]*|GLIBC_2.4*) found_newer=1; echo "$b requires $max (> host 2.35) — sysroot link proven";;
    esac
  done
  [ "$found_newer" -eq 1 ] || { echo "FAIL: no binary requires GLIBC > 2.35 — link may have used the host libc"; exit 1; }
  echo "=== negative control: host loader must NOT run drac-coreutils ==="
  # drac-coreutils requires GLIBC_2.39; dracsh only requires 2.34, so it
  # runs under the host loader too — it is the wrong control. (On aarch64
  # the host loader also refuses the 64-bit AArch64 ELF class outright.)
  if "$OUT/drac-coreutils" uname >/tmp/p10m2-neg.out 2>/tmp/p10m2-neg.err; then
    echo "FAIL: drac-coreutils ran under the host loader despite GLIBC_2.39"
    exit 1
  fi
  echo "host loader refuses as expected: $(head -1 /tmp/p10m2-neg.err)"
  echo "=== positive: sysroot loader runs dracsh ==="
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracsh" -c 'echo SYSROOT-DRACSH-OK; x=$((6*7)); echo "arith=$x"' || { echo "dracsh under sysroot loader FAILED"; exit 1; }
  echo "=== dracsh smoke corpus under sysroot loader ==="
  cat > /tmp/p10m2-smoke.sh <<'EOS'
for i in 1 2 3; do echo "loop-$i"; done
if [ 2 -gt 1 ]; then echo if-ok; fi
greet() { echo "hello $1"; }
greet world
[[ "abc" == a* ]] && echo glob-ok
cat <<EOF
heredoc-line
EOF
x=$(echo sub-out); echo "cmdsubst=$x"
ls / | head -1 >/dev/null && echo pipe-ok
EOS
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracsh" /tmp/p10m2-smoke.sh || { echo "dracsh smoke corpus FAILED"; exit 1; }
  echo "=== drac-coreutils applets under sysroot loader ==="
  C="$LOADER --library-path $LIBPATH $OUT/drac-coreutils"
  # (no `echo` applet in drac-coreutils — that is a dracsh builtin)
  $C printenv HOME || exit 1
  $C ls / | head -3 || exit 1
  printf 'b\na\n' | $C sort | head -2 || exit 1
  printf 'hello\n' | $C sha256sum || exit 1
  printf 'hello\n' | $C md5sum || exit 1
  printf 'hello\n' | $C grep hello || exit 1
  $C uname -s -r || exit 1
  $C seq 1 3 || exit 1
  $C wc -l /etc/hostname 2>/dev/null || $C wc -l /etc/passwd || exit 1
  $C date +%Y || exit 1
  echo "=== draclogin resolves libcrypt from the sysroot ==="
  "$QEMU" "$LOADER" --library-path "$LIBPATH" --list "$OUT/draclogin" | grep -E 'libcrypt|libc\.so' || { echo "draclogin libcrypt resolution FAILED"; exit 1; }
  echo "=== dracpkg + zstd smoke (sysroot loader) ==="
  # Phase 6 M6 pattern, aarch64 edition: dracpkg shells out to `zstd`, so
  # the smoke puts a tiny `zstd` shim first in PATH: it execs the real
  # aarch64 sysroot zstd via the aarch64 sysroot loader — exactly what the
  # guest kernel does via the binary's own INTERP.
  [ -x "$SYSROOT/usr/bin/zstd" ] || { echo "zstd CLI missing in sysroot — run build/phase10/build-zstd-cli-aarch64.sh first"; exit 1; }
  SMOKE=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  mkdir -p "$SMOKE/bin" "$SMOKE/pkg/usr/bin"
  cat > "$SMOKE/bin/zstd" <<EOS
#!/bin/sh
exec "$QEMU" "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
  chmod +x "$SMOKE/bin/zstd"
  cat > "$SMOKE/pkg/manifest.toml" <<'EOF'
name = "smoke-pkg"
version = "0.1.0"
arch = "aarch64"
description = "Phase 10 M2 sysroot smoke package (dracpkg + zstd round-trip)"
license = "GPL-3.0-or-later"
EOF
  printf '#!/bin/sh\necho smoke-pkg-ok\n' > "$SMOKE/pkg/usr/bin/smoke"
  chmod 755 "$SMOKE/pkg/usr/bin/smoke"
  DRACPKG_RUN="env PATH=$SMOKE/bin:$SYSROOT/usr/bin:$PATH $QEMU $LOADER --library-path $LIBPATH $OUT/dracpkg"
  $DRACPKG_RUN build "$SMOKE/pkg" --level 3 -o "$SMOKE/smoke.drac" \
    || { echo "dracpkg build smoke FAILED"; rm -rf "$SMOKE"; exit 1; }
  [ -s "$SMOKE/smoke.drac" ] || { echo "dracpkg build produced an empty .drac"; rm -rf "$SMOKE"; exit 1; }
  $DRACPKG_RUN info "$SMOKE/smoke.drac" > "$SMOKE/info.out" 2>&1 \
    || { echo "dracpkg info smoke FAILED"; cat "$SMOKE/info.out"; rm -rf "$SMOKE"; exit 1; }
  grep -q "smoke-pkg" "$SMOKE/info.out" || { echo "dracpkg info output lacks the package name"; cat "$SMOKE/info.out"; rm -rf "$SMOKE"; exit 1; }
  grep -q "zstd (current)" "$SMOKE/info.out" || { echo "dracpkg info framing is not zstd"; cat "$SMOKE/info.out"; rm -rf "$SMOKE"; exit 1; }
  echo "dracpkg build+info round-trip: OK ($(stat -c %s "$SMOKE/smoke.drac") bytes, zstd framing)"
  cp "$SMOKE/smoke.drac" "$SMOKE/tampered.drac"
  printf '\xFF' | dd of="$SMOKE/tampered.drac" bs=1 seek=20 conv=notrunc 2>/dev/null
  if $DRACPKG_RUN info "$SMOKE/tampered.drac" >/dev/null 2>&1; then
    echo "FAIL: tampered .drac passed dracpkg info"; rm -rf "$SMOKE"; exit 1
  fi
  echo "tampered .drac refused by info: OK"
  rm -rf "$SMOKE"
  echo "=== drackey smoke (sysroot loader) ==="
  # Phase 7 M4 pattern, aarch64 edition: init/set/get round-trip through
  # the sysroot drackey, under setsid (no controlling terminal) so
  # passwords come from stdin. The fixture root is a temp dir
  # (DRACKEY_ROOT), never the live /etc.
  SMOKE2=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  mkdir -p "$SMOKE2/etc" "$SMOKE2/home/drac"
  printf 'root:x:0:0:root:/root:/bin/sh\ndrac:x:60001:60001:drac:%s/home/drac:/bin/sh\n' "$SMOKE2" > "$SMOKE2/etc/passwd"
  printf 'root:x:0:\ndrac:x:60001:\n' > "$SMOKE2/etc/group"
  DRACKEY_RUN="env DRACKEY_ROOT=$SMOKE2 DRACKEY_UID=60001 $QEMU $LOADER --library-path $LIBPATH $OUT/drackey"
  printf 'correct horse battery staple\ncorrect horse battery staple\n' | setsid $DRACKEY_RUN init \
    || { echo "drackey init smoke FAILED"; rm -rf "$SMOKE2"; exit 1; }
  printf 'correct horse battery staple\ns3cret-value\n' | setsid $DRACKEY_RUN set wifi-home \
    || { echo "drackey set smoke FAILED"; rm -rf "$SMOKE2"; exit 1; }
  printf 'correct horse battery staple\n' | setsid $DRACKEY_RUN get wifi-home > "$SMOKE2/get.out" 2>&1 \
    || { echo "drackey get smoke FAILED"; cat "$SMOKE2/get.out"; rm -rf "$SMOKE2"; exit 1; }
  grep -q "^s3cret-value$" "$SMOKE2/get.out" || { echo "drackey get returned the wrong value"; cat "$SMOKE2/get.out"; rm -rf "$SMOKE2"; exit 1; }
  printf 'wrong password\n' | setsid $DRACKEY_RUN get wifi-home > "$SMOKE2/get-bad.out" 2>&1 \
    && { echo "FAIL: drackey get accepted a wrong password"; rm -rf "$SMOKE2"; exit 1; }
  echo "drackey init/set/get round-trip + wrong-password refusal: OK"
  rm -rf "$SMOKE2"
  echo "=== dracbox smoke (sysroot loader) ==="
  # Phase 7 M6 pattern, aarch64 edition: the sysroot dracbox runs the
  # sysroot dracsh (64-bit AArch64, via the sysroot loader under qemu-aarch64-static) — NOT the host
  # /bin/true: the aarch64 seccomp filter is arch-specific by design, so
  # a 64-bit host binary's syscalls would die SIGSYS under it. The
  # audit log is a temp file (DRAC_AUDIT_LOG) so the smoke never
  # touches /var/log.
  SMOKE3=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  DRACBOX_RUN="env DRAC_AUDIT_LOG=$SMOKE3/audit.log $QEMU $LOADER --library-path $LIBPATH $OUT/dracbox"
  DRACSH_AA64="$QEMU $LOADER --library-path $LIBPATH $OUT/dracsh"
  $DRACBOX_RUN -- $DRACSH_AA64 -c 'echo dracbox-true-ok' > "$SMOKE3/true.out" 2>&1 \
    || { echo "dracbox true smoke FAILED"; cat "$SMOKE3/true.out"; rm -rf "$SMOKE3"; exit 1; }
  grep -q "dracbox-true-ok" "$SMOKE3/true.out" || { echo "dracbox true output missing"; cat "$SMOKE3/true.out"; rm -rf "$SMOKE3"; exit 1; }
  $DRACBOX_RUN --net=none --ro-root -- $DRACSH_AA64 -c 'echo $$' > "$SMOKE3/pid.out" 2>&1 \
    || { echo "dracbox pid-ns smoke FAILED"; cat "$SMOKE3/pid.out"; rm -rf "$SMOKE3"; exit 1; }
  grep -q "^1$" "$SMOKE3/pid.out" || { echo "dracbox did not run as PID 1"; cat "$SMOKE3/pid.out"; rm -rf "$SMOKE3"; exit 1; }
  grep -q "dracbox.run" "$SMOKE3/audit.log" || { echo "dracbox audit record missing"; cat "$SMOKE3/audit.log" 2>/dev/null; rm -rf "$SMOKE3"; exit 1; }
  echo "dracbox true + pid-1 + audit: OK"
  rm -rf "$SMOKE3"
  echo "=== dracfm-tui smoke (sysroot loader) ==="
  # Phase 8 M2 pattern, aarch64 edition.
  SMOKE4=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracfm-tui" --help > "$SMOKE4/help.out" 2>&1 \
    || { echo "dracfm-tui --help smoke FAILED"; cat "$SMOKE4/help.out"; rm -rf "$SMOKE4"; exit 1; }
  grep -q "usage: dracfm-tui" "$SMOKE4/help.out" || { echo "dracfm-tui --help output lacks usage"; cat "$SMOKE4/help.out"; rm -rf "$SMOKE4"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracfm-tui" /tmp < /dev/null > "$SMOKE4/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracfm-tui accepted a non-tty"; rm -rf "$SMOKE4"; exit 1; }
  grep -q "not ttys" "$SMOKE4/notty.out" || { echo "dracfm-tui non-tty refusal lacks the message"; cat "$SMOKE4/notty.out"; rm -rf "$SMOKE4"; exit 1; }
  echo "dracfm-tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE4"
  echo "=== dracedit smoke (sysroot loader) ==="
  # Phase 8 M3 pattern, aarch64 edition.
  SMOKE5=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracedit" --help > "$SMOKE5/help.out" 2>&1 \
    || { echo "dracedit --help smoke FAILED"; cat "$SMOKE5/help.out"; rm -rf "$SMOKE5"; exit 1; }
  grep -q "usage: dracedit" "$SMOKE5/help.out" || { echo "dracedit --help output lacks usage"; cat "$SMOKE5/help.out"; rm -rf "$SMOKE5"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracedit" /tmp < /dev/null > "$SMOKE5/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracedit accepted a non-tty"; rm -rf "$SMOKE5"; exit 1; }
  grep -q "not ttys" "$SMOKE5/notty.out" || { echo "dracedit non-tty refusal lacks the message"; cat "$SMOKE5/notty.out"; rm -rf "$SMOKE5"; exit 1; }
  echo "dracedit --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE5"
  echo "=== dracmon-tui + draclog view smoke (sysroot loader) ==="
  # Phase 8 M4 pattern, aarch64 edition.
  SMOKE6=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracmon-tui" --help > "$SMOKE6/help.out" 2>&1 \
    || { echo "dracmon-tui --help smoke FAILED"; cat "$SMOKE6/help.out"; rm -rf "$SMOKE6"; exit 1; }
  grep -q "usage: dracmon-tui" "$SMOKE6/help.out" || { echo "dracmon-tui --help output lacks usage"; cat "$SMOKE6/help.out"; rm -rf "$SMOKE6"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracmon-tui" < /dev/null > "$SMOKE6/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracmon-tui accepted a non-tty"; rm -rf "$SMOKE6"; exit 1; }
  grep -q "not ttys" "$SMOKE6/notty.out" || { echo "dracmon-tui non-tty refusal lacks the message"; cat "$SMOKE6/notty.out"; rm -rf "$SMOKE6"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/draclog" view --help > "$SMOKE6/view-help.out" 2>&1 \
    || { echo "draclog view --help smoke FAILED"; cat "$SMOKE6/view-help.out"; rm -rf "$SMOKE6"; exit 1; }
  grep -q "usage: draclog view" "$SMOKE6/view-help.out" || { echo "draclog view --help output lacks usage"; cat "$SMOKE6/view-help.out"; rm -rf "$SMOKE6"; exit 1; }
  echo "dracmon-tui --help + non-tty refusal + draclog view --help under sysroot loader: OK"
  rm -rf "$SMOKE6"
  echo "=== dracpkg tui smoke (sysroot loader) ==="
  # Phase 8 M5 pattern, aarch64 edition.
  SMOKE7=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracpkg" tui --help > "$SMOKE7/help.out" 2>&1 \
    || { echo "dracpkg tui --help smoke FAILED"; cat "$SMOKE7/help.out"; rm -rf "$SMOKE7"; exit 1; }
  grep -q "usage: dracpkg tui" "$SMOKE7/help.out" || { echo "dracpkg tui --help output lacks usage"; cat "$SMOKE7/help.out"; rm -rf "$SMOKE7"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracpkg" tui < /dev/null > "$SMOKE7/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracpkg tui accepted a non-tty"; rm -rf "$SMOKE7"; exit 1; }
  grep -q "not ttys" "$SMOKE7/notty.out" || { echo "dracpkg tui non-tty refusal lacks the message"; cat "$SMOKE7/notty.out"; rm -rf "$SMOKE7"; exit 1; }
  echo "dracpkg tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE7"
  echo "=== dracnet + dracdisk tui smoke (sysroot loader) ==="
  # Phase 8 M6 pattern, aarch64 edition.
  SMOKE8=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracnet" tui --help > "$SMOKE8/net-help.out" 2>&1 \
    || { echo "dracnet tui --help smoke FAILED"; cat "$SMOKE8/net-help.out"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "usage: dracnet tui" "$SMOKE8/net-help.out" || { echo "dracnet tui --help output lacks usage"; cat "$SMOKE8/net-help.out"; rm -rf "$SMOKE8"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracnet" tui < /dev/null > "$SMOKE8/net-notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracnet tui accepted a non-tty"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "not ttys" "$SMOKE8/net-notty.out" || { echo "dracnet tui non-tty refusal lacks the message"; cat "$SMOKE8/net-notty.out"; rm -rf "$SMOKE8"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracdisk" tui --help > "$SMOKE8/disk-help.out" 2>&1 \
    || { echo "dracdisk tui --help smoke FAILED"; cat "$SMOKE8/disk-help.out"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "usage: dracdisk tui" "$SMOKE8/disk-help.out" || { echo "dracdisk tui --help output lacks usage"; cat "$SMOKE8/disk-help.out"; rm -rf "$SMOKE8"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracdisk" tui < /dev/null > "$SMOKE8/disk-notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracdisk tui accepted a non-tty"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "not ttys" "$SMOKE8/disk-notty.out" || { echo "dracdisk tui non-tty refusal lacks the message"; cat "$SMOKE8/disk-notty.out"; rm -rf "$SMOKE8"; exit 1; }
  echo "dracnet tui + dracdisk tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE8"
  echo "=== dracsettings-tui smoke (sysroot loader) ==="
  # Phase 8 M7 pattern, aarch64 edition.
  SMOKE9=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracsettings-tui" --help > "$SMOKE9/help.out" 2>&1 \
    || { echo "dracsettings-tui --help smoke FAILED"; cat "$SMOKE9/help.out"; rm -rf "$SMOKE9"; exit 1; }
  grep -q "usage: dracsettings-tui" "$SMOKE9/help.out" || { echo "dracsettings-tui --help output lacks usage"; cat "$SMOKE9/help.out"; rm -rf "$SMOKE9"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracsettings-tui" < /dev/null > "$SMOKE9/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracsettings-tui accepted a non-tty"; rm -rf "$SMOKE9"; exit 1; }
  grep -q "not ttys" "$SMOKE9/notty.out" || { echo "dracsettings-tui non-tty refusal lacks the message"; cat "$SMOKE9/notty.out"; rm -rf "$SMOKE9"; exit 1; }
  echo "dracsettings-tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE9"
  echo "=== dracinit ctl smoke (sysroot loader) ==="
  # Phase 8 M7 control channel pattern, aarch64 edition.
  SMOKE10=$(mktemp -d /tmp/p10m2-smoke.XXXXXX)
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracinit" ctl --help > "$SMOKE10/help.out" 2>&1 \
    || { echo "dracinit ctl --help smoke FAILED"; cat "$SMOKE10/help.out"; rm -rf "$SMOKE10"; exit 1; }
  grep -q "usage: dracinit ctl" "$SMOKE10/help.out" || { echo "dracinit ctl --help output lacks usage"; cat "$SMOKE10/help.out"; rm -rf "$SMOKE10"; exit 1; }
  "$QEMU" "$LOADER" --library-path "$LIBPATH" "$OUT/dracinit" ctl status > "$SMOKE10/status.out" 2>"$SMOKE10/status.err" \
    && { echo "FAIL: sysroot dracinit ctl status succeeded with no server"; rm -rf "$SMOKE10"; exit 1; }
  grep -q "is dracinit (PID 1) running?" "$SMOKE10/status.err" || { echo "dracinit ctl no-server message missing"; cat "$SMOKE10/status.err"; rm -rf "$SMOKE10"; exit 1; }
  echo "dracinit ctl --help + no-server refusal under sysroot loader: OK"
  rm -rf "$SMOKE10"
  echo "=== SYSROOT VERIFY DONE ==="
}

case "${1:-all}" in
  libxcrypt) step_libxcrypt 2>&1 | tee "$LOG.libxcrypt" ;;
  libgcc)    step_libgcc    2>&1 | tee "$LOG.libgcc" ;;
  build)     step_build     2>&1 | tee "$LOG.build2" ;;
  verify)    step_verify    2>&1 | tee "$LOG.verify" ;;
  all)       { step_libxcrypt; step_libgcc; step_build; step_verify; } 2>&1 | tee "$LOG.all" ;;
  *) echo "usage: $0 {libxcrypt|libgcc|build|verify|all}"; exit 1 ;;
esac
