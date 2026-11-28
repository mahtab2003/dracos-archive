#!/bin/bash
# Phase 9 M7: ISO rebuild run 24 — carries the alongside partition
# numbering fix (commit 7067c82: new partitions named N+1.. on a disk
# with N existing partitions, instead of 1..). Same build as run 23.
cd ~/dracos
build/phase9/build-live-media.sh > build/phase9/m6-build-run24-screen.log 2>&1
RC=$?
echo "M6-BUILD-SCREEN-EXIT=$RC" | tee -a build/phase9/m6-build-run24-screen.log
if [ "$RC" -eq 0 ]; then
  cp images/x86_64/dracos-live-0.1.0-x86_64.iso dracos-live-0.1.0-x86_64-run24.iso
  echo "M6-BUILD-RUN24-ISO-PRESERVED $(md5sum dracos-live-0.1.0-x86_64-run24.iso | cut -c1-8)" | tee -a build/phase9/m6-build-run24-screen.log
fi
