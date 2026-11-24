#!/bin/bash
# dracOS Phase 2 M3 — break-it suite: build variant initramfs images from
# the Core staging rootfs, then run the QEMU driver per scenario.
#
# Variants are built from copies of the staging tree (dracOS artefacts
# only; the base staging tree and the Phase 1 rootfs are untouched).
# Usage: run-breakit.sh [all|main|wrongpass|killedchild|corrupt-unit|cycle|missing-requires|bad-passwd]
set -u
cd ~/dracos/build/phase2
STAGE=~/dracos/rootfs-core/x86_64
IMG=~/dracos/images/x86_64
BASE=$IMG/initramfs-core-6.18.65-dracos.cpio.gz
LOG=$PWD/breakit-$(date -u +%Y%m%d-%H%M%S).log
DRIVER="python3 $PWD/test-core-boot.py"

pack_variant() {  # $1 = variant name, $2 = staging dir
  local name="$1"
  local dir="$2"
  # Guard: a wrong staging dir packs garbage (this caught a real bug:
  # an empty $dir made `cd ""` succeed in-place under `set -u`).
  [ -x "$dir/bin/busybox" ] || { echo "pack_variant: $dir has no bin/busybox — refusing to pack $name"; return 1; }
  ( cd "$dir" && find . -print0 | cpio --null -o --format=newc 2>/dev/null | gzip -9 > "$IMG/initramfs-core-$name.cpio.gz" )
  local size
  size=$(stat -c%s "$IMG/initramfs-core-$name.cpio.gz" 2>/dev/null || echo 0)
  # A Core image is ~3.6 MB; anything under 1 MB means the pack ran on
  # the wrong tree (see the `local` bug above) — fail loudly, never boot it.
  [ "$size" -gt 1000000 ] || { echo "pack_variant: $name image only $size bytes — refusing"; return 1; }
  echo "variant $name packed: $(du -h "$IMG/initramfs-core-$name.cpio.gz" | cut -f1)" | tee -a "$LOG"
}

run_scenario() {  # $1 = scenario, $2 = initrd
  echo "===== scenario $1 =====" | tee -a "$LOG"
  $DRIVER --scenario "$1" --initrd "$2" 2>&1 | tee -a "$LOG"
  local rc=${PIPESTATUS[0]}
  echo "scenario $1 exit=$rc" | tee -a "$LOG"
  return $rc
}

build_variant() {  # $1 = variant name; staging copy is patched by caller
  # NOTE: `local name=.. tmp="...-$name"` in ONE statement expands $name
  # BEFORE the assignment, so under `set -u` an unset $name aborts the
  # command substitution (d="") and `cd ""` then packs the cwd — the
  # 2026-11-24 bug that produced 25–116 KB garbage variant images.
  # Always declare on separate lines.
  local name="$1"
  local tmp="/tmp/dracos-m3-$name"
  rm -rf "$tmp"; cp -a "$STAGE" "$tmp"
  [ -x "$tmp/bin/busybox" ] || { echo "build_variant: copy to $tmp failed (no busybox)"; return 1; }
  echo "$tmp"
}

fail=0
run_one() {
  case "$1" in
    main|wrongpass|killedchild)
      run_scenario "$1" "$BASE" || fail=1 ;;
    corrupt-unit)
      d=$(build_variant corrupt-unit) || { fail=1; return; }
      printf '[Bogus]\nA=1\n' > "$d/etc/dracinit/services/dracdev.service"
      pack_variant corrupt-unit "$d" || { fail=1; rm -rf "$d"; return; }
      run_scenario corrupt-unit "$IMG/initramfs-core-corrupt-unit.cpio.gz" || fail=1
      rm -rf "$d" ;;
    cycle)
      d=$(build_variant cycle) || { fail=1; return; }
      # getty-console After dracdev AND dracdev After getty-console = cycle.
      sed -i 's/^After=core.target$/After=core.target dracdev.service/' "$d/etc/dracinit/services/getty-console.service"
      # dracdev.service has an empty "After=" line in [Unit]; replace it.
      sed -i 's/^After=$/After=getty-console.service/' "$d/etc/dracinit/services/dracdev.service"
      pack_variant cycle "$d" || { fail=1; rm -rf "$d"; return; }
      run_scenario cycle "$IMG/initramfs-core-cycle.cpio.gz" || fail=1
      rm -rf "$d" ;;
    missing-requires)
      d=$(build_variant missing-requires) || { fail=1; return; }
      sed -i 's/^After=dracdev.service$/After=dracdev.service\nRequires=ghost.service/' "$d/etc/dracinit/services/core.target"
      pack_variant missing-requires "$d" || { fail=1; rm -rf "$d"; return; }
      run_scenario missing-requires "$IMG/initramfs-core-missing-requires.cpio.gz" || fail=1
      rm -rf "$d" ;;
    bad-passwd)
      d=$(build_variant bad-passwd) || { fail=1; return; }
      head -c 20 "$d/etc/passwd" > "$d/etc/passwd.trunc" && mv "$d/etc/passwd.trunc" "$d/etc/passwd"
      pack_variant bad-passwd "$d" || { fail=1; rm -rf "$d"; return; }
      run_scenario bad-passwd "$IMG/initramfs-core-bad-passwd.cpio.gz" || fail=1
      rm -rf "$d" ;;
    *) echo "unknown scenario: $1"; exit 2 ;;
  esac
}

[ -f "$BASE" ] || { echo "base Core initramfs missing ($BASE) — run build-rootfs-core.sh build first"; exit 1; }
echo "=== break-it run started $(date -u +%FT%TZ) ===" | tee "$LOG"

case "${1:-all}" in
  all)
    for s in main wrongpass killedchild corrupt-unit cycle missing-requires bad-passwd; do
      run_one "$s"
    done ;;
  *) run_one "$1" ;;
esac

if [ "$fail" -eq 0 ]; then
  echo "=== break-it run finished $(date -u +%FT%TZ) — overall PASS ===" | tee -a "$LOG"
else
  echo "=== break-it run finished $(date -u +%FT%TZ) — overall FAIL ===" | tee -a "$LOG"
fi
[ "$fail" -eq 0 ] && echo "RESULT: ALL SCENARIOS PASS" | tee -a "$LOG" || echo "RESULT: SOME SCENARIOS FAILED (see $LOG)" | tee -a "$LOG"
exit $fail
