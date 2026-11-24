# dracOS Phase 2 — Core system design

Date: 2026-11-24 · Status: **Phase 2 DONE** (M1 + M2 + M3, gate passed — report docs/PHASE2-REPORT.md); Phase 3 next (dracsh + drac-coreutils)
Plan refs: §5 Area C (init & services), §10 Phase 2, §11 (testing & break-it).

## Goal
Core boots **multi-user on x86_64 in QEMU**: `dracinit` as PID 1, services
supervised, `draclog` journal-style logging, `dracdev` device manager,
getty/login on console + tty1, rescue mode. Busybox stays as the interim
shell/tools until Phase 3 (`dracsh`/`drac-coreutils`).

## Components

### `draclog` (library crate + `draclog` reader binary)
- One structured text record per line, written to `/run/draclog/dracinit.log`
  (ring file, 1 MiB cap, oldest lines dropped) and optionally echoed to the
  console:
  `2026-11-24T14:52:00.123456Z [INFO] dracinit: mounted /proc`
- Fields: RFC 3339 UTC timestamp (from `CLOCK_REALTIME`; no timezone DB in
  Core), level (`DEBUG|INFO|WARN|ERROR`), unit name, message.
- No external crates. The reader binary supports `--unit <name>`,
  `--level <level>`, `--follow`, `--lines <n>`; it parses the same format it
  writes (round-trip tested).

### `dracinit` (PID 1)
- **Startup:** if PID != 1, refuse (exit 2 — it must never run as a normal
  process; this is also the host-test guard). Mount `/proc` and `/sys`
  (devtmpfs is already mounted by the kernel, `DEVTMPFS_MOUNT=y`).
  Open `/dev/console` as stdin/stdout/stderr.
- **Kernel cmdline:** parsed from `/proc/cmdline`. Recognised keys:
  `dracos.target=<name>` (default `multi-user.target`),
  `dracos.rescue=1` / `single` / `1` → rescue mode,
  `dracos.log=<level>` (console log level, default INFO).
- **Units:** `/etc/dracinit/services/*.service` + `*.target`, INI format,
  systemd-unit **subset** (plan Area C):
  - `[Unit]`: `Description`, `After` (space-separated), `Wants`, `Requires`.
  - `[Service]`: `Type=simple|oneshot`, `ExecStart` (one command, shell-like
    word splitting with single/double quotes), `ExecStop`, `Restart=no|
    on-failure|always`, `RestartSec`, `User`, `Group`,
    `Environment=KEY=VAL` (repeatable), `WorkingDirectory`,
    `StandardOutput=journal|console|null`, `TimeoutStopSec`.
  - `[Install]`: `WantedBy=<target>` (informational in Phase 2; targets pull
    services in via their own `Wants` lists).
  - Anything outside the subset is a parse error, not silently ignored —
    unknown keys are logged as WARN and kept as debt, unknown sections are
    errors.
- **Ordering:** topological sort over `After` edges within the target's
  transitive `Wants`/`Requires` closure. A dependency cycle is a fatal boot
  error (log + rescue shell). Missing `Requires` target is fatal; missing
  `Wants` entry is a WARN and skipped.
- **Supervision:** each service is forked (own session via `setsid`),
  stdio wired per `StandardOutput`. `dracinit` reaps with
  `waitpid(-1, WNOHANG)` in its main loop, tracks exit status, and restarts
  per policy (`on-failure`: non-zero exit or signal; `always`: any exit;
  `RestartSec` delay between attempts, max 5 restarts in 60 s then the
  service is marked failed and left stopped — no infinite respawn loop).
  **Signal reset (M3 fix, 2026-11-24):** the forked child resets
  SIGTERM/SIGINT/SIGHUP/SIGPIPE to `SIG_DFL` before `execve` — PID 1's
  own dispositions are inherited across `fork`, and without the reset a
  service's SIGTERM handler is dracinit's flag-setter, which the child
  never checks, so `stop_all`'s SIGTERM (and `killall` from a shell) was
  a no-op and shutdown waited out the full `TimeoutStopSec` per service.
  The rescue shell fork resets the same four signals.
- **Shutdown:** SIGTERM/SIGINT → stop services in reverse start order
  (SIGTERM, wait `TimeoutStopSec`, SIGKILL), `sync`, then `reboot(2)`:
  `RB_POWER_OFF` on SIGTERM from `poweroff` semantics, `RB_AUTOBOOT` on
  SIGINT/`reboot`. `dracinit` also handles `SIGCHLD` reaping of orphans.
- **Rescue mode:** no services; single root shell (`/bin/sh`) on the
  console with a banner. Entered from cmdline, or if the default target
  fails to load, or if PID 1's own setup fails.
- **Watchdog (subset):** `dracinit` touches `/dev/watchdog` if present
  (Phase 2: open + periodic keepalive only; no hardware watchdog on QEMU).

### `dracgetty` / `draclogin`
- `dracgetty <tty>`: opens `/dev/<tty>`, prints `/etc/issue`, prompts
  `dracos login: `, reads a username, execs `draclogin <user>`.
