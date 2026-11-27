# Phase 7 — Users & Security Base Complete Report

Date: 2026-11-27 · Kernel 6.18.65-dracos #5 · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §5, §10 Phase 7, §11 (testing & break-it).
Design: `docs/PHASE7-DESIGN.md`.

Phase 7 gives dracOS its users and security base: account
management applets, a PAM stack, a root privilege daemon with no
setuid anywhere, an encrypted per-user keychain, a hash-chained
audit log with a policy engine, and a user-namespace sandbox —
all integrated into a bootable image and proven in QEMU. The M7
gate ran five times and passed clean on run 5 (P7-GATE-EXIT=0,
every step EXIT=0).

## 1. M1 — account applets — DONE 2026-11-26

`dracaccount` crate + applets (`useradd`, `userdel`, `usermod`,
`groupadd`, `groupdel`, `groupmod`, `passwd`, `chage`-style
policy): strict passwd/shadow/group parsers, atomic rewrites
with `.pwd.lock`, SHA-512 crypt passwords, locked-by-default
fresh accounts, minimum-length policy (default 8). VPS: M1 e2e
`build/phase7/m1-account-e2e.sh` 48/48; host tests 26/26 (M1) and
37/37 workspace at the time. Fixes in verification: glibc
`reboot()` FFI signature, killed-child SIGKILL scenario, and
`rustfmt` was never installed on the VPS (installed 1.11.0, ran
`cargo fmt` over the workspace) — an earlier "rustfmt clean"
claim was wrong and is corrected here.

## 2. M2 — PAM stack + policy — DONE 2026-11-26

New crate `dracpam`: config parser for `/etc/dracpam.conf`,
per-service stacks (`login`/`dracdo`/`dracpol`/`passwd`) across
auth/account/session/password facilities, controls
required/requisite/sufficient/optional with standard semantics,
modules compiled in, never dlopen'ed (`pam_unix`/`pam_deny`/
`pam_permit`/`pam_nologin`). `draclogin` migrated to the `login`
service (auth → account → session; unknown user prompted once,
no oracle; 3 attempts + 5 s delay kept); `passwd` migrated to
the `passwd` service password facility (auth proves the current
password for a non-root self-change; `minlen=` from config,
default 8, not-username, empty rejected at set time).
BEHAVIOUR CHANGE: `pam_unix` auth rejects empty (passwordless)
hashes — no `nullok` in v1; Phase 2 test images used passwordless
`drac`, so the M6 rootfs sets a real password for the guest user.
Missing `/etc/dracpam.conf` falls back to the built-in default;
present-but-malformed fails closed. VPS: fmt EXIT=0, 0 warnings,
workspace 540 passed / 0 failed (48 suites, incl. dracpam lib
10/10 + fuzz_config 2/2, 3,000 + 1,000 mutations, 0 panics),
M1 regression 48/48, M2 e2e `build/phase7/m2-pam-e2e.sh` 23/23
(pty-driven passwd self-change/root-set/policy/minlen=12/
malformed-config + draclogin via `unshare -m` bind-mounted fake
/etc), sysroot build+verify EXIT=0. All three verify runs'
failures were test-script bugs (fixture uid collision with VPS
uid 1001; root-run `passwd` rewriting shadow root-owned and
unlocking a locked account — proven by probe; shells that do not
exist on the host making negative checks vacuous), no code bug.

## 3. M3 — `dracdo` client + root daemon — DONE 2026-11-26

