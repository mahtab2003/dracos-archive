#!/bin/bash
# dracOS Phase 10 M4 — Raspberry Pi disk images (aarch64 + armv7).
#
# Builds partitioned SD-card images, NOT ISOs:
#   p1  FAT32 128 MiB, bootable, type 0x0c — Pi firmware files
#       (bootcode.bin / start*.elf / fixup*.dat, fetched — proprietary
#       Broadcom blobs dracOS cannot build from source, see
#       FIRMWARE.md for provenance), kernel image (kernel8.img /
#       kernel7.img), compiled *.dtb from the 6.18.65 kernel source,
#       config.txt, cmdline.txt, README-pi.txt.
#   p2  ext4 895 MiB, type 0x83 — the verified M2/M3 Core rootfs
#       (rootfs-p10m2/aarch64 / rootfs-p10m3/armv7 staging, the same
#       trees packed into the initramfs images that passed the M2/M3
#       QEMU boots), including the bundled signed TUI test repo at
#       /opt/dracpkg-test-repo-tui (TUI itself is NOT pre-installed:
#       the p8 Core-state invariant — it is installed in-guest from
#       that repo by test-p10m4-boot.py, exactly as M2/M3 did).
#
# The image is exactly 1 GiB: QEMU 6.2's raspi SD device rejects any
# other size ("Invalid SD card size: 641 MiB / SD card size has to be
# a power of 2") — that is why the first M4 boot runs failed with no
# serial output at all. 1 GiB = 1 MiB alignment + 128 MiB boot + 895
# MiB root, so the root partition fills the image to the end.
#
# No mounts, no loop devices, no root needed: the FAT image is
# populated with mtools, the ext4 image with mkfs.ext4 -d, and the
# partitions are assembled with sfdisk + dd.
#
# Outputs: ~/dracos/images/pi/dracos-pi-{aarch64,armv7}-0.1.0.img
# Run from ~/dracos/build/phase10 (like the other phase10 scripts).
# Usage: build-pi-images.sh [aarch64|armv7|all]
set -euo pipefail

[ "$(basename "$PWD")" = "phase10" ] || { echo "run from ~/dracos/build/phase10"; exit 1; }
ARCH_ARG="${1:-all}"
case "$ARCH_ARG" in aarch64|armv7|all) ;; *) echo "usage: $0 [aarch64|armv7|all]"; exit 1;; esac

WORK="$PWD/pi"
LOG="$PWD/pi-build.log"
OUT="$HOME/dracos/images/pi"
SRC="$PWD/src/linux-6.18.65"
FIRMWARE_SHA="46c2fa49622d28b4d48f2c536f9693831b824f8f"  # raspberrypi/firmware master HEAD, 2026-11-30
FIRMWARE_URL="https://raw.githubusercontent.com/raspberrypi/firmware/${FIRMWARE_SHA}/boot"
FIRMWARE_DIR="$WORK/firmware-$FIRMWARE_SHA"
BOOT_MIB=128
ROOT_MIB=895   # 1024 - 1 (alignment) - 128 (boot); image is exactly 1 GiB
# 1 MiB alignment: p1 starts at sector 2048, is 128 MiB, p2 follows.
P1_START=2048
P1_SECTORS=$(( BOOT_MIB * 2048 ))          # 262144
P2_START=$(( P1_START + P1_SECTORS ))      # 264192
P2_SECTORS=$(( ROOT_MIB * 2048 ))          # 1832960
IMG_SECTORS=$(( P2_START + P2_SECTORS ))   # 2097152 = 1024 MiB (1 GiB)

: > "$LOG"
log() { echo "$*" | tee -a "$LOG"; }
die() { log "FATAL: $*"; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "missing tool: $1"; }

for t in cpp dtc mkfs.vfat mkfs.ext4 mcopy mdir sfdisk dd sha256sum debugfs file sudo; do need "$t"; done
mkdir -p "$WORK" "$OUT"
log "Phase 10 M4 Pi images: arch=$ARCH_ARG firmware=$FIRMWARE_SHA $(date -u +%FT%TZ)"