- `draclogin <user>`: parses `/etc/passwd` and `/etc/shadow` directly
  (no NSS in Core). Password check via glibc `crypt(3)` (`libcrypt`) against
  the shadow hash; empty password field = login without password only if the
  account has no password set **and** the tty is the serial console in the
  test image (documented, Phase 7 PAM replaces this). `*`/`!` locked accounts
  are refused. On success: `setgid`/`setuid`, `chdir($HOME)`, set `USER`,
  `HOME`, `SHELL`, `PATH`, exec the shell. Three failed attempts → 5 s delay
  then exit (getty respawns per its `Restart=always` unit).
- Root login on the serial console is allowed in Phase 2 test images only;
  production policy (Phase 7) restricts it.

### `dracdev` (M2 — DONE 2026-11-24, code + host/live tests; QEMU integration is M3)
- Coldplug: scans `/sys/dev/{char,block}` for `major:minor` entries, reads
  each device's `uevent` file for `DEVNAME`, `mknod`s missing nodes in
  `/dev` (0660, parents created). Scans `/sys/dev` only, not `/sys/class`:
  every device with a `dev_t` appears under `/sys/dev`; class entries
  without a `dev` file need no node.
- Hotplug: `NETLINK_KOBJECT_UEVENT` listener (bound to group 1),
  `add`/`remove` → create/remove nodes; `change` → logged only.
  Malformed uevents are warnings, never a daemon crash. A `DEVNAME` is
  validated before use (no absolute paths, no `..`, no empty components).
  An existing node with the right type + `dev_t` is left alone; a stale
  node is replaced (never follows symlinks).
- Runs as a `dracinit` service (`etc/dracinit/services/dracdev.service`,
  `Type=simple`, `Restart=on-failure`, `WantedBy=core.target`);
  `core.target` pulls it in. Binary path `/sbin/dracdev` (matches the
  `dracinit` unit-test fixture). `--coldplug-only` mode for one-shot use.
- Tests on VPS: **10/10 lib unit tests** (uevent parse, makedev round-trip,
  DEVNAME validation, coldplug skip/missing-sysfs) + **2/2 live tests under
  sudo** (real `mknod` coldplug: 6 nodes incl. nested `snd/controlC0`,
  idempotent re-run, stale-node replacement; synthetic netlink uevent
  injection: add → node created, change → logged only, remove → node
  gone, SIGTERM → clean exit 0). Release binary 534 KB, 0 warnings,
  workspace `cargo fmt --check` clean on the VPS toolchain.
- Correction found during M2: M1's "rustfmt clean" claim was wrong —
  `rustfmt` was never installed on the VPS (component added this run,
  1.11.0-stable) and the build toolchain flagged 55 diff hunks in
  `dracinit`/`draclog`. Fixed with `cargo fmt` this run; whole workspace
  now fmt-clean on the VPS toolchain. `Cargo.lock` committed this run
  (reproducible builds).

## Targets
- `core.target`: `dracdev.service`, `draclog` (implicit — PID 1 logs
  directly), `sysinit` ordering only.
- `multi-user.target`: `Wants=core.target getty-tty1.service
  getty-console.service`; `After=core.target`.
- `rescue.target`: no services; emergency shell.
- GUI/TUI/server targets arrive in their phases (11/8/15) as new target
  files; the mechanism is already generic.

## Test images (M3)
- Phase 1 rootfs + dracinit as `/init`, busybox applets, host glibc 2.35
  runtime libs copied into `/lib` (binaries are built on the VPS host
  against host glibc; the Phase 1 sysroot glibc 2.44 is used from Phase 3
  once dracsh/coreutils link against it — recorded as debt, not hidden).
- QEMU serial-console boot test: banner → services start in order →
  getty prompt on ttyS0 → scripted login via serial pty → `poweroff`.
- Break-it (per plan §11): corrupt unit file, dependency cycle, killed
  service child, missing `Requires` unit, truncated
  `/etc/passwd`, wrong password ×3, PID 1 SIGTERM → clean poweroff.
  M3 findings (2026-11-24, fixed + re-verified): (1) `reboot(2)` FFI
  must use glibc's 1-arg wrapper — the raw 4-arg syscall signature
  returns EINVAL and hangs every shutdown; (2) a crash test must use
  SIGKILL — dracdev handles SIGTERM gracefully (exit 0), which
  `Restart=on-failure` correctly treats as a clean stop.

## Non-goals for Phase 2
- No socket activation, no timers (plan Area C lists them; they land as
  `dracinit` extensions in Phase 5/6 — recorded as debt).
- No PAM (Phase 7). No `dracsh` (Phase 3). No networking services (Phase 5).
- No multi-arch: x86_64 only in Phase 2; other arches in Phase 10.

## Debt carried into Phase 2
- Phase 1: KEXEC=y, unsigned modules, QEMU default NIC in boot tests
  (add `-net none` in Phase 2 boot scripts), audit disabled.
- `dracinit` has no socket activation / timers yet (see Non-goals).
- Rootfs test images use host glibc 2.35 libs, not the Phase 1 sysroot 2.44.
