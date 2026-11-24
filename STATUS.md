# dracOS — STATUS (source of truth)

## Current phase
**Phase 1 — Toolchain & base build: IN PROGRESS** (started 2026-11-24). Milestone 1 (cross toolchains) DONE — see Phase progress. Remaining: glibc source build + base system that boots to a shell in QEMU (x86_64 first).

## Hard rules (from plan §2, summary)
1. Build/test ONLY on the VPN VPS `ubuntu@129.151.46.67` (`~/dracos`). NEVER the VermilionOS VPS.
2. **NOTHING is removed/deleted** — owner instruction 2026-11-24 supersedes the plan §3 cleanup. Cleanup is **DEFERRED indefinitely**; Phase 0 inventory is report-only.
3. Completeness rule: no minimal slices/stubs counted as done; gaps go in the debt section below.
4. Phase gate: build + functional tests + adversarial break-it + security review + phase report + git commit — all must exist before a phase is DONE.
5. No v1.0 tag / goal completion without owner testing + explicit say-so.
6. No bloat, no telemetry, no licensing/activation. Open source.
7. Local git only; no remote push without named go-ahead.
8. Long builds in named `screen` sessions with logs; low parallelism (VPS: 2 CPU / ~1 GB RAM).

## Phase progress
- Phase 0: DONE 2026-11-24. Inventory report-only (nothing removed); Rust 1.100.0 + QEMU ARM 6.2.0 added; dracbuild builds/tests pass on VPS; signed repo spike live at https://dracos-repo.vercel.app (tamper test fails verification, as required).
- Phase 1 (in progress):
  - **M1 cross toolchains — DONE 2026-11-24.** Installed on VPS via apt: `gcc-i686-linux-gnu`, `gcc-aarch64-linux-gnu`, `gcc-arm-linux-gnueabihf` (all gcc 11.4.0) + `qemu-user-static`; via rustup: targets `i686-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf` (host `x86_64-unknown-linux-gnu` already present; rustc 1.100.0). Verification `build/phase1/toolchain-test.sh`: **8/8 PASS, 0 fail** — C and Rust hello-worlds compile AND execute with correct output for all 4 targets (x86_64 + i686 native/qemu-i386-static, aarch64 + armv7 via qemu-user-static with QEMU_LD_PREFIX to the cross sysroot). Fixes found en route: rustc's default `cc` linker cannot find target CRT/libs — cross-gcc linkers now pinned in `.cargo/config.toml`; dynamic i686 Rust binaries need qemu-i386-static (host has no 32-bit loader `/lib/ld-linux.so.2`).
  - Disk after M1: 8.9 GB free (81% used; was 10 GB before M1). Kernel+glibc builds must clean intermediates — disk is the binding constraint.
  - **M2 source pins + fetch — DONE 2026-11-24.** Pinned: Linux **6.18.65 LTS** (released 2026-11-23, EOL 2028-12-31, newest LTS) + glibc **2.44** (released 2026-07-25, current stable) + binutils **2.45** (contingency). Fetched to `build/phase1/sources/` via `build/phase1/fetch-sources.sh`. Verification: kernel SHA256 matches kernel.org `sha256sums.asc` (c92606f9…); glibc + binutils tarballs byte-identical (same SHA256) from ftp.gnu.org and ftpmirror.gnu.org. Build deps added via apt: flex, bison, m4, texinfo, libelf-dev, libncurses-dev, libssl-dev, pkg-config, gperf (host /usr only; nothing existing touched).
  - **M2a kernel headers — DONE 2026-11-24.** linux-6.18.65 extracted; `make headers_install` into `~/dracos/sysroot/x86_64/usr` — **1,028 headers**.
  - **M2b binutils 2.45 — DONE 2026-11-24.** Built from source in screen `dracos-binutils` (07:59–08:15 UTC), `make -j2` exit 0, `make install` exit 0, installed into `~/dracos/toolchain`; `~/dracos/toolchain/bin/ld --version` = **GNU ld 2.45**. Build intermediates cleaned after install (build/binutils + src/binutils-2.45 removed, 27 MB tarball kept in `sources/`); disk recovered to 6.4 GB free.
  - **M2c glibc 2.44 x86_64 — IN PROGRESS (screen `dracos-glibc`, started 2026-11-24 08:22 UTC).** Blocker found + fixed: glibc 2.44 configure requires GCC ≥ 12.1, host gcc is 11.4.0 — installed `gcc-12`/`g++-12` 12.3.0 via apt (host /usr addition only, same as earlier build deps) and pinned `CC=gcc-12 CXX=g++-12` in `build-glibc.sh`. Re-ran prep: kernel headers 1,028, **configure exit 0** (new ld 2.45 on PATH accepted). `make -j2` + install now running in screen, logs `glibc-x86_64.log*`. Health check 2026-11-24 08:45 UTC (~23 min in): make log 0 errors, 1 warning, build dir 125 MB, currently compiling libio; load avg ~2.2, mem fine (424 MB avail). Next run: check make, verify `sysroot/x86_64/usr/lib/libc.so.6` + `ld-linux-x86-64.so.2`, then kernel build + rootfs + QEMU boot to shell.
  - Disk now: 6.1 GB free (87%) — glibc build dir must be cleaned after install; kernel build next is the bigger disk consumer.
  - **M2d kernel config — DONE 2026-11-24.** `build-kernel.sh config`: `make defconfig` + dracOS tweaks via `scripts/config` — LOCALVERSION `-dracos`, virtio (PCI/BLK/NET/CONSOLE/MMIO) =y, serial console, devtmpfs+mount, initrd/ramdisk+gzip, IKCONFIG_PROC, **DEBUG_KERNEL off** (whole debug-info subtree dropped). Fix found: `scripts/config --set-val` silently fails on string options — must use `--set-str` for LOCALVERSION. Verified in `.config`, survives `olddefconfig`. Kernel `make` NOT started yet (both CPUs busy with glibc; starts next run after glibc install).
  - **M2e busybox 1.36.1 fetch — DONE 2026-11-24.** `fetch-busybox.sh`: tarball from busybox.net, SHA256 **b8cc24c9…47de314** verified against the hash recorded in Yocto scarthgap's `busybox_1.36.1.bb` (exact match). Fix found: no second tarball mirror carries 1.36.1 any more (Buildroot/Gentoo/Debian/Slackware all 404) — verification is upstream tarball vs distro-recipe recorded hash instead of dual-mirror download. Busybox is the interim Phase 1 shell only; Phase 2/3 replace it with dracinit/dracsh.
  - Next: pin Linux LTS version + fetch kernel/glibc sources, build glibc for x86_64, then minimal rootfs + kernel boot to shell in QEMU.

