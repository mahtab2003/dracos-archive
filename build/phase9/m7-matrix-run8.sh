#!/bin/bash
# Phase 9 M7 matrix run 8: powercut scenario (BIOS) vs run-22 ISO.
# Driver-only change (no ISO rebuild): -boot order=d on both live
# boots — SeaBIOS hung on the partitioned disk in run 7 (0 serial
# bytes on the second boot; "Booting from Hard Disk..." then nothing).
cd ~/dracos
ISO=$PWD/dracos-live-0.1.0-x86_64-run22.iso
echo "M7-MATRIX-RUN8-START $(date -u +%FT%TZ) ISO=$ISO"
python3 build/phase9/test-m7-matrix.py --scenario powercut --iso "$ISO" --mode bios --logdir /tmp/p9m7-qemu-powercut
echo "M7-POWERCUT-RUN8-EXIT=$?"
echo "M7-MATRIX-RUN8-DONE $(date -u +%FT%TZ)"
