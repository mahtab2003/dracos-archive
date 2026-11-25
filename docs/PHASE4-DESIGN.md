# Phase 4 — Storage Complete — Design

Date: 2026-11-25 · Plan refs: §10 Phase 4, §5 Area F, §4 Storage, §11.
Phase 3 DONE (dracsh + drac-coreutils replace busybox, bash 5.3, QEMU
137/137, commit 7aab739). This phase makes storage real: filesystems
beyond ext4, a disk tool, encryption, snapshots/rollback, quotas, zram.

## Kernel config audit (M1 — this run)

Audited the live 6.18.65-dracos `.config` on the VPS
(`~/dracos/build/phase1/src/linux-6.18.65/.config`, 1,747 options):

| Option | Before | Needed for |
|---|---|---|
| `EXT4_FS` | `=y` | default root fs (already) |
| `VFAT_FS` | `=y` | EFI/fat32 (already) |
| `BLK_DEV_DM` | `=y` | device-mapper base (already) |
| `QUOTA` | `=y` | quotas — ext4 quota objects compile under `CONFIG_QUOTA` (verify in `fs/ext4/Makefile` during M6) |
| `BLK_DEV_LOOP`, `BLK_DEV_RAM` | `=y` | loop mounts, initrd (already) |
| `VIRTIO_BLK`, `SCSI`, `ATA`, `SD`, `USB_STORAGE` | `=y` | disks in QEMU + real hardware (already) |
| `EFI_PARTITION`, `MSDOS_PARTITION` | `=y` | GPT/MBR parsing in-kernel (already) |
| `BTRFS_FS` | not set | **enable `=y`** — snapshots/rollback (plan §4) |
| `XFS_FS` | not set | **enable `=y`** — xfs support package |
| `NTFS3_FS` | not set | **enable `=y`** — ntfs-3g-class read/write (in-kernel driver) |
| `DM_CRYPT` | not set | **enable `=y`** — LUKS2 (plan §4) |
| `DM_THIN_POOL` → `DM_THIN_PROVISIONING` | not set | **enable `=y`** — LVM-thin option (Area F). **Correction found during M1:** the Kconfig symbol is `DM_THIN_PROVISIONING` (`drivers/md/Kconfig:322`); `DM_THIN_POOL` does not exist — `scripts/config --enable` on a nonexistent symbol silently succeeds, so every option is verified by grep after `olddefconfig`. |
| `DM_SNAPSHOT` | not set | **enable `=y`** — LVM snapshots |
| `ZRAM` | not set | **enable `=y`** — zram swap default on low-RAM/Pi (Area F) |
| `BLK_DEV_NVME` | not set | **enable `=y`** — real NVMe disks (QEMU tests use virtio-blk; NVMe is for real hardware, untestable here beyond config) |
| `CRYPTO_XTS` | not set | **enable `=y`** — `aes-xts-plain64` is LUKS2's default cipher; `DM_CRYPT` does **not** select it, so it must be enabled explicitly or `luksFormat`/`luksOpen` fails at runtime |
| `CRYPTO_CRC32C` | not set | **enable `=y`** — btrfs checksums (also auto-selected by `BTRFS_FS`) |

All new options are `=y` (built-in), not `=m`: dracOS has no module
autoload yet (dracdev does not load modules; Phase 1 installed only 9
modules and nothing loads them), so anything the guest needs at boot
must be built in. Dependencies (`CRYPTO_CRC32C`, `CRC32`, `DM_PERSISTENT_DATA`,
`ZSMALLOC`, …) are selected by `make olddefconfig` — verified in the M1
log, not assumed. Two corrections found while verifying: the thin-pool
symbol is `DM_THIN_PROVISIONING`, not `DM_THIN_POOL`, and `CRYPTO_XTS`
must be enabled explicitly (`DM_CRYPT` does not select it). There is no
`LIBCRC32C` symbol in 6.18 — btrfs selects `CRC32` + `CRYPTO_CRC32C`.
`DEBUG_KERNEL` stays off.

