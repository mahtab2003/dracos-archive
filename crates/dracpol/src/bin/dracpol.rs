//! `dracpol` — ask the policy whether a privileged action is
//! allowed (Phase 7 M5).
//!
//! ```text
//! dracpol [--root DIR] check <action> [user]   exit 0 allow, 1 deny, 2 auth-required
//! dracpol [--root DIR] ask <action>            prompt + dracpam auth when required; exit 0/1
//! dracpol [--root DIR] verify-config [--file PATH]
//! ```
//!
//! `check` answers for the named user (default: the invoking user)
//! without authenticating; `ask` is the interactive gate — it
//! prompts for the invoking user's password on the console when the
//! policy says `auth`, verifying it through the dracpam `dracpol`
//! service. Every decision is written to the audit log (best
//! effort: a broken audit log never changes a decision). The root
//! defaults to `/`; `--root` (or `DRAC_ACCOUNT_ROOT`) points it at
//! a test root — the same pattern as `dracdod` and the account
//! tools. A missing or malformed `/etc/dracpol.conf` fails closed:
//! `check`/`ask` deny, `verify-config` exits 1.

use dracaccount::sys::{read_password_tty, ruid, zeroize_string};
use draclog::audit::{current_actor, record};
use dracpol::{load_policy, resolve_caller, resolve_caller_by_name, Decision, Policy};
use std::path::PathBuf;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    println!("dracpol {VERSION} — dracOS policy decisions");
    println!();
    println!("USAGE:");
    println!("    dracpol [--root DIR] check <action> [user]");
    println!("    dracpol [--root DIR] ask <action>");
    println!("    dracpol [--root DIR] verify-config [--file PATH]");
    println!();
    println!("EXIT STATUS (check): 0 allow, 1 deny, 2 auth-required.");
    println!("EXIT STATUS (ask):   0 granted, 1 denied or authentication failed.");
    println!("Every decision is written to the audit log.");
}

fn print_version() {
    println!("dracpol {VERSION}");
}

/// The policy root: `--root` flag, else `DRAC_ACCOUNT_ROOT`, else `/`.
fn resolve_root(args: &[String]) -> Result<(PathBuf, Vec<String>), String> {
    let mut root = std::env::var("DRAC_ACCOUNT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"));
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                let Some(r) = args.get(i) else {
                    return Err("--root needs a directory".to_string());
                };
                root = PathBuf::from(r);
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            "--version" | "-V" => {
                print_version();
                std::process::exit(0);
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    Ok((root, rest))
}

/// Audit a decision, best-effort: a broken audit log is reported
/// on stderr and never changes the decision.
fn audit_decision(actor: &str, decision: Decision, subject: &str, action: &str) {
    let (event, result) = match decision {
        Decision::Allow => ("dracpol.allow", "allow"),
        Decision::Deny => ("dracpol.deny", "deny"),
        Decision::AuthRequired => ("dracpol.auth", "auth-required"),
    };
    if let Err(e) = record(actor, event, subject, result, action) {
        eprintln!("dracpol: warning: audit log failed: {e}");
    }
}

