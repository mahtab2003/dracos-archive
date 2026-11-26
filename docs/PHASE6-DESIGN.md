# Phase 6 — Package System — Design

Date: 2026-11-26 · Plan refs: §10 Phase 6, §5 Area H, §7, §11, D4.
Phase 5 DONE (networking complete, gate run 4 EXIT=0, commit 1bc3216).
This phase makes packages real: `dracpkg` (Rust) + the `.drac` format +
the signed Vercel repo live; groups/editions working; atomic sysupgrade
+ rollback proven by killing power mid-upgrade in QEMU.

## State carried in

- Repo spike live (Phase 0): https://dracos-repo.vercel.app, per-arch
  `index.json` + 64-byte raw `index.json.sig`, Ed25519 keypair in
  `.keys/` (600, gitignored), public key published in `repo/`.
- Dummy package `hello-drac_0.1.0_x86_64.drac` is **tar.gz** (zstd was
  absent on the local build host in Phase 0) — format migration to
  tar+zstd is this phase's M3. The format itself is host-independent.
- Phase 4 staged `libzstd` 1.5.7 in the sysroot but **no `zstd` CLI**;
  the VPS host has `zstd` 1.4.8 (`/usr/bin/zstd`). The guest image has
  no zstd binary yet — M6 stages one.
- Crypto precedent: `dracnet::crypto` (SHA-1/HMAC/PBKDF2, pure Rust),
  `drac-coreutils::hash` (SHA-256/MD5, pure Rust, RFC vectors).
  No external crates anywhere in the workspace — dracpkg follows.

## Design decisions (recorded, owner can veto)

1. **`.drac` v1 = zstd-compressed ustar tar.** Outer magic
   `28 B5 2F FD` (zstd frame). Default compression level 19 for
   release builds, 3 for dev builds. Readers accept the Phase 0
   legacy **gzip** framing (magic `1F 8B`) on read only, never write;
   the dummy is re-packed as tar.zst in M3 and the gzip path is
   deleted in Phase 18 hardening if unused.
2. **Compression via the `zstd` CLI, not a Rust codec.** Writing a
   zstd codec from scratch is a multi-thousand-line undertaking and
   the project's established pattern is to shell out to audited
   system tools (`nft`, `wpa_supplicant`, `mkfs.*`). `dracpkg`
   invokes `zstd -d -q -c` / `zstd -q -c -<level>` with a bounded
   stdin/stdout pipe, refuses to run it as anything but a filter,
   and validates the decompressed tar itself (size cap, entry cap).
   The `zstd` CLI is staged into the guest image in M6 (built from
   the pinned 1.5.7 source, same tree Phase 4 used for libzstd).
   This is a design decision, not debt: the trust boundary is the
   tar/manifest validation inside dracpkg, not the codec.
3. **Signatures are Ed25519, pure Rust, RFC 8032.** `dracpkg`
   implements verify + sign with no external crates (SHA-512 is
   written fresh here; SHA-256 is adapted from the
   `drac-coreutils::hash` implementation, same vectors). The repo
   public key ships in the image at
   `/usr/share/dracpkg/dracos-repo-signing.pub` (PEM SPKI, the same
   key Phase 0 generated). Private key never leaves `.keys/`.
   Index signatures stay raw 64-byte Ed25519 over the exact
   `index.json` bytes (Phase 0 scheme, unchanged). Per-package
   signatures are `manifest.toml.sig` (raw 64 bytes) over the exact
   `manifest.toml` bytes, stored as the second tar entry.
   **Open question carried from Phase 0 — ANSWERED in M2
   (2026-11-26):** all four Phase 0 `index.json.sig` files verify
   with the new Rust verifier as raw Ed25519 over the exact index
   bytes, so no re-signing was needed and the producing tool no
   longer matters. The repo contents are unchanged.
4. **No arbitrary scriptlets in v1.** Plan §5H says "scriptlet
   sandboxing". A shell scriptlet that runs as root at install time
   is the largest attack surface in any package manager, and a
   sandbox that cannot be audited is not a sandbox. v1 scriptlets
   are a **declared hook list in the manifest** (`hooks =
   ["refresh-mime-database", ...]`), each naming a fixed action
   dracpkg itself performs; unknown hook names are a hard error.
   Arbitrary shell scriptlets are explicitly out of v1 scope
   (completeness debt, closed only by a real sandbox design in a
   later phase, never by shipping `sh -c`).
