//! drac-coreutils — multicall binary.
//!
//! `argv[0]` selects the applet (as installed via symlinks, e.g.
//! `/bin/cat -> drac-coreutils`); invoked as `drac-coreutils` itself,
//! the first argument is the applet name. `--list` prints the applets.

use drac_coreutils::{applet_names, run_applet, EXIT_USAGE};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let prog = argv.first().cloned().unwrap_or_default();
    let base = prog.rsplit('/').next().unwrap_or("drac-coreutils");

    let (name, rest): (String, Vec<String>) = if base == "drac-coreutils"
        || base == "drac_coreutils"
    {
        match argv.get(1) {
            Some(a) if a == "--list" => {
                for n in applet_names() {
                    println!("{n}");
                }
                return ExitCode::from(0);
            }
            Some(a) if a == "--help" || a == "-h" => {
                println!("drac-coreutils {VERSION} — dracOS core utilities (multicall)");
                println!("Usage: drac-coreutils <applet> [args...]");
                println!("   or: <applet> [args...]  (via symlink named after the applet)");
                println!("Applets: {}", applet_names().join(", "));
                return ExitCode::from(0);
            }
            Some(a) if a == "--version" || a == "-V" => {
                println!("drac-coreutils {VERSION}");
                return ExitCode::from(0);
            }
            Some(a) => (a.clone(), argv[2..].to_vec()),
            None => {
                eprintln!("drac-coreutils {VERSION} — usage: drac-coreutils <applet> [args...]");
                eprintln!("Run `drac-coreutils --list` for the applet list.");
                return ExitCode::from(EXIT_USAGE as u8);
            }
        }
    } else {
        (base.to_string(), argv[1..].to_vec())
    };

    ExitCode::from(run_applet(&name, &rest) as u8)
}
