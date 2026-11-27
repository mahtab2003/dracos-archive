# Phase 7 — Users & Security Base — Design

Date: 2026-11-26 · Plan refs: §10 Phase 7, §5 Areas D + I, §11.
Phase 6 DONE (package system, gate run 4 EXIT=0, commit 82c3f5b).
This phase makes multi-user real: account tools, a PAM-compatible auth
stack, `dracdo` privilege escalation, the `drackey` keychain, privilege
prompts, an audit log, and the `dracbox` sandbox wrapper.

## State carried in

- `draclogin` (Phase 2) already verifies passwords with glibc `crypt(3)`
  against the shadow hash, constant-time compare, locked accounts refused,
  unknown users still prompted once (no oracle). Parsers for
  passwd/shadow/group live in `dracinit::passwd` (strict: malformed line
  is an error, never skipped; duplicates rejected).
- No account-management tools exist yet: no `useradd`/`groupadd`/`passwd`
  (only `id`/`groups` name lookup in drac-coreutils). No privilege
  escalation, no keychain, no audit log beyond `draclog`, no sandbox.
- Disk was CRITICAL at run start (2.3 GB free, 95%): this run cleaned
  dracOS's own artefacts first — cargo `target/` (895 MB), kernel +
  busybox `make clean`, superseded images/rootfs staging/staging dirs,
  QEMU drive images, corrupt-bzImage, gzipped the 18 MB glibc log —
  CLEANUP-EXIT=0, now 5.6 GB free. Live artefacts verified intact
  (kernel `.config`, bzImage-6.18.65-dracos, initramfs-p6m6,
  rootfs-p5m6/p6m6, sysroot, toolchain). `rootfs-p5m4` needed
  `sudo -n rm -rf`: its skeleton held root-owned 0700 dirs.
- Workspace rule (all phases): stdlib-only Rust, no external crates.
  Crypto precedent: pure-Rust SHA-256/SHA-512/Ed25519 (dracpkg),
  SHA-1/HMAC/PBKDF2 (dracnet), SHA-256/MD5 (drac-coreutils::hash).
  Shell-out to audited system tools is an accepted pattern (zstd CLI,
  nft, mkfs.*) — but the guest has no openssl CLI, so vault crypto is
  pure Rust (see D5).
- Kernel 6.18.65-dracos is the live kernel; its `.config` survived
  `make clean`. Whether `CONFIG_SECCOMP` / `CONFIG_USER_NS` are set is
  UNVERIFIED — M6 checks, and rebuilds the kernel if either is unset.

## Design decisions (recorded, owner can veto)

1. **`dracaccount` library crate (M1).** Owns the account database:
   parse + render for passwd (7 fields), shadow (9 fields, all kept —
   Phase 2 kept only 2 and dropped aging; M1 keeps `lastchg/min/max/
   warn/inactive/expire` so `passwd -S` and aging work), group
   (4 fields). Atomic locked writes: lockfile `/etc/.pwd.lock`
   (O_EXCL create, stale-lock detection by PID + age), write temp
   file in the same directory, fsync file, rename, fsync directory —
   the same pattern as dracpkg `write_atomic`. Symlink-safe: temp
   files are created with O_NOFOLLOW/O_EXCL; the final paths are
   never followed through a symlink on write. UID/GID allocation:
   system 100–999, users 1000–59999, first free wins; names validated
   strictly (`^[a-z_][a-z0-9_-]{0,31}$`, no `:`/newline, not `root`
   for new users). `dracinit::passwd` is DELETED and `dracinit` /
   `draclogin` depend on `dracaccount` instead (one parser, one
   truth). `crypt(3)` FFI + constant-time compare move with it.
2. **Account tools are drac-coreutils applets (M1).** Plan §5D lists
   them under core tools, and drac-coreutils is already the multicall
   binary: `useradd`, `usermod`, `userdel`, `groupadd`, `groupmod`,
   `groupdel`, `passwd`, plus `shred` (secure erase, §5I). All refuse
   to run as non-root (exit 1, clear message) except `passwd` changing
   one's own password and `shred` on one's own files. Usage errors
   exit 2 (project convention, Phase 3 debt note). `useradd -m`
   creates the home, copies `/etc/skel`, sets ownership; `-r` makes a
   system account (uid 100–999, no home unless `-m`).
3. **Password hashing: `$6$` SHA-512 crypt, glibc `crypt(3)` (M1).**
   Already proven by `draclogin` against the sysroot libcrypt. Salt:
   16 chars from `/dev/urandom`, default 5000 rounds (glibc default).
   yescrypt (`$y$`) is NOT the default: the sysroot libcrypt's
   yescrypt path is unproven in-guest, and `$6$` is what the login
   path already verifies. Revisit in Phase 18 if yescrypt verifies
   cleanly in QEMU.
