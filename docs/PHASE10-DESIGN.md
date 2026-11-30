# Phase 10 — All-Arch Bring-Up: Design

Date: 2026-11-29 · Plan §10 Phase 10: "i686, aarch64, armv7, Pi images boot
Core+TUI in QEMU; Pi image structure validated (real-Pi check is an owner
checklist item)". Phase 9 DONE (gate run 2 green, P9-GATE-EXIT=0, report +
commit f5b91c9). All build/test on the VPN VPS 129.151.46.67 only.

## 0. What already exists (do not rebuild)

- Cross GCCs (apt, gcc 11.4): `gcc-i686-linux-gnu`, `gcc-aarch64-linux-gnu`,
  `gcc-arm-linux-gnueabihf`; `qemu-user-static`; QEMU system emulators
  `qemu-system-i386`, `qemu-system-aarch64`, `qemu-system-arm` present.
- Rust targets installed: `i686-unknown-linux-gnu`,
  `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`
  (rustc 1.100.0); `.cargo/config.toml` pins the three cross-gcc linkers.
- Pinned sources on the VPS (`build/phase1/sources/`): linux-6.18.65,
  glibc-2.44, binutils-2.45, busybox-1.36.1; kernel tree extracted at
  `build/phase1/src/linux-6.18.65` with the x86_64 `.config` (1815 lines).
- x86_64 pipeline proven end-to-end (Phases 1–9): sysroot glibc 2.44 +
  libxcrypt 4.5.2, linker wrapper `x86_64-dracos-gcc`, cargo sysroot build
  into `target-sysroot/release`, rootfs staging, live ISO, QEMU boot.

## 1. Milestones

| M | Deliverable | Gate evidence |
|---|---|---|
| M1 | i686: glibc 2.44 + libxcrypt + kernel 6.18.65-dracos (i386) + workspace cross-built + Core+TUI rootfs boots in `qemu-system-i386`, in-guest tests green | toolchain re-run, sysroot verify, QEMU boot serial + in-guest test counts |
| M2 | aarch64: same, kernel `Image`, `qemu-system-aarch64 -M virt -cpu cortex-a57`, Core+TUI boots | same per-arch evidence |
| M3 | armv7: same, kernel `zImage`, `qemu-system-arm -M virt -cpu cortex-a15`, Core+TUI boots | same per-arch evidence |
| M4 | Pi images: aarch64 (Pi 3/4-class) + armv7 (Pi 2/3-class) disk images — FAT boot partition (`config.txt`, `cmdline.txt`, kernel image, `*.dtb`) + root partition with the Core+TUI rootfs; structure validated in QEMU (`-M raspi3b` where the machine exists) and by host-side partition/file inspection | image layout dump, file listing, QEMU boot attempt log |
| M5 | Gate: per-arch regression (fmt, workspace host suite, sysroot verify per arch, QEMU boot per arch) + break-it + security review + PHASE10-REPORT.md + commit | gate log, report, commit |

## 2. Per-arch recipe (M1–M3, same shape, only the triple changes)

1. **C compiler:** glibc 2.44 requires GCC >= 12.1, so the gcc-11.4 cross
   packages cannot build it. Install the matching gcc-12 cross package
   (`gcc-12-i686-linux-gnu`, `gcc-12-aarch64-linux-gnu`,
   `gcc-12-arm-linux-gnueabihf` — all available in jammy, candidate
   12.3.0-1ubuntu1~22.04.3cross1). One `apt install` per milestone, only
   the arch being brought up.
1b. **Cross binutils 2.45 per arch (M1 finding):** glibc 2.44 configure
   rejects the Ubuntu cross ld 2.38 ("2.38, bad") and SFrame needs
   binutils >= 2.45 — the Phase 1 host binutils 2.45 in
   `~/dracos/toolchain` does not cover cross targets. Build
   `--target=<triple>-linux-gnu` binutils 2.45 into the same prefix
   (`build-binutils-<arch>.sh`) and pass `LD=<triple>-ld` explicitly to
   glibc configure (configure otherwise takes the ld path from
   `gcc -print-prog-name=ld`, i.e. the /usr 2.38); keep
   `~/dracos/toolchain/bin` first in PATH so gcc's collect2 also uses
   the 2.45 ld/as at make time.
