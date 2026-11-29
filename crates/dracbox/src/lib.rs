//! `dracbox`: a minimal sandbox wrapper (Phase 7 M6, design §8).
//!
//! Runs one command inside fresh user / mount / PID / IPC / UTS
//! namespaces (plus a network namespace with `--net=none`), under a
//! default-deny seccomp filter, with `PR_SET_NO_NEW_PRIVS` and
//! optional rlimits. No setuid anywhere: the sandbox is built on an
//! unprivileged user namespace (inner uid 0 maps to the invoking
//! user's outer uid), so it works for any user on a kernel with
//! `CONFIG_USER_NS=y`.
//!
//! Setup order (design §8: user ns first, then mount/pid):
//!   1. `dracbox` forks a supervisor child, with two pipes for
//!      synchronisation.
//!   2. The child `unshare(CLONE_NEWUSER)` and signals the parent
//!      over the ready pipe; the PARENT writes `deny` to
//!      `/proc/<child>/setgroups` and maps inner 0 to the invoking
//!      user's outer uid/gid in the child's `uid_map`/`gid_map`,
//!      then signals go. The parent must write the maps — a
//!      process writing its OWN `setgroups` is refused EPERM on
//!      the target kernel (proven on the VPS; see
//!      [`map_child_root`]).
//!   3. The child `unshare`s mount/UTS/IPC/PID (+ net with
//!      `--net=none`), then forks the sandboxed init: the grandchild
//!      is PID 1 in the new PID namespace, so when it exits the
//!      kernel kills everything left in the namespace.
//!   4. The grandchild makes mounts private, mounts a fresh `/proc`
//!      (`hidepid=2`) and a minimal `/dev` (tmpfs + the standard
//!      character nodes), sets the hostname to `dracbox`, and —
//!      with `--ro-root` — bind-remounts `/` read-only *after* the
//!      `/proc` + `/dev` mounts (a read-only `/` cannot take new
//!      mounts underneath it).
//!   5. Rlimits, `PR_SET_NO_NEW_PRIVS`, seccomp filter, `execvp`.
//!   6. The supervisor `waitpid`s the init and exits with its
//!      status; `dracbox` propagates it (exit code, or 128+signal).
//!
//! What v1 does NOT do (documented limits, not bugs):
//!   - No `/dev/pts`: interactive programs needing a pty will fail
//!     inside the sandbox. No `--clean-env`: the command inherits
//!     the caller's environment (same user, so no new disclosure).
//!   - `clone3`, `openat2`, `io_uring_*` and the `setuid` family
//!     are denied by the filter (see `seccomp.rs`); a program that
//!     needs one dies with SIGSYS instead of escaping.
//!   - The audit record is best-effort: a broken audit log is
//!     reported on stderr and never blocks the run.

pub mod seccomp;
pub mod sys;

use std::io;
use sys::*;

/// Sandbox configuration (v1 CLI surface, design §8).
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Put the sandbox in a fresh network namespace with no
    /// interfaces up (loopback stays down): no network at all.
    pub net_none: bool,
    /// Bind-remount `/` read-only after the `/proc` + `/dev` mounts.
    pub ro_root: bool,
    /// `RLIMIT_AS` in MiB (0 = unset).
    pub mem_mb: u64,
    /// `RLIMIT_CPU` in seconds (0 = unset).
    pub cpu_sec: u64,
    /// `RLIMIT_NOFILE` (0 = unset).
    pub nofile: u64,
    /// Command + arguments to run inside the sandbox.
    pub command: Vec<String>,
}

/// Outcome of a sandboxed run, as observed by the parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The command exited normally with this code.
    Exited(i32),
    /// The command was killed by this signal.
    Signaled(i32),
}

impl Outcome {
    /// Shell-style exit status: the code, or 128+signal.
    pub fn exit_status(self) -> i32 {
        match self {
            Outcome::Exited(code) => code,
            Outcome::Signaled(sig) => 128 + sig,
        }
    }
}