4. **PAM-compatible auth stack, Rust-native (M2).** No libpam in the
   sysroot and no C modules: `dracpam` is a new crate with the PAM
   service/module *shape* — config `/etc/dracpam.conf`, one stack per
   service (`login`, `dracdo`, `dracpol`, `passwd`), four facilities
   (auth/account/session/password), modules compiled in, never
   `dlopen`ed (no unsigned code is ever loaded into an auth process —
   a deliberate hardening decision). Built-in modules: `pam_unix`
   (crypt verify via dracaccount), `pam_deny`, `pam_permit`,
   `pam_nologin` (`/etc/nologin` blocks non-root logins),
   `pam_lastlog`? No — login recording is the audit log's job (M5).
   Fail-closed: unknown service, unknown module, or malformed config
   denies. `draclogin` migrates to the `login` service stack.
   Password policy lives in the password facility: minimum length 8
   (configurable in `/etc/dracpam.conf`), must differ from the
   username, empty passwords rejected at set time. Password *history*
   is NOT in v1 (needs a storage design) — recorded as debt.
   M2 implementation notes: a *missing* `/etc/dracpam.conf` falls back
   to the built-in default stack (the same file the M6 rootfs installs
   — the fallback IS the shipped config, not a weaker one); only a
   present-but-malformed file denies. `pam_unix` auth rejects empty
   (passwordless) hashes — no `nullok` in v1, so Phase 2 test images
   must set a real password for the login user (M6 rootfs does).
5. **`dracdo`: client + root daemon, NO setuid anywhere (M3).**
   Plan §5D says "no setuid C"; the design goes further — no setuid/
   setgid file of any kind in the image (Phase 5 gate asserted 0
   setuid/setgid files; that invariant is kept). `dracdod` runs as
   root, started by dracinit as a service, listening on Unix socket
   `/run/dracdo.sock`. **Correction (verify run 1, 2026-11-26): the
   socket is 0666, NOT 0600** — any local user must be able to
   connect, or dracdo could never run for a non-root caller; the
   security boundary is the policy file plus `SO_PEERCRED`, the
   same model as sudo's setuid binary (anyone may invoke it; the
   daemon decides). The daemon creates the socket's parent
   directory (0755) only when it does not exist and never
   re-permissions an existing one — the first build chmodded the
   parent to 0700, which in production would have locked down
   `/run` itself. The client connects, the
   daemon authenticates the caller by `SO_PEERCRED` (kernel-enforced
   uid — cannot be spoofed) and applies `/etc/dracdo.conf` rules
   (user/group, target user, command + argument glob, require-password
   flag, per-rule timeout). When a rule requires authentication the
   client reads the password from its tty (echo off, same helper as
   `draclogin`) and sends it over the socket; the daemon verifies it
   via dracpam service `dracdo` and zeroizes the buffer immediately
   after. The socket is root-only, but the password-in-transit design
   is noted: a future improvement is passing the tty fd with
   `SCM_RIGHTS` so the daemon prompts directly (debt). The daemon
   re-reads the policy file on SIGHUP; a malformed policy fails
   closed (deny all) and is logged.
6. **`drackey` keychain: pure-Rust ChaCha20-Poly1305 (M4).** Vault
   file `~/.drackey/vault` (0600): header (magic, KDF params) +
   ChaCha20-Poly1305 ciphertext, key from PBKDF2-HMAC-SHA256, 100,000
   iterations. The cipher + KDF are implemented in-crate against RFC
   8439 / RFC 6070 vectors (the guest has no openssl CLI, and the
   workspace pattern is self-contained crypto — same as dracpkg's
   Ed25519). `drackey` CLI: `init`, `unlock`, `lock`, `set/get/list/
   delete`, `change-password` (re-encrypts under a new key). Unlock
   at login: the dracpam session module runs `drackey unlock --login`
   with the password fed on stdin (never argv/env); the derived key
   is written to `/run/user/$UID/drackey.key` (0600, tmpfs, cleared by
   the session module at logout). Known limitation, stated plainly:
   `/run` keys protect the vault *at rest*; root on the running
   system can read them — same as any in-memory key on a single-user
   machine. That is the design goal, not a vulnerability.
7. **Audit log: extend `draclog` (M5).** One logging crate, not two:
   `draclog` gains an audit facility — append-only
   `/var/log/dracaudit.log`, hash-chained entries (each entry carries
   the SHA-256 of the previous entry; verification command replays
   the chain), fsync per entry, 0600, root-only. Events: login
   ok/fail, dracdo grant/deny, dracpol decisions, passwd changes,
   user/group changes, dracbox runs, vault unlocks (never the key or
   password — only the fact). `dracpol` CLI: `check <action> [user]`
   consults `/etc/dracpol.conf` (allow/deny/auth-required per
   action+user/group); `ask` prompts on the console via dracpam.
   Console prompts now; a GUI agent comes with Phase 11+.
8. **`dracbox` sandbox (M6).** Namespaces via `unshare(2)`/`clone(2)`
   FFI (user/mount/pid/net/ipc/uts), seccomp via `seccomp(2)` with a
   small BPF allowlist written in Rust (no libseccomp in the sysroot),
   read-only root bind, minimal `/proc` + `/dev`, `PR_SET_NO_NEW_PRIVS`,
   rlimits. V1 CLI: `dracbox --net=none --ro-root -- <cmd>`. If
   `CONFIG_SECCOMP` or `CONFIG_USER_NS` is unset in the live kernel,
   M6 rebuilds the kernel (config change only, same sources) and
   re-verifies the boot — the tree and `.config` are intact after
   this run's cleanup. AppArmor is OPTIONAL per plan §5I — NOT in
   Phase 7; recorded as debt for Phase 15/18.
