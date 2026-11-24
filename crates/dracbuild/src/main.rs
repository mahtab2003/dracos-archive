//! dracbuild — dracOS build orchestrator (Phase 0 skeleton).
//!
//! Phase 0 scope: CLI surface + version/help only. Real build orchestration
//! (package builds, cross-arch matrix, reproducible-build harness) lands in
//! Phase 1 per the plan (Area B). Nothing here is counted as a finished
//! build system — see STATUS.md completeness debt.

use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const TARGETS: [&str; 5] = ["x86_64", "i686", "aarch64", "armv7", "raspberrypi"];

fn print_help() {
    println!("dracbuild {VERSION} — dracOS build orchestrator");
    println!();
    println!("USAGE:");
    println!("    dracbuild <COMMAND> [OPTIONS]");
    println!();
    println!("COMMANDS:");
    println!("    targets     List the supported build targets");
    println!("    version     Print version");
    println!("    help        Print this help");
    println!();
    println!("Phase 0 skeleton: build/package/image subcommands arrive in Phase 1.");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help") | Some("--help") | Some("-h") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("version") | Some("--version") | Some("-V") => {
            println!("dracbuild {VERSION}");
            ExitCode::SUCCESS
        }
        Some("targets") => {
            for t in TARGETS {
                println!("{t}");
            }
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("dracbuild: unknown command '{other}' (try 'dracbuild help')");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_cover_all_five_plan_targets() {
        assert_eq!(TARGETS.len(), 5);
        assert!(TARGETS.contains(&"x86_64"));
        assert!(TARGETS.contains(&"i686"));
        assert!(TARGETS.contains(&"aarch64"));
        assert!(TARGETS.contains(&"armv7"));
        assert!(TARGETS.contains(&"raspberrypi"));
    }
}