/// Map inner uid/gid 0 to the invoking user's outer uid/gid.
///
/// The PARENT writes the child's maps (`/proc/<pid>/setgroups`,
/// `/proc/<pid>/uid_map`, `/proc/<pid>/gid_map`) after the child
/// has `unshare`d a user namespace and signalled readiness over
/// the pipe — this is the bwrap/util-linux pattern, and it is the
/// ONLY pattern that works on the target: a process writing its
/// OWN `/proc/self/setgroups` is refused EPERM (proven on the VPS,
/// Ubuntu 22.04, uid 1001: `echo deny > /proc/self/setgroups`
/// fails "Permission denied", and the uid/gid_map writes then fail
/// too), while the parent writing the child's files succeeds
/// (`unshare --map-root-user` works there). The kernel lets the
/// parent write a single-extent map for the child's own uid/gid;
/// `setgroups` must be denied first or the `gid_map` write is
/// refused.
fn map_child_root(pid: pid_t) -> io::Result<()> {
    let uid = do_getuid();
    let gid = do_getgid();
    write_file(&format!("/proc/{pid}/setgroups"), b"deny")?;
    write_file(
        &format!("/proc/{pid}/uid_map"),
        format!("0 {uid} 1").as_bytes(),
    )?;
    write_file(
        &format!("/proc/{pid}/gid_map"),
        format!("0 {gid} 1").as_bytes(),
    )?;
    Ok(())
}

/// Minimal `/dev` on a tmpfs: the standard character nodes plus
/// `/dev/fd` and the stdio symlinks. Created inside the new mount
/// namespace, so the host `/dev` is untouched.
///
/// The nodes are **bind-mounted** from the host's `/dev`, not
/// created with `mknod`: Ubuntu's AppArmor userns mediation refuses
/// `mknod` in an unprivileged user namespace (proven on the VPS:
/// `mknod /dev/null` fails EPERM as mapped root, while the
/// bind-mount dance below succeeds and yields the same char
/// devices). Each host node is first bound to a staging file under
/// `/tmp/.dracbox-dev`, then bound from there onto the fresh tmpfs
/// `/dev`; the staging binds are unmounted and the staging files
/// removed afterwards, so no host device stays visible outside
/// `/dev`. The host nodes keep their own modes (null/zero/full/
/// random/urandom/tty are 0666; console is 0600 root, so it may
/// not be openable inside — best-effort, like tty).
fn setup_dev() -> io::Result<()> {
    const STAGING: &str = "/tmp/.dracbox-dev";
    // Required nodes (fail the setup if the host lacks one);
    // tty/console are best-effort (a host without a controlling
    // terminal has no /dev/tty; the sandbox's stdio comes from the
    // parent's fds, not from these nodes).
    const REQUIRED: &[&str] = &["null", "zero", "full", "random", "urandom"];
    const BEST_EFFORT: &[&str] = &["tty", "console"];
    std::fs::create_dir_all(STAGING)?;
    let mut staged: Vec<String> = Vec::new();
    // Stage 1: bind each host node to a staging file. (Binding the
    // whole /dev at once fails — it carries locked submounts — so
    // each node is staged individually.)
    for name in REQUIRED.iter().chain(BEST_EFFORT.iter()) {
        let host = format!("/dev/{name}");
        let stage = format!("{STAGING}/{name}");
        if !std::path::Path::new(&host).exists() {
            if REQUIRED.contains(name) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("host device {host} is missing"),
                ));
            }
            continue;
        }
        std::fs::File::create(&stage)?;
        if let Err(e) = do_mount(Some(&host), &stage, None, MS_BIND, None) {
            let _ = std::fs::remove_file(&stage);
            if REQUIRED.contains(name) {
                return Err(e);
            }
            continue;
        }
        staged.push(name.to_string());
    }
    let finish = |staged: &[String]| {
        for name in staged {
            let stage = format!("{STAGING}/{name}");
            let _ = do_umount2(&stage);
            let _ = std::fs::remove_file(&stage);
        }
        let _ = std::fs::remove_dir(STAGING);
    };
    // Stage 2: fresh tmpfs over /dev, then bind the staged nodes
    // onto it.
    let result = (|| -> io::Result<()> {
        do_mount(
            Some("tmpfs"),
            "/dev",
            Some("tmpfs"),
            MS_NOSUID | MS_NOEXEC,
            Some("mode=0755,size=1M"),
        )?;
        for name in &staged {
            let stage = format!("{STAGING}/{name}");
            let target = format!("/dev/{name}");
            std::fs::File::create(&target)?;
            do_mount(Some(&stage), &target, None, MS_BIND, None)?;
        }
        Ok(())
    })();
    finish(&staged);
    result?;
    // /dev/fd -> /proc/self/fd; stdio symlinks; no /dev/ptmx in v1
    // (no devpts instance — a program needing a pty fails cleanly).
    do_symlink("/proc/self/fd", "/dev/fd")?;
    do_symlink("/proc/self/fd/0", "/dev/stdin")?;
    do_symlink("/proc/self/fd/1", "/dev/stdout")?;
    do_symlink("/proc/self/fd/2", "/dev/stderr")?;
    Ok(())
}