5. **Installs are staged, then atomically renamed.** A package is
   extracted to `/var/lib/dracpkg/staging/<name>-<version>/`, its
   file list verified against the manifest (paths, sizes, sha256
   per file — see manifest schema), then moved into place file by
   file with rename(2) inside one directory fsync; the ownership
   DB is updated last. A failed install leaves the previous files
   untouched. Removal deletes exactly the files the DB owns.
6. **Dependency solving is exact, not "best effort".** Version
   constraints are `name`, `name (= X.Y.Z)`, `name (>= X.Y.Z)`,
   `name (< X.Y.Z)`; the solver installs the highest available
   version satisfying every constraint, fails closed on conflict
   or missing dependency, and prints the conflict set. No silent
   downgrades: upgrading a package below its installed version
   requires `--allow-downgrade`.
7. **Repo fetch: native file:// + http://, `curl` for https://.**
   TLS in pure Rust with no crates is out of scope for v1; the
   guest image ships `curl` (packaged in Phase 15) and dracpkg
   shells out to it for https only, verifying the downloaded
   index + packages itself (signature + sha256) regardless of
   transport. Transport security is therefore defence-in-depth,
   not the trust root. A pure-Rust TLS client is Phase 18 debt.
8. **Groups are repo data, not code.** `groups.toml` (signed, next
   to each index) maps group names (`drac-core`, `drac-tui`,
   `drac-gui`, `drac-server`) to package lists. Editions are group
   sets over the identical Core (plan §1): `dracpkg group remove
   drac-gui` must return a Desktop install to a clean Core.

## `.drac` v1 format (normative)

```
.drac file = zstd( tar )
tar entries, in order:
  1. manifest.toml            (ustar, regular file, mode 0644)
  2. manifest.toml.sig        (ustar, regular file, 64 bytes)
  3.. payload files, paths relative, no leading `/`, no `..`
```

### manifest.toml (strict subset — see `manifest.rs`)

```toml
name = "hello-drac"          # [a-z0-9][a-z0-9+.-]* , 1..64 chars
version = "0.1.0"            # semver X.Y.Z, numeric, no prerelease in v1
arch = "x86_64"              # x86_64 | i686 | aarch64 | armv7 | all
description = "..."          # 1..512 chars, single line
license = "GPL-3.0-or-later" # SPDX expression, 1..128 chars
depends = ["dracnet (>= 0.1.0)"]  # optional, list of constraints
provides = ["hello"]         # optional, virtual names
group = "drac-core"          # optional, edition group
hooks = []                   # optional, declared hooks only (decision 4)
payload_sha256 = "<hex>"     # sha256 of the canonical payload digest (see below)
payload_size = 352           # total bytes of payload file contents
```

Rules enforced by the parser (all failures are hard errors):
- Exactly one of each scalar key; unknown keys rejected.
- `payload_sha256` / `payload_size` describe the **payload only**
  (entries after `manifest.toml.sig`), as a canonical digest: for
  each payload entry in tar order, path + NUL + octal mode + NUL +
  kind byte (`f`/`d`/`l`) + NUL + size (8 big-endian bytes) + NUL +
  content bytes + NUL; `payload_size` is the total bytes of payload
  file contents. The manifest cannot hash the tar stream that
  contains it (the hash would have to describe itself); the
  manifest binds the payload this way, and the signature binds the
  manifest. Verified on every read before any file is extracted. A
  mismatch means the package is corrupt or tampered with — never
  installed.
- `name`/`version`/`arch` must match the filename
  `<name>_<version>_<arch>.drac`. **Parser note (M2):** the
  filename is split left-to-right — names/versions never contain
  `_`, but `x86_64` does, so a right-split reads the arch as
  `64`.
- Tar validation on read (all hard errors): first entry is
  `manifest.toml`, second is `manifest.toml.sig`; entry count
  ≤ 100,000; total uncompressed size ≤ 2 GiB; no absolute paths;
  no `..` components; no device nodes, fifos, sockets, hardlinks;
  symlinks only to relative targets inside the package; file
  modes masked to 0755/0644 (setuid/setgid bits rejected);
  duplicate paths rejected; trailing garbage after the tar end
  marker rejected.

### index.json (unchanged from Phase 0, per arch + channel)

