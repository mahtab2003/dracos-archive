//! dracsh builtins.
//!
//! Builtins run in the shell process when they are a lone command
//! (so `cd`/`export` affect the shell); inside a pipeline they run in
//! a forked child (see exec.rs). `env` with arguments is *not* a
//! builtin here — exec.rs falls through to the external `/usr/bin/env`.

use crate::jobs::JobState;
use crate::shell::{Flow, HashEntry, Shell};
use crate::sys;
use crate::testexpr::eval_test;
use std::io::{self, BufRead, Write};

pub const BUILTINS: &[&str] = &[
    ":", ".", "source", "[", "alias", "bg", "break", "cd", "command", "continue", "echo", "eval",
    "exec", "exit", "export", "false", "fg", "getopts", "hash", "history", "jobs", "kill",
    "printf", "pwd", "read", "readonly", "return", "set", "shift", "test", "trap", "true", "type",
    "umask", "unalias", "unset", "wait", "env",
];

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.contains(&name)
}

fn eprint(msg: &str) {
    let _ = io::stderr().write_all(format!("dracsh: {msg}\n").as_bytes());
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn shell_quote(value: &str) -> String {
    // `'...'` with embedded `'` as `'\''`.
    let mut out = String::from("'");
    for c in value.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Run a builtin. Returns `Ok(status)`. The caller sets
/// `shell.last_status` and handles `shell.exit_requested`.
pub fn run_builtin(shell: &mut Shell, name: &str, args: &[String]) -> io::Result<i32> {
    match name {
        ":" | "true" => Ok(0),
        "false" => Ok(1),
        "cd" => builtin_cd(shell, args),
        "pwd" => builtin_pwd(shell, args),
        "echo" => builtin_echo(args),
        "printf" => builtin_printf(args),
        "exit" => builtin_exit(shell, args),
        "export" => builtin_export(shell, args, true),
        "readonly" => builtin_export(shell, args, false),
        "unset" => builtin_unset(shell, args),
        "set" => builtin_set(shell, args),
        "shift" => builtin_shift(shell, args),
        "umask" => builtin_umask(args),
        "test" => builtin_test(args, false),
        "[" => builtin_test(args, true),
        "type" => builtin_type(shell, args),
        "env" => builtin_env(shell, args),
        "read" => builtin_read(shell, args),
        "eval" => {
            let text = args.join(" ");
            shell.run_text(&text)
        }
        "." | "source" => builtin_source(shell, args),
        "exec" => builtin_exec(shell, args),
        "jobs" => builtin_jobs(shell),
        "fg" => builtin_fg(shell, args),
        "bg" => builtin_bg(shell, args),
        "wait" => builtin_wait(shell, args),
        "kill" => builtin_kill(shell, args),
        "break" | "continue" => builtin_break_continue(shell, name, args),
        "return" => builtin_return(shell, args),
        "command" => builtin_command(shell, args),
        "hash" => builtin_hash(shell, args),
        "getopts" => builtin_getopts(shell, args),
        "alias" => builtin_alias(shell, args),
        "unalias" => builtin_unalias(shell, args),
        "trap" => builtin_trap(shell, args),
        "history" => builtin_history(shell, args),
        _ => Ok(127),
    }
}

/// Print one alias in bash's `alias name='value'` form.
fn print_alias(name: &str, value: &str) {
    println!("alias {}='{}'", name, value.replace('\'', "'\\''"));
}

fn builtin_alias(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    // `alias` / `alias -p`: list all aliases, sorted by name.
    if args.is_empty() || (args.len() == 1 && args[0] == "-p") {
        let mut names: Vec<&String> = shell.aliases.keys().collect();
        names.sort();
        for n in names {
            print_alias(n, &shell.aliases[n]);
        }
        return Ok(0);
    }
    let mut status = 0;
    for arg in args {
        match arg.split_once('=') {
            Some((name, value)) => {
                if !valid_name(name) {
                    eprint(&format!("alias: `{arg}`: not a valid identifier"));
                    status = 1;
                    continue;
                }
                shell.aliases.insert(name.to_string(), value.to_string());
            }
            None => {
                if !valid_name(arg) {
                    eprint(&format!("alias: `{arg}`: not a valid identifier"));
                    status = 1;
                    continue;
                }
                match shell.aliases.get(arg) {
                    Some(v) => print_alias(arg, v),
                    None => {
                        eprint(&format!("alias: {arg}: not found"));
                        status = 1;
                    }
                }
            }
        }
    }
    Ok(status)
}

fn builtin_unalias(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    if args.is_empty() {
        eprint("unalias: usage: unalias [-a] name [name ...]");
        return Ok(2);
    }
    if args[0] == "-a" {
        shell.aliases.clear();
        return Ok(0);
    }
    let mut status = 0;
    for name in args {
        if shell.aliases.remove(name).is_none() {
            eprint(&format!("unalias: {name}: not found"));
            status = 1;
        }
    }
    Ok(status)
}

/// Print one trap in bash's `trap -- 'command' SIGNAME` form.
fn print_trap(sig: i32, action: &crate::trap::TrapAction) {
    let name = crate::trap::signal_name_full(sig).unwrap_or_else(|| sig.to_string());
    let cmd = match action {
        crate::trap::TrapAction::Command(c) => c.replace('\'', "'\\''"),
        crate::trap::TrapAction::Ignore => String::new(),
    };
    println!("trap -- '{cmd}' {name}");
}

fn builtin_trap(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    use crate::trap::{signal_name_full, signal_number_full, TrapAction};
    // `trap`: list all traps (EXIT first, then signals by number,
    // then ERR), as bash does.
    if args.is_empty() {
        let mut keys: Vec<i32> = shell.traps.keys().copied().collect();
        // Sort: EXIT (0) first, then signals ascending, ERR (-1) last.
        keys.sort_by_key(|k| match *k {
            0 => (0, 0),
            n if n > 0 => (1, n),
            _ => (2, 0),
        });
        for k in keys {
            print_trap(k, &shell.traps[&k]);
        }
        return Ok(0);
    }
    if args[0] == "-l" {
        // Numbered signal list, 5 per line, as bash prints it.
        let mut nums: Vec<i32> = (1..=64).filter(|n| *n != 32 && *n != 33).collect();
        nums.sort();
        for (i, n) in nums.iter().enumerate() {
            let name = signal_name_full(*n).unwrap_or_default();
            // A tab follows each entry except the 5th on a line,
            // where the newline takes its place (bash does the same;
            // the final partial line keeps its trailing tab).
            if i % 5 == 4 {
                println!("{:>2}) {}", n, name);
            } else {
                print!("{:>2}) {}\t", n, name);
            }
        }
        if nums.len() % 5 != 0 {
            println!();
        }
        return Ok(0);
    }
    if args[0] == "-p" {
        let mut status = 0;
        if args.len() == 1 {
            let mut keys: Vec<i32> = shell.traps.keys().copied().collect();
            keys.sort_by_key(|k| match *k {
                0 => (0, 0),
                n if n > 0 => (1, n),
                _ => (2, 0),
            });
            for k in keys {
                print_trap(k, &shell.traps[&k]);
            }
            return Ok(0);
        }
        for spec in &args[1..] {
            match signal_number_full(spec) {
                Some(sig) => match shell.traps.get(&sig) {
                    Some(action) => print_trap(sig, action),
                    None => {}
                },
                None => {
                    eprint(&format!("trap: {spec}: invalid signal specification"));
                    status = 1;
                }
            }
        }
        return Ok(status);
    }
    // `trap [arg] signal...`
    if args.len() < 2 {
        eprint("trap: usage: trap [-lp] [[arg] signal_spec ...]");
        return Ok(2);
    }
    let arg = args[0].clone();
    let mut status = 0;
    for spec in &args[1..] {
        let sig = match signal_number_full(spec) {
            Some(s) => s,
            None => {
                eprint(&format!("trap: {spec}: invalid signal specification"));
                status = 1;
                continue;
            }
        };
        // SIGKILL/SIGSTOP cannot be caught: bash accepts the trap
        // silently and it has no effect.
        if sig == 9 || sig == 19 {
            continue;
        }
        if arg == "-" {
            shell.clear_trap(sig);
        } else if arg.is_empty() {
            shell.set_trap(sig, TrapAction::Ignore);
        } else {
            shell.set_trap(sig, TrapAction::Command(arg.clone()));
        }
    }
    Ok(status)
}

fn builtin_history(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let histfile = |shell: &Shell, arg: Option<&String>| -> Option<String> {
        arg.cloned().or_else(|| {
            shell
                .get_var("HISTFILE")
                .filter(|v| !v.is_empty())
                .cloned()
                .or_else(|| shell.history_file.clone())
        })
    };
    let mut i = 0;
    let mut status = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-c" => {
                shell.history.clear();
                shell.history_saved = 0;
                i += 1;
            }
            "-d" => {
                i += 1;
                let offset: usize = match args.get(i).and_then(|a| a.parse().ok()) {
                    Some(n) if n >= 1 && n <= shell.history.len() => n,
                    _ => {
                        eprint(&format!(
                            "history: {}: history position out of range",
                            args.get(i).cloned().unwrap_or_default()
                        ));
                        return Ok(1);
                    }
                };
                shell.history.remove(offset - 1);
                if shell.history_saved >= offset {
                    shell.history_saved -= 1;
                }
                i += 1;
            }
            "-a" | "-w" | "-r" | "-n" => {
                let op = args[i].clone();
                i += 1;
                let file = match histfile(shell, args.get(i)) {
                    Some(f) => f,
                    None => {
                        eprint("history: HISTFILE not set");
                        return Ok(1);
                    }
                };
                if args.get(i).is_some() {
                    i += 1;
                }
                match op.as_str() {
                    "-a" => {
                        // Append entries not yet in the file.
                        if shell.history.len() > shell.history_saved {
                            use std::io::Write as _;
                            match std::fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&file)
                            {
                                Ok(mut f) => {
                                    for line in &shell.history[shell.history_saved..] {
                                        let _ = writeln!(f, "{line}");
                                    }
                                    shell.history_saved = shell.history.len();
                                }
                                Err(e) => {
                                    eprint(&format!("history: {file}: {e}"));
                                    status = 1;
                                }
                            }
                        }
                    }
                    "-w" => {
                        use std::io::Write as _;
                        match std::fs::File::create(&file) {
                            Ok(mut f) => {
                                for line in &shell.history {
                                    let _ = writeln!(f, "{line}");
                                }
                                shell.history_saved = shell.history.len();
                            }
                            Err(e) => {
                                eprint(&format!("history: {file}: {e}"));
                                status = 1;
                            }
                        }
                    }
                    _ => {
                        // `-r` / `-n`: read the file's lines into the
                        // history list (`-n` is treated as `-r` here:
                        // the shell does not track per-line read
                        // offsets across files).
                        match std::fs::read_to_string(&file) {
                            Ok(content) => {
                                for line in content.lines() {
                                    shell.history.push(line.to_string());
                                }
                            }
                            Err(e) => {
                                eprint(&format!("history: {file}: {e}"));
                                status = 1;
                            }
                        }
                    }
                }
            }
            a if a.starts_with('-') && a.len() > 1 => {
                eprint(&format!("history: {a}: invalid option"));
                return Ok(2);
            }
            _ => {
                // A bare number lists from that entry on; anything
                // else is ignored (bash: `history N` lists the last
                // N entries — approximated here as "from entry N").
                i += 1;
            }
        }
    }
    // No file option given: print the list (numbered from 1).
    if !args
        .iter()
        .any(|a| matches!(a.as_str(), "-a" | "-w" | "-r" | "-n" | "-c" | "-d"))
    {
        let from: usize = args
            .first()
            .and_then(|a| a.parse().ok())
            .unwrap_or(1)
            .max(1);
        for (idx, line) in shell.history.iter().enumerate() {
            if idx + 1 >= from {
                println!("{:>5}  {line}", idx + 1);
            }
        }
    }
    Ok(status)
}