1c. **Fresh kernel tree per arch (M1 finding):** the shared Phase 1 tree
   is dirty with x86_64 build state and the kernel refuses `O=` builds
   from a non-clean tree ("please run 'make ARCH=i386 mrproper'") —
   mrproper would destroy the x86_64 .config/objects, so each non-x86_64
   arch extracts its own pristine tree (`build/phase10/src/linux-6.18.65`)
   and builds with `O=build/kernel-<arch>`. (Headers install from the
   shared tree with `O=` works — 1014 headers — because it does not hit
   the outputmakefile cleanliness check the same way.)
1d. **dracbox i386 port (M1 finding):** the crate's `sys.rs` header said
   "other arches are wired in Phase 10" — three x86_64-only assumptions
   broke the i686 verify, all in the seccomp path: (1) `SYS_SECCOMP`
   was hardcoded 317 (x86_64; i386 is 354), so the raw `syscall(2)`
   invoked the wrong call and the filter install died EINVAL — proven
   by strace (every setup step succeeded; the child died right after
   `prctl(PR_SET_NAME)`); (2) the filter's arch check used
   `AUDIT_ARCH_X86_64` and the allowlist was x86_64 syscall numbers —
   the i386 list is generated from the x86_64 one by
   `build/phase10/gen-i386-allowlist.py` against `asm/unistd_32.h`
   (renames where glibc uses the `*64`/`*32`/`mmap2` variant, `ipc`
   multiplexor for `semop`, `accept4` for `accept`; `arch_prctl` and
   `kexec_file_load` dropped as non-existent on i386; `socketcall`
   added alongside the individual socket numbers); (3) `struct rlimit`
   was two u64 — on i386 the kernel reads 8 bytes, so max would be 0
   and any rlimit set would die EINVAL — now `c_ulong` fields; and the
   raw `syscall(2)` FFI is `c_long`, because glibc reads i386 varargs
   as 4-byte longs. The filter stays arch-specific by design: the
   i686 verify smoke now runs the sysroot dracsh (32-bit, via the
   sysroot loader) instead of the host /bin/true, whose 64-bit
   syscalls would die SIGSYS under the i386 filter. `libgcc_s.so.1`
   also belongs in the sysroot (`build-sysroot-i686.sh libgcc`,
   from `/usr/i686-linux-gnu/lib`, libgcc-s1-i386-cross): every Rust
   binary NEEDEDs it and the host loader has no 32-bit fallback dir
   (the x86_64 rootfs takes the same file from the host multiarch
   dir instead).
1e. **i686 rootfs (M1 finding):** the rootfs is built by
   `build-rootfs-i686.sh` from a copy of the Phase 8 staging
   (`rootfs-p8/x86_64`), NOT from scratch: every Rust workspace
   binary is refreshed from the i686 sysroot build (p8 refresh
   rule — only over an existing regular file, never a symlink),
   `/lib64` is removed and `/lib` is built from the i686 sysroot
   (fixed-point NEEDED loop, no host fallback), the kernel modules
   are replaced with the i686 build, and the packed image is
   asserted to contain zero 64-bit ELF files. The four TUI
   binaries keep the p8 Core-state invariant (absent from the
   image, installed from a freshly built signed i686 repo —
   `arch="i686"`, `stable/i686` — the x86_64 test repos are removed
   as uninstallable); the x86_64-only C userland is REMOVED, not
   shipped broken — bash, iproute2 (ip/ss/bridge/tc), dropbear,
   wireguard-tools (wg), openvpn, wpa_supplicant/wpa_cli/
   wpa_passphrase, nft — because no i686 cross-build exists for
   them yet (M1 completeness debt; the only Rust caller is
   dracnet's `firewall_up()`, which degrades gracefully to None
   without `nft`; login shells are /bin/dracsh, so nothing on the
   boot path needs bash). **Busybox applet delta (M1 finding):**
   the i686 defconfig installs 401 applets but the p8 staging
   routes only 376 through busybox — the 25 delta are deliberate
   replacements, not config drift: 22 are drac-coreutils symlinks
   (Phase 3), /bin/sh points at /bin/dracsh, ip/tc are real
   iproute2 binaries. The rootfs script asserts the SUBSET
   (every staging busybox applet exists in the i686 build), never
   equality — an equality assertion failed the first rootfs run
   on exactly this. **SSH-drop lesson (M1 finding):** a foreground
   build over SSH dies with the connection (its `tee` to the dead
   pty kills the script AFTER make finished — the busybox binary
   was built but the install step never ran); long steps go in
   screen, per rule 7, even the short ones.