```json
{"repo":"dracos","channel":"stable","arch":"x86_64",
 "generated":"2026-11-26",
 "packages":[{"name":"...","version":"...","arch":"...",
   "file":"pool/<name>_<version>_<arch>.drac",
   "sha256":"<hex of the .drac file>","size":1234}]}
```

`index.json.sig` = raw Ed25519 signature over the exact file
bytes, verified before any package entry is trusted. A package
whose sha256/size does not match the index is never installed.

## Milestones

- **M1 — `.drac` format + `dracpkg` crate skeleton — THIS RUN:**
  `crates/dracpkg` (lib + `dracpkg` binary, no external crates):
  `manifest.rs` (strict parser + writer + validation),
  `tar.rs` (ustar reader/writer + the read-side validation above),
  `crypto.rs` (SHA-256 adapted from drac-coreutils, SHA-512 new),
  `ed25519.rs` (verify + sign, RFC 8032 vectors),
  `package.rs` (build a `.drac` from a directory, `info`,
  `verify` — sha256 + signature + tar validation),
  `version.rs` (semver parse/compare + constraint matching).
  CLI: `dracpkg build <dir>`, `dracpkg info <file>`,
  `dracpkg verify <file> [--pubkey <pem>]`.
  Host tests + fuzz targets for the manifest parser and the tar
  header parser (plan §11). VPS `cargo test` is the arbiter.
  Exit criteria: `dracpkg build` produces a tar.zst `.drac` whose
  `verify` passes; tampered manifest / payload / signature all
  fail; Phase 0 dummy still reads (gzip path).
  **Finding (this run):** the Phase 0 repo key is PKCS#8
  (`-----BEGIN PRIVATE KEY-----`), not OpenSSH format as the Phase 0
  report's `file` output suggested — `dracpkg` parses both, plus
  raw 32-byte seeds. Verified end to end on the VPS: a fixture
  package signed with the real repo key verifies against the repo
  public key; a flipped byte fails (zstd checksum); a wrong key
  fails (signature verification).
- **M2 — repo signing tooling:** `dracpkg sign <file>` (offline,
  key from `--key` file, 600 perms enforced, never echoes key
  material), `dracpkg repo-index <pool-dir>` (regenerate per-arch
  `index.json` + `.sig` from the pool, deterministic ordering),
  `dracpkg verify-index <index.json>` (signature + entry sanity).
  Verify the Phase 0 `.sig` files with the new verifier; re-sign
  canonically if they do not verify (see decision 3). Key hygiene:
  signing runs on the build VPS only; the private key is never
  copied to the guest image.
  **DONE 2026-11-26 (commit pending):** all three commands land in
  `crates/dracpkg/src/repo.rs` (+ `resign_package` in `package.rs`).
  Outcome: all 4 Phase 0 `.sig` files VERIFY — no re-signing
  needed (see decision 3). `repo-index` reproduces the Phase 0
  x86_64 `index.json` byte for byte on a scratch copy. New debt:
  `dracpkg info | head` panics on EPIPE (M1 behaviour); `build
  --key` does not enforce 600 perms (only `sign`/`repo-index`
  do) — both M7 hardening items.