/// Mount setup for the sandboxed init (runs as PID 1 in the new PID
/// namespace, with full capabilities in the new user namespace).
fn setup_mounts(cfg: &Config) -> io::Result<()> {
    make_root_private()?;
    // Fresh /proc for the new PID namespace; hidepid=2 hides other
    // users' processes (defense in depth — the PID ns already hides
    // everything outside it).
    do_mount(
        Some("proc"),
        "/proc",
        Some("proc"),
        MS_NOSUID | MS_NODEV | MS_NOEXEC,
        Some("hidepid=2"),
    )?;
    setup_dev()?;
    // The hostname lives in the new UTS namespace.
    do_sethostname("dracbox")?;
    if cfg.ro_root {
        // Remount / read-only directly. There is deliberately NO
        // self-bind first (`mount("/", "/", MS_BIND)`): `/` is
        // already a mount point, so the bind-remount applies to it
        // as-is — and the self-bind FAILS EINVAL on this kernel
        // (proven on the VPS with `unshare -Urm`: `mount --bind
        // / /` errors, while `mount -o remount,ro,bind /` then
        // succeeds and the fs goes read-only). The first M6 cut
        // did the bind first, so every --ro-root setup died EINVAL
        // and the e2e's write-failure checks passed vacuously
        // (dracbox exits 1 before running anything — see the §D
        // positive check that now pins the sandbox really ran).
        // This must come after /proc + /dev: remounting / read-only
        // first would refuse the mounts underneath it.
        do_mount(Some("/"), "/", None, MS_BIND | MS_REMOUNT | MS_RDONLY, None)?;
    }
    Ok(())
}

/// Rlimits from the config (only the ones the caller set).
fn setup_rlimits(cfg: &Config) -> io::Result<()> {
    if cfg.mem_mb > 0 {
        set_rlimit(RLIMIT_AS, cfg.mem_mb * 1024 * 1024)?;
    }
    if cfg.cpu_sec > 0 {
        set_rlimit(RLIMIT_CPU, cfg.cpu_sec)?;
    }
    if cfg.nofile > 0 {
        set_rlimit(RLIMIT_NOFILE, cfg.nofile)?;
    }
    Ok(())
}

/// The sandboxed init: mounts, rlimits, no-new-privs, seccomp, exec.
/// Never returns on success; on setup failure exits 1 after writing
/// the reason to stderr (the supervisor propagates the exit code).
fn sandboxed_init(cfg: &Config) -> ! {
    let fail = |e: io::Error| -> ! {
        eprintln!("dracbox: sandbox setup failed: {e}");
        do_exit(1);
    };
    if let Err(e) = setup_mounts(cfg) {
        fail(e);
    }
    if let Err(e) = setup_rlimits(cfg) {
        fail(e);
    }
    if let Err(e) = set_no_new_privs() {
        fail(e);
    }
    // Name the init so `ps` inside the sandbox reads sensibly.
    let _ = set_process_name("dracbox-init");
    let filter = seccomp::build_filter();
    if let Err(e) = install_seccomp_filter(&filter) {
        fail(e);
    }
    // The filter is live from here: only the exec below may run.
    let argv = &cfg.command;
    match do_execvp(&argv[0], argv) {
        Ok(()) => do_exit(0), // unreachable: exec only returns on error
        Err(e) => {
            eprintln!("dracbox: exec {}: {e}", argv[0]);
            do_exit(127);
        }
    }
}

/// Supervisor: creates the namespaces, forks the sandboxed init,
/// waits for it, and exits with its status.
///
/// `ready_w` / `go_r` are the synchronisation pipe ends: after
/// `unshare(CLONE_NEWUSER)` the supervisor writes one byte to
/// `ready_w` and blocks reading `go_r` until the parent has written
/// the uid/gid maps — only then does it hold capabilities in the new
/// user namespace and may create the remaining namespaces. If the
/// parent closes `go_r` without writing, the read returns EOF and
/// the supervisor exits 1 instead of hanging.
fn supervisor(cfg: &Config, ready_w: i32, go_r: i32) -> ! {
    let fail = |e: io::Error| -> ! {
        eprintln!("dracbox: namespace setup failed: {e}");
        do_exit(1);
    };
    if let Err(e) = do_unshare(CLONE_NEWUSER) {
        fail(e);
    }
    if let Err(e) = write_one(ready_w, b'U') {
        fail(e);
    }
    do_close(ready_w);
    match read_one(go_r) {
        Ok(Some(b'G')) => {}
        Ok(_) => {
            eprintln!("dracbox: parent closed the map pipe without writing the maps");
            do_exit(1);
        }
        Err(e) => fail(e),
    }
    do_close(go_r);
    let mut flags = CLONE_NEWNS | CLONE_NEWUTS | CLONE_NEWIPC | CLONE_NEWPID;
    if cfg.net_none {
        flags |= CLONE_NEWNET;
    }
    if let Err(e) = do_unshare(flags) {
        fail(e);
    }
    // The next fork is PID 1 in the new PID namespace.
    match do_fork() {
        Ok(0) => sandboxed_init(cfg),
        Ok(pid) => match wait_for(pid) {
            Ok(status) => {
                if exited(status) {
                    do_exit(exit_code(status));
                } else if signaled(status) {
                    do_exit(128 + term_signal(status));
                } else {
                    do_exit(1);
                }
            }
            Err(e) => {
                eprintln!("dracbox: waitpid: {e}");
                do_exit(1);
            }
        },
        Err(e) => fail(e),
    }
}

