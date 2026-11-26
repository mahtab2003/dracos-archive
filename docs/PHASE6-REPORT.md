# Phase 6 — Package System Complete Report

Date: 2026-11-26 · Kernel 6.18.65-dracos · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §5 Area H, §10 Phase 6, §11 (testing & break-it).
Design: `docs/PHASE6-DESIGN.md`.

Phase 6 gives dracOS a complete package system: the `.drac` format
(zstd-compressed ustar tar, strict manifest, Ed25519 signatures, pure
Rust crypto with no external crates), `dracpkg` (build/info/verify,
repo signing tooling, repo client, install/remove/upgrade with an
exact dependency solver and ownership DB, transactional sysupgrade
with boot-counted rollback, signed groups/editions), and the signed
repository live on Vercel. The M7 gate ran four times and passed
clean on run 4 (M7-GATE-EXIT=0, all 15 steps EXIT=0).

## 1. M1 — `.drac` format + `dracpkg` crate skeleton — DONE 2026-11-26

`crates/dracpkg` (lib + binary, no external crates): strict manifest
parser, ustar reader/writer with read-side safety rules, SHA-256/512
+ Ed25519 pure Rust (RFC 8032 vectors), version constraints, package
build/info/verify CLI. VPS: dracpkg 23 lib + 3 fuzz (6,000 mutated
inputs, 0 panics), full workspace 448 passed / 0 failed / 4 ignored,
fmt clean, 0 warnings. Real-key round-trip on the VPS: fixture
package built tar.zst level 19 signed with the real Phase 0 repo key
verifies OK against the repo pubkey; 1-byte tamper FAILS (zstd
checksum, exit 1); wrong key FAILS (signature, exit 1).

Findings fixed in M1: (1) Ed25519 scalar reduction used shift 260,
dropping the top bit of L<<260 — fixed to 0..=259, all RFC 8032
vectors pass; (2) manifest parser rejected keys with digits
(`payload_sha256`) — charset fixed; (3) tar reader rejected GNU dir
entries with trailing slash — normalised; (4) symlink `..` rule was
absolute — now resolves against the link dir, escapes still
rejected; (5) tar writer set symlink size to target length with no
data block — size is now 0; (6) the Phase 0 repo key is PKCS#8, not
OpenSSH as the Phase 0 `file` output suggested — `dracpkg` parses
PKCS#8 + OpenSSH + raw seeds. Design correction: `payload_sha256`
covers a canonical payload digest (path/mode/kind/size/content per
entry), not the tar stream that contains the manifest.

## 2. M2 — repo signing tooling — DONE 2026-11-26

`dracpkg sign` (re-sign manifest, inserts sig entry for unsigned
packages, atomic write, key must be owner-private 600+, seed zeroed
after use, never prints key material), `dracpkg repo-index`
(regenerates index.json + .sig from pool/, deterministic ordering,
byte-identical reproduction of the Phase 0 x86_64 index.json verified
on a scratch copy), `dracpkg verify-index` (signature + schema +
entry sanity + pool sha256/size, fails closed). Finding: all 4 Phase
0 index.json.sig files VERIFY with the new Rust Ed25519 verifier
(x86_64 1 pkg, i686/aarch64/armv7 0 pkgs, pool hashes match) — raw
Ed25519 over exact bytes as designed, NO re-signing needed. VPS:
lib 32/32, fuzz 4/4 (new fuzz_index_json, 3,000 mutations), fmt
clean. CLI checks: sign same-key + level-19 byte-identical; 644 key
refused (exit 1); test-key-signed scratch index fails verify with
the repo key; sign on a dummy copy inserts the sig entry and
migrates gzip → zstd. Bug fixed: `parse_pool_filename` split from
the right and read arch as "64" for x86_64 — now split
left-to-right, unit-tested.

## 3. M3 — repo client + dummy migration — DONE 2026-11-26

