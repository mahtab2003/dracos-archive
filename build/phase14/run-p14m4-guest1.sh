#!/bin/bash
# Phase 14 M4 guest run 1 (BIOS): GUI install of the Desktop edition
# end to end in QEMU (live install + disk boot). Long run — started
# in screen dracos-p14m4-guest1, checked next watchdog run.
set -u
cd ~/dracos/build/phase14 || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
IMG=~/dracos/images/x86_64/p14m4-target-desktop.raw
if [ ! -f "$IMG" ]; then
  truncate -s 8G "$IMG"
  echo "TARGET-CREATED $IMG (sparse 8 GiB)"
fi
ls -lh "$IMG"
df -h / | tail -1
python3 test-p14m4-guest.py \
  --iso ~/dracos/images/x86_64/dracos-live-0.1.0-x86_64.iso \
  --image "$IMG" --mode bios \
  --logdir ~/dracos/build/phase14/p14m4-guest-bios1 2>&1 | tee p14m4-guest1.log
echo "P14M4-GUEST1-SCREEN-EXIT=${PIPESTATUS[0]}"
