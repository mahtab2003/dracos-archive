#!/bin/bash
# dracOS Phase 10 M2 — assemble the aarch64 Core+TUI rootfs for QEMU
# integration testing.
#
# Base is the Phase 8 rootfs staging (~/dracos/rootfs-p8/x86_64,
# untouched). The aarch64 deltas, all in this script:
#   - every Rust workspace binary is replaced with the aarch64 sysroot
#     build (target-sysroot/aarch64-unknown-linux-gnu/release), refreshed
#     only over an existing regular file (the p8 refresh rule: never
#     create a new entry, never follow a destination symlink — busybox
#     applets are symlinks and plain cp would clobber the target).
#   - The runtime lib dirs are DETECTED, not assumed — and the loader
#     dir and the lib dir are NOT the same on aarch64: glibc 2.44
#     installs the loader to lib/ (PT_INTERP /lib/ld-linux-aarch64.so.1)
#     but libc.so.6 to lib64/, and the loader's default search path is
#     /lib64 + /usr/lib64 ONLY (proven 2026-11-29 by qemu -strace: the
#     loader opens /lib64/libgcc_s.so.1 and /usr/lib64/..., never
#     /lib/...). So the loader is staged to $DST/$LOADERDIR (lib) and
#     the NEEDED libs to $DST/$LIBDIR (lib64), each detected from the
#     sysroot. Staging both into one dir was the rootfs run-1 failure:
#     libs in /lib were invisible to the loader. The p8 base's x86_64
#     libs are removed from BOTH lib dirs first. libgcc_s comes from
#     the sysroot
#     (build-sysroot-aarch64.sh libgcc step) — there is NO host
#     multiarch fallback for aarch64: a lib missing from the sysroot is
#     a sysroot defect, and the script fails rather than shipping a
#     host 64-bit AArch64 lib.
#   - busybox is replaced with the aarch64 static build
#     (build-busybox-aarch64.sh staging). The applet symlinks already
#     point at ../bin/busybox, so only the binary is replaced; the
#     script asserts the SUBSET (every staging busybox applet exists
#     in the aarch64 build — the 25 delta are drac-coreutils/dracsh/
#     iproute2 replacements in the staging, not busybox symlinks).
#   - kernel modules are replaced with the aarch64 build
#     (rootfs/aarch64/lib/modules/6.18.65-dracos); the aarch64 Image is
#     asserted md5-identical to the build-tree Image when the build
#     tree still exists — the kernel build dirs were removed in the
#     §6 cleanup (2026-11-30), so when the build-tree Image is gone
#     the staged copy in images/ (md5-verified at stage time, and
#     re-verified inside the Pi images by validate r4) is used as-is.
#   - the x86_64-only C userland is REMOVED, not shipped broken:
#     /bin/bash, iproute2 (ip/ss/bridge/tc), dropbear
#     (dropbear/dbclient/dropbearkey/dropbearconvert), wireguard-tools
#     (wg), openvpn, wpa_supplicant/wpa_cli/wpa_passphrase, nft.
#     These are M2 COMPLETENESS DEBT (see STATUS.md): the C tools
#     have no aarch64 cross-build yet, so the aarch64 image ships without
#     them. Consequences, all graceful by design: dracnet's
#     firewall_up() returns None when `nft` is absent (offline.rs);
#     dracpkg's curl_fetch is only used for http(s) repos; login
#     shells are /bin/dracsh (passwd), so no boot path needs bash.
#     /etc/shells drops the /bin/bash line. NOTHING in the Rust
#     workspace execs these tools on the boot path (verified by
#     grep over Command::new in the crates: only zstd, sleep, nft,
#     curl, dracedit).
#   - the /opt test repos are rebuilt for aarch64: the x86_64
#     dracpkg-test-repo-v2/v3/v4/v4-tampered + dracpkg-bad fixtures
#     are REMOVED (their .drac files carry arch=x86_64 and can never
#     install on aarch64); the TUI repo is rebuilt from the aarch64
#     binaries (mkpkg_bin, arch="aarch64", signed with the real repo
#     key) so the boot driver can still exercise the real edition
#     mechanism (Core state -> group install drac-tui -> group
#     remove) on aarch64. The repo signing pubkey is inherited from the
#     base and asserted, not assumed.
#
# Output: ~/dracos/images/aarch64/initramfs-p10m2-6.18.65-dracos.cpio.gz
#
# Usage: build-rootfs-aarch64.sh build   (foreground, light; ~2-4 min)
set -uo pipefail
cd ~/dracos/build/phase10 || exit 1
SRC=~/dracos/rootfs-p8/x86_64
DST=~/dracos/rootfs-p10m2/aarch64
OUT=~/dracos/images/aarch64
BIN=~/dracos/target-sysroot/aarch64-unknown-linux-gnu/release
SYSROOT=~/dracos/sysroot/aarch64
# The aarch64 lib dirs are detected, not assumed — SEPARATELY for the
# loader and the libs (see header): the loader lives where the sysroot
# has ld-linux-aarch64.so.1 (lib/ for this glibc 2.44 build, matching
# PT_INTERP), the libs live where the sysroot has libc.so.6 (lib64/),
# which is also the dir the loader searches by default.
if [ -f "$SYSROOT/lib/ld-linux-aarch64.so.1" ]; then LOADERDIR=lib;
elif [ -f "$SYSROOT/lib64/ld-linux-aarch64.so.1" ]; then LOADERDIR=lib64;
else echo "FATAL: no aarch64 loader in sysroot"; exit 1; fi
if [ -f "$SYSROOT/lib64/libc.so.6" ]; then LIBDIR=lib64;
elif [ -f "$SYSROOT/lib/libc.so.6" ]; then LIBDIR=lib;
else echo "FATAL: no aarch64 libc in sysroot"; exit 1; fi
BUSYBOX_STAGING=$PWD/staging/busybox-aarch64
KERNEL_BUILD=~/dracos/build/phase10/build/kernel-aarch64/arch/arm64/boot/Image
KERNEL_IMG=$OUT/Image-6.18.65-dracos
MODULES=~/dracos/rootfs/aarch64/lib/modules/6.18.65-dracos
KEY=~/dracos/.keys/dracos-repo-signing.key
PUB=~/dracos/repo/dracos-repo-signing.pub
WORK=$PWD/test-repo-tui-aarch64-build
LOG=$PWD/rootfs-p10m2-aarch64.log
TUI_BINARIES="dracfm-tui dracedit dracmon-tui dracsettings-tui"
# x86_64-only C userland removed from the aarch64 image (M2 debt, see header).
X86_ONLY="bin/bash sbin/ip sbin/ss sbin/bridge sbin/tc usr/bin/dbclient usr/bin/dropbearconvert usr/bin/dropbearkey usr/bin/wg usr/sbin/dropbear usr/sbin/nft usr/sbin/openvpn usr/sbin/wpa_cli usr/sbin/wpa_passphrase usr/sbin/wpa_supplicant"

