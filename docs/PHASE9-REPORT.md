# Phase 9 — Installer & Live Media (TUI) Complete Report

Date: 2026-11-28 · Kernel 6.18.65-dracos · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §10 Phase 9, §5 Areas (installer, live media), §1 budgets, §11 (testing & break-it).
Design: `docs/PHASE9-DESIGN.md`.

Phase 9 delivers the first usable milestone of the whole project
(plan §10): dracOS installs to disk from a live ISO in QEMU
end-to-end, Core and TUI editions, all filesystems plus LUKS2
encryption, with dual-boot detection. The installer is `dracinstall`
(CLI + TUI over the same engine); the live media is the run-24 ISO
built by the M6 pipeline. The M7 gate ran twice and passed clean on
run 2 (P9-GATE-EXIT=0, every step EXIT=0).

Live media (run-24 build, in use by the gate):
`dracos-live-0.1.0-x86_64.iso`, 269,854,720 B (258 MiB, vs the
1.5 GiB design budget), md5 `6cef41cf…`, 22 `.drac` packages,
repo signed + verified, GPT hybrid. The shipped `dracinstall`
binary was independently verified inside the extracted initramfs
(1,399,520 B, md5 `bf810ea1…`) to carry the M7 fixes
(`copy_to_target`, `fsync`, `stage_kernel`).

## 1. M1 — Installer CLI: detection & probe — DONE

`dracinstall` detects disks, firmware (BIOS/UEFI), existing
operating systems and partition tables, and probes a plan before
anything is written. Gate regression: M1 verify 13/13, all EXIT=0.

## 2. M2 — Apply layout — DONE

`apply_layout` re-validates the plan, computes the sector layout
(1 MiB-aligned; GPT for UEFI, MBR for BIOS with the post-MBR gap
kept for GRUB core.img; Alongside keeps the existing table kind
and GUID and clamps into the usable range), writes the table,
re-reads and waits for partition nodes, formats (ext4/btrfs/xfs/
vfat/swap), LUKS2 root via a 0600 temp key file (zeroed + deleted
on drop; KDF 128 MiB / 2 threads / 1 s — cryptsetup's 1 GiB
argon2id default cannot fit the ≤512 MB live guest or the
956 MB VPS), mounts the target tree, and copies the install log
into `<target>/var/log/dracinstall.log`. Plan JSON loader
(`plan_json.rs`, passphrase NEVER in the file — `--passphrase-file`
only) + CLI `apply-layout`. Guards: disk must exist, no partition
mounted, target root not `/`/dev/proc/sys/boot and not already a
mountpoint. Gate regression: M2 verify EXIT=0 (GPT write
byte-compared vs sgdisk/sfdisk; loop-image e2e A UEFI ext4,
B UEFI LUKS ext4, C BIOS btrfs/MBR, each verified with
sgdisk/sfdisk + blkid + marker file surviving a remount).

## 3. M3 — System install into the target root — DONE

Package install into the target root from the signed repo,
`dracpkg` groups (Core, then TUI), install-log recording, and
the CLI contract that the caller stages the kernel before the
bootloader step. Gate regression: M3 verify EXIT=0 (install
cases A/B/C, dry-run, LUKS, sysroot build + verify).

## 4. M4 — Bootloader (GRUB 2.14) — DONE 2026-11-27

Verify run 4, M4-VERIFY-EXIT=0, all green. Case A (UEFI ext4
Core): bootloader + dual-boot re-run (fake Windows chainloader
entry, os-release-only Ubuntu skipped, never guessed) + cfg +
QEMU UEFI boot 13/13 (GRUB loaded the kernel, dracinit PID 1,
login, cmdline root=UUID + console=ttyS0, blkid resolves the
installed root UUID, clean poweroff). Case B (BIOS xfs Core):
bootloader + non-zero MBR + core.img + cfg + QEMU BIOS boot
13/13. Case C (LUKS without initrd) refusal green (1/0);
plan/layout firmware-mismatch refusal green (1/0). Two real
bugs found and fixed in verification: the run-2 OOM kill
(`read_first_sector` now reads 512 bytes, never the whole
disk) and the run-3 `--help` fall-through (`dracinstall
bootloader --help` exited 2; `cmd_bootloader` now handles
`--help`/`-h`, new `cli_help.rs`, 4 tests). Gate regression:
M4 verify EXIT=0.