fn builtin_cd(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let target = match args.first().map(|s| s.as_str()) {
        None => shell
            .get_var("HOME")
            .cloned()
            .unwrap_or_else(|| "/".to_string()),
        Some("-") => match shell.get_var("OLDPWD").cloned() {
            Some(d) => {
                println!("{d}");
                d
            }
            None => {
                eprint("cd: OLDPWD not set");
                return Ok(1);
            }
        },
        Some(d) => d.to_string(),
    };
    match sys::do_chdir(&target) {
        Ok(()) => {
            let old_pwd = shell.get_var("PWD").cloned().unwrap_or_default();
            let new_pwd = sys::do_getcwd().unwrap_or(target.clone());
            let _ = shell.set_var("OLDPWD", &old_pwd, false);
            let _ = shell.set_var("PWD", &new_pwd, false);
            Ok(0)
        }
        Err(e) => {
            eprint(&format!("cd: {target}: {e}"));
            Ok(1)
        }
    }
}

fn builtin_pwd(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let physical = args.iter().any(|a| a == "-P");
    if args.iter().any(|a| a != "-L" && a != "-P") {
        eprint("pwd: usage: pwd [-L|-P]");
        return Ok(2);
    }
    let dir = if physical {
        sys::do_getcwd()
    } else {
        match shell.get_var("PWD") {
            Some(p) => Ok(p.clone()),
            None => sys::do_getcwd(),
        }
    };
    match dir {
        Ok(d) => {
            println!("{d}");
            Ok(0)
        }
        Err(e) => {
            eprint(&format!("pwd: {e}"));
            Ok(1)
        }
    }
}