`dracpkg update` / `search` / `show` / `download` (new
`crates/dracpkg/src/client.rs`: native HTTP/1.1 client with redirect
+ chunked support, file:// + http:// native, https:// via curl
fixed-argv; index 1 MiB / headers 64 KiB / body 512 MiB caps; cache
replaced only after Ed25519 verification, re-verified on every use;
download checks index sha256 + size and verifies the package
signature in memory before atomic placement). VPS: full workspace
471 passed / 0 failed, fmt clean; dracpkg 43 lib + 2 fuzz_http
(6,000 mutations) + 4 fuzz_parsers. Dummy migrated: rebuilt from
source with the real repo key at level 19 (tar.zst, 475 bytes,
sha256 `1f02d1e2…`, `verify` OK), x86_64 index re-signed (generated
2026-11-26), deployed to Vercel dpl_FY3t2sQCBLMc4bRFpPUBx58PsxGm
READY (production alias live), live-verified from the VPS: index +
sig + package byte-identical to the published tree, signatures
valid, and the new client ran end to end against the live repo
(update 1 pkg, search/show/download OK, downloaded sha256 matches;
missing-version exit 1, no-match search clean). Bugs fixed: (1)
default repo base wrongly included `/stable`, doubling the channel
segment — now the tree root; (2) e2e tests shared fixed /tmp dirs
and raced in parallel — now per-test; (3) download verified via a
`.tmp` file whose name failed the manifest filename check — now
in-memory `verify_tar` + atomic write. Dummy manifest gained
`license = "GPL-3.0-or-later"` (required by the strict parser);
original gzip dummy backed up at
`build/phase6/hello-drac_0.1.0_x86_64.drac.gzip-orig` (sha256
`7ff855fb…`).

## 4. M4 — install/remove/upgrade + ownership DB — DONE 2026-11-26

New `crates/dracpkg/src/install.rs` (InstallRoot
`$DRACPKG_ROOT`, DB `installed/<name>.db` with escaped paths +
sha256 per file, staged atomic install with backup+rollback,
dependency solver, declared hooks, `verify-installed` drift check)
+ CLI `install` (repo name or local `.drac`) / `remove` /
`upgrade [name]` / `list` / `verify-installed`; solver is exact
(highest version satisfying all accumulated constraints, fails
closed on conflict/missing/cycle, no silent downgrades, 8-pass
limited backtracking — a later `< 1.5.0` constraint re-picks lib
1.0.0 over 2.0.0, unit-tested). Hooks (closed list, fixed argv,
skipped when tool/dir absent): `ldconfig`,
`refresh-mime-database`, `update-desktop-database`,
`update-icon-cache`; hook failure leaves the package installed but
exits 1. VPS: full workspace 482 passed / 0 failed / 0 warnings
(dracpkg lib 52, incl. 9 new install tests + fuzz_install 2); CLI
e2e `build/phase6/m4-cli-e2e.sh` 24/24 (fake root + file:// repo,
real repo key): update/search/show, install with deps, already-
installed, list, verify clean, tamper+missing drift, reinstall
repair, upgrade 2.0.0 → 3.0.0, remove refused while depended on,
local-file install. Fixes: (1) M1/M2 tests shared fixed /tmp paths
and raced in parallel on the VPS — fixture dirs/files now per-test;
(2) M1 `phase0_dummy_still_reads` still asserted gzip framing, but
M3 migrated the dummy to tar.zst — now asserts zstd for the current
dummy + gzip for the backed-up original; (3) e2e fixture filenames
failed the manifest filename check — now correctly named in
per-test dirs.

## 5. M5 — sysupgrade + rollback — DONE 2026-11-26

