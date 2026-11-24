# Phase 2 — Core System Report

Date: 2026-11-24 · Kernel 6.18.65-dracos · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §5 Area C (init & services), §10 Phase 2, §11 (testing & break-it).

## 1. M1 — dracinit + draclog + getty/login — DONE

New crates (no external crates; all syscalls via own `extern "C"` FFI in
`crates/dracinit/src/sys.rs`, so the init system builds offline):

- **`draclog`**: structured log records (`RFC 3339 UTC [LEVEL] unit: msg`)
  to a 1 MiB ring file at `/run/draclog/dracinit.log`, optionally echoed to
  the console; reader CLI with `--unit/--level/--lines/--follow`.
- **`dracinit`** (PID 1, refuses to run as any other pid — exit 2): mounts
  `/proc` + `/sys`, parses `/proc/cmdline` (`dracos.target`,
  `dracos.rescue`, `dracos.log`), loads `*.service`/`*.target` units from
  `/etc/dracinit/services` (systemd-unit subset: `ExecStart/After/Wants/
  Requires/Restart/User/Environment/...`; unknown keys = WARN, unknown
  sections = error), topological boot order with cycle detection, oneshot
  runs synchronously, `simple` services supervised with Restart policies
  + 5-restarts-in-60-s rate limit, SIGTERM → stop reverse-order + poweroff,
  SIGINT → reboot, rescue shell on cmdline request or target-load failure.
- **`dracgetty`**: tty + controlling terminal, `/etc/issue`,
  `dracos login:` prompt, execs `draclogin`.
- **`draclogin`**: parses `/etc/passwd` + `/etc/shadow` + `/etc/group`
  directly (no NSS in Core); `crypt(3)` verify with constant-time compare;
  locked accounts refused; unknown user still prompted once; 3 attempts +
  5 s delay; passwordless accounts allowed (Phase 2 test images only;
  PAM in Phase 7); `setgroups/setgid/setuid`, login shell exec.

Host tests on VPS: **26/26 PASS** (15 unit-ordering/parser, 7 draclog,
2 draclog CLI, 1 dracinit, 1 dracbuild), 0 warnings, release binaries:
dracinit 702 KB, dracgetty 487 KB, draclogin 578 KB, draclog 480 KB
(dynamic, host glibc 2.35).

