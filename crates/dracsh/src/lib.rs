//! dracsh — the dracOS shell.
//!
//! A POSIX-style shell in Rust with no external crates: lexer, parser,
//! expansion (variables, `${...}`, command substitution, arithmetic,
//! tilde, glob), executor (pipelines, redirections, job control) and
//! builtins. See `docs/PHASE3-DESIGN.md` for the scope and the M2 debt
//! list.

pub mod arith;
pub mod brace;
pub mod builtins;
pub mod exec;
pub mod expand;
pub mod glob;
pub mod jobs;
pub mod lexer;
pub mod lineedit;
pub mod parser;
pub mod regex;
pub mod shell;
pub mod sys;
pub mod test2;
pub mod testexpr;
pub mod trap;
