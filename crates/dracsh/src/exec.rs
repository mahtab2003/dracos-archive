//! dracsh executor: lists, pipelines, redirections, jobs, spawning.
//!
//! Expansion happens in the parent before forking (so command
//! substitution runs once, in the shell's context); the child only
//! applies already-resolved redirects and execs. Builtins run in the
//! shell process for lone commands and in a forked child inside
//! pipelines.

use crate::builtins::{is_builtin, run_builtin};
use crate::jobs::JobState;
use crate::lexer::Word;
use crate::parser::{
    Command, CommandKind, List, LogicOp, Pipeline, RedirKind, Redirect, Terminator,
};
use crate::shell::Shell;
use crate::sys;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::io::FromRawFd;

#[derive(Debug, Clone)]
enum RedirAction {
    ReadFile(String),
    WriteFile(String, bool), // path, append
    Dup(i32),
    Close,
    /// Heredoc/herestring body text (already expanded). Applied by
    /// writing it to an anonymous temp file and dup'ing that to the
    /// fd — a pipe would deadlock for a lone builtin, whose writer
    /// and reader are the same process.
    Heredoc(String),
}

#[derive(Debug, Clone)]
struct ResolvedRedirect {
    fd: i32,
    action: RedirAction,
}

/// Guards fds saved before in-process redirections; dropping it
/// restores them. `disarm()` keeps the redirections (for `exec`).
struct RestoreGuard {
    saved: Vec<(i32, Option<i32>)>,
    armed: bool,
}

impl RestoreGuard {
    fn restore(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        for (fd, saved) in self.saved.drain(..).rev() {
            match saved {
                Some(s) => {
                    let _ = sys::do_dup2(s, fd);
                    sys::do_close(s);
                }
                None => sys::do_close(fd),
            }
        }
    }

    fn disarm(&mut self) {
        for (_, saved) in self.saved.drain(..) {
            if let Some(s) = saved {
                sys::do_close(s);
            }
        }
        self.armed = false;
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn resolve_redirects(
    shell: &mut Shell,
    redirects: &[Redirect],
) -> io::Result<Vec<ResolvedRedirect>> {
    let mut out = Vec::new();
    for r in redirects {
        // A brace-expanded target is an ambiguous redirect in bash.
        if crate::brace::brace_expand(&r.target).len() > 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{}: ambiguous redirect", r.target.display()),
            ));
        }
        let target = shell.expand_single(&r.target)?;
        let action = match &r.kind {
            RedirKind::Input => RedirAction::ReadFile(target),
            RedirKind::Output => RedirAction::WriteFile(target, false),
            RedirKind::Append => RedirAction::WriteFile(target, true),
            RedirKind::Heredoc { body, quoted } => {
                let text = if *quoted {
                    body.clone()
                } else {
                    shell.expand_heredoc(body)?
                };
                RedirAction::Heredoc(text)
            }
            RedirKind::Herestring => {
                // The word is expanded (no splitting/globbing) and a
                // newline is appended, as in bash.
                let mut text = target;
                text.push('\n');
                RedirAction::Heredoc(text)
            }
            RedirKind::DupIn | RedirKind::DupOut => {
                if target == "-" {
                    RedirAction::Close
                } else if !target.is_empty() && target.chars().all(|c| c.is_ascii_digit()) {
                    RedirAction::Dup(target.parse().unwrap_or(0))
                } else {
                    match r.kind {
                        RedirKind::DupOut => RedirAction::WriteFile(target, false),
                        _ => RedirAction::ReadFile(target),
                    }
                }
            }
        };
        out.push(ResolvedRedirect { fd: r.fd, action });
    }
    Ok(out)
}

/// Write a heredoc body to an anonymous temp file and return an fd
/// positioned at its start. The file is unlinked immediately, so
/// nothing is left in /tmp; the fd keeps it alive. A counter plus
/// the pid makes the name unique within and across shells.
fn heredoc_fd(body: &str) -> io::Result<i32> {
    use std::io::Seek;
    use std::os::unix::io::IntoRawFd;
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = format!("/tmp/dracsh-heredoc-{}-{n}", sys::do_getpid());
    // Read+write: the fd is dup'd to an input fd (usually 0) and
    // must be readable. (`File::create` is write-only, which made
    // the dup'd stdin fail reads with EBADF.)
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    let _ = std::fs::remove_file(&path);
    f.write_all(body.as_bytes())?;
    f.seek(std::io::SeekFrom::Start(0))?;
    Ok(f.into_raw_fd())
}

/// Apply resolved redirects in the current process (child side).
fn apply_in_child(resolved: &[ResolvedRedirect]) -> io::Result<()> {
    for r in resolved {
        match &r.action {
            RedirAction::ReadFile(path) => {
                let fd = sys::do_open(path, sys::O_RDONLY, 0o644)?;
                if fd != r.fd {
                    sys::do_dup2(fd, r.fd)?;
                    sys::do_close(fd);
                }
            }
            RedirAction::WriteFile(path, append) => {
                let flags = sys::O_WRONLY
                    | sys::O_CREAT
                    | if *append { sys::O_APPEND } else { sys::O_TRUNC };
                let fd = sys::do_open(path, flags, 0o644)?;
                if fd != r.fd {
                    sys::do_dup2(fd, r.fd)?;
                    sys::do_close(fd);
                }
            }
            RedirAction::Dup(target) => {
                sys::do_dup2(*target, r.fd)?;
            }
            RedirAction::Close => {
                sys::do_close(r.fd);
            }
            RedirAction::Heredoc(body) => {
                let fd = heredoc_fd(body)?;
                if fd != r.fd {
                    sys::do_dup2(fd, r.fd)?;
                    sys::do_close(fd);
                }
            }
        }
    }
    Ok(())
}

/// Apply redirects in the shell process, saving the old fds.
fn apply_in_process(resolved: &[ResolvedRedirect]) -> io::Result<RestoreGuard> {
    let mut saved = Vec::new();
    for r in resolved {
        // Save the current fd (None when it is not open).
        let old = sys::do_dup(r.fd).ok();
        saved.push((r.fd, old));
        match &r.action {
            RedirAction::ReadFile(path) => {
                let fd = sys::do_open(path, sys::O_RDONLY, 0o644)?;
                if fd != r.fd {
                    sys::do_dup2(fd, r.fd)?;
                    sys::do_close(fd);
                }
            }
            RedirAction::WriteFile(path, append) => {
                let flags = sys::O_WRONLY
                    | sys::O_CREAT
                    | if *append { sys::O_APPEND } else { sys::O_TRUNC };
                let fd = sys::do_open(path, flags, 0o644)?;
                if fd != r.fd {
                    sys::do_dup2(fd, r.fd)?;
                    sys::do_close(fd);
                }
            }
            RedirAction::Dup(target) => {
                sys::do_dup2(*target, r.fd)?;
            }
            RedirAction::Close => {
                sys::do_close(r.fd);
            }
            RedirAction::Heredoc(body) => {
                let fd = heredoc_fd(body)?;
                if fd != r.fd {
                    sys::do_dup2(fd, r.fd)?;
                    sys::do_close(fd);
                }
            }
        }
    }
    Ok(RestoreGuard { saved, armed: true })
}