New `crates/dracpkg/src/sysupgrade.rs` (`plan_sysupgrade` with
solver roots `name (> installed)` + a post-solve check that no
installed dependent's constraints are broken; `apply_sysupgrade`
transactional: file-level backup + pending marker + best-effort
btrfs snapshot via `dracdisk`, restore-on-failure; `rollback`;
`boot-check` — in-progress rolls back immediately, applied counts
boots and rolls back past 3 unconfirmed; `confirm-boot`; `status`)
+ CLI `dracpkg sysupgrade` (upgrade action, `--dry-run`,
`--rollback`, `--confirm-boot`, `--boot-check`, `--status`; refuses
to plan while one is pending) + dracinit hooks (`--boot-check`
before services start, `--confirm-boot` after multi-user reached,
best effort, never fails the boot). Marker is a strict format
(fuzzed, 3,000 mutations, round-trip stable); snapshot path
validated to `<state>/snapshots/` at load time. VPS: full workspace
501 passed / 0 failed / 0 warnings (dracpkg lib 68, incl. 16
sysupgrade tests; fuzz_sysupgrade 1/1), fmt clean; M4 CLI e2e 24/24
(regression clean); M5 CLI e2e `build/phase6/m5-cli-e2e.sh` 32/32
(dry-run, upgrade, status, boot-check 1–3, confirm, operator
rollback, 4th-boot rollback, crafted in-progress marker rollback,
pending refusal, breaking dependent refused, up-to-date). Two real
bugs found and fixed: (1) restore dropped the DB record of a newly
installed package that failed before its DB write — now guarded;
(2) restore deleted the new version's file list unconditionally, so
a file the new package merely claimed (preflight refused it over
another package's or the user's file) was destroyed — the backup
now stores the new record (`<name>.newdb`) and a new-version file
is deleted only when the bytes on disk match it (sha256 / symlink
target), never when owned by a package outside the transaction
(the VPS run caught it: `usr/bin/other` vanished). Fixes also: (a)
`git add -A` swept 314 MB of untracked Phase 1 fetched sources
into the first M5 commit — undone, recommitted as 8 files only,
`.gitignore` now excludes `build/phase1/src/` + `sources/`; (b)
local e2e sysupgrade tests SKIP here (no `zstd` binary on this
host) — local lib counts for those are vacuous, the VPS is the
arbiter.

## 6. M6 — QEMU integration — DONE 2026-11-26

**Step 1 — sysroot `dracpkg` + `zstd` CLI staging:** new
`build/phase6/build-zstd-cli.sh`: zstd CLI 1.5.7 built from the
Phase 4-verified tarball (sha256 `eb33e51f…`, both mirrors
re-checked) with the sysroot wrapper, installed to sysroot
`/usr/bin/zstd` (1,260,520 B; NEEDED libz.so.1 + libc.so.6, max
GLIBC_2.34, sysroot-only resolution, loader `--version` 1.5.7,
level-19 round-trip OK, corrupted stream refused; script exit 0).
Sysroot workspace rebuild: `dracpkg` 1,324,848 B, max GLIBC_2.39, 0
warnings, finished in 1m 05s. Verify EXIT=0 incl. the new
dracpkg+zstd smoke (build+info round-trip 482 B, zstd framing,
tampered .drac refused; smoke uses a `zstd` shim execing the real
sysroot binary via the sysroot loader — host loader 2.35 cannot
exec sysroot-linked binaries directly, Phase 3 quirk).