The rebuild is incremental in the existing tree (2.5 GB, most objects
reused; btrfs/xfs/ntfs3/dm-crypt/zram are the new compiles). It runs in
screen `dracos-kernel-p4` with Phase 4 log names (`kernel-p4-x86_64.log*`)
so Phase 1 logs are not overwritten. The previous bzImage is kept as
`images/x86_64/bzImage-6.18.65-dracos-p3` (14 MB rollback copy) before
the new one is staged. `.config` is backed up as `.config.p3` first.

## Milestones

- **M1 — kernel storage config + rebuild (this run):** audit above;
  `build/phase4/config-kernel-storage.sh` (scripts/config tweaks +
  olddefconfig + verification greps); `build/phase4/build-kernel-storage.sh`
  (incremental `make -j2 bzImage modules` in screen, Phase 4 logs,
  bzImage staging + modules_install as in Phase 1). Next runs check the
  build, then boot-test the new kernel against the M4c image (regression:
  main 21/21) before any M2 code lands on it.
- **M2 — `dracdisk` inspection (read-only): DONE 2026-11-25 (VPS-verified this run — `build/phase4/verify-dracdisk-vps.sh` 33/33 ALL PASS, lib tests 10/10 on the VPS toolchain; see STATUS.md).** New crate `crates/dracdisk`
  (lib + `dracdisk` binary, no external crates; FFI in `src/sys.rs` as
  established — not needed for M2, which is pure file parsing).
  MBR + GPT parsing (protective MBR, header + entries,
  CRC32 — own implementation, verified against an independently
  Python-built image; `sgdisk -p`/`fdisk -l` cross-check script
  `build/phase4/verify-dracdisk-vps.sh` written 2026-11-25 and
  dry-run validated locally (Python-built images parse with the exact
  expected values) — runs on the VPS once the kernel rebuild finishes,
  since both tools are installed there), block-device
  listing from `/sys/block` (size, rotational,
  partitions), `/proc/mounts` + `/proc/filesystems` parsing,
  `dracdisk list` / `dracdisk info <dev>` / `dracdisk partitions <dev>`
  (plus `mounts` / `filesystems`). Host tests on crafted image files
  under `/tmp` (10/10 pass; the harness asserts every test path is under
  `/tmp`); loop devices only in tests that need a block device; never a
  host disk — read-only ops.
