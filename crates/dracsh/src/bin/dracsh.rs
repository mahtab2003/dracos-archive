//! `dracsh` — the dracOS shell binary.
//!
//! Usage: `dracsh [-c command [name [args...]]] [script [args...]]`.
//! With no arguments and a tty stdin it is an interactive shell;
//! with piped stdin it runs the piped text as a script.

use dracsh::lexer::{lex, LexError};
use dracsh::shell::Shell;
use dracsh::sys;
use std::io::{self, BufRead, Read, Write};

const VERSION: &str = "dracsh 0.1.0 (dracOS Phase 3)";

fn print_help() {
    println!("{VERSION}");
    println!("Usage:");
    println!("  dracsh                  interactive shell (tty stdin)");
    println!("  dracsh -c CMD [NAME [ARGS...]]");
    println!("  dracsh SCRIPT [ARGS...]");
    println!("  dracsh --login | -l     login shell (sources /etc/profile, ~/.profile)");
    println!("  dracsh --version | --help");
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let argv0 = argv
        .first()
        .cloned()
        .unwrap_or_else(|| "dracsh".to_string());
    let mut shell = Shell::new();
    shell.argv0 = argv0.clone();
    shell.login = argv0.starts_with('-');

    let mut args = argv[1..].to_vec();
    let mut login = shell.login;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--login" | "-l" => {
                login = true;
                args.remove(i);
            }
            "--version" => {
                println!("{VERSION}");
                std::process::exit(0);
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            _ => i += 1,
        }
    }
    shell.login = login;

    if login {
        source_profile(&mut shell);
    }

    // `-c command [name [args...]]`
    if args.first().map(|s| s.as_str()) == Some("-c") {
        shell.opt_command = true;
        let command = args.get(1).cloned().unwrap_or_default();
        if let Some(name) = args.get(2) {
            shell.argv0 = name.clone();
        }
        shell.positional = args.get(3..).map(|a| a.to_vec()).unwrap_or_default();
        let status = run_or_report(&mut shell, &command);
        std::process::exit(status);
    }

    // Script file.
    if let Some(script) = args.first() {
        let content = match std::fs::read_to_string(script) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("dracsh: {script}: {e}");
                std::process::exit(1);
            }
        };
        shell.argv0 = script.clone();
        shell.positional = args[1..].to_vec();
        let status = run_or_report(&mut shell, &content);
        std::process::exit(status);
    }

    // No arguments: interactive when stdin is a tty, else run stdin.
    if sys::is_tty(0) {
        repl(&mut shell);
    } else {
        let mut content = String::new();
        let stdin = io::stdin();
        if stdin.lock().read_to_string(&mut content).is_err() {
            std::process::exit(1);
        }
        let status = run_or_report(&mut shell, &content);
        std::process::exit(status);
    }
}

fn run_or_report(shell: &mut Shell, text: &str) -> i32 {
    match shell.run_text(text) {
        Ok(status) => shell.exit_requested.unwrap_or(status),
        Err(e) => {
            eprintln!("dracsh: {e}");
            1
        }
    }
}

/// Login shells source `/etc/profile` then `~/.profile` (missing files
/// are not an error).
fn source_profile(shell: &mut Shell) {
    for file in ["/etc/profile".to_string()] {
        if let Ok(content) = std::fs::read_to_string(&file) {
            let _ = shell.run_text(&content);
        }
    }
    if let Some(home) = shell.get_var("HOME").cloned() {
        let file = format!("{home}/.profile");
        if let Ok(content) = std::fs::read_to_string(&file) {
            let _ = shell.run_text(&content);
        }
    }
    shell.last_status = 0;
    shell.exit_requested = None;
}

fn repl(shell: &mut Shell) {
    shell.interactive = true;
    shell.saved_pgrp = sys::do_getpgrp();
    // The interactive shell ignores the job-control signals; children
    // reset them to default (see exec::reset_child_signals).
    sys::ignore_signal(sys::SIGINT);
    sys::ignore_signal(sys::SIGQUIT);
    sys::ignore_signal(sys::SIGTSTP);
    sys::ignore_signal(sys::SIGTTIN);
    sys::ignore_signal(sys::SIGTTOU);

    let stdin = io::stdin();
    loop {
        for note in shell.reap_jobs() {
            println!("{note}");
        }
        if let Some(code) = shell.exit_requested {
            let _ = io::stdout().flush();
            std::process::exit(code);
        }
        let ps1 = shell
            .get_var("PS1")
            .cloned()
            .unwrap_or_else(|| "dracos$ ".to_string());
        print!("{}", shell.expand_prompt(&ps1));
        let _ = io::stdout().flush();

        // Read one logical command, continuing (PS2) while the input
        // ends in an unterminated quote or substitution.
        let mut input = String::new();
        loop {
            let mut line = String::new();
            match stdin.lock().read_line(&mut line) {
                Ok(0) => {
                    // EOF (Ctrl-D): exit with the last status.
                    println!();
                    let _ = io::stdout().flush();
                    std::process::exit(shell.last_status);
                }
                Ok(_) => {}
                Err(_) => std::process::exit(shell.last_status),
            }
            input.push_str(&line);
            match lex(&input) {
                Ok(_) => break,
                Err(LexError::Unterminated(_)) => {
                    let ps2 = shell
                        .get_var("PS2")
                        .cloned()
                        .unwrap_or_else(|| "> ".to_string());
                    print!("{}", shell.expand_prompt(&ps2));
                    let _ = io::stdout().flush();
                }
                Err(_) => break, // run_text will report the real error
            }
        }
        if input.trim().is_empty() {
            continue;
        }
        match shell.run_text(&input) {
            Ok(status) => shell.last_status = status,
            Err(e) => {
                eprintln!("dracsh: {e}");
                shell.last_status = 1;
            }
        }
    }
}
