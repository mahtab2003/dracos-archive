#!/bin/bash
# Phase 9 M7 matrix run 10: dual-boot scenario (UEFI) vs run-24 ISO.
# Verifies the alongside partition-offset fix (commit 7067c82):
# the new partitions must be vda3/vda4/vda5 and the seeded
# Windows ESP + Ubuntu root must survive the install, with
# Windows chainloaded in grub.cfg and dracOS booting from disk.
cd ~/dracos
ISO=$PWD/dracos-live-0.1.0-x86_64-run24.iso
echo "M7-MATRIX-RUN10-START $(date -u +%FT%TZ) ISO=$ISO"
python3 build/phase9/test-m7-matrix.py --scenario dual-boot --iso "$ISO" --mode uefi --logdir /tmp/p9m7-qemu-dual-boot
echo "M7-DUAL-BOOT-RUN10-EXIT=$?"
echo "M7-MATRIX-RUN10-DONE $(date -u +%FT%TZ)"