- **M3 — format / mount / fsck / resize:** build e2fsprogs, util-linux
  (mount helpers), btrfs-progs, dosfstools, xfsprogs from source into the
  sysroot (pins + SHA256, same pattern as bash/ncurses in M4c); `dracdisk`
  wraps them (`mkfs`, `mount`, `fsck`, `resize` subcommands) with a
  guard: refuse to operate on a mounted filesystem or a device that is
  not a whole disk/partition under `/dev` in the guest. QEMU tests with
  a second virtio-blk drive: mkfs.ext4 + mount + write + fsck clean,
  mkfs.btrfs + mount, mkfs.vfat + mount, resize2fs grow on a grown image.
  - **M3a (this run, 2026-11-25): fetch + build + verify the tools.**
    Pins (latest stable, verified by web search 2026-11-25):
    e2fsprogs **1.47.4** (2026-03-06), util-linux **2.42.4** (2026-09-24,
    includes CVE-2026-76642 + CVE-2026-53612/13/14/15 fixes),
    btrfs-progs **7.3** (2026-10-23), xfsprogs **7.3.0** (Nov 2026,
    includes the CVE-2026-108472 xfs_admin fix from 7.1.1),
    dosfstools **4.2** (2021-01-31, still latest), zlib **1.4**
    (2026-11-04 — correction: 1.3.1 was a stale pin; 1.4 fixes
    CVE-2026-85091 and several inflate/deflate memory errors),
    zstd **1.5.7** (latest stable per GitHub API, Nov 2026).
    Script `build/phase4/build-storage-tools.sh` (fetch + 7 builds +
    verify; two-mirror SHA256 per tarball). Order is load-bearing:
    zlib+zstd (btrfs-progs needs them) → util-linux (libuuid/libblkid
    for the rest) → e2fsprogs (`--disable-libuuid --disable-libblkid`,
    uses the sysroot copies) → btrfs-progs → dosfstools → xfsprogs.
    Libraries go into the sysroot, tools into one shared staging dir
    `build/phase4/staging/storage/`; intermediates removed after each
    package (disk was 4.6 GB free at M3 start). Host gaps found before
    building: autoconf/automake/libtool/msgfmt/texinfo are MISSING on
    the VPS host — release tarballs ship pre-generated `configure`, so
    no regeneration is needed; all builds pass `--disable-nls`.
    **Correction 2026-11-25:** `--disable-nls` does NOT remove the
    msgfmt requirement for xfsprogs 7.3.0 — its configure fatals
    ("xfsprogs cannot be built without a working gettext installation")
    even with `--disable-nls`. gettext is now a required host build dep
    and was installed via apt (`msgfmt 0.21`) before the m3d resume.
    util-linux option corrections from the same diagnosis are in
    `build-storage-tools.sh` (`--enable-fdisks`, no toggle for
    findmnt/mkswap/blockdev under `--disable-all-programs`) and STATUS.md.
  - **M3b — QEMU integration: DONE 2026-11-25 (this run).** `build-rootfs-m3b.sh`
    (M4c image + 49 curated storage tools + sysroot-linked dracdisk,
    16 binaries chroot-verified, `initramfs-m3b` 47 MB / 636 entries) +
    `test-m3b-boot.py` (virtio-blk drive; `storage` + `resize` scenarios).
    **storage 30/30 PASS** (ext4/btrfs/vfat mkfs+mount+write+read+umount,
    e2fsck/fsck.fat clean, dracdisk list/info, blkid, clean poweroff);
    **resize 29/29 PASS** (two boots: mkfs.ext4 on 128 MiB, grow image
    to 256 MiB, e2fsck -fy, resize2fs to 262144 blocks, sentinel intact).
    Findings (all fixed this run, see STATUS.md): the guest's only
    virtio-blk disk is **vda**, not vdb; `cp -a` follows destination
    symlinks and destroyed busybox (now `--remove-destination` + a
    busybox-size guard); dracsh drops input sent between an expect()
    match and the next prompt (driver waits for the prompt first — the
    underlying dracsh cooked↔raw transition race is Phase 3 debt, needs
    a real dracsh fix later); resize2fs demands `e2fsck -f` first (fs
    Mount count 2) and plain `-f` refuses without a terminal (test uses
    `-fy`); mkfs.ext4 chose 1 KiB blocks for the 128 MiB fs, so the
    grown fs is 262144 blocks, not 65536. **Next: the `dracdisk`
    mkfs/mount/fsck/resize wrapper subcommands** (safety guard: refuse
    a mounted fs or a target outside `/dev`).
    **M3 DONE 2026-11-25 (RESUME13, exit 0):** e2fsprogs 1.47.4,
    util-linux 2.42.4, btrfs-progs 7.3, dosfstools, xfsprogs 7.3.0 +
    liblzo/liburcu/libinih/libtinfo in the sysroot; verify 60 OK, 0
    FAIL. Design note from the RESUME12 diagnosis: the cross-built
    libtinfo's compiled-in terminfo search path is ONLY
    /usr/share/terminfo, so the guest image must ship its terminfo db
    there (or set TERMINFO/TERMINFO_DIRS).
  - **M3 wrappers — `dracdisk mkfs/mount/umount/fsck/resize` (this run,
    2026-11-25):** new `crates/dracdisk/src/ops.rs` (guard + tool
    runner) + CLI wiring in `main.rs`. Safety guard, every destructive
    op: absolute path under `--dev-root` (`/dev` in the guest), no `..`
    components, not mounted (`/proc/mounts`), real block devices not
    read-only (`BLKROGET` ioctl, own FFI — glibc `open` is variadic,
    declared as such after rustc 1.99 rejected the 2-arg form as an
    invalid runtime-symbol definition). `mkfs` needs an explicit
    `--force` and passes `-F`/`-f`/`-I` through (ext4/btrfs/vfat/xfs;
    label via `-L`/`-n`). `mount` refuses an already-mounted device or
    mountpoint, delegates to util-linux `mount [-t] [-o]`. `fsck`
    without `--repair` is a read-only check and is allowed on a mounted
    fs; `--repair` refuses mounted (xfs always, since `xfs_repair`
    refuses mounted devices itself); type via `--type` or `blkid`
    detection; e2fsck `-n`/`-fy` (exit 1 counts as success after
    repair), fsck.vfat `-n`/`-a`, `btrfs check [--repair]`,
    `xfs_repair [-n]`. `resize`: ext4 offline via `resize2fs` (guard
    applies); btrfs/xfs online grow, mountpoint resolved from
    `/proc/mounts` (`btrfs filesystem resize max|size <mp>`,
    `xfs_growfs [-D blocks] <mp>`). `--dev-root`/`--tool-dir` are test
    overrides only — under a test dev-root, regular files stand in for
    block devices and the BLKROGET check is skipped. Host tests: lib
    12/12 + integration 18/18 (`tests/ops_tests.rs`, stub tools under
    /tmp logging argv; guard negatives assert the stub is never called).
    Two test bugs found by the run itself: fabricated mounts files
    listed `/dev/vda` while the fake device lived under the test
    dev-root (guard never matched — the fsck test then ran the host's
    real e2fsck on an empty file), and parallel lib tests shared one
    pid-based scratch dir (per-test atomic counter now). Whole
    workspace release tests pass locally except the known pre-existing
    local-only `chmod_octal_symbolic_reference` (root bypasses the
    permission check; passes on the VPS as ubuntu). VPS sysroot build +
    QEMU verification: **M3c QEMU — DONE 2026-11-25 (this run):
    wrappers 34/34 PASS + wrappers-resize boot1 gate PASS + boot2 16/16
    PASS, first run.** VPS sysroot build exit 0 (dracdisk 679,496 B);
    VPS tests lib 12/12 + M2 10/10 + ops 18/18, fmt clean. M3c image
    48 MB / 636 entries. Wrappers scenario: 4 guard negatives +
    ext4/btrfs/vfat mkfs→mount→write→umount→fsck via dracdisk +
    mounted-fs guard negatives + blkid type detection. Resize: boot1
    mkfs+mount+sentinel+umount+fsck via dracdisk; boot2 `dracdisk fsck
    --repair` (e2fsck -fy precondition) then `dracdisk resize` grows
    128→256 MiB (262144 blocks), sentinel intact, fsck clean. Logs
    `build/phase4/logs/m3c-wrappers-20261125-114420.serial.log`,
    `m3c-wresize-boot{1,2}-20261125-114553.serial.log`. Follow-up debt:
    btrfs/xfs online resize is stub-tested only — no QEMU grow test
    yet; add one in the M7 gate.