1f. **aarch64 libdir + dracbox port (M2 finding, recorded before the
    steps run):** glibc's aarch64 libdir (lib/ vs lib64/) is NOT
    assumed anywhere in the M2 scripts — `build-glibc-aarch64.sh`
    reports which dir holds libc.so.6 after install, and every
    downstream script (sysroot, zstd, rootfs) detects it from the
    sysroot and stages libs into `$LIBDIR`. **Loader dir ≠ lib dir on
    aarch64 (rootfs run-1 failure, 2026-11-29):** this glibc 2.44
    installs the loader to `lib/` (PT_INTERP
    `/lib/ld-linux-aarch64.so.1`) but `libc.so.6` to `lib64/`, and the
    loader's default search path is `/lib64` + `/usr/lib64` ONLY —
    proven by `qemu-aarch64-static -strace` on the staged loader: it
    opens `/lib64/libgcc_s.so.1` and `/usr/lib64/...`, never `/lib/...`.
    Rootfs run 1 staged loader + libs together into `/lib` and the
    chroot smoke failed on every dynamic binary (`libc.so.6` /
    `libgcc_s.so.1: cannot open shared object file`) although the
    files were present. Fix (commit for this finding):
    `build-rootfs-aarch64.sh` detects `$LOADERDIR` (where the sysroot
    has the loader) and `$LIBDIR` (where the sysroot has libc.so.6)
    separately and stages loader → `$DST/$LOADERDIR`, libs →
    `$DST/$LIBDIR`. The sysroot verify never caught this: it always
    ran binaries with `--library-path`, bypassing the default search.
    **CROSS_COMPILE is
    load-bearing on every arm64 kernel make line** (proven 2026-11-29:
    `make ARCH=arm64 prepare` without it compiles
    `scripts/mod/empty.o` with the host gcc plus arm64 flags and
    fails — `gcc: error: unrecognized command-line option
    '-mlittle-endian'` — exit=2; the uapi wrappers were already
    generated, so glibc prep survived, but the kernel build would
    fail outright). Every M2 script now passes
    `CROSS_COMPILE=aarch64-linux-gnu- CC=aarch64-linux-gnu-gcc-12`
    on each make invocation (the busybox/sysroot/zstd scripts already
    did; the kernel + glibc-prep scripts were fixed in commit
    for this finding — the plain `aarch64-linux-gnu-gcc` is gcc-11.4,
    so CC pins gcc-12). The sysroot/rootfs smokes
    run through `qemu-aarch64-static` (explicit, not binfmt — the
    host cannot exec aarch64 ELF directly); the rootfs chroot smoke
    is the one place that relies on binfmt `qemu-aarch64` (registered
    on the VPS, asserted in the script). **dracbox aarch64 port DONE
    2026-11-29 (this run, while glibc aarch64 was still building):**
    `SYS_SECCOMP`=277, `AUDIT_ARCH_AARCH64`=0xC00000B7, `CLONE_NR`=220,
    `ALLOWLIST_AARCH64` (240) / `DENYLIST_AARCH64` (44) generated by
    new `build/phase10/gen-aarch64-allowlist.py` from the x86_64 lists
    + `asm-generic/unistd.h` (6.18.65, fetched from the VPS kernel
    tree). Generic-ABI facts the generator encodes: the legacy
    *at-less calls do not exist (open/stat/chmod/link/unlink/mkdir/
    rename → *at; stat/lstat have NO number, glibc uses newfstatat
    79); the `__NR3264_*` numbers ARE the native aarch64 numbers
    (fcntl 25, statfs 43, fstat 80, mmap 222); glibc uses the modern
    variants (dup3, pipe2, ppoll, pselect6, epoll_create1, epoll_pwait,
    eventfd2, signalfd4, inotify_init1, utimensat, getdents64) and
    routes fork/vfork/time/alarm/pause through clone/clock_gettime/
    setitimer/ppoll (all dropped, all already covered); x86-only
    (arch_prctl, set_thread_area, pkey_*, ioperm/iopl) dropped;
    mknod→mknodat 33 in the denylist. Verified: generator exits 0
    with no missing names, allow/deny disjoint, clone out of the
    plain allowlist; every number spot-checked against the header
    (two early "failures" were the checker's own x86_64 numbers —
    chroot is 51 and unshare 97 on aarch64, not 34/272). The port
    also fixed one real bug found by the cross-check: the
    seccomp.rs import of the audit-arch constants was unconditional,
    so it warned `unused import` on every target — the imports are
    now cfg-gated per arch. Local proof: `cargo check` clean on
    x86_64, aarch64 AND i686 (all with --tests); `cargo test -p
    dracbox` 10 passed / 2 ignored (host); fmt clean. The sysroot
    cargo build can now proceed once glibc aarch64 lands — the
    blocker recorded here is cleared. (The live aarch64 filter
    itself is proven only by the VPS e2e in the M2 verify step;
    the local aarch64 check compiles the filter, it cannot run it.)
    **O_DIRECTORY / O_NOFOLLOW are arch-dependent (M2 finding,
    2026-11-29, commit 93b67a1):** on AArch64 (and 32-bit ARM)
    O_DIRECTORY is 040000 and O_NOFOLLOW is 0100000 — NOT the
    asm-generic 00200000 / 00400000 that x86 uses (kernel
    `arch/arm64/include/uapi/asm/fcntl.h`, "Using our own
    definitions for AArch32 (compat) support"; glibc aarch64
    `bits/fcntl.h` agrees). The hand-rolled constants in
    `dracaccount/src/sys.rs` and `dracdisk/src/snapshot.rs` used
    the x86 values, so on aarch64 the kernel read O_DIRECTORY
    (0x10000) as O_DIRECT and `open()` on a directory failed
    EINVAL — this broke the M2 sysroot verify at the drackey
    smoke (`fsync_dir`), and the asm-generic O_NOFOLLOW (0x20000)
    is read as O_LARGEFILE, so the account-DB symlink guard was
    silently a no-op (security-relevant). Proven by strace on
    both sides (guest + host), a raw-`svc` flag matrix, and the
    C cross-compiler printing O_DIRECTORY=0x4000 for aarch64;
    qemu-user's flag table matches the kernel (it is NOT a qemu
    bug — the two wrongs of a C test compiled with the same
    headers passing under qemu-user proved that). Both constants
    are now cfg-gated per arch (aarch64/arm vs the rest) with a
    regression test (`open_flag_values_match_kernel_abi`) that
    trips if anyone "fixes" them back to the x86 values.
    **dracbox cannot run under qemu-user (M2 finding,
    2026-11-29, commit 26e4e83):** qemu-user 6.2.0 returns
    EINVAL for `unshare(CLONE_NEWUSER)` (proven with a C test:
    native x86_64 works, qemu-i386-static and
    qemu-aarch64-static both fail EINVAL), so dracbox's
    supervisor can never start under qemu-aarch64-static. The
    i686 verify only passed that smoke because i686 runs
    NATIVELY on the x86_64 host (no qemu-user in its
    DRACBOX_RUN). The aarch64 sysroot verify therefore SKIPS
    the dracbox smoke with the reason recorded (not a pass, not
    a code failure), and the dracbox proof — true + pid-1 +
    audit, which also proves the aarch64 seccomp filter, since
    a wrong filter kills the child with SIGSYS — moved to the
    QEMU system-mode boot test (`test-p10m2-boot.py`), run
    inside the guest against the real kernel.