fn builtin_echo(args: &[String]) -> io::Result<i32> {
    let mut newline = true;
    let mut escapes = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| matches!(c, 'n' | 'e' | 'E'))
        {
            for c in a[1..].chars() {
                match c {
                    'n' => newline = false,
                    'e' => escapes = true,
                    'E' => escapes = false,
                    _ => {}
                }
            }
            i += 1;
        } else {
            break;
        }
    }
    let mut out = String::new();
    for (j, a) in args[i..].iter().enumerate() {
        if j > 0 {
            out.push(' ');
        }
        if escapes {
            out.push_str(&expand_escapes(a, false));
        } else {
            out.push_str(a);
        }
    }
    if newline {
        out.push('\n');
    }
    print!("{out}");
    let _ = io::stdout().flush();
    Ok(0)
}

/// Expand `\n \t \\ \a \b \f \r \v \0ooo \xHH` escapes. When
/// `stop_on_c` is set, `\c` returns `None` (output stops there).
fn expand_escapes(s: &str, stop_on_c: bool) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('a') => out.push('\x07'),
            Some('b') => out.push('\x08'),
            Some('f') => out.push('\x0c'),
            Some('v') => out.push('\x0b'),
            Some('\\') => out.push('\\'),
            Some('c') if stop_on_c => return out,
            Some('c') => out.push('c'),
            Some('0') => {
                let mut val: u32 = 0;
                let mut count = 0;
                while count < 3 {
                    match chars.peek() {
                        Some(d) if ('0'..='7').contains(d) => {
                            val = val * 8 + d.to_digit(8).unwrap();
                            chars.next();
                            count += 1;
                        }
                        _ => break,
                    }
                }
                if let Some(ch) = char::from_u32(val) {
                    out.push(ch);
                }
            }
            Some('x') => {
                let mut val: u32 = 0;
                let mut count = 0;
                while count < 2 {
                    match chars.peek() {
                        Some(d) if d.is_ascii_hexdigit() => {
                            val = val * 16 + d.to_digit(16).unwrap();
                            chars.next();
                            count += 1;
                        }
                        _ => break,
                    }
                }
                if count > 0 {
                    if let Some(ch) = char::from_u32(val) {
                        out.push(ch);
                    }
                } else {
                    out.push('x');
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn builtin_printf(args: &[String]) -> io::Result<i32> {
    if args.is_empty() {
        eprint("printf: usage: printf FORMAT [ARGUMENT]...");
        return Ok(2);
    }
    let format = &args[0];
    let items = parse_printf_format(format);
    let has_spec = items.iter().any(|i| matches!(i, FmtItem::Spec(_)));
    let mut out = String::new();
    let mut arg_idx = 1usize;
    let mut status = 0;
    loop {
        let mut consumed = 0usize;
        for item in &items {
            match item {
                FmtItem::Literal(s) => out.push_str(s),
                FmtItem::Spec(spec) => {
                    let (text, used) = render_spec(spec, &args[arg_idx + consumed..], &mut status);
                    out.push_str(&text);
                    consumed += used;
                    if spec.stop {
                        print!("{out}");
                        let _ = io::stdout().flush();
                        return Ok(status);
                    }
                }
            }
        }
        arg_idx += consumed;
        if !has_spec || arg_idx >= args.len() {
            break;
        }
    }
    print!("{out}");
    let _ = io::stdout().flush();
    Ok(status)
}

#[derive(Debug, Clone)]
enum FmtItem {
    Literal(String),
    Spec(PrintfSpec),
}

#[derive(Debug, Clone)]
struct PrintfSpec {
    left: bool,
    zero: bool,
    width: Option<usize>,
    width_star: bool,
    prec: Option<usize>,
    prec_star: bool,
    conv: char,
    stop: bool, // `\c` seen while rendering (not used here)
}

fn parse_printf_format(format: &str) -> Vec<FmtItem> {
    let mut items = Vec::new();
    let mut lit = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // Escapes in the format string; `\c` stops all output.
            match chars.next() {
                Some('n') => lit.push('\n'),
                Some('t') => lit.push('\t'),
                Some('r') => lit.push('\r'),
                Some('a') => lit.push('\x07'),
                Some('b') => lit.push('\x08'),
                Some('f') => lit.push('\x0c'),
                Some('v') => lit.push('\x0b'),
                Some('\\') => lit.push('\\'),
                Some('c') => {
                    if !lit.is_empty() {
                        items.push(FmtItem::Literal(std::mem::take(&mut lit)));
                    }
                    return items; // output stops here
                }
                Some('0') => {
                    let mut val: u32 = 0;
                    let mut count = 0;
                    while count < 3 {
                        match chars.peek() {
                            Some(d) if ('0'..='7').contains(d) => {
                                val = val * 8 + d.to_digit(8).unwrap();
                                chars.next();
                                count += 1;
                            }
                            _ => break,
                        }
                    }
                    if let Some(ch) = char::from_u32(val) {
                        lit.push(ch);
                    }
                }
                Some(other) => {
                    lit.push('\\');
                    lit.push(other);
                }
                None => lit.push('\\'),
            }
            continue;
        }
        if c != '%' {
            lit.push(c);
            continue;
        }
        // Conversion specification.
        if chars.peek() == Some(&'%') {
            chars.next();
            lit.push('%');
            continue;
        }
        if !lit.is_empty() {
            items.push(FmtItem::Literal(std::mem::take(&mut lit)));
        }
        let mut spec = PrintfSpec {
            left: false,
            zero: false,
            width: None,
            width_star: false,
            prec: None,
            prec_star: false,
            conv: 's',
            stop: false,
        };
        while let Some(&f) = chars.peek() {
            match f {
                '-' => spec.left = true,
                '0' => spec.zero = true,
                '+' | ' ' | '#' => {}
                _ => break,
            }
            chars.next();
        }
        if chars.peek() == Some(&'*') {
            chars.next();
            spec.width_star = true;
        } else {
            let mut w = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    w.push(d);
                    chars.next();
                } else {
                    break;
                }
            }
            if !w.is_empty() {
                spec.width = w.parse().ok();
            }
        }
        if chars.peek() == Some(&'.') {
            chars.next();
            if chars.peek() == Some(&'*') {
                chars.next();
                spec.prec_star = true;
            } else {
                let mut p = String::new();
                while let Some(&d) = chars.peek() {
                    if d.is_ascii_digit() {
                        p.push(d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                spec.prec = p.parse().ok();
            }
        }
        match chars.next() {
            Some(
                conv @ ('d' | 'i' | 'u' | 'o' | 'x' | 'X' | 'c' | 's' | 'b' | 'e' | 'f' | 'g' | 'E'
                | 'F' | 'G'),
            ) => {
                spec.conv = conv;
            }
            Some(other) => {
                // Unknown conversion: print it literally, like bash.
                items.push(FmtItem::Literal(format!("%{other}")));
                continue;
            }
            None => {
                items.push(FmtItem::Literal("%".to_string()));
                break;
            }
        }
        items.push(FmtItem::Spec(spec));
    }
    if !lit.is_empty() {
        items.push(FmtItem::Literal(lit));
    }
    items
}

fn render_spec(spec: &PrintfSpec, args: &[String], status: &mut i32) -> (String, usize) {
    let mut used = 0usize;
    let mut width = spec.width;
    if spec.width_star {
        width = args.first().and_then(|a| a.parse::<usize>().ok());
        used += 1;
    }
    let mut prec = spec.prec;
    if spec.prec_star {
        prec = args.get(used).and_then(|a| a.parse::<usize>().ok());
        used += 1;
    }
    let arg = args.get(used).cloned().unwrap_or_default();
    used += 1;
    let mut body = match spec.conv {
        'd' | 'i' => {
            let n: i64 = parse_printf_int(&arg, status);
            match prec {
                Some(p) => {
                    let sign = if n < 0 { "-" } else { "" };
                    format!("{sign}{:0>width$}", n.unsigned_abs(), width = p)
                }
                None => n.to_string(),
            }
        }
        'u' => {
            let n: u64 = parse_printf_uint(&arg, status);
            match prec {
                Some(p) => format!("{:0>width$}", n, width = p),
                None => n.to_string(),
            }
        }
        'o' => {
            let n: u64 = parse_printf_uint(&arg, status);
            match prec {
                Some(p) => format!("{:0>width$}", format!("{n:o}"), width = p),
                None => format!("{n:o}"),
            }
        }
        'x' => {
            let n: u64 = parse_printf_uint(&arg, status);
            match prec {
                Some(p) => format!("{:0>width$}", format!("{n:x}"), width = p),
                None => format!("{n:x}"),
            }
        }
        'X' => {
            let n: u64 = parse_printf_uint(&arg, status);
            match prec {
                Some(p) => format!("{:0>width$}", format!("{n:X}"), width = p),
                None => format!("{n:X}"),
            }
        }
        'c' => arg
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default(),
        'b' => expand_escapes(&arg, false),
        'e' | 'E' | 'f' | 'F' | 'g' | 'G' => {
            let n: f64 = arg.trim().parse().unwrap_or_else(|_| {
                eprint(&format!("printf: {arg:?}: invalid number"));
                *status = 1;
                0.0
            });
            let p = prec.unwrap_or(6);
            match spec.conv {
                'e' => format!("{n:.p$e}"),
                'E' => format!("{n:.p$E}"),
                'f' | 'F' => format!("{n:.p$}"),
                'g' => format!("{n:.p$}"),
                _ => format!("{n:.p$E}"),
            }
        }
        _ => {
            // %s
            match prec {
                Some(p) => arg.chars().take(p).collect(),
                None => arg,
            }
        }
    };
    if let Some(w) = width {
        if body.chars().count() < w {
            let pad = w - body.chars().count();
            let pad_char = if spec.zero && !spec.left { '0' } else { ' ' };
            if spec.left {
                body.push_str(&pad_char.to_string().repeat(pad));
            } else if spec.zero && (body.starts_with('-') || body.starts_with('+')) {
                let (sign, rest) = body.split_at(1);
                body = format!("{sign}{}{rest}", pad_char.to_string().repeat(pad));
            } else {
                body = format!("{}{body}", pad_char.to_string().repeat(pad));
            }
        }
    }
    (body, used)
}

fn parse_printf_int(arg: &str, status: &mut i32) -> i64 {
    let t = arg.trim();
    if t.is_empty() {
        return 0;
    }
    // A leading `'` or `"` takes the next character's code (bash).
    if let Some(c) = t.strip_prefix('\'').or_else(|| t.strip_prefix('"')) {
        return c.chars().next().map(|c| c as i64).unwrap_or(0);
    }
    match t.parse::<i64>() {
        Ok(n) => n,
        Err(_) => {
            eprint(&format!("printf: {arg:?}: invalid number"));
            *status = 1;
            0
        }
    }
}

fn parse_printf_uint(arg: &str, status: &mut i32) -> u64 {
    parse_printf_int(arg, status) as u64
}

fn builtin_exit(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let status = match args.first() {
        None => shell.last_status,
        Some(a) => match a.trim().parse::<i32>() {
            Ok(n) => n & 0xff,
            Err(_) => {
                eprint(&format!("exit: {a}: numeric argument required"));
                2
            }
        },
    };
    shell.exit_requested = Some(status);
    Ok(status)
}

fn builtin_export(shell: &mut Shell, args: &[String], export: bool) -> io::Result<i32> {
    if args.is_empty() {
        let mut names: Vec<&String> = if export {
            shell.exported.iter().collect()
        } else {
            shell.readonly.iter().collect()
        };
        names.sort();
        let keyword = if export { "declare -x" } else { "declare -r" };
        for n in names {
            let v = shell.get_var(n).cloned().unwrap_or_default();
            println!(
                "{keyword} {n}=\"{}\"",
                v.replace('\\', "\\\\").replace('"', "\\\"")
            );
        }
        return Ok(0);
    }
    let mut status = 0;
    for arg in args {
        match arg.split_once('=') {
            Some((name, value)) => {
                if !valid_name(name) {
                    eprint(&format!(
                        "{}: `{arg}`: not a valid identifier",
                        if export { "export" } else { "readonly" }
                    ));
                    status = 1;
                    continue;
                }
                if let Err(e) = shell.set_var(name, value, export) {
                    eprint(&e);
                    status = 1;
                    continue;
                }
                if !export {
                    shell.readonly.insert(name.to_string());
                }
            }
            None => {
                if !valid_name(arg) {
                    eprint(&format!(
                        "{}: `{arg}`: not a valid identifier",
                        if export { "export" } else { "readonly" }
                    ));
                    status = 1;
                    continue;
                }
                if export {
                    shell.exported.insert(arg.clone());
                } else {
                    shell.readonly.insert(arg.clone());
                }
            }
        }
    }
    Ok(status)
}

fn builtin_unset(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let mut status = 0;
    let mut names = args;
    if names.first().map(|s| s.as_str()) == Some("-f") {
        // `unset -f name...` removes functions.
        for name in &names[1..] {
            if shell.functions.remove(name).is_none() {
                eprint(&format!("unset: {name}: not a function"));
                status = 1;
            }
        }
        return Ok(status);
    }
    if names.first().map(|s| s.as_str()) == Some("-v") {
        names = &names[1..];
    }
    for name in names {
        if let Err(e) = shell.unset_var(name) {
            eprint(&e);
            status = 1;
        }
    }
    Ok(status)
}

/// Set one `set -o` option by name.
fn set_option(shell: &mut Shell, name: &str, enable: bool) -> Result<(), String> {
    match name {
        "errexit" => shell.opt_errexit = enable,
        "nounset" => shell.opt_nounset = enable,
        "xtrace" => shell.opt_xtrace = enable,
        _ => return Err(format!("set: -o: {name}: invalid option name")),
    }
    Ok(())
}

/// Print the tracked `set -o` options. `set -o` prints `name on/off`;
/// `set +o` prints them as commands. Format matches bash exactly:
/// the name padded to 15 columns, a tab, then `on` / `off`.
fn print_set_o(shell: &Shell, plus_o: bool) {
    for (name, on) in [
        ("errexit", shell.opt_errexit),
        ("nounset", shell.opt_nounset),
        ("xtrace", shell.opt_xtrace),
    ] {
        if plus_o {
            println!("set {}o {name}", if on { '-' } else { '+' });
        } else {
            println!("{name:<15}\t{}", if on { "on" } else { "off" });
        }
    }
}

fn builtin_set(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    if args.is_empty() {
        let mut names: Vec<&String> = shell.vars.keys().collect();
        names.sort();
        for n in names {
            let v = shell.vars.get(n).unwrap();
            println!("{n}={}", shell_quote(v));
        }
        return Ok(0);
    }
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if a == "-" {
            // `set -` turns tracing off (bash also turns off -v).
            shell.opt_xtrace = false;
            i += 1;
            break;
        }
        if a == "-o" || a == "+o" {
            let enable = a == "-o";
            match args.get(i + 1) {
                None => {
                    print_set_o(shell, !enable);
                    return Ok(0);
                }
                Some(name) => {
                    if let Err(e) = set_option(shell, name, enable) {
                        eprint(&e);
                        return Ok(1);
                    }
                    i += 2;
                    continue;
                }
            }
        }
        if (a.starts_with('-') || a.starts_with('+'))
            && a.len() > 1
            && a[1..].chars().all(|c| c.is_ascii_alphabetic())
        {
            let enable = a.starts_with('-');
            for c in a[1..].chars() {
                match c {
                    'e' => shell.opt_errexit = enable,
                    'u' => shell.opt_nounset = enable,
                    'x' => shell.opt_xtrace = enable,
                    _ => {
                        eprint(&format!("set: -{c}: invalid option"));
                        return Ok(1);
                    }
                }
            }
            i += 1;
            continue;
        }
        break;
    }
    shell.positional = args[i..].to_vec();
    Ok(0)
}

