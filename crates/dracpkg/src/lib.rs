//! dracpkg — dracOS package manager (Phase 6, M1–M3).
//!
//! The `.drac` format (tar+zstd, signed manifest) plus the tools to
//! build and verify packages. No external crates: the manifest
//! parser, tar reader/writer, SHA-256/512 and Ed25519 are all
//! implemented here. Compression goes through the `zstd` CLI
//! (design decision 2); the trust boundary is the validation in
//! this crate, not the codec.
//!
//! M1 scope: `build` / `info` / `verify`. M2 scope: `sign` /
//! `repo-index` / `verify-index`. M3 scope: `update` / `search` /
//! `show` / `download` (the repo client). M4 scope: `install` /
//! `remove` / `upgrade` / `list` / `verify-installed` (the
//! installer + ownership DB). M5 scope: `sysupgrade` (transactional
//! group upgrade + boot-counted rollback) — see `sysupgrade.rs`.
//! M6 scope: `group install` / `group remove` / `group list` over
//! signed repo `groups.toml` — see `groups.rs`.

pub mod client;
pub mod crypto;
pub mod ed25519;
pub mod groups;
pub mod install;
pub mod keyfile;
pub mod manifest;
pub mod package;
pub mod repo;
pub mod sysupgrade;
pub mod tar;
pub mod tui;
pub mod version;