- **M3 — repo client + migration:** `dracpkg update` (fetch +
  verify index per arch/channel; file:// + http:// native,
  https:// via `curl`), `dracpkg search <term>`, `dracpkg show
  <name>`, `dracpkg download <name>`. Re-pack the Phase 0 dummy
  as tar.zst, re-sign, re-publish the index, deploy to Vercel,
  and verify the live index + package byte-identical + signature
  valid from the VPS (same live checks as Phase 0 §5).
  **DONE 2026-11-26:** client in `crates/dracpkg/src/client.rs`
  (`update`/`search`/`show`/`download`, `RepoClient`,
  native HTTP/1.1 client with redirect + chunked support,
  `file://`/`http://` native, `https://` via `curl` with fixed
  argv; index 1 MiB cap, headers 64 KiB, body 512 MiB;
  `fuzz_http.rs` 2 tests / 6,000 mutations). VPS: full workspace
  471 passed / 0 failed, fmt clean; dracpkg 43 lib + 2 fuzz_http
  + 4 fuzz_parsers. Dummy migrated: rebuilt from source with
  the real repo key at level 19 (tar.zst, 475 bytes, sha256
  `1f02d1e2…`, `verify` OK), index re-signed (generated
  2026-11-26), deployed to Vercel (dpl_FY3t2sQCBLMc4bRFpPUBx58PsxGm,
  READY, production alias live), live-verified from the VPS:
  index + sig + package byte-identical to the published tree,
  signatures valid, and the new client `update`/`search`/`show`/
  `download` run end to end against the live repo (downloaded
  file sha256 matches). Findings fixed this run: (1) the default
  repo base wrongly included `/stable`, doubling the channel
  segment in every URL — base is now the tree root
  `https://dracos-repo.vercel.app`; (2) the three client e2e
  tests shared fixed `/tmp` dirs and deleted each other's trees
  in parallel — fixtures are now per-test; (3) `download`
  verified via a temp file whose `.tmp` name failed the
  manifest filename check — it now verifies in memory with
  `verify_tar` and writes atomically; (4) the dummy's manifest
  had no `license` (required by the strict parser) — the
  migration source adds `license = "GPL-3.0-or-later"` (the
  provisional project licence); the original gzip dummy is
  backed up at `build/phase6/hello-drac_0.1.0_x86_64.drac.gzip-orig`.
  Deploy mechanism recorded: Vercel MCP `create_deployment`
  with the 11 repo files inlined (project
  prj_4hwDaoY6gHQPuIeDZpRDjvdeZuKn, team
  team_ygVpRM6PaHszPccf3Wb1VUJ6, target production); do NOT
  rsync the whole VPS tree back — it is gigabytes of generated
  artefacts and `-a` chowns fail locally; sync `repo/` (and
  `build/phase6/` logs) only, with `--no-owner --no-group`.
- **M4 — install/remove/upgrade + ownership DB:**
  `/var/lib/dracpkg/` layout (DB: installed packages + owned
  files + sha256 per file; staging dir; cache dir),
  `dracpkg install/remove/upgrade/list`, dependency solver
  (decision 6), staged atomic install (decision 5), declared
  hooks (decision 4), `dracpkg verify-installed` (re-hash every
  owned file, report drift). Host tests with a fake root
  (`$DRACPKG_ROOT` override, same pattern as
  `$DRACNET_PROFILE_DIR`).
  **DONE 2026-11-26:** new `crates/dracpkg/src/install.rs`
  (`InstallRoot`, DB format `installed/<name>.db` with
  backslash-escaped paths, solver, staging/placement with
  backup+rollback, hooks, remove/verify-installed) + CLI
  (`install` from repo name or local `.drac`, `remove`,
  `upgrade [name]`, `list`, `verify-installed`). Solver: exact,
  highest version satisfying every accumulated constraint,
  fails closed on conflict/missing/cycle, no silent downgrades
  (`--allow-downgrade`), limited backtracking (up to 8 passes
  re-picking with all constraints learned so far — proven by a
  test where a later `< 1.5.0` constraint forces lib 1.0.0 over
  the first pick 2.0.0). Virtual names resolve only against
  installed providers (the index carries no `provides` data —
  v1 limitation, recorded debt). Hooks (closed list, fixed
  argv, tools looked up under the install root, skipped when
  the tool or target dir is absent): `ldconfig`,
  `refresh-mime-database`, `update-desktop-database`,
  `update-icon-cache`; a hook failure leaves the package
  installed but exits 1. VPS: full workspace 482 passed / 0
  failed / 0 warnings (dracpkg lib 52 + fuzz_install 2 +
  fuzz_parsers 2 + fuzz_http 2); CLI e2e on the VPS
  (`build/phase6/m4-cli-e2e.sh`, fake root + file:// repo,
  packages signed with the real repo key): 24/24 checks —
  update/search/show, install with deps (libfoo 2.0.0),
  already-installed, list, verify clean, tamper + missing
  drift detected, reinstall repairs, upgrade 2.0.0 -> 3.0.0,
  remove refused while depended on, local-file install.
  Fixes this run: (1) M1/M2 tests shared fixed /tmp paths and
  raced in parallel on the VPS (same class M3 fixed in its e2e
  tests) — `fixture_dir` / `fixture_pkg_dir` / output files are
  now per-test; (2) the M1 `phase0_dummy_still_reads` test still
  asserted gzip framing, but M3 migrated the dummy to tar.zst —
  it now asserts zstd for the current dummy and gzip for the
  backed-up original (`build/phase6/*.gzip-orig`); (3) my own
  e2e fixtures used a tag-prefixed filename, which the manifest
  filename check rejects — files are now correctly named in
  per-test dirs. New debt: no cross-package transaction
  rollback in v1 (a multi-package install that fails halfway
  leaves earlier packages installed and says so — M5
  `sysupgrade` does the transactional group upgrade); index
  carries no `provides` (virtual-name upgrades unsupported);
  `dracpkg info | head` EPIPE panic + `build --key` 600-perms
  gap carried (M7 hardening items, from M2).
