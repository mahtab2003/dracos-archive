#!/bin/bash
# dracOS Phase 3 M4a — build dracsh + drac-coreutils (+ the rest of the
# workspace) against the Phase 1 sysroot glibc 2.44 and verify the result.
#
# Why: the Phase 2 test rootfs used host glibc 2.35 libs. Phase 3 closes
# that debt by linking the whole Rust workspace against the sysroot
# glibc 2.44, so the Core rootfs (M4b) ships one consistent libc.
#
# Layout: sysroot-linked builds live in a SEPARATE cargo target dir
# (~/dracos/target-sysroot) so the host-linked target/ cache is untouched.
# draclogin needs libcrypt, which glibc >= 2.34 no longer ships — the
# `libxcrypt` step builds libxcrypt 4.5.2 from source into the sysroot
# (headers + libcrypt.so.1 in $SYSROOT/usr/{include,lib}).
#
# Usage (runs on the VPS in ~/dracos):
#   build-sysroot.sh libxcrypt   fetch+verify+build+install libxcrypt 4.5.2
#   build-sysroot.sh build       cargo build --release --workspace (sysroot)
#   build-sysroot.sh verify      linkage + loader smoke tests
#   build-sysroot.sh all         all three, in order
set -uo pipefail
cd ~/dracos/build/phase3
SYSROOT=${DRACOS_SYSROOT:-$HOME/dracos/sysroot/x86_64}
LOADER=$SYSROOT/lib64/ld-linux-x86-64.so.2
LIBPATH=$SYSROOT/lib64:$SYSROOT/usr/lib64:$SYSROOT/usr/lib
OUT=$HOME/dracos/target-sysroot/release
LOG=$PWD/m4a-$1.log
XCRYPT_VER=4.5.2
export PATH="$HOME/.cargo/bin:$PATH"

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing tool: $1"; exit 1; }; }

step_libxcrypt() {
  need curl; need sha256sum; need make; need gcc-12; need perl
  [ -d "$SYSROOT/lib64" ] || { echo "sysroot missing: $SYSROOT"; exit 1; }
  mkdir -p sources src
  cd sources
  if [ ! -f "libxcrypt-${XCRYPT_VER}.tar.xz" ]; then
    curl -fLO "https://github.com/besser82/libxcrypt/releases/download/v${XCRYPT_VER}/libxcrypt-${XCRYPT_VER}.tar.xz" || { echo "libxcrypt download failed"; exit 1; }
  fi
  curl -fsLO "https://github.com/besser82/libxcrypt/releases/download/v${XCRYPT_VER}/libxcrypt-${XCRYPT_VER}.tar.xz.sha256sum" || { echo "sha256sum file download failed"; exit 1; }
  # The published .sha256sum also lists the .asc signature file, which we
  # do not download — verify the tarball line only.
  grep "libxcrypt-${XCRYPT_VER}.tar.xz$" "libxcrypt-${XCRYPT_VER}.tar.xz.sha256sum" | sha256sum -c - || { echo "LIBXCRYPT CHECKSUM MISMATCH"; exit 1; }
  echo "LIBXCRYPT SHA256 OK: $(sha256sum "libxcrypt-${XCRYPT_VER}.tar.xz")"
  cd ../src
  rm -rf "libxcrypt-${XCRYPT_VER}"
  tar xf "../sources/libxcrypt-${XCRYPT_VER}.tar.xz" || { echo "extract failed"; exit 1; }
  cd "libxcrypt-${XCRYPT_VER}"
  # Cross-configure (--host != --build) so configure never tries to RUN a
  # test program linked against the sysroot glibc (the host loader 2.35
  # cannot load it — see Phase 1 quirk note). --libdir=/usr/lib: that dir
  # is in gcc-12 --sysroot's search list (verified 2026-11-25).
  # The -L flags are load-bearing (see x86_64-dracos-gcc): without them
  # -lc resolves to the host glibc 2.35, which lacks __isoc23_strtoul.
  ./configure --host=x86_64-linux-gnu --build=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib --disable-static --disable-werror \
    CC="gcc-12 --sysroot=$SYSROOT -L$SYSROOT/usr/lib64 -L$SYSROOT/lib64" || { echo "libxcrypt configure failed"; exit 1; }
  make -j2 || { echo "libxcrypt make failed"; exit 1; }
  make install DESTDIR="$SYSROOT" || { echo "libxcrypt install failed"; exit 1; }
  # Verify the install is sysroot-linked, not host-linked.
  [ -f "$SYSROOT/usr/lib/libcrypt.so.1" ] || { echo "libcrypt.so.1 not installed"; exit 1; }
  [ -f "$SYSROOT/usr/include/crypt.h" ] || { echo "crypt.h not installed"; exit 1; }
  echo "libcrypt NEEDED: $(readelf -d "$SYSROOT/usr/lib/libcrypt.so.1" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
  "$LOADER" --library-path "$LIBPATH" --list "$SYSROOT/usr/lib/libcrypt.so.1" 2>&1 | head -5
  cd "$PWD/.." # back to src/
  rm -rf "libxcrypt-${XCRYPT_VER}"
  echo "LIBXCRYPT DONE: libcrypt.so.1 + crypt.h installed in sysroot"
}

