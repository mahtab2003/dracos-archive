# dracOS — STATUS (source of truth)

## Current phase
**Phase 0 — Foundations: DONE** (2026-11-24; gate passed — see docs/PHASE0-REPORT.md). Next: Phase 1 (cross toolchains + base build), not yet started.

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

## Completeness debt
- `dracbuild` is a Phase 0 skeleton (CLI/version/targets only) — real orchestration is Phase 1 (plan Area B). NOT counted as a finished build system.
- Vercel repo: spike only (dummy package + signed index). Real repo population is Phase 6.
- Cross toolchains for i686/aarch64/armv7: not yet built (Phase 1).
- Licence: plan recommends GPL-3.0 for dracOS's own code; owner decision still open (workspace Cargo.toml currently declares GPL-3.0-or-later provisionally).