New crate `dracdo`: policy parser for `/etc/dracdo.conf`
(user/`%group` subjects, target user or `*`, `auth`/`nopass`,
`timeout=N`, absolute-path command or `*`, argument globs with
trailing-`*` swallowing the rest, first match wins); protocol
framing + env scrub in `lib.rs`; Unix-socket FFI + `SCM_RIGHTS`
stdio passing + `SO_PEERCRED` in `sys.rs`; `dracdo` client +
`dracdod` daemon binaries. `dracdod` runs as root (dracinit
service `etc/dracinit/services/dracdod.service`), one handler
child per connection, caller identity from the kernel only, auth
via the dracpam `dracdo` service (3 attempts, password zeroized
after verify, never logged), exec as the target user
(setgroups/setgid/setuid, scrubbed env: allowlisted
TERM/LANG/LC_* + HOME/USER/LOGNAME/SHELL/fixed PATH +
DRACDO_USER), per-rule timeout (SIGTERM, 5 s grace, SIGKILL,
client exits 124), SIGHUP policy reload (reload runs between
accept and fork, so the next request already uses the new
policy). Default policy `crates/dracdo/dracdo.conf`:
`%wheel root auth * *`. VPS: fmt EXIT=0, workspace 554 passed /
0 failed (dracdo lib 11/11 + fuzz_policy 3/3, 7,000 mutations,
0 panics), M3 e2e `build/phase7/m3-dracdo-e2e.sh` 45/45
(nopass/auth grants, wheel-group rule, glob mismatch +
unknown-target denials, exit-status/timeout propagation 127/124,
env scrub, SIGHUP reload to empty/malformed/restored policy,
malformed-policy startup refusal, missing-policy deny-all
startup, socket 0666), M2 regression 48/48, sysroot
build+verify EXIT=0. REAL BUGS found + fixed in verification:
(1) socket bound 0600 root-owned — every non-root client got
EACCES on connect (run 1: 25/44, most other failures vacuous);
socket is 0666, the boundary is the policy + SO_PEERCRED (sudo's
model); the daemon also chmodded the socket's parent dir 0700,
which in production would have locked down `/run` — it now
creates a missing parent 0755 and never re-permissions an
existing one; design doc decision 5 corrected. (2) SIGHUP reload
checked only at the top of the accept loop, so the request that
woke the daemon after a HUP used the stale policy — reload now
also runs between accept and fork.

## 4. M4 — `drackey` keychain — DONE 2026-11-26

New crate `drackey`: per-user vault
`~/.drackey/vault` (0600, dir 0700), PBKDF2-HMAC-SHA256
(100,000 iterations, 16-byte salt) + ChaCha20-Poly1305 AEAD
(RFC 8439, 12-byte nonce, 16-byte tag), both implemented in-crate
with no external crypto crates; session key file (0600, 32
bytes, refreshed on change-password, removed on lock);
`init`/`unlock`/`lock`/`set`/`get`/`delete`/`change-password`
CLI; wrong password refused; tampered salt/nonce/ciphertext/tag
refused (authenticated decryption fails). VPS verify4 (screen
`dracos-p7m4-verify4`): fmt EXIT=0, workspace 571 passed /
0 failed (57 suites), M4 e2e `build/phase7/m4-drackey-e2e.sh`
66/66 (incl. two-way Python interop: Python decrypts the Rust
vault, Rust decrypts a Python-built vault; session-key refresh
after change-password genuinely exercised), M3 regression 45/45,
M2 regression 23/23, sysroot build+verify EXIT=0. Verify history
— all four runs' failures were harness bugs, no drackey code bug:
verify1 56/66 (setsid race under screen + session-key stat
EACCES + `dracdod` timeout burning the full 5 s grace
unconditionally + a unit test writing for uid 60001 as uid
1001); verify2 62/66 (one check missed `run_key_sudo`, so the
session-key path fell back to a password prompt); verify3 63/66
(root-run change-password chowned the vault dir to the fixture
uid, locking the invoking user out — fixed with the M2 `chown
-R` pattern); verify4 66/66. REAL BUG found in implementation:
re-encryption used a fresh salt while the key was derived from
the old salt, bricking the vault on the first `set` — regression
test `reencrypt_keeps_vault_openable_from_password` added.

## 5. M5 — audit log + `dracpol` — DONE 2026-11-26

`draclog` audit facility: hash-chained append-only
`/var/log/dracaudit.log`
(`v1|seq|ts|actor|event|subject|result|detail|prev|hash`,
SHA-256 copied from dracpkg, flock + fsync per append, 0600,
`DRAC_AUDIT_LOG` override; `verify` replays the chain — seq
gaps, broken prev links, hash mismatches, malformed lines,
non-0600 mode all reported; append refuses a corrupt tail) +
`draclog audit verify|show|append` CLI. New crate `dracpol`
(`/etc/dracpol.conf`: first match wins, no match denies;
`check` exit 0/1/2, `ask` via dracpam `dracpol` service,
`verify-config`; every decision audited) + default config
(`reboot/shutdown/poweroff %wheel auth`, `* * deny`) +
fuzz_config (3,000 inputs). Wired: `draclogin` `login.ok/fail`,
`dracdod` `dracdo.grant/deny`, account applets on success only,
`drackey` unlock/lock/change-password; best-effort everywhere
(a broken audit log never blocks a login). VPS verify3 (screen
`dracos-p7m5-verify3`): fmt EXIT=0, workspace 591 passed /
0 failed (61 suites), M5 build EXIT=0, M5 e2e
`build/phase7/m5-audit-e2e.sh` 73/73 (incl. the chown-back check
+ §F draclogin genuinely exercising login), M4 regression 66/66,
M3 regression 45/45, M2 regression 23/23, sysroot build+verify
EXIT=0. REAL BUGS found + fixed in implementation: (1) audit
parse split naively on `|`, so an escaped `\|` in a detail
miscounted fields — splits on unescaped `|` only; (2) audit file
opened append-only, chain-head read failed EBADF — now
read+append. Verify-run failures were harness bugs only:
`drackey read_secret` tried /dev/tty whenever one existed, so
under screen it blocked 8+ min on the tty read ignoring piped
stdin (fixed: /dev/tty only when stdin is a terminal); §F
draclogin never ran because DRIVER/LOGIN were not exported;
§C passwd self-change died on a root-owned `.pwd.lock`
(fixed with chown-back after sudo steps).

