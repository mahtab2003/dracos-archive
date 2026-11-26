#!/bin/bash
# Phase 7 prerequisite cleanup — dracOS own artefacts ONLY (STATUS.md debt note).
# Keeps: live kernel bzImage-6.18.65-dracos + p5m1 spare, initramfs-p6m6 (current
# M7 image) + core images, rootfs-p5m6 (input to build-rootfs-m6.sh) + rootfs-p6m6
# (current), rootfs-core/rootfs, all sources, all logs (gzipped where huge),
# sysroot, toolchain, repo, crates, docs, STATUS.md.
set -x
cd ~/dracos
df -h / | tail -1
echo "CLEANUP-START $(date -u +%FT%TZ)"
# 1. Cargo build cache (regenerable; workspace rebuilds in ~1-2 min)
rm -rf target
# 2. Kernel + busybox build trees: make clean keeps .config + sources, drops .o
make -C build/phase1/src/linux-6.18.65 clean
make -C build/phase1/src/busybox-1.36.1 clean
# 3. Superseded kernel images (live: bzImage-6.18.65-dracos; spare: -p5m1)
rm -f images/x86_64/bzImage-6.18.65-dracos-p3 images/x86_64/bzImage-6.18.65-dracos-p4
# 4. Superseded initramfs images (live: initramfs-p6m6; core images kept)
rm -f images/x86_64/initramfs-m3b-6.18.65-dracos.cpio.gz images/x86_64/initramfs-m3c-6.18.65-dracos.cpio.gz \
      images/x86_64/initramfs-m4-6.18.65-dracos.cpio.gz images/x86_64/initramfs-m4b-6.18.65-dracos.cpio.gz \
      images/x86_64/initramfs-m4c-6.18.65-dracos.cpio.gz images/x86_64/initramfs-m5-6.18.65-dracos.cpio.gz \
      images/x86_64/initramfs-m6-6.18.65-dracos.cpio.gz images/x86_64/initramfs-p5m4-6.18.65-dracos.cpio.gz \
      images/x86_64/initramfs-p5m6-6.18.65-dracos.cpio.gz
# 5. Superseded rootfs staging dirs (keep p5m6 + p6m6 + core + rootfs)
rm -rf rootfs-m3b rootfs-m3c rootfs-m4 rootfs-m4b rootfs-m4c rootfs-m5 rootfs-m6 rootfs-p5m4
# 6. Phase build staging dirs (scripts rebuild them from sources/)
rm -rf build/phase3/staging build/phase4/staging build/phase5/staging
# 7. QEMU test drive images (test drivers recreate + mkfs them fresh)
rm -f build/phase4/m6-test-drive.img build/phase6/m6-test-drive.img build/phase6/m7-test-drive.img
# 8. Corrupt-kernel test artefact (no script references it; regenerable)
rm -f build/phase1/corrupt-bzImage
# 9. Compress the 18M glibc make log instead of deleting it
gzip -f build/phase1/glibc-x86_64.log.make
echo "CLEANUP-END $(date -u +%FT%TZ)"
df -h / | tail -1
echo "CLEANUP-EXIT=$?"
