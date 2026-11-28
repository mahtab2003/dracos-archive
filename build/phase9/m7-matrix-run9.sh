#!/bin/bash
# Phase 9 M7 matrix run 9: powercut scenario (BIOS) vs run-23 ISO.
# Verifies the fsync log-copy fix (commit 3914552): the
# apply-phase install log must survive the SIGKILL on the target.
cd ~/dracos
ISO=$PWD/dracos-live-0.1.0-x86_64-run23.iso
echo "M7-MATRIX-RUN9-START $(date -u +%FT%TZ) ISO=$ISO"
python3 build/phase9/test-m7-matrix.py --scenario powercut --iso "$ISO" --mode bios --logdir /tmp/p9m7-qemu-powercut
echo "M7-POWERCUT-RUN9-EXIT=$?"
echo "M7-MATRIX-RUN9-DONE $(date -u +%FT%TZ)"
