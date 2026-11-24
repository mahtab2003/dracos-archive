# Phase 0 — Foundations Report
Date: 2026-11-24 · Server: `ubuntu@129.151.46.67` (VPN VPS) · Authorisation: owner, "start from phase zero don't remove anything, do everything on my vps"

## 1. Read-only inventory (nothing removed — cleanup DEFERRED per owner)
- OS: Ubuntu 22.04.5 LTS, kernel 6.8.0-1057-oracle, x86_64
- CPU: 2 vCPU, AMD EPYC 7551
- RAM: 956 MB total (337 MB used at inventory)
- Swap: **already present** — 4 GB `/swapfile` (782 MB used) → no swap addition needed or made
- Disk: 45 GB total, 34 GB used / 12 GB free (76%) at inventory; 35 GB used / 10 GB free (78%) after Phase 0 additions
- Located and sized (report-only, untouched):
  - **nxtsOS files: ~6.13 GB** — `~/workspace/nxtsOS-regression-phaseI7` 6.0 GB, `~/nxtsos-test` 130 MB, `~/workspace/nxtsOS` (empty), `~/nxtsOS-next-phase-plan.md` 36 KB
  - **Android SDK: 1.1 GB** — `~/android-sdk` (no `~/Android/Sdk` exists)
  - **VPN project files: ~2.7 GB** — `newvpn-gradle-home` 1.3 GB, `frontend` 830 MB, `license-server` 208 MB, `vpn-android-app` 152 MB, `backend` 143 MB, `newvpn-android-build` 14 MB, `newvpn-android-app` 13 MB, `vpn` 5.6 MB, `newvpn-backups` 668 KB, `newvpn` 180 KB, plus build logs/scripts
  - Other pre-existing: `~/workspace` remainder, `oakies` 953 MB, `destiny` 29 MB — all untouched
- **WireGuard: LIVE — wg0 and wg1 interfaces both UP** (wg-quick@wg1 active; /etc/wireguard contains wg1.conf). No keys were read into this report. VPN left fully running and untouched.
- Pre-existing toolchains: gcc 11.4.0 (build-essential 12.9), git 2.34.1, QEMU x86 6.2.0, zstd, screen. Passwordless sudo confirmed.

## 2. Setup (additions only)
- Installed `qemu-system-arm` via apt → qemu-system-aarch64 6.2.0, qemu-system-arm 6.2.0 verified.
- Installed Rust via rustup (minimal profile, stable) → **rustc 1.100.0, cargo 1.100.0** verified.
- Swap: none added (4 GB already existed). fstab: not touched. No existing file modified or removed anywhere.

## 3. Project skeleton
- Created `~/dracos` on the VPS and mirrored locally at `~/workspace/dracos`: README.md, STATUS.md, SECURITY-TESTING.md, docs/, Rust workspace with `crates/dracbuild`, `repo/` tree (stable × x86_64/i686/aarch64/armv7, each with pool/ + index).
- Local git initialised (no remote). `.keys/` gitignored.

## 4. Functional test (gate)
- `cargo build --release -j2` on the VPS: **PASS** (5.53 s, zero warnings).
- `cargo test`: **1 passed / 0 failed** (targets matrix covers all 5 plan targets).
- `dracbuild version` → `dracbuild 0.1.0`; `dracbuild targets` lists x86_64, i686, aarch64, armv7, raspberrypi; `help` prints usage.

## 5. Repo spike + break-it (gate)
- Dummy package `hello-drac_0.1.0_x86_64.drac` (tar.gz — zstd absent on the local build host; format migration to tar.zst is Phase 6 work, format itself is host-independent): manifest.toml + payload, sha256 `7ff855fb0b5c087018fed3acd2c7eed5345b47f4cbce42973c8db9d9f900e33d`, 352 bytes.
- Ed25519 signing keypair generated; private key in `~/workspace/dracos/.keys/` (600 perms, never committed); public key published in the repo tree.
- Signed `index.json` per arch. **Verify (local + on VPS + against live Vercel copy): Signature Verified Successfully.**
- **Break-it / tamper test:** one byte flipped in a copy of the index → **Signature Verification Failure (exit 1)** — tampered metadata is rejected, as required.
- **Vercel:** connected. NEW project `dracos-repo` (prj_4hwDaoY6gHQPuIeDZpRDjvdeZuKn) created — no existing project touched. Deployment dpl_7zNKryqTviB4eC1ceXhBzgsf6hwz → **READY**, production alias **https://dracos-repo.vercel.app**. Live checks: index.html / index.json / index.json.sig all HTTP 200; served index is byte-identical to the signed local index (same sha256) and its signature verifies. Note: the team's deployment-protection default applies to deployment URLs; the production alias serves publicly (verified by the fetches above).

## 6. Post-setup integrity check
- Home listing re-checked after setup: every pre-existing entry from the inventory is still present and unchanged in size (nxtsOS 6.0 GB tree, android-sdk 1.1 GB verified identical); the only new home entry is `dracos` (8.5 MB on the VPS including build target/).

## 7. Gate verdict
Build ✓ · Functional tests 1/1 ✓ · Break-it (tamper) ✓ · Security review (signed index, key hygiene, no secrets in tree — signing key gitignored; WireGuard keys never read) ✓ · Report ✓ · Commit ✓ (see git log, Phase 0 commit).

**Phase 0: DONE** — pending the commit hash recorded in git. Next: Phase 1 (cross toolchains + base build) — starts only on the owner's/watchdog's instruction per plan.