**Step 2 — new Core rootfs with dracpkg + zstd, QEMU scenarios:**
`build/phase6/build-rootfs-m6.sh` ROOTFS2-EXIT=0 (637 entries, 70M,
initramfs 30M; dracpkg 1,371,576 B, dracdisk, zstd 1.5.7, pubkey,
both test repos staged; chroot smoke OK).
`build/phase6/test-m6-boot.py` run 4 (M6-TEST-EXIT=0): boot1 45/45,
boot2 28/28, 73 checks, 0 failures — install hello-drac 0.1.0,
sysupgrade to 0.2.0 + boot-count confirm, power cut landed
mid-apply of the 4,000-file 0.3.0 (marker in-progress + partial
files observed), boot2 rollback to 0.2.0 with no partial files
left, clean sysupgrade to 0.3.0 afterwards, verify-installed clean
throughout, no Rust panic. Two real bugs found by the QEMU runs
and fixed this step: (1) `dracpkg build` deadlocked when
compressed output exceeds the 64 KiB pipe buffer — stdin now on
its own writer thread (`package.rs`, + `zstd_roundtrip_large_output`
regression test, 512 KiB fixture); (2) a mid-apply power cut left
0-byte `.newdb`/`.db` records — `write_atomic` now fsyncs the file
AND the parent dir (`install.rs`, `sysupgrade.rs`). Run 3 triage:
its single FAIL was a driver timeout, not a code bug — the
4,000-file apply takes >60 s with per-file fsyncs, so the boot2
0.3.0 sysupgrade now runs with timeout=300.

**Step 3 — groups/editions:** `dracpkg group install/remove/list`
over signed repo `groups.toml` — new `crates/dracpkg/src/groups.rs`
(strict TOML-subset parser, canonical render, Ed25519 sign/verify
over exact bytes; `repo-index` signs a present `groups.toml` and
refuses a member missing from the index; `update` fetches +
verifies it, drops a stale cache when the repo publishes none,
fails closed on a bad signature; `group install` solves all members
as roots, `group remove` pre-checks outside dependents + removes
dependents first, `group list` prints the cached groups) +
`verify-groups` CLI + groups parser fuzz (3,000 inputs,
`tests/fuzz_parsers.rs`). `valid_group` tightened: `drac-` (empty
word) now rejected. VPS verification: full workspace 509 passed /
0 failed / 4 ignored (dracpkg lib 75, incl. 4 new groups unit
tests; fuzz 5/5), fmt clean, M4 CLI e2e 24/24 + M5 CLI e2e 32/32
regression clean, new `build/phase6/m6-group-e2e.sh` 29/29 (blocked
remove names the blocker and removes nothing, tampered groups
refused by update, unknown group, groups-less repo drops the stale
cache). Sysroot rebuild (SYSROOT-EXIT=0, dracpkg 1,414,688 B) +
rootfs rebuild (ROOTFS-EXIT=0, 643 entries, 70M, initramfs 30M;
draclog 0.1.0 — a real workspace-crate binary, 207,314-byte .drac —
in both test repos; groups.toml `drac-tui = [draclog, hello-drac]`
signed + verified in both; chroot smoke incl. `group list`). QEMU
`build/phase6/test-m6-boot.py` (M6-TEST-EXIT=0): boot1 45/45, boot2
50/50 (was 28/28 — 22 new group checks all pass: group list, group
install adds draclog only, installed draclog runs, unknown group
fails, plain `remove draclog`, re-install, group remove takes both
members, DB empty + clean), no Rust panic in either log.

## 7. M7 — gate — DONE 2026-11-26 (run 4, M7-GATE-EXIT=0)

Gate infrastructure: `build/phase6/run-m7-gate.sh` (workspace → fmt
→ 4 dracpkg fuzz targets → debug build → M4/M5/M6-group e2e
regression → `m7-cli-e2e.sh` → sysroot build+verify → rootfs repack
→ QEMU breakit → QEMU powercut), `m7-cli-e2e.sh` (host break-it:
corrupt/unsigned/tampered-index/traversal/setuid/conflicting-deps/
write-failure + EPIPE + build-key perms), `test-m7-boot.py` (guest
break-it incl. 1 MiB tmpfs full-disk + power cut mid-`install`
staging of the 12,000-file hello-drac 0.4.0), `mk-bad-pkgs.py`
(crafts the four adversarial packages; traversal/setuid signed via
openssl so the refusal is provably the tar rule), rootfs M7 staging
in `build-rootfs-m6.sh` (repo-v4 + repo-v4-tampered +
/opt/dracpkg-bad). Hardening fixes landed before run 1: (1) EPIPE —
`dracpkg info | head` no longer panics; `main` resets SIGPIPE to
SIG_DFL via a direct `signal(2)` FFI call (workspace
no-external-crates pattern, dracinit `sys.rs`) because
`#[unix_sigpipe]` is rejected by the toolchains here (rustc 1.99.1
stable + nightly: "cannot find attribute"); (2) `build --key` now
uses `load_signing_seed_checked` (600-or-stricter enforced, like
`sign`/`repo-index`).