1g. **dracbox ARM EABI port + the _time64 finding (M3, 2026-11-29,
    commit 399d91d):** `build/phase10/gen-arm-allowlist.py` mirrors
    `gen-i386-allowlist.py` against `arch/arm/tools/syscall.tbl`
    (6.18.65, committed as `build/phase10/syscall-arm.tbl` — only
    abi `common`/`eabi` count; `oabi` entries are the old ABI and do
    not exist on EABI). ALLOWLIST_ARM (267) / DENYLIST_ARM (43),
    disjoint, clone 120 out of the plain list; SYS_SECCOMP=383,
    AUDIT_ARCH_ARM=0x40000028, CLONE_NR=120, all cfg-gated.
    ARM-specific facts: there is NO socketcall/ipc multiplexor on
    EABI (both are oabi-only), so the individual socket syscalls
    (281+) translate directly and semop (298) is its own syscall
    — no i386-style extra; the legacy *at-less names exist, but
    glibc routes stat/fstat/lstat through the *64 variants, so the
    i386 *64 renames apply (stat→stat64, fcntl→fcntl64,
    getuid→getuid32, ...); `fadvise64` is `arm_fadvise64_64` (270)
    and `sync_file_range` is `arm_sync_file_range` (341); `select`,
    `time`, `alarm` are oabi-only (dropped; glibc routes through
    pselect6/clock_gettime/setitimer); `set_thread_area` /
    `get_thread_area` are reserved numbers, unimplemented — ARM TLS
    uses the private `__ARM_NR_set_tls` (0x0f0005), added as an
    EXTRA (the loader calls it at startup; without it every
    filtered child dies SIGSYS — the ARM analogue of i386's
    `set_thread_area` 252, which the x86_64 list carries
    verbatim). **383 is `seccomp` on ARM, not `statx` as on i386**
    (i386: seccomp 354, statx 383) — the dracbox basics test's ARM
    list deliberately omits 383. **The _time64 finding:** glibc
    2.44 on 32-bit targets calls the _time64 syscalls, not the
    plain ones — PROVEN by strace against the i686 sysroot glibc
    (`clock_getres_time64` and `clock_nanosleep_time64` issued;
    `clock_gettime`/`gettimeofday` go through the vDSO and never
    reach the filter). Both the plain number and its _time64 twin
    are allowed for every affected name (the plain one is what
    Rust std calls directly, the twin is what glibc calls) — the
    same reasoning as i386's socketcall extra. Back-ported to
    `gen-i386-allowlist.py` (same commit): the M1 filter had the
    same latent gap (it allowed `clock_gettime` 265 but glibc
    calls `clock_gettime64` 403; the M1 smoke passed only because
    `dracsh -c` never calls a time64 syscall) — the i386
    allowlist is now +16 numbers (403, 406–414, 417–419, 421–423),
    nothing removed, denylist unchanged. **dracdisk E0308 fix
    (same commit):** the pre-existing 32-bit test failure
    (`BTRFS_IOC_*` `c_ulong` vs `iow()` `u64`) is fixed by
    comparing as `u64::from(...)` — compiles on every arch, and
    also clears the i686 `--tests` check. Local proof: `cargo
    check` clean on x86_64, i686, aarch64 AND armv7 (all
    --tests); `cargo test -p dracbox` 10 passed / 2 ignored
    (host); fmt clean. The live ARM filter is proven only by the
    VPS M3 verify step + the QEMU boot test (the sysroot verify
    skips dracbox under qemu-user, as on aarch64).