step_build() {
  need cargo; need rustc
  [ -x "$PWD/x86_64-dracos-gcc" ] || { echo "linker wrapper missing: $PWD/x86_64-dracos-gcc"; exit 1; }
  [ -f "$SYSROOT/usr/lib/libcrypt.so.1" ] || { echo "libcrypt missing in sysroot — run 'libxcrypt' first"; exit 1; }
  cd ~/dracos
  echo "=== sysroot cargo build started $(date -u +%FT%TZ) ==="
  # Phase 11 M7: the GUI .pc files live in the sysroot closure dir
  # (build/phase11/install-gui-libs-sysroot.sh). They must win over
  # the host .pc files, so the sysroot closure dir comes first; the
  # host dirs follow, then the pre-existing sysroot from-source dirs
  # — so only GUI-lib resolution changes vs earlier phases.
  # PKG_CONFIG_SYSROOT_DIR is deliberately NOT set: it would rewrite
  # every -I/-L path for all crates, including ones that built fine
  # against host .pc files for 8 phases.
  export PKG_CONFIG_PATH="$SYSROOT/usr/lib/x86_64-linux-gnu/pkgconfig:/usr/lib/x86_64-linux-gnu/pkgconfig:/usr/lib/pkgconfig:$SYSROOT/usr/lib64/pkgconfig:$SYSROOT/usr/lib/pkgconfig"
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$PWD/build/phase3/x86_64-dracos-gcc" \
    CARGO_TARGET_DIR="$HOME/dracos/target-sysroot" \
    cargo build --release --workspace 2>&1 | tee "$LOG.build"
  test "${PIPESTATUS[0]}" -eq 0 || { echo "CARGO BUILD FAILED"; exit 1; }
  echo "=== cargo build exit 0 ==="
  # Phase 13 M7: the 18 new GUI apps + the notify daemon join the
  # shipped set (all built by the --workspace build above; the loop
  # only proves each binary exists).
  for b in dracsh drac-coreutils dracinit dracgetty draclogin dracdev draclog dracbuild dracpkg drackey dracpol dracbox dracnet dracdisk dracfm-tui dracedit dracmon-tui dracsettings-tui dracwm dracwm-test-client dracgreeter draclock dracsettings-gui dracdesk dracfm-gui dracinstall-gui dracterm dracstore-gui dracnotifyd draccalc-gui dracedit-gui dracimage-gui dracarchive-gui dractask-gui draclog-gui dracdisk-gui dracupdate-gui dracbackup-gui drackey-gui dracnet-gui draccal-gui draccontacts-gui dracclip-gui dracfont-gui dracshot-gui dracmedia-gui dracpdf-gui; do
    [ -x "$OUT/$b" ] || { echo "binary missing: $OUT/$b"; exit 1; }
    echo "$b: $(stat -c %s "$OUT/$b") bytes"
  done
  echo "SYSROOT BUILD DONE"
}

