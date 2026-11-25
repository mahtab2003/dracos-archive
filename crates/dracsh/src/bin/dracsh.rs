//! `dracsh` — the dracOS shell binary.
//!
//! Usage: `dracsh [-c command [name [args...]]] [script [args...]]`.
//! With no arguments and a tty stdin it is an interactive shell;
//! with piped stdin it runs the piped text as a script.

use dracsh::lexer::{lex, LexError};
use dracsh::lineedit::{read_line, KeyParser, ReadLineOutcome};
use dracsh::shell::Shell;
use dracsh::sys;
use std::io::{self, Read, Write};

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
    let status = match shell.run_text(text) {
        Ok(status) => shell.exit_requested.unwrap_or(status),
        Err(e) => {
            eprintln!("dracsh: {e}");
            1
        }
    };
    // The shell is exiting: run the EXIT trap (once) first.
    shell.run_exit_trap();
    status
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
    load_history(shell);
    // One key parser for the whole session: keys decoded from a chunk
    // that held several lines stay queued for the next read_line call
    // (a paste, or input sent while a command was still running).
    let mut parser = KeyParser::new();

    loop {
        for note in shell.reap_jobs() {
            println!("{note}");
        }
        if let Some(code) = shell.exit_requested {
            shell.run_exit_trap();
            let _ = io::stdout().flush();
            std::process::exit(code);
        }
        let ps1 = shell
            .get_var("PS1")
            .cloned()
            .unwrap_or_else(|| "dracos$ ".to_string());
        let prompt = shell.expand_prompt(&ps1);

        // Read one logical command with line editing, continuing
        // (PS2) while the input ends in an unterminated quote or
        // substitution, or a heredoc still needs its body.
        let mut input = String::new();
        let mut eof = false;
        loop {
            match read_line(
                &prompt_or_continuation(shell, &input, &prompt),
                &mut shell.history,
                &mut parser,
            ) {
                ReadLineOutcome::Line(line) => {
                    input.push_str(&line);
                    input.push('\n');
                }
                ReadLineOutcome::Interrupt => {
                    // Ctrl-C on an empty line: fresh prompt.
                    input.clear();
                    break;
                }
                ReadLineOutcome::Eof => {
                    eof = true;
                    break;
                }
            }
            match lex(&input) {
                Ok(out) if out.incomplete.is_empty() => break,
                Ok(_) => {}                          // heredoc body still coming: PS2
                Err(LexError::Unterminated(_)) => {} // PS2
                Err(_) => break,                     // run_text will report the real error
            }
        }
        if eof {
            shell.run_exit_trap();
            let _ = io::stdout().flush();
            std::process::exit(shell.last_status);
        }
        if input.trim().is_empty() {
            continue;
        }
        record_history(shell, &input);
        match shell.run_text(&input) {
            Ok(status) => shell.last_status = status,
            Err(e) => {
                eprintln!("dracsh: {e}");
                shell.last_status = 1;
            }
        }
    }
}

/// The prompt for the next physical line: PS1 for the first line of
/// a command, PS2 once input has started.
fn prompt_or_continuation(shell: &Shell, input: &str, ps1: &str) -> String {
    if input.is_empty() {
        ps1.to_string()
    } else {
        let ps2 = shell
            .get_var("PS2")
            .cloned()
            .unwrap_or_else(|| "> ".to_string());
        shell.expand_prompt(&ps2)
    }
}

/// `HISTSIZE` (default 500) caps the in-memory list.
fn hist_size(shell: &Shell, name: &str) -> usize {
    shell
        .get_var(name)
        .and_then(|v| v.parse().ok())
        .unwrap_or(500)
}

/// Load `$HISTFILE` (default `~/.dracsh_history`) into the history
/// list, keeping the last `HISTFILESIZE` entries.
fn load_history(shell: &mut Shell) {
    let file = match shell.get_var("HISTFILE").cloned() {
        Some(f) if !f.is_empty() => f,
        Some(_) => return, // HISTFILE set but empty: no file.
        None => match shell.get_var("HOME").cloned() {
            Some(home) => format!("{home}/.dracsh_history"),
            None => return,
        },
    };
    shell.history_file = Some(file.clone());
    if let Ok(content) = std::fs::read_to_string(&file) {
        let max = hist_size(shell, "HISTFILESIZE");
        let lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
        let skip = lines.len().saturating_sub(max);
        shell.history = lines[skip..].to_vec();
        shell.history_saved = shell.history.len();
    }
}

/// Record one logical command in history and append it to the
/// history file (when one is configured).
fn record_history(shell: &mut Shell, input: &str) {
    let line = input.trim_end_matches('\n');
    if line.is_empty() {
        return;
    }
    let max = hist_size(shell, "HISTSIZE");
    shell.history.push(line.to_string());
    if shell.history.len() > max {
        let excess = shell.history.len() - max;
        shell.history.drain(..excess);
        shell.history_saved = shell.history_saved.saturating_sub(excess);
    }
    if let Some(file) = shell.history_file.clone() {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
        {
            let _ = writeln!(f, "{line}");
            shell.history_saved = shell.history.len();
        }
    }
}
