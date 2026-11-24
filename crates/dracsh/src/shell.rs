//! dracsh shell state: variables, positional parameters, jobs, prompts.
//!
//! The shell holds its own environment (imported from the process
//! environment at startup) so `export`/`unset`/`FOO=bar cmd` semantics
//! are exact, and children are exec'd with exactly the exported set.

use crate::jobs::Job;
use crate::parser::{Command, Redirect};
use crate::sys;
use crate::trap::TrapAction;
use std::collections::{HashMap, HashSet};

/// Control-flow signal raised by `break` / `continue` / `return`.
/// Stored on the shell (not in `Result`) so it propagates through
/// `run_list` / `run_and_or` without changing every signature.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Flow {
    Normal,
    /// `break [n]` — leave `n` enclosing loops.
    Break(usize),
    /// `continue [n]` — restart the `n`th enclosing loop.
    Continue(usize),
    /// `return [n]` — leave the current function (or sourced script).
    Return(i32),
}

/// A shell function definition: the compound command that is its
/// body, plus any redirects written on the definition itself (applied
/// at call time, as in bash).
#[derive(Debug, Clone)]
pub struct FunctionDef {
    pub body: Box<Command>,
    pub redirects: Vec<Redirect>,
}

/// One entry of the `hash` table: the resolved path and how many
/// times it was used from the cache.
#[derive(Debug, Clone)]
pub struct HashEntry {
    pub path: String,
    pub hits: usize,
}

pub struct Shell {
    /// All variables (exported and private).
    pub vars: HashMap<String, String>,
    /// Variables passed to children.
    pub exported: HashSet<String>,
    /// Variables that cannot be assigned or unset.
    pub readonly: HashSet<String>,
    /// Positional parameters `$1`.. (`$0` is `argv0`).
    pub positional: Vec<String>,
    /// `$0`.
    pub argv0: String,
    /// `$?`.
    pub last_status: i32,
    /// `$!` — pid of the last background job.
    pub last_bg_pid: i32,
    /// `$$`.
    pub shell_pid: i32,
    /// Interactive (tty stdin, no `-c`/script)?
    pub interactive: bool,
    /// Login shell (argv[0] starts with `-` or `--login`)?
    pub login: bool,
    /// Set by the `exit` builtin: exit the shell with this status.
    pub exit_requested: Option<i32>,
    /// Job table (background + stopped jobs).
    pub jobs: Vec<Job>,
    pub next_job_id: usize,
    /// Saved foreground process group, restored after `fg`.
    pub saved_pgrp: i32,
    /// Control-flow signal set by `break` / `continue` / `return`.
    pub flow: Flow,
    /// Shell function definitions, by name.
    pub functions: HashMap<String, FunctionDef>,
    /// Depth of nested function calls (0 = not in a function).
    pub fn_depth: usize,
    /// Depth of nested `source` / `.` calls.
    pub source_depth: usize,
    /// Depth of nested loops (0 = not in a loop); `break` / `continue`
    /// outside a loop are errors.
    pub loop_depth: usize,
    /// `set -e` — exit on a failing untested command.
    pub opt_errexit: bool,
    /// `set -u` — unset variables are errors on expansion.
    pub opt_nounset: bool,
    /// `set -x` — trace commands before running them.
    pub opt_xtrace: bool,
    /// Set when the most recently run pipeline was negated (`!`):
    /// `set -e` does not fire on its status (POSIX: the exit status
    /// of a negated command is not an error). Consumed by `run_list`.
    pub last_negated: bool,
    /// Invoked with `-c` (reported as `c` in `$-`).
    pub opt_command: bool,
    /// >0 while executing a condition (`if`/`while`/`until` test, a
    /// non-final `&&`/`||` member): `set -e` is suppressed there.
    pub test_depth: u32,
    /// `hash` table: external command name → resolved path + hits.
    pub hash: HashMap<String, HashEntry>,
    /// `getopts` state: index into the current option cluster.
    pub getopts_pos: usize,
    /// `getopts` state: the OPTIND value the cluster position above
    /// belongs to (an OPTIND change resets the position).
    pub getopts_optind: usize,
    /// Exit status of the last command substitution performed while
    /// expanding the current command (`None` when none ran). An
    /// assignment-only command takes this as its status (POSIX).
    pub last_subst_status: Option<i32>,
    /// Aliases (`alias` builtin): name → value text, expanded at
    /// parse time at command position.
    pub aliases: HashMap<String, String>,
    /// Traps (`trap` builtin): signal number → action. Key `0` is
    /// the EXIT trap (runs when the shell exits); key `-1`
    /// (`trap::ERR_TRAP_KEY`) is the ERR trap (runs when a command
    /// fails outside a test context). Signals 1–64 are real signals.
    pub traps: HashMap<i32, TrapAction>,
    /// Set once the EXIT trap has run, so it runs exactly once.
    pub exit_trap_run: bool,
    /// Interactive command history (recorded by the REPL only).
    pub history: Vec<String>,
    /// Entries of `history` already written to the history file
    /// (`history -a` appends only the entries past this count).
    pub history_saved: usize,
    /// History file path (`$HISTFILE`, resolved at REPL start).
    pub history_file: Option<String>,
}

