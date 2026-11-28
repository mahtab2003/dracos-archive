#!/bin/bash
# Phase 9 M7 matrix run 7: powercut scenario (BIOS) vs run-22 ISO.
# Driver-only change (no ISO rebuild): SIGKILL mid-install, second
# live boot proves the partial install, full TUI re-install on the
# same disk, disk boot.
cd ~/dracos
ISO=$PWD/dracos-live-0.1.0-x86_64-run22.iso
echo "M7-MATRIX-RUN7-START $(date -u +%FT%TZ) ISO=$ISO"
python3 build/phase9/test-m7-matrix.py --scenario powercut --iso "$ISO" --mode bios --logdir /tmp/p9m7-qemu-powercut
echo "M7-POWERCUT-RUN7-EXIT=$?"
echo "M7-MATRIX-RUN7-DONE $(date -u +%FT%TZ)"