fn flush_stdio() {
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
}

fn eprint(msg: &str) {
    let _ = io::stderr().write_all(format!("dracsh: {msg}\n").as_bytes());
}

/// Resolve a command's redirects: on failure print the error and
/// return `None` so the caller fails the command (status 1) instead
/// of aborting the script, as bash does. (`set -u` still exits the
/// shell — see `nounset_fail`, which sets `exit_requested`.)
fn cmd_redirects(shell: &mut Shell, redirects: &[Redirect]) -> Option<Vec<ResolvedRedirect>> {
    match resolve_redirects(shell, redirects) {
        Ok(r) => Some(r),
        Err(e) => {
            eprint(&format!("{e}"));
            None
        }
    }
}

/// A one-line description of a command for `jobs` output.
fn describe_command(cmd: &Command) -> String {
    match &cmd.kind {
        CommandKind::Simple { argv, .. } => {
            let words: Vec<String> = argv
                .iter()
                .map(|w| w.as_literal().unwrap_or("?").to_string())
                .collect();
            if words.is_empty() {
                "(redirect)".to_string()
            } else {
                words.join(" ")
            }
        }
        CommandKind::Subshell(_) => "(subshell)".to_string(),
        CommandKind::Group(_) => "{ group }".to_string(),
        CommandKind::If { .. } => "if ...".to_string(),
        CommandKind::For { var, .. } => format!("for {var} ..."),
        CommandKind::While { until, .. } => {
            if *until {
                "until ...".to_string()
            } else {
                "while ...".to_string()
            }
        }
        CommandKind::Case { .. } => "case ...".to_string(),
        CommandKind::Select { var, .. } => format!("select {var} ..."),
        CommandKind::Function { name, .. } => format!("{name}() ..."),
        CommandKind::Test2(_) => "[[ ... ]]".to_string(),
    }
}

fn describe_pipeline(p: &Pipeline) -> String {
    p.commands
        .iter()
        .map(describe_command)
        .collect::<Vec<_>>()
        .join(" | ")
}

impl Shell {
    /// Parse and run a text fragment (script file, `-c`, `eval`,
    /// `source`). Commands are parsed and run one complete command
    /// at a time (see `run_tokens`), so an alias or function defined
    /// by one command is visible when the next is parsed — as in
    /// bash. A syntax error stops the run with status 2 (bash) after
    /// any earlier commands have run.
    pub fn run_text(&mut self, text: &str) -> io::Result<i32> {
        let output = match crate::lexer::lex(text) {
            Ok(o) => o,
            Err(e) => {
                eprint(&e.to_string());
                return Ok(2);
            }
        };
        self.run_tokens(output.tokens, output.heredocs, &output.incomplete)
    }