impl Shell {
    pub fn new() -> Shell {
        let mut vars = HashMap::new();
        let mut exported = HashSet::new();
        for (k, v) in std::env::vars() {
            vars.insert(k.clone(), v);
            exported.insert(k);
        }
        let shell_pid = sys::do_getpid();
        let home = vars
            .get("HOME")
            .cloned()
            .unwrap_or_else(|| home_for_uid(sys::do_getuid()).unwrap_or_else(|| "/".to_string()));
        vars.entry("HOME".to_string())
            .or_insert_with(|| home.clone());
        let user = vars.get("USER").cloned().unwrap_or_else(|| {
            user_for_uid(sys::do_getuid()).unwrap_or_else(|| "root".to_string())
        });
        vars.entry("USER".to_string())
            .or_insert_with(|| user.clone());
        if !vars.contains_key("PWD") {
            if let Ok(cwd) = sys::do_getcwd() {
                vars.insert("PWD".to_string(), cwd);
            }
        }
        if !vars.contains_key("IFS") {
            vars.insert("IFS".to_string(), " \t\n".to_string());
        }
        let ps1 = if sys::do_geteuid() == 0 {
            "dracos# ".to_string()
        } else {
            "dracos$ ".to_string()
        };
        vars.entry("PS1".to_string()).or_insert(ps1);
        vars.entry("PS2".to_string()).or_insert("> ".to_string());
        Shell {
            vars,
            exported,
            readonly: HashSet::new(),
            positional: Vec::new(),
            argv0: "dracsh".to_string(),
            last_status: 0,
            last_bg_pid: 0,
            shell_pid,
            interactive: false,
            login: false,
            exit_requested: None,
            jobs: Vec::new(),
            next_job_id: 1,
            saved_pgrp: 0,
            flow: Flow::Normal,
            functions: HashMap::new(),
            fn_depth: 0,
            source_depth: 0,
            loop_depth: 0,
            opt_errexit: false,
            opt_nounset: false,
            opt_xtrace: false,
            last_negated: false,
            opt_command: false,
            test_depth: 0,
            hash: HashMap::new(),
            getopts_pos: 0,
            getopts_optind: 0,
            last_subst_status: None,
            aliases: HashMap::new(),
            traps: HashMap::new(),
            exit_trap_run: false,
            history: Vec::new(),
            history_saved: 0,
            history_file: None,
        }
    }

    pub fn get_var(&self, name: &str) -> Option<&String> {
        self.vars.get(name)
    }

    /// Assign a variable. `export` marks it for the child environment.
    /// Fails when the variable is readonly.
    pub fn set_var(&mut self, name: &str, value: &str, export: bool) -> Result<(), String> {
        if self.readonly.contains(name) {
            return Err(format!("{name}: readonly variable"));
        }
        self.vars.insert(name.to_string(), value.to_string());
        if export {
            self.exported.insert(name.to_string());
        }
        Ok(())
    }

    pub fn unset_var(&mut self, name: &str) -> Result<(), String> {
        if self.readonly.contains(name) {
            return Err(format!("{name}: cannot unset readonly variable"));
        }
        self.vars.remove(name);
        self.exported.remove(name);
        Ok(())
    }