fn builtin_shift(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let n: usize = match args.first() {
        None => 1,
        Some(a) => match a.parse() {
            Ok(v) => v,
            Err(_) => {
                eprint(&format!("shift: {a}: numeric argument required"));
                return Ok(1);
            }
        },
    };
    if n > shell.positional.len() {
        eprint("shift: shift count out of range");
        return Ok(1);
    }
    shell.positional.drain(..n);
    Ok(0)
}

fn builtin_umask(args: &[String]) -> io::Result<i32> {
    match args.first() {
        None => {
            // Read the current mask without changing it.
            let cur = sys::do_umask(0o777);
            sys::do_umask(cur);
            println!("{cur:04o}");
            Ok(0)
        }
        Some(a) => match u32::from_str_radix(a.trim(), 8) {
            Ok(m) if m <= 0o777 => {
                sys::do_umask(m);
                Ok(0)
            }
            _ => {
                eprint(&format!("umask: {a}: invalid mask"));
                Ok(1)
            }
        },
    }
}

fn builtin_test(args: &[String], bracket: bool) -> io::Result<i32> {
    let args = if bracket {
        match args.last() {
            Some(last) if last == "]" => &args[..args.len() - 1],
            _ => {
                eprint("[: missing `]`");
                return Ok(2);
            }
        }
    } else {
        args
    };
    match eval_test(args) {
        Ok(true) => Ok(0),
        Ok(false) => Ok(1),
        Err(e) => {
            eprint(&e);
            Ok(2)
        }
    }
}