**Run 1 (EXIT=1):** three infra/script bugs, no dracpkg code bug —
m4/m5 e2e scripts committed 100644 (never +x, EXIT=126);
`mk-bad-pkgs.py` openssl_sign used `-in /dev/stdin` (OpenSSL 3.0.2
pkeyutl sizes input via fstat, a pipe reports 0, aborts); rootfs
step died on the same mk-bad-pkgs bug after staging repos v2/v3,
so run 1 produced NO new image and its breakit/powercut ran
against the stale M6-step-3 image. Harness gap found: the §1
bad-package "refused" checks PASSED VACUOUSLY in run 1 — the
refusal was file-not-found, not the tar rule. Fixes in 8e9aeae.

**Run 2 (EXIT=1):** two REAL dracpkg bugs, no script bugs —
(1) SOLVER: `install appconf` SUCCEEDED and upgraded libfoo 1.0.0
→ 2.0.0 under installed libbar (needs libfoo < 2.0.0) —
`install::solve` never checked that a plan keeps INSTALLED
dependents' constraints satisfied (M5 sysupgrade had the post-solve
check, M4 install/upgrade/group never did); (2) PERF: powercut
"cut missed" — the 12,000-file hello-drac 0.4.0 install never
reached staging in ~5 min of polling (92 polls, staged=0;
drive-image forensics: download only just finished, staging/
EMPTY). Root cause is pre-staging verify cost: `verify` of 0.4.0
takes 6.9 s on the VPS host and the guest runs TCG (no `-accel
kvm`), so each verify is minutes; the install verified TWICE
(download's in-memory verify_tar, then `verify_package` re-reads +
re-verifies the same bytes), and `tar::read_tar` duplicate
detection was O(n²) (`Vec<String>` + linear `contains` = 72M
comparisons at 12k entries). Fixes in 329d536: (a) new shared
`install::verify_plan_against_installed` (moved from sysupgrade's
private `verify_post_upgrade`), called at plan time by install
(repo + reinstall/local-file), upgrade, group install, sysupgrade,
AND as a backstop at the top of `apply_plan`; (b)
`tar::read_tar` duplicate set is now `HashSet<String>`; (c) new
`RepoClient::download_verified` returns the package already
verified in memory, `RepoSource::fetch` uses it (no second verify;
staging still re-checks the payload digest); (d) powercut poll
budget 90 → 150 iterations as margin. New tests: 6 solver/plan
tests + `tar::many_entries_parse` (12,002 entries parse, tail
duplicate still rejected) + `download_verified` assertion in the
client e2e test. Local: dracpkg lib 82/82, fmt clean; full
workspace: 1 unrelated pre-existing failure — drac-coreutils
`chmod_octal_symbolic_reference` fails ONLY as root (this sandbox
runs as uid 0; `chmod -R 600` on a dir does not block root's
descent, so exit is 0 not 1); coreutils does not depend on
dracpkg, no diff there.