- **M5 — sysupgrade + rollback — DONE 2026-11-26 (commits bbf03e4 +
  6fc5c8e + cc205cd):** `dracpkg sysupgrade` (snapshot-first via
  `dracdisk` btrfs snapshot when the root is btrfs; upgrade the
  installed set as one transaction; boot-counted rollback:
  dracinit runs `sysupgrade --boot-check` before services start
  and `--confirm-boot` once it reaches multi-user). VPS: full
  workspace 501 passed / 0 failed (dracpkg lib 68, incl. 16
  sysupgrade tests), fmt clean, fuzz_sysupgrade 1/1 (3,000
  marker mutations, round-trip stable); M4 CLI e2e 24/24
  (regression clean); M5 CLI e2e 32/32 (`build/phase6/
  m5-cli-e2e.sh`: dry-run, upgrade, status, boot-check counting
  1–3, confirm, operator rollback, 4th-boot rollback, crafted
  in-progress marker rollback, pending refusal, breaking
  dependent refused, up-to-date). Marker is a strict format
  (`<state>/sysupgrade.pending`); snapshot path validated to
  `<state>/snapshots/` at load time. Two real bugs found and
  fixed this run: (1) restore dropped the DB record of a newly
  installed package that failed before its DB write — now
  guarded; (2) restore deleted the new version's file list
  unconditionally, so a file the new package merely claimed
  (preflight refused it over another package's or the user's
  file) was destroyed — the backup now stores the new record
  (`<name>.newdb`) and a new-version file is deleted only when
  the bytes on disk match it (sha256 / symlink target), never
  when owned by a package outside the transaction (the VPS run
  caught this: `usr/bin/other` vanished in the first run).
  Design points: the file-level backup is the rollback path
  that always exists; the btrfs snapshot is the disaster net
  (recorded, restorable via `dracdisk snapshot rollback` +
  reboot — NOT consumed by `--rollback`). Confirm point is
  "init reached multi-user", not login success (debt, Phase 8).
  ext4 image-slot path did NOT land (needs bootloader work,
  Phase 9/20) — recorded debt. Break-it: power-cut mid-upgrade
  (M6).