## 5. M5 — Live media — DONE

Live ISO boots in QEMU in both firmware modes and reaches the
TUI installer. Gate regression: M5 verify EXIT=0 — BIOS 51/51,
UEFI 52/52, same counts as the M5 DONE run.

## 6. M6 — TUI installer — DONE 2026-11-28

Verify run 4, M6-VERIFY-EXIT=0. BIOS 73/73 checks, UEFI 74/74
checks (live + disk): engine installs `drac-tui`, install
reaches the Done screen, Done → INSTALL-COMPLETE on exit,
install log records the `drac-tui` group landing, engine stages
kernel + live initramfs into target /boot, disk boot to getty +
shell, login uid=1000(drac), hostname dracos, blkid resolves the
installed root UUID, TUI edition installed
(dracfm-tui/dracedit/dracmon-tui/dracsettings-tui). Real product
defect fixed in verification: the engine fused install +
bootloader, so `install_bootloader` found an empty
`/mnt/target/boot` (no Core package owns /boot, and the TUI has
no shell step between install and bootloader) — `BootloaderConfig`
gained `kernel_dir` (TUI passes `/mnt/cdrom/boot` by default),
`stage_kernel` stages the vmlinuz-* + matching initrd.img-* pair
before `find_kernel` and errors if the pair is incomplete.
Gate regression: M6 verify EXIT=0, same counts.

## 7. M7 — Install matrix + gate — DONE 2026-11-28

Six matrix scenarios, all verified in the live guest against
the run-24 ISO, driven by `build/phase9/test-m7-matrix.py`:

| Scenario | Result |
|---|---|
| powercut (SIGKILL mid-package, re-install, disk boot) | 123/123 |
| corrupt-index (bad repo signature, honest INSTALL-FAILED) | 43/43 |
| full-disk (2048 MiB disk refuses, 2560 MiB needed) | 41/41 |
| LUKS (LUKS2 root, passphrase unlock, disk boot) | 90/90 |
| dual-boot UEFI (seeded Windows + Ubuntu disk, Alongside, chainloader entries, disk boot) | 86/86 |
| btrfs (TUI fs selector → btrfs root, disk boot) | 79/79 |

Product defects found and fixed by the matrix (all verified
genuinely in the live guest, not just in the build):

- **Alongside partition numbering** (commit 7067c82): `apply_layout`
  built its applied nodes as vda1..vdaK over only the new
  partitions while the GPT/MBR write appends after the existing
  ones — the wait-partitions step would have found the existing
  nodes and step 7 would have FORMATTED THE SEEDED PARTITIONS.
  New `alongside_partition_offset` offsets the device index by
  the existing entry count for the table kind being written.
  The dual-boot run 10 scenario proves the fix: applied layout
  names the new EFI vda3 / swap vda4 / root vda5 and no seeded
  partition, seeded ESP marker files intact after apply and
  after install.
- **Install-log durability** (commit 3914552): the apply-phase
  copy of the install log to the target never fsynced, so a
  power cut <1 s later lost it (proven: 0 occurrences in the
  pre-kill serial; the log exists precisely so a partial install
  is diagnosable). New `log::copy_to_target` — copy, fsync the
  file, fsync the parent directory — used by both the
  apply-phase copy and the end-of-install refresh.
- **TUI filesystem selector** (commit d94b409): `TuiState::to_plan`
  hardcoded `plan.root_fs = Filesystem::Ext4`, so the btrfs
  in-guest case could not be driven through the TUI.
  `FilesystemChoice` (ext4/btrfs/xfs) on the Layout step as a
  second list; Tab moves between lists, Summary gains a
  `Filesystem:` line; ext4 stays the default, M6 flow unchanged.
- **Refusal exit line** (commit adba425): `install_refused` now
  sets `last_error`, so quitting after a plan refusal reports
  INSTALL-FAILED with the reason instead of only the step.