**Run 3 (EXIT=1):** one failure, a TEST SCRIPT bug, no code bug —
"install bigfile with no limit" failed "no cached index for
stable/x86_64": STATE=`$ROOT/var/lib/dracpkg` lives INSIDE $ROOT,
and the write-failure section does `rm -rf "$ROOT"` — the wipe
deleted the cached index. The ulimit failure passed its checks but
was VACUOUS (missing index, not the disk limit) — same harness-gap
class as run 1. Solver fix from 329d536 VERIFIED by run 3:
"install appconf refused", "upgrade libfoo refused", "install
appconf works once libbar is gone" all PASS. Fix in e27c1f7
(re-run `update` after the root wipe), verified on the VPS in
screen `dracos-p6m7-e2e-fix` (M7-CLI-E2E-FIX-EXIT=0, 37/37 OK).
Gate 3's breakit 50/50 and powercut 35/35 still stand as signal;
the run-2 perf fixes are VERIFIED in the guest: powercut "cut
landed mid-stage" + boot2 repair (12,000-file 0.4.0 install +
verify clean) both PASS.

**Run 4 (EXIT=0) — the gate:** log
`build/phase6/m7-gate4.log`, screen `dracos-p6m7-gate4`. All 15
steps EXIT=0:

| Step | Result |
|---|---|
| workspace (`cargo test --release --workspace`) | 526 passed / 0 failed (47 test binaries, all ok) |
| fmt (`cargo fmt --all --check`) | EXIT=0 |
| fuzz-parsers / fuzz-http / fuzz-install / fuzz-sysupgrade | EXIT=0 (27,000 mutated inputs total, 0 panics — see §8) |
| debug-build | EXIT=0 |
| m4-e2e | 24/24 |
| m5-e2e | 32/32 |
| m6-group-e2e | 29/29 |
| m7-cli-e2e | 37/37, 0 FAILs |
| sysroot-build / sysroot-verify | EXIT=0 (dracpkg 1,414,792 B) |
| rootfs | EXIT=0 (674 entries, initramfs 30M) |
| QEMU breakit | 50/50 checks passed |
| QEMU powercut | 16/16 + 19/19 checks passed |
| **M7-GATE-EXIT** | **0** |

QEMU breakit 50/50 covers: corrupt package refused, unsigned
package refused, tampered index refused, path-traversal package
refused, setuid package refused, conflicting dependencies refused
(solver), full disk (1 MiB tmpfs) handled, group tampering refused.
QEMU powercut 16/16 + 19/19 covers: cut landed mid-stage with the
live tree untouched and the DB still recording 0.1.0, no 0-byte DB
records, re-run installs 0.4.0 cleanly with all 12,000 files
present and verify-installed clean. No Rust panic in any guest log.

## 8. Fuzzing (all four dracpkg targets, gate run 4)

| Target | Parsers covered | Mutated inputs |
|---|---|---|
| `fuzz_parsers.rs` | manifest, tar header, version constraint, index JSON, groups | 2,000 + 2,000 + 2,000 + 3,000 + 3,000 = 12,000 |
| `fuzz_http.rs` | HTTP response / URL parsing | 3,000 + 3,000 = 6,000 |
| `fuzz_install.rs` | install DB / solver inputs | 3,000 + 3,000 = 6,000 |
| `fuzz_sysupgrade.rs` | sysupgrade marker format | 3,000 |
| **Total** | | **27,000 inputs, 0 panics** |

Every new parser introduced in this phase has a fuzz target
(manifest, tar, version, index, groups, HTTP, install DB, marker)
— plan §11 satisfied.

## 9. Security review (this run)

**Attack surface reviewed:** `.drac` files from the network (tar,
manifest, version-constraint parsers + zstd CLI output — all
fuzzed, §8); repo index (signature verification is the trust root;
bad signature fails closed, never warn-and-continue — verified by
the tampered-index breakit checks in QEMU and host); install path
(traversal, symlink escape, setuid bits, device nodes, hardlink
escape — all rejected at read, verified by the signed traversal/
setuid packages whose refusal is provably the tar rule, not the
signature); signing key (offline only, 600 perms, never in git,
never in the guest image, never printed); dependency solver
(crafted graphs cannot loop forever — bounded 8-pass iteration +
cycle detection; solver fix verified in-guest in gate runs 3–4);
`curl`/`zstd` shell-outs (fixed argv, no shell, no user input in
argv except paths validated first; exit codes and stderr checked,
never ignored).