Correction found during M2: M1's "rustfmt clean" claim was wrong —
`rustfmt` was never installed on the VPS (`cargo fmt` errored "component
not installed"), so the claim was never actually checked there. Installed
`rustfmt 1.11.0-stable` via rustup; the toolchain flagged 55 diff hunks
across `dracinit`/`draclog`; fixed with `cargo fmt`. Whole workspace is
fmt-clean on the VPS toolchain now. `Cargo.lock` committed (reproducible
builds).

## 2. M2 — dracdev device manager — DONE

New crate `crates/dracdev` (lib + `dracdev` binary, no external crates;
netlink/mknod/poll via own FFI, logging via `draclog`):

- Coldplug scans `/sys/dev/{char,block}` for `major:minor` entries, reads
  each device's `uevent` file for `DEVNAME`, `mknod`s missing nodes in
  `/dev` (0660, parents created; existing correct node left alone, stale
  node replaced, symlinks never followed). Scans `/sys/dev` only, not
  `/sys/class`: every device with a `dev_t` appears under `/sys/dev`.
- Hotplug listens on `NETLINK_KOBJECT_UEVENT` (group 1): `add` → create,
  `remove` → unlink, `change` → logged only; malformed uevents are
  warnings, never a daemon crash. `DEVNAME` validated (no absolute paths,
  no `..`, no empty components).
- `--coldplug-only` mode; SIGTERM/SIGINT → clean exit 0.
- Ships as a unit: `etc/dracinit/services/dracdev.service`
  (`Type=simple`, `ExecStart=/sbin/dracdev`, `Restart=on-failure`,
  `WantedBy=core.target`); `core.target` pulls it in.

Tests on VPS: **10/10 lib unit tests** (uevent parse incl. malformed,
makedev round-trip incl. 259:15, DEVNAME validation, coldplug
skip/missing-sysfs) **+ 2/2 live tests under sudo** (real `mknod`
coldplug: 6 nodes incl. nested `snd/controlC0` with correct `dev_t`,
idempotent re-run, stale-node replacement; synthetic netlink uevent
injection: add → node created, change → logged only, remove → node gone,
SIGTERM → exit 0). **Full workspace: 37/37 tests pass, 0 warnings**
(`cargo build --release --workspace`), `cargo fmt --check` clean,
release `dracdev` 534 KB.

## 3. M3 — QEMU integration — DONE

Test image: Phase 1 rootfs + dracinit as `/init`, busybox applets, host
glibc 2.35 runtime libs in `/lib` + loader in `/lib64` (binaries are built
on the VPS host against host glibc; the Phase 1 sysroot glibc 2.44 is used
from Phase 3 — recorded as debt, not hidden), shipped unit files
(`dracdev`, `getty-console`, `getty-tty1`, `core.target`,
`multi-user.target`), test-only accounts (root password `dracos`,
passwordless user `drac`).

Scripts (new, `build/phase2/`): `build-rootfs-core.sh` (assembles +
packs `initramfs-core-6.18.65-dracos.cpio.gz`, 3.6 MB), `test-core-boot.py`
(QEMU driver: serial console on a unix socket, scripted login, 7
scenarios), `run-breakit.sh` (builds variant images + runs the suite).
QEMU: `-m 512 -net none -display none`, serial on unix socket.

### 3a. First break-it run found two real bugs (2026-11-24 16:37–16:45 UTC)

Run `breakit-20261124-163717.log`: 6 of 7 scenarios failed on exactly one
check each (killedchild on two). Both bugs were diagnosed from the serial
logs and fixed in this run; the re-run (§3b) passes everything.

**Bug 1 — `reboot(2)` FFI declared with the raw-syscall signature
(code bug, blocked every poweroff).** `crates/dracinit/src/sys.rs`
declared glibc's `reboot` as `reboot(magic1, magic2, cmd, arg)`, but
glibc's wrapper takes ONE argument (`int reboot(int howto)`) and supplies
the magic numbers itself. The first magic (`0xfee1dead`) landed in the
`howto` slot, the kernel saw an unknown command and returned EINVAL:
`dracinit: reboot(2) failed: Invalid argument (os error 22) — halting in
a loop`. Every scenario that powers off failed its final check; rescue
mode was affected the same way. Fix: declare the 1-arg glibc wrapper,
`do_reboot(cmd)` calls `reboot(cmd)`; the magic constants are removed
(glibc owns them now) with a comment recording why the 4-arg form is
wrong. The same class of error was checked for the other FFI decls
(`mount`, `open`, `ioctl`, `signal` — all match their glibc signatures).

**Bug 2 — killedchild scenario used SIGTERM (test bug, not code).**
`killall dracdev` sends SIGTERM; dracdev handles SIGTERM gracefully and
exits 0 (M2 design: SIGTERM/SIGINT → clean exit 0). dracinit logged
`dracdev.service exited cleanly (exit 0)` and — correctly, same as
systemd — did NOT restart a `Restart=on-failure` service that exited 0.
Fix: the scenario now uses `killall -9 dracdev` (SIGKILL, uncatchable),
which is what "killed service child" means as a crash test; the driver's
comment records the reasoning.

**Fix found alongside (previous run, uncommitted until now): signal
dispositions inherited by PID 1's children.** `dracinit` catches
SIGTERM/SIGINT and ignores SIGHUP/SIGPIPE; forked children inherited
those dispositions, so a service's SIGTERM handler was dracinit's
flag-setter — which the child never checks — and `stop_all`'s SIGTERM
(and `killall` from a shell) was a no-op. Fix: the forked child (and the
rescue shell) resets SIGTERM/SIGINT/SIGHUP/SIGPIPE to `SIG_DFL` before
`execve` (`default_signal()` in `sys.rs`). Committed with this report.

Also fixed this run: `run-breakit.sh`'s final echo used
`${fail:+FAIL}`, which prints "overall FAIL" even when `fail=0` — the
16:59 re-run log said "overall FAIL" above "RESULT: ALL SCENARIOS
PASS". Now a real conditional; exit code was already correct (0).

### 3b. Re-run after the fixes — ALL PASS (2026-11-24 16:56–16:59 UTC)

Rebuilt workspace on VPS (`cargo build --release --workspace`, exit 0,
0 warnings), host tests **37/37 pass, 0 fail, 2 ignored**,
`cargo fmt --check` clean; rootfs-core rebuilt 16:56 UTC (3,755,724
bytes); full suite in screen `dracos-m3-breakit`, log
`build/phase2/breakit-rerun.log`:

| Scenario | Checks | Result |
|---|---|---|
| main — boot, 3 services, `drac` login, `id`/`draclog`/`ps` checks, root login, SIGTERM → poweroff | 17/17 | **PASS** |
| wrongpass — root ×3 wrong passwords → 5 s delay → prompt returns → correct password logs in, poweroff | 13/13 | **PASS** |
| killedchild — SIGKILL dracdev → restart logged + back in `ps`, poweroff | 10/10 | **PASS** |
| corrupt-unit — garbage `dracdev.service` → logged + skipped, boots degraded with 2 services, login works | 9/9 | **PASS** |
| cycle — `getty-console` ↔ `dracdev` After cycle → error logged → rescue shell → exit powers off | 5/5 | **PASS** |
| missing-requires — `core.target Requires ghost.service` → error logged → rescue shell → exit powers off | 5/5 | **PASS** |
| bad-passwd — truncated `/etc/passwd` → draclogin reports account-database error, getty re-prompts, PID 1 alive | 3/3 | **PASS** |
| **Total** | **62/62** | **ALL PASS, 0 FAIL lines** |

Serial logs kept under `build/phase2/logs/` on the VPS
(`main/wrongpass/killedchild/corrupt-unit/cycle/missing-requires/
bad-passwd-20261124-16*.serial.log`).

## 4. Functional tests (gate) — ALL PASS

- Host workspace tests: **37/37 pass, 0 fail, 2 ignored**, 0 warnings,
  `cargo fmt --check` clean (VPS, 2026-11-24 ~16:55 UTC).
- QEMU integration (M3 re-run): **62/62 checks across 7 scenarios** —
  boot target `multi-user.target`, 3 services started in order
  (`dracdev` → `core.target` → both gettys), supervision loop entered,
  passwordless `drac` login (uid 1000), root login with password
  (uid 0), `draclog` reads the ring file, `/dev/tty1` exists after
  coldplug, both gettys running, SIGTERM to PID 1 → clean poweroff
  (QEMU exit 0) in every scenario that powers off.

Performance-budget check (plan §5Q, Core idle ≤ 80 MB RAM; cold boot
≤ 15 s): not re-measured numerically in M3 (the in-guest `free` check
from Phase 1 — 19 MB used at the shell — still stands as the baseline;
services add the five Rust binaries, ~3 MB on disk total). Re-measure
with a `free` check in the Phase 3 boot test.

## 5. Break-it pass (gate) — 7/7 PASS

Per §3b: corrupt unit file, dependency cycle, killed service child
(SIGKILL → restart policy), missing `Requires` unit, truncated
`/etc/passwd`, wrong password ×3, PID 1 SIGTERM → clean poweroff. In
every failure case the guest degrades or rescues as designed — no hang
(except the pre-fix reboot hang, now fixed and re-verified), no shell
where none should exist, PID 1 stays alive through the bad-passwd case,
and 0 QEMU processes are left afterwards.

## 6. Cybersecurity review (gate)

- **Credentials (test image only, documented):** root password `dracos`
  (SHA-512 `crypt`, generated at image build) + passwordless `drac` —
  test image only; real password policy is Phase 7 (PAM). Verified:
  `/etc/shadow` mode 0600, `/etc/passwd` 0644 in the staging rootfs;
  no password string appears in any serial log (grep clean); the
  password is not in the git tree (only in `build-rootfs-core.sh` as the
  test-image default, labelled as such).
- **Login:** `crypt(3)` verify with constant-time compare; locked
  accounts (`*`/`!`) refused; unknown user prompted once (no user
  enumeration by flow); 3 attempts + 5 s delay — all exercised by the
  wrongpass scenario (13/13).
- **Device manager:** `DEVNAME` validated (no absolute paths, no `..`,
  no empty components); `mknod` 0660, parents created, symlinks never
  followed, stale nodes replaced; malformed uevents are warnings, never
  a daemon crash (M2 unit + live tests).
- **PID 1 / supervision:** refuses to run as non-PID-1 (exit 2); restart
  rate limit (5 in 60 s) prevents respawn loops; unit parser rejects
  unknown sections and logs unknown keys (no silent misconfiguration);
  dependency cycles and missing `Requires` are fatal → rescue shell,
  never a half-booted system.
- **Isolation:** QEMU tests use `-net none` (Phase 1 debt closed — the
  default e1000 NIC is no longer attached in Phase 2 tests); no `-drive`,
  `-virtfs`, `-9p`, or host-device passthrough; no network services exist
  yet in Core.
- **Secrets scan:** no passwords/API keys in the git tree; only
  `.keys/dracos-repo-signing.key` (Phase 0, 600, gitignored) as before.
- **Carried debt (not gate-blockers for Phase 2):** KEXEC=y in the dev
  kernel config, unsigned kernel modules, audit subsystem disabled
  (Phase 1 debt, unchanged); services run as root in Phase 2
  (`dracdev` needs `mknod` privilege; `User=` support exists in the
  unit format but no service drops privileges yet — Phase 7 hardening);
  test rootfs uses host glibc 2.35, not sysroot 2.44 (switch in Phase 3);
  no socket activation / timers yet (Phase 5/6).
- No telemetry, no licensing/activation anywhere in the build.

## 7. Disk / environment at phase end

- VPS disk: **5.3 GB free (89% used)** — unchanged from the M2 check;
  kernel tree 1.9 GB kept (later out-of-tree module builds); variant
  initramfs images (~3.6 MB each × 4) kept on the VPS as test evidence.
  Disk remains the binding constraint; the Phase 0 cleanup question
  (nxtsOS/VPN/Android SDK) is still owner-gated and untouched.
- WireGuard verified untouched this run: wg0 UP 10.8.0.1/24, wg1 UP
  10.66.0.1/24 (checked via `ip link`/`ip -br addr`; `wg show` as the
  `ubuntu` user reports "Operation not permitted" — needs privilege, not
  a WireGuard fault).

## 8. Gate verdict

Build ✓ (workspace release, 0 warnings; rootfs-core packs cleanly) ·
Functional tests ✓ (host 37/37, QEMU 62/62) · Break-it ✓ (7/7
scenarios) · Security review ✓ (findings as debt above) · Report ✓ ·
Commit ✓ (see git log).

**Phase 2: DONE** — Core boots multi-user on x86_64 in QEMU: `dracinit`
as PID 1, services supervised, `draclog` journal, `dracdev` device
manager, getty/login on console + tty1, rescue mode. Next: Phase 3 —
`dracsh` + `drac-coreutils` (replace busybox shell/tools; link against
the Phase 1 sysroot glibc 2.44).