fn cmd_check(root: &PathBuf, args: &[String]) -> ExitCode {
    let Some(action) = args.first() else {
        eprintln!("dracpol: check needs an action");
        return ExitCode::from(2);
    };
    if args.len() > 2 {
        eprintln!("dracpol: check takes at most one user");
        return ExitCode::from(2);
    }
    let policy = match load_policy(root) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("dracpol: cannot load policy: {e}");
            return ExitCode::FAILURE;
        }
    };
    let invoker = resolve_caller(root, ruid());
    let actor = match &invoker {
        Ok(c) => format!("{}({})", c.name, c.uid),
        Err(_) => current_actor(),
    };
    let subject = match args.get(1) {
        Some(name) => match resolve_caller_by_name(root, name) {
            Some(c) => c,
            None => {
                eprintln!("dracpol: no such user '{name}'");
                return ExitCode::FAILURE;
            }
        },
        None => match invoker {
            Ok(c) => c,
            Err(e) => {
                eprintln!("dracpol: cannot resolve invoking user: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let decision = policy.decide(action, &subject);
    println!("{}", decision.as_str());
    audit_decision(&actor, decision, &subject.name, action);
    ExitCode::from(decision.exit_code())
}

fn cmd_ask(root: &PathBuf, args: &[String]) -> ExitCode {
    let Some(action) = args.first() else {
        eprintln!("dracpol: ask needs an action");
        return ExitCode::from(2);
    };
    if args.len() > 1 {
        eprintln!("dracpol: ask takes exactly one action");
        return ExitCode::from(2);
    }
    let policy = match load_policy(root) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("dracpol: cannot load policy: {e}");
            return ExitCode::FAILURE;
        }
    };
    let caller = match resolve_caller(root, ruid()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dracpol: cannot resolve invoking user: {e}");
            return ExitCode::FAILURE;
        }
    };
    let actor = format!("{}({})", caller.name, caller.uid);
    let decision = policy.decide(action, &caller);
    match decision {
        Decision::Allow => {
            println!("allow");
            audit_decision(&actor, decision, &caller.name, action);
            ExitCode::SUCCESS
        }
        Decision::Deny => {
            eprintln!("dracpol: {action} denied for {}", caller.name);
            audit_decision(&actor, decision, &caller.name, action);
            ExitCode::FAILURE
        }
        Decision::AuthRequired => {
            let Some(mut password) = read_password_tty("Password: ") else {
                eprintln!("dracpol: no controlling terminal");
                return ExitCode::FAILURE;
            };
            let pam = match dracpam::Pam::open(root) {
                Ok(p) => p,
                Err(e) => {
                    zeroize_string(&mut password);
                    eprintln!("dracpol: authentication unavailable: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let ok = pam.authenticate("dracpol", &caller.name, &password).is_ok()
                && pam.acct_mgmt("dracpol", &caller.name).is_ok();
            zeroize_string(&mut password);
            if ok {
                println!("allow");
                if let Err(e) = record(&actor, "dracpol.auth", &caller.name, "ok", action) {
                    eprintln!("dracpol: warning: audit log failed: {e}");
                }
                ExitCode::SUCCESS
            } else {
                eprintln!("dracpol: authentication failed");
                if let Err(e) = record(&actor, "dracpol.auth", &caller.name, "fail", action) {
                    eprintln!("dracpol: warning: audit log failed: {e}");
                }
                ExitCode::FAILURE
            }
        }
    }
}

fn cmd_verify_config(root: &PathBuf, args: &[String]) -> ExitCode {
    let mut file: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" => {
                i += 1;
                let Some(f) = args.get(i) else {
                    eprintln!("dracpol: --file needs a path");
                    return ExitCode::from(2);
                };
                file = Some(PathBuf::from(f));
            }
            other => {
                eprintln!("dracpol: unknown verify-config argument '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let path = file.unwrap_or_else(|| dracpol::config_path(root));
    match std::fs::read_to_string(&path) {
        Ok(text) => match Policy::parse(&text) {
            Ok(p) => {
                println!(
                    "dracpol.conf OK: {} rule(s) in {}",
                    p.rules.len(),
                    path.display()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("dracpol: {}: {e}", path.display());
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("dracpol: cannot read {}: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (root, rest) = match resolve_root(&argv) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("dracpol: {e}");
            return ExitCode::from(2);
        }
    };
    let Some(cmd) = rest.first().map(String::as_str) else {
        print_help();
        return ExitCode::from(2);
    };
    let args: Vec<String> = rest[1..].to_vec();
    match cmd {
        "check" => cmd_check(&root, &args),
        "ask" => cmd_ask(&root, &args),
        "verify-config" => cmd_verify_config(&root, &args),
        other => {
            eprintln!("dracpol: unknown subcommand '{other}'");
            print_help();
            ExitCode::from(2)
        }
    }
}