**NEW FINDING — CVE-2026-124851 (zstd 1.5.1–1.5.7, fixed in 1.6.0,
published 2026-11-23, i.e. after the Phase 4 zstd 1.5.7 build):**
an information-disclosure flaw — a malformed frame decompressed
through a *reused streaming context* can copy uninitialized memory
or literals from earlier decompressions into its own output (64 KiB
internal buffer; fix is PR #5023, a 35-line change to the block
decoder, released as zstd 1.6.0 on 2026-11-23). Affects dracOS in
two places: the zstd CLI 1.5.7 staged in the sysroot/guest (this
phase's decompressor for every `.drac`) and the kernel's bundled
lib/zstd 1.5.7. **Exploitability as shipped is LOW:** (a) dracpkg
spawns a fresh `zstd -d` process per package, so no decompression
context is ever reused across packages — the leak needs a reused
context with earlier decompressions; (b) the decompressed bytes are
never returned to any network peer — they go to a root-owned
staging dir and are validated (tar rules + payload digest +
manifest signature) before any file goes live, so corrupted output
fails closed; (c) a crafted package still has to pass the
signed-index sha256/size check, which requires the repo signing
key. **Remediation (top maintenance item, not a gate-blocker):**
upgrade the zstd CLI + libzstd to 1.6.0 and re-verify with the
M6/M7 gate; apply the LKML zstd patch to the kernel tree at the
next kernel rebuild. Recorded as debt (§10).

**Secrets scan (this run):** `git ls-files` shows no private key
material — only the four public `index.json.sig` files and
`keyfile.rs` source (which contains only an `AAAA` test fixture).
`.keys/` is gitignored, mode 700, signing key 600, pubkey 644, on
both the local tree and the VPS. The M7 guest image (674-entry
cpio listing, checked this run) contains the public key only
(`/usr/share/dracpkg/dracos-repo-signing.pub`, mode 640) and zero
occurrences of the private key. **0 setuid/setgid regular files**
in the image (the only `s` bits in the listing are setgid
*directories* under the `/opt` test-repo staging trees — a
build-host artifact, data dirs, not executables).

**Live repo re-verified this run (from the VPS):** index.json,
index.json.sig and hello-drac_0.1.0_x86_64.drac served by
https://dracos-repo.vercel.app are byte-identical to the published
tree (index sha256 `9a344bfe…`, package sha256 `1f02d1e2…`, both
matching the local `repo/` tree; HTTP 200, sig 64 B, package
475 B).

**Dependency CVE scan:** `crates/dracpkg` has **zero external
crates** (`[dependencies]` is empty) — there is nothing to scan in
the crate itself. The phase's external components are zstd 1.5.7
(CVE-2026-124851 above), the `curl` 7.81.0 used on the VPS host
for https:// fetches (host tool, not shipped in the guest image;
transport is not the trust root — index/package signatures are
verified regardless of transport), and the kernel's bundled zstd
(same CVE).

**Carried from earlier phases (unchanged):** glibc 2.44 has 5 CVEs,
none exploitable as shipped (upgrade to 2.45 is maintenance debt);
xfs_admin CVE-2026-108472 has no upstream fix yet (not setuid, not
invoked); CVE-2026-99285 fix presence in kernel 6.18.65 unverified
(tree cleaned — re-verify at next kernel rebuild); OpenVPN 2.7.9
is maintenance debt; dropbear unix-socket forwarding bypass (no
CVE/fix) not exploitable as shipped — Phase 7 debt; no WPA3-SAE/
OWE, HTTPS portal out of scope (Phase 5).

## 10. Completeness debt (new in Phase 6)

