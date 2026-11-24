# dracOS

A complete, usable Linux operating system built from scratch — Linux LTS kernel + a Rust-first userland written for this project — with Ubuntu-like ease of use, but lightweight, fast, and free of bloat and telemetry.

- **One base, layered editions:** Core (kernel, `dracinit`, `dracsh`, Rust core tools, networking, `dracpkg`) is fully usable alone; TUI and GUI (`dracdesk` desktop on our own `dracwm` Wayland compositor) are ordinary installable/removable package sets, never forks. A Server set sits on the same Core.
- **Targets:** x86_64, i686, aarch64, armv7, Raspberry Pi (universal images per family).
- **Packages:** our own `.drac` format (tar+zstd, signed manifest) via `dracpkg`; signed static repository tree hosted on Vercel.
- **Rules:** VermilionOS rules apply — completeness (no stubs counted as done), per-phase break-it + cybersecurity gate, phase report + commit before a phase counts as done, no v1.0 tag without the owner personally testing it. See `STATUS.md` (source of truth) and `SECURITY-TESTING.md`.
- **Build/test:** only on the owner's VPN VPS (`ubuntu@129.151.46.67`), in `~/dracos`, mirrored from this repo. Local git only — no remote, no push without the owner's named go-ahead.

Master plan: `~/workspace/goals/dracos-linux-operating-system/files/dracOS-COMPLETE-PLAN-v1.md` (goal workspace).

Status: **Phase 0 — Foundations** (see `docs/PHASE0-REPORT.md`).