1h. **Rootfs ownership defect — M5 security review (2026-12-01):**
    the r6 Pi images shipped with the staging user's uid 1000
    owning /bin, /sbin, /lib, /lib64, /usr and /etc at 2775
    (482 setgid dirs on aarch64, 329 on armv7; 0 setuid files,
    0 setgid files, 0 world-writable files; /tmp 2775+sticky).
    In the guest uid 1000 IS drac, so the unprivileged drac user
    could write /bin, /sbin, /usr/bin, /lib and /etc — replace
    system binaries and, via directory write, replace /etc/shadow
    itself (its 0600 file mode does not protect it when the
    directory is writable). Root cause: the staging trees are
    built as the unprivileged VPS user under a setgid parent
    with umask 002, and `mkfs.ext4 -d` / cpio copy the tree
    verbatim — nothing ever chowned it to root. The defect is
    project-wide: the x86_64 staging (`rootfs/x86_64`) shows the
    same 2775 ubuntu ownership, so the Phase 9 live ISO carries
    it too (recorded as open debt in the Phase 10 report; the
    live-media pipeline needs the same normalize step). Also
    found in the same review: /home/drac owned by uid 1001
    (`opc` on the VPS host — no such user in the image, so drac
    could not write its own $HOME), and two Phase 5 test scripts
    (`bash-corpus-m4c.sh`, `parity-m4b.sh`) riding along in
    /root. Fix: new `build/phase10/normalize-rootfs.sh` — chown
    0:0 (except /home/drac 1000:1000), strip all setuid/setgid,
    dirs 0755 (/tmp + /var/tmp 1777, /root + /root/.ssh +
    /home/drac/.ssh 0700), files 0644/0755 by exec bit,
    /etc/shadow + /etc/gshadow 0600, removes the /root test
    scripts, and VERIFIES (0 setuid/setgid, /bin etc. 0:0:755,
    /etc/shadow 0:0:600) — a violation fails the build. Called
    by all three `build-rootfs-*.sh` just before packing, so the
    fix lands in the initramfs (virt boots) and the Pi images;
    `build-pi-images.sh` asserts 0:0:755 on the packed image
    itself, and `test-p10m4-validate.py` checks the ownership of
    /bin, /sbin, /usr, /etc, /tmp, /root, /home/drac,
    /etc/shadow and /etc/passwd on both images (validate r7 is
    therefore 86 checks, not 68).

