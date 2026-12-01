//! dracinit — dracOS init (PID 1), getty and login (Phase 2).
//!
//! The library holds the shared pieces (unit parsing, cmdline parsing,
//! account-database parsing, raw syscalls); the binaries are thin mains:
//! - `dracinit` — PID 1, service supervisor
//! - `dracgetty` — terminal login prompt
//! - `draclogin` — authentication + session setup

pub mod cmdline;
pub mod control;
pub mod devnodes;
pub mod early;
pub mod session;
pub mod sys;
pub mod unit;