- **M6 — QEMU integration:** sysroot build of `dracpkg` + `zstd`
  CLI staging; new Core rootfs with dracpkg; scenario driver
  `build/phase6/test-m6-boot.py`: build a real package from a
  workspace crate in the guest, install it, upgrade it,
  `group install drac-tui` (real member list, real packages),
  remove it, verify the DB is clean; power-cut mid-`sysupgrade`
  then boot → previous snapshot restored, package set intact.
  **Step 1 DONE 2026-11-26 ~12:45 UTC (this run):** `zstd` CLI
  1.5.7 built from the Phase 4-verified tarball (sha256
  eb33e51f…, both mirrors) into the sysroot (`/usr/bin/zstd`,
  1,260,520 B, NEEDED libz.so.1 + libc.so.6, max GLIBC_2.34,
  sysroot-only, loader round-trip level 19 OK, corruption
  refused; script `build/phase6/build-zstd-cli.sh`); sysroot
  workspace rebuild 0 warnings in 1m 05s, `dracpkg` 1,324,848 B,
  max GLIBC_2.39; verify EXIT=0 incl. the new dracpkg+zstd smoke
  (build+info 482 B, zstd framing, tamper refused — the smoke
  uses a `zstd` shim that execs the real sysroot binary via the
  sysroot loader, since the host loader 2.35 cannot exec
  sysroot-linked binaries directly; `build-sysroot.sh` now
  checks `dracpkg` in its build + verify lists). NOTE for the
  rootfs step: the zstd CLI links libz.so.1 (for .gz support) —
  the image must ship it (the rootfs NEEDED loop covers it).
  **Step 2 DONE 2026-11-26 ~15:03 UTC (this run):** new Core
  rootfs with `dracpkg` + `zstd` (`build/phase6/build-rootfs-m6.sh`,
  ROOTFS2-EXIT=0, 637 entries, 70M, initramfs 30M, both test repos
  staged, chroot smoke OK) + `build/phase6/test-m6-boot.py`
  (run 4, screen `dracos-p6m6-test4`, M6-TEST-EXIT=0: boot1 45/45,
  boot2 28/28 — install 0.1.0, sysupgrade to 0.2.0 + boot-count
  confirm, power cut landed mid-apply of the 4,000-file 0.3.0
  (marker in-progress + partial files), boot2 rollback to 0.2.0
  with no partial files, clean sysupgrade to 0.3.0 afterwards,
  verify-installed clean throughout, no Rust panic). Two real
  bugs found by the QEMU runs and fixed in this step: (1)
  `dracpkg build` deadlocked on packages whose compressed output
  exceeds the 64 KiB pipe buffer (writer thread fix +
  `zstd_roundtrip_large_output` regression test, 512 KiB fixture);
  (2) a mid-apply power cut left 0-byte `.newdb`/`.db` records —
  `write_atomic` now fsyncs the file AND the parent dir
  (`install.rs`, `sysupgrade.rs`). Run 3 triage: its single FAIL
  was a driver timeout, not a code bug — the 4,000-file apply
  takes >60 s with per-file fsyncs, so the boot2 0.3.0 sysupgrade
  now runs with timeout=300. **Step 3 DONE 2026-11-26 ~15:55 UTC
  (this run):** `dracpkg group install/remove/list` over signed
  repo `groups.toml` (new `crates/dracpkg/src/groups.rs`: strict
  parser, canonical render, Ed25519 sign/verify over exact bytes;
  `repo-index` signs a present `groups.toml` and refuses a member
  missing from the index; `update` fetches + verifies it, drops a
  stale cache when the repo publishes none, fails closed on a bad
  signature; `group install` solves all members as roots,
  `group remove` pre-checks outside dependents and removes
  dependents first, `group list` prints the cached groups).
  `valid_group` tightened: `drac-` (empty word) is now rejected.
  VPS: full workspace 509 passed / 0 failed / 4 ignored (dracpkg
  lib 75, incl. 4 new groups unit tests; fuzz 5/5 incl. the new
  groups parser fuzz, 3,000 inputs), fmt clean, M4 CLI e2e 24/24 +
  M5 CLI e2e 32/32 regression clean, new M6 group CLI e2e
  `build/phase6/m6-group-e2e.sh` 29/29 (blocked remove, tampered
  groups, unknown group, groups-less repo). Rootfs rebuilt
  (643 entries, 70M, initramfs 30M; draclog 0.1.0 — a real
  workspace-crate binary, 207,314-byte .drac — in both test repos;
  groups.toml signed + verified in both; chroot smoke incl.
  `group list`). QEMU `test-m6-boot.py` (screen
  `dracos-p6m6s3-test`, M6-TEST-EXIT=0): boot1 45/45, boot2 50/50
  (was 28/28 — the 22 new group checks all pass: group list,
  group install adds draclog only, installed draclog runs, unknown
  group fails, plain `remove draclog`, re-install, group remove
  takes both members, DB empty + clean). Disk 2.5 GB free (95%).
  WireGuard verified untouched: wg0 + wg1 UP. **M6 DONE.**
  Next: Phase 6 M7 (gate) via watchdog.