# --- Firmware blobs (proprietary Broadcom; fetched, not built) -----
fetch_firmware() {
    mkdir -p "$FIRMWARE_DIR"
    local f
    for f in bootcode.bin start.elf fixup.dat start4.elf fixup4.dat; do
        if [ -s "$FIRMWARE_DIR/$f" ]; then log "firmware $f already present ($(stat -c %s "$FIRMWARE_DIR/$f") B)"; continue; fi
        log "fetching firmware $f ..."
        curl -fsSL --max-time 120 -o "$FIRMWARE_DIR/$f" "$FIRMWARE_URL/$f" \
            || die "firmware fetch failed: $f (from $FIRMWARE_URL)"
        [ -s "$FIRMWARE_DIR/$f" ] || die "firmware $f downloaded empty"
    done
    {
        echo "# dracOS Pi image firmware provenance"
        echo "# Proprietary Broadcom blobs dracOS cannot build from source."
        echo "# Source: https://github.com/raspberrypi/firmware"
        echo "# Commit: $FIRMWARE_SHA (master HEAD, fetched 2026-11-30)"
        echo "# Files: bootcode.bin start.elf fixup.dat (Pi 2/3),"
        echo "#        start4.elf fixup4.dat (Pi 4; bootcode.bin unused on Pi 4)"
        echo "# License: Broadcom proprietary firmware (redistribution as"
        echo "# shipped by Raspberry Pi Ltd; see raspberrypi/firmware LICENSE)."
        ( cd "$FIRMWARE_DIR" && sha256sum bootcode.bin start.elf fixup.dat start4.elf fixup4.dat )
    } > "$WORK/FIRMWARE.md"
    log "firmware manifest: $WORK/FIRMWARE.md"
    cat "$WORK/FIRMWARE.md" | tee -a "$LOG"
}

# --- Device trees, compiled from the shipped kernel source --------
# The kernel preprocesses .dts with the C preprocessor first (the
# .dts files use #include + #define, which dtc alone cannot parse —
# dtc without cpp dies "syntax error" on line 2's #include, as the
# first M4 build run proved). The kernel's cpp include dir is
# scripts/dtc/include-prefixes (scripts/Makefile.dtbs: DTC_INCLUDE),
# whose symlinks make "arm/..." resolve to arch/arm/boot/dts/... and
# "dt-bindings/..." to include/dt-bindings/ — that is how the arm64
# Pi shim `#include "arm/broadcom/bcm2837-rpi-3-b.dts"` resolves
# (second M4 build run proved the -I set without it fails). dtc gets
# the same -i dirs the kernel passes.
compile_dtb() { # $1=arch-dts-dir $2=dts-file $3=out
    # NOTE: one `local` per line — in a single `local a="$1" b="$a"`
    # statement, $a expands to the PRE-statement value (set -u dies).
    local dir="$1"
    local dts="$2"
    local out="$3"
    local tmp="$WORK/${dts}.tmp"
    log "cpp+dtc $dts -> $(basename "$out")"
    cpp -nostdinc -undef -D__DTS__ -x assembler-with-cpp \
        -I "$SRC/scripts/dtc/include-prefixes" -I "$SRC/include" \
        "$dir/$dts" > "$tmp" 2>>"$LOG" \
        || die "cpp failed: $dts (see $LOG)"
    dtc -q -I dts -O dtb -o "$out" \
        -i "$dir" -i "$SRC/scripts/dtc/include-prefixes" \
        "$tmp" >>"$LOG" 2>&1 \
        || die "dtc failed: $dts (see $LOG)"
    [ -s "$out" ] || die "dtb empty: $out"
    # NOTE: never pipe a producer into `grep -q/-m1` under `set -o
    # pipefail` — grep exits after the first match, the producer dies
    # SIGPIPE (141), pipefail propagates it and `set -e` kills the
    # script (that is exactly how the third M4 build run died, after
    # both DTBs had compiled fine). Capture first, grep second.
    local ftype
    ftype=$(file -b "$out")
    log "$out: $ftype"
    case "$ftype" in *"Device Tree Blob"*) ;; *) die "not a DTB: $out";; esac
    # Round-trip check: the model/compatible must name the Pi board.
    dtc -q -I dtb -O dts "$out" 2>/dev/null > "$tmp.dts" \
        || die "dtb round-trip failed: $out"
    grep -m1 -E "model|compatible" "$tmp.dts" | tee -a "$LOG"
}