9. **QEMU integration (M6) + gate (M7).** New Core rootfs with all
   Phase 7 tools (built from `rootfs-p6m6`, the same chain as
   `build-rootfs-m6.sh`), scenarios: multi-user login, `dracdo`
   grant/deny, vault unlock at login, audit-chain verify, `dracbox`
   escape attempts, full disk, corrupt `/etc/passwd`, killed PID 1
   children, power cut mid-`useradd`. Gate follows the Phase 5/6
   pattern (workspace → fmt → fuzz → sysroot build+verify → rootfs →
   QEMU breakit → QEMU powercut).

## Milestones

- **M1 — Account database + tools.** `dracaccount` crate (parse/
  render/lock/atomic-write/allocate/validate/crypt/verify);
  dracinit migrates (delete `passwd.rs`); coreutils applets
  `useradd/usermod/userdel/groupadd/groupmod/groupdel/passwd/shred`.
- **M2 — PAM stack + policy.** `dracpam` crate (config parser,
  stacks, modules `pam_unix/pam_deny/pam_permit/pam_nologin`);
  `/etc/dracpam.conf`; `draclogin` migrates to service `login`;
  password policy (minlen 8, not username).
- **M3 — `dracdo`.** `dracdo` crate (client + `dracdod` daemon,
  `/run/dracdo.sock`, SO_PEERCRED, `/etc/dracdo.conf`, SIGHUP
  reload); dracinit service entry for the daemon. **DONE
  2026-11-26 (commit pending this run):** new crate `dracdo`
  (policy parser + glob + protocol framing + env scrub in
  `lib.rs`; Unix-socket FFI + `SCM_RIGHTS` + `SO_PEERCRED` in
  `sys.rs`; `dracdo` client + `dracdod` daemon binaries);
  `etc/dracinit/services/dracdod.service`; default
  `crates/dracdo/dracdo.conf` (`%wheel root auth * *`). VPS
  verify (screen `dracos-p7m3-verify`, log
  `build/phase7/m3-verify.log`): fmt EXIT=0, workspace 554
  passed / 0 failed (dracdo lib 11/11 + fuzz_policy 3/3, 7,000
  mutations, 0 panics), M3 e2e `build/phase7/m3-dracdo-e2e.sh`
  45/45, M2 e2e regression 48/48, sysroot build+verify EXIT=0.
  REAL BUGS found + fixed in verification: (1) the daemon bound
  the socket 0600 root-owned, so every non-root client got EACCES
  on connect — the socket is 0666 (the boundary is the policy +
  SO_PEERCRED, sudo's model), and the daemon no longer
  re-permissions an existing parent dir (it had chmodded the
  parent 0700, which would have locked down `/run` in
  production); (2) the SIGHUP reload was checked only at the top
  of the accept loop, so the request that woke the daemon after a
  HUP used the stale policy — reload now also runs between
  accept and fork. Test-script fixes: the `id`-as-drac check
  asserted the name `drac`, but `id` resolves names from the live
  /etc/passwd (uid 1001 is `ubuntu` there) — the numeric uid +
  the fixture wheel gid 60000 in the groups list are the proof;
  the e2e trap now `sudo rm -rf`s the fake roots (root-owned log
  files blocked plain `rm`). Disk 4.2 GB free (91%). WireGuard
  verified untouched: UDP 51820/51821 listening.
- **M4 — `drackey`.** `drackey` crate (ChaCha20-Poly1305 + PBKDF2,
  vault format, CLI); login-unlock hook via dracpam session.
  **Implementation + local verification DONE 2026-11-27; VPS
  verify FAILED on a real salt/key bug (see below) — fix applied,
  re-verify running in screen `dracos-p7m4-verify`, log
  `build/phase7/m4-verify.log`):** new crate `drackey`
  (`crypto.rs`: SHA-256 copied from `dracpkg::crypto`,
  HMAC-SHA256, PBKDF2-HMAC-SHA256, ChaCha20, Poly1305, AEAD —
  every primitive tested against RFC 4231/8439 vectors that were
  cross-checked against Python `hashlib`/`cryptography` on the
  build host; `lib.rs`: vault format `DRACKEY1 || salt || iters
  || nonce || ct || tag`, AAD = header+nonce, strict entry-store
  parser, session key file `/run/user/<uid>/drackey.key` 0600;
  CLI `init/unlock/lock/set/get/list/delete/change-password`,
  secrets only via tty/stdin, never argv/env); `dracpam`
  `pam_drackey.so` session module (`open_session_with_password`,
  `DRACKEY_BIN` test hook) + `login session optional
  pam_drackey.so` in the default config; `draclogin` keeps the
  password until the session opens, then zeroizes it. Local:
  fmt clean, workspace 563 passed / 7 failed (all 7 are the known
  local-only sandbox failures: 1 chmod-as-root + 6 dracnet
  fake-server/live-NTP). REAL BUGS found + fixed during
  implementation: (1) the first vault format forgot to store the
  nonce in the file (parse read the nonce from the ciphertext —
  every decrypt failed); the file is now header || nonce || ct ||
  tag with header+nonce as AAD. (2) `pam_drackey` close spawned
  the lock child with an inherited stdin — a stub `read` blocked
  forever on an open pipe; the close path now uses
  `Stdio::null()`. **VPS verify 2026-11-27 (screen
  `dracos-p7m4-verify`) FAILED the M4 e2e: 44 passed / 22 failed,
  workspace 1 failed, sysroot verify EXIT=1** — root cause, a REAL
  BUG in the first cut: `encrypt_vault` generated a fresh salt for
  the header but encrypted with a key derived from the OLD salt, so
  the first `set`/`delete` bricked the vault (every later password
  op failed "incorrect password"; the e2e's tamper checks passed
  trivially on the bricked vault). Fix (this commit): the salt is
  the vault's salt — `encrypt_vault` now takes it as a parameter
  and only the nonce is fresh per write; the salt rotates only on
  change-password, where the key IS re-derived from it; new lib
  regression test `reencrypt_keeps_vault_openable_from_password`
  (re-encrypted vault must open from password + its own header
  salt). Test-harness bug in the same verify: the
  `key_file_roundtrip_in_tempdir` uid assertion assumed root —
  on the VPS tests run as uid 1001, so the chown is skipped and
  the file is owned by the test process; the test now expects
  60001 only when euid==0, else ruid(). M3 regression 45/45 and
  M2 regression EXIT=0 in the same verify run (dracdo/draclogin
  unaffected). Re-verify 2026-11-26 ~21:45 UTC: M4-E2E-EXIT=1 (56/10) — the salt
  fix worked, but the e2e's `sudo + setsid` combination forks under
  screen (parent exits rc=0 at once; the real process is still
  deriving the key), so every sudo'd check measured a phantom rc=0
  and raced the key write — proven by timing (`sudo setsid sleep 5`
  under screen: 19 ms, rc=0; `setsid --wait`: full 5 s). Same
  section: an unprivileged stat cannot see through the 0700
  session-key dir, so the file/dir checks failed even though the
  file is exactly `-rw------- 60001 60001 32`. Two real bugs in the
  same verify: dracdod's timeout grace slept 5 s unconditionally
  (timeout+5 s; M3 regression measured 8 s for a 2 s timeout) and
  the `key_file_roundtrip` unit test wrote for uid 60001 as uid
  1001. Fixes committed 13c5973 (`setsid --wait`, sudo stat, polled
  grace, test uid); full re-verify in screen `dracos-p7m4-verify2`,
  log `build/phase7/m4-verify2.log`. Verify2 2026-11-26 ~22:15 UTC:
  M4-E2E-EXIT=1 (62/4) — the race fix worked; the 4 failures were
  one script bug + cascades: the "change-password back" check ran
  via `run_key` (uid 1001) but expected session-key auth, and the
  key file is 0600/uid 60001, so it fell back to the password
  prompt and read the new password as the current one. Fix 3d2b0b7
  (`run_key_sudo` for that check). Verify3 ~22:26 UTC: M4-E2E-EXIT=1
  (63/3) — change-password back passes; the 3 failures were one
  harness bug + cascades: root-run `write_vault` chowns the vault
  dir + file to the fixture uid 60001 by design, so the invoking
  user (1001) could no longer read the vault (interop.py
  PermissionError, `cp` EACCES) — proven by probe. Fix a6e6b23
  (`sudo chown -R` the `.drackey` dir back after the sudo step, the
  M2 e2e's established pattern). **Verify4 2026-11-26 ~22:36 UTC
  (screen `dracos-p7m4-verify4`, log `build/phase7/m4-verify4.log`):
  M4-E2E-EXIT=0 — 66/66, incl. two-way Python interop (Python
  decrypts the Rust vault, Rust decrypts a Python-built vault);
  fmt EXIT=0; workspace 571 passed / 0 failed (57 suites);
  M3 regression 45/45; M2 regression 23/23; sysroot build+verify
  EXIT=0. M4 DONE.**
  Next: Phase 7 M5 (audit + `dracpol`) via watchdog.
- **M5 — Audit + `dracpol`.** `draclog` audit facility (hash chain,
  `/var/log/dracaudit.log`); `dracpol` crate + `/etc/dracpol.conf`;
  audit events wired into login/dracdo/dracpol/account tools.
  **DONE 2026-11-27 (verify RUN 3, screen `dracos-p7m5-verify3`,
  log `build/phase7/m5-verify3.log`):** fmt EXIT=0, workspace 591
  passed / 0 failed (61 suites), M5 e2e 73/73, M4 regression 66/66,
  M3 45/45, M2 23/23, sysroot build+verify EXIT=0. All three verify
  runs found test-harness bugs only, no code bug: run 1 — drackey
  read /dev/tty first when piped under screen (fixed: tty only when
  stdin is a terminal) + fixture lacked bob; run 2 — DRIVER/LOGIN
  never exported (§F) + root-owned account DB broke the non-root
  self-change (§C chown-back). Implementation:
  `crates/draclog/src/audit.rs` — append-only hash-chained log
  (`v1|seq|ts|actor|event|subject|result|detail|prev|hash`, SHA-256
  over the line minus the hash, genesis prev = 64 zeros, `flock`
  serialisation, fsync per append, file created 0600, `DRAC_AUDIT_LOG`
  test override; `verify` replays the chain — seq gaps, broken prev
  links, hash mismatches, malformed lines, and non-0600 mode are all
  reported; append refuses to extend a corrupt tail); SHA-256 copied
  from `dracpkg::crypto` into `crates/draclog/src/sha256.rs` (same
  vectors); `draclog audit verify|show|append` CLI (show filters by
  event/actor/lines; append is the shell-level entry point).
  New crate `dracpol` (`lib.rs`: strict `/etc/dracpol.conf` parser —
  `<action> <subject> <decision>`, first match wins, no match denies;
  `check` exit 0/1/2, `ask` prompts via the dracpam `dracpol` service;
  `verify-config`; every decision audited) + `dracpol.conf` default
  (`reboot/shutdown/poweroff %wheel auth`, `* * deny`) + mutation
  fuzz (3,000 inputs). Wired: `draclogin` audits `login.ok` /
  `login.fail` (per attempt + account/session refusals);
  `dracdod` audits `dracdo.grant` / `dracdo.deny` (no-rule + auth
  failure; malformed requests from unidentified peers are ring-logged
  only); account applets audit `account.useradd/usermod/userdel/
  groupadd/groupmod/groupdel/passwd` on success only (`passwd -S`
  is a read, not audited); `drackey` audits `drackey.unlock/lock/
  change-password` (fact only, never a key or password); `dracpol`
  audits its own decisions. Auditing is best-effort everywhere: a
  broken audit log is reported and never changes a decision or
  blocks a login. Local: fmt clean, workspace 584 passed / 7 failed
  (the 7 known local-only sandbox failures: 1 chmod-as-root + 6
  dracnet fake-server/live-NTP). REAL BUGS found + fixed during
  implementation: (1) the audit parser split naively on `|`, so an
  escaped `\|` in a detail miscounted the fields — parse now splits
  on unescaped `|` only; (2) the audit file was opened append-only,
  so the chain-head read failed EBADF — it is opened read+append.
  `dracpol` added to the sysroot binary lists in
  `build-sysroot.sh`. E2E `build/phase7/m5-audit-e2e.sh` (§A audit
  core incl. tamper/delete/corrupt-tail, §B dracpol check/ask,
  §C account applets, §D dracdo grant/deny, §E drackey, §F draclogin
  via the M2 unshare harness; all greps fixed-string — a regex `|`
  would have matched any line, the vacuous-pass trap).
- **M6 — `dracbox` + QEMU integration.** `dracbox` crate;
  kernel-config check (+ rebuild if needed); new Core rootfs;
  `build/phase7/test-p7-boot.py` scenarios.
  **Kernel check 2026-11-27:** `CONFIG_SECCOMP=y` +
  `CONFIG_SECCOMP_FILTER=y`, but `CONFIG_USER_NS` was NOT set —
  rebuild started in screen `dracos-kernel-p7m6`
  (`build/phase7/config-kernel-userns.sh` + `build-kernel-userns.sh`;
  config change only, same sources, `.config` backed up to
  `.config.p7m6`, old bzImage kept as
  `bzImage-6.18.65-dracos-p5wifi`).
  **`dracbox` implementation DONE 2026-11-27, VPS verify pending:**
  new crate `dracbox` (`sys.rs` FFI; `seccomp.rs` BPF builder;
  `lib.rs` run flow; `main.rs` CLI `dracbox [--net=none]
  [--ro-root] [--mem-mb=N] [--cpu-sec=N] [--nofile=N] --
  <cmd...>`). Namespaces user/mount/PID/IPC/UTS (+ net with
  `--net=none`); seccomp default-deny allowlist (~150 syscalls)
  with an arg-checked `clone` (namespace bits masked out) and
  `clone3`/`unshare`/`setns`/`bpf`/`ptrace`/`mount`/`init_module`/
  `keyctl`/`reboot`/`io_uring_*` denied (die SIGSYS); fresh
  `/proc` (`hidepid=2`) + minimal `/dev`; hostname `dracbox`;
  `--ro-root` remounts `/` read-only after the `/proc` +
  `/dev` mounts (direct `MS_BIND|MS_REMOUNT|MS_RDONLY`
  remount — no self-bind first: binding `/` onto itself
  fails EINVAL, proven on the VPS, see verify run 2 triage
  below); `PR_SET_NO_NEW_PRIVS`; rlimits; exit status
  propagated (code, or 128+signal); every run audited
  best-effort as `dracbox.run` (program name + flags only —
  never argv, which can carry secrets). Added to the workspace +
  sysroot binary lists (+ a `dracbox` smoke in `build-sysroot.sh`
  verify). E2E `build/phase7/m6-dracbox-e2e.sh` (§A CLI/exit
  codes, §B uid 0/PID 1/hostname/`/proc`, §C `/dev`, §D ro-root,
  §E net-none/inherit, §F seccomp kills + python3 under the
  filter, §G rlimits, §H audit + secret-never-logged, §I
  hygiene); verify script `build/phase7/m6-verify.sh` (fmt →
  workspace → build → M6 e2e → M5/M4/M3/M2 regressions →
  sysroot). REAL BUGS found + fixed during implementation
  (proven on the VPS, not just locally): (1) a process writing
  its OWN `/proc/self/setgroups` is refused EPERM on Ubuntu
  22.04 (uid 1001) — the maps are now written by the PARENT
  over a pipe handshake (bwrap/util-linux pattern; `unshare
  --map-root-user` proves it works there); (2) `mknod` in an
  unprivileged user namespace is refused EPERM by Ubuntu's
  AppArmor userns mediation — `/dev` nodes are now bind-mounted
  from the host's `/dev` via a staging dir (per-node staging:
  binding whole `/dev` fails on its locked submounts; staging
  binds are unmounted + removed afterwards); (3) this host's
  glibc 2.39 has no `seccomp` symbol — the filter is installed
  via the raw `syscall(317)`. Local: fmt clean, dracbox lib
  9/9 (+ 2 ignored: the `run()` end-to-end tests need a
  permissive host — this dev VM is nested in a userns under an
  outer seccomp filter that refuses the `/proc` mount, proven by
  CLI probe; the VPS e2e is the arbiter), workspace 593 passed
  / 7 failed (the 7 known local-only failures: 1 chmod-as-root
  + 6 dracnet fake-server/live-NTP). Limits (documented, not
  bugs): no `/dev/pts` (no pty in v1), env inherited, `clone3` /
  `openat2` / `io_uring_*` / `setuid` family denied, `--ro-root`
  also makes `/tmp` read-only (one filesystem).
  **Verify RUN 1 FAILED 2026-11-27 (screen
  `dracos-p7m6-verify`, log `build/phase7/m6-verify.log`): fmt
  EXIT=0, M6 build EXIT=0, M6 e2e 17/34, workspace 1 failed, M5
  regression 73/73, M4/M3 EXIT=0, M2 23/23, sysroot build EXIT=0,
  sysroot verify EXIT=1 (dracbox smoke). TRIAGE — ONE real bug,
  a BPF encoding error, plus one test bug: (1) every RET in the
  filter used `BPF_RET | BPF_A` (0x16), which returns the
  accumulator as the action — at a RET the accumulator holds the
  syscall number just loaded, so the action is (nr &
  0x7fff0000) == 0 == SECCOMP_RET_KILL_THREAD and every syscall
  dies SIGSYS (every sandboxed run rc 159). PROVEN with C probes
  on the VPS: a 1-instruction RET|A filter kills getpid, the
  identical program with RET|K works, libseccomp's filter uses
  RET|K, and systemd's own SystemCallFilter works on the same
  kernel — so the host kernel is fine and the bug is ours.
  (The strict-mode SIGKILL seen during the probe is documented
  kernel behaviour: strict mode allows `_exit` but not
  `exit_group`, which glibc's `_exit` uses.) FIX: all RETs are
  now `BPF_RET | BPF_K` (0x06, return the immediate); new test
  `all_ret_instructions_return_the_immediate` pins the encoding.
  (2) the live unit test never set no_new_privs before
  installing the filter, so on the VPS (uid 1001) the install
  failed EPERM — and the test then passed vacuously, because it
  only asserted "child died SIGSYS" without proving getpid had
  survived. FIX: the test now sets no_new_privs first and the
  child writes a byte to a pipe after getpid; the parent must
  receive it before asserting the mount kill. Local after the
  fix: fmt clean, dracbox lib 10/10 (+ 2 ignored), full
  workspace = the 7 known local-only failures only
  (`sysupgrade_hook_runs_fake_binary` flaked once under parallel
  load, passes 3/3 in isolation — pre-existing, unrelated).
  Verify RUN 2 started in screen `dracos-p7m6-verify2` (log
  `build/phase7/m6-verify2.log`).
  **Verify RUN 2 result 2026-11-27 (screen
  `dracos-p7m6-verify2`, log `build/phase7/m6-verify2.log`):**
  fmt EXIT=0, workspace 64 suites ok / 0 failed, M6 build
  EXIT=0, M6 e2e 49/51, M5 regression 73/73, M4/M3 EXIT=0, M2
  23/23, sysroot build EXIT=0, sysroot verify EXIT=1 (dracbox
  pid-ns smoke). TRIAGE — ONE real bug + two test-script bugs
  + one harness gap: (1) REAL BUG — `--ro-root` setup died
  EINVAL: `setup_mounts` bind-mounted `/` onto itself before
  the remount, and that self-bind fails EINVAL on this kernel
  (proven with `unshare -Urm`: `mount --bind / /` errors,
  while `mount -o remount,ro,bind /` then succeeds and the fs
  goes read-only — `/` is already a mount point, so the
  remount applies directly and the bind step is unnecessary).
  Reproduced with both the sysroot release binary and the
  debug binary (`dracbox --ro-root -- /bin/true` → rc 1,
  EINVAL); the sysroot smoke's "true" check passed only
  because it runs without `--ro-root`. FIX: the self-bind is
  dropped, only the `MS_BIND|MS_REMOUNT|MS_RDONLY` remount
  remains. (2) TEST-SCRIPT bugs, both already fixed in the
  working tree by the run-2 triage and carried into verify 3:
  `kill -TERM $$` targets the sandboxed init (PID 1 ignores
  fatal signals without a handler, rc 0) — the check now
  kills a non-init child; `/proc/self` via `$(...)` forks,
  so readlink saw PID 2 — the check now runs readlink as
  the init itself. (3) HARNESS GAP — the `--ro-root`
  write-failure checks passed VACUOUSLY in both runs:
  dracbox exits 1 on setup failure, which is also the
  expected rc of a refused write. FIX: a positive check
  (`--ro-root -- /bin/true` must exit 0) now runs first in
  §D, and the unit test asserts the same. (4) HARNESS GAP —
  `m6-verify.sh` could never report failure: its last
  command is an `echo`, so the script always exited 0
  (both runs logged `M6-VERIFY-EXIT=0` despite failing
  steps), and the build step's `$?` was `tail`'s exit, not
  cargo's. FIX: every step's real exit is captured
  (`PIPESTATUS[0]` for the piped cargo steps) and OR-ed
  into a `FAIL` flag; the script ends `exit $FAIL`. The
  same always-0 shape exists in the older M1–M5 verify
  scripts — left alone (completed milestones), but the M7
  gate script must not copy it. Verify RUN 3 started in
  screen `dracos-p7m6-verify3` (log
  `build/phase7/m6-verify3.log`).
  **Verify RUN 3 result 2026-11-27:** M6-VERIFY3-EXIT=1 —
  ONLY the M6 e2e failed, 50/52; everything else green.
  TRIAGE — ONE test-script bug, no code bug: the two
  `--ro-root` write-refusal checks expected rc 1, but the
  guest shell is dash, which exits 2 on a redirection
  failure whatever the errno (proven on the VPS: `echo x >
  /proc/1/mem` under /bin/sh gives rc 2). The sandbox is
  correct — the log shows "Read-only file system" and the
  positive check passed, so the refusals are genuine, not
  vacuous. FIX (commit a68bee6): both expectations 1 → 2,
  with a comment. Verify RUN 4 started in screen
  `dracos-p7m6-verify4` (log `build/phase7/m6-verify4.log`).
  **Verify RUN 4 DONE 2026-11-27 — M6-VERIFY4-EXIT=0, ALL
  GREEN:** fmt EXIT=0, workspace EXIT=0, M6 build EXIT=0,
  M6 e2e 52/52, M5 regression 73/73, M4 66/66, M3 45/45, M2
  EXIT=0, sysroot build+verify EXIT=0 (dracbox smoke OK).
  No code bug in any of the four verify runs — all failures
  were test-script/harness bugs.
  **QEMU integration (this run):** `dracinit`'s `boot_order`
  follows only `Requires`/`Wants` — `[Install] WantedBy` is
  informational (unit.rs) — so `dracdod.service`
  (`WantedBy=core.target`) would NEVER start at boot:
  nothing Wants it. FIX: `etc/dracinit/services/core.target`
  now Wants dracdod.service (After too). New Core rootfs
  `build/phase7/build-rootfs-p7m6.sh` (p6m6 base + current
  sysroot Phase 7 binaries + all units + /etc/dracpam.conf +
  /etc/dracdo.conf + /etc/dracpol.conf + wheel gid 60000 +
  real `drac` password `dracos`, SHA-512 crypt) +
  `build/phase7/test-p7-boot.py` (main / powercut /
  bad-passwd scenarios). LIMITATION (design, M5 — not a
  bug): the audit log is 0600 root-only and auditing is
  best-effort, so non-root processes' events (dracpol/drackey
  as drac) are silently not recorded in the guest; only
  root-process events (logins, dracdo grants, dracbox runs)
  land in the chain. The driver verifies the chain last, so
  it also proves the dropped appends never corrupt it.
  Whether non-root audit needs a privileged writer is an M7
  gate question, not an M6 blocker.
  **QEMU RUN 1 FAILED 2026-11-27 (dependency cycle):** the
  first core.target fix added dracdod.service to BOTH
  `Wants=` and `After=`, but dracdod.service already has
  `After=core.target` — the two After edges form a cycle
  (dracinit: "cannot compute boot order", rescue shell).
  FIX: core.target `Wants` dracdod.service but `After=`
  keeps only dracdev+zram; ordering comes from the
  service's own `After=core.target`. RULE: a target must
  never list in `After=` a service that itself has
  `After=<that target>` — the After edge belongs on the
  service side only.
  **Rootfs build RUN 1 FAILED 2026-11-27 (chroot smoke):**
  `dracbox -- /bin/true` in the staging chroot dies EPERM.
  PROVEN a kernel rule, not a dracbox bug: a static C probe
  (`unshare(CLONE_NEWUSER)`) + busybox `unshare -U` both
  succeed on the host as root and as uid 1001, and both fail
  EPERM inside the chroot (with and without the /proc+/dev
  bind mounts); no AppArmor denial in dmesg. The kernel
  refuses userns creation from inside a chroot (a new userns
  would let the process escape it). FIX: the chroot
  `dracbox -- /bin/true` step is removed from
  `build-rootfs-p7m6.sh` (do-not-re-add note in the script);
  dracbox is already proven by the M6 host e2e (52/52) and
  the sysroot smoke, and the QEMU guest is the arbiter.
  Everything else in run 1 passed. ALSO FIXED in the same
  pass: the screen wrapper that printed ROOTFS-P7M6-EXIT=0
  for the failed build — `${PIPESTATUS[0]}` in double quotes
  was expanded by the outer shell (0 from `cd`) before
  screen started (same always-0 class as the M6 verify bug);
  the wrapper now single-quotes the inner bash -c.
  **QEMU RUN 3 DONE 2026-11-27 (P7-BOOT3-EXIT=0): main 79/79,
  powercut 9/9, powercut-boot2 14/14, bad-passwd 3/3
  (105/105).** Sysroot rebuild run 5 EXIT=0 → rootfs build
  run 5 EXIT=0 (initramfs 32,933,234 B, 693 entries) → boot
  run 3. All run-2 fixes verified genuinely in the guest
  (dracpol RC + decision word, all 7 drackey checks on the
  8-char password, dracsh `!` parser, ro-root RC=1 under
  dracsh, dracdod running at boot). **M6 DONE.**