- **M7 — gate (same shape as Phase 5 M7):** workspace tests →
  fmt → fuzz (manifest + tar + version parsers) → sysroot
  build+verify → rootfs repack → breakit (corrupt package,
  unsigned package, tampered index, path-traversal package,
  setuid package, full disk, conflicting deps) → powercut →
  security review → `docs/PHASE6-REPORT.md` → commit. Gate
  script `build/phase6/run-m7-gate.sh`, run in screen, one fix
  per run, re-run until EXIT=0.
  **Gate infrastructure built 2026-11-26 (this run):**
  `run-m7-gate.sh` (workspace → fmt → 4 dracpkg fuzz targets →
  debug build → M4/M5/M6-group e2e regression → `m7-cli-e2e.sh`
  → sysroot build+verify → rootfs repack → QEMU breakit →
  QEMU powercut), `m7-cli-e2e.sh` (host break-it: the §M7 list
  plus the two hardening fixes), `test-m7-boot.py` (guest
  break-it + power-cut mid-`install`), `mk-bad-pkgs.py`
  (crafts corrupt/unsigned/traversal/setuid `.drac` files with
  correct payload digests; traversal/setuid are signed with the
  repo key via `openssl pkeyutl -sign -rawin` so the refusal is
  provably the tar rule, not the signature — `dracpkg sign`
  re-reads the tar and would refuse them itself). Rootfs
  staging extended (`build-rootfs-m6.sh` M7 section): repo-v4
  (libfoo 1.0.0/2.0.0, libbar, appconf, ghostdep, bad-unsigned,
  hello-drac 0.4.0 with 12,000 files — the power-cut target;
  0.3.0 stages too fast to catch), repo-v4-tampered (one
  flipped index byte), /opt/dracpkg-bad (the four crafted
  packages). QEMU power cut targets the *staging* phase of
  `install` (files are staged before any go live): the driver
  polls the staging-dir file count with the live tree still
  empty, and boot2 asserts the DB still records 0.1.0, the
  live tree is untouched, no 0-byte .db records, and a re-run
  completes cleanly.
  **M7 hardening fixes landed this run:** (1) EPIPE — `dracpkg
  info | head` no longer panics: `main` resets SIGPIPE to
  SIG_DFL with a direct `signal(2)` FFI call (the workspace's
  no-external-crates pattern from dracinit `sys.rs`), because
  `#[unix_sigpipe]` is rejected by the toolchains here (rustc
  1.99.1, stable + nightly both: "cannot find attribute
  `unix_sigpipe`"). (2) `build --key` now uses
  `load_signing_seed_checked` (600-or-stricter enforced, like
  `sign` / `repo-index`); the stale "build keeps the unchecked
  loader" comment is corrected. Local pre-sync check: fmt
  clean, dracpkg lib 75/75. **Gate RUN 1 STARTED this run in
  screen `dracos-p6m7-gate1` (log build/phase6/m7-gate1.log).**

## Attack surface (for the M7 security review)

- `.drac` files from the network: tar parser, manifest parser,
  version-constraint parser, zstd CLI output — all fuzzed.
- Repo index: signature verification is the trust root; a bad
  signature must fail closed, never warn-and-continue.
- Install path: traversal, symlink escape, setuid bits, device
  nodes, hardlink escape — all rejected at read (see tar rules).
- Signing key: offline only, 600 perms, never in git, never in
  the guest image, never printed.
- Dependency solver: crafted dependency graphs must not loop
  forever (bounded iteration count, cycle detection).
- `curl`/`zstd` shell-outs: fixed argv, no shell, no user input
  in argv except paths that are validated first; exit codes and
  stderr checked, never ignored.

## Open items / debt carried in

- Dummy `.drac` is tar.gz, not tar.zst (Phase 0) — closed in M3
  (re-packed tar.zst, re-signed, live on Vercel 2026-11-26).
- `fuzz_http.rs` (M3) joins the M7 gate fuzz set (manifest + tar
  + version + index + HTTP/URL parsers).
- glibc 2.44 has 5 CVEs, none exploitable as shipped (Phase 4
  review) — upgrade to 2.45 is maintenance debt.
- xfs_admin CVE-2026-108472 has no upstream fix yet (Phase 4).
- CVE-2026-99285 fix presence in kernel 6.18.65 unverified (tree
  cleaned — re-verify at next kernel rebuild) (Phase 5).
- No WPA3-SAE/OWE, HTTPS portal out of scope (Phase 5).
- OpenVPN 2.7.9 is maintenance debt (Phase 5).
- dropbear unix-socket forwarding bypass — Phase 7 debt (Phase 5).
- Sysupgrade confirm point is "init reached multi-user", not
  login success — a package that breaks getty/login but not
  service startup would still confirm (M5 debt, Phase 8).
- ext4 image-slot sysupgrade path did NOT land in M5 (needs
  bootloader integration) — Phase 9/20 debt.
- `fuzz_sysupgrade.rs` (M5) joins the M7 gate fuzz set (marker
  parser, 3,000 mutations).