2. **Kernel headers:** from the shared tree, `make ARCH=<arch>
   headers_install INSTALL_HDR_PATH=$SYSROOT/usr` (no full kernel build
   needed for headers). The x86_64 tree/config must stay intact: all
   non-x86_64 kernel work uses a separate output dir (`O=build/kernel-<arch>`)
   so the x86_64 `.config` and objects are never disturbed.
3. **glibc 2.44:** `--host=<triple> --build=x86_64-linux-gnu
   --with-headers=$SYSROOT/usr/include --enable-kernel=6.18
   --disable-werror`, `CC=<triple>-gcc-12`, separate build dir
   `build/glibc-<arch>`, `make -j2` in screen, install into
   `sysroot/<arch>`. Layout note: glibc installs the loader to
   `lib/` for i686 (`ld-linux.so.2`) and for this aarch64 2.44 build
   (`ld-linux-aarch64.so.1`), but `libc.so.6` to `lib64/` on aarch64
   (x86_64: loader + libs in `lib64/`) — the loader dir and the lib
   dir are NOT the same on aarch64, and the loader searches
   `/lib64` + `/usr/lib64` by default (see §2.1f). The
   sysroot-build scripts must use the arch's real loader path, not the
   x86_64 one hardcoded in `build/phase3/build-sysroot.sh`.
4. **libxcrypt 4.5.2** into the arch sysroot (same recipe as Phase 3 M4a,
   cross-configured with the arch CC + `--sysroot`).
5. **Rust linker wrapper** `<arch>-dracos-gcc` mirroring
   `build/phase3/x86_64-dracos-gcc` (gcc-12 cross + `--sysroot` + the
   sysroot lib dirs first — the `-L` flags are load-bearing, Phase 3
   note). Cargo: `CARGO_TARGET_<TRIPLE>_LINKER=<wrapper>
   CARGO_TARGET_DIR=$HOME/dracos/target-sysroot cargo build --release
   --workspace --target <rust-target>` (one shared target dir is fine:
   cargo separates by triple).
6. **Rootfs:** stage the arch sysroot + arch Rust binaries + arch kernel
   modules into `rootfs-<arch>` following the `rootfs-p7m6/x86_64`
   layout; initramfs + kernel; boot in QEMU with serial console and run
   the in-guest test set (dracsh/drac-coreutils/dracinit smoke, login).
7. **Cleanup as we go:** glibc build dirs and kernel `O=` object trees
   are deleted after the artefacts (sysroot, bzImage/Image/zImage,
   modules) are staged — the VPS has 13 GB free and each arch's build
   tree costs 2–4 GB. Only this project's own build artefacts may be
   deleted, and only inside `~/dracos`. Consequence (found 2026-12-01,
   r7 rebuild): the rootfs scripts must tolerate the absent build
   tree — `build-rootfs-armv7.sh` already fell back to the staged
   zImage, and `build-rootfs-i686.sh` now does the same for the staged
   bzImage (proven to be the build-tree output: 11,170,304 B, md5
   e35f3f74… recorded in `rootfs-p10m1-i686.log` at the M1 build).

## 3. Arch-specific notes

- **i686 (M1):** kernel `ARCH=i386`, `defconfig` + the Phase 1 tweaks
  (VIRTIO_*, SERIAL_8250_CONSOLE, DEVTMPFS_MOUNT, BLK_DEV_INITRD,
  RD_GZIP, TMPFS, IKCONFIG); `bzImage`. QEMU `-machine pc -m 256`.
  Rust `i686-unknown-linux-gnu` is tier 2; `AtomicU64` is available
  (cmpxchg8b on Pentium Pro+), but watch for 32-bit-only failures in
  `dracnet`/`dracdisk` (pointer-width and `usize` assumptions) — the
  cross-build will surface them; fix in code, never by stubbing.
  32-bit loader is `ld-linux.so.2` in `sysroot/i686/lib`.
