# Phase 9 — Installer & Live Media (TUI) — Design

Date: 2026-11-27 · Plan refs: §10 Phase 9, §5 Areas O + A + B, §1 budgets, §8 look & feel, §11.
Phase 8 DONE (TUI edition complete, gate run 4 EXIT=0, commit ebc2d3d).

This phase makes dracOS installable: a live ISO boots to a TUI
installer, installs Core (+TUI edition) to a real disk in QEMU
end-to-end, and the installed system boots from that disk to a
login prompt. It is the first usable milestone (plan §10): an
installable Core+TUI. All filesystems the plan names for install
(ext4, btrfs, xfs, FAT32 EFI, swap) plus LUKS2 encryption, and
dual-boot detection against other operating systems already on
the disk.

## State carried in

- Phase 8 DONE: `drac-tui` group installs/removes cleanly on a
  Core system (gate run 4: workspace 715/0, e2e 288/288, QEMU
  118/118); `dracpkg` groups + signed repos work; `dracdisk`
  parses GPT/MBR (CRC32-verified), lists block devices from
  sysfs, and drives mkfs/mount/fsck/resize, LUKS2
  (cryptsetup 2.8.9 built from source in Phase 4 M4b),
  snapshots/rollback, quotas, zram.
- `dracpkg install --root R` / `group install --root R` already
  install packages into an arbitrary target root (Phase 6) —
  the installer installs into a mounted target root the same
  way the rootfs builders stage a sysroot.
- `dracinit` is PID 1 with service supervision + a root-only
  control channel (Phase 8 M7); it has NO LUKS unlock support
  yet — an encrypted root cannot boot until the initramfs can
  prompt for and open it (M3 work item).
- Live media does not exist yet: every QEMU boot so far used
  `-kernel bzImage -initrd initramfs` directly. The live ISO
  (M5) is the first bootable-media artefact in the project.
- No bootloader has ever been installed: the kernel is loaded
  by QEMU, never by GRUB. M4 is the first GRUB work.
- VPS: 25 GB free (46%) at phase start; host tools present:
  `grub-install`, `xorriso`, `sgdisk`, `parted`, `sfdisk`,
  `cryptsetup`. Those host tools are build/test aids only —
  nothing installed by them ships inside dracOS images except
  where a milestone explicitly says so (see decision 3).
- Workspace rule (all phases): stdlib-only Rust, no external
  crates. The installer engine is a new crate, `dracinstall`,
  following the `dracdisk` pattern (library + thin CLI; TUI
  rides in the CLI as a subcommand, per Phase 8 decision 3).

## Design decisions (recorded, owner can veto)

1. **Installer engine is a library (`dracinstall`, M1).** Pure
   logic first, disk writes second: the install plan model,
   validation, fstab generation, dual-boot detection and the
   install log are all testable on the host with no disk
   attached. The destructive steps (partition, format, mount,
   install, bootloader) are separate `apply_*` functions that
   take a validated plan and a target root, so the TUI (M6)
   and the CLI (`dracinstall install --plan plan.json`) share
   exactly one implementation. A `--dry-run` mode prints every
   step without touching a disk.
2. **Partition tables are written by our own code (M2).**
   `dracdisk` parses GPT/MBR today; Phase 9 adds builders +
   writers (protective MBR, primary + backup GPT headers,
   entry-array CRC32, MBR CHS/LBA fields) in the same crate.
   Host `sgdisk`/`parted` are used ONLY in tests/fixtures to
   build comparison images — the installer on the live media
   never shells out to them. Writer output is verified
   byte-for-byte against `sgdisk`-created tables in tests.
3. **GRUB2 is built from source (M4).** The plan (§5A) names
   GRUB2 as the bootloader and the project discipline is
   from-source; the GRUB binaries installed into
   `/boot/grub` on the target disk must be ours, not
   Debian-built host binaries. Host `grub-install` is used
   only as a cross-check during M4 development (same
   `grub.cfg`, same disk, compare boot behaviour). If the
   from-source build proves impractical on the VPS (missing
   build deps that cannot be vendored), the fallback is
   recorded as debt and the owner is told — it is NOT
   silently swapped in.