    /// Run lexed tokens incrementally: parse one top-level item,
    /// run it, repeat. Shared by `run_text` and `run_capture`.
    fn run_tokens(
        &mut self,
        tokens: Vec<crate::lexer::Token>,
        heredocs: Vec<crate::lexer::HeredocBody>,
        incomplete: &[crate::lexer::IncompleteHeredoc],
    ) -> io::Result<i32> {
        // A heredoc left unterminated at EOF runs with the partial
        // body (bash prints this warning and does the same).
        for inc in incomplete {
            if !inc.delimiter.is_empty() {
                eprint(&format!(
                    "warning: here-document at line {} delimited by end-of-file (wanted `{}')",
                    inc.line, inc.delimiter
                ));
            }
        }
        let mut parser = crate::parser::Parser::new(tokens, heredocs, self.aliases.clone());
        let mut status = 0;
        'outer: loop {
            match parser.next_list() {
                Ok(None) => break,
                Ok(Some(items)) => {
                    for (ao, term) in items {
                        match term {
                            Terminator::Sequential => {
                                status = self.run_and_or(&ao)?;
                            }
                            Terminator::Background => {
                                status = self.run_background(&ao)?;
                            }
                        }
                        self.last_status = status;
                        if self.after_item(status) {
                            break 'outer;
                        }
                        if self.exit_requested.is_some() || self.flow != crate::shell::Flow::Normal
                        {
                            break 'outer;
                        }
                    }
                }
                Err(e) => {
                    eprint(&e);
                    return Ok(2);
                }
            }
            if self.exit_requested.is_some() || self.flow != crate::shell::Flow::Normal {
                break;
            }
            // An alias defined by the list just run must be visible
            // when the next list is parsed (bash defines it at
            // execution time; the parser holds a snapshot). It must
            // NOT be refreshed between items of one list: the whole
            // list was parsed before any of it ran.
            parser.set_aliases(self.aliases.clone());
        }
        Ok(status)
    }

    /// After one list item: the ERR trap, `set -e`, and pending
    /// signal traps. Returns `true` when the list must stop here
    /// (a later `set -e` exit or a flow signal). Shared by `run_list`
    /// and the incremental `run_tokens` loop.
    fn after_item(&mut self, status: i32) -> bool {
        let negated = std::mem::take(&mut self.last_negated);
        // The ERR trap fires on a failing untested command — the
        // same conditions as `set -e`.
        if status != 0
            && self.test_depth == 0
            && !negated
            && self.flow == crate::shell::Flow::Normal
        {
            if let Some(cmd) = self.err_trap_command() {
                let saved = self.last_status;
                let _ = self.run_text(&cmd);
                self.last_status = saved;
            }
        }
        // `set -e`: a failing untested command exits the shell.
        // Suppressed while a condition is being evaluated
        // (`test_depth > 0`), once a flow signal is pending, and
        // when the status came from a negated pipeline (`! cmd`).
        if self.opt_errexit
            && status != 0
            && self.test_depth == 0
            && !negated
            && self.flow == crate::shell::Flow::Normal
        {
            self.exit_requested = Some(status);
        }
        self.check_traps();
        self.exit_requested.is_some() || self.flow != crate::shell::Flow::Normal
    }

    /// Run `$(...)` / `` `...` `` and capture stdout with trailing
    /// newlines stripped.
    pub fn run_capture(&mut self, text: &str) -> io::Result<String> {
        let output = crate::lexer::lex(text)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        let (read_fd, write_fd) = sys::do_pipe()?;
        flush_stdio();
        let pid = sys::do_fork()?;
        if pid == 0 {
            sys::do_close(read_fd);
            let _ = sys::do_dup2(write_fd, 1);
            sys::do_close(write_fd);
            reset_child_signals();
            // An EXIT trap inherited from the parent must NOT fire in
            // this subshell (bash runs it once, at the parent's exit);
            // only a trap set inside the capture may fire here.
            self.clear_trap(0);
            // The capture subshell is not interactive: its pipelines
            // must not tcsetpgrp or steal the terminal.
            self.interactive = false;
            let status = self
                .run_tokens(output.tokens, output.heredocs, &output.incomplete)
                .unwrap_or(1);
            // A subshell runs its EXIT trap before exiting (bash).
            self.run_exit_trap();
            flush_stdio();
            sys::do_exit(status);
        }
        sys::do_close(write_fd);
        let mut out = Vec::new();
        {
            let mut f = unsafe { std::fs::File::from_raw_fd(read_fd) };
            let _ = f.read_to_end(&mut out);
        }
        let wait = sys::wait_for(pid).ok().flatten();
        let status = wait.map(sys::wait_status).unwrap_or(1);
        // Record the substitution's status: an assignment-only
        // command takes it as its own status (POSIX).
        self.last_subst_status = Some(status);
        // `set -e`: a failing command substitution exits the shell
        // (unless its status is being tested).
        if self.opt_errexit && status != 0 && self.test_depth == 0 {
            self.exit_requested = Some(status);
        }
        let mut text = String::from_utf8_lossy(&out).into_owned();
        while text.ends_with('\n') {
            text.pop();
        }
        Ok(text)
    }

    pub fn run_list(&mut self, list: &List) -> io::Result<i32> {
        let mut status = 0;
        for (ao, term) in &list.items {
            match term {
                Terminator::Sequential => {
                    status = self.run_and_or(ao)?;
                }
                Terminator::Background => {
                    status = self.run_background(ao)?;
                }
            }
            self.last_status = status;
            if self.after_item(status) {
                break;
            }
        }
        Ok(status)
    }

    /// Run a list as a condition (`if` / `while` / `until` test): the
    /// `set -e` exit is suppressed while it runs.
    fn run_list_tested(&mut self, list: &List) -> io::Result<i32> {
        self.test_depth += 1;
        let result = self.run_list(list);
        self.test_depth -= 1;
        result
    }

    fn run_and_or(&mut self, ao: &crate::parser::AndOr) -> io::Result<i32> {
        if ao.rest.is_empty() {
            return self.run_pipeline(&ao.first);
        }
        // The first pipeline's status is tested by `&&` / `||`, so
        // `set -e` is suppressed for it (and for every non-final
        // member); only the final pipeline runs unsuppressed.
        self.test_depth += 1;
        let status = self.run_pipeline(&ao.first);
        self.test_depth -= 1;
        let mut status = status?;
        for (idx, (op, pipe)) in ao.rest.iter().enumerate() {
            let is_last = idx + 1 == ao.rest.len();
            let run_it = match op {
                LogicOp::And if status == 0 => true,
                LogicOp::Or if status != 0 => true,
                _ => false,
            };
            if !run_it {
                continue;
            }
            if is_last {
                status = self.run_pipeline(pipe)?;
            } else {
                self.test_depth += 1;
                let s = self.run_pipeline(pipe);
                self.test_depth -= 1;
                status = s?;
            }
            if self.exit_requested.is_some() || self.flow != crate::shell::Flow::Normal {
                break;
            }
        }
        Ok(status)
    }

    fn run_pipeline(&mut self, p: &Pipeline) -> io::Result<i32> {
        // Record whether this pipeline was negated: `run_list` needs
        // it to suppress `set -e` on a negated pipeline's status.
        // (Re)set on every pipeline so a later non-negated pipeline
        // in an `&&` / `||` chain clears a negated first member.)
        self.last_negated = p.negate;
        if p.commands.len() == 1 {
            let status = self.run_command_single(&p.commands[0])?;
            return Ok(if p.negate {
                if status == 0 {
                    1
                } else {
                    0
                }
            } else {
                status
            });
        }
        let desc = describe_pipeline(p);
        let mut pids: Vec<i32> = Vec::new();
        let mut pgid: i32 = 0;
        let mut prev_read: Option<i32> = None;
        let n = p.commands.len();
        for (i, cmd) in p.commands.iter().enumerate() {
            let (read_fd, write_fd) = if i + 1 < n {
                let (r, w) = sys::do_pipe()?;
                (Some(r), Some(w))
            } else {
                (None, None)
            };
            let pid = self.spawn(cmd, prev_read, write_fd, pgid, read_fd)?;
            if pgid == 0 {
                pgid = pid;
            }
            pids.push(pid);
            if let Some(fd) = prev_read {
                sys::do_close(fd);
            }
            if let Some(fd) = write_fd {
                sys::do_close(fd);
            }
            prev_read = read_fd;
        }
        let status = self.wait_pipeline(&pids, pgid, &desc)?;
        Ok(if p.negate {
            if status == 0 {
                1
            } else {
                0
            }
        } else {
            status
        })
    }

    /// Wait for a foreground pipeline: give it the terminal, wait for
    /// every pid (reporting stops), then take the terminal back. A
    /// stopped pipeline becomes a Stopped job in the table.
    fn wait_pipeline(&mut self, pids: &[i32], pgid: i32, desc: &str) -> io::Result<i32> {
        if self.interactive {
            let _ = sys::do_tcsetpgrp(0, pgid);
        }
        let mut status = 0;
        let mut stopped = false;
        for pid in pids {
            match sys::wait_for_trace(*pid)? {
                Some(w) => {
                    status = sys::wait_status(w);
                    if matches!(w, sys::WaitResult::Stopped(_)) {
                        stopped = true;
                    }
                }
                None => {}
            }
        }
        if self.interactive {
            let _ = sys::do_tcsetpgrp(0, self.saved_pgrp);
        }
        if stopped {
            let id = self.add_job(pgid, pids.to_vec(), desc.to_string(), false);
            if let Some(job) = self.job_by_id_mut(id) {
                job.state = JobState::Stopped;
            }
            eprintln!("[{id}]+  Stopped                 {desc}");
            status = 128 + sys::SIGTSTP;
        }
        Ok(status)
    }

    /// An expansion error (arithmetic error, unbound variable,
    /// `${var:?}` failure, bad substitution) in the main shell is
    /// fatal in a non-interactive shell: bash exits (status 1, or
    /// 127 for `set -u`, which is already recorded in
    /// `exit_requested` and must not be overwritten). In an
    /// interactive shell it only fails the command. In a forked
    /// child this touches only the child's copy, which exits with
    /// the command's status anyway; expansions inside `$(...)` and
    /// pipeline stages therefore never kill the parent.
    fn expansion_error(&mut self, e: &io::Error) {
        eprint(&format!("{e}"));
        if !self.interactive && self.exit_requested.is_none() {
            self.exit_requested = Some(1);
        }
    }

    /// Run a lone command: builtins in-process, everything else forked.
    fn run_command_single(&mut self, cmd: &Command) -> io::Result<i32> {
        match &cmd.kind {
            CommandKind::Simple { assignments, argv } => {
                // A substitution in this command's expansions sets
                // the status an assignment-only command reports.
                self.last_subst_status = None;
                // Assignments: expand values (no splitting/globbing).
                let mut expanded_assignments = Vec::new();
                for (name, word) in assignments {
                    let value = match self.expand_single(word) {
                        Ok(v) => v,
                        Err(e) => {
                            self.expansion_error(&e);
                            return Ok(1);
                        }
                    };
                    expanded_assignments.push((name.clone(), value));
                }
                if argv.is_empty() {
                    // Assignment-only command: set variables, apply
                    // redirects in this shell (side effects persist,
                    // e.g. `>file` truncates it). Its status is the
                    // last command substitution's status (POSIX), or
                    // the redirect status when a redirect failed.
                    for (name, value) in &expanded_assignments {
                        if let Err(e) = self.set_var(name, value, false) {
                            eprint(&e);
                            return Ok(1);
                        }
                    }
                    let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                        return Ok(1);
                    };
                    let status = match apply_in_process(&resolved) {
                        Ok(guard) => {
                            drop(guard);
                            self.last_subst_status.unwrap_or(0)
                        }
                        Err(e) => {
                            eprint(&format!("{e}"));
                            1
                        }
                    };
                    return Ok(status);
                }
                // Expand argv (splitting + globbing).
                let mut args: Vec<String> = Vec::new();
                for w in argv {
                    match self.expand_word(w) {
                        Ok(fields) => args.extend(fields),
                        Err(e) => {
                            self.expansion_error(&e);
                            return Ok(1);
                        }
                    }
                }
                if args.is_empty() {
                    eprint("command not found");
                    return Ok(127);
                }
                let name = args[0].clone();
                if self.opt_xtrace {
                    self.trace(&args);
                }
                // Shell functions take precedence over builtins.
                if self.functions.contains_key(&name) {
                    let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                        return Ok(1);
                    };
                    let guard = match apply_in_process(&resolved) {
                        Ok(g) => g,
                        Err(e) => {
                            eprint(&format!("{e}"));
                            return Ok(1);
                        }
                    };
                    let status = self.call_function(&name, &args[1..], &expanded_assignments)?;
                    drop(guard);
                    return Ok(status);
                }
                let is_exec_builtin = name == "exec" && args.len() > 1;
                if is_builtin(&name) && !(name == "env" && args.len() > 1) {
                    // Builtin in-process, with redirects applied and
                    // restored afterwards (except `exec`, which keeps
                    // them — the process image is replaced anyway).
                    let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                        return Ok(1);
                    };
                    let mut guard = match apply_in_process(&resolved) {
                        Ok(g) => g,
                        Err(e) => {
                            eprint(&format!("{e}"));
                            return Ok(1);
                        }
                    };
                    if is_exec_builtin {
                        guard.disarm();
                    }
                    // Temporary assignments apply to this builtin only.
                    let saved: Vec<(String, Option<String>, bool)> = expanded_assignments
                        .iter()
                        .map(|(n, _)| {
                            (
                                n.clone(),
                                self.vars.get(n).cloned(),
                                self.exported.contains(n),
                            )
                        })
                        .collect();
                    for (name, value) in &expanded_assignments {
                        let _ = self.set_var(name, value, true);
                    }
                    let status = run_builtin(self, &name, &args[1..])?;
                    for (name, old, was_exported) in saved {
                        match old {
                            Some(v) => {
                                let _ = self.set_var(&name, &v, was_exported);
                                if !was_exported {
                                    self.exported.remove(&name);
                                }
                            }
                            None => {
                                self.vars.remove(&name);
                                self.exported.remove(&name);
                            }
                        }
                    }
                    drop(guard);
                    return Ok(status);
                }
                // External command (or `env` with arguments): fork.
                let pid = self.spawn_simple(
                    &name,
                    &args,
                    &expanded_assignments,
                    &cmd.redirects,
                    None,
                    None,
                    0,
                    None,
                    None,
                )?;
                self.wait_pipeline(&[pid], pid, &name)
            }
            CommandKind::Subshell(inner) => {
                let pid = self.spawn(cmd, None, None, 0, None)?;
                let _ = inner;
                self.wait_pipeline(&[pid], pid, "(subshell)")
            }
            CommandKind::Group(inner) => {
                let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                    return Ok(1);
                };
                let guard = match apply_in_process(&resolved) {
                    Ok(g) => g,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                let status = self.run_list(inner)?;
                drop(guard);
                Ok(status)
            }
            CommandKind::If {
                cond,
                then_branch,
                elifs,
                else_branch,
            } => {
                let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                    return Ok(1);
                };
                let guard = match apply_in_process(&resolved) {
                    Ok(g) => g,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                let status = self.run_if(cond, then_branch, elifs, else_branch)?;
                drop(guard);
                Ok(status)
            }
            CommandKind::For { var, words, body } => {
                let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                    return Ok(1);
                };
                let guard = match apply_in_process(&resolved) {
                    Ok(g) => g,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                let status = self.run_for(var, words, body)?;
                drop(guard);
                Ok(status)
            }
            CommandKind::While { cond, body, until } => {
                let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                    return Ok(1);
                };
                let guard = match apply_in_process(&resolved) {
                    Ok(g) => g,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                let status = self.run_while(cond, body, *until)?;
                drop(guard);
                Ok(status)
            }
            CommandKind::Case { word, arms } => {
                let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                    return Ok(1);
                };
                let guard = match apply_in_process(&resolved) {
                    Ok(g) => g,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                let status = self.run_case(word, arms)?;
                drop(guard);
                Ok(status)
            }
            CommandKind::Select { var, words, body } => {
                let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                    return Ok(1);
                };
                let guard = match apply_in_process(&resolved) {
                    Ok(g) => g,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                let status = self.run_select(var, words, body)?;
                drop(guard);
                Ok(status)
            }
            CommandKind::Function { name, body } => {
                // Defining a function: store the body; the definition's
                // own redirects are kept and applied at call time.
                let def = crate::shell::FunctionDef {
                    body: body.clone(),
                    redirects: cmd.redirects.clone(),
                };
                self.functions.insert(name.clone(), def);
                Ok(0)
            }
            CommandKind::Test2(expr) => {
                let Some(resolved) = cmd_redirects(self, &cmd.redirects) else {
                    return Ok(1);
                };
                let guard = match apply_in_process(&resolved) {
                    Ok(g) => g,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                let status = match crate::test2::eval_test2(self, expr) {
                    Ok(true) => 0,
                    Ok(false) => 1,
                    Err(e) => {
                        eprint(&format!("[[ ... ]]: {e}"));
                        2
                    }
                };
                drop(guard);
                Ok(status)
            }
        }
    }

    /// `set -x` trace: print the expanded command to stderr, with
    /// the `PS4` prefix (default `+ `).
    fn trace(&self, args: &[String]) {
        let ps4 = self
            .get_var("PS4")
            .cloned()
            .unwrap_or_else(|| "+ ".to_string());
        let mut line = ps4;
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                line.push(' ');
            }
            line.push_str(a);
        }
        let _ = io::stderr().write_all(format!("{line}\n").as_bytes());
        let _ = io::stderr().flush();
    }

    /// Call a shell function: save `$@`/`$0`, run the body, restore.
    /// `return` is consumed here (its status is the call's status);
    /// `break` / `continue` do not escape the function (see the
    /// loop-depth reset below).
    fn call_function(
        &mut self,
        name: &str,
        args: &[String],
        assignments: &[(String, String)],
    ) -> io::Result<i32> {
        let def = match self.functions.get(name) {
            Some(d) => d.clone(),
            None => return Ok(127),
        };
        let saved_positional = std::mem::replace(&mut self.positional, args.to_vec());
        let saved_argv0 = std::mem::replace(&mut self.argv0, name.to_string());
        let saved: Vec<(String, Option<String>, bool)> = assignments
            .iter()
            .map(|(n, _)| {
                (
                    n.clone(),
                    self.vars.get(n).cloned(),
                    self.exported.contains(n),
                )
            })
            .collect();
        // The definition's redirects apply for the call; resolve them
        // before applying the temporary assignments so a redirect
        // failure leaves the shell untouched.
        let resolved = match resolve_redirects(self, &def.redirects) {
            Ok(r) => r,
            Err(e) => {
                eprint(&format!("{e}"));
                self.positional = saved_positional;
                self.argv0 = saved_argv0;
                return Ok(1);
            }
        };
        let guard = match apply_in_process(&resolved) {
            Ok(g) => g,
            Err(e) => {
                eprint(&format!("{e}"));
                self.positional = saved_positional;
                self.argv0 = saved_argv0;
                return Ok(1);
            }
        };
        for (n, v) in assignments {
            let _ = self.set_var(n, v, true);
        }
        // `break` / `continue` do not cross a function boundary:
        // bash reports them as errors inside a function even when the
        // call sits in a loop. Reset the loop depth for the body; a
        // loop *inside* the function still sets it back up.
        let saved_loop_depth = self.loop_depth;
        self.loop_depth = 0;
        self.fn_depth += 1;
        let body_result = self.run_command_single(&def.body);
        self.fn_depth -= 1;
        self.loop_depth = saved_loop_depth;
        drop(guard);
        for (n, old, was_exported) in saved {
            match old {
                Some(v) => {
                    let _ = self.set_var(&n, &v, was_exported);
                    if !was_exported {
                        self.exported.remove(&n);
                    }
                }
                None => {
                    self.vars.remove(&n);
                    self.exported.remove(&n);
                }
            }
        }
        self.positional = saved_positional;
        self.argv0 = saved_argv0;
        let mut status = body_result?;
        // `return` is consumed here: its status is the call's status.
        // A `break` / `continue` reaching here came from a loop
        // inside the function body that already consumed it, so the
        // flow is Normal by now; nothing propagates outward.
        if let crate::shell::Flow::Return(n) = self.flow {
            status = n;
            self.flow = crate::shell::Flow::Normal;
        }
        Ok(status)
    }

    fn run_if(
        &mut self,
        cond: &List,
        then_branch: &List,
        elifs: &[(List, List)],
        else_branch: &Option<Box<List>>,
    ) -> io::Result<i32> {
        let mut status = self.run_list_tested(cond)?;
        if status == 0 {
            return self.run_list(then_branch);
        }
        for (elif_cond, elif_branch) in elifs {
            status = self.run_list_tested(elif_cond)?;
            if status == 0 {
                return self.run_list(elif_branch);
            }
            if self.exit_requested.is_some() || self.flow != crate::shell::Flow::Normal {
                return Ok(status);
            }
        }
        match else_branch {
            Some(branch) => self.run_list(branch),
            // No branch taken: the `if` command's status is 0.
            None => Ok(0),
        }
    }

    fn run_for(&mut self, var: &str, words: &Option<Vec<Word>>, body: &List) -> io::Result<i32> {
        let values: Vec<String> = match words {
            Some(ws) => {
                let mut out = Vec::new();
                for w in ws {
                    match self.expand_word(w) {
                        Ok(fields) => out.extend(fields),
                        Err(e) => {
                            eprint(&format!("{e}"));
                            return Ok(1);
                        }
                    }
                }
                out
            }
            None => self.positional.clone(),
        };
        let mut status = 0;
        self.loop_depth += 1;
        for value in values {
            if let Err(e) = self.set_var(var, &value, false) {
                eprint(&e);
                self.loop_depth -= 1;
                return Ok(1);
            }
            let r = self.run_list(body);
            match r {
                Ok(s) => status = s,
                Err(e) => {
                    self.loop_depth -= 1;
                    return Err(e);
                }
            }
            if self.exit_requested.is_some() {
                break;
            }
            match self.flow {
                crate::shell::Flow::Normal => {}
                crate::shell::Flow::Break(n) => {
                    if n > 1 {
                        self.flow = crate::shell::Flow::Break(n - 1);
                    } else {
                        self.flow = crate::shell::Flow::Normal;
                    }
                    break;
                }
                crate::shell::Flow::Continue(n) => {
                    if n > 1 {
                        self.flow = crate::shell::Flow::Continue(n - 1);
                        break;
                    }
                    self.flow = crate::shell::Flow::Normal;
                    // Next iteration.
                }
                crate::shell::Flow::Return(_) => break,
            }
        }
        self.loop_depth -= 1;
        Ok(status)
    }

    fn run_while(&mut self, cond: &List, body: &List, until: bool) -> io::Result<i32> {
        // The loop's status is the last body command's status, or 0
        // when the body never ran (POSIX).
        let mut status = 0;
        self.loop_depth += 1;
        loop {
            let cond_status = match self.run_list_tested(cond) {
                Ok(s) => s,
                Err(e) => {
                    self.loop_depth -= 1;
                    return Err(e);
                }
            };
            let run_body = if until {
                cond_status != 0
            } else {
                cond_status == 0
            };
            if !run_body {
                break;
            }
            if self.exit_requested.is_some() {
                break;
            }
            let r = self.run_list(body);
            match r {
                Ok(s) => status = s,
                Err(e) => {
                    self.loop_depth -= 1;
                    return Err(e);
                }
            }
            if self.exit_requested.is_some() {
                break;
            }
            match self.flow {
                crate::shell::Flow::Normal => {}
                crate::shell::Flow::Break(n) => {
                    if n > 1 {
                        self.flow = crate::shell::Flow::Break(n - 1);
                    } else {
                        self.flow = crate::shell::Flow::Normal;
                    }
                    break;
                }
                crate::shell::Flow::Continue(n) => {
                    if n > 1 {
                        self.flow = crate::shell::Flow::Continue(n - 1);
                        break;
                    }
                    self.flow = crate::shell::Flow::Normal;
                    // Next iteration.
                }
                crate::shell::Flow::Return(_) => break,
            }
        }
        self.loop_depth -= 1;
        Ok(status)
    }

    fn run_case(&mut self, word: &Word, arms: &[(Vec<Word>, List)]) -> io::Result<i32> {
        // No brace expansion on the subject or the patterns (bash).
        let subject = match self.expand_single(word) {
            Ok(s) => s,
            Err(e) => {
                eprint(&format!("{e}"));
                return Ok(1);
            }
        };
        for (patterns, body) in arms {
            for pat in patterns {
                let pattern = match self.expand_single(pat) {
                    Ok(p) => p,
                    Err(e) => {
                        eprint(&format!("{e}"));
                        return Ok(1);
                    }
                };
                if crate::glob::glob_match_pattern(&pattern, &subject) {
                    return self.run_list(body);
                }
            }
        }
        Ok(0)
    }

    /// `select NAME [in words...]; do list; done`: print a numbered
    /// menu to stderr, prompt with `$PS3` (default `#? `), read a
    /// line, set `NAME` to the chosen word (empty when the choice is
    /// out of range or not a number) and `REPLY` to the raw input,
    /// then run the body. The menu is printed once at the start and
    /// again after an empty line only — after the body runs, bash
    /// prints just the prompt again. An empty line re-displays the
    /// menu without running the body; EOF prints a newline to stdout
    /// and ends the loop with status 1 (bash). `break` / `return` /
    /// `exit` inside the body end the loop with the body's status.
    fn run_select(&mut self, var: &str, words: &Option<Vec<Word>>, body: &List) -> io::Result<i32> {
        let values: Vec<String> = match words {
            Some(ws) => {
                let mut out = Vec::new();
                for w in ws {
                    match self.expand_word(w) {
                        Ok(fields) => out.extend(fields),
                        Err(e) => {
                            eprint(&format!("{e}"));
                            return Ok(1);
                        }
                    }
                }
                out
            }
            None => self.positional.clone(),
        };
        let mut status: i32;
        self.loop_depth += 1;
        // Bash prints the menu once at the start and again after an
        // empty line only; after the body runs it prints just the
        // prompt again.
        let mut show_menu = true;
        loop {
            // Menu + prompt go to stderr, as in bash.
            {
                let stderr = io::stderr();
                let mut lock = stderr.lock();
                if show_menu {
                    for (i, v) in values.iter().enumerate() {
                        let _ = writeln!(lock, "{}) {}", i + 1, v);
                    }
                }
                show_menu = false;
                let ps3 = self
                    .get_var("PS3")
                    .cloned()
                    .unwrap_or_else(|| "#? ".to_string());
                let _ = lock.write_all(ps3.as_bytes());
                let _ = lock.flush();
            }
            let stdin = io::stdin();
            let mut line = String::new();
            let n = stdin.lock().read_line(&mut line)?;
            if n == 0 {
                // EOF: bash prints a newline to stdout, and the loop
                // ends with status 1.
                let stdout = io::stdout();
                let mut lock = stdout.lock();
                let _ = lock.write_all(b"\n");
                let _ = lock.flush();
                self.loop_depth -= 1;
                return Ok(1);
            }
            let line = line.strip_suffix('\n').unwrap_or(&line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                // Empty input: re-display the menu, body not run.
                show_menu = true;
                continue;
            }
            let _ = self.set_var("REPLY", line, false);
            let choice: Option<usize> = line.trim().parse().ok();
            let picked = match choice {
                Some(n) if n >= 1 && n <= values.len() => values[n - 1].clone(),
                _ => String::new(),
            };
            if let Err(e) = self.set_var(var, &picked, false) {
                eprint(&e);
                self.loop_depth -= 1;
                return Ok(1);
            }
            let r = self.run_list(body);
            match r {
                Ok(s) => status = s,
                Err(e) => {
                    self.loop_depth -= 1;
                    return Err(e);
                }
            }
            if self.exit_requested.is_some() {
                break;
            }
            match self.flow {
                crate::shell::Flow::Normal => {}
                crate::shell::Flow::Break(n) => {
                    if n > 1 {
                        self.flow = crate::shell::Flow::Break(n - 1);
                    } else {
                        self.flow = crate::shell::Flow::Normal;
                    }
                    break;
                }
                crate::shell::Flow::Continue(n) => {
                    if n > 1 {
                        self.flow = crate::shell::Flow::Continue(n - 1);
                        break;
                    }
                    self.flow = crate::shell::Flow::Normal;
                    // Next iteration (prompt only, no menu).
                }
                crate::shell::Flow::Return(_) => break,
            }
        }
        self.loop_depth -= 1;
        Ok(status)
    }

    /// Resolve redirects and expansions for one pipeline stage, in
    /// the parent (so expansions run once). Errors are returned to
    /// the caller, which turns the stage into a failed child.
    fn prepare_spawn(
        &mut self,
        cmd: &Command,
    ) -> io::Result<(Vec<ResolvedRedirect>, PreparedCommand)> {
        let resolved_redirects = resolve_redirects(self, &cmd.redirects)?;
        let prepared: PreparedCommand = match &cmd.kind {
            CommandKind::Simple { assignments, argv } => {
                let mut expanded_assignments = Vec::new();
                for (name, word) in assignments {
                    expanded_assignments.push((name.clone(), self.expand_single(word)?));
                }
                let mut args: Vec<String> = Vec::new();
                for w in argv {
                    args.extend(self.expand_word(w)?);
                }
                if args.is_empty() {
                    // Every word expanded to nothing (e.g. `"" | cat`):
                    // run an empty command name so the pipeline stage
                    // reports 127 instead of aborting the pipeline.
                    args.push(String::new());
                }
                PreparedCommand::Simple {
                    args,
                    assignments: expanded_assignments,
                    exec_path: None,
                }
            }
            CommandKind::Subshell(inner) => PreparedCommand::List(inner.clone()),
            CommandKind::Group(inner) => PreparedCommand::List(inner.clone()),
            // Control-flow commands in a pipeline run whole in the
            // child, via run_command_single.
            _ => PreparedCommand::Command(Box::new(cmd.clone())),
        };
        Ok((resolved_redirects, prepared))
    }

    /// Fork a child for one pipeline stage (or a lone external
    /// command). `stdin`/`stdout` are pipe fds to dup; `close_fd` is
    /// an extra fd the child must close after dup (the read end of
    /// its own output pipe). Returns the child pid.
    fn spawn(
        &mut self,
        cmd: &Command,
        stdin: Option<i32>,
        stdout: Option<i32>,
        pgid: i32,
        close_fd: Option<i32>,
    ) -> io::Result<i32> {
        // Resolve everything in the parent: expansions run once. A
        // preparation failure (bad expansion, ambiguous redirect)
        // fails just this stage with status 1, as in bash — the rest
        // of the pipeline still runs.
        let (resolved_redirects, prepared) = match self.prepare_spawn(cmd) {
            Ok(v) => v,
            Err(e) => {
                eprint(&format!("{e}"));
                return self.spawn_failed(stdin, stdout, pgid, close_fd);
            }
        };
        // `set -x`: pipeline stages are traced here (lone commands
        // are traced in run_command_single).
        if self.opt_xtrace {
            if let PreparedCommand::Simple { args, .. } = &prepared {
                self.trace(args);
            }
        }
        let interactive = self.interactive;
        flush_stdio();
        let pid = sys::do_fork()?;
        if pid == 0 {
            // ---- child ----
            // An EXIT trap inherited from the parent must NOT fire in
            // a subshell/pipeline child (bash runs it once, at the
            // parent's exit); only a trap set inside the child may
            // fire, via run_exit_trap() in exec_prepared.
            self.clear_trap(0);
            if interactive {
                let _ = sys::do_setpgid(0, pgid);
            }
            reset_child_signals();
            if let Some(fd) = stdin {
                let _ = sys::do_dup2(fd, 0);
                sys::do_close(fd);
            }
            if let Some(fd) = stdout {
                let _ = sys::do_dup2(fd, 1);
                sys::do_close(fd);
            }
            if let Some(fd) = close_fd {
                sys::do_close(fd);
            }
            if let Err(e) = apply_in_child(&resolved_redirects) {
                eprint(&format!("{e}"));
                flush_stdio();
                sys::do_exit(1);
            }
            self.exec_prepared(prepared);
        }
        // ---- parent ----
        if interactive {
            let target = if pgid == 0 { pid } else { pgid };
            let _ = sys::do_setpgid(pid, target);
        }
        Ok(pid)
    }

    /// Fork a child that only closes its pipe ends and exits 1: a
    /// pipeline stage whose preparation failed (bad expansion or
    /// ambiguous redirect). Closing the ends lets the rest of the
    /// pipeline drain instead of hanging.
    fn spawn_failed(
        &mut self,
        stdin: Option<i32>,
        stdout: Option<i32>,
        pgid: i32,
        close_fd: Option<i32>,
    ) -> io::Result<i32> {
        let interactive = self.interactive;
        flush_stdio();
        let pid = sys::do_fork()?;
        if pid == 0 {
            if interactive {
                let _ = sys::do_setpgid(0, pgid);
            }
            reset_child_signals();
            if let Some(fd) = stdin {
                let _ = sys::do_dup2(fd, 0);
                sys::do_close(fd);
            }
            if let Some(fd) = stdout {
                let _ = sys::do_dup2(fd, 1);
                sys::do_close(fd);
            }
            if let Some(fd) = close_fd {
                sys::do_close(fd);
            }
            flush_stdio();
            sys::do_exit(1);
        }
        if interactive {
            let target = if pgid == 0 { pid } else { pgid };
            let _ = sys::do_setpgid(pid, target);
        }
        Ok(pid)
    }

    /// Fork a lone external command (no pipes). Used by
    /// `run_command_single` so the simple path stays readable.
    /// `exec_path` is a pre-resolved executable path (see
    /// `PreparedCommand::Simple`); `None` resolves `args[0]`.
    #[allow(clippy::too_many_arguments)]
    fn spawn_simple(
        &mut self,
        name: &str,
        args: &[String],
        assignments: &[(String, String)],
        redirects: &[Redirect],
        stdin: Option<i32>,
        stdout: Option<i32>,
        pgid: i32,
        close_fd: Option<i32>,
        exec_path: Option<String>,
    ) -> io::Result<i32> {
        let resolved_redirects = match resolve_redirects(self, redirects) {
            Ok(r) => r,
            Err(e) => {
                eprint(&format!("{e}"));
                return self.spawn_failed(stdin, stdout, pgid, close_fd);
            }
        };
        let prepared = PreparedCommand::Simple {
            args: args.to_vec(),
            assignments: assignments.to_vec(),
            exec_path,
        };
        let interactive = self.interactive;
        let _ = name;
        flush_stdio();
        let pid = sys::do_fork()?;
        if pid == 0 {
            // See spawn(): an inherited EXIT trap must not fire here.
            self.clear_trap(0);
            if interactive {
                let _ = sys::do_setpgid(0, pgid);
            }
            reset_child_signals();
            if let Some(fd) = stdin {
                let _ = sys::do_dup2(fd, 0);
                sys::do_close(fd);
            }
            if let Some(fd) = stdout {
                let _ = sys::do_dup2(fd, 1);
                sys::do_close(fd);
            }
            if let Some(fd) = close_fd {
                sys::do_close(fd);
            }
            if let Err(e) = apply_in_child(&resolved_redirects) {
                eprint(&format!("{e}"));
                flush_stdio();
                sys::do_exit(1);
            }
            self.exec_prepared(prepared);
        }
        if interactive {
            let target = if pgid == 0 { pid } else { pgid };
            let _ = sys::do_setpgid(pid, target);
        }
        Ok(pid)
    }

    /// Run a prepared command in a forked child. Never returns.
    fn exec_prepared(&mut self, prepared: PreparedCommand) -> ! {
        match prepared {
            PreparedCommand::Simple {
                args,
                assignments,
                exec_path,
            } => {
                let name = args[0].clone();
                // A pre-resolved path (`command -p`) bypasses functions
                // and builtins entirely: exec it directly.
                if let Some(path) = exec_path {
                    let status = self.exec_external_at(&path, &name, &args);
                    self.run_exit_trap();
                    flush_stdio();
                    sys::do_exit(status);
                }
                // Functions take precedence over builtins, as in the
                // lone-command path (this is a pipeline stage, so the
                // call runs in the forked child).
                if self.functions.contains_key(&name) {
                    let status = self
                        .call_function(&name, &args[1..], &assignments)
                        .unwrap_or(1);
                    self.run_exit_trap();
                    flush_stdio();
                    sys::do_exit(status);
                }
                // `env` with arguments is the external env, not the
                // no-args builtin.
                if is_builtin(&name) && !(name == "env" && args.len() > 1) {
                    // Temporary assignments apply to this builtin.
                    for (n, v) in &assignments {
                        let _ = self.set_var(n, v, true);
                    }
                    let status = run_builtin(self, &name, &args[1..]).unwrap_or(1);
                    self.run_exit_trap();
                    flush_stdio();
                    sys::do_exit(status);
                }
                let status = self.exec_external(&name, &args, &assignments);
                self.run_exit_trap();
                flush_stdio();
                sys::do_exit(status);
            }
            PreparedCommand::List(list) => {
                let status = self.run_list(&list).unwrap_or(1);
                // A `( )` subshell runs a trap set inside it on exit
                // (bash); an inherited one was cleared at fork.
                self.run_exit_trap();
                flush_stdio();
                sys::do_exit(status);
            }
            PreparedCommand::Command(cmd) => {
                let status = self.run_command_single(&cmd).unwrap_or(1);
                // A `{ }` group (or other compound) run as a pipeline
                // stage is a subshell too: same trap rule as List.
                self.run_exit_trap();
                flush_stdio();
                sys::do_exit(status);
            }
        }
    }

    /// Exec an external command in this process (child side). Returns
    /// the status to exit with when exec fails.
    fn exec_external(
        &mut self,
        name: &str,
        args: &[String],
        assignments: &[(String, String)],
    ) -> i32 {
        // Temporary assignments apply to the child environment.
        for (n, v) in assignments {
            let _ = self.set_var(n, v, true);
        }
        match self.resolve_command(name) {
            Some(path) => self.exec_external_at(&path, name, args),
            None => {
                eprint(&format!("{name}: command not found"));
                127
            }
        }
    }

    /// Exec an already-resolved path (`command -p`): `argv[0]` stays
    /// the command name, so no second PATH lookup happens here.
    fn exec_external_at(&mut self, path: &str, name: &str, args: &[String]) -> i32 {
        let env = self.child_env();
        match sys::do_execve(path, args, &env) {
            Ok(()) => unreachable!(),
            Err(e) => {
                if e.raw_os_error() == Some(sys::EACCES) {
                    eprint(&format!("{name}: Permission denied"));
                    126
                } else {
                    eprint(&format!("{name}: {e}"));
                    127
                }
            }
        }
    }

    /// Resolve a command name to an executable path (PATH search).
    /// Returns `None` when it does not exist or is not executable.
    /// The `hash` table is consulted first (and refreshed when its
    /// entry no longer points at an executable).
    pub fn resolve_command(&mut self, name: &str) -> Option<String> {
        self.resolve_command_in(name, None)
    }

    /// Resolve `name` against `path` (a `:`-separated directory list)
    /// instead of `$PATH`. Used by `command -p`.
    pub fn resolve_command_in(&mut self, name: &str, path: Option<&str>) -> Option<String> {
        if name.contains('/') {
            if sys::is_executable(name) {
                return Some(name.to_string());
            }
            return None;
        }
        if path.is_none() {
            if let Some(entry) = self.hash.get_mut(name) {
                if sys::is_executable(&entry.path) {
                    entry.hits += 1;
                    return Some(entry.path.clone());
                }
            }
        }
        let path = match path {
            Some(p) => p.to_string(),
            None => self.get_var("PATH").cloned().unwrap_or_default(),
        };
        for dir in path.split(':') {
            let dir = if dir.is_empty() { "." } else { dir };
            let candidate = format!("{dir}/{name}");
            if sys::is_executable(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    /// Record a `hash` entry for `name` (resolving it now). Returns
    /// the path, or `None` when the command is not found.
    pub fn hash_command(&mut self, name: &str) -> Option<String> {
        let path = self.resolve_command(name)?;
        let entry = self
            .hash
            .entry(name.to_string())
            .or_insert(crate::shell::HashEntry {
                path: path.clone(),
                hits: 0,
            });
        entry.path = path.clone();
        Some(path)
    }

    /// Run an external command in a forked child and wait for it,
    /// bypassing shell functions (used by the `command` builtin).
    /// Returns the child's exit status, or 127 when not found.
    /// `exec_path` is a pre-resolved path (from `command -p`);
    /// `None` resolves `args[0]` against `$PATH` in the child.
    pub fn run_external(
        &mut self,
        name: &str,
        args: &[String],
        exec_path: Option<&str>,
    ) -> io::Result<i32> {
        let pid = self.spawn_simple(
            name,
            args,
            &[],
            &[],
            None,
            None,
            0,
            None,
            exec_path.map(|s| s.to_string()),
        )?;
        self.wait_pipeline(&[pid], pid, name)
    }

    /// Run an `and_or` list in a forked background child; record the
    /// job in the parent. Returns 0 (the job's own status is reported
    /// by `jobs`/`wait`).
    fn run_background(&mut self, ao: &crate::parser::AndOr) -> io::Result<i32> {
        let desc = describe_and_or(ao);
        let interactive = self.interactive;
        flush_stdio();
        let pid = sys::do_fork()?;
        if pid == 0 {
            // ---- background child: its own process group, not the
            // terminal foreground. SIGINT/SIGQUIT are ignored (the
            // job runs detached from the terminal's Ctrl-C).
            let _ = sys::do_setpgid(0, 0);
            sys::ignore_signal(sys::SIGINT);
            sys::ignore_signal(sys::SIGQUIT);
            sys::default_signal(sys::SIGTSTP);
            sys::default_signal(sys::SIGTTIN);
            sys::default_signal(sys::SIGTTOU);
            sys::default_signal(sys::SIGCHLD);
            sys::default_signal(sys::SIGPIPE);
            // The background subshell is not interactive: no
            // tcsetpgrp/setpgid games in its own pipelines.
            self.interactive = false;
            // See spawn(): an inherited EXIT trap must not fire here;
            // a trap set inside the job runs at the job's exit below.
            self.clear_trap(0);
            let status = self.run_and_or(ao).unwrap_or(1);
            self.run_exit_trap();
            flush_stdio();
            sys::do_exit(status);
        }
        // ---- parent ----
        let _ = sys::do_setpgid(pid, pid);
        let id = self.add_job(pid, vec![pid], desc, true);
        self.last_bg_pid = pid;
        let _ = interactive;
        eprintln!("[{id}] {pid}");
        Ok(0)
    }
}

fn describe_and_or(ao: &crate::parser::AndOr) -> String {
    let mut parts = vec![describe_pipeline(&ao.first)];
    for (op, pipe) in &ao.rest {
        let op_str = match op {
            LogicOp::And => "&&",
            LogicOp::Or => "||",
        };
        parts.push(format!("{op_str} {}", describe_pipeline(pipe)));
    }
    parts.join(" ")
}

/// Signals a forked child resets to default: the interactive shell
/// ignores SIGINT/SIGQUIT and catches SIGCHLD/SIGTSTP, but children
/// must die on SIGINT like any other program.
fn reset_child_signals() {
    sys::default_signal(sys::SIGINT);
    sys::default_signal(sys::SIGQUIT);
    sys::default_signal(sys::SIGTSTP);
    sys::default_signal(sys::SIGTTIN);
    sys::default_signal(sys::SIGTTOU);
    sys::default_signal(sys::SIGCHLD);
    sys::default_signal(sys::SIGPIPE);
}

enum PreparedCommand {
    Simple {
        args: Vec<String>,
        assignments: Vec<(String, String)>,
        /// Pre-resolved executable path (`command -p`): the child
        /// execs this directly instead of re-resolving `args[0]`
        /// against `$PATH`. `None` for ordinary commands.
        exec_path: Option<String>,
    },
    List(Box<List>),
    /// A whole command (control flow, function definition, `[[ ]]`)
    /// run via `run_command_single` in the child.
    Command(Box<Command>),
}