- **zstd 1.6.0 upgrade (CVE-2026-124851)** — upgrade the zstd CLI
  + libzstd to 1.6.0, re-verify with the M6/M7 gate; kernel
  lib/zstd patch at the next kernel rebuild. Top maintenance item.
- **No cross-package transaction rollback in plain `install`** —
  a multi-package install that fails halfway leaves earlier
  packages installed and says so (M5 `sysupgrade` is the
  transactional path).
- **Index carries no `provides`** — virtual-name upgrades
  unsupported (virtual names resolve only against installed
  providers).
- **No arbitrary scriptlets in v1** — by design (design decision
  4): declared hooks only; arbitrary shell scriptlets are out of
  v1 scope, closed only by a real sandbox design in a later phase,
  never by shipping `sh -c`.
- **Sysupgrade confirm point is "init reached multi-user", not
  login success** (M5 debt, Phase 8) — a package that breaks
  getty/login but not service startup would still confirm.
- **ext4 image-slot sysupgrade path did NOT land in M5** (needs
  bootloader work, Phase 9/20).
- **Pure-Rust TLS client is Phase 18 debt** — https:// fetches go
  through `curl` until then; signatures, not transport, are the
  trust root.
- **Carried debt (not gate-blockers):** glibc 2.44 CVEs +
  xfs_admin CVE-2026-108472 (Phase 4); CVE-2026-99285 unverified
  (Phase 5); OpenVPN 2.7.9, dropbear forwarding bypass, no
  WPA3-SAE/OWE (Phase 5); dracsh input-window race (Phase 3);
  guest terminfo db (Phase 4); KEXEC=y in the dev kernel config,
  unsigned kernel modules, audit subsystem disabled (Phase 1);
  services run as root in Core (Phase 7 hardening); no fork-bomb /
  process-count guard (Phase 3); /dev/pts not mounted in the
  guest; getty-tty1 first attempt can fail ENOENT before coldplug
  finishes (dracinit restarts in 1 s); bash 5.3 base release, no
  upstream patches applied; licence decision still open (workspace
  Cargo.toml declares GPL-3.0-or-later provisionally).

## 11. Disk / environment at phase end

- VPS disk: **2.3 GB free (95% used)** — the binding constraint
  remains acute and is now critical: the next phase must clean
  this project's own build artefacts (target/ trees, old images)
  before any large build, or the gate will fail on disk. The
  Phase 0 cleanup question (nxtsOS/VPN/Android SDK) is still
  owner-gated and untouched.
- WireGuard verified untouched this run: wg0 + wg1 UP
  (interfaces listed; `wg show wg0`/`wg show wg1` both return
  their interfaces, ports 51820/51821).
- Build screen sessions from this phase (`dracos-p6m7-gate`,
  `dracos-p6m7-gate2/3/4`, `dracos-p6m6s3-*`) — the gate screens
  have exited; stale detached screens from earlier milestones
  remain and can be reaped.

## 12. Gate verdict

Build ✓ (workspace release 526/0, sysroot build, rootfs packs
cleanly, 0 warnings) · Functional tests ✓ (host 526/526, e2e
24+32+29+37, QEMU M6 45+50, gate QEMU 50+16+19) · Break-it ✓
(fuzz 27,000 inputs 0 panics, breakit 50/50, powercut 16/16+19/19)
· Security review ✓ (findings as debt above, top item zstd
CVE-2026-124851) · Report ✓ · Commit ✓ (see git log).

**Phase 6: DONE** — Package system complete: `dracpkg` + signed
Vercel repo live; groups/editions working (`group install drac-tui`
proven in QEMU); atomic sysupgrade + rollback proven by killing
power mid-upgrade and mid-install in QEMU. Next: Phase 7 — Users &
security base (PAM stack, `dracdo`, keychain, privilege prompts,
audit log, sandbox wrapper) (plan §10) via watchdog.