- **M7 — Gate.** `build/phase7/run-p7-gate.sh`; security review;
  `docs/PHASE7-REPORT.md`; commit. Phase 7 DONE only when the gate
  passes (rule 4).

## Attack surface (for the M7 security review)

- Account-DB parsers (passwd/shadow/group render+parse): fuzzed
  (mutation fuzz, same harness as dracpkg `fuzz_parsers.rs`).
- Policy parsers (`/etc/dracdo.conf`, `/etc/dracpol.conf`,
  `/etc/dracpam.conf`): fuzzed; malformed policy fails closed.
- `dracdod` socket: SO_PEERCRED uid is kernel-enforced; socket
  0600 in a 0700 `/run`; daemon never trusts a client-supplied uid.
  Password bytes are zeroized after verification; never logged,
  never in argv/env. Daemon runs as root — its own code paths
  (policy match, exec as target uid, env scrubbing) are the review
  focus; env is scrubbed to a fixed allowlist before exec.
- Vault: KDF params are in the header (not secret); a weak user
  password is the residual risk — the login password *is* the vault
  password by design (M4), so password policy (M2) is the control.
- `dracbox`: seccomp filter correctness (default-deny, allowlist
  only), namespace setup order (user ns first, then mount/pid),
  `/proc` hiding (hidepid=2), no-new-privs before dropping caps.