Driver/harness bugs fixed along the way (not product defects):
SeaBIOS boot-order trap on a partitioned disk (powercut run 7 —
`LiveGuest` gains `boot_order="d"`), the run-12 regex-parens grep
on the Windows menuentry, the run-11 missing `check_segment`
import, the run-10 seed geometry (Ubuntu fs 1 MiB larger than
its partition) and `grep -c` on a single-line JSON, the run-8
fsync case above (product), the run-5 LUKS layout assumptions
(vda2 is swap, not root; GRUB linux line is `/vmlinuz-…` from
the /boot partition), the run-3 live `findmnt` absence, and the
run-1 INSTALL-FAILED needle (reason does not abut the marker).

Gate run 1 (2026-11-28 ~14:09Z) finished P9-GATE-EXIT=1 with
ONLY the six matrix steps failing, all EXIT=2 "driver pending"
— the gate was honest: it must not pass until the matrix passes.

## 8. M7 gate — RUN 2 GREEN 2026-11-28 ~19:36 UTC

`build/phase9/run-p9-gate.sh`, screen `dracos-p9m7-gate2`,
log `build/phase9/p9-gate2.log` (111,977 B, 620 PASS lines).
Every step EXIT=0:

- fmt, workspace (release suite), fuzz-dracinstall, debug-build
- m1-verify 13/13, m2-verify, m3-verify, m4-verify 13/13
- m5-verify: BIOS 51/51, UEFI 52/52
- m6-verify: BIOS 73/73, UEFI 74/74
- matrix-powercut 123/123, matrix-corrupt-index 43/43,
  matrix-full-disk 41/41, matrix-luks 90/90,
  matrix-dual-boot (UEFI) 86/86, matrix-btrfs 79/79
- **P9-GATE-EXIT=0**

Note on the log: a naive `grep -c FAIL` returns 4 — all four
are PASS checks whose names contain "INSTALL-FAILED"
(expected-failure scenarios asserting the honest refusal line).
No QEMU left running after the gate; gate screen exited.

## 9. Cybersecurity review

- No setuid anywhere in the installer path; LUKS passphrase
  reaches the engine only via `--passphrase-file` (0600 temp
  key file, zeroed + deleted on drop), never in plan JSON,
  never on a command line.
- Repo index + groups signed and verified on the live media;
  the corrupt-index scenario proves a bad signature refuses
  before any package fetch.
- Fuzz targets run in the gate (dracinstall parsers, 6/6);
  dracsh regex engine exercised by the matrix driver greps.
- Known dependency debt (unchanged from Phase 4): glibc 2.44
  has 5 CVEs, none exploitable as shipped (upgrade to 2.45 is
  maintenance debt); xfs_admin CVE-2026-108472 has no upstream
  fix yet (not setuid, not invoked).
- WireGuard verified untouched on every run of the phase:
  UDP 51820/51821 listening (4 listeners) at gate close.

## 10. Completeness debt (open, carried to Phase 10)

- Alongside/Manual layouts are TUI-less (CLI only).
- Timezone/locale/keyboard are not collected by the TUI.
- tty1 still boots to dracsh (no graphical/TTY login switch).
- Installed root is still read-only (open).
- LUKS root's filesystem-UUID cache entry goes stale (open).
- The Alongside/Manual refusal inside `handle_key` sets only
  the message, not `last_error` (open; the sibling refusal
  path was fixed in this phase).
- Shared-ESP detector finding (asserted, not a gate failure):
  the detector reports ONE OS per ESP listing (Windows wins
  on a shared ESP) and a root detected via `--other` carries
  no `.efi` evidence, so the bootloader skips it by design —
  a shared-ESP Ubuntu gets no chainloader entry from the
  current flow.

## 11. What Phase 9 proves

The first usable milestone (plan §10): a user can boot the
live ISO in QEMU, drive the TUI installer, and land on an
installed Core+TUI system on disk — ext4, btrfs or xfs,
encrypted or not, alone or alongside existing operating
systems — with honest refusals (full disk, corrupt repo,
firmware mismatch, LUKS without initrd) and a power-cut
recovery that is a re-run of the same plan. Disk at gate
close: 13 GB free (72%) on the VPS.

Next: Phase 10 (all-arch bring-up — i686, aarch64, armv7,
Pi images boot Core+TUI in QEMU) via watchdog. The real-Pi
boot check is an owner checklist item (plan §12.5).