fn builtin_type(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    if args.is_empty() {
        eprint("type: usage: type NAME...");
        return Ok(2);
    }
    let mut status = 0;
    for name in args {
        if let Some(value) = shell.aliases.get(name) {
            println!("{name} is aliased to `{value}'");
        } else if shell.functions.contains_key(name) {
            println!("{name} is a function");
        } else if is_builtin(name) {
            println!("{name} is a shell builtin");
        } else if let Some(path) = shell.resolve_command(name) {
            println!("{name} is {path}");
        } else {
            eprint(&format!("type: {name}: not found"));
            status = 1;
        }
    }
    Ok(status)
}

fn builtin_env(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    if !args.is_empty() {
        // With arguments this is the external `env` (handled by exec.rs
        // falling through); reaching here means no external env exists.
        eprint("env: arguments are not supported by the builtin (no /usr/bin/env found)");
        return Ok(127);
    }
    for kv in shell.child_env() {
        println!("{kv}");
    }
    Ok(0)
}

fn builtin_read(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let mut raw = false;
    let mut prompt: Option<String> = None;
    let mut names: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-r" => raw = true,
            "-p" => {
                i += 1;
                prompt = args.get(i).cloned();
            }
            a if a.starts_with('-') && a.len() > 1 => {
                eprint(&format!("read: unsupported option: {a}"));
                return Ok(2);
            }
            _ => names.push(args[i].clone()),
        }
        i += 1;
    }
    if names.is_empty() {
        names.push("REPLY".to_string());
    }
    if let Some(p) = prompt {
        let _ = io::stderr().write_all(p.as_bytes());
        let _ = io::stderr().flush();
    }
    let stdin = io::stdin();
    let mut line = String::new();
    let n = stdin.lock().read_line(&mut line)?;
    if n == 0 {
        return Ok(1); // EOF
    }
    let line = line.strip_suffix('\n').unwrap_or(&line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    let line = if raw {
        line.to_string()
    } else {
        // Without -r, backslash escapes the next character.
        let mut out = String::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    // Split on IFS; the last variable gets the remainder.
    let ifs = shell.ifs();
    let mut fields: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in line.chars() {
        if ifs.contains(ch) {
            if !cur.is_empty() {
                fields.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        fields.push(cur);
    }
    for (idx, name) in names.iter().enumerate() {
        let value = if idx + 1 == names.len() {
            fields[idx..].join(" ")
        } else {
            fields.get(idx).cloned().unwrap_or_default()
        };
        if let Err(e) = shell.set_var(name, &value, false) {
            eprint(&e);
            return Ok(1);
        }
    }
    Ok(0)
}

fn builtin_source(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let Some(file) = args.first() else {
        eprint("source: filename argument required");
        return Ok(2);
    };
    let content = match std::fs::read_to_string(file) {
        Ok(c) => c,
        Err(e) => {
            eprint(&format!("source: {file}: {e}"));
            return Ok(1);
        }
    };
    let saved_positional = std::mem::replace(&mut shell.positional, args[1..].to_vec());
    let saved_argv0 = std::mem::replace(&mut shell.argv0, file.clone());
    shell.source_depth += 1;
    let result = shell.run_text(&content);
    shell.source_depth -= 1;
    let mut status = result?;
    // `return` in a sourced script ends the script with its status.
    if let Flow::Return(n) = shell.flow {
        status = n;
        shell.flow = Flow::Normal;
    }
    shell.positional = saved_positional;
    shell.argv0 = saved_argv0;
    Ok(status)
}

fn builtin_exec(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    if args.is_empty() {
        // Bare `exec` with only redirects: redirects were applied
        // permanently by the caller. Nothing else to do.
        return Ok(0);
    }
    let name = &args[0];
    match shell.resolve_command(name) {
        Some(path) => {
            // Replace the shell. This never returns on success.
            let env = shell.child_env();
            match sys::do_execve(&path, args, &env) {
                Ok(()) => unreachable!(),
                Err(e) => {
                    eprint(&format!("exec: {name}: {e}"));
                    Ok(127)
                }
            }
        }
        None => {
            eprint(&format!("exec: {name}: command not found"));
            Ok(127)
        }
    }
}

fn builtin_jobs(shell: &mut Shell) -> io::Result<i32> {
    for note in shell.reap_jobs() {
        println!("{note}");
    }
    let total = shell.jobs.len();
    for (idx, job) in shell.jobs.iter().enumerate() {
        let marker = if idx + 1 == total {
            "+"
        } else if idx + 2 == total {
            "-"
        } else {
            " "
        };
        let state = match job.state {
            JobState::Running => "Running".to_string(),
            JobState::Stopped => "Stopped".to_string(),
            JobState::Done(s) => format!("Done({s})"),
        };
        println!("[{}]{}  {:<8} {}", job.id, marker, state, job.cmd);
    }
    Ok(0)
}

fn builtin_fg(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let id = match args.first() {
        Some(spec) => match shell.find_job(spec) {
            Some(id) => id,
            None => {
                eprint(&format!("fg: {spec}: no such job"));
                return Ok(1);
            }
        },
        None => match shell.current_job_id() {
            Some(id) => id,
            None => {
                eprint("fg: no current job");
                return Ok(1);
            }
        },
    };
    let (pgid, pids, cmd) = match shell.job_by_id(id) {
        Some(job) => (job.pgid, job.pids.clone(), job.cmd.clone()),
        None => {
            eprint("fg: no such job");
            return Ok(1);
        }
    };
    if matches!(shell.job_by_id(id).unwrap().state, JobState::Done(_)) {
        eprint(&format!("fg: %{id}: no such job"));
        return Ok(1);
    }
    // Bring the job to the foreground and continue it.
    let _ = sys::do_kill(-pgid, sys::SIGCONT);
    if shell.interactive {
        let _ = sys::do_tcsetpgrp(0, pgid);
    }
    if let Some(job) = shell.job_by_id_mut(id) {
        job.state = JobState::Running;
    }
    let mut status = 0;
    let mut stopped = false;
    for pid in &pids {
        match sys::wait_for_trace(*pid) {
            Ok(Some(w)) => {
                status = sys::wait_status(w);
                if matches!(w, sys::WaitResult::Stopped(_)) {
                    stopped = true;
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprint(&format!("fg: wait: {e}"));
            }
        }
    }
    if shell.interactive {
        let _ = sys::do_tcsetpgrp(0, shell.saved_pgrp);
    }
    if stopped {
        if let Some(job) = shell.job_by_id_mut(id) {
            job.state = JobState::Stopped;
        }
        println!("[{id}]+  Stopped                 {cmd}");
        return Ok(status);
    }
    shell.jobs.retain(|j| j.id != id);
    Ok(status)
}

fn builtin_bg(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let id = match args.first() {
        Some(spec) => match shell.find_job(spec) {
            Some(id) => id,
            None => {
                eprint(&format!("bg: {spec}: no such job"));
                return Ok(1);
            }
        },
        None => match shell.current_job_id() {
            Some(id) => id,
            None => {
                eprint("bg: no current job");
                return Ok(1);
            }
        },
    };
    let (pgid, cmd) = match shell.job_by_id(id) {
        Some(job) => (job.pgid, job.cmd.clone()),
        None => {
            eprint("bg: no such job");
            return Ok(1);
        }
    };
    let _ = sys::do_kill(-pgid, sys::SIGCONT);
    if let Some(job) = shell.job_by_id_mut(id) {
        job.state = JobState::Running;
        job.background = true;
    }
    println!("[{id}]+ {cmd} &");
    Ok(0)
}

fn builtin_wait(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let mut pids: Vec<i32> = Vec::new();
    if args.is_empty() {
        for job in &shell.jobs {
            pids.extend(job.pids.iter().copied());
        }
    } else {
        for arg in args {
            if let Some(spec) = arg.strip_prefix('%') {
                let spec = format!("%{spec}");
                match shell.find_job(&spec) {
                    Some(id) => {
                        if let Some(job) = shell.job_by_id(id) {
                            pids.extend(job.pids.iter().copied());
                        }
                    }
                    None => {
                        eprint(&format!("wait: {arg}: no such job"));
                        return Ok(1);
                    }
                }
            } else if let Ok(pid) = arg.parse::<i32>() {
                pids.push(pid);
            } else {
                eprint(&format!("wait: {arg}: not a pid or job spec"));
                return Ok(1);
            }
        }
    }
    let mut status = 0;
    for pid in pids {
        match sys::wait_for(pid) {
            Ok(Some(w)) => status = sys::wait_status(w),
            Ok(None) => {}
            Err(e) => {
                eprint(&format!("wait: {e}"));
            }
        }
    }
    Ok(status)
}

fn builtin_kill(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    if args.is_empty() {
        eprint("kill: usage: kill [-s SIGNAL | -SIGNAL] PID|%JOB...");
        return Ok(2);
    }
    if args[0] == "-l" {
        let mut names: Vec<&str> = crate::jobs::SIGNAL_NAMES.iter().map(|(n, _)| *n).collect();
        names.sort();
        for (i, n) in names.iter().enumerate() {
            if i % 8 == 0 && i > 0 {
                println!();
            }
            print!("{n} ");
        }
        println!();
        return Ok(0);
    }
    let mut sig = sys::SIGTERM;
    let mut i = 0;
    if args[0] == "-s" {
        let name = args.get(1).cloned().unwrap_or_default();
        match crate::jobs::signal_number(&name) {
            Some(n) => sig = n,
            None => {
                eprint(&format!("kill: {name}: invalid signal specification"));
                return Ok(1);
            }
        }
        i = 2;
    } else if args[0].starts_with('-') && args[0].len() > 1 {
        let name = &args[0][1..];
        match crate::jobs::signal_number(name) {
            Some(n) => sig = n,
            None => {
                eprint(&format!("kill: {name}: invalid signal specification"));
                return Ok(1);
            }
        }
        i = 1;
    }
    let mut status = 0;
    while i < args.len() {
        let arg = &args[i];
        if let Some(spec) = arg.strip_prefix('%') {
            let spec = format!("%{spec}");
            match shell.find_job(&spec) {
                Some(id) => {
                    let pgid = shell.job_by_id(id).unwrap().pgid;
                    if let Err(e) = sys::do_kill(-pgid, sig) {
                        eprint(&format!("kill: %{id}: {e}"));
                        status = 1;
                    }
                }
                None => {
                    eprint(&format!("kill: {arg}: no such job"));
                    status = 1;
                }
            }
        } else {
            match arg.parse::<i32>() {
                Ok(pid) => {
                    if let Err(e) = sys::do_kill(pid, sig) {
                        eprint(&format!("kill: {pid}: {e}"));
                        status = 1;
                    }
                }
                Err(_) => {
                    eprint(&format!(
                        "kill: {arg}: arguments must be process or job IDs"
                    ));
                    status = 1;
                }
            }
        }
        i += 1;
    }
    Ok(status)
}

fn builtin_break_continue(shell: &mut Shell, name: &str, args: &[String]) -> io::Result<i32> {
    let n: usize = match args.first() {
        None => 1,
        Some(a) => match a.parse() {
            Ok(v) if v >= 1 => v,
            _ => {
                eprint(&format!("{name}: {a}: numeric argument required"));
                return Ok(1);
            }
        },
    };
    if shell.loop_depth == 0 {
        eprint(&format!(
            "{name}: only meaningful in a `for', `while', or `until' loop"
        ));
        return Ok(1);
    }
    shell.flow = if name == "break" {
        Flow::Break(n)
    } else {
        Flow::Continue(n)
    };
    Ok(0)
}

fn builtin_return(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let status = match args.first() {
        None => shell.last_status,
        Some(a) => match a.trim().parse::<i32>() {
            Ok(n) => n & 0xff,
            Err(_) => {
                eprint(&format!("return: {a}: numeric argument required"));
                return Ok(1);
            }
        },
    };
    if shell.fn_depth == 0 && shell.source_depth == 0 {
        eprint("return: can only `return' from a function or sourced script");
        return Ok(1);
    }
    shell.flow = Flow::Return(status);
    Ok(status)
}

/// Default PATH used by `command -p`: the POSIX default path, i.e.
/// glibc's `confstr(_CS_PATH)` (`/bin:/usr/bin`, as `getconf PATH`
/// reports) — the same path bash's `command -p` searches. It is
/// deliberately NOT the login default PATH: `/usr/local/bin` and
/// `/usr/sbin` commands are not found by `command -p` (verified
/// against host bash: `aa-status`/`adduser` → not found).
const DEFAULT_PATH: &str = "/bin:/usr/bin";

fn builtin_command(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let mut verbose = false; // -v
    let mut very_verbose = false; // -V
    let mut default_path = false; // -p
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-v" => {
                verbose = true;
                i += 1;
            }
            "-V" => {
                very_verbose = true;
                i += 1;
            }
            "-p" => {
                default_path = true;
                i += 1;
            }
            "--" => {
                i += 1;
                break;
            }
            a if a.starts_with('-') && a.len() > 1 => {
                eprint(&format!("command: {a}: invalid option"));
                return Ok(2);
            }
            _ => break,
        }
    }
    let Some(name) = args.get(i) else {
        eprint("command: usage: command [-pVv] NAME [ARG...]");
        return Ok(2);
    };
    let name = name.clone();
    let rest = &args[i + 1..];
    let path_override = if default_path {
        Some(DEFAULT_PATH)
    } else {
        None
    };
    if verbose || very_verbose {
        if shell.functions.contains_key(&name) {
            if very_verbose {
                println!("{name} is a function");
            } else {
                println!("{name}");
            }
            return Ok(0);
        }
        if is_builtin(&name) {
            if very_verbose {
                println!("{name} is a shell builtin");
            } else {
                println!("{name}");
            }
            return Ok(0);
        }
        return match shell.resolve_command_in(&name, path_override) {
            Some(p) => {
                if very_verbose {
                    println!("{name} is {p}");
                } else {
                    println!("{p}");
                }
                Ok(0)
            }
            None => {
                eprint(&format!("command: {name}: not found"));
                Ok(1)
            }
        };
    }
    // Run the command, bypassing shell functions (builtins still run).
    if is_builtin(&name) {
        return run_builtin(shell, &name, rest);
    }
    match shell.resolve_command_in(&name, path_override) {
        Some(path) => {
            let mut full_args = vec![name.clone()];
            full_args.extend(rest.iter().cloned());
            shell.run_external(&path, &full_args, Some(&path))
        }
        None => {
            eprint(&format!("command: {name}: not found"));
            Ok(127)
        }
    }
}

fn builtin_hash(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    let mut i = 0;
    let mut status = 0;
    if args.is_empty() {
        let mut names: Vec<&String> = shell.hash.keys().collect();
        names.sort();
        println!("hits\tcommand");
        for n in names {
            let e = &shell.hash[n];
            println!("{:>4}\t{}", e.hits, e.path);
        }
        return Ok(0);
    }
    while i < args.len() {
        match args[i].as_str() {
            "-r" => {
                shell.hash.clear();
                i += 1;
            }
            "-l" => {
                let mut names: Vec<&String> = shell.hash.keys().collect();
                names.sort();
                for n in names {
                    let e = &shell.hash[n];
                    println!("builtin hash -p {} {}", e.path, n);
                }
                i += 1;
            }
            "-d" => {
                i += 1;
                match args.get(i) {
                    Some(n) => {
                        shell.hash.remove(n);
                    }
                    None => {
                        eprint("hash: -d: option requires an argument");
                        return Ok(2);
                    }
                }
                i += 1;
            }
            "-p" => {
                i += 1;
                let path = match args.get(i) {
                    Some(p) => p.clone(),
                    None => {
                        eprint("hash: -p: option requires an argument");
                        return Ok(2);
                    }
                };
                i += 1;
                let name = match args.get(i) {
                    Some(n) => n.clone(),
                    None => {
                        eprint("hash: -p: option requires a command name");
                        return Ok(2);
                    }
                };
                shell.hash.insert(name, HashEntry { path, hits: 0 });
                i += 1;
            }
            "-t" => {
                i += 1;
                match args.get(i) {
                    Some(n) => match shell.hash.get(n) {
                        Some(e) => println!("{}", e.path),
                        None => match shell.resolve_command(n) {
                            Some(p) => println!("{p}"),
                            None => {
                                eprint(&format!("hash: {n}: not found"));
                                status = 1;
                            }
                        },
                    },
                    None => {
                        eprint("hash: -t: option requires an argument");
                        return Ok(2);
                    }
                }
                i += 1;
            }
            a if a.starts_with('-') && a.len() > 1 => {
                eprint(&format!("hash: {a}: invalid option"));
                return Ok(2);
            }
            name => {
                if shell.hash_command(name).is_none() {
                    eprint(&format!("hash: {name}: not found"));
                    status = 1;
                }
                i += 1;
            }
        }
    }
    Ok(status)
}

fn builtin_getopts(shell: &mut Shell, args: &[String]) -> io::Result<i32> {
    if args.len() < 2 {
        eprint("getopts: usage: getopts OPTSTRING NAME [ARG...]");
        return Ok(2);
    }
    let optstring_raw = args[0].clone();
    let name = args[1].clone();
    let words: Vec<String> = if args.len() > 2 {
        args[2..].to_vec()
    } else {
        shell.positional.clone()
    };
    let silent = optstring_raw.starts_with(':');
    let optstring: Vec<char> = optstring_raw
        .strip_prefix(':')
        .unwrap_or(&optstring_raw)
        .chars()
        .collect();

    let set_optind = |shell: &mut Shell, v: usize| {
        let _ = shell.set_var("OPTIND", &v.to_string(), false);
    };
    let finish_no_more = |shell: &mut Shell, optind: usize| {
        let _ = shell.set_var(&name, "?", false);
        let _ = shell.unset_var("OPTARG");
        set_optind(shell, optind);
        shell.getopts_pos = 0;
    };

    let mut optind: usize = shell
        .get_var("OPTIND")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    if optind == 0 {
        optind = 1;
    }
    // An OPTIND change since the last call resets the cluster position.
    if shell.getopts_optind != optind {
        shell.getopts_pos = 0;
        shell.getopts_optind = optind;
    }

    loop {
        if optind > words.len() {
            finish_no_more(shell, optind);
            return Ok(1);
        }
        let word = words[optind - 1].clone();
        if word == "--" {
            optind += 1;
            finish_no_more(shell, optind);
            return Ok(1);
        }
        if !word.starts_with('-') || word == "-" {
            finish_no_more(shell, optind);
            return Ok(1);
        }
        let chars: Vec<char> = word.chars().collect();
        let mut pos = shell.getopts_pos;
        if pos == 0 {
            pos = 1;
        }
        if pos >= chars.len() {
            // Cluster exhausted: move to the next word.
            shell.getopts_pos = 0;
            optind += 1;
            shell.getopts_optind = optind;
            continue;
        }
        let opt = chars[pos];
        // Is `opt` in the optstring, and does it take an argument?
        let opt_idx = optstring.iter().position(|c| *c == opt);
        let takes_arg = match opt_idx {
            Some(p) => optstring.get(p + 1) == Some(&':'),
            None => false,
        };
        if opt_idx.is_none() {
            let _ = shell.set_var(&name, "?", false);
            let _ = shell.set_var("OPTARG", &opt.to_string(), false);
            if !silent {
                eprint(&format!("illegal option -- {opt}"));
            }
            if pos + 1 >= chars.len() {
                shell.getopts_pos = 0;
                optind += 1;
                shell.getopts_optind = optind;
            } else {
                shell.getopts_pos = pos + 1;
            }
            set_optind(shell, optind);
            return Ok(0);
        }
        if takes_arg {
            let arg = if pos + 1 < chars.len() {
                chars[pos + 1..].iter().collect::<String>()
            } else if optind < words.len() {
                optind += 1;
                words[optind - 1].clone()
            } else {
                // Missing argument: report, then move past the option
                // so the next call finishes (as bash does).
                let _ = shell.set_var(&name, if silent { ":" } else { "?" }, false);
                let _ = shell.set_var("OPTARG", &opt.to_string(), false);
                if !silent {
                    eprint(&format!("option requires an argument -- {opt}"));
                }
                shell.getopts_pos = 0;
                optind += 1;
                shell.getopts_optind = optind;
                set_optind(shell, optind);
                return Ok(0);
            };
            let _ = shell.set_var(&name, &opt.to_string(), false);
            let _ = shell.set_var("OPTARG", &arg, false);
            shell.getopts_pos = 0;
            optind += 1;
            shell.getopts_optind = optind;
            set_optind(shell, optind);
            return Ok(0);
        }
        let _ = shell.set_var(&name, &opt.to_string(), false);
        let _ = shell.unset_var("OPTARG");
        if pos + 1 >= chars.len() {
            shell.getopts_pos = 0;
            optind += 1;
            shell.getopts_optind = optind;
        } else {
            shell.getopts_pos = pos + 1;
        }
        set_optind(shell, optind);
        return Ok(0);
    }
}
