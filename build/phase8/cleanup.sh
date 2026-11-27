#!/bin/bash
# Phase 8 prerequisite cleanup — dracOS own artefacts ONLY (Phase 7 report §9 debt note).
# Keeps: live kernel bzImage-6.18.65-dracos + p5m1 + p5wifi spares, all initramfs
# images, rootfs-p5m6 (base of p6m6 build) + rootfs-p6m6 (base of p7m6 build) +
# rootfs-p7m6 (current), rootfs-core/rootfs, all sources, all logs, sysroot,
# toolchain, repo, crates, docs, STATUS.md, target/release (sysroot build cache).
set -x
cd ~/dracos
df -h / | tail -1
echo "CLEANUP-START $(date -u +%FT%TZ)"
# 0. Back up the live kernel .config outside the tree BEFORE make clean.
cp build/phase1/src/linux-6.18.65/.config build/phase8/kernel-6.18.65-dracos.config
md5sum build/phase1/src/linux-6.18.65/.config build/phase8/kernel-6.18.65-dracos.config
# 1. Cargo debug build cache (regenerable; workspace tests rebuild it in screen)
rm -rf target/debug
# 2. Kernel + busybox build trees: make clean keeps .config + sources, drops .o
make -C build/phase1/src/linux-6.18.65 clean
make -C build/phase1/src/busybox-1.36.1 clean
# 3. QEMU test drive image (test-p7-boot.py recreates + mkfs's it fresh each run)
rm -f build/phase7/p7-test-drive.img
echo "CLEANUP-END $(date -u +%FT%TZ)"
df -h / | tail -1
# Verification: live artefacts intact (fail the script if any check fails)
test -f build/phase1/src/linux-6.18.65/.config || { echo ".config LOST"; exit 1; }
cmp build/phase1/src/linux-6.18.65/.config build/phase8/kernel-6.18.65-dracos.config || { echo ".config CHANGED by make clean"; exit 1; }
grep -q "CONFIG_USER_NS=y" build/phase1/src/linux-6.18.65/.config || { echo "USER_NS lost from .config"; exit 1; }
grep -q "CONFIG_SECCOMP=y" build/phase1/src/linux-6.18.65/.config || { echo "SECCOMP lost from .config"; exit 1; }
test -f images/x86_64/bzImage-6.18.65-dracos || { echo "live bzImage missing"; exit 1; }
test -f images/x86_64/initramfs-p7m6-6.18.65-dracos.cpio.gz || { echo "p7m6 initramfs missing"; exit 1; }
test -d sysroot/x86_64 || { echo "sysroot missing"; exit 1; }
test -d rootfs-p7m6/x86_64 || { echo "p7m6 rootfs staging missing"; exit 1; }
test -d rootfs-p6m6/x86_64 || { echo "p6m6 rootfs staging missing"; exit 1; }
echo "CLEANUP-EXIT=0"