- **aarch64 (M2):** kernel `ARCH=arm64`, `defconfig` + virtio/serial
  tweaks; `Image` (not bzImage). QEMU `-M virt -cpu cortex-a57 -m 512`.
  glibc `--host=aarch64-linux-gnu`; loader `ld-linux-aarch64.so.1`.
  The x86_64 GRUB/UEFI live-media path does not transfer: aarch64 live
  media (if wanted later) is a separate design — M2 proves boot, not ISO.
- **armv7 (M3):** kernel `ARCH=arm`, `defconfig` + virtio tweaks;
  `zImage`. QEMU `-M virt -cpu cortex-a15 -m 512`. glibc
  `--host=arm-linux-gnueabihf`; loader `ld-linux-armhf.so.3`. Rust
  target `armv7-unknown-linux-gnueabihf` (hard-float, matches the
  gnueabihf toolchain).
- **Pi images (M4):** the image is a partitioned disk image, not an ISO:
  FAT32 boot partition + ext4 root. `config.txt` (arm_64bit, kernel
  name, dtoverlays), `cmdline.txt` (root=PARTUUID, console=serial0),
  kernel image (`kernel8.img` aarch64 / `kernel7.img` armv7), matching
  `.dtb`. **Firmware blobs (`bootcode.bin`/`start*.elf`, Pi 4) are
  proprietary Broadcom files dracOS cannot build from source** — the
  image carries a documented fetch step (raspberrypi/firmware) and the
  validation proves structure + boot under QEMU's `raspi3b` machine
  where available; a real-Pi boot stays an owner checklist item
  (plan §12.4). QEMU 6.2 on the VPS has `-M raspi3b` (aarch64/arm);
  there is no `raspi4b` machine in QEMU 6.2, so Pi 4 boot is
  structure-validated only.

## 4. Risks / debt carried in

- Disk: 13 GB free; 3 arches × (glibc build ~1 GB + kernel O= ~2.5 GB +
  sysroot ~0.2 GB + rootfs ~0.15 GB + ISO/image ~0.3 GB). Clean build
  dirs per arch as §2.7 says; if free space drops under 5 GB, stop and
  report (old run ISOs 18–23 on the VPS, ~1.6 GB, are this project's
  artefacts and may be removed — they are preserved locally — but only
  by an explicit decision, recorded in STATUS.md).
- RAM: 956 MB; kernel `-j2`, cargo `-j2`, QEMU guests ≤512 MB; never
  run a kernel build and a cargo build at the same time.
- glibc 2.44 has 5 CVEs (Phase 4 debt, none exploitable as shipped;
  upgrade to 2.45 is maintenance debt) — the same glibc ships on all
  arches, so the debt does not multiply.
- The TUI (`dractui`) and `dracsh` regex engine are arch-neutral Rust,
  but the in-guest tests must actually run on each arch — a host-side
  `qemu-user-static` smoke run is not a boot proof.
- `dracinstall`/live ISO per arch is OUT of scope for Phase 10: the
  plan asks for Core+TUI boot in QEMU + Pi image structure. Installer
  media for non-x86_64 arches is Phase 14/20 work (or a Phase 10
  stretch goal only if M1–M4 land early).

## 5. Test plan per arch (M1–M3)

- Toolchain: C + Rust hello-worlds compile and run (qemu-user-static
  where needed), correct output — extend `build/phase1/toolchain-test.sh`
  or write a per-arch equivalent.
- Sysroot verify: `readelf` linkage (all binaries NEEDED on sysroot
  libc only), max GLIBC version ≤ 2.44, loader smoke run of dracsh
  under the arch loader via qemu-user-static.
- QEMU boot: kernel banner, dracinit PID 1, multi-user target, login
  as drac (uid 1000), dracsh smoke, TUI binaries present and runnable
  (`dracfm-tui --help` or equivalent non-interactive probe).
- Break-it (per phase gate): corrupt initramfs, missing rootfs file,
  QEMU kill mid-boot + reboot, wrong-arch binary exec (must fail
  cleanly, not crash the guest).

## 6. Order of work

M1 i686 first (closest to x86_64: same PC machine, same GRUB/BIOS
story, smallest delta). Then M2 aarch64, M3 armv7, M4 Pi images, M5 gate.
One arch's build finishes (artefacts staged, build dirs cleaned) before
the next arch's build starts — never two kernel builds at once on this VPS.