## 6. M6 — `dracbox` + QEMU integration — DONE 2026-11-27

New crate `dracbox`: user/mount/PID/IPC/UTS namespaces (+net
with `--net=none`), default-deny seccomp (~150-syscall
allowlist, arg-checked `clone`, `clone3`/mount/ptrace/bpf
denied), fresh `/proc` hidepid=2 + minimal `/dev`, hostname
`dracbox`, `--ro-root`, `PR_SET_NO_NEW_PRIVS`, rlimits,
exit-status propagation, best-effort `dracbox.run` audit (flags
only, never argv). Kernel rebuild: CONFIG_SECCOMP=y +
SECCOMP_FILTER=y were already set, CONFIG_USER_NS was NOT —
config change only (`.config` backed up `.config.p7m6`, all
Phase 1/4/5 options survive), rebuilt in screen
`dracos-kernel-p7m6` (~2h50m, swap-thrashing objtool link stage
completed on its own, no intervention); new bzImage 16,307,200 B
installed as `images/x86_64/bzImage-6.18.65-dracos` (Linux
6.18.65-dracos #5); old one kept as
`bzImage-6.18.65-dracos-p5wifi`; `modules_install` exit 0,
9 modules into `rootfs/x86_64`; `.config` re-verified
USER_NS=y + SECCOMP=y + SECCOMP_FILTER=y. VPS verify4: fmt
EXIT=0, workspace EXIT=0, M6 build EXIT=0, M6 e2e
`build/phase7/m6-dracbox-e2e.sh` 52/52, M5 regression 73/73,
M4 66/66, M3 45/45, M2 EXIT=0, sysroot build+verify EXIT=0
(dracbox smoke OK). QEMU boot RUN 3 (screen
`dracos-p7m6-boot3`): main 79/79, powercut 9/9,
powercut-boot2 14/14, bad-passwd 3/3 — 105/105, P7-BOOT3-EXIT=0.
Every run-2 failure VERIFIED fixed genuinely, not vacuously:
dracpol auth RC=2 + deny RC=1 with the decision word asserted;
all 7 drackey checks pass on the 8-char `dracos42` password
(init/unlock/set/get/lock, session key created + removed by
lock, vault unlocked at login); the dracsh `!` parser fix
verified in-guest; ro-root refusal RC=1 under dracsh; 5 services
started with dracdod running at boot (core.target Wants fix
holds, no cycle). REAL BUGS found + fixed in implementation:
(1) self-written `/proc/self/setgroups` is EPERM on Ubuntu
22.04 — maps are now written by the PARENT over a pipe
handshake (bwrap/util-linux pattern); (2) `mknod` in an
unprivileged userns is EPERM under Ubuntu's AppArmor mediation
— `/dev` nodes are now bind-mounted via a staging dir (binding
whole `/dev` fails on locked submounts); (3) this host's glibc
2.39 has no `seccomp` symbol — filter installed via raw
`syscall(317)`. REAL BUGS found + fixed in QEMU integration:
(1) `/etc/dracpol.conf` was 0660 in the image (plain cp from
the 0660 repo file) — `dracpol check` as non-root died EACCES,
so the auth check failed and the two RC=1 deny checks passed
VACUOUSLY on the load failure; rootfs now installs all three
shipped configs 0644 (asserted); (2) dracsh `!` mid-command
ended the simple command, so `test ! -f file` executed `-f` as
a command name — parser now treats `!` as a literal word once
argv is non-empty, with regression tests (old parser verified
FAILING them by stash); (3) my core.target fix created a
dependency cycle (`After=` on both sides) — RULE LEARNED: a
target must never list in `After=` a service that itself has
`After=<that target>`; the After edge belongs on the service
side only. FIXTURE/TEST bugs fixed in the same pass: drac
password `dracos` is 6 chars, drackey enforces minlen 8 (now
`dracos42`); `drackey set` takes NAME only, value on stdin;
ro-root refusal RC is 1 under dracsh (not dash's 2); fresh
useradd is LOCKED, `passwd -S` reports L not NP. Chroot smoke
finding (no code bug): `dracbox -- /bin/true` in the staging
chroot dies EPERM — the kernel refuses userns creation from
inside a chroot (proven with a static C probe + busybox
`unshare -U`, both succeed on the host and fail in the chroot);
the chroot smoke step was REMOVED from `build-rootfs-p7m6.sh`
with a do-not-re-add note; the QEMU guest is the arbiter.

## 7. M7 — gate — DONE 2026-11-27

Gate runner `build/phase7/run-p7-gate.sh`: workspace (release)
→ fmt → fuzz x5 (account/dracdo/drackey/dracpam/dracpol) →
debug build → M1–M6 host e2e regressions → sysroot build+verify
→ rootfs repack → QEMU breakit (main) → powercut →
bad-passwd. Real exit capture per step (`step()` helper, OR-ed
into FAIL) — the M1–M5 verify scripts' always-0 bare-echo shape
is NOT copied. GAP CLOSED in the gate commit: the design doc
claimed the account-DB parsers were fuzzed, but no `dracaccount`
fuzz test existed — new
`crates/dracaccount/tests/fuzz_parsers.rs` (4 tests, 12,000
mutations, 0 panics; good seeds parse + round-trip exactly).

Gate RUN 5 (screen `dracos-p7m7-gate5`, log
`build/phase7/p7-gate5.log`, 2026-11-27 ~07:38–07:51 UTC):
P7-GATE-EXIT=0, P7-GATE5-SCREEN-EXIT=0. Every step EXIT=0:
workspace 618 passed / 0 failed (70 suites); fmt; fuzz x5;
debug-build; m1-e2e 48/48; m2-e2e 23/23; m3-e2e 45/45; m4-e2e
66/66; m5-e2e 73/73; m6-e2e 52/52; sysroot build+verify
(dracbox smoke OK, drackey round-trip OK); rootfs (staging 674
entries; initramfs-p7m6 32,932,637 B + bad-passwd variant
32,934,355 B); QEMU breakit main 79/79, powercut 9/9,
powercut-boot2 14/14, bad-passwd 3/3 — 105/105 in-guest checks.

Gate history (all four earlier failures triaged, no code bug in
any of them):
- RUN 1 (06:15 UTC): EXIT=1 — ONLY the two exec-bit steps
  failed (m1/m4 e2e EXIT=126 "Permission denied": git tracked
  the scripts 100644 while the gate invokes them directly).
  Fix: +x on both e2e + both verify scripts.
- RUN 2 (06:38 UTC): EXIT=1 — ONLY m1-e2e failed: root-owned
  stale `/tmp/m1-e2e.out`/`.err` on the VPS (created by a sudo'd
  run) blocked the gate's fixed redirect targets, so nothing
  executed. Fix: all six M1–M6 e2e scripts now write per-check
  output under their own mktemp ROOT instead of fixed /tmp
  paths. Stale files removed (own test scratch, nothing else).
- RUN 3 (07:00 UTC): EXIT=1 — ONLY m1-e2e failed: the gate
  invoked `m1-account-e2e.sh` directly, but the account applets
  refuse non-root ("must be run as root") — 17/48, every write
  check failing on that refusal. Fix: gate m1 step is now
  `sudo -n bash build/phase7/m1-account-e2e.sh ...`.
- RUN 4 (07:17 UTC): EXIT=1 — ONLY m4-e2e failed (65/66):
  "tampered nonce refused (rc=0, want 1)" — a harness flake,
  no crypto bug: `tamper_get_fails` wrote a FIXED 0xFF at the
  offset, a no-op 1 time in 256 when the random nonce byte
  already holds 0xFF. Proven not a crypto bug: the library unit
  test XORs bit 0 at the same offset and authentication fails,
  and no drackey code changed since verify4's 66/66. Fix:
  `tamper_get_fails` now XORs bit 0 via python3, so the byte
  always changes (same fix for salt/ciphertext/tag).
- RUN 5 (07:38 UTC): EXIT=0 — all green, no failures.

## 8. Security review (Phase 7 gate)

Checked on the VPS against the shipped sysroot/rootfs staging
and the gate log, 2026-11-27:
- No setuid/setgid files anywhere in the shipped sysroot or
  rootfs staging (`find -type f -perm /6000` → none). Privilege
  escalation goes only through the root daemon `dracdod`, gated
  by policy + kernel-supplied SO_PEERCRED identity + PAM auth.
- `dracdod` socket 0666; the boundary is the policy, not the
  socket mode (sudo's model); the daemon never re-permissions an
  existing parent directory.
- Configs 0644 (`dracdo.conf`, `dracpol.conf`, `dracpam.conf` —
  they hold no secrets; enforcement is in the daemon);
  `/etc/shadow` 0600, `/etc/passwd` 0644; audit log 0600;
  vault dir 0700, vault file 0600, session key 0600.
- Vault crypto: PBKDF2-HMAC-SHA256 (100,000 iterations) +
  ChaCha20-Poly1305 AEAD, hand-rolled in-crate (no external
  crypto crates); cross-verified against an independent Python
  implementation two ways (M4 e2e 66/66). All five tamper checks
  (salt/nonce/ciphertext/tag/iterations) refuse with rc=1,
  verified in the gate-4 fix run.
- Audit log is hash-chained; tamper/delete/corrupt-tail
  detection verified in M5 e2e; a broken audit log never blocks
  a login (best-effort by design).
- `dracbox`: userns + default-deny seccomp (~150-syscall
  allowlist), `PR_SET_NO_NEW_PRIVS`, hidepid=2 `/proc`, ro-root
  option; escape attempts covered in M6 e2e 52/52. Kernel
  `.config` re-verified: CONFIG_USER_NS=y + SECCOMP=y +
  SECCOMP_FILTER=y.
- PAM: no `nullok` — passwordless accounts rejected; unknown
  user prompted once (no oracle); malformed config fails closed;
  missing config falls back to the built-in default.
- Passwords: zeroized after verify (`dracdod`), never logged;
  Wi-Fi password redacted in generated config; `drackey`
  reads secrets from stdin/tty only when stdin is a terminal.
- WireGuard untouched this run: UDP 51820/51821 listening.

## 9. Completeness debt (carried, not hidden)

- Test images ship known default passwords (`drac` /
  `dracos42`, root / `dracos`) — documented in
  `build-rootfs-p7m6.sh`; release images must lock these
  accounts or force a password change at first boot.
- Hand-rolled ChaCha20-Poly1305 + PBKDF2-HMAC-SHA256: verified
  by cross-implementation interop, but not a vetted
  implementation — review/replace with a vetted crate before
  any release image.
- glibc 2.44 has 5 CVEs, none exploitable as shipped (Phase 4
  debt; upgrade to 2.45 is a maintenance item).
- zstd CVE-2026-124851, low exploitability as shipped (Phase 6
  debt; upgrade to 1.6.0 is the top maintenance item).
- xfs_admin CVE-2026-108472, no upstream fix yet (not setuid,
  not invoked).
- 5 compiler warnings in the gate workspace step (`dracdo` lib
  test 4, `dracpol` lib test 1 — unnecessary `unsafe` blocks
  etc.); cosmetic, gate still EXIT=0.
- Same-class hazard, not fixed: the m1–m6 verify scripts
  `tee /tmp/mN-workspace-tests.log` — a root-owned stale log
  would silently lose the workspace log (the gate does not use
  them).
- Phase 7 is x86_64 only for the gate; i686/aarch64/armv7
  toolchains exist from Phase 1 and the other arches are not
  re-verified per phase (per plan: x86_64 first).

## 10. Verdict

**Phase 7 DONE 2026-11-27** — gate run 5 EXIT=0: workspace
618 passed / 0 failed, fuzz x5 0 panics, M1–M6 e2e 307/307
(48+23+45+66+73+52), sysroot build+verify clean, rootfs packed,
QEMU 105/105 in-guest checks. Security review done above; debt
listed in §9. Disk 2.7 GB free (95%) on the VPS at gate end —
Phase 8 must clean dracOS's own build artefacts first (same
warning as Phase 6). Next: Phase 8 via watchdog (per plan §10).