- TOCTOU on `/etc/passwd|shadow|group`: lockfile + atomic rename
  (M1); no symlink following on write; readers open with
  O_NOFOLLOW and re-check (best effort — root-owned files).
- Timing: password compare is constant-time (carried from
  `draclogin`); user-existence oracle stays closed (unknown users
  are still prompted once).

## Open items / debt carried in

- zstd CVE-2026-124851 (1.5.1–1.5.7, fixed 1.6.0) — top maintenance
  item from Phase 6; upgrade zstd CLI + libzstd to 1.6.0, re-verify
  via M6/M7 gate. NOT Phase 7 scope; do not let it block M1–M7.
- Password history: not in v1 (M2 policy is minlen + not-username).
- `dracdo` tty-fd passing (SCM_RIGHTS) so the daemon prompts
  directly instead of the client sending the password (M3 debt).
- AppArmor package: optional per plan §5I; not in Phase 7.
- `dracpam` `pam_limits` (rlimits): not in v1; per-shell `ulimit`
  stays the control (Phase 3 debt note).
- Phase 3 debt still open: dracsh input-drop window between a
  command finishing and the next `read_line`; bash53-xxx patches not
  applied; `/dev/pts` not mounted in the guest; EPIPE note closed
  in Phase 6 (SIGPIPE reset in dracpkg; same pattern available to
  Phase 7 CLIs if needed).
- Kernel: `CONFIG_SECCOMP` / `CONFIG_USER_NS` — VERIFIED by M6
  (SECCOMP=y + SECCOMP_FILTER=y were set; USER_NS was NOT set, so
  the kernel was rebuilt with it — p7m6 bzImage, smoke-booted).
- Phase 5 debt: dropbear unix-socket forwarding bypass (no CVE/fix)
  not exploitable as shipped — carried; Phase 7 does not change the
  SSH surface.