## Completeness debt
- `dracbuild` is a Phase 0 skeleton (CLI/version/targets only) — real orchestration is Phase 1 (plan Area B). NOT counted as a finished build system.
- Vercel repo: spike only (dummy package + signed index). Real repo population is Phase 6.
- glibc source build + base system boot to shell in QEMU (x86_64 first): not yet done (Phase 1 remainder).
- Licence: plan recommends GPL-3.0 for dracOS's own code; owner decision still open (workspace Cargo.toml currently declares GPL-3.0-or-later provisionally).

## Environment notes (for future runs)
- SSH from this host runs as root with HOME=/root, so plain `ssh ubuntu@129.151.46.67` looks for known_hosts in /root/.ssh and fails host-key verification even though the server key is unchanged (fingerprint SHA256:MIUBPTQK8DyCgtTpJK+Ad6WWu65Mnhxx0G1Dx/S7LzQ, verified identical to the stored key). Always pass `-o UserKnownHostsFile=/home/hatch/.ssh/known_hosts -i /home/hatch/.ssh/id_ed25519`.
- `~/.cargo/bin` is NOT on PATH in non-interactive ssh on the VPS — prefix Rust commands with `export PATH="$HOME/.cargo/bin:$PATH"`.
- `apt-get update` warns the ondrej/php PPA changed its Label to "PPA for PHP (deprecated)" — pre-existing server config, untouched, harmless.