- **M4 — encryption (LUKS2):** build cryptsetup + deps (libdevmapper,
  libargon2, json-c, popt, libuuid already in util-linux) from source;
  `dracdisk luksFormat / luksOpen / luksClose / luksDump` (header parse
  in Rust for `luksDump`, open/format delegate to cryptsetup — writing
  our own LUKS2 crypto is out of scope and a security risk). QEMU test:
  LUKS2 volume on the second drive, open with a test passphrase from a
  file, mkfs + mount inside, reboot, reopen, data intact; wrong
  passphrase fails cleanly (break-it).
  - **M4a — DONE 2026-11-25:** fetch + verify. Pins: cryptsetup
    **2.8.9**, LVM2 **2.03.44** (libdevmapper only), libgcrypt
    **1.12.4** (+ libgpg-error **1.61**), json-c **0.19**, argon2
    **20190702**, popt **1.19** — all 7 tarballs verified
    (`build/phase4/fetch-cryptsetup.sh`, log `m4-fetch.log`). Pin
    notes: libgcrypt 1.12.4, not 1.12.3 (compiler-dependent build
    failure in 1.12.3); popt URL is `popt-1.x/`, HTTPS cert mismatch
    so primary fetch is HTTP + MacPorts-mirror byte check. **Build
    must apply the CVE-2026-18739 popt patch** (upstream commit
    14c42b41, one line in `src/popt.c`) — upstream 1.19 is vulnerable,
    no 1.20 release yet. Build order: libgpg-error → libgcrypt →
    popt → json-c → argon2 → LVM2 (device-mapper only) → cryptsetup.
  - **M4b — DONE 2026-11-25:** build chain, verify EXIT=0
    (`build/phase4/build-cryptsetup.sh` + `patches/popt-cve-2026-18739.patch`
    + `run-resume-m4.sh`, log `m4-all.log`). All 7 packages built from
    source into the sysroot (libgpg-error 1.61, libgcrypt 1.12.4, popt
    1.19 + CVE patch, json-c 0.19, argon2 20190702, LVM2 libdevmapper
    2.03.44, cryptsetup 2.8.9); 3 tools staged (cryptsetup /
    veritysetup / integritysetup 2.8.9), max GLIBC 2.38, sysroot-only
    linkage. Verified facts for later steps: libgpg-error 1.61 does
    NOT install gpg-error-config (gpgrt-config is the replacement);
    json-c 0.19 is CMake-only; argon2 needs OPTTARGET=x86-64 (never
    native — guest CPU is qemu64) and LIBRARY_REL=lib64; LVM2 2.03.44
    has no device-mapper-only option (full configure + `make -C
    libdm`, `--libdir=/usr/lib64` required alongside
    --with-usrlibdir); cryptsetup 2.8.9 has NO standalone
    cryptsetup-reencrypt binary (reencrypt is a subcommand) and its
    public header is libcryptsetup.h; cmake 3.22.1 is a host build dep.
  - **M4 subcommands — CODE + HOST TESTS DONE 2026-11-25 (this run,
    commit 2ff5248):** new `crates/dracdisk/src/luks.rs` (+ `json.rs`,
    `sha256.rs`) and CLI wiring. `luksDump` parses the LUKS2 primary
    header in Rust per the On-Disk Format Specification v1.1.1 §2.1–2.2
    (magic `LUKS\xba\xbe`, version 2, hdr_size, seqid, label, csum_alg,
    salt, uuid, subsystem, hdr_offset, csum over binary header with
    the csum field zeroed + JSON area, JSON at offset 4096) and prints
    version/UUID/label/subsystem/seqid/hdr_size/checksum status,
    segments (encryption, offset, size, sector size, flags), keyslots
    (key size, priority, KDF incl. argon2 time/memory/cpus, area
    offset/size) and digests (type, keyslots, segments). Checksum is
    verified for `sha256` (the default) and reported unverified for
    other algorithms; a mismatch is an error, never a warning.
    `luksFormat`/`luksOpen`/`luksClose` delegate to `cryptsetup`
    (`--type luks2`, `--batch-mode` on format, `isLuks` self-check
    after format). Safety: the `ops.rs` guard (unmounted, under
    `/dev`, not read-only) + `--force` on format; the passphrase
    never appears in an argv — `--key-file` (refused unless mode
    0600) or cryptsetup's stdin prompt; mapper names validated (no
    `/`, no leading `-`, no `.`/`..`); open refuses an existing
    `/dev/mapper/<name>`; close refuses a mounted mapper.
    Argon2id's default memory cost is 1 GiB — `luksFormat` exposes
    `--pbkdf-memory`/`--pbkdf-parallel`/`--iter-time` (defaults:
    cipher `aes-xts-plain64`, key size 512, hash `sha256`, pbkdf
    `argon2id`). Host tests: lib 26/26 (sha256 FIPS vectors, JSON,
    header parse incl. checksum-mismatch/truncated/secondary-magic)
    + integration 14/14 (stub cryptsetup argv, guard negatives
    assert the stub never runs, passphrase never in argv) — plus an
    independent cross-check: a Python-built header (hashlib SHA-256,
    hand-written layout) parses + verifies, and one flipped JSON
    byte is rejected with a checksum mismatch. VPS sysroot build
    exit 0 (dracdisk 765,528 B), VPS tests lib 26/26 + disk 10/10 +
    luks 14/14 + ops 18/18, fmt clean.
  - **M4 QEMU — in progress (this run):** `build-rootfs-m4.sh`
    (M4c base + M3 tools + cryptsetup tools + sysroot dracdisk;
    image `initramfs-m4` 40 MB / 645 entries; chroot smoke:
    cryptsetup 2.8.9 runs, all 19 binaries resolve) +
    `test-m4-boot.py` (`luks` + `luks-persist` scenarios). Findings
    so far: (1) the rootfs lib scan must run to a FIXED POINT —
    cryptsetup needs only libcryptsetup+libpopt directly, but
    libcryptsetup needs libdevmapper/libgcrypt/libgpg-error/
    libjson-c; the first m4 image failed its chroot check on
    libdevmapper.so.1.02. (2) cryptsetup 2.8.9 uses Argon2 from
    **libgcrypt** (`GCRY_KDF_ARGON2` — configure: "Argon2 in gcrypt
    lib is used"), so libargon2.so.1 is correctly ABSENT from the
    image even though M4b built it. (3) `/dev/mapper` already exists
    at boot (dracdev creates it as the parent of the control node)
    and `/dev/mapper/control` is `crw-rw----` (dracdev 0660), while
    libdevmapper creates mapper nodes 0600 (`brw-------`). (4) First
    `luks` run: **42/45 PASS** — format/dump/open/close, wrong
    passphrase, fs-inside, reopen all pass; the 3 failures were all
    test-pattern bugs (the two node modes above + a `Version: 2`
    expect that timed out while later expects passed on the same
    output block — the dump line was processed late by dracsh, so
    the dump now runs through run_rc, whose RC=0 expect guarantees
    the output is buffered first). **Run 3 — 46/46 PASS (log
    `m4-luks-run3.log`):** all guards, format, both dumps (UUID
    matches cryptsetup's own dump exactly), open/close, wrong
    passphrase, fs-inside, reopen + sentinel intact, clean
    poweroff, QEMU exit 0. **`luks-persist` — 16/16 boot1 + 15/15
    boot2, 0 FAIL (log `m4-lpersist-run.log`):** format + open +
    mkfs + sentinel + close in boot1; reopen + mount + sentinel
    intact + fsck clean + close in boot2 — data survives a reboot.
    **M4 DONE 2026-11-25.**
- **M5 — snapshots / rollback — DONE 2026-11-25 (QEMU `snapshot`
  47/47 + `snapshot-persist` 15/15 boot1 + 17/17 boot2):** btrfs
  subvolume snapshots via `dracdisk snapshot create/list/delete/rollback
  <subvol>` (ioctl `BTRFS_IOC_SNAP_CREATE_V2` via own FFI — no shelling
  out to `btrfs` for the create path); rollback = set-default-subvolume
  to the snapshot + reboot (dracinit reads `rootflags=subvol=` from the
  kernel cmdline; the snapshot name is recorded in
  `/etc/dracos/snapshot-state`). QEMU test: snapshot → modify root →
  rollback → verify the old content is back (plus the two-boot persist
  variant: rollback survives a reboot). Boot-counted automatic rollback
  is Phase 6 (sysupgrade), not here — M5 proves the mechanism only.
  Two kernel-API findings from the runs: `GET_SUBVOL_INFO` returns 1
  on success for non-top-level subvolumes (check `rc < 0`), and its
  readonly bit is `BTRFS_ROOT_SUBVOL_RDONLY` (bit 0), not
  `BTRFS_SUBVOL_RDONLY` (bit 1) — see `snapshot.rs`.
- **M6 — quotas + zram: DONE 2026-11-25 (QEMU `quota` 70/70 +
  `quota-persist` 13/13, commit 6c3ffa5).** ext4 quotas via `quotactl(2)` FFI
  (`Q_QUOTAON/Q_GETQUOTA/Q_SETQUOTA`, `usrquota`/`grpquota` mount
  options); `dracdisk quota on/off/set/report <fs>`; zram via
  `/sys/block/zram<N>` attributes + `mkswap`/`swapon` wrappers
  (`dracdisk zram <size>`), plus a `dracinit` unit `zram.service`
  (WantedBy=core.target, low-RAM default on). QEMU test: quota enforced
  (write past the limit fails EDQUOT), zram device appears and swap is
  active, `free` shows it. One real bug fixed in the run: fresh
  external V2 quota files carried grace 0, so the soft limit behaved
  as a hard limit — fresh files now carry the standard 7-day grace
  (604800 s) and `quota on` normalises a loaded grace-0 store via
  `Q_SETINFO` (see `quota.rs` module docs for the kernel-source
  verification). Next: M7 gate.
- **M7 — gate:** QEMU integration suite (M3–M6 scenarios on the new
  kernel + M4c rootfs with dracdisk), break-it (corrupt GPT header,
  truncated LUKS header, full disk during mkfs, bad fstab entry,
  power-cut mid-format, snapshot of a mounted subvolume, quota file
  corruption), security review, `docs/PHASE4-REPORT.md`, commit.

## Design decisions

- **No own filesystem code.** dracdisk parses tables and drives the
  kernel/userspace tools; it never implements ext4/btrfs/LUKS crypto
  itself. Filesystem correctness is the kernel's and the upstream
  tools' job; our job is a safe, auditable wrapper + a consistent CLI.
- **Safety guard, everywhere destructive:** every write/format/partition
  operation requires the target to be an unmounted block device (checked
  via `/proc/mounts` + a `BLKROGET`-style ioctl read-only check) and
  refuses paths outside `/dev` in the guest. Tests use image files and
  loop devices, never host disks.
- **btrfs is the snapshot vehicle; ext4 stays the default root fs.**
  The plan (§4) says ext4 default, btrfs option — M5 proves snapshots on
  a btrfs data volume first; making btrfs a bootable root option is
  installer work (Phase 9), not this phase.
- **zram default-on is a service, not a kernel default:** the kernel
  only provides the device; `dracdisk zram` + the dracinit unit decide
  policy (size = 50% of RAM on ≤1 GB, per Area F "zram default on
  low-RAM/Pi").
- **Disk is the binding constraint** (5.0 GB free at M1 start; kernel
  tree 2.5 GB kept). New userspace builds (e2fsprogs etc.) clean their
  intermediates after install, as in Phase 1/3. If free space drops
  below 2 GB, M3+ defers to a later run and records it — never delete
  anything outside `~/dracos` build artefacts (owner order).

## Debt carried in (not this phase's to fix)

- Phase 3 debt stands (bash patches, no fork-bomb guard, EPIPE panics,
  `/dev/pts` not mounted, getty-tty1 coldplug race, dracsh `pipefail`
  etc. — see `docs/PHASE3-REPORT.md` §12).
- **SHA-256 is implemented twice:** `crates/drac-coreutils/src/hash.rs`
  (applets) and `crates/dracdisk/src/sha256.rs` (LUKS2 header checksum).
  The duplication is deliberate — dracdisk stays a zero-dependency
  crate usable in the initramfs without coreutils — but if a shared
  hash crate is ever extracted (installer work, Phase 9), the dracdisk
  copy should be replaced by it.
- **dracsh input-window race (Phase 3 debt, new evidence 2026-11-25):**
  the M4 `luks` run showed a line sent by the driver being processed
  late (a content expect timed out after 30 s while later expects
  passed on the same output block). The QEMU drivers work around it
  with `wait_prompt` + `run_rc`; the underlying dracsh cooked↔raw
  transition race still needs a real fix.
- Kernel modules remain unsigned; `KEXEC=y` remains (Phase 18
  hardening). New attack surface this phase (LUKS passphrase handling,
  partition-table parsers, btrfs ioctls) gets fuzz targets in the M7
  security review — the parsers are ours, so they are fuzzed; the
  crypto is upstream cryptsetup, so it is version-pinned + CVE-checked.
