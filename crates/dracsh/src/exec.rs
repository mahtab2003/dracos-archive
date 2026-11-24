//! dracsh executor: lists, pipelines, redirections, jobs, spawning.
//!
//! Expansion happens in the parent before forking (so command
//! substitution runs once, in the shell's context); the child only
//! applies already-resolved redirects and execs. Builtins run in the
//! shell process for lone commands and in a forked child inside
//! pipelines.

use crate::builtins::{is_builtin, run_builtin};
use crate::jobs::JobState;
use crate::parser::{
    parse, Command, CommandKind, List, LogicOp, Pipeline, RedirKind, Redirect, Terminator,
};
use crate::shell::Shell;
use crate::sys;
use std::io::{self, Read, Write};
use std::os::unix::io::FromRawFd;

#[derive(Debug, Clone)]
enum RedirAction {
    ReadFile(String),
    WriteFile(String, bool), // path, append
    Dup(i32),
    Close,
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
        let target = shell.expand_single(&r.target)?;
        let action = match r.kind {
            RedirKind::Input => RedirAction::ReadFile(target),
            RedirKind::Output => RedirAction::WriteFile(target, false),
            RedirKind::Append => RedirAction::WriteFile(target, true),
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
    /// `source`). Parse errors print a message and return status 1.
    pub fn run_text(&mut self, text: &str) -> io::Result<i32> {
        match parse(text) {
            Ok(list) => self.run_list(&list),
            Err(e) => {
                eprint(&e);
                Ok(1)
            }
        }
    }

    /// Run `$(...)` / `` `...` `` and capture stdout with trailing
    /// newlines stripped.
    pub fn run_capture(&mut self, text: &str) -> io::Result<String> {
        let list = parse(text).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let (read_fd, write_fd) = sys::do_pipe()?;
        flush_stdio();
        let pid = sys::do_fork()?;
        if pid == 0 {
            sys::do_close(read_fd);
            let _ = sys::do_dup2(write_fd, 1);
            sys::do_close(write_fd);
            reset_child_signals();
            // The capture subshell is not interactive: its pipelines
            // must not tcsetpgrp or steal the terminal.
            self.interactive = false;
            let status = self.run_list(&list).unwrap_or(1);
            flush_stdio();
            sys::do_exit(status);
        }
        sys::do_close(write_fd);
        let mut out = Vec::new();
        {
            let mut f = unsafe { std::fs::File::from_raw_fd(read_fd) };
            let _ = f.read_to_end(&mut out);
        }
        let _ = sys::wait_for(pid);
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
            if self.exit_requested.is_some() {
                break;
            }
        }
        Ok(status)
    }

    fn run_and_or(&mut self, ao: &crate::parser::AndOr) -> io::Result<i32> {
        let mut status = self.run_pipeline(&ao.first)?;
        for (op, pipe) in &ao.rest {
            match op {
                LogicOp::And if status == 0 => status = self.run_pipeline(pipe)?,
                LogicOp::Or if status != 0 => status = self.run_pipeline(pipe)?,
                _ => {}
            }
            if self.exit_requested.is_some() {
                break;
            }
        }
        Ok(status)
    }