    pub fn is_exported(&self, name: &str) -> bool {
        self.exported.contains(name)
    }

    /// The environment handed to children: exported variables only,
    /// in deterministic (sorted) order.
    pub fn child_env(&self) -> Vec<String> {
        let mut names: Vec<&String> = self.exported.iter().collect();
        names.sort();
        names
            .iter()
            .filter_map(|n| self.vars.get(*n).map(|v| format!("{n}={v}")))
            .collect()
    }

    /// IFS as a string (default `" \t\n"`).
    pub fn ifs(&self) -> String {
        self.vars
            .get("IFS")
            .cloned()
            .unwrap_or_else(|| " \t\n".to_string())
    }

    /// The `$-` special parameter, in bash's order: `e` (errexit),
    /// `h` (hashall — the hash table is consulted on lookup), `u`
    /// (nounset), `x` (xtrace), `B` (brace expansion is always on),
    /// `c` (invoked with `-c`). Interactive flags (`i`, `m`, `s`,
    /// `H`) are not tracked yet.
    pub fn option_letters(&self) -> String {
        let mut out = String::new();
        if self.opt_errexit {
            out.push('e');
        }
        out.push('h');
        if self.opt_nounset {
            out.push('u');
        }
        if self.opt_xtrace {
            out.push('x');
        }
        out.push('B');
        if self.opt_command {
            out.push('c');
        }
        out
    }

    /// Expand PS1/PS2 prompt escapes: `\u` user, `\h` hostname, `\w`
    /// working directory (`$HOME` shown as `~`), `\$` (`#` for root,
    /// `$` otherwise), `\n`, `\\`.
    pub fn expand_prompt(&self, template: &str) -> String {
        let mut out = String::new();
        let mut chars = template.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('u') => out.push_str(self.get_var("USER").map(|s| s.as_str()).unwrap_or("")),
                Some('h') => out.push_str(&hostname()),
                Some('w') => {
                    let cwd = self
                        .get_var("PWD")
                        .cloned()
                        .unwrap_or_else(|| sys::do_getcwd().unwrap_or_default());
                    let home = self.get_var("HOME").cloned().unwrap_or_default();
                    if !home.is_empty() && cwd == home {
                        out.push('~');
                    } else if !home.is_empty() && cwd.starts_with(&format!("{home}/")) {
                        out.push('~');
                        out.push_str(&cwd[home.len()..]);
                    } else {
                        out.push_str(&cwd);
                    }
                }
                Some('$') => {
                    if sys::do_geteuid() == 0 {
                        out.push('#');
                    } else {
                        out.push('$');
                    }
                }
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
        out
    }
}

/// Hostname from `/proc/sys/kernel/hostname` (empty when unreadable).
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Look up a user's home directory in `/etc/passwd`. Returns `None`
/// when the user is unknown or the file is unreadable.
pub fn home_for_user(name: &str) -> Option<String> {
    let data = std::fs::read_to_string("/etc/passwd").ok()?;
    for line in data.lines() {
        let mut fields = line.split(':');
        if fields.next() == Some(name) {
            let _ = fields.next(); // password
            let _ = fields.next(); // uid
            let _ = fields.next(); // gid
            let _ = fields.next(); // gecos
            return fields.next().map(|s| s.to_string());
        }
    }
    None
}

/// Home directory for a uid, via `/etc/passwd`.
pub fn home_for_uid(uid: u32) -> Option<String> {
    let data = std::fs::read_to_string("/etc/passwd").ok()?;
    for line in data.lines() {
        let mut fields = line.split(':');
        let _ = fields.next();
        let _ = fields.next();
        if fields.next().and_then(|s| s.parse::<u32>().ok()) == Some(uid) {
            let _ = fields.next();
            let _ = fields.next();
            return fields.next().map(|s| s.to_string());
        }
    }
    None
}

/// Username for a uid, via `/etc/passwd`.
pub fn user_for_uid(uid: u32) -> Option<String> {
    let data = std::fs::read_to_string("/etc/passwd").ok()?;
    for line in data.lines() {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _ = fields.next();
        if fields.next().and_then(|s| s.parse::<u32>().ok()) == Some(uid) {
            return Some(name.to_string());
        }
    }
    None
}