/// Run `cfg.command` in the sandbox; returns the command's outcome.
///
/// The caller (the `dracbox` binary) audits the run and maps the
/// outcome to a process exit status.
pub fn run(cfg: &Config) -> io::Result<Outcome> {
    if cfg.command.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no command given (usage: dracbox [--net=none] [--ro-root] -- <cmd...>)",
        ));
    }
    let (ready_r, ready_w) = do_pipe()?;
    let (go_r, go_w) = do_pipe()?;
    match do_fork() {
        Ok(0) => {
            do_close(ready_r);
            do_close(go_w);
            supervisor(cfg, ready_w, go_r)
        }
        Ok(pid) => {
            do_close(ready_w);
            do_close(go_r);
            // Wait for the supervisor to create its user namespace,
            // then write the maps and release it. A failure here
            // must release the supervisor (closing go_w makes its
            // read return EOF) and report the map error, not hang.
            let mapped = (|| -> io::Result<()> {
                match read_one(ready_r)? {
                    Some(b'U') => {}
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::Other,
                            "supervisor exited before creating its user namespace",
                        ));
                    }
                }
                do_close(ready_r);
                map_child_root(pid)?;
                write_one(go_w, b'G')?;
                do_close(go_w);
                Ok(())
            })();
            if let Err(e) = mapped {
                do_close(go_w);
                let _ = wait_for(pid);
                return Err(e);
            }
            let status = wait_for(pid)?;
            if exited(status) {
                Ok(Outcome::Exited(exit_code(status)))
            } else if signaled(status) {
                Ok(Outcome::Signaled(term_signal(status)))
            } else {
                Ok(Outcome::Exited(1))
            }
        }
        Err(e) => Err(e),
    }
}

