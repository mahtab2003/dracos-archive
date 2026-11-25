# Phase 4 — Storage Complete Report

Date: 2026-11-25 · Kernel 6.18.65-dracos · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §5 Areas E/F, §10 Phase 4, §11 (testing & break-it).

Phase 4 gives dracOS a complete storage stack: a rebuilt kernel with
btrfs/xfs/ntfs3/dm-crypt/zram, the filesystem and encryption tools
built from source, and `dracdisk` — a single Rust tool that wraps them
behind guarded subcommands (`list/info/mounts/filesystems`,
`mkfs/mount/umount/fsck/resize`, `luksFormat/luksOpen/luksClose/
luksDump`, `snapshot create/list/delete/rollback`, `quota on/off/set/
report`, `zram`). Every milestone was verified in QEMU on the new
kernel; the M7 gate ran four times and passed clean on run 4.
Design: `docs/PHASE4-DESIGN.md`.

## 1. M1 — kernel rebuild with storage support — DONE 2026-11-25

`build/phase1/build-kernel-storage.sh` rebuilt 6.18.65 with nine new
options verified `=y` in the built `.config`: `BTRFS_FS`, `XFS_FS`,
`NTFS3_FS`, `DM_CRYPT`, `DM_THIN_PROVISIONING`, `DM_SNAPSHOT`, `ZRAM`,
`BLK_DEV_NVME`, `CRYPTO_XTS`. `make` exit 0, 03:27–06:07 UTC (160 min;
the objtool link phase alone ran ~36 min under swap pressure — the box
sat at 1,777 MB swap used, ~215 MB available RAM). New bzImage
**15,991,808 bytes** staged at `images/x86_64/bzImage-6.18.65-dracos`
(Phase 1's was 13,702,144 — the growth is the new storage code), old
kept as `bzImage-6.18.65-dracos-p3`; `modules_install` ran (9 .ko, same
count as Phase 1); log tail `Kernel: arch/x86/boot/bzImage is ready
(#2)`, **0 errors** in `kernel-p4-x86_64.log.make`.

Regression boot-test on the new kernel (`test-m4c-boot.py --scenario
main` vs the M4c image): **21/21 PASS** — dracinit banner, multi-user
target, 3 services, getty prompts, bash 5.3, /dev/fd symlinks, clean
poweroff (QEMU exit 0). Log
`build/phase4/logs/m1-regression/m4c-main-20261125-060829.serial.log`.

## 2. M2 — `dracdisk` core — DONE 2026-11-25

`crates/dracdisk` (lib + binary, no external crates; ioctls and
`quotactl` via own FFI): GPT/MBR parsing, `list`/`info`/`mounts`/
`filesystems`, plus the `detect_fstype` helper. Verification
`build/phase4/verify-dracdisk-vps.sh`: **33/33 ALL PASS** on the VPS —
`cargo build --release -p dracdisk` exit 0, `cargo test --release -p
dracdisk` **10/10 lib tests**, `cargo fmt --check` clean. Cross-check
on Python-built images (no shared code): dracdisk, fdisk and sgdisk
agree on all GPT boundaries (rootfs 34–1023, home 1024–2014), disk
GUID, type GUIDs, MBR boundaries (2048–22527, 22528–30719) and the p1
bootable flag. Live read-only smoke: `list` shows sda, `info sda`,
`mounts` shows `/`, `filesystems` shows ext4. Log
`build/phase4/dracdisk-vps-verify.log`.

Harness fixes this run (committed): the script assumed `cargo` on PATH
(non-login ssh has none — `PATH` export added); the `fdisk: rootfs
34-1023` check grepped for the partition *name* in fdisk output, but
this util-linux fdisk prints GPT *type* names only ("Linux
filesystem", "Linux home"), never partition names, so "home" had passed
spuriously via "Linux home" — fdisk checks are now sector-only and
names are sgdisk's job. Note: fdisk warns "backup GPT table is
corrupt" on the crafted image — expected, the builder writes the
primary table only, by design.

## 3. M3 — format/mount/fsck/resize tools — DONE 2026-11-25

### M3a — fetch — DONE

`build/phase4/build-storage-tools.sh fetch`, exit 0. All 7 tarballs
verified (two-mirror byte-identical SHA256): zlib **1.4** `02dd1597…`
(also matches the hash published on zlib.net), zstd **1.5.7**
`eb33e51f…`, util-linux **2.42.4** `fbd62a10…`, e2fsprogs **1.47.4**
`2cec05f3…` (also matches Debian's `e2fsprogs_1.47.4-1.dsc` recorded
orig hash), btrfs-progs **7.3** `d37b6340…`, dosfstools **4.2**
`64926eeb…`, xfsprogs **7.3.0** `310c11e9…`.

Corrections found by verification, not assumed: (1) zlib pin was stale
— 1.3.1 is superseded by **1.4** (2026-11-04), which fixes
CVE-2026-85091 (gzwrite buffer overflow) + inflate/deflate memory
errors + CVE-2026-4738; the old 1.3.1 URL 404s because 1.3.1 moved to
/fossils/. (2) util-linux and btrfs-progs host NO dist tarball on
GitHub releases (both 404) — their second mirrors are the
www.kernel.org hostname of the same file. (3) e2fsprogs: kernel.org's
tytso copy hashes `da274408…`, DIFFERENT from SourceForge's
`2cec05f3…` — the SourceForge file is the genuine upstream tarball
(Debian's .dsc records the orig as 10,106,395 bytes / `2cec05f3…`), so
the second mirror is the Debian orig tarball and the hash is pinned +
checked. (4) btrfs-progs: same pattern — Debian's orig (`1cc0bd66…`,
4,831,540 bytes) differs from kernel.org's (`d37b6340…`, 5,011,188
bytes); extracting both and diffing shows Debian's is the same sources
minus generated files (configure, config.guess/sub, install-sh,
config.h.in) and pre-built man pages — the kernel.org tarball is the
complete upstream release and is the build input, hash pinned. Host
gaps confirmed before building: autoconf/automake/libtool/msgfmt/
texinfo MISSING on the VPS — release tarballs ship pre-generated
`configure`, so no regeneration is needed; all builds pass
`--disable-nls`.

### M3 build chain — 13 failed runs, RESUME13 passed

Build started 2026-11-25 06:34 UTC in screen `dracos-storage-m3`
(chained per-package steps + verify, log `build/phase4/m3-all.log`;
zlib → zstd → util-linux → e2fsprogs → btrfs-progs → dosfstools →
xfsprogs → verify). Every failure was diagnosed from the log and fixed
in the script, never worked around; the full fault list:

1. **zstd LIBDIR bug** (06:40 UTC): zstd is NOT autotools — its
   `lib/Makefile` defaults `LIBDIR` to `$(PREFIX)/lib`, so `make
   install PREFIX=/usr DESTDIR=$SYSROOT` put libzstd in
   `$SYSROOT/usr/lib/` while the step asserts
   `$SYSROOT/usr/lib64/libzstd.so.1`. Fix: pass `LIBDIR=/usr/lib64`
   to both `make lib` and `make -C lib install` (the Makefile
   generates libzstd.pc from LIBDIR, so the .pc records lib64 too).
2. **util-linux install chown** (07:04 UTC): the install hook chowns
   `mount`/`umount` to root:root and chmods 4755 — a non-root DESTDIR
   install cannot chown. Fix: `make install` under passwordless
   `sudo -n`, falling back to a plain install; staging is chowned back
   to ubuntu afterwards, mount/umount re-chowned root:root.
3. **Three independent faults in one log** (07:26 UTC): (a) the
   configure flags were wrong from the start — `configure: WARNING:
   unrecognized options: --enable-umount, --enable-findmnt,
   --enable-mkswap, --enable-fdisk, --enable-sfdisk,
   --enable-blockdev` (verified against `./configure --help` +
   `configure.ac` + `m4/ul.m4`): in 2.42.4 the group toggle is
   `--enable-fdisks` (fdisk+sfdisk+cfdisk), umount rides with
   `--enable-mount`, and findmnt/mkswap/blockdev have NO `--enable-*`
   toggle at all — so fdisk, sfdisk, findmnt, mkswap and blockdev were
   never built in any run; (b) the header copy used the wrong path
   (`usr/include/libfdisk.h`; the real file is
   `usr/include/libfdisk/libfdisk.h`, a directory); (c) the sudo
   util-linux install left the whole staging tree root-owned, so the
   e2fsprogs and dosfstools installs failed writing man pages
   ("Permission denied"). Fix: `--enable-fdisks`, correct header path,
   chown-back after sudo install; a second util-linux tree configured
   WITHOUT `--disable-all-programs` (+
   `--disable-makeinstall-chown/--disable-makeinstall-setuid` so its
   install runs non-root) builds findmnt/mkswap/blockdev and
   cherry-picks the three binaries + man pages into staging. Host
   change: gettext installed via apt (`msgfmt 0.21`) — xfsprogs
   configure fatals without msgfmt even with `--disable-nls`, so the
   M3a design note claiming `--disable-nls` removes the need was wrong
   for xfsprogs.
4. **`local ver` + `dir` on one line** (08:00 UTC): `local
   ver="$UTILLINUX_VER" dir="util-linux-${ver}-extra"` — bash expands
   all RHS values before `local` runs, so `${ver}` refers to the
   pre-existing (unbound) `ver` and `set -u` kills the script. The
   function was NEW, so no earlier run ever executed it. Fix: split
   the declarations; script-wide audit found no other same-line
   `local` gotcha. New resume runner `build/phase4/run-resume.sh`
   (runs named steps in order, continues past individual failures,
   prints a staged-tools inventory).
5. **btrfs-progs: "No package 'ext2fs' found"** (08:51 UTC):
   step_e2fsprogs copied libext2fs.* to the sysroot but left ext2fs.pc
   (e2p/com_err/ss .pc too) in staging, while PKG_CONFIG_PATH covers
   only the sysroot. Fix: copy the 4 .pc files to the sysroot;
   step_btrfsprogs pre-checks ext2fs.pc with the real cause. State
   repaired directly: the 4 .pc files (genuine e2fsprogs build outputs
   already staged) copied to
   `sysroot/x86_64/usr/lib64/pkgconfig/` — no e2fsprogs rebuild needed.
6. **xfsprogs: "could not find a valid ini.h header"** (08:51 UTC):
   xfsprogs 7.3.0 needs libinih and has NO --disable option (verified
   via `./configure --help`); host libinih-dev cannot help because the
   wrapper compiles under --sysroot (host /usr/include invisible).
   Fix: NEW step_libinih builds inih r62 (pinned SHA256 `9c15fa75…`,
   codeload tarball diffed byte-identical against git tag r62 commit
   `26254ee9`; no Debian/Ubuntu orig tarball exists) into the sysroot
   as ini.h + static libinih.a, with a compile+link+RUN test of
   ini_parse (prints "inih test: 42").
7. **btrfs-progs: "cannot find lzo2 library"** (08:55 UTC):
   --disable-lzo exists but would drop LZO compression support, so NEW
   step_liblzo builds lzo 2.10 (pinned SHA256 `c0f89294…`, oberhumer +
   Debian orig byte-identical) into the sysroot, with a
   compress/decompress round-trip test.
8. **xfsprogs: "could not find a valid urcu header"** (08:55 UTC): no
   disable option. NEW step_liburcu builds userspace-rcu 0.15.7
   (newest tag; pinned SHA256 `2556b83a…`, lttng tarball cross-checked
   against git tag v0.15.7: zero content diffs, only the expected
   dist-vs-git file split) into the sysroot, with a compile+link+run
   test.
9. **liblzo assert** (09:02 UTC): lzo's configure.ac carries
   AC_DISABLE_SHARED, so the build installs liblzo2.a only and the
   assert demanded liblzo2.so.2. Static-only is fine (btrfs-progs'
   -llzo2 link test is satisfied by the .a). Fix: assert accepts
   either form.
10. **liburcu make** (09:02 UTC): liburcu.so built fine, but the
    top-level make also builds liburcu's C++ test programs, linked by
    HOST g++ against host glibc 2.35, while liburcu.so references
    `__isoc23_strtol@GLIBC_2.38` (glibc 2.44 header redirect) → host ld
    undefined references. Fix: build + install the library only
    (`make -C src` / `src install` / `include install`); bundled tests
    not shipped, the step's own functional test verifies the library.
11. **btrfs-progs Python bindings** (09:08 UTC): the C tools linked
    fine, then the Python bindings build half-leaks host headers —
    python3-config adds `-I/usr/include/python3.10`, but under
    --sysroot the multiarch pyconfig.h include resolves under the
    sysroot, where it does not exist. Fix: `--disable-python` (no
    Python in the guest image).
12. **xfsprogs C++ flag** (09:11 UTC): `x86_64-linux-gnu-g++: error:
    unrecognized command-line option '-ftrivial-auto-var-init=zero'`.
    xfsprogs' `m4/package_sanitizer.m4` tests the TARGET C compiler
    (gcc-12 wrapper) for the flag, accepts it, and puts it in
    `SANITIZER_CFLAGS` (no --disable option) — but libxfs compiles its
    one C++ file, `ioctl_cxx_dummy.cpp`, with CXX, which defaults to
    host g++ (Ubuntu 22.04 gcc 11.4). Fix: `CXX="g++-12"` in
    step_xfsprogs.
13. **xfsprogs C++ headers** (09:24 UTC): `../include/xfs/linux.h:
    13:10: fatal error: uuid/uuid.h: No such file or directory`. Host
    g++-12 fixed the flag but cannot see sysroot headers — uuid/uuid.h
    lives in the sysroot (util-linux installed it), not on the host.
    Fix: NEW wrapper `build/phase3/x86_64-dracos-g++` (g++-12
    --sysroot + -L, C++ counterpart of the gcc wrapper) and
    `CXX="$WRAPXX"` in step_xfsprogs.
14. **verify: host libtinfo leak** (09:36 UTC): `sbin/fdisk resolves
    libtinfo.so.6 => /lib/x86_64-linux-gnu/libtinfo.so.6`. The sysroot
    has NO libtinfo at all — Phase 3's ncurses build installed
    libncursesw only (no --with-termlib) — and util-linux configure's
    tinfo check silently resolved `-ltinfo` to the host lib (same
    silent-host-linkage class as the Phase 3 bash leak). Scope check:
    exactly 3 staged tools need it (fdisk, sfdisk, lsblk); no other
    host-only lib anywhere in staging. fdisk/sfdisk reference
    `cur_term`/`del_curterm@NCURSES6_TINFO_5.0.19991023` — the
    interactive prompt genuinely uses terminfo, so disabling it is not
    an option (completeness rule). Fix: NEW `step_libtinfo` rebuilds
    ncurses 6.6 with Phase 3's exact flags + `--with-termlib` and
    installs ONLY the termlib files (libtinfo.so.6/.so/.a) into the
    sysroot — NOT a full `make install`, which would replace
    libncursesw (bash's library, gated in Phase 3) with the
    termlib-split variant; no shipped binary links both libraries.
    Includes a setupterm/del_curterm compile+link+RUN test under the
    sysroot loader. Pre-check added to step_utillinux (fail early if
    libtinfo.so.6 is absent).
15. **libtinfo wide/narrow SONAME** (09:52 UTC): the ncurses build
    used Phase 3's `--enable-widec`, and the wide build names the
    termlib `libtinfow` (SONAME `libtinfow.so.6`) — a file rename
    cannot fix that, since `-ltinfo` records the SONAME. Fix: build
    the termlib from a separate NARROW configure (`--disable-widec` +
    `--with-termlib`), whose SONAME is `libtinfo.so.6`.
16. **libtinfo test program** (10:10 UTC): the library was FINE
    (`libtinfo.so.6` installed, SONAME check passed, util-linux
    configure found `tinfo... yes`) — the step's OWN functional test
    included only `<stdio.h>` + `<term.h>` and used `OK`, which ncurses
    defines in `<curses.h>`, not term.h — compile error `'OK'
    undeclared`. Fix: add `#include <curses.h>` to the test program.
17. **libtinfo run test** (~10:36 UTC): the binary links the sysroot
    libtinfo but setupterm("xterm") returned 2. Root cause (verified
    by direct reproduction): the host's plain `xterm` terminfo entry
    lives in /lib/terminfo/x/xterm, NOT /usr/share/terminfo (which
    holds only xterm+* variants) — and the cross-built libtinfo's
    compiled-in default search path is ONLY /usr/share/terminfo (+
    $HOME/.terminfo, verified via strings), so both TERMINFO=
    /usr/share/terminfo AND TERMINFO-unset fail. With
    TERMINFO=/lib/terminfo the same binary prints "libtinfo test: OK",
    exit 0. Fix: the step now discovers the host dir holding an xterm
    entry (/lib/terminfo first) instead of assuming one. Design
    consequence (not a defect): the guest image must ship its terminfo
    db under /usr/share/terminfo (or set TERMINFO/TERMINFO_DIRS).

**RESUME13 2026-11-25 10:38 UTC — PASS, M3-RESUME13-EXIT=0:**
"libtinfo test: using host terminfo dir /lib/terminfo", "libtinfo test:
OK", LIBTINFO DONE, verify "STORAGE VERIFY DONE" with **60 OK lines
and 0 FAIL/MISSING/error lines. M3 DONE**: e2fsprogs 1.47.4, util-linux
2.42.4, btrfs-progs 7.3 (+LZO +ZSTD), dosfstools, xfsprogs 7.3.0 +
liblzo/liburcu/libinih/libtinfo in the sysroot, all staged tools
sysroot-only, max GLIBC 2.38.

### M3b — QEMU integration — DONE 2026-11-25

Scripts `build/phase4/`: `build-rootfs-m3b.sh` (M4c image + 49 curated
storage tools + sysroot-linked dracdisk 572,672 B, 16 binaries
chroot-verified, image `initramfs-m3b-6.18.65-dracos.cpio.gz` 47 MB /
636 entries) + `test-m3b-boot.py` (DriveGuest with a virtio-blk drive;
scenarios `storage` + `resize`). **Results: storage 30/30 PASS**
(ext4 mkfs+mount+write+read+df+umount+e2fsck clean; btrfs mkfs+mount+
write+read+show+umount; vfat mkfs+mount+write+read+umount+fsck.fat
clean; dracdisk list/info on the drive; blkid TYPE=vfat; clean
poweroff, QEMU exit 0) **and resize 29/29 PASS across two boots**
(boot1 13/13: mkfs.ext4+mount+sentinel+umount+e2fsck; boot2 16/16:
blockdev sees grown 256 MiB, e2fsck -fy, resize2fs grows to 262144
blocks, sentinel intact, e2fsck clean, poweroff). Logs
`build/phase4/m3b-storage-rerun3.log`, `m3b-resize-rerun2.log`.

Four real findings, all diagnosed + fixed this run: (1) the guest's
only virtio-blk disk is **vda**, not vdb (rootfs is initramfs — no
other disk), so the first run's every /dev/vdb access failed; (2)
**`cp -a` follows destination symlinks and destroyed busybox** —
copying staging bin/mount over the /bin/mount→busybox symlink overwrote
the busybox file itself (md5 proved the file ended up holding the
swapon binary); fix: `cp -a --remove-destination` + a busybox-size
guard in the build script (busybox restored, md5-identical to M4c's);
(3) **dracsh drops input sent in the window between an expect() match
and the next prompt** — the first run sent `blkid /dev/vda` right after
an expect returned and only `blkid /` reached the line editor
(`dev/vda\n` lost; the later `kill -TERM 1` completed the line as
`blkid /kill -TERM 1`, so poweroff never happened); fix: driver
`wait_prompt()` (waits for the `dracos# ` tail) before every send —
same class as the M4b pasted-lines bug, recorded as Phase 3 debt
(dracsh cooked↔raw transition race, needs a real dracsh fix later);
(4) **resize2fs refuses until a forced fsck has run** ("Please run
'e2fsck -f' first" — fs Mount count 2 since last check; e2fsck -f
resets it to 0) and **plain `e2fsck -f` refuses when stdin is not a
terminal** ("need terminal for interactive repairs" — verified: the fs
itself is clean, 5 passes exit 0 under `-fy` and under a pty); fix:
test uses `e2fsck -fy` before resize2fs. Also corrected: mkfs.ext4
chose **1 KiB blocks** for the 128 MiB fs, so the grown 256 MiB fs is
**262144 blocks**, not 65536 (my test wrongly assumed 4 KiB). Minor:
`/mnt` was created 2775 (setgid parent + umask 002; util-linux mount
warns "insecure permissions") — mount still works, warning only; fix
in the script is `chmod 755` + `chmod g-s` (GNU coreutils 8.32 `chmod
755` on a directory preserves setgid — verified: 2775 → 2755, only
`g-s` clears it).

### M3c — dracdisk wrappers — DONE 2026-11-25

New `crates/dracdisk/src/ops.rs` + CLI wiring: `mkfs/mount/umount/
fsck/resize` with safety guards (refuse mounted fs / non-/dev targets
/ unknown type / fsck with no signature). Host tests: lib 12/12 +
integration 18/18 pass locally (stub tools under /tmp, guard negatives
assert the stub is never called); whole workspace release tests pass
except the known pre-existing local-only
`chmod_octal_symbolic_reference` (root bypass); `cargo fmt --check`
clean.

**QEMU — wrappers 34/34 PASS + wrappers-resize boot1 gate PASS + boot2
16/16 PASS, first run, no failures.** VPS sysroot build exit 0
(dracdisk 679,496 B); VPS tests lib 12/12 + M2 integration 10/10 + ops
18/18, fmt clean; M3c image 48 MB / 636 entries, all 16 binaries
resolve under the sysroot loader, chroot smoke passed. Wrappers
scenario: 4 guard negatives (no --force, outside /dev, unknown type,
fsck with no signature) + ext4/btrfs/vfat mkfs→mount→write→umount→
fsck via dracdisk + guard negatives on mounted fs (mkfs/mount/umount)
+ blkid type detection for fsck. Resize: boot1 mkfs+mount+sentinel+
umount+fsck via dracdisk; boot2 `dracdisk fsck --repair` (e2fsck -fy
precondition, as in M3b) then `dracdisk resize` grows 128→256 MiB
(262144 blocks), sentinel intact, fsck clean, QEMU exit 0 both boots.
Logs `build/phase4/logs/m3c-wrappers-20261125-114420.serial.log`,
`m3c-wresize-boot{1,2}-20261125-114553.serial.log`.

Follow-up debt (closed in M7): btrfs/xfs online resize was stub-tested
only (argv + mountpoint resolution) — no QEMU grow test yet; added in
the M7 gate.

## 4. M4 — LUKS2 encryption — DONE 2026-11-25

### M4a — fetch — DONE

Script `build/phase4/fetch-cryptsetup.sh` (same two-mirror model as
M3, log `m4-fetch.log`): **all 7 tarballs verified** — cryptsetup
**2.8.9** (2026-11-23 security release, "all users must upgrade";
2.8.7+ drops the AF_ALG dependency, CVE-2026-31431) SHA256 `8667085a…`
(cdn.kernel.org + www.kernel.org, byte-identical); LVM2 **2.03.44**
SHA256 `42f82992…` (sourceware + mirrors.kernel.org) + **MD5 OK vs
BLFS** `4b27f144…`; libgcrypt **1.12.4** SHA256 `d77f68f4…` (gnupg.org +
MacPorts mirror) + **SHA256 OK vs ptxdist pin** + **SHA-1 OK vs release
announce** `2907251e…`; libgpg-error **1.61** (2026-05-07, current on
gnupg.org) SHA256 `7a85413f…` (gnupg.org + MacPorts); popt **1.19**
SHA256 `c25a4838…` (ftp.rpm.org + MacPorts); json-c **0.19** SHA256
`37ad0249…` (GitHub release asset, size 462,232 bytes confirmed via the
API) + tag `json-c-0.19-20260627` resolves to pinned commit
`25602128…`; argon2 **20190702** SHA256 `daf972a8…` + tag resolves to
pinned commit `62358ba2…`.

Pin corrections found by verification, not assumed: libgcrypt is
**1.12.4, not 1.12.3** — 1.12.3 shipped a compiler-dependent build
failure, fixed by the 1.12.4 release ten days later (2026-09-11);
popt's canonical path is `ftp.rpm.org/popt/releases/popt-1.x/` (the
`popt-1.19/` path 404s) and ftp.rpm.org's HTTPS certificate does not
match the hostname, so the primary popt fetch is plain HTTP with
integrity resting on the byte-identical MacPorts-mirror check.

**Security flag for the M4b build (recorded, not yet fixed): upstream
popt 1.19 is vulnerable to CVE-2026-18739** (off-by-one in
`poptStuffArgs`, local code execution via deep alias nesting) — no 1.20
release yet; the build step MUST apply upstream commit
`14c42b415ba0c11640f7d4ee80920452d0287058` (one line in `src/popt.c`).

Run quirk: the first fetch run died on an SSH drop mid-json-c-download
(the known long-lived-SSH quirk); the download itself had completed —
the curl progress meter piped through `tee` was stale, showing 0 bytes
while the file grew — and the re-run (screen session,
`dracos-m4a-fetch`) completed cleanly; curl calls now carry
`--max-time 600`.

### M4b — build chain — DONE

Scripts `build/phase4/`: `build-cryptsetup.sh` (steps libgpgerror/
libgcrypt/popt/jsonc/argon2/lvm2/cryptsetup/verify + fetch; pins
re-verified) + `patches/popt-cve-2026-18739.patch` (upstream commit
14c42b41, verified via GitHub API) + `run-resume-m4.sh` (M4B/RESUME2–5,
log `m4-all.log`). Five chained runs: M4B (12:22) libgpgerror FAIL /
libgcrypt FAIL / popt DONE / jsonc FAIL / argon2 FAIL / lvm2 FAIL;
RESUME2 (12:29) libgpgerror DONE / libgcrypt FAIL / jsonc DONE / argon2
FAIL / lvm2 FAIL; RESUME3 (12:36) libgcrypt DONE / argon2 DONE / lvm2
DONE / cryptsetup FAIL; RESUME4 (12:49) cryptsetup FAIL; RESUME5
(12:53) cryptsetup DONE + verify EXIT=0.

**Ten faults, all diagnosed + fixed this run:** (1) libgpg-error 1.61
no longer installs gpg-error-config (noinst_SCRIPT; gpgrt-config is
the replacement — assert + version check now use `gpgrt-config
--modversion`, 1.61 verified); (2) libgcrypt configure's
AM_PATH_GPG_ERROR searches gpgrt-config in libgcrypt's OWN --prefix
(/usr), not --with-libgpg-error-prefix — GPGRT_CONFIG passed
explicitly (AC_PATH_PROG honors a pre-set var; sysroot bin NOT added
to PATH); (3) json-c test use-after-free (value read after
json_object_put) — capture before put; (4) argon2id_hash_encoded
missing hashlen argument; (5) argon2 install does a bare `ln -s` (no
-f) — step removes its own installed files before reinstall; (6) LVM2
libdm installs the versioned lib to $(libdir), not $(usrlibdir) —
`--libdir=/usr/lib64` added; misplaced
`$SYSROOT/usr/lib/libdevmapper.so.1.02` removed (dracOS artefact); (7)
libdevmapper test called dm_task_create, which opens
/dev/mapper/control (root-only on the VPS host) — test now calls only
dm_get_library_version (1.02.218); (8) cryptsetup 2.8.9 has NO
standalone cryptsetup-reencrypt binary (reencrypt is a subcommand;
sbin_PROGRAMS = cryptsetup/veritysetup/integritysetup) — assert
removed, verify checks the subcommand; (9) public header is
libcryptsetup.h, not cryptsetup.h; (10) `cryptsetup reencrypt --help |
head -3` dies on SIGPIPE (help ~200 lines) — redirect to file + grep
instead.

**Functional tests per step:** libgpg-error (gpg_strerror run),
libgcrypt (SHA-256("abc") = ba7816bf…), popt (upstream tstuff
reproducer returns -13 = CVE-2026-18739 fix verified), json-c (parse
{"a": 42}), argon2 (upstream KAT testcase + hash/verify round-trip),
libdevmapper (version 1.02.218), cryptsetup (--version + isLuks
negative). **Verify:** 3 tools staged (cryptsetup/veritysetup/
integritysetup 2.8.9, flags BLKID KEYRING KERNEL_CAPI HW_OPAL), 7 libs
in sysroot (libgcrypt.so.20, libgpg-error.so.0, libpopt.so.0,
libjson-c.so.5, libargon2.so.1, libdevmapper.so.1.02,
libcryptsetup.so.12), max GLIBC 2.38, sysroot-only linkage, reencrypt
subcommand present, isLuks rejects garbage. **Host change:** cmake
3.22.1 installed via apt (json-c 0.19 is CMake-only, no configure
script).

### M4 subcommands + QEMU — DONE

`crates/dracdisk/src/luks.rs` (+ `json.rs`, `sha256.rs`) + CLI wiring
in `main.rs`. `luksDump` parses the LUKS2 primary header in Rust per
the On-Disk Format Specification v1.1.1 §2.1–2.2 (verified against the
spec text this run, not from memory); checksum verified for `sha256`,
mismatch is an error. `luksFormat`/`luksOpen`/`luksClose` delegate to
cryptsetup 2.8.9 (`--type luks2`, `--batch-mode` on format, `isLuks`
self-check after format); passphrase only via `--key-file` (refused
unless 0600) or stdin, never argv; mapper names validated; open
refuses an existing `/dev/mapper/<name>`; close refuses a mounted
mapper; argon2id memory/parallel/iter-time exposed (default 1 GiB does
not fit the 512 MB guest). Host tests: lib 26/26 + integration 14/14
(stub cryptsetup argv, guard negatives assert the stub never runs);
independent cross-check — a Python-built header (hashlib SHA-256,
hand-written layout) parses + verifies, one flipped JSON byte rejected
with a checksum mismatch. Whole workspace release tests pass locally
except the known pre-existing local-only
`chmod_octal_symbolic_reference` (root bypass). One host-test flake
seen once (ETXTBSY on the stub cryptsetup in the first parallel run; 3
clean reruns after, 42/42).

**VPS sysroot build exit 0** (dracdisk 765,528 B), **VPS tests lib 26/26
+ disk 10/10 + luks 14/14 + ops 18/18, fmt clean** (log
`build/phase3/m4-dracdisk-test.log`). **Rootfs-m4 built**
(`build-rootfs-m4.sh`): M4c base + M3 tools + cryptsetup tools +
sysroot dracdisk; image `initramfs-m4-6.18.65-dracos.cpio.gz` 40 MB /
645 entries; chroot smoke: cryptsetup 2.8.9 runs, all 19 binaries
resolve. Fixes: the lib scan must run to a FIXED POINT (cryptsetup
needs only libcryptsetup+libpopt directly; libcryptsetup needs
libdevmapper/libgcrypt/libgpg-error/libjson-c — the first image failed
its chroot check on libdevmapper.so.1.02); cryptsetup 2.8.9 uses Argon2
from **libgcrypt** (`GCRY_KDF_ARGON2`), so libargon2.so.1 is correctly
ABSENT from the image.

**QEMU `luks` scenario (`test-m4-boot.py`): run 1 42/45, run 2 45/46,
run 3 46/46 PASS (log `m4-luks-run3.log`)** — all guards, format, both
dumps (UUID matches cryptsetup's own dump exactly), open/close, wrong
passphrase, fs-inside, reopen + sentinel intact, clean poweroff, QEMU
exit 0; the failures in runs 1–2 were all test-pattern bugs (dracdev
nodes 0660 vs libdevmapper nodes 0600; `/dev/mapper/<name>` is a real
node OR a symlink to /dev/dm-0 depending on a dracdev-hotplug vs
libdevmapper race — check now uses `[ -b ]`; the dump runs through
run_rc after a `Version: 2` expect timed out on a late-processed line
— dracsh input-window race, Phase 3 debt). **QEMU `luks-persist`
two-boot scenario: 16/16 boot1 + 15/15 boot2, 0 FAIL (log
`m4-lpersist-run.log`)** — format + open + mkfs + sentinel + close in
boot1; reopen + mount + sentinel intact + fsck clean + close in boot2;
data survives a reboot.

## 5. M5 — snapshots/rollback — DONE 2026-11-25

`crates/dracdisk/src/snapshot.rs` (+ CLI wiring): `snapshot
create/list/delete/rollback` via the kernel ioctls directly, no
shelling out to `btrfs`. Ioctl numbers + struct layouts verified
against the 6.18 UAPI header with a C probe on the VPS
(SNAP_CREATE_V2 1342215191, SNAP_DESTROY_V2 1342215231, DEFAULT_SUBVOL
1074304019, GET_SUBVOL_INFO 2180551740; vol_args_v2 4096 B name@56,
get_subvol_info 504 B treeid@0 name@8 flags@288 parent_uuid@312) and
the semantics against `fs/btrfs/ioctl.c`. `create` issues
SNAP_CREATE_V2 on the dest parent dir (src fd + leaf name, `--readonly`
= bit 1); `list` finds subvolumes by st_ino == 256 + GET_SUBVOL_INFO
each; `delete` (needs `--force`, refuses id 5 + any subvolume mounted
anywhere — `subvolid=` in /proc/mounts options or a mountpoint match);
`rollback` (needs `--force`, refuses id 5 + non-snapshots,
DEFAULT_SUBVOL + state file `/etc/dracos/snapshot-state`). Host tests:
lib 37/37 (ioctl numbers vs _IOW/_IOR encoding, struct sizes/offsets,
name validation, subvolid guard on a fabricated /proc/mounts) +
integration 9/9 (CLI guards + non-btrfs failure path); whole workspace
release tests pass except the known pre-existing local-only
`chmod_octal_symbolic_reference` (root bypass). Local real-btrfs
integration testing is NOT possible on this host (no loop module, no
mkfs.btrfs, apt has no btrfs-progs) — QEMU on the VPS is the gate.

**VPS sysroot build exit 0** (dracdisk 807,776 B), **VPS tests lib 37/37
+ disk 10/10 + luks 14/14 + ops 18/18 + snapshot 9/9, fmt clean, 0
warnings**. **Rootfs-m5 built** (`build-rootfs-m5.sh`): M4 image + new
dracdisk; image `initramfs-m5-6.18.65-dracos.cpio.gz` 52 MB / 645
entries; chroot smoke: all 19 binaries resolve.

**QEMU `snapshot` (`test-m5-boot.py`): run 1 45/46, run 2 47/47 PASS
(log `m5-snapshot-run2.log`)** — all guards (plain-dir snapshot, no
--force, list on non-btrfs, existing dest, write into a read-only
snapshot fails EROFS), create writable + read-only, list + `btrfs
subvolume list` cross-check (ids, snapshot parent UUIDs), modify root
→ rollback → state file → `btrfs subvolume get-default` = snap1 →
plain remount shows the OLD sentinel, mounted-delete guard + delete of
root and snap-ro, clean poweroff, QEMU exit 0. **QEMU
`snapshot-persist`: boot1 15/15 + boot2 17/17 PASS (log
`m5-spersist-run.log`)** — rollback in boot1; boot2 plain mount shows
the OLD sentinel after reboot, default still snap1, both subvolumes
listed.

**Two real bugs found by the QEMU runs, both fixed this run:** (1)
`GET_SUBVOL_INFO` returns **1** on success for non-top-level
subvolumes — its handler returns `btrfs_search_slot`'s "key not found,
positioned" result unchanged after filling the name (the search key has
offset 0, a real backref's offset is the parent id, so the exact key
never matches); the `rc != 0` check rejected every child subvolume
with "Success (os error 0)" — all ioctl checks now use `rc < 0`.
(2) The readonly flag in GET_SUBVOL_INFO is
`BTRFS_ROOT_SUBVOL_RDONLY` (**bit 0**, `btrfs_tree.h`), not
`BTRFS_SUBVOL_RDONLY` (bit 1, the vol_args bit) — the first run printed
`read-only: false` for a `--readonly` snapshot that was in fact
read-only; the report bit is fixed and the EROFS write refusal proves
the create flag works.

Run quirks: the first QEMU run's ssh session died on a service restart,
orphaning its QEMU guest (killed this run — always run the driver in a
named screen session from now on); rsync resets +x on the scripts, so
`chmod +x` after every sync.

## 6. M6 — quotas + zram — DONE 2026-11-25

`dracdisk quota on/off/set/report` via `quotactl(2)` FFI (Q_XGETQSTAT
ENFD probe for on/off) + `dracdisk zram` + `zram.service`
(WantedBy=core.target, 50% of RAM, lzo-rle).

**QEMU `quota` (`test-m6-boot.py`): run 6 70/70 PASS, first clean run
(log `m6-quota-run6.out`)** — zram at boot (242,642,944 B, swap active,
off/on cycles), hidden-inode quota (mkfs -O quota, EDQUOT at the hard
limit, off/on preserves limits), external-file quota (aquota.user/group
via Q_QUOTAON, EDQUOT, cap at the hard limit 2096128 B). **QEMU
`quota-persist`: 13/13 PASS (log `m6-quota-persist-run1.out`)** —
boot1 sets limits + drac writes 1500 KiB; boot2 remounts, limits +
usage survived, file intact.

**One real bug, fixed this run:** fresh external V2 quota files
carried grace 0 — `check_bdq` sets `btime = now + dqi_bgrace`, so the
soft limit behaved as a hard limit (run 5: file stopped at 1048576 B =
the soft limit). Fresh files now carry the standard 7-day grace
(604800 s); `quota on` normalises a loaded grace-0 store via Q_SETINFO.
Verified in the 6.18 source (`dquot.c` check_bdq, `quota_v2.c`
v2_read_file_info — the kernel has no default grace, the file supplies
it). See `quota.rs` module docs for the kernel-source verification.

Also fixed: 2 dead-code warnings (unused FS_QUOTA_*_ACCT consts — UAPI
set). Host tests: dracdisk lib 55/55 + integration 10/10 disk, 14/14
luks, 18/18 ops, 10/10 quota, 9/9 zram, 9/9 snapshot; whole workspace
passes except the known local-only chmod root-bypass failure. VPS:
cargo build exit 0 (0 warnings), same test counts, fmt clean; sysroot
build exit 0 (dracdisk 877,008 B); rootfs-m6 rebuilt (52 MB / 646
entries, chroot smoke passed).

Ops note this run: `pkill -f qemu-system-x86_64` matched the invoking
ssh command line and killed the session — the first run6 start (old
image) was orphaned and re-started; never pkill -f a pattern that
appears in the ssh command itself.

## 7. M7 — Phase 4 gate — DONE 2026-11-25

Gate driver `build/phase4/test-m7-boot.py` + runner
`build/phase4/run-m7-gate.sh`, run in screen `dracos-m7-gate`
(log `build/phase4/m7-gate.log`; run logs preserved as
`m7-gate-run1.log` / `run2.log` / `run3.log`). Four chained steps:
fuzz → resize-online → breakit → powercut. Four runs; **every failure
in runs 1–3 was a test-driver/fixture defect — zero dracOS defects in
the gate**.

- **Fuzz** (`crates/dracdisk/tests/fuzz_parsers.rs`): **5/5 PASS** on
  the VPS toolchain — 15,000 mutated inputs (MBR/GPT/detect_table/
  LUKS2/JSON, 3,000 each), **0 panics**; Ok counts deterministic across
  runs (mbr 747, gpt 186, detect_table 216, luks2 187, json 85).
- **resize-online**: **21/21 PASS** — btrfs grew online to 262144 KiB,
  xfs to 458752 KiB, both sentinels intact, xfs_repair -n clean.
  (Closes the M3c debt: btrfs/xfs online resize is now QEMU-tested.)
- **breakit**: **99/99 PASS** — GPT write/parse, header-CRC corruption
  refused + named, signature corruption refused + named, MBR signature
  refused, LUKS2 format/open/close + wrong passphrase, quota
  corrupt-recovery, tiny-mkfs refusal, ambiguous-device refusal naming
  both signatures + wipefs recovery, no panic in any output.
- **powercut**: **9/9 boot1 + 14/14 boot2 PASS** — QEMU SIGKILLed
  mid-`mkfs.ext4` on a 32 GiB drive; boot2 finds no valid ext4
  signature (the cut landed mid-format), re-format succeeds, mount +
  sentinel + fsck clean.

Gate run history:

- **Run 1 (EXIT=1, ~19:11 UTC):** fuzz 5/5; resize-online 13/16;
  breakit 81/86; powercut 13/14. 9 failures, all driver defects:
  (1) luksDump "Version: 2" — dracdisk prints cryptsetup-aligned
  `Version:        2`, test regex used one space; (2) tiny-mkfs 512
  KiB: mke2fs SUCCEEDS there (journal-less ext4; "Filesystem too small
  for a journal" is a warning, exit 0 — reproduced with 1.46.5 and
  1.47.0); (3) quota corrupt: `dd` to aquota.user while quotas are ON
  fails `Operation not permitted` — the kernel protects a loaded quota
  file (standard behaviour; quotacheck requires quotaoff); (4)
  remount+rm ENOENT: the driver re-sent the command (echo missed —
  dracsh input-window race, Phase 3 debt) and the second execution
  found the files already removed; (5) powercut "no signature": TWO
  causes — make_drive uses truncate (preserves contents), so boot2
  found breakit's stale ext4 superblock; and the fixed 2 s sleep let
  the 2 GiB format finish before the kill.
- **Run 2 (EXIT=1, ~19:44 UTC):** fuzz 5/5; resize-online FAIL (4);
  breakit FAIL (2); powercut FAIL (2). 8 failures, all driver defects:
  (1) btrfs resize "no filesystem signature" — STALE ext4 superblock
  (offset 0x438, left by the powercut scenario; host `truncate`
  preserves old contents) survived under `mkfs.btrfs -f`, so blkid saw
  TWO filesystems and refused (AMBIGUOUS, exit 2, no output — proven
  from the util-linux 2.42.4 source, `superblocks_safeprobe`, and by
  reproducing staged blkid rc=2 on the drive image; `wipefs` lists ext4
  + btrfs). The kernel mounted the btrfs fine and the btrfs magic was
  physically present (dd read `_BHRfS_M` at 65600) — the failure was
  blkid's ambiguity refusal, not a missing fs. Fix: `wipefs -a` both
  drives in resize boot1 before mkfs. (2) df_total_kib returned None —
  `expect_fresh` matched the command echo (which contains the
  mountpoint) before df printed; the echo line has no digits. Fix: wait
  for the prompt, parse only `/dev/` lines. (3) tiny-mkfs: mke2fs 1.47.4
  SUCCEEDS on 64 KiB (run-1 "64 KiB fails" was never verified; verified
  on the host: 64 KiB rc=0, 32/16/8/4 KiB rc=1 "Not enough space");
  plus `losetup -f` picked loop1 on the driver's resend, so run 2
  mkfs'd the wrong device. Fix: 32 KiB backing file + capture LOOPDEV
  from the shell. (4) powercut: the 8 GiB format finished in ~2-3 s,
  before the first probe completed. Fix: 32 GiB drive (~8 s format) +
  fixed 1 s delay kill. dracdisk improvement (commit 700dd4f):
  `detect_fstype` now distinguishes "no signature" from "ambiguous"
  via `wipefs --no-act` and reports "multiple filesystem signatures on
  <dev> (ext4, btrfs); wipe stale signatures with `wipefs -a` or pass
  --type" — host-verified against the real ambiguous image (resize +
  fsck), 2 new ops tests (20/20). Breakit gains §8, an
  ambiguous-device regression test. Probes `probe2/probe3-blkid.py`
  committed as reproducers.
- **Run 3 (EXIT=1, ~20:40 UTC):** fuzz 5/5; resize-online 21/21;
  breakit 87/94; powercut 13/14. 9 failures, all driver defects:
  (1) Breakit §8 (4 fails): the driver's resend re-ran the §7 quota
  remount `mount -o usrquota,grpquota /dev/vda /mnt/q`; mount(8) takes
  the remount path when the options differ from the recorded mount (the
  kernel adds the "quota" flag) and issues a plain mount(2), which
  STACKS a second vfsmount, RC=0 — the single `umount` at the end of §7
  removed only the top layer, so /dev/vda stayed mounted and
  mkfs.ext4/mkfs.btrfs/dracdisk resize/wipefs correctly refused it
  (resize: "mounted on /mnt/q (ext4)"). Reproduced live
  (probe4-mount-stack.py): after a double remount, /proc/mounts showed
  /dev/vda on /mnt/q THREE times; one umount left it mounted and mkfs
  refused. Also verified on the VPS host with the staged util-linux
  2.42.4 mount: `-o usrquota,grpquota` second mount RC=0 + 2
  /proc/mounts lines + 1 umount leaves 1 (vs `-o loop` second mount
  RC=1, no stacking). (2) Breakit §3 (3 fails): `losetup -f --show`
  attached loop0 on the first send and loop1 on the resend; BOTH
  LOOPDEV= lines are in the serial log, but the driver recorded
  loopdev=None (the resend resets the buffer mark past the first
  execution's output). (3) Powercut (2 fails): the resend started TWO
  concurrent mke2fs jobs ([1] 69 Done, [2] 71 Exit 1) and the 32 GiB
  default-ratio format finished in ~2-4 s, before the kill — boot2
  found a valid ext4 signature. Fixes (commit e48f4a5): umount-first
  guard on every plain mount in the driver + §8 pre-check that
  /dev/vda is unmounted; §3 fixed /dev/loop0, idempotent
  detach-then-attach, verify via `losetup -a`; powercut start sentinel
  (one mkfs only) + `-i 1024` (format now tens of seconds) + RUN-YES
  probe dropped (its own 1-3 s cost consumed the cut window; boot2's
  no-signature check is the proof).
- **Run 4 (EXIT=0, 21:06–21:16 UTC):** fuzz 5/5, resize-online 21/21,
  breakit 99/99, powercut 9/9 + 14/14 — **M7-GATE-EXIT=0**.

Gate-run ops notes: the first run-4 start (21:04 UTC) was launched
WITHOUT the tee pipe, so m7-gate.log stayed stale (run 3's) — caught by
the 202401 stamp; restarted properly 21:06 UTC with tee
(run-m7-gate.sh usage). `pkill -f` matched the invoking ssh command
line and killed the session (same trap as the M6 qemu pkill) — never
pkill -f a pattern that appears in the ssh command itself. Sync note:
rsync flattened files into `build/phase4/` again (same mishap as the
xfsprogs sync) — fixed by `mv` on the VPS; always sync one directory
per rsync call or use explicit dest paths.

## 8. Build / test evidence summary (final verification this run)

VPS full workspace test run (`cargo test --release --workspace`,
screen `dracos-p4-verify`, log `build/phase4/p4-final-verify.log`):
**CARGO-TEST-EXIT=0, FMT-EXIT=0, 0 warnings, 0 failures — 298 passed,
0 failed, 3 ignored** (dracdev live tests need sudo):

| Crate | Tests |
|---|---|
| drac-coreutils | lib 19/19, integration 28/28 |
| dracbuild | 1/1 |
| dracdev | lib 13/13, live 0 passed / 3 ignored |
| dracdisk | lib 55/55, disk 10/10, fuzz 5/5, luks 14/14, ops 20/20, quota 10/10, snapshot 9/9, zram 9/9 |
| dracinit | lib 16/16, dracinit bin 1/1 |
| draclog | lib 7/7, main 2/2 |
| dracsh | lib 54/54, integration 25/25 |

Sysroot dracdisk: **881,128 B**, md5 `80f12846…` — identical between
`target-sysroot/release/dracdisk` and the rootfs-m6 copy
(`rootfs-m6/x86_64/usr/bin/dracdisk`); built from the current source
(700dd4f; e48f4a5 touched only the Python gate driver). Rootfs-m6:
`initramfs-m6-6.18.65-dracos.cpio.gz` 54,156,560 B, 646 entries, chroot
smoke passed.

QEMU totals for the phase (all on the 6.18.65-dracos kernel): M1
regression 21/21; M3b storage 30/30 + resize 29/29; M3c wrappers 34/34
+ resize 16/16; M4 luks 46/46 + luks-persist 16/16 + 15/15; M5 snapshot
47/47 + snapshot-persist 15/15 + 17/17; M6 quota 70/70 + quota-persist
13/13; M7 gate fuzz 5/5 (15,000 inputs, 0 panics) + resize-online
21/21 + breakit 99/99 + powercut 9/9 + 14/14.

## 9. Cybersecurity review (gate, 2026-11-25)

Method: targeted CVE searches per pinned component (2026-11-25) +
direct verification in the shipped artefacts (kernel source tree on
the VPS, staged binaries, image contents) — not version arithmetic
alone.

**Kernel 6.18.65 — all checked CVEs fixed in this pin:**
- CVE-2026-31431 (Copy Fail, AF_ALG LPE, CVSS 7.8) — fixed in 6.18.22;
  6.18.65 is past it. (Also: cryptsetup 2.8.7+ no longer uses AF_ALG.)
- CVE-2026-64600 (RefluXFS, XFS reflink direct-I/O race, CVSS 7.8) —
  fixed in 6.18.39; fix code verified present in the source tree
  (`fs/xfs/xfs_reflink.c`: `seq_before`/`if_seq` resample at lines 443,
  477, 531, 552).
- CVE-2026-72103 (luksSuspend leaves the volume key in a kernel
  keyring, CVSS 7.3) — fixed in 6.18.42; also dracOS never calls
  luksSuspend.
- CVE-2026-98245 (btrfs UAF in mark_block_group_to_copy) — fix verified
  present in the source tree (`fs/btrfs/dev-replace.c:494`:
  `path->need_commit_sem = true;` inside mark_block_group_to_copy).
- CVE-2026-99476 (fsverity UAF on ext4/btrfs) — affects kernel 7.0+,
  fixed in 7.3.2/7.4-rc1; 6.18 does not carry the vulnerable code.

**cryptsetup 2.8.9** — the 2026-11-23 security release; includes the
ANT-2026 metadata-validation fixes (OPAL segment digest redesign,
LUKS2 PBKDF2 digest validation re CVE-2021-4122). No newer cryptsetup
CVE found.

**util-linux 2.42.4:**
- CVE-2026-13595 (libblkid heap use-after-free, nested partition
  probing) — fixed in 2.42.4 (upstream fix release; openSUSE fixed in
  2.42.4, Debian in 2.41.5/2.42.2).
- CVE-2026-53615, CVE-2026-27456 (mount/libblkid TOCTOU) — fixed in
  2.41.4.
- CVE-2026-53613 (mount TOCTOU via fstab `user`/`users` + ancestor
  rename, CVSS 7.0) — 2.42.4 pins legacy targets through
  /proc/self/fd whenever /proc is mounted; the only remaining affected
  case is the documented legacy fallback *without* /proc. dracinit
  mounts /proc as its first action, dracOS ships no fstab
  `user`/`users` entries, and the guest image contains **no setuid
  binaries at all** (verified: `cpio -tv` of the rootfs-m6 image shows
  no `-...s` mode) — the attack path does not exist in dracOS.
- CVE-2026-3184 (login -h hostname) — util-linux login is not shipped;
  dracOS uses draclogin.

**e2fsprogs 1.47.4** — no known CVEs (FreeBSD ports: none known;
Fedora tracked sources: no matching advisories).

**popt 1.19 + CVE-2026-18739** — upstream patch (commit 14c42b41)
applied in the M4b build; the upstream tstuff reproducer returns -13,
verifying the fix. The build hard-fails if the patch file is missing.

**glibc 2.44 — five CVEs affect this pin; none is exploitable in
dracOS as shipped (recorded as debt, §10):**
- CVE-2026-86805 (ld.so `$ORIGIN` TOCTOU in DT_RPATH under AT_SECURE,
  LPE via setuid binaries) — requires a setuid/setgid binary whose
  DT_RPATH uses `$ORIGIN` with `..` traversal AND
  fs.protected_hardlinks disabled. Verified not reachable: the image
  has no setuid binaries at all, and the staged setuid-candidate
  mount/umount carry **no RPATH/RUNPATH whatsoever** (readelf: only
  NEEDED libmount.so.1 + libc.so.6).
- CVE-2026-19542 (tdelete stack out-of-bounds write) — needs a tree
  node at depth exactly 40 or 40+20k, i.e. a tree of ~1M+ nodes; no
  dracOS component builds such a tree; expected impact is a process
  crash, not control-flow hijack (written value is a
  non-attacker-controlled tree-node pointer).
- CVE-2026-126765 (glob double-free on allocation failure) — reachable
  only when the process is already close to its memory limit; dracsh
  uses its own Rust glob, not glibc glob.
- CVE-2026-19499 (strfmon heap overflow, right-justified width
  padding) — requires a susceptible caller pattern; no known affected
  application; no dracOS component calls strfmon with
  attacker-controlled widths.
- CVE-2026-121758 (ISO-2022-CN-EXT iconv out-of-bounds read) — needs
  attacker-controlled input in that encoding; the gconv modules are
  present in the sysroot but **not in the guest image** (verified:
  no gconv entries in the rootfs-m6 cpio listing), so the converter
  cannot be reached in the guest.

**xfsprogs 7.3.0 — CVE-2026-108472 (xfs_admin command injection via
eval, CVSS 7.8, published 2026-11-12):** no upstream fixed version
had been published as of 2026-11-25 (RHEL backported a fix to 6.4.0).
xfs_admin IS in the rootfs-m6 image (`usr/sbin/xfs_admin`, mode 0775,
not setuid) — but it is not invoked by any dracOS component (dracdisk
resize uses xfs_growfs, never xfs_admin), it is not setuid, and no
unprivileged user can run it with elevated rights, so no privilege
boundary is crossed in dracOS. Recorded as debt (§10): remove xfs_admin
from the image or upgrade xfsprogs when an upstream fix lands.

**Standing items (unchanged from earlier phases):** no setuid binaries
in the image; passphrase only via `--key-file` (0600) or stdin, never
argv; mapper names validated; LUKS2 header checksum verified
(`sha256`); quota files protected by the kernel while loaded; snapshot
ioctls validate names and refuse id 5 / mounted subvolumes; no
telemetry, no licensing/activation anywhere in the build; no passwords
or API keys in the git tree (only `.keys/dracos-repo-signing.key`,
Phase 0, 600, gitignored); test-image credentials root `dracos` +
passwordless `drac` remain test-image only (real password policy is
Phase 7, PAM).

## 10. Completeness debt (new in Phase 4)

- **glibc 2.44:** five CVEs assessed above (CVE-2026-86805,
  CVE-2026-19542, CVE-2026-126765, CVE-2026-19499, CVE-2026-121758) —
  none exploitable in dracOS as shipped, but the pin is no longer the
  newest: upgrade to glibc 2.45 (or backport the five fixes) as a
  maintenance item. Note the Phase 1 security review did not catch
  these — they were published 2026-09-14/22 and 2026-11-18/20, i.e.
  before/around the pin date; the per-phase CVE re-check introduced in
  this gate is now the standing practice.
- **xfsprogs 7.3.0 / CVE-2026-108472:** no upstream fix published yet;
  remove xfs_admin from the image or upgrade when one lands.
- **dracsh input-window race (Phase 3 debt, still present):** dracsh
  drops input sent between an expect() match and the next prompt; all
  QEMU drivers work around it with `wait_prompt()`/resend. Needs a
  real dracsh fix (cooked↔raw transition).
- **Guest terminfo db:** libtinfo consumers need a terminfo database
  under /usr/share/terminfo in the guest image (or TERMINFO/
  TERMINFO_DIRS set) — the host's xterm entry lives in /lib/terminfo,
  which the cross-built libtinfo does not search.
- **Carried debt (not gate-blockers):** KEXEC=y in the dev kernel
  config, unsigned kernel modules, audit subsystem disabled (Phase 1
  debt); services run as root in Core (`dracdev` needs `mknod`
  privilege; `User=` support exists but no service drops privileges
  yet — Phase 7 hardening); no fork-bomb / process-count guard
  (Phase 3 debt); /dev/pts not mounted in the guest; getty-tty1 first
  attempt can fail ENOENT before coldplug finishes (dracinit restarts
  in 1 s — proper fix deferred); bash 5.3 base release, no upstream
  patches applied; licence decision still open (workspace Cargo.toml
  declares GPL-3.0-or-later provisionally).
- **Stale artefact:** a superseded dracdisk build (891,064 B) sits in
  `target-sysroot/x86_64-unknown-linux-gnu/release/` on the VPS — the
  current sysroot build output is `target-sysroot/release/dracdisk`
  (881,128 B, md5-verified identical to the image copy). Harmless, 891
  KB; remove with the next sysroot rebuild.

## 11. Disk / environment at phase end

- VPS disk: **3.3 GB free (93% used)** — the binding constraint is now
  acute. Kernel tree 1.9 GB kept (later out-of-tree module builds);
  M3–M6 initramfs images kept on the VPS as test evidence. The
  per-milestone test-drive images (~460 MB actual, sparse) were removed
  after the gate — they are regenerable via make_drive. The Phase 0
  cleanup question (nxtsOS/VPN/Android SDK) is still owner-gated and
  untouched.
- WireGuard verified untouched this run: wg0 UP 10.8.0.1/24, wg1 UP
  10.66.0.1/24, UDP 51820/51821 listening (`ip -br addr` + `ss`; `wg
  show` needs privileges the ubuntu user lacks — interfaces with the
  right addresses + listening ports is the check that matters).
- Build screen sessions from this phase (`dracos-storage-m3*`,
  `dracos-m7-gate`, `dracos-p4-verify`) all exited; no long builds are
  running at phase end.

## 12. Gate verdict

Build ✓ (workspace release + sysroot build, 0 warnings; rootfs-m6
packs cleanly) · Functional tests ✓ (host 298/298, QEMU 21/21 + 30/30
+ 29/29 + 34/34 + 16/16 + 46/46 + 16/16 + 15/15 + 47/47 + 15/15 + 17/17
+ 70/70 + 13/13) · Break-it ✓ (fuzz 15,000 inputs 0 panics, breakit
99/99, powercut 9/9 + 14/14) · Security review ✓ (findings as debt
above) · Report ✓ · Commit ✓ (see git log).

**Phase 4: DONE** — Storage complete: kernel with btrfs/xfs/ntfs3/
dm-crypt/zram, all filesystem + encryption tools built from source,
`dracdisk` (list/info/mounts/filesystems, mkfs/mount/umount/fsck/
resize, luksFormat/luksOpen/luksClose/luksDump, snapshot
create/list/delete/rollback, quota on/off/set/report, zram) verified in
QEMU including online resize, LUKS2 persistence across reboots,
snapshot rollback across reboots, quota persistence, and a power-cut
mid-format. Next: Phase 5 — Networking (plan §10) via watchdog.