build() {
  [ -d "$SRC" ] || { echo "p8 rootfs missing ($SRC)"; exit 1; }
  [ -x "$BUSYBOX_STAGING/bin/busybox" ] || { echo "aarch64 busybox missing ($BUSYBOX_STAGING/bin/busybox — run build-busybox-aarch64.sh build)"; exit 1; }
  for b in dracinit dracsh drac-coreutils dracpkg dracdisk dracnet dracdo dracdod draclogin dracdev dracgetty drackey dracbox draclog dracpol $TUI_BINARIES; do
    [ -x "$BIN/$b" ] || { echo "sysroot $b missing ($BIN/$b — run build-sysroot-aarch64.sh build)"; exit 1; }
  done
  [ -x "$SYSROOT/usr/bin/zstd" ] || { echo "sysroot zstd missing ($SYSROOT/usr/bin/zstd — run build-zstd-cli-aarch64.sh)"; exit 1; }
  [ -f "$KERNEL_BUILD" ] || [ -f "$KERNEL_IMG" ] || { echo "aarch64 Image missing (no build-tree kernel $KERNEL_BUILD and no staged kernel $KERNEL_IMG)"; exit 1; }
  [ -d "$MODULES" ] || { echo "aarch64 modules missing ($MODULES)"; exit 1; }
  [ -f "$MODULES/modules.dep" ] || { echo "aarch64 modules.dep missing"; exit 1; }
  [ -f "$KEY" ] || { echo "repo key missing ($KEY)"; exit 1; }
  [ -f "$PUB" ] || { echo "repo pubkey missing ($PUB)"; exit 1; }
  which cpio gzip python3 readelf file qemu-aarch64-static >/dev/null 2>&1 || { echo "cpio/gzip/python3/readelf/file/qemu-aarch64-static missing"; exit 1; }
  # The chroot smoke execs aarch64 ELFs on the x86_64 host: it needs
  # binfmt qemu-aarch64 registered (verified on the VPS 2026-11-29).
  # Fail fast here rather than halfway through the staging copy.
  [ -f /proc/sys/fs/binfmt_misc/qemu-aarch64 ] || { echo "FATAL: binfmt qemu-aarch64 not registered — chroot smoke cannot exec aarch64"; exit 1; }

  echo "=== rootfs-p10m2-aarch64 build started $(date -u +%FT%TZ) ===" | tee "$LOG"

  # Fresh staging copy (dracOS artefact; the p8 rootfs is untouched).
  # rm/cp run under sudo: a previous run leaves 0700 root-owned dirs
  # (.ssh, /etc/dropbear) that an unprivileged rm cannot remove
  # (found 2026-11-26 in the p5m6 build).
  sudo -n rm -rf "$DST"
  mkdir -p "$(dirname "$DST")" "$OUT"
  sudo -n cp -a "$SRC" "$DST" || { echo "staging copy failed"; exit 1; }
  [ -x "$DST/bin/busybox" ] || { echo "staging copy incomplete (no busybox)"; exit 1; }
  echo "staging copied from p8 rootfs: $(sudo -n find "$DST" | wc -l) entries" | tee -a "$LOG"

  # Guard for the cp-dereference bug (found 2026-11-25 in Phase 4):
  # plain `cp -a` FOLLOWS a destination symlink and overwrites the
  # target file. Record the x86_64 busybox size now and verify the
  # replacement below actually changed it.
  X86_BUSYBOX_SIZE=$(stat -c %s "$DST/bin/busybox")

  # --- aarch64 Image: assert the staged image matches the build tree.
  # The kernel build dirs were removed in the §6 cleanup (2026-11-30):
  # when the build-tree Image is gone, the staged copy in images/ is
  # the surviving authoritative kernel (staged from the build tree at
  # M2, md5 256a0a33…; re-verified inside the Pi images by validate r4)
  # and is used as-is.
  if [ -f "$KERNEL_BUILD" ]; then
    if [ -f "$KERNEL_IMG" ]; then
      if cmp -s "$KERNEL_BUILD" "$KERNEL_IMG"; then
        echo "aarch64 Image already staged, md5-identical to build tree" | tee -a "$LOG"
      else
        echo "staged aarch64 Image differs from build tree — re-copying" | tee -a "$LOG"
        cp "$KERNEL_BUILD" "$KERNEL_IMG"
      fi
    else
      cp "$KERNEL_BUILD" "$KERNEL_IMG"
    fi
  else
    echo "build-tree Image absent (§6 cleanup) — using staged kernel as-is: $KERNEL_IMG" | tee -a "$LOG"
  fi
  echo "Image-aarch64: $(stat -c %s "$KERNEL_IMG") bytes, md5 $(md5sum "$KERNEL_IMG" | cut -d' ' -f1)" | tee -a "$LOG"

  # --- busybox: replace the binary with the aarch64 static build. ------
  sudo -n cp "$BUSYBOX_STAGING/bin/busybox" "$DST/bin/busybox" || { echo "busybox copy failed"; exit 1; }
  sudo -n chmod 755 "$DST/bin/busybox"
  file "$DST/bin/busybox" | grep -q "ELF 64-bit LSB.*aarch64" || { echo "FATAL: staged busybox is not 64-bit AArch64"; exit 1; }
  file "$DST/bin/busybox" | grep -q "statically linked" || { echo "FATAL: staged busybox is not static"; exit 1; }
  [ "$(stat -c %s "$DST/bin/busybox")" != "$X86_BUSYBOX_SIZE" ] || { echo "FATAL: busybox size unchanged — replacement did not land"; exit 1; }
  # Applet symmetry: the aarch64 defconfig must cover every applet the
  # p8 staging still routes through busybox. This is a SUBSET check,
  # not equality: some aarch64 applets are deliberately NOT busybox
  # symlinks in the p8 staging — the drac-coreutils symlinks (Phase 3:
  # drac-coreutils replaced those busybox applets), /bin/sh points at
  # /bin/dracsh, and ip/tc are real iproute2 binaries (removed below
  # as x86_64-only). Installing busybox symlinks for those would
  # clobber the drac implementations, so they stay as they are. (The
  # subset check itself proves nothing in the staging is missing from
  # the aarch64 build; the M1 run proved the same shape for i686.)
  STAGED_APPLETS=$(sudo -n find "$DST/bin" "$DST/sbin" "$DST/usr/bin" "$DST/usr/sbin" -type l -lname '*busybox' 2>/dev/null | sed 's|.*/||' | sort)
  BUILT_APPLETS=$(find "$BUSYBOX_STAGING/bin" "$BUSYBOX_STAGING/sbin" "$BUSYBOX_STAGING/usr/bin" "$BUSYBOX_STAGING/usr/sbin" -type l 2>/dev/null | sed 's|.*/||' | sort)
  MISSING=$(comm -23 <(echo "$STAGED_APPLETS") <(echo "$BUILT_APPLETS"))
  [ -z "$MISSING" ] || { echo "FATAL: staging busybox applets missing from aarch64 build: $MISSING"; exit 1; }
  echo "busybox aarch64: $(stat -c %s "$DST/bin/busybox") bytes, $(echo "$STAGED_APPLETS" | wc -l) staging applet symlinks all covered by the aarch64 build ($(echo "$BUILT_APPLETS" | wc -l) applets; the $(( $(echo "$BUILT_APPLETS" | wc -l) - $(echo "$STAGED_APPLETS" | wc -l) )) delta are drac-coreutils/dracsh/iproute2 replacements, kept)" | tee -a "$LOG"

  # --- Refresh the Core workspace binaries from the aarch64 sysroot build.
  # Same rule as p8: copy ONLY over a regular file that already exists
  # in the staging (never create a new entry, never follow a symlink).
  # md5 is logged per file so a stale binary can never slip through.
  REFRESHED=""
  for src in "$BIN"/*; do
    [ -f "$src" ] || continue
    [ -x "$src" ] || continue
    name="$(basename "$src")"
    for d in usr/bin sbin bin usr/sbin; do
      dst="$DST/$d/$name"
      if [ -f "$dst" ] && [ ! -L "$dst" ]; then
        old_md5=$(sudo -n md5sum "$dst" | cut -d' ' -f1)
        sudo -n cp "$src" "$dst" || { echo "refresh copy failed: $name -> $d"; exit 1; }
        sudo -n chmod 755 "$dst"
        new_md5=$(sudo -n md5sum "$dst" | cut -d' ' -f1)
        sys_md5=$(md5sum "$src" | cut -d' ' -f1)
        [ "$new_md5" = "$sys_md5" ] || { echo "FATAL: refreshed $d/$name does not match sysroot ($new_md5 != $sys_md5)"; exit 1; }
        if [ "$old_md5" = "$new_md5" ]; then
          echo "  refresh $d/$name: unchanged ($old_md5)" >> "$LOG"
        else
          echo "  refresh $d/$name: $old_md5 -> $new_md5" >> "$LOG"
          REFRESHED="$REFRESHED $name"
        fi
        break
      fi
    done
  done
  echo "refreshed workspace binaries from aarch64 sysroot:$REFRESHED" | tee -a "$LOG"

  # The four TUI binaries are NOT installed in the image (the p8
  # Core-state invariant, kept for aarch64): the guest installs them
  # from the signed test repo below, so the boot driver tests the
  # real edition mechanism. Assert the base does not already carry
  # them, so the driver's Core-state check cannot pass vacuously
  # on a stale copy. Their runtime libs ARE copied into /lib (the
  # NEEDED loop below runs over the sysroot binaries directly): a
  # binary that is not itself in the image never gets its libs from
  # the loop over installed binaries (the Phase 6 M6 draclog
  # precedent), and the guest install would fail at first exec
  # without them.
  for b in $TUI_BINARIES; do
    [ ! -e "$DST/usr/bin/$b" ] || { echo "FATAL: base image already contains /usr/bin/$b"; exit 1; }
  done
  echo "Core-state invariant holds: no TUI binary in the base image" | tee -a "$LOG"
  # NOTE: dracinstall, dracbuild and dractui-demo are NOT installed
  # in the M2 image either. They are not on the boot path, and
  # per-arch installer media is Phase 14/20 scope (design §4) —
  # the M2 image is a QEMU boot-test initramfs, not live media.
  # Every expected binary must have landed in the staging (a binary
  # missing from the base entirely is a layout bug, not a refresh).
  for b in dracinit dracsh drac-coreutils dracpkg dracdisk dracnet dracdo dracdod draclogin dracdev dracgetty drackey dracbox draclog dracpol; do
    found=0
    for d in usr/bin sbin bin usr/sbin; do
      [ -f "$DST/$d/$b" ] && [ ! -L "$DST/$d/$b" ] && found=1 && break
    done
    [ "$found" = "1" ] || { echo "FATAL: $b not present in staging after refresh"; exit 1; }
    # and it must be 64-bit AArch64: a stale x86_64 binary would fail here.
    file "$DST/$d/$b" | grep -q "ELF 64-bit LSB.*aarch64" || { echo "FATAL: staged $d/$b is not 64-bit AArch64"; exit 1; }
  done
  echo "all 15 Core workspace binaries present and 64-bit AArch64 in staging" | tee -a "$LOG"

  # --- zstd CLI: replace with the aarch64 build. --------------------------
  sudo -n cp --remove-destination "$SYSROOT/usr/bin/zstd" "$DST/usr/bin/zstd" || { echo "zstd copy failed"; exit 1; }
  sudo -n chmod 755 "$DST/usr/bin/zstd"
  file "$DST/usr/bin/zstd" | grep -q "ELF 64-bit LSB.*aarch64" || { echo "FATAL: staged zstd is not 64-bit AArch64"; exit 1; }
  echo "zstd aarch64: $(stat -c %s "$DST/usr/bin/zstd") bytes" | tee -a "$LOG"

  # --- Remove the x86_64-only C userland (M2 debt, see header). -------
  for p in $X86_ONLY; do
    if [ -e "$DST/$p" ]; then
      [ -f "$DST/$p" ] && [ ! -L "$DST/$p" ] || { echo "FATAL: $p is not a regular file (refusing to remove)"; exit 1; }
      sudo -n rm -f "$DST/$p"
      echo "  removed x86_64-only $p (M2 debt: no aarch64 cross-build yet)" >> "$LOG"
    fi
  done
  echo "removed x86_64-only C userland: $X86_ONLY" | tee -a "$LOG"
  # /etc/shells must not list a shell that no longer exists.
  if [ -f "$DST/etc/shells" ]; then
    sudo -n sed -i '\|^/bin/bash$|d' "$DST/etc/shells"
    grep -q "/bin/bash" "$DST/etc/shells" && { echo "FATAL: /bin/bash still in /etc/shells"; exit 1; }
    echo "etc/shells: $(tr '\n' ' ' < "$DST/etc/shells")" | tee -a "$LOG"
  fi

  # --- Kernel modules: replace with the aarch64 build. --------------------
  sudo -n rm -rf "$DST/lib/modules"
  sudo -n mkdir -p "$DST/lib/modules"
  sudo -n cp -a "$MODULES" "$DST/lib/modules/" || { echo "modules copy failed"; exit 1; }
  [ -f "$DST/lib/modules/6.18.65-dracos/modules.dep" ] || { echo "FATAL: modules.dep missing after copy"; exit 1; }
  MOD_N=$(find "$DST/lib/modules" -name '*.ko' | wc -l)
  [ "$MOD_N" -ge 1 ] || { echo "FATAL: no .ko files staged"; exit 1; }
  # VIRTIO_* are built-in (=y) on both arches, so the tree holds only
  # the loadable modules the arm64 defconfig produces — every one of
  # them must be 64-bit AArch64.
  while IFS= read -r ko; do
    file "$ko" | grep -q "aarch64" || { echo "FATAL: staged module is not 64-bit AArch64: $ko"; exit 1; }
  done <<EOF
$(find "$DST/lib/modules" -name '*.ko')
EOF
  echo "aarch64 modules: $MOD_N .ko files, all 64-bit AArch64" | tee -a "$LOG"

  # --- Runtime libs: x86_64 out, aarch64 sysroot libs in ($LIBDIR). -----
  # The loader goes to $LOADERDIR (PT_INTERP), the libs to $LIBDIR
  # (the loader's default search path) — NOT the same dir on aarch64.
  # The p8 base's x86_64 libs are removed from BOTH lib dirs first
  # (the X86_64_COUNT assertion below would catch a straggler, but an
  # explicit removal keeps the tree clean). /lib/modules was already
  # replaced by the aarch64 modules step above, so only the top-level
  # .so files are removed from /lib — subdirectories are untouched.
  sudo -n rm -rf "$DST/lib64"
  sudo -n rm -f "$DST/lib"/*.so* 2>/dev/null || true
  sudo -n mkdir -p "$DST/$LOADERDIR" "$DST/$LIBDIR"
  # The loader first: every binary's PT_INTERP points at it.
  sudo -n cp -L "$SYSROOT/$LOADERDIR/ld-linux-aarch64.so.1" "$DST/$LOADERDIR/ld-linux-aarch64.so.1" || { echo "loader copy failed"; exit 1; }
  file "$DST/$LOADERDIR/ld-linux-aarch64.so.1" | grep -q "ELF 64-bit LSB.*aarch64" || { echo "FATAL: staged loader is not 64-bit AArch64"; exit 1; }
  copy_lib() { # $1 = soname; searches the aarch64 sysroot only — no host fallback.
    local soname="$1" src=""
    for d in "$SYSROOT/lib" "$SYSROOT/usr/lib" "$SYSROOT/lib64" "$SYSROOT/usr/lib64"; do
      [ -e "$d/$soname" ] && { src="$d/$soname"; break; }
    done
    [ -n "$src" ] || { echo "MISSING runtime lib: $soname (not in aarch64 sysroot)"; exit 1; }
    sudo -n cp -L "$src" "$DST/$LIBDIR/"
    echo "  lib $soname <- $src" >> "$LOG"
  }
  copy_needed_of() { # $1 = file; copies each missing NEEDED lib; prints 1 if any copied
    local f="$1" added=0
    for lib in $(readelf -d "$f" 2>/dev/null | awk '/NEEDED/ {gsub(/[][]/, "", $5); print $5}'); do
      [ "$lib" = "ld-linux-aarch64.so.1" ] && continue
      if [ ! -e "$DST/$LIBDIR/$lib" ]; then
        copy_lib "$lib"
        added=1
      fi
    done
    echo "$added"
  }
  # NEEDED libs for every refreshed workspace binary + zstd, run over
  # the sysroot binaries directly (the p6m6 draclog precedent: a
  # binary not itself in the image never gets its libs from the loop
  # over installed binaries — here every binary IS in the image, but
  # the sysroot copies are the authoritative ones).
  for src in "$BIN"/*; do
    [ -f "$src" ] || continue
    [ -x "$src" ] || continue
    copy_needed_of "$src" >/dev/null
  done
  copy_needed_of "$SYSROOT/usr/bin/zstd" >/dev/null
  while true; do
    added_any=0
    for libfile in "$DST/$LIBDIR/"*.so*; do
      [ -f "$libfile" ] || continue
      if [ "$(copy_needed_of "$libfile")" = "1" ]; then
        added_any=1
      fi
    done
    [ "$added_any" = "0" ] && break
  done
  echo "runtime libs in /$LIBDIR: $(for f in "$DST"/$LIBDIR/*.so*; do [ -f "$f" ] && basename "$f"; done | tr '\n' ' ')" | tee -a "$LOG"

  # Repo signing pubkey at dracpkg's default path (inherited from
  # the p8 base — assert it, do not assume it).
  [ -f "$DST/usr/share/dracpkg/dracos-repo-signing.pub" ] || { echo "pubkey missing from base image"; exit 1; }
  cmp "$PUB" "$DST/usr/share/dracpkg/dracos-repo-signing.pub" || { echo "pubkey in base image differs from repo pubkey"; exit 1; }
  echo "pubkey present: /usr/share/dracpkg/dracos-repo-signing.pub" | tee -a "$LOG"

  # --- aarch64 TUI test repo (built on the VPS with the real repo key) ---
  # The x86_64 repos inherited from the base carry arch=x86_64
  # packages and can never install on aarch64: remove them, and build
  # the TUI repo fresh from the aarch64 binaries (the p8 mkpkg_bin
  # pattern, arch="aarch64"). The host glibc is 2.35 and cannot exec a
  # sysroot-linked binary directly (Phase 3 quirk), so dracpkg runs
  # via qemu-aarch64-static + the aarch64 sysroot loader, and zstd via
  # a shim in PATH that execs the loader under qemu as well.
  sudo -n rm -rf "$DST/opt/dracpkg-test-repo-v2" "$DST/opt/dracpkg-test-repo-v3" \
    "$DST/opt/dracpkg-test-repo-v4" "$DST/opt/dracpkg-test-repo-v4-tampered" \
    "$DST/opt/dracpkg-bad" "$DST/opt/dracpkg-test-repo-tui"
  echo "removed inherited x86_64 test repos (arch=x86_64, uninstallable on aarch64)" | tee -a "$LOG"
  LOADER="$SYSROOT/$LOADERDIR/ld-linux-aarch64.so.1"
  LIBPATH="$SYSROOT/lib:$SYSROOT/usr/lib:$SYSROOT/lib64:$SYSROOT/usr/lib64"
  rm -rf "$WORK"
  mkdir -p "$WORK/bin" "$WORK/repo-tui/stable/aarch64/pool"
  cat > "$WORK/bin/zstd" <<EOS
#!/bin/sh
exec qemu-aarch64-static "$LOADER" --library-path "$LIBPATH" "$SYSROOT/usr/bin/zstd" "\$@"
EOS
  chmod +x "$WORK/bin/zstd"
  DRACPKG_RUN="env PATH=$WORK/bin:$SYSROOT/usr/bin:$PATH qemu-aarch64-static $LOADER --library-path $LIBPATH $BIN/dracpkg"

  mkpkg_bin() { # mkpkg_bin <name> <version> <binary> — a real package
    # built from a workspace crate (the sysroot binary), not a text
    # fixture: the payload is the compiled binary itself.
    local name="$1" ver="$2" bin="$3"
    local dir="$WORK/src-$name-$ver"
    rm -rf "$dir"; mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/$name"
    {
      echo "name = \"$name\""; echo "version = \"$ver\""; echo "arch = \"aarch64\""
      echo "description = \"Phase 10 M2 fixture (real workspace-crate binary, aarch64)\""
      echo "license = \"GPL-3.0-or-later\""
    } > "$dir/manifest.toml"
    cp "$bin" "$dir/usr/bin/$name"
    chmod 755 "$dir/usr/bin/$name"
    printf 'readme %s %s\n' "$name" "$ver" > "$dir/usr/share/doc/$name/readme.txt"
    $DRACPKG_RUN build "$dir" --key "$KEY" --level 3 \
      -o "$WORK/${name}_${ver}_aarch64.drac" \
      > "$WORK/build-$name-$ver.log" 2>&1 || { echo "dracpkg build failed for $name $ver:"; cat "$WORK/build-$name-$ver.log"; exit 1; }
    echo "built $name $ver: $(stat -c %s "$WORK/${name}_${ver}_aarch64.drac") bytes (real binary: $(stat -c %s "$bin") bytes)" | tee -a "$LOG"
    rm -rf "$dir"
  }
  mkpkg_bin dracfm-tui 0.1.0 "$BIN/dracfm-tui"
  mkpkg_bin dracedit 0.1.0 "$BIN/dracedit"
  mkpkg_bin dracmon-tui 0.1.0 "$BIN/dracmon-tui"
  mkpkg_bin dracsettings-tui 0.1.0 "$BIN/dracsettings-tui"
  cp "$WORK/dracfm-tui_0.1.0_aarch64.drac" "$WORK/dracedit_0.1.0_aarch64.drac" \
    "$WORK/dracmon-tui_0.1.0_aarch64.drac" "$WORK/dracsettings-tui_0.1.0_aarch64.drac" \
    "$WORK/repo-tui/stable/aarch64/pool/"
  cat > "$WORK/repo-tui/stable/aarch64/groups.toml" <<'EOF'
# dracOS package groups — Phase 10 M2 fixture (real drac-tui group, aarch64).
[drac-tui]
packages = ["dracedit", "dracfm-tui", "dracmon-tui", "dracsettings-tui"]
EOF
  $DRACPKG_RUN repo-index "$WORK/repo-tui/stable/aarch64" --key "$KEY" \
    --channel stable --generated 2026-11-29 \
    > "$WORK/repo-index-tui.log" 2>&1 || { echo "repo-index failed for tui-aarch64:"; cat "$WORK/repo-index-tui.log"; exit 1; }
  grep -q "groups.*signed" "$WORK/repo-index-tui.log" || { echo "repo-index did not sign groups.toml for tui-aarch64:"; cat "$WORK/repo-index-tui.log"; exit 1; }
  $DRACPKG_RUN verify-index "$WORK/repo-tui/stable/aarch64/index.json" --pubkey "$PUB" \
    > "$WORK/verify-index-tui.log" 2>&1 || { echo "verify-index failed for tui-aarch64:"; cat "$WORK/verify-index-tui.log"; exit 1; }
  $DRACPKG_RUN verify-groups "$WORK/repo-tui/stable/aarch64/groups.toml" --pubkey "$PUB" \
    > "$WORK/verify-groups-tui.log" 2>&1 || { echo "verify-groups failed for tui-aarch64:"; cat "$WORK/verify-groups-tui.log"; exit 1; }
  echo "repo-tui-aarch64 index signed + verified: $(python3 -c "import json;print(len(json.load(open('$WORK/repo-tui/stable/aarch64/index.json'))['packages']))") packages, groups.toml signed + verified" | tee -a "$LOG"

  mkdir -p "$DST/opt"
  sudo -n cp -a "$WORK/repo-tui" "$DST/opt/dracpkg-test-repo-tui"
  echo "test repo installed: /opt/dracpkg-test-repo-tui (4 real aarch64 TUI packages, signed drac-tui group)" | tee -a "$LOG"

  # --- No x86-64 ELF may survive in the staging tree. ------------------
  # aarch64 IS 64-bit, so the assertion is about the x86_64 machine, not
  # the ELF class: any "x86-64" file is a stale x86_64 piece. .ko modules
  # are ELF too — the aarch64 ones say "ARM aarch64", so they never match.
  X86_64_COUNT=$(sudo -n find "$DST" -type f -exec file {} + 2>/dev/null | grep -c "x86-64" || true)
  [ "${X86_64_COUNT:-0}" = "0" ] || { echo "FATAL: $X86_64_COUNT x86-64 ELF files survive in the aarch64 staging:"; sudo -n find "$DST" -type f -exec file {} + 2>/dev/null | grep "x86-64"; exit 1; }
  echo "staging tree: 0 x86-64 ELF files (all binaries/libs/modules are 64-bit AArch64)" | tee -a "$LOG"

  # --- Functional smoke (chroot). ---------------------------------------
  # The chroot execs aarch64 ELFs on the x86_64 host via binfmt
  # qemu-aarch64 (asserted registered in build()'s prereqs) — the
  # host kernel transparently runs them under qemu-aarch64-static.
  # dracpkg shells out to `zstd` and Rust's posix_spawn needs
  # /proc/self/exe + /dev/null, so bind-mount /proc and /dev for these
  # checks only, then unmount — the mounts must not leak into the
  # packed image's staging tree (p5m6 lesson).
  sudo -n mount --bind /proc "$DST/proc" || { echo "bind /proc failed"; exit 1; }
  sudo -n mount --bind /dev "$DST/dev" || { sudo -n umount "$DST/proc"; echo "bind /dev failed"; exit 1; }
  SMOKE_RC=0
  sudo -n chroot "$DST" /$LOADERDIR/ld-linux-aarch64.so.1 --list /usr/bin/dracpkg >"$LOG.ldd" 2>&1 || SMOKE_RC=1
  grep -q "libc.so.6" "$LOG.ldd" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/zstd --version >"$LOG.zstd" 2>&1 || SMOKE_RC=1
  grep -q "1.5.7" "$LOG.zstd" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /bin/dracsh -c 'echo DRACSH_AARCH64_OK; x=$((6*7)); echo "arith=$x"' \
    >"$LOG.dracsh" 2>&1 || SMOKE_RC=1
  grep -q "DRACSH_AARCH64_OK" "$LOG.dracsh" || SMOKE_RC=1
  grep -q "arith=42" "$LOG.dracsh" || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg info /opt/dracpkg-test-repo-tui/stable/aarch64/pool/dracfm-tui_0.1.0_aarch64.drac \
    >"$LOG.info" 2>&1 || SMOKE_RC=1
  grep -q "dracfm-tui" "$LOG.info" || SMOKE_RC=1
  grep -q "0.1.0" "$LOG.info" || SMOKE_RC=1
  grep -q "aarch64" "$LOG.info" || SMOKE_RC=1
  # The repo path end to end: update + search against the file://
  # repo in the image, verifying the index signature with the
  # installed default pubkey. State goes to a scratch dir that is
  # removed before packing, so no smoke residue ships.
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg update --repo file:///opt/dracpkg-test-repo-tui \
    --state-dir /tmp/p10m2-smoke-state >"$LOG.update" 2>&1 || SMOKE_RC=1
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg search dracfm-tui --state-dir /tmp/p10m2-smoke-state \
    >"$LOG.search" 2>&1 || SMOKE_RC=1
  grep -q "dracfm-tui" "$LOG.search" || SMOKE_RC=1
  # The update above also fetched the signed groups.toml; group list
  # must show the real group from the cached groups file.
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /usr/bin/dracpkg group list --state-dir /tmp/p10m2-smoke-state \
    >"$LOG.group" 2>&1 || SMOKE_RC=1
  grep -q "drac-tui: dracedit, dracfm-tui, dracmon-tui, dracsettings-tui" "$LOG.group" || SMOKE_RC=1
  # busybox applet smoke: the aarch64 binary behind the staging symlinks.
  sudo -n chroot "$DST" /usr/bin/env PATH=/usr/bin:/bin:/sbin:/usr/sbin \
    /bin/busybox echo BUSYBOX_AARCH64_OK >"$LOG.busybox" 2>&1 || SMOKE_RC=1
  grep -q "BUSYBOX_AARCH64_OK" "$LOG.busybox" || SMOKE_RC=1
  sudo -n rm -rf "$DST/tmp/p10m2-smoke-state"
  sudo -n umount "$DST/proc" "$DST/dev" || { echo "WARNING: could not unmount chroot /proc + /dev" | tee -a "$LOG"; SMOKE_RC=1; }
  [ "$SMOKE_RC" = "0" ] || { echo "chroot aarch64 smoke failed:"; cat "$LOG.ldd" "$LOG.zstd" "$LOG.dracsh" "$LOG.info" "$LOG.update" "$LOG.search" "$LOG.group" "$LOG.busybox"; exit 1; }
  echo "chroot smoke: loader resolves dracpkg + zstd 1.5.7 + dracsh -c (arith=42) + dracpkg info (dracfm-tui 0.1.0 aarch64) + update/search (file:// aarch64 TUI repo, default pubkey) + group list (real drac-tui, 4 members) + busybox echo all run" | tee -a "$LOG"

  # M5 security fix (2026-12-01): normalize ownership/permissions
  # before packing — the staging tree otherwise ships with the VPS
  # user's uid 1000 owning /bin, /sbin, /lib, /usr, /etc at 2775,
  # i.e. drac-writable system dirs in the guest. The normalize
  # script also verifies (0 setuid/setgid, /bin etc. 0:0:755,
  # /etc/shadow 0:0:600) and fails the build on any violation.
  "$PWD/normalize-rootfs.sh" "$DST" 2>&1 | tee -a "$LOG" \
      || { echo "rootfs normalize FAILED"; exit 1; }

  # Pack the initramfs. find|cpio runs under sudo: the .ssh and
  # /etc/dropbear dirs are 0700 root-owned (dropbear requires it),
  # so an unprivileged find cannot descend into them (found
  # 2026-11-26 in the p5m6 build). gzip runs as the user, so the
  # output file stays user-owned.
  echo "rootfs-p10m2-aarch64 entries: $(sudo -n find "$DST" | wc -l), size: $(sudo -n du -sh "$DST" | cut -f1)" | tee -a "$LOG"
  ( sudo -n sh -c "cd \"$DST\" && find . -print0 | cpio --null -o --format=newc" 2>"$LOG.cpio" | gzip -9 > "$OUT/initramfs-p10m2-6.18.65-dracos.cpio.gz" )
  rc=$?
  echo "cpio+gzip exit=$rc" | tee -a "$LOG"
  [ $rc -eq 0 ] || { tail -20 "$LOG.cpio"; exit 1; }
  # The packed archive is the truth: assert the new pieces made it
  # in — and that the x86_64 pieces did NOT. Count with grep -c,
  # NOT grep -q: -q exits on the first match, cpio then dies on
  # SIGPIPE (141), and `set -o pipefail` reports the pipeline as
  # failed even though the entry is present (the p6m6 lesson).
  for entry in $LOADERDIR/ld-linux-aarch64.so.1 $LIBDIR/libc.so.6 $LIBDIR/libgcc_s.so.1 \
      $LIBDIR/libcrypt.so.1 $LIBDIR/libm.so.6 lib/modules/6.18.65-dracos/modules.dep \
      bin/busybox bin/dracsh sbin/dracinit usr/bin/dracpkg \
      usr/bin/dracdisk usr/bin/dracnet usr/bin/zstd \
      usr/share/dracpkg/dracos-repo-signing.pub \
      opt/dracpkg-test-repo-tui/stable/aarch64/index.json \
      opt/dracpkg-test-repo-tui/stable/aarch64/groups.toml \
      opt/dracpkg-test-repo-tui/stable/aarch64/pool/dracfm-tui_0.1.0_aarch64.drac \
      opt/dracpkg-test-repo-tui/stable/aarch64/pool/dracedit_0.1.0_aarch64.drac \
      opt/dracpkg-test-repo-tui/stable/aarch64/pool/dracmon-tui_0.1.0_aarch64.drac \
      opt/dracpkg-test-repo-tui/stable/aarch64/pool/dracsettings-tui_0.1.0_aarch64.drac; do
    n=$(zcat "$OUT/initramfs-p10m2-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -F -x -c "$entry")
    [ "${n:-0}" -ge 1 ] \
      || { echo "FATAL: $entry missing from packed initramfs" | tee -a "$LOG"; exit 1; }
  done
  # (lib64/libc.so.6 is NOT in the negative list: it is the legitimate
  # aarch64 libc when LIBDIR=lib64 — the X86_64_COUNT assertion above
  # is what catches a stale x86_64 libc. The positive list above now
  # asserts it in $LIBDIR.)
  for entry in lib64/ld-linux-x86-64.so.2 bin/bash \
      sbin/ip sbin/ss usr/bin/wg usr/sbin/dropbear usr/sbin/nft \
      usr/sbin/openvpn usr/sbin/wpa_supplicant \
      usr/bin/dracfm-tui usr/bin/dracedit usr/bin/dracmon-tui \
      usr/bin/dracsettings-tui \
      opt/dracpkg-test-repo-v2/stable/x86_64/index.json \
      opt/dracpkg-test-repo-v3/stable/x86_64/index.json \
      opt/dracpkg-test-repo-v4/stable/x86_64/index.json; do
    n=$(zcat "$OUT/initramfs-p10m2-6.18.65-dracos.cpio.gz" | cpio -t 2>/dev/null | grep -F -x -c "$entry")
    [ "${n:-0}" -eq 0 ] \
      || { echo "FATAL: $entry present in packed initramfs (x86_64 piece leaked in)" | tee -a "$LOG"; exit 1; }
  done
  echo "packed initramfs contains the aarch64 Core set + aarch64 TUI repo, no TUI binaries (Core state), and no x86_64 piece" | tee -a "$LOG"
  echo "initramfs-p10m2-aarch64: $(du -h "$OUT/initramfs-p10m2-6.18.65-dracos.cpio.gz" | cut -f1) ($(stat -c %s "$OUT/initramfs-p10m2-6.18.65-dracos.cpio.gz") bytes)" | tee -a "$LOG"
  echo "=== rootfs-p10m2-aarch64 build finished $(date -u +%FT%TZ) ===" | tee -a "$LOG"
}

case "${1:-}" in
  build) build ;;
  *) echo "usage: $0 build"; exit 2 ;;
esac