/// Audit detail for a run: flags only, never the full argv (argv can
/// carry secrets — a password on a command line must never land in
/// the audit log).
pub fn audit_detail(cfg: &Config) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if cfg.net_none {
        parts.push("net=none");
    }
    if cfg.ro_root {
        parts.push("ro-root");
    }
    if cfg.mem_mb > 0 {
        parts.push("mem-mb");
    }
    if cfg.cpu_sec > 0 {
        parts.push("cpu-sec");
    }
    if cfg.nofile > 0 {
        parts.push("nofile");
    }
    if parts.is_empty() {
        "default".to_string()
    } else {
        parts.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_exit_status() {
        assert_eq!(Outcome::Exited(0).exit_status(), 0);
        assert_eq!(Outcome::Exited(3).exit_status(), 3);
        assert_eq!(Outcome::Signaled(9).exit_status(), 137);
        assert_eq!(Outcome::Signaled(31).exit_status(), 159);
    }

    #[test]
    fn audit_detail_never_contains_argv() {
        let cfg = Config {
            net_none: true,
            ro_root: true,
            command: vec![
                "sh".to_string(),
                "-c".to_string(),
                "curl -u user:hunter2 example.com".to_string(),
            ],
            ..Default::default()
        };
        let detail = audit_detail(&cfg);
        assert!(!detail.contains("hunter2"));
        assert!(!detail.contains("curl"));
        assert_eq!(detail, "net=none,ro-root");
        let plain = Config {
            command: vec!["true".to_string()],
            ..Default::default()
        };
        assert_eq!(audit_detail(&plain), "default");
    }

    #[test]
    fn run_rejects_empty_command() {
        let cfg = Config::default();
        assert!(run(&cfg).is_err());
    }

    /// Live: install the filter in a forked child and prove an
    /// allowed syscall works while a denied one kills the child
    /// with SIGSYS. The child is a separate process, so the filter
    /// never touches the test runner. The child writes one byte to
    /// a pipe after getpid() and the parent must receive it BEFORE
    /// asserting the mount kill — without that proof the test
    /// passes vacuously if getpid itself dies (the first M6 cut
    /// returned the syscall number as the action, killing every
    /// syscall, and the child still died SIGSYS, just at getpid).
    #[test]
    fn seccomp_filter_live_in_forked_child() {
        let (pipe_r, pipe_w) = do_pipe().expect("pipe");
        let pid = do_fork().expect("fork");
        if pid == 0 {
            do_close(pipe_r);
            // Unprivileged filter install needs no_new_privs (or
            // CAP_SYS_ADMIN): without it the kernel refuses the
            // install with EPERM. The VPS runs these tests as uid
            // 1001, so the test sets it, exactly like the
            // sandboxed init does.
            set_no_new_privs().expect("no_new_privs");
            let filter = seccomp::build_filter();
            install_seccomp_filter(&filter).expect("install filter");
            let _ = do_getpid();
            // Allowed syscall survived the filter: prove it.
            write_one(pipe_w, b'G').expect("pipe write");
            do_close(pipe_w);
            // Denied syscall: mount is not in the allowlist
            // (165 on x86_64, 40 on aarch64, 21 on i386 and arm).
            // This must kill us with SIGSYS; reaching the exit
            // below means the filter failed.
            let r = do_mount(Some("proc"), "/tmp", Some("proc"), 0, None);
            let _ = r;
            do_exit(42);
        }
        do_close(pipe_w);
        let proof = read_one(pipe_r).expect("pipe read");
        do_close(pipe_r);
        assert_eq!(
            proof,
            Some(b'G'),
            "allowed getpid() must survive the filter (no pipe byte: the filter killed it)"
        );
        let status = wait_for(pid).expect("waitpid");
        assert!(
            signaled(status),
            "denied mount() should have killed the child, status={status}"
        );
        assert_eq!(term_signal(status), SIGSYS, "expected SIGSYS");
    }

    /// Live: the full `run()` flow — parent-written uid/gid maps,
    /// fresh namespaces, seccomp — proves the sandboxed command
    /// sees itself as inner uid 0 and as PID 1. The exit code is
    /// the proof (no stdout capture: `run` returns the outcome).
    /// `/bin/sh` here is the host shell; it runs under the filter
    /// in the sandbox.
    ///
    /// Ignored locally: this dev VM runs nested in a user namespace
    /// under an outer seccomp filter, which refuses the `/proc`
    /// mount even in a fresh PID namespace (proven by CLI probe).
    /// The VPS e2e (`build/phase7/m6-dracbox-e2e.sh`) is the
    /// arbiter — the identical namespace shape mounts `/proc`
    /// fine there.
    #[test]
    #[ignore]
    fn run_sees_inner_root_and_pid_one() {
        let cfg = Config {
            command: vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                "test \"$(id -u)\" = 0 && test \"$$\" = 1".to_string(),
            ],
            ..Default::default()
        };
        assert_eq!(run(&cfg).expect("run failed"), Outcome::Exited(0));
    }

    /// Live: `--ro-root` makes a write to `/` fail inside the
    /// sandbox (the command exits non-zero), and `--net=none`
    /// leaves no network interface but loopback in `/proc/net/dev`.
    /// The positive check comes FIRST: a bare write-failure
    /// assertion is vacuous — a setup failure also exits 1 (the
    /// first M6 cut's self-bind EINVAL passed this test that way).
    /// Ignored locally for the same reason as
    /// `run_sees_inner_root_and_pid_one` (outer seccomp filter
    /// refuses the `/proc` mount); the VPS e2e is the arbiter.
    #[test]
    #[ignore]
    fn run_ro_root_and_net_none() {
        let cfg = Config {
            ro_root: true,
            command: vec!["/bin/true".to_string()],
            ..Default::default()
        };
        assert_eq!(
            run(&cfg).expect("run failed"),
            Outcome::Exited(0),
            "a command must actually run under --ro-root (setup failure also exits 1)"
        );
        let cfg = Config {
            ro_root: true,
            command: vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                "echo x > /dracbox-ro-probe 2>/dev/null".to_string(),
            ],
            ..Default::default()
        };
        assert_eq!(run(&cfg).expect("run failed"), Outcome::Exited(1));
        assert!(
            !std::path::Path::new("/dracbox-ro-probe").exists(),
            "the probe file must not exist on the host"
        );
        let cfg = Config {
            net_none: true,
            command: vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                "test \"$(grep -c eth /proc/net/dev)\" = 0".to_string(),
            ],
            ..Default::default()
        };
        assert_eq!(run(&cfg).expect("run failed"), Outcome::Exited(0));
    }
}