4. **Guided install erases the whole target disk (M2/M6).**
   The guided flow offers: (a) erase disk + install, (b)
   install alongside a detected OS into existing free space
   or an empty partition, (c) manual partitioning. NO
   partition shrinking/resizing in Phase 9: shrinking NTFS
   or another OS's filesystem is out of scope and recorded
   as debt for Phase 15. "Alongside" refuses when there is
   no suitable free space and says so plainly.
5. **Encryption is LUKS2 on the root partition only (M2/M3).**
   EFI system partition stays unencrypted FAT32 (the
   firmware must read it); `/boot` lives on the encrypted
   root (GRUB unlocks it — GRUB cryptodisk support) OR as a
   separate unencrypted ext4 `/boot` — the M4 decision, with
   the default being separate unencrypted `/boot` (simpler,
   auditable; GRUB cryptodisk is the stretch goal). The
   passphrase is asked twice, checked for a minimum length,
   never written to the install log, and never stored
   anywhere on the installed system.
6. **Dual-boot detection is read-only (M1).** The detector
   scans each partition without mounting it read-write:
   FAT32/EFI partitions are listed for
   `EFI/Microsoft/Boot/bootmgfw.efi` (Windows) and
   `EFI/*/grubx64.efi` / `BOOT/BOOTX64.EFI`; Linux roots are
   recognised by `/etc/os-release` (ID, NAME, VERSION_ID)
   read via a read-only mount, plus `/boot/grub/grub.cfg`
   or `/boot/vmlinuz-*` as corroboration; another dracOS
   install is `ID=dracos`. Detection never writes, never
   runs foreign code, and reports "unknown" rather than
   guessing when the evidence is ambiguous.
7. **Offline install (M3/M5).** All packages for the chosen
   edition ride on the live media in a signed repo directory
   (`/repo` on the ISO); the installer never needs a network.
   `dracpkg` verifies the repo signature exactly as it does
   for the Vercel repo (same code path, same key handling).
   The installed system points at the live Vercel repo
   afterwards (config written by M3), not at the media.
8. **Boot unlock prompt lives in the initramfs (M3).**
   `dracinit` gains an early-boot LUKS unlock step: when the
   kernel cmdline names a LUKS root (`dracos.root=UUID=…`
   or `cryptdevice=`), it prompts on the console for the
   passphrase, opens the device via the cryptsetup binary
   already in the initramfs, and only then mounts root and
   continues. A wrong passphrase retries (3 attempts, then
   drops to the rescue shell). The passphrase is read with
   terminal echo off and is never logged.