build_one() { # $1=arch (aarch64|armv7)
    local arch="$1" kernel_src kernel_img dts_dir dtbs rootfs img bootdir
    if [ "$arch" = aarch64 ]; then
        kernel_src="$HOME/dracos/images/aarch64/Image-6.18.65-dracos"
        kernel_img="kernel8.img"
        dts_dir="$SRC/arch/arm64/boot/dts/broadcom"
        dtbs="bcm2837-rpi-3-b.dts bcm2711-rpi-4-b.dts"
        rootfs="$HOME/dracos/rootfs-p10m2/aarch64"
    else
        kernel_src="$HOME/dracos/images/armv7/zImage-6.18.65-dracos"
        kernel_img="kernel7.img"
        # ARM dts files live in the vendor subdir too (6.18 moved them
        # out of the flat arch/arm/boot/dts/ — the first armv7 run
        # proved bcm2836-rpi-2-b.dts is NOT at the flat path).
        dts_dir="$SRC/arch/arm/boot/dts/broadcom"
        dtbs="bcm2836-rpi-2-b.dts bcm2837-rpi-3-b.dts"
        rootfs="$HOME/dracos/rootfs-p10m3/armv7"
    fi
    img="$OUT/dracos-pi-${arch}-0.1.0.img"
    bootdir="$WORK/boot-$arch"
    log "=== $arch: kernel=$kernel_src rootfs=$rootfs ==="
    [ -f "$kernel_src" ] || die "missing kernel: $kernel_src"
    [ -d "$rootfs" ] || die "missing rootfs staging: $rootfs"
    [ -x "$rootfs/sbin/dracinit" ] || die "no dracinit in $rootfs"
    [ -L "$rootfs/init" ] || die "no /init symlink in $rootfs"
    # The kernel's default init is /sbin/init (busybox) in this rootfs;
    # cmdline.txt must name dracinit explicitly (see below).
    [ "$(readlink "$rootfs/init")" = "/sbin/dracinit" ] \
        || die "/init does not point at /sbin/dracinit in $rootfs"

    # --- boot staging ---------------------------------------------
    rm -rf "$bootdir"; mkdir -p "$bootdir"
    cp "$kernel_src" "$bootdir/$kernel_img"
    for d in $dtbs; do compile_dtb "$dts_dir" "$d" "$bootdir/${d%.dts}.dtb"; done
    cp "$FIRMWARE_DIR/bootcode.bin" "$FIRMWARE_DIR/start.elf" "$FIRMWARE_DIR/fixup.dat" "$bootdir/"
    if [ "$arch" = aarch64 ]; then
        cp "$FIRMWARE_DIR/start4.elf" "$FIRMWARE_DIR/fixup4.dat" "$bootdir/"
    fi
    if [ "$arch" = aarch64 ]; then
        cat > "$bootdir/config.txt" <<'EOF'
# dracOS Pi image (aarch64) — Raspberry Pi 3B / 4B
# Firmware: Broadcom blobs, raspberrypi/firmware 46c2fa49 (see FIRMWARE.md).
arm_64bit=1
kernel=kernel8.img
enable_uart=1
# DTBs (compiled from Linux 6.18.65): bcm2837-rpi-3-b.dtb (Pi 3B),
# bcm2711-rpi-4-b.dtb (Pi 4B). No overlays: the dracOS kernel needs none.
EOF
    else
        cat > "$bootdir/config.txt" <<'EOF'
# dracOS Pi image (armv7) — Raspberry Pi 2B / 3B
# Firmware: Broadcom blobs, raspberrypi/firmware 46c2fa49 (see FIRMWARE.md).
kernel=kernel7.img
enable_uart=1
# DTBs (compiled from Linux 6.18.65): bcm2836-rpi-2-b.dts (Pi 2B),
# bcm2837-rpi-3-b.dts (Pi 3B). No overlays: the dracOS kernel needs none.
EOF
    fi
    # One line: the Pi firmware requires cmdline.txt to be a single line.
    # console=ttyAMA0 is the PL011 (uart0) — NOT console=serial0: the
    # serial0 DTB alias yields NO console with this kernel/DTB (proven
    # 2026-11-30: console=serial0 produced 0 serial bytes in 120 s,
    # console=ttyAMA0 boots to dracinit; same UART on real Pi 2/3, so
    # the image stays correct for real hardware). console=tty1 is
    # DELIBERATELY ABSENT: /dev/console is the LAST console listed, so
    # a second `console=tty1` silently redirects dracinit's banner, the
    # boot-target messages and getty-console's login prompt to the
    # framebuffer — a headless Pi then shows kernel messages on serial
    # and nothing after (proven 2026-11-30 by boot r3: banner + target
    # checks FAIL, serial silent after "Run /sbin/dracinit"). With the
    # single serial console, /dev/console IS ttyAMA0; HDMI users still
    # get a login via getty-tty1.service, which opens tty1 directly.
    # root is the ext4 partition; init= names dracinit explicitly
    # because the rootfs /sbin/init is busybox and the kernel never
    # tries /init on a real root.
    printf 'console=ttyAMA0,115200 root=/dev/mmcblk0p2 rootfstype=ext4 rootwait rw init=/sbin/dracinit panic=-1\n' \
        > "$bootdir/cmdline.txt"
    cat > "$bootdir/README-pi.txt" <<EOF
dracOS Pi image ($arch) — 0.1.0
Kernel: Linux 6.18.65-dracos ($kernel_img)
Rootfs: dracOS Core (TUI installable offline from the bundled signed
repo at /opt/dracpkg-test-repo-tui — see the Phase 10 M2/M3 boot tests).
Write: dd if=$(basename "$img") of=/dev/mmcblk0 bs=4M conv=fsync status=progress
Real-Pi boot is an owner checklist item (plan §12.4): QEMU proves the
image structure and the boot (see test-p10m4-boot.py), not real hardware.
Firmware: raspberrypi/firmware commit $FIRMWARE_SHA (FIRMWARE.md).
EOF
    cp "$WORK/FIRMWARE.md" "$bootdir/FIRMWARE.md"
    log "boot staging $arch: $(ls "$bootdir" | tr '\n' ' ')"
    log "boot staging bytes: $(du -sb "$bootdir" | cut -f1)"

    # --- FAT32 boot partition image --------------------------------
    local bootimg="$WORK/boot-${arch}.img" rootimg="$WORK/root-${arch}.img"
    rm -f "$bootimg" "$rootimg"
    dd if=/dev/zero of="$bootimg" bs=1M count=$BOOT_MIB status=none
    mkfs.vfat -F 32 -n DRACBOOT "$bootimg" >>"$LOG" 2>&1 \
        || die "mkfs.vfat failed for $arch"
    ( cd "$bootdir" && mcopy -o -s -i "$bootimg" ./* ::/ >>"$LOG" 2>&1 ) \
        || die "mcopy into boot image failed for $arch"
    mdir -i "$bootimg" ::/ | tee -a "$LOG"
    # md5 of the kernel as stored in the FAT image vs the staged source.
    local k_md5 k_in_img
    k_md5=$(md5sum "$kernel_src" | cut -d' ' -f1)
    k_in_img=$(mcopy -o -i "$bootimg" "::/$kernel_img" - 2>/dev/null | md5sum | cut -d' ' -f1)
    [ "$k_md5" = "$k_in_img" ] || die "kernel md5 mismatch inside FAT image ($arch): $k_md5 vs $k_in_img"
    log "kernel md5 inside FAT image matches staged kernel ($arch): $k_md5"

    # --- ext4 root partition image ---------------------------------
    # mkfs.ext4 -d copies the staging tree verbatim (symlinks, modes,
    # ownership); staging/dev holds only a regular urandom placeholder,
    # no device nodes — devtmpfs provides /dev at boot.
    # The staging tree holds root-owned 0700 dirs (/root,
    # /etc/dropbear, /home/drac/.ssh): a plain `find` dies
    # "Permission denied" and, under `set -o pipefail` + `set -e`,
    # kills the script at the assignment (fourth M4 build run); and
    # mkfs.ext4 -d as ubuntu could not read them at all. Both run
    # under sudo -n, exactly as the M2/M3 rootfs scripts pack with
    # sudo for the same reason.
    local n_stage
    n_stage=$(sudo -n find "$rootfs" | wc -l)
    sudo -n mkfs.ext4 -q -L dracos-root -d "$rootfs" "$rootimg" "${ROOT_MIB}M" >>"$LOG" 2>&1 \
        || die "mkfs.ext4 failed for $arch"
    log "rootfs staging entries: $n_stage; root image: $(stat -c %s "$rootimg") B"
    # (Same SIGPIPE note as compile_dtb: capture debugfs output to a
    # file before grepping it.)
    debugfs -R "ls -l /" "$rootimg" 2>/dev/null > "$WORK/debugfs-root-$arch.txt"
    cat "$WORK/debugfs-root-$arch.txt" >> "$LOG"
    grep -q "dracinit\|sbin" "$WORK/debugfs-root-$arch.txt" \
        || log "NOTE: debugfs root listing did not show expected entries (see log)"
    debugfs -R "stat /init" "$rootimg" 2>/dev/null > "$WORK/debugfs-init-$arch.txt" || true
    grep -i "symbolic\|link" "$WORK/debugfs-init-$arch.txt" | tee -a "$LOG" || true
    # M5 security fix (2026-12-01): assert root-owned system dirs
    # on the PACKED image itself — the r6 images shipped with the
    # staging user's uid 1000 owning /bin etc. at 2775 (drac-
    # writable in the guest). The rootfs scripts normalize before
    # packing; this is the belt-and-braces check on the image.
    for p in /bin /sbin /usr /etc; do
        st=$(debugfs -R "stat $p" "$rootimg" 2>/dev/null)
        echo "$st" | grep -Eq "Mode: +0755" \
            || die "$arch rootfs $p mode is not 0755 on the packed image"
        echo "$st" | grep -Eq "User: +0 +Group:" \
            || die "$arch rootfs $p is not root:root on the packed image"
    done
    log "rootfs ownership: /bin /sbin /usr /etc are 0:0:755 on the packed image ($arch)"
    # The packed rootfs must contain zero wrong-arch ELF files (same
    # assertion as the M2/M3 rootfs builds, re-checked on the image):
    # extract a sample of binaries via debugfs dump is slow; instead
    # assert on the staging tree (the image is a verbatim copy of it).
    if [ "$arch" = aarch64 ]; then
        local bad
        bad=$(sudo -n find "$rootfs" -type f -exec file {} + 2>/dev/null | grep -c "ELF 32-bit" || true)
        [ "${bad:-0}" = "0" ] || die "$bad 32-bit ELF files in aarch64 rootfs staging"
        log "rootfs staging: 0 32-bit ELF files (aarch64)"
    else
        local bad
        bad=$(sudo -n find "$rootfs" -type f -exec file {} + 2>/dev/null | grep -c "ELF 64-bit" || true)
        [ "${bad:-0}" = "0" ] || die "$bad 64-bit ELF files in armv7 rootfs staging"
        log "rootfs staging: 0 64-bit ELF files (armv7)"
    fi

    # --- assemble the partitioned image -----------------------------
    rm -f "$img"
    dd if=/dev/zero of="$img" bs=512 count=$IMG_SECTORS status=none
    sfdisk "$img" >>"$LOG" 2>&1 <<EOF || die "sfdisk failed for $arch"
label: dos
unit: sectors
1 : start=$P1_START, size=$P1_SECTORS, type=c, bootable
2 : start=$P2_START, size=$P2_SECTORS, type=83
EOF
    dd if="$bootimg" of="$img" bs=512 seek=$P1_START conv=notrunc status=none \
        || die "dd boot partition failed for $arch"
    dd if="$rootimg" of="$img" bs=512 seek=$P2_START conv=notrunc status=none \
        || die "dd root partition failed for $arch"
    sync
    log "assembled $img: $(stat -c %s "$img") B ($(du -h "$img" | cut -f1))"
    sfdisk -d "$img" | tee -a "$LOG"
    # Assembly integrity: the partitions inside the final image must be
    # byte-identical to the partition images built above.
    local p1_md5 p2_md5
    p1_md5=$(dd if="$img" bs=512 skip=$P1_START count=$P1_SECTORS status=none | md5sum | cut -d' ' -f1)
    [ "$p1_md5" = "$(md5sum "$bootimg" | cut -d' ' -f1)" ] \
        || die "boot partition md5 mismatch after assembly ($arch)"
    p2_md5=$(dd if="$img" bs=512 skip=$P2_START count=$P2_SECTORS status=none | md5sum | cut -d' ' -f1)
    [ "$p2_md5" = "$(md5sum "$rootimg" | cut -d' ' -f1)" ] \
        || die "root partition md5 mismatch after assembly ($arch)"
    log "assembly md5 OK ($arch): p1=$p1_md5 p2=$p2_md5"
    md5sum "$img" | tee -a "$LOG"
    log "=== $arch DONE: $img ==="
}

fetch_firmware
case "$ARCH_ARG" in
    aarch64) build_one aarch64 ;;
    armv7)   build_one armv7 ;;
    all)     build_one aarch64; build_one armv7 ;;
esac
log "PI-IMAGES-SCREEN-EXIT=0"