step_verify() {
  need readelf
  [ -d "$OUT" ] || { echo "sysroot build missing: $OUT (run 'build' first)"; exit 1; }
  [ -x "$LOADER" ] || { echo "sysroot loader missing: $LOADER"; exit 1; }
  echo "=== linkage (readelf -d NEEDED) ==="
  for b in dracsh drac-coreutils dracinit dracgetty draclogin dracdev draclog dracpkg drackey dracpol dracbox dracnet dracdisk dracfm-tui dracedit dracmon-tui dracsettings-tui dracwm dracwm-test-client dracgreeter draclock dracsettings-gui dracdesk dracfm-gui dracinstall-gui dracterm dracstore-gui dracnotifyd draccalc-gui dracedit-gui dracimage-gui dracarchive-gui dractask-gui draclog-gui dracdisk-gui dracupdate-gui dracbackup-gui drackey-gui dracnet-gui draccal-gui draccontacts-gui dracclip-gui dracfont-gui dracshot-gui dracmedia-gui dracpdf-gui; do
    echo "-- $b: $(readelf -d "$OUT/$b" | awk '/NEEDED/ {print $5}' | tr '\n' ' ')"
  done
  echo "=== max GLIBC version required (must be <= 2.44) ==="
  for b in dracsh drac-coreutils dracinit dracgetty draclogin dracdev draclog dracpkg drackey dracpol dracbox dracnet dracdisk dracfm-tui dracedit dracmon-tui dracsettings-tui dracwm dracwm-test-client dracgreeter draclock dracsettings-gui dracdesk dracfm-gui dracinstall-gui dracterm dracstore-gui dracnotifyd draccalc-gui dracedit-gui dracimage-gui dracarchive-gui dractask-gui draclog-gui dracdisk-gui dracupdate-gui dracbackup-gui drackey-gui dracnet-gui draccal-gui draccontacts-gui dracclip-gui dracfont-gui dracshot-gui dracmedia-gui dracpdf-gui; do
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
  # drac-coreutils requires GLIBC_2.39 (see above); dracsh only requires
  # 2.34, so it runs under the host loader too — it is the wrong control.
  if "$OUT/drac-coreutils" uname >/tmp/m4a-neg.out 2>/tmp/m4a-neg.err; then
    echo "FAIL: drac-coreutils ran under the host loader despite GLIBC_2.39"
    exit 1
  fi
  echo "host loader refuses as expected: $(head -1 /tmp/m4a-neg.err)"
  echo "=== positive: sysroot loader runs dracsh ==="
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracsh" -c 'echo SYSROOT-DRACSH-OK; x=$((6*7)); echo "arith=$x"' || { echo "dracsh under sysroot loader FAILED"; exit 1; }
  echo "=== dracsh smoke corpus under sysroot loader ==="
  cat > /tmp/m4a-smoke.sh <<'EOS'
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
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracsh" /tmp/m4a-smoke.sh || { echo "dracsh smoke corpus FAILED"; exit 1; }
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
  "$LOADER" --library-path "$LIBPATH" --list "$OUT/draclogin" | grep -E 'libcrypt|libc\.so' || { echo "draclogin libcrypt resolution FAILED"; exit 1; }
  echo "=== dracpkg + zstd smoke (sysroot loader) ==="
  # Phase 6 M6: dracpkg shells out to `zstd` (design decision 2), so
  # the sysroot build is only proven by a real build/info round-trip
  # through the sysroot zstd. The host loader (glibc 2.35) cannot
  # exec a sysroot-linked binary directly (Phase 3 quirk), so the
  # smoke puts a tiny `zstd` shim first in PATH: it execs the real
  # sysroot zstd via the sysroot loader — exactly what the guest
  # kernel does via the binary's own INTERP. The shim tests
  # dracpkg's filter invocation, not the codec: the codec itself is
  # proven by build-zstd-cli.sh's loader round-trip.
  [ -x "$SYSROOT/usr/bin/zstd" ] || { echo "zstd CLI missing in sysroot — run build/phase6/build-zstd-cli.sh first"; exit 1; }
  SMOKE=$(mktemp -d /tmp/p6m6-smoke.XXXXXX)
  mkdir -p "$SMOKE/bin" "$SMOKE/pkg/usr/bin"
  cat > "$SMOKE/bin/zstd" <<EOS
#!/bin/sh
exec "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
  chmod +x "$SMOKE/bin/zstd"
  cat > "$SMOKE/pkg/manifest.toml" <<'EOF'
name = "smoke-pkg"
version = "0.1.0"
arch = "x86_64"
description = "Phase 6 M6 sysroot smoke package (dracpkg + zstd round-trip)"
license = "GPL-3.0-or-later"
EOF
  printf '#!/bin/sh\necho smoke-pkg-ok\n' > "$SMOKE/pkg/usr/bin/smoke"
  chmod 755 "$SMOKE/pkg/usr/bin/smoke"
  DRACPKG_RUN="env PATH=$SMOKE/bin:$SYSROOT/usr/bin:$PATH $LOADER --library-path $LIBPATH $OUT/dracpkg"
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
  # Phase 7 M4: init/set/get round-trip through the sysroot drackey,
  # under setsid (no controlling terminal) so passwords come from
  # stdin. The fixture root is a temp dir (DRACKEY_ROOT), never the
  # live /etc.
  SMOKE2=$(mktemp -d /tmp/p7m4-smoke.XXXXXX)
  mkdir -p "$SMOKE2/etc" "$SMOKE2/home/drac"
  printf 'root:x:0:0:root:/root:/bin/sh\ndrac:x:60001:60001:drac:%s/home/drac:/bin/sh\n' "$SMOKE2" > "$SMOKE2/etc/passwd"
  printf 'root:x:0:\ndrac:x:60001:\n' > "$SMOKE2/etc/group"
  DRACKEY_RUN="env DRACKEY_ROOT=$SMOKE2 DRACKEY_UID=60001 $LOADER --library-path $LIBPATH $OUT/drackey"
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
  # Phase 7 M6: the sysroot dracbox runs /bin/true and a shell that
  # must see itself as PID 1; the audit log is a temp file
  # (DRAC_AUDIT_LOG) so the smoke never touches /var/log.
  SMOKE3=$(mktemp -d /tmp/p7m6-smoke.XXXXXX)
  DRACBOX_RUN="env DRAC_AUDIT_LOG=$SMOKE3/audit.log $LOADER --library-path $LIBPATH $OUT/dracbox"
  $DRACBOX_RUN -- /bin/true \
    || { echo "dracbox true smoke FAILED"; rm -rf "$SMOKE3"; exit 1; }
  $DRACBOX_RUN --net=none --ro-root -- /bin/sh -c 'echo $$' > "$SMOKE3/pid.out" 2>&1 \
    || { echo "dracbox pid-ns smoke FAILED"; cat "$SMOKE3/pid.out"; rm -rf "$SMOKE3"; exit 1; }
  grep -q "^1$" "$SMOKE3/pid.out" || { echo "dracbox did not run as PID 1"; cat "$SMOKE3/pid.out"; rm -rf "$SMOKE3"; exit 1; }
  grep -q "dracbox.run" "$SMOKE3/audit.log" || { echo "dracbox audit record missing"; cat "$SMOKE3/audit.log" 2>/dev/null; rm -rf "$SMOKE3"; exit 1; }
  echo "dracbox true + pid-1 + audit: OK"
  rm -rf "$SMOKE3"
  echo "=== dracfm-tui smoke (sysroot loader) ==="
  # Phase 8 M2: the sysroot dracfm-tui prints --help under the
  # sysroot loader (it links the sysroot glibc) and refuses a
  # non-tty stdin instead of emitting escape soup. Outputs live
  # under a mktemp dir, never fixed /tmp paths (Phase 7 lesson).
  SMOKE4=$(mktemp -d /tmp/p8m2-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracfm-tui" --help > "$SMOKE4/help.out" 2>&1 \
    || { echo "dracfm-tui --help smoke FAILED"; cat "$SMOKE4/help.out"; rm -rf "$SMOKE4"; exit 1; }
  grep -q "usage: dracfm-tui" "$SMOKE4/help.out" || { echo "dracfm-tui --help output lacks usage"; cat "$SMOKE4/help.out"; rm -rf "$SMOKE4"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracfm-tui" /tmp < /dev/null > "$SMOKE4/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracfm-tui accepted a non-tty"; rm -rf "$SMOKE4"; exit 1; }
  grep -q "not ttys" "$SMOKE4/notty.out" || { echo "dracfm-tui non-tty refusal lacks the message"; cat "$SMOKE4/notty.out"; rm -rf "$SMOKE4"; exit 1; }
  echo "dracfm-tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE4"
  echo "=== dracedit smoke (sysroot loader) ==="
  # Phase 8 M3: the sysroot dracedit prints --help under the
  # sysroot loader (it links the sysroot glibc) and refuses a
  # non-tty stdin instead of emitting escape soup. Outputs live
  # under a mktemp dir, never fixed /tmp paths (Phase 7 lesson).
  SMOKE5=$(mktemp -d /tmp/p8m3-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracedit" --help > "$SMOKE5/help.out" 2>&1 \
    || { echo "dracedit --help smoke FAILED"; cat "$SMOKE5/help.out"; rm -rf "$SMOKE5"; exit 1; }
  grep -q "usage: dracedit" "$SMOKE5/help.out" || { echo "dracedit --help output lacks usage"; cat "$SMOKE5/help.out"; rm -rf "$SMOKE5"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracedit" /tmp < /dev/null > "$SMOKE5/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracedit accepted a non-tty"; rm -rf "$SMOKE5"; exit 1; }
  grep -q "not ttys" "$SMOKE5/notty.out" || { echo "dracedit non-tty refusal lacks the message"; cat "$SMOKE5/notty.out"; rm -rf "$SMOKE5"; exit 1; }
  echo "dracedit --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE5"
  echo "=== dracmon-tui + draclog view smoke (sysroot loader) ==="
  # Phase 8 M4: the sysroot dracmon-tui prints --help under the
  # sysroot loader and refuses a non-tty stdin; the sysroot
  # draclog answers `view --help`. Outputs live under a mktemp
  # dir, never fixed /tmp paths (Phase 7 lesson).
  SMOKE6=$(mktemp -d /tmp/p8m4-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracmon-tui" --help > "$SMOKE6/help.out" 2>&1 \
    || { echo "dracmon-tui --help smoke FAILED"; cat "$SMOKE6/help.out"; rm -rf "$SMOKE6"; exit 1; }
  grep -q "usage: dracmon-tui" "$SMOKE6/help.out" || { echo "dracmon-tui --help output lacks usage"; cat "$SMOKE6/help.out"; rm -rf "$SMOKE6"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracmon-tui" < /dev/null > "$SMOKE6/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracmon-tui accepted a non-tty"; rm -rf "$SMOKE6"; exit 1; }
  grep -q "not ttys" "$SMOKE6/notty.out" || { echo "dracmon-tui non-tty refusal lacks the message"; cat "$SMOKE6/notty.out"; rm -rf "$SMOKE6"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/draclog" view --help > "$SMOKE6/view-help.out" 2>&1 \
    || { echo "draclog view --help smoke FAILED"; cat "$SMOKE6/view-help.out"; rm -rf "$SMOKE6"; exit 1; }
  grep -q "usage: draclog view" "$SMOKE6/view-help.out" || { echo "draclog view --help output lacks usage"; cat "$SMOKE6/view-help.out"; rm -rf "$SMOKE6"; exit 1; }
  echo "dracmon-tui --help + non-tty refusal + draclog view --help under sysroot loader: OK"
  rm -rf "$SMOKE6"
  echo "=== dracpkg tui smoke (sysroot loader) ==="
  # Phase 8 M5: the sysroot dracpkg answers `tui --help` under the
  # sysroot loader and refuses a non-tty stdin. Outputs live under
  # a mktemp dir, never fixed /tmp paths (Phase 7 lesson).
  SMOKE7=$(mktemp -d /tmp/p8m5-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracpkg" tui --help > "$SMOKE7/help.out" 2>&1 \
    || { echo "dracpkg tui --help smoke FAILED"; cat "$SMOKE7/help.out"; rm -rf "$SMOKE7"; exit 1; }
  grep -q "usage: dracpkg tui" "$SMOKE7/help.out" || { echo "dracpkg tui --help output lacks usage"; cat "$SMOKE7/help.out"; rm -rf "$SMOKE7"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracpkg" tui < /dev/null > "$SMOKE7/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracpkg tui accepted a non-tty"; rm -rf "$SMOKE7"; exit 1; }
  grep -q "not ttys" "$SMOKE7/notty.out" || { echo "dracpkg tui non-tty refusal lacks the message"; cat "$SMOKE7/notty.out"; rm -rf "$SMOKE7"; exit 1; }
  echo "dracpkg tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE7"
  echo "=== dracnet + dracdisk tui smoke (sysroot loader) ==="
  # Phase 8 M6: the sysroot dracnet/dracdisk answer `tui --help`
  # under the sysroot loader and refuse a non-tty stdin. Outputs
  # live under a mktemp dir, never fixed /tmp paths (Phase 7 lesson).
  SMOKE8=$(mktemp -d /tmp/p8m6-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracnet" tui --help > "$SMOKE8/net-help.out" 2>&1 \
    || { echo "dracnet tui --help smoke FAILED"; cat "$SMOKE8/net-help.out"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "usage: dracnet tui" "$SMOKE8/net-help.out" || { echo "dracnet tui --help output lacks usage"; cat "$SMOKE8/net-help.out"; rm -rf "$SMOKE8"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracnet" tui < /dev/null > "$SMOKE8/net-notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracnet tui accepted a non-tty"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "not ttys" "$SMOKE8/net-notty.out" || { echo "dracnet tui non-tty refusal lacks the message"; cat "$SMOKE8/net-notty.out"; rm -rf "$SMOKE8"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracdisk" tui --help > "$SMOKE8/disk-help.out" 2>&1 \
    || { echo "dracdisk tui --help smoke FAILED"; cat "$SMOKE8/disk-help.out"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "usage: dracdisk tui" "$SMOKE8/disk-help.out" || { echo "dracdisk tui --help output lacks usage"; cat "$SMOKE8/disk-help.out"; rm -rf "$SMOKE8"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracdisk" tui < /dev/null > "$SMOKE8/disk-notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracdisk tui accepted a non-tty"; rm -rf "$SMOKE8"; exit 1; }
  grep -q "not ttys" "$SMOKE8/disk-notty.out" || { echo "dracdisk tui non-tty refusal lacks the message"; cat "$SMOKE8/disk-notty.out"; rm -rf "$SMOKE8"; exit 1; }
  echo "dracnet tui + dracdisk tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE8"
  echo "=== dracsettings-tui smoke (sysroot loader) ==="
  # Phase 8 M7: the sysroot dracsettings-tui prints --help under
  # the sysroot loader and refuses a non-tty stdin. Outputs live
  # under a mktemp dir, never fixed /tmp paths (Phase 7 lesson).
  SMOKE9=$(mktemp -d /tmp/p8m7-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracsettings-tui" --help > "$SMOKE9/help.out" 2>&1 \
    || { echo "dracsettings-tui --help smoke FAILED"; cat "$SMOKE9/help.out"; rm -rf "$SMOKE9"; exit 1; }
  grep -q "usage: dracsettings-tui" "$SMOKE9/help.out" || { echo "dracsettings-tui --help output lacks usage"; cat "$SMOKE9/help.out"; rm -rf "$SMOKE9"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracsettings-tui" < /dev/null > "$SMOKE9/notty.out" 2>&1 \
    && { echo "FAIL: sysroot dracsettings-tui accepted a non-tty"; rm -rf "$SMOKE9"; exit 1; }
  grep -q "not ttys" "$SMOKE9/notty.out" || { echo "dracsettings-tui non-tty refusal lacks the message"; cat "$SMOKE9/notty.out"; rm -rf "$SMOKE9"; exit 1; }
  echo "dracsettings-tui --help + non-tty refusal under sysroot loader: OK"
  rm -rf "$SMOKE9"
  echo "=== dracinit ctl smoke (sysroot loader) ==="
  # Phase 8 M7 control channel: the sysroot dracinit answers
  # `ctl --help`, and `ctl status` with no PID 1 listening exits
  # 1 with the plain "is dracinit (PID 1) running?" message —
  # never a bare OS error, and never a PID 1 refusal (ctl is the
  # client path, handled before the PID check).
  SMOKE10=$(mktemp -d /tmp/p8m7ctl-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracinit" ctl --help > "$SMOKE10/help.out" 2>&1 \
    || { echo "dracinit ctl --help smoke FAILED"; cat "$SMOKE10/help.out"; rm -rf "$SMOKE10"; exit 1; }
  grep -q "usage: dracinit ctl" "$SMOKE10/help.out" || { echo "dracinit ctl --help output lacks usage"; cat "$SMOKE10/help.out"; rm -rf "$SMOKE10"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracinit" ctl status > "$SMOKE10/status.out" 2>"$SMOKE10/status.err" \
    && { echo "FAIL: sysroot dracinit ctl status succeeded with no server"; rm -rf "$SMOKE10"; exit 1; }
  grep -q "is dracinit (PID 1) running?" "$SMOKE10/status.err" || { echo "dracinit ctl no-server message missing"; cat "$SMOKE10/status.err"; rm -rf "$SMOKE10"; exit 1; }
  echo "dracinit ctl --help + no-server refusal under sysroot loader: OK"
  rm -rf "$SMOKE10"
  echo "=== Phase 12 GUI selftests (sysroot loader) ==="
  # Phase 12 M6: the four new GUI apps run their --selftest under the
  # sysroot loader, writing frames into a temp dir (never the milestone
  # build/phase12 frames). dracterm gets the sysroot dracsh explicitly,
  # so the PTY round-trip is sysroot-end-to-end; the store and fm
  # selftests get a temp fixture dir so nothing lands under the cwd.
  SMOKE11=$(mktemp -d /tmp/p12m6-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracdesk" --selftest --out-dir "$SMOKE11/desk" > "$SMOKE11/desk.out" 2>&1 \
    || { echo "dracdesk --selftest smoke FAILED"; cat "$SMOKE11/desk.out"; rm -rf "$SMOKE11"; exit 1; }
  grep -q "DESK-SELFTEST-OK" "$SMOKE11/desk.out" || { echo "dracdesk selftest marker missing"; cat "$SMOKE11/desk.out"; rm -rf "$SMOKE11"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracfm-gui" --selftest --out-dir "$SMOKE11/fm" --fixture-dir "$SMOKE11/fm-fixture" > "$SMOKE11/fm.out" 2>&1 \
    || { echo "dracfm-gui --selftest smoke FAILED"; cat "$SMOKE11/fm.out"; rm -rf "$SMOKE11"; exit 1; }
  grep -q "FM-SELFTEST-OK" "$SMOKE11/fm.out" || { echo "dracfm-gui selftest marker missing"; cat "$SMOKE11/fm.out"; rm -rf "$SMOKE11"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracterm" --selftest --shell "$OUT/dracsh" --out-dir "$SMOKE11/term" > "$SMOKE11/term.out" 2>&1 \
    || { echo "dracterm --selftest smoke FAILED"; cat "$SMOKE11/term.out"; rm -rf "$SMOKE11"; exit 1; }
  grep -q "TERM-SELFTEST-OK" "$SMOKE11/term.out" || { echo "dracterm selftest marker missing"; cat "$SMOKE11/term.out"; rm -rf "$SMOKE11"; exit 1; }
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracstore-gui" --selftest --out-dir "$SMOKE11/store" --fixture-dir "$SMOKE11/store-fixture" > "$SMOKE11/store.out" 2>&1 \
    || { echo "dracstore-gui --selftest smoke FAILED"; cat "$SMOKE11/store.out"; rm -rf "$SMOKE11"; exit 1; }
  grep -q "STORE-SELFTEST-OK" "$SMOKE11/store.out" || { echo "dracstore-gui selftest marker missing"; cat "$SMOKE11/store.out"; rm -rf "$SMOKE11"; exit 1; }
  echo "Phase 12 GUI selftests under sysroot loader: OK (dracdesk + dracfm-gui + dracterm + dracstore-gui)"
  rm -rf "$SMOKE11"
  echo "=== Phase 13 GUI selftests (sysroot loader) ==="
  # Phase 13 M7: all 18 new GUI apps run their --selftest under the
  # sysroot loader, writing frames into a temp dir (never the
  # milestone build/phase13 frames). Every selftest is self-contained
  # (built-in fixtures, fixed DejaVu font path — present on the VPS
  # host); dracedit-gui gets an explicit temp fixture dir so it
  # never touches the repo's build/phase13/edit-fixture.
  SMOKE12=$(mktemp -d /tmp/p13m7-smoke.XXXXXX)
  for spec in "draccalc-gui CALC-SELFTEST-OK" "dracedit-gui EDIT-SELFTEST-OK" "dracimage-gui IMAGE-SELFTEST-OK" "dracarchive-gui ARCHIVE-SELFTEST-OK" "dractask-gui TASK-SELFTEST-OK" "draclog-gui LOG-SELFTEST-OK" "dracdisk-gui DISK-SELFTEST-OK" "dracupdate-gui UPDATE-SELFTEST-OK" "dracbackup-gui BACKUP-SELFTEST-OK" "drackey-gui KEYCHAIN-SELFTEST-OK" "dracnet-gui NET-SELFTEST-OK" "draccal-gui CAL-SELFTEST-OK" "draccontacts-gui CONTACTS-SELFTEST-OK" "dracclip-gui CLIP-SELFTEST-OK" "dracfont-gui FONT-SELFTEST-OK" "dracshot-gui SHOT-SELFTEST-OK" "dracmedia-gui MEDIA-SELFTEST-OK" "dracpdf-gui PDF-SELFTEST-OK"; do
    set -- $spec
    bin="$1"; marker="$2"
    extra=""
    [ "$bin" = "dracedit-gui" ] && extra="--fixture-dir $SMOKE12/edit-fixture"
    # shellcheck disable=SC2086
    "$LOADER" --library-path "$LIBPATH" "$OUT/$bin" --selftest --out-dir "$SMOKE12/$bin" $extra > "$SMOKE12/$bin.out" 2>&1 \
      || { echo "$bin --selftest smoke FAILED"; cat "$SMOKE12/$bin.out"; rm -rf "$SMOKE12"; exit 1; }
    grep -q "$marker" "$SMOKE12/$bin.out" || { echo "$bin selftest marker $marker missing"; cat "$SMOKE12/$bin.out"; rm -rf "$SMOKE12"; exit 1; }
    echo "$bin --selftest: $marker"
  done
  echo "Phase 13 GUI selftests under sysroot loader: OK (18/18)"
  rm -rf "$SMOKE12"
  echo "=== Phase 14 GUI installer selftest (sysroot loader) ==="
  # Phase 14 M3 step 2: dracinstall-gui joins the sysroot set; its
  # --selftest runs under the sysroot loader with a temp --out-dir
  # (the selftest writes 10 PNGs) and must print INSTALL-SELFTEST-OK.
  SMOKE13=$(mktemp -d /tmp/p14m3-smoke.XXXXXX)
  "$LOADER" --library-path "$LIBPATH" "$OUT/dracinstall-gui" --selftest --out-dir "$SMOKE13/install" > "$SMOKE13/install.out" 2>&1 \
    || { echo "dracinstall-gui --selftest smoke FAILED"; cat "$SMOKE13/install.out"; rm -rf "$SMOKE13"; exit 1; }
  grep -q "INSTALL-SELFTEST-OK" "$SMOKE13/install.out" || { echo "dracinstall-gui selftest marker missing"; cat "$SMOKE13/install.out"; rm -rf "$SMOKE13"; exit 1; }
  echo "dracinstall-gui --selftest under sysroot loader: OK (INSTALL-SELFTEST-OK)"
  rm -rf "$SMOKE13"
  echo "=== SYSROOT VERIFY DONE ==="
}

case "${1:-all}" in
  libxcrypt) step_libxcrypt 2>&1 | tee "$LOG.libxcrypt" ;;
  build)     step_build     2>&1 | tee "$LOG.build2" ;;
  verify)    step_verify    2>&1 | tee "$LOG.verify" ;;
  all)       { step_libxcrypt; step_build; step_verify; } 2>&1 | tee "$LOG.all" ;;
  *) echo "usage: $0 {libxcrypt|build|verify|all}"; exit 1 ;;
esac