9. **The live media boots to the installer (M5/M6).** The
   live initramfs starts `dracinit` with a live target that
   launches `dracinstall tui` on tty1; Ctrl-Alt-F2 (or the
   installer's "rescue shell" action) gives a root shell on
   tty2 — that is the rescue mode the plan names. The live
   system runs entirely from RAM (initramfs rootfs); the
   installer's repo is read from the mounted ISO.
10. **Install log is append-only and survives (M1/M3).**
    Every installer step logs `timestamp step result` to
    `/var/log/dracinstall.log` on the target root (and to
    the live console/serial). Passphrases, keys and key
    material are never logged. On failure the log is the
    first thing a bug report asks for; the TUI offers to
    copy it to a mounted USB stick (stretch, M6).
11. **OEM mode is deferred (debt, Phase 14).** The plan §5O
    lists OEM mode; Phase 9 ships the guided/manual install
    only. OEM (first-boot user creation, pre-installed image
    for vendors) rides on the same engine in Phase 14 with
    the GUI installer. Recorded here so it is not silently
    dropped.
12. **Budgets (plan §1).** Installed Core ≤ 700 MB disk,
    Core+TUI ≤ 1.1 GB; live ISO ≤ 1.5 GB; installer idle
    memory ≤ 110 MB in the guest (same TUI budget as Phase
    8); install of Core+TUI to a QEMU disk must complete
    in ≤ 10 minutes wall-clock on the VPS. Budgets are
    measured in the M7 gate, not asserted.

## Milestones

- **M1 — Installer engine core.** New crate `dracinstall`
  (lib + thin CLI): install-plan model + validation, disk
  probe (via `dracdisk` sysfs + table detection), fstab
  generation, dual-boot detection (read-only, fixture
  images), install log; unit + fuzz tests (os-release
  parser, fstab generator); host tests, no disk writes.
- **M2 — Partition + format.** GPT/MBR writers in
  `dracdisk` (byte-verified vs `sgdisk`); `dracinstall
  apply_layout`: create partitions, mkfs (ext4/btrfs/xfs/
  FAT32/swap), LUKS2 format+open via existing `dracdisk`
  ops, mount the target tree; host tests on loop images
  + QEMU smoke (partition a scratch disk in-guest).
- **M3 — System install into target root.** `dracpkg
  group install --root` from the signed on-media repo
  (Core, then `drac-tui` when chosen); base config:
  hostname, timezone, locale, keyboard, root password +
  first user (via `dracaccount`/`dracpam` services),
  `/etc/fstab`, kernel cmdline + initramfs LUKS unlock
  (decision 8); sysroot smoke.
  - IMPLEMENTED 2026-11-27/28: `dracinstall::install`
  (`install_system`): packages via the `dracpkg` binary
  (`update` + `group install drac-core` [+ `drac-tui`],
  `--state-dir` under the target root so the cached index
  belongs to the installed system); config writes
  `/etc/hostname`, `/etc/timezone` (+ `/etc/localtime`
  symlink when the zone file exists in the target),
  `/etc/locale.conf` (`LANG=`), `/etc/vconsole.conf`
  (`KEYMAP=`), the first user + root password via a rooted
  `dracaccount::AccountDb` (home `/home/<user>`, shell
  `/bin/dracsh`; root locked unless a root password is set),
  `/etc/fstab` (refuses a hand-edited one), kernel cmdline
  to `/etc/dracos/cmdline` (M4's `grub.cfg` reads it),
  the repo pubkey to
  `/usr/share/dracpkg/dracos-repo-signing.pub` when the
  dracpkg package did not install one, and `/sbin/init`
  → `dracinit`. CLI: `dracinstall install --plan --layout
  --repo …` (the layout file comes from `apply-layout
  --layout-out`). The root password and the LUKS passphrase
  both come from `--*-file`, never from the plan file, and
  are never logged. `dracinit` gains `root=` /
  `dracos.root=` / `cryptdevice=` cmdline parsing and
  `dracinit::early::setup_root` (unlock → mount at
  `/newroot` → move `/dev` → chroot → exec `/sbin/init`
  with `DRACOS_ROOT_MOUNTED=1`); failure drops to the
  rescue shell. Debt: the old initramfs root stays mounted
  after the chroot (no pivot_root yet); the initramfs must
  contain `cryptsetup` + `blkid` (the M5 rootfs builder
  adds them); tzdata is not in Core yet, so `/etc/localtime`
  is only linked when the zone file exists.
- **M4 — Bootloader.** GRUB2 built from source; install
  BIOS (MBR + core.img) and UEFI (EFI system partition +
  `grubx64.efi`); `grub.cfg` generation incl. dual-boot
  entries from M1 detection; QEMU boot from the installed
  disk (BIOS first, UEFI when OVMF is available).
  - IMPLEMENTED 2026-11-27/28 (verify pending): GRUB **2.14**
    (latest stable, released 14 Jan 2026 — chosen over 2.12
    because it adds Argon2 KDF for LUKS2, which 2.12 cannot
    unlock; the stretch-goal GRUB cryptodisk unlock needs
    it), fetched from ftp.gnu.org + mirrors.kernel.org
    (byte-identical SHA256
    bc8d3c73535b8838d8c8e2654d73edc4e6ae8c8acdb45d5df5dc9a1547446d43)
    and GPG-verified against Daniel Kiper's release key
    (fingerprint BE5C23209ACDDACEB20DB0A28C8189F1988C2166).
    Built from source on the VPS in `build/phase9/grub/{pc,efi}`
    (`i386-pc` + `x86_64-efi`, `--disable-werror
    --disable-grub-mount --disable-efiemu`). `dracinstall`
    gains `bootloader.rs`: pure `generate_grub_cfg` (dracOS
    entry first with `search --fs-uuid` for the partition
    holding `/boot` — `/vmlinuz-…` on a separate `/boot`,
    `/boot/vmlinuz-…` on the root partition — then one
    chainloader entry per detected OS naming a bootable EFI
    file; an OS with no bootable EFI evidence is skipped,
    never guessed); `find_kernel` (newest `vmlinuz-*` in the
    target `/boot` + matching initrd; a missing kernel is an
    error naming the live-media staging step); `install_bootloader`
    (BIOS: our `grub-install --target=i386-pc`, then MBR
    non-zero + `core.img` checks; UEFI: our `grub-mkimage`
    with 13 modules, MZ-header check, fallback
    `EFI/BOOT/BOOTX64.EFI`, `grub.cfg` in `/EFI/dracos`).
    CLI `dracinstall bootloader --plan --layout
    [--grub-pc-dir] [--grub-efi-dir] [--timeout N]
    [--other PART:DIR]... [--other-esp PART:DIR]...
    [--dry-run]`; the bootloader never demands the LUKS
    passphrase or root password (new `need_passphrase`
    parameter on the shared plan loader). Defaults for the
    GRUB trees are `/usr/share/dracos/grub/{pc,efi}` — the
    M5 live-media builder installs the built GRUB there.
    UEFI with no ESP, plan/layout firmware mismatch, and an
    encrypted root with no initrd are all refused. Debt: the
    kernel staging into `/boot` is the live media's job
    (M5); the BIOS core.img relies on `grub-install`'s
    auto-detected module set plus runtime loading from
    `/boot/grub/i386-pc` (the QEMU boot in the verify is the
    proof — if a command is ever missing, pass `--modules`).
- **M5 — Live media.** ISO build (`xorriso`, hybrid
  BIOS+UEFI): kernel + initramfs + installer + signed
  on-media repo; live boot in QEMU to the installer on
  tty1 + rescue shell on tty2; offline install proven
  (no network in the guest).
  - IMPLEMENTED 2026-11-28, BUILD DONE (run 4, M5-BUILD-EXIT=0):
    ISO `images/x86_64/dracos-live-0.1.0-x86_64.iso` 225M,
    initramfs-live 38M, signed on-media repo 20 packages, hybrid
    BIOS+UEFI, GPT hybrid. Build triages: chroot smoke used the
    wrong dracgetty path (/usr/bin, is /sbin); 32 MB ESP too small
    for FAT32 (now 64 MB, fail fast on mformat); `cp -a` into a
    stale $ISO_ROOT nested the GRUB trees (now wiped + asserted).
    `dracgetty
    --exec PROGRAM [ARGS...]` runs a program as root on a
    tty with no login prompt (live media only — the header
    comment forbids it in multi-user.target units; the
    builder asserts `--exec` appears in no unit but the two
    live ones). New `live.target` (Wants core.target +
    installer-tty1 + rescue-tty2 + getty-console): tty1
    runs `dracgetty tty1 --exec /bin/dracsh` until M6
    replaces it with `dracinstall tui`; tty2 is the rescue
    shell; the serial console keeps its login getty for
    the QEMU driver. Builder `build/phase9/build-live-media.sh`:
    fmt → workspace check → release build → sysroot build+
    verify → cryptsetup 2.8.9 rebuild (the Phase 4 staging
    is gone; deps already in the sysroot, only the
    cryptsetup step re-runs) → stage the live rootfs from
    p7m6 + refresh Core binaries + install dracinstall,
    cryptsetup, blkid (asserted), zstd (asserted) +
    NEEDED-lib closure → live units + `/etc/dracos-live`
    marker → chroot smoke → pack
    `initramfs-live-6.18.65-dracos.cpio.gz` → signed
    on-media repo (real Core 16 + TUI 4, drac-core +
    drac-tui groups) → ISO tree (kernel, live initramfs,
    GRUB 2.14 trees, repo, shared grub.cfg finding the
    ISO by label DRACOS_LIVE) → xorriso hybrid (BIOS
    El Torito i386-pc-eltorito image + UEFI El Torito
    ESP image with BOOTX64.EFI, GPT hybrid). DECISION:
    the 102 MB GRUB trees ride on the ISO at
    `/usr/share/dracos/grub/{pc,efi}`, NOT in the
    initramfs (they would sit in ≤512 MB guest RAM);
    the installer is pointed at the mounted ISO path
    with --grub-pc-dir/--grub-efi-dir. Budgets: ISO ≤
    1.5 GB (asserted in the build).
    DEBT (found while designing the M5 verify, blocks the
    offline-install proof): the live rootfs has NO mkfs.ext4 /
    mkfs.btrfs / mkfs.xfs — only busybox mkfs.ext2/vfat/minix +
    mkswap + partprobe. `dracinstall apply-layout` shells out
    to `mkfs.{fstype}`, so no in-guest install can format a
    root filesystem today. The Phase 4 from-source tools are
    gone from the VPS (staging cleaned); the sources survive
    under build/phase4/sources/. Fix: rebuild e2fsprogs +
    btrfs-progs + xfsprogs against the sysroot and stage the
    binaries (+ e2fsck/fsck.ext4 and their libs) into the live
    rootfs via the builder, then re-run the build and write
    m5-verify.sh.
    REBUILD DONE 2026-11-28 (driver build/phase9/m5-mkfs-rebuild.sh,
    screen dracos-p9m5-mkfs2, M5-MKFS-REBUILD-EXIT=0): e2fsprogs
    1.47.4 + btrfs-progs 7.3 + xfsprogs 7.3.0, GLIBC max 2.38,
    sysroot-only linkage, versions verified under the loader.
    Triage: run 1 failed only on the sysroot lib copy — libtool
    installs the .a files mode 444, so plain `cp -a` cannot
    overwrite the Phase 4 copies (EACCES); the three steps' sysroot
    copies now use `cp -af` (commit cbf85e6). The builder stages
    mke2fs + mkfs.ext2/3/4, e2fsck + fsck.ext2/3/4, resize2fs,
    mkfs.btrfs + btrfs, mkfs.xfs + xfs_repair + xfs_growfs, with
    the NEEDED closure pulling liburcu.so.8 / libzstd / libz into
    the live rootfs, plus chroot version smokes and initramfs entry
    asserts; ISO rebuild run 5 started. Remaining: check the run-5
    build, then write m5-verify.sh.
    VERIFY RUN 1 (2026-11-28, M5-VERIFY-EXIT=1 — `m5-verify.sh` +
    `test-m5-live.py`, the first live-boot + offline-install proof):
    BIOS live boot fully green (GRUB → kernel → live.target →
    root login, mkfs.ext4 1.47.4 in-guest, ISO mounted, repo
    index, plan written) but `apply-layout` failed its mkswap
    verification: the live rootfs ships ONLY busybox blkid
    (/sbin/blkid symlink, no /usr/bin/blkid) and busybox blkid
    ignores `-o value -s TYPE`, so dracdisk compared the whole
    blkid line to "swap". Same gap would break early-boot (it
    execs /usr/bin/blkid). Fix: `m5-blkid-rebuild.sh` rebuilds
    util-linux 2.42.4 from the Phase 4 sources; the builder stages
    real blkid to /usr/bin + /sbin (replacing the busybox symlink)
    + wipefs, with chroot smokes + initramfs asserts. UEFI live
    boot failed differently: the run-6 BOOTX64.EFI (prefix
    /EFI/dracos) drops to the `grub>` prompt — GRUB's root is not
    the El Torito image. Tested live: prefix `(cd)/boot/grub`
    also fails (on EFI the first CD-ROM is (cd0), not (cd));
    prefix `(cd0)/boot/grub` works; an EMBEDDED search-by-label
    config also works with the broken prefix still in place, so
    it does the work device-independently. Fix: the builder embeds
    `embedded-uefi.cfg` (`search --label DRACOS_LIVE` +
    `configfile`) and uses prefix `(cd0)/boot/grub` as fallback.
    NOTE: typing at the GRUB prompt over the serial socket does not
    work under OVMF (prompt renders, input never echoes) — the
    prefix tests were done by rebuilding the EFI image + test ISO
    and boot-testing, not interactively. Two driver bugs fixed in
    the same run: `--help` prints to stderr (pipe needs `2>&1`)
    and the `^20$` pool-count pattern never matches the serial
    console's `20\r`. Still open after run 1: the installed-root
    boot has never been proven — the M3 install writes no
    /etc/dracinit/services units, so the installed dracinit will
    likely fall to the rescue shell (the driver records that
    explicitly with an `ls` of the units dir as diagnosis).
    VERIFY RUNS 2–6 (2026-11-28): live boot + install + GRUB all
    green; the disk boot failed the same way every time until the
    root cause moved. Run 2: stale disk image (truncate is a no-op
    on an existing file — the script now `rm -f`s first) + a
    run_capture echo race (marker now carries `rc=$?`). Run 3: a
    driver `IndexError` on a capture pattern with no group. Run 4:
    GRUB's baked-in module prefix (now `--directory=` / `-d` to
    the ISO trees + pre-flight). Run 5: no /dev/null in the
    initramfs (dracinit now creates the seven static nodes).
    Run 6: no block devices in the initramfs /dev (dracinit now
    mounts devtmpfs itself). Each fix was verified genuinely in
    the following run's gate, not just in source.
    VERIFY RUN 7 (2026-11-28, M5-VERIFY-EXIT=1): live boot +
    offline install + GRUB fully green in BOTH modes (BIOS 36/36
    live-phase checks, UEFI the same). The disk boot failed on
    the same single check in both: "installed boot fell to the
    rescue shell". Serial proof (kept images /tmp/p9m5-a/b.img):
    the root mount SUCCEEDS (EXT4-fs vda2/vda3, the devtmpfs fix
    works) but `cannot switch to the installed root: exec
    /sbin/init: No such file or directory`. The file exists and
    /sbin/init -> dracinit is linked — execve reports ENOENT when
    the ELF interpreter is missing, and /sbin/dracinit is
    dynamically linked (interpreter /lib64/ld-linux-x86-64.so.2,
    NEEDED libc/libgcc_s/libcrypt): the installed root has NO
    /lib64 at all, because no Core package shipped a C runtime.
    No earlier phase ever booted a real installed root (M4 booted
    the p8 fixture initramfs), so nothing had caught it. SECOND
    GAP, found by inspecting the kept image: the installed /etc
    has NO /etc/dracinit/services — the units only ever lived in
    the live initramfs — so even with a runtime, multi-user.target
    could never start. THIRD GAP, same image: /bin holds only
    dracsh, no sh. And the rescue shell itself died ~180 ms after
    entry, before the driver could diagnose it: `setup_root`
    chroots BEFORE the failing exec, so the rescue exec of
    /bin/sh resolves inside the new root (no sh there) and fails
    silently (exit 127, no message), powering the machine off;
    the driver's diagnosis send then died with BrokenPipeError.
    A probe (`m5-rescue-probe.py`, dracos.rescue=1, no root=)
    proved the rescue shell itself is healthy — prompt answers,
    PID 1's fds are /dev/console — so the instant exit is purely
    the chrooted missing-/bin/sh. FIX (this run): (1) a `glibc`
    2.44 package joins drac-core — the sysroot lib64 runtime +
    libcrypt.so.1 (libxcrypt) + libgcc_s.so.1 (host multiarch, as
    the live rootfs does), with a build-time assert for the five
    files the boot needs; repo 20 → 21 packages. (2) The
    dracinit package ships etc/dracinit/services/* (all seven
    units). (3) The installer links /bin/sh -> dracsh beside
    /sbin/init. (4) dracinit's rescue_shell falls back to
    /bin/dracsh and logs exec failures instead of exiting
    silently. (5) The driver guards the rescue diagnosis against
    a powered-off guest. ISO rebuild run 11 + verify run 8 next.
    VERIFY RUN 8 (2026-11-28, M5-VERIFY-EXIT=1): live phase
    fully green; the disk boot panicked: `dracinit: error while
    loading shared libraries: libcrypt.so.1` — the file was
    installed at /usr/lib, but the glibc loader searches only
    /lib64 and /usr/lib64 and the installed root has no
    ld.so.cache. FIX: mkpkg_glibc copies libcrypt.so.1 into the
    package's lib64. VERIFY RUN 9 (M5-VERIFY-EXIT=1): the disk
    boot reached a shell, but `login uid=1000(drac)` failed —
    `dracsh: id: command not found`: the drac-coreutils package
    shipped only the bare multicall binary, no applet symlinks.
    FIX: mkpkg_coreutils installs usr/bin/<applet> ->
    drac-coreutils for every applet the binary lists. Also found
    (debt): dracdod.service failed exit 127 (unit ExecStart
    /sbin/dracdod vs package at /usr/sbin/dracdod — fixed by
    moving the package dest to sbin) and zram.service failed
    (no mkswap/swapon/swapoff on the installed root — no
    util-linux package in Core). VERIFY RUN 10
    (M5-VERIFY-EXIT=1): live phase green; the disk boot failed
    one check, "blkid resolves installed root UUID": the guest
    answered `dracsh: blkid: command not found` — the packaging
    gap behind the zram debt. FIX: new mkpkg_util_linux() —
    util-linux 2.42.4 (blkid, wipefs, mkswap, swapon, swapoff,
    blockdev, findmnt, lsblk) + library closure; repo 21 → 22.
    Also fixed in the same run: the installer wrote
    /etc/hostname but nothing called sethostname(2), so the
    kernel hostname stayed "(none)" while the driver's hostname
    check false-passed on the shell prompt — dracinit now sets
    the hostname from /etc/hostname after the root switch, and
    the driver anchors the check to the command's own output
    line. UEFI disk timeouts 120 → 240 s (transient 10x-slow
    TCG guest, proven by direct repro). VERIFY RUN 11
    (M5-VERIFY-EXIT=1): 48/49 BIOS, 49/50 UEFI — the SAME
    single check failed in both: "blkid resolves installed root
    UUID". blkid now EXISTS on the installed root but prints
    nothing: a probe booting the kept image proved /dev/vda2 is
    `brw-rw---- root:root` (0660 by design, no disk group), so
    blkid as uid 1000 cannot open any block device, and the
    installed root carries no blkid cache for it to read instead
    (proven with the shipped util-linux 2.42.4: a root-written
    cache entry resolves the UUID for uid 1000 with the device
    0600; strace shows the default cache path is
    /run/blkid/blkid.tab, never /etc/blkid.tab). FIX (this run):
    the installer populates `<target>/run/blkid/blkid.tab` at
    install time (`dracdisk::ops::populate_blkid_cache`, one
    blkid call with BLKID_FILE set, file forced 0644) and
    verifies the root UUID is in it — the installer is the only
    component that runs as root with the target mounted
    read-write, and dracinit never mounts a tmpfs over /run, so
    the file survives boot. New `install --tool-dir` (same
    override as apply-layout) so the step is testable with a
    fake blkid. Debt: a LUKS root's filesystem-UUID cache entry
    goes stale (mapper DEVNO changes every boot); the raw LUKS
    UUID entry stays valid. ISO rebuild run 17 + verify run 12
    next.
    VERIFY RUN 12 (2026-11-28, M5-VERIFY-EXIT=1): BIOS 49/50,
    UEFI 50/51 — the SAME single check in both: "blkid resolves
    installed root UUID". The run-11 fix DID work as written
    (the live phase proved the cache file on the target held the
    root UUID) but the check still failed. ROOT CAUSE — the
    run-11 entry's premise was WRONG: dracinit DOES mount a
    tmpfs over /run, twice — once as the initramfs PID 1 and
    again as the installed root's PID 1 after the switch
    (`dracinit.rs:1100`, unconditional `mount_or_warn(&early,
    "tmpfs", "/run", "tmpfs")` at the top of main()), so the
    second mount hides anything the installer left in /run,
    including the cache. FIX (commit 3c45563): the cache moves
    to persistent storage — the installer writes
    `<target>/etc/blkid.tab` (same populate_blkid_cache, same
    0644, same root-UUID verification) plus
    `<target>/etc/blkid.conf` with `CACHE_FILE=/etc/blkid.tab`,
    so blkid reads it by default; the driver live-phase check
    now asserts both files. Mechanism proven on the VPS host
    with the shipped util-linux 2.42.4 binary
    (`m5-blkid-conf-proof.sh`, 4 rounds): a uid-1001 lookup
    resolves the UUID from /etc/blkid.tab with the device node
    0600, the host default cache stays absent, an empty /etc
    (no blkid.conf) reproduces the exact guest symptom, and a
    root probe works with /etc bound read-only. ISO rebuild
    run 18 + verify run 13 next.
    VERIFY RUN 13 (2026-11-28, M5-VERIFY-EXIT=0 — M5 DONE):
    BIOS 51/51, UEFI 52/52, host steps green (FMT, dracinstall
    lib 77/77, fuzz 6/6, workspace check, run-18 ISO
    269,766,656 B). "blkid resolves installed root UUID: PASS"
    in both modes, plus the new "installer wrote blkid.conf
    pointing at /etc/blkid.tab" check. Independently verified:
    the run-18 initramfs dracinstall carries `etc/blkid.tab`,
    `etc/blkid.conf`, `CACHE_FILE=/etc/blkid.tab` and the
    `populate_blkid_cache` symbol, and the raw run-13 disk
    serials show the uid-1000 blkid call resolving the root
    UUID. Serials live in /tmp/p9m5-qemu-a|b by default and
    were copied to run13-suffixed names in build/phase9.
- **M6 — TUI installer front-end.** `dracinstall tui`
  on `dractui`: welcome → disk → layout (erase/alongside/
  manual) → encryption → user/timezone → edition →
  summary → progress → done/reboot; host pty e2e +
  in-guest run over the serial console.
  - VERIFY RUN 4 (2026-11-28, M6-VERIFY-EXIT=0 — M6 DONE):
    BIOS 73/73, UEFI 74/74 (live + disk). Run-3 fixes
    genuinely verified in both modes: drac-tui group
    installs, Done screen, INSTALL-COMPLETE, kernel +
    initramfs staged into target /boot, disk boot to
    getty + shell, login uid=1000(drac), blkid resolves
    the root UUID, TUI edition binaries on the installed
    root. Run-21 ISO 269,852,672 B, md5 53889dc9….
- **M7 — Gate.** Full QEMU end-to-end matrix: install
  Core+TUI to a blank disk (ext4, btrfs, LUKS), reboot
  from disk to login; dual-boot scenario (pre-seeded
  fake Windows + other-Linux disk); power cut mid-install
  (partial install detected, re-install succeeds);
  corrupt repo index refused; full-disk refusal; budgets
  measured; security review + docs/PHASE9-REPORT.md +
  commit.

## Debt carried into Phase 9

- `dracpkg tui` Result-overlay leak (Phase 8 M5 re-verify
  needed); `truncate_left` head-cut; control channel
  boot-closure-only; `dracaccount` clippy failure
  (pre-existing); glibc 2.44 5 CVEs / zstd CVE-2026-124851
  / xfs_admin CVE-2026-108472; test-image default
  passwords; hand-rolled crypto review before release.
- NEW (this phase): no partition shrink for "alongside"
  (decision 4); OEM mode deferred to Phase 14
  (decision 11); GRUB cryptodisk unlock is a stretch goal
  behind the separate-`/boot` default (decision 5).