    fn run_pipeline(&mut self, p: &Pipeline) -> io::Result<i32> {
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

    /// Run a lone command: builtins in-process, everything else forked.
    fn run_command_single(&mut self, cmd: &Command) -> io::Result<i32> {
        match &cmd.kind {
            CommandKind::Simple { assignments, argv } => {
                // Assignments: expand values (no splitting/globbing).
                let mut expanded_assignments = Vec::new();
                for (name, word) in assignments {
                    let value = self.expand_single(word)?;
                    expanded_assignments.push((name.clone(), value));
                }
                if argv.is_empty() {
                    // Assignment-only command: set variables, apply
                    // redirects in this shell (side effects persist,
                    // e.g. `>file` truncates it).
                    for (name, value) in &expanded_assignments {
                        if let Err(e) = self.set_var(name, value, false) {
                            eprint(&e);
                            return Ok(1);
                        }
                    }
                    let resolved = resolve_redirects(self, &cmd.redirects)?;
                    let status = match apply_in_process(&resolved) {
                        Ok(guard) => {
                            drop(guard);
                            0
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
                    args.extend(self.expand_word(w)?);
                }
                if args.is_empty() {
                    eprint("command not found");
                    return Ok(127);
                }
                let name = args[0].clone();
                let is_exec_builtin = name == "exec" && args.len() > 1;
                if is_builtin(&name) && !(name == "env" && args.len() > 1) {
                    // Builtin in-process, with redirects applied and
                    // restored afterwards (except `exec`, which keeps
                    // them — the process image is replaced anyway).
                    let resolved = resolve_redirects(self, &cmd.redirects)?;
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
                )?;
                self.wait_pipeline(&[pid], pid, &name)
            }
            CommandKind::Subshell(inner) => {
                let pid = self.spawn(cmd, None, None, 0, None)?;
                let _ = inner;
                self.wait_pipeline(&[pid], pid, "(subshell)")
            }
            CommandKind::Group(inner) => {
                let resolved = resolve_redirects(self, &cmd.redirects)?;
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
        }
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
        // Resolve everything in the parent: expansions run once.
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
                }
            }
            CommandKind::Subshell(inner) => PreparedCommand::List(inner.clone()),
            CommandKind::Group(inner) => PreparedCommand::List(inner.clone()),
        };
        let interactive = self.interactive;
        flush_stdio();
        let pid = sys::do_fork()?;
        if pid == 0 {
            // ---- child ----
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

    /// Fork a lone external command (no pipes). Used by
    /// `run_command_single` so the simple path stays readable.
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
    ) -> io::Result<i32> {
        let resolved_redirects = resolve_redirects(self, redirects)?;
        let prepared = PreparedCommand::Simple {
            args: args.to_vec(),
            assignments: assignments.to_vec(),
        };
        let interactive = self.interactive;
        let _ = name;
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
            PreparedCommand::Simple { args, assignments } => {
                let name = args[0].clone();
                // `env` with arguments is the external env, not the
                // no-args builtin.
                if is_builtin(&name) && !(name == "env" && args.len() > 1) {
                    // Temporary assignments apply to this builtin.
                    for (n, v) in &assignments {
                        let _ = self.set_var(n, v, true);
                    }
                    let status = run_builtin(self, &name, &args[1..]).unwrap_or(1);
                    flush_stdio();
                    sys::do_exit(status);
                }
                let status = self.exec_external(&name, &args, &assignments);
                flush_stdio();
                sys::do_exit(status);
            }
            PreparedCommand::List(list) => {
                let status = self.run_list(&list).unwrap_or(1);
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
            Some(path) => {
                let env = self.child_env();
                match sys::do_execve(&path, args, &env) {
                    Ok(()) => unreachable!(),
                    Err(e) => {
                        let code = if e.raw_os_error() == Some(sys::EACCES) {
                            eprint(&format!("{name}: Permission denied"));
                            126
                        } else {
                            eprint(&format!("{name}: {e}"));
                            127
                        };
                        code
                    }
                }
            }
            None => {
                eprint(&format!("{name}: command not found"));
                127
            }
        }
    }

    /// Resolve a command name to an executable path (PATH search).
    /// Returns `None` when it does not exist or is not executable.
    pub fn resolve_command(&self, name: &str) -> Option<String> {
        if name.contains('/') {
            if sys::is_executable(name) {
                return Some(name.to_string());
            }
            return None;
        }
        let path = self.get_var("PATH").cloned().unwrap_or_default();
        for dir in path.split(':') {
            let dir = if dir.is_empty() { "." } else { dir };
            let candidate = format!("{dir}/{name}");
            if sys::is_executable(&candidate) {
                return Some(candidate);
            }
        }
        None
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
            let status = self.run_and_or(ao).unwrap_or(1);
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
    },
    List(Box<List>),
}
