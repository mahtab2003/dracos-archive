//! dracinit — dracOS PID 1 (Phase 2).
//!
//! Boot: mount /proc + /sys + /dev/pts (devpts — Phase 5 M4, for pty
//! allocation) + tmpfs on /run with /var/run -> /run (Phase 5 M5 —
//! wpa_supplicant's ctrl_interface lives under /var/run), create the
//! essential static `/dev` nodes (Phase 9 M5 — `/dev/null` must exist
//! before the first `Command` spawn, or every spawn fails ENOENT),
//! read the kernel cmdline, load unit files from
//! `/etc/dracinit/services/`, start the target's services in dependency
//! order, then supervise them until a shutdown signal arrives.
//!
//! Runtime control (Phase 8 M7): a root-only Unix socket at
//! `/run/dracinit.sock` (`dracinit::control`) accepts START / STOP /
//! RESTART / STATUS / LOCK from `dracinit ctl` and from the settings
//! TUI. See `control.rs` for the protocol and the auth model.
//!
//! Lock trigger (Phase 11 M5 step 3): `dracinit ctl lock [user]`,
//! the idle timer (no input for `LOCK_IDLE_SECS`, fed by the
//! compositor's `/run/dracwm/last-input`) and SIGUSR1 (suspend
//! imminent) all start `draclock.service` for the session user.
//! After a graphical session ends (logout) the greeter re-spawns,
//! so the login screen returns instead of a dead console.
//!
//! Refuses to run as anything but PID 1 (exit 2 otherwise). Long-running
//! services are forked into their own sessions and reaped with
//! `waitpid(-1, WNOHANG)`; restart policy and rate-limiting are applied in
//! the main loop. Shutdown (SIGTERM → power off, SIGINT → reboot) stops
//! services in reverse start order, syncs, and calls `reboot(2)`.

use dracaccount::{parse_group, parse_passwd};
use dracinit::cmdline::read_cmdline;
use dracinit::control;
use dracinit::sys::*;
use dracinit::unit::{boot_order, parse_unit, Output, RestartPolicy, ServiceType, Unit};
use draclog::{Level, Logger};
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

const SERVICES_DIR: &str = "/etc/dracinit/services";
const LOG_FILE: &str = "/run/draclog/dracinit.log";
const CONSOLE: &str = "/dev/console";
const RESCUE_SHELL: &str = "/bin/sh";
/// Fallback when /bin/sh is absent — e.g. after a failed root switch
/// PID 1 is chrooted in the new root, which may carry only dracsh.
const RESCUE_SHELL_FALLBACK: &str = "/bin/dracsh";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where dracinit looks for the package tool (Phase 6 M5).
const DRACPKG_PATHS: [&str; 2] = ["/usr/bin/dracpkg", "/usr/sbin/dracpkg"];

/// Run `dracpkg sysupgrade <arg>` once, best effort. Returns
/// `(ran, output)`: `ran` is false when the binary is absent or
/// could not be started, and the combined stdout+stderr is
/// returned either way. Callers log the outcome; a failure must
/// never fail the boot — the marker and backup stay in place for
/// the operator. `bin` is a parameter (rather than the constant)
/// so host tests can point at a fake script.
fn run_sysupgrade_at(bin: &Path, arg: &str) -> (bool, String) {
    let out = match std::process::Command::new(bin)
        .args(["sysupgrade", arg])
        .output()
    {
        Ok(o) => o,
        Err(e) => return (false, format!("cannot run {bin:?}: {e}")),
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    (out.status.success(), text.trim().to_string())
}

/// Phase 6 M5 — sysupgrade boot check, run once before services
/// start: rolls back an upgrade cut off mid-apply, counts an
/// unconfirmed boot, rolls back past the limit. Skipped silently
/// when dracpkg is not installed on the image.
fn sysupgrade_boot_check(log: &Logger) {
    for cand in DRACPKG_PATHS {
        let bin = Path::new(cand);
        if !bin.is_file() {
            continue;
        }
        let (ok, out) = run_sysupgrade_at(bin, "--boot-check");
        if ok {
            log.info("dracinit", &format!("sysupgrade boot-check: {out}"));
        } else {
            log.warn(
                "dracinit",
                &format!("sysupgrade boot-check failed ({out}) — continuing boot"),
            );
        }
        return;
    }
}

/// Phase 6 M5 — mark a pending sysupgrade's boot good, run once
/// after all services started (multi-user reached). Skipped
/// silently when dracpkg is not installed.
fn sysupgrade_confirm_boot(log: &Logger) {
    for cand in DRACPKG_PATHS {
        let bin = Path::new(cand);
        if !bin.is_file() {
            continue;
        }
        let (ok, out) = run_sysupgrade_at(bin, "--confirm-boot");
        if ok {
            log.info("dracinit", &format!("sysupgrade confirm-boot: {out}"));
        } else {
            log.warn(
                "dracinit",
                &format!("sysupgrade confirm-boot failed ({out}) — marker kept"),
            );
        }
        return;
    }
}

/// Set by the SIGTERM handler: shut down and power off.
static SHUTDOWN_POWEROFF: AtomicBool = AtomicBool::new(false);
/// Set by the SIGINT handler: shut down and reboot.
static SHUTDOWN_REBOOT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigterm(_sig: i32) {
    SHUTDOWN_POWEROFF.store(true, Ordering::SeqCst);
}

extern "C" fn on_sigint(_sig: i32) {
    SHUTDOWN_REBOOT.store(true, Ordering::SeqCst);
}

/// Set by the SIGUSR1 handler: a suspend is imminent — lock the
/// running session before the machine sleeps (Phase 11 M5 step 3).
static SUSPEND_LOCK: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigusr1(_sig: i32) {
    SUSPEND_LOCK.store(true, Ordering::SeqCst);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Long-running service, currently up.
    Running,
    /// Restart scheduled at this instant.
    RestartPending,
    /// Gave up (restart rate limit) or failed to start.
    Failed,
    /// Finished (oneshot success) or stopped during shutdown.
    Done,
}

struct RunningService {
    unit: Unit,
    state: State,
    pid: Option<pid_t>,
    /// Times of recent (re)starts, for the 5-in-60s rate limit.
    restarts: Vec<Instant>,
    restart_at: Option<Instant>,
    /// SIGTERM sent at this instant; SIGKILL follows after TimeoutStopSec.
    stop_sent_at: Option<Instant>,
    /// A stop was requested (control channel or shutdown): when
    /// the child exits, do NOT apply the restart policy — the
    /// operator asked for it to stop. Set by `stop_service`,
    /// cleared by `start_service`.
    stopping: bool,
}

impl RunningService {
    fn new(unit: Unit) -> Self {
        RunningService {
            unit,
            state: State::Done,
            pid: None,
            restarts: Vec::new(),
            restart_at: None,
            stop_sent_at: None,
            stopping: false,
        }
    }

    fn name(&self) -> &str {
        &self.unit.name
    }
}

/// Accounts cache, read once at boot for User=/Group= resolution.
struct Accounts {
    passwd: HashMap<String, dracaccount::PasswdEntry>,
    group: HashMap<String, dracaccount::GroupEntry>,
}

fn load_accounts(log: &Logger) -> Accounts {
    let passwd = std::fs::read_to_string("/etc/passwd")
        .ok()
        .and_then(|t| parse_passwd(&t).ok())
        .map(|v| v.into_iter().map(|e| (e.name.clone(), e)).collect());
    let group = std::fs::read_to_string("/etc/group")
        .ok()
        .and_then(|t| parse_group(&t).ok())
        .map(|v| v.into_iter().map(|e| (e.name.clone(), e)).collect());
    if passwd.is_none() {
        log.warn(
            "dracinit",
            "/etc/passwd unreadable or malformed — User= will fail",
        );
    }
    if group.is_none() {
        log.warn(
            "dracinit",
            "/etc/group unreadable or malformed — Group= will fail",
        );
    }
    Accounts {
        passwd: passwd.unwrap_or_default(),
        group: group.unwrap_or_default(),
    }
}

/// Load every unit file in the services directory. Returns the units plus
/// parse warnings. A single bad file does not abort the boot — it is logged
/// and skipped — but a unit the target requires will still fail the boot
/// later, in `boot_order`.
fn load_all_units(log: &Logger) -> HashMap<String, Unit> {
    let mut units = HashMap::new();
    let dir = match std::fs::read_dir(SERVICES_DIR) {
        Ok(d) => d,
        Err(e) => {
            log.error("dracinit", &format!("cannot list {SERVICES_DIR}: {e}"));
            return units;
        }
    };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.ends_with(".service") || name.ends_with(".target")) {
            continue;
        }
        let path = entry.path();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                log.error("dracinit", &format!("cannot read {}: {e}", path.display()));
                continue;
            }
        };
        match parse_unit(&name, &text) {
            Ok((unit, warnings)) => {
                for w in warnings {
                    log.warn("dracinit", &w);
                }
                units.insert(name, unit);
            }
            Err(e) => {
                log.error("dracinit", &format!("ignoring bad unit file {name}: {e}"));
            }
        }
    }
    log.info(
        "dracinit",
        &format!("loaded {} unit file(s) from {SERVICES_DIR}", units.len()),
    );
    units
}

/// Build the child environment: the current environment with the unit's
/// `Environment=` entries applied on top (unit wins on conflict).
fn child_env(unit: &Unit) -> Vec<String> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    for (k, v) in &unit.service.as_ref().unwrap().environment {
        env.insert(k.clone(), v.clone());
    }
    env.into_iter().map(|(k, v)| format!("{k}={v}")).collect()
}

/// Fork + exec one service. Returns the child pid on success.
///
/// The child (single-threaded, about to exec) uses only async-signal-safe
/// calls: setsid, chdir, setgid/setuid, dup2, execve. On exec failure it
/// writes a one-line diagnostic to fd 2 and exits 127.
fn spawn(unit: &Unit, accounts: &Accounts, log: &Logger) -> Result<pid_t, String> {
    let svc = unit.service.as_ref().unwrap();
    if svc.exec_start.is_empty() {
        return Err("no ExecStart".to_string());
    }
    // Resolve User=/Group= before forking so the child never has to parse.
    let (uid, gid) = match (&svc.user, &svc.group) {
        (None, None) => (None, None),
        (Some(user), group) => {
            let entry = accounts
                .passwd
                .get(user)
                .ok_or_else(|| format!("unknown user '{user}' in User="))?;
            let gid = match group {
                Some(g) => accounts
                    .group
                    .get(g)
                    .map(|e| e.gid)
                    .ok_or_else(|| format!("unknown group '{g}' in Group="))?,
                None => entry.gid,
            };
            (Some(entry.uid), Some(gid))
        }
        (None, Some(g)) => {
            let gid = accounts
                .group
                .get(g)
                .map(|e| e.gid)
                .ok_or_else(|| format!("unknown group '{g}' in Group="))?;
            (None, Some(gid))
        }
    };
    let env = child_env(unit);
    let argv = svc.exec_start.clone();
    let workdir = svc.working_directory.clone();
    let output = svc.output;

    let pid = do_fork().map_err(|e| format!("fork failed: {e}"))?;
    if pid == 0 {
        // ---- child ----
        // Reset the signal dispositions inherited from PID 1 (see
        // default_signal): a service must die on SIGTERM like a normal
        // process, or stop_all's SIGTERM is a no-op and shutdown waits out
        // the full TimeoutStopSec per service.
        default_signal(SIGTERM);
        default_signal(SIGINT);
        default_signal(SIGHUP);
        default_signal(SIGPIPE);
        let _ = do_setsid();
        if let Some(dir) = &workdir {
            if do_chdir(dir).is_err() {
                let _ = write_all(2, format!("dracinit: cannot chdir to {dir}\n").as_bytes());
                do_exit(127);
            }
        }
        if let Some(g) = gid {
            if do_setgid(g).is_err() {
                let _ = write_all(2, b"dracinit: setgid failed\n");
                do_exit(127);
            }
        }
        if let Some(u) = uid {
            // Supplementary groups from /etc/group, resolved in the parent
            // is not possible here (no file access after fork is fine —
            // reading is safe); use initgroups for the named user.
            if let Some(user) = &svc.user {
                let _ = do_initgroups(user, gid.unwrap_or(0));
            }
            if do_setuid(u).is_err() {
                let _ = write_all(2, b"dracinit: setuid failed\n");
                do_exit(127);
            }
        }
        match output {
            Output::Journal => {
                if let Ok(fd) = open_append(LOG_FILE) {
                    let _ = do_dup2(fd, 1);
                    let _ = do_dup2(fd, 2);
                    if fd > 2 {
                        do_close(fd);
                    }
                }
                if let Ok(null) = open_devnull() {
                    let _ = do_dup2(null, 0);
                    if null > 2 {
                        do_close(null);
                    }
                }
            }
            Output::Console => {
                // stdin/stdout/stderr are already the console (PID 1 set
                // them up); nothing to do.
            }
            Output::Null => {
                if let Ok(null) = open_devnull() {
                    let _ = do_dup2(null, 0);
                    let _ = do_dup2(null, 1);
                    let _ = do_dup2(null, 2);
                    if null > 2 {
                        do_close(null);
                    }
                }
            }
        }
        match do_execve(&argv[0], &argv, &env) {
            Ok(()) => do_exit(0), // unreachable
            Err(e) => {
                let _ = write_all(
                    2,
                    format!("dracinit: exec {} failed: {e}\n", argv[0]).as_bytes(),
                );
                do_exit(127);
            }
        }
    }
    // ---- parent ----
    log.debug("dracinit", &format!("started {} (pid {pid})", unit.name));
    Ok(pid)
}

/// What a start attempt produced, for the control channel's reply.
enum StartResult {
    /// Long-running service up.
    Started(pid_t),
    /// Oneshot finished with exit 0.
    Finished,
    /// Could not start, with the reason.
    Failed(String),
}

/// Start one unit: `oneshot` runs synchronously and its exit status is
/// returned; `simple` is forked and supervised. A manual (control
/// channel) start clears the restart history — the operator asked
/// for it, so the rate limiter must not refuse a service that
/// failed five times an hour ago.
fn start_service(rs: &mut RunningService, accounts: &Accounts, log: &Logger) -> StartResult {
    let svc = rs.unit.service.as_ref().unwrap();
    rs.stopping = false;
    match spawn(&rs.unit, accounts, log) {
        Ok(pid) => {
            rs.pid = Some(pid);
            rs.restarts.push(Instant::now());
            if svc.kind == ServiceType::Oneshot {
                match wait_for(pid) {
                    Ok(status) => {
                        rs.pid = None;
                        if exited(status) && exit_code(status) == 0 {
                            log.info(
                                "dracinit",
                                &format!("{} finished (oneshot, exit 0)", rs.name()),
                            );
                            rs.state = State::Done;
                            StartResult::Finished
                        } else {
                            let why = describe_status(status);
                            log.error(
                                "dracinit",
                                &format!("{} failed (oneshot, {})", rs.name(), why),
                            );
                            rs.state = State::Failed;
                            StartResult::Failed(format!("oneshot {why}"))
                        }
                    }
                    Err(e) => {
                        log.error("dracinit", &format!("{} wait failed: {e}", rs.name()));
                        rs.state = State::Failed;
                        StartResult::Failed(format!("wait failed: {e}"))
                    }
                }
            } else {
                rs.state = State::Running;
                StartResult::Started(pid)
            }
        }
        Err(e) => {
            log.error("dracinit", &format!("cannot start {}: {e}", rs.name()));
            rs.state = State::Failed;
            StartResult::Failed(e)
        }
    }
}

fn describe_status(status: i32) -> String {
    if exited(status) {
        format!("exit {}", exit_code(status))
    } else if signaled(status) {
        format!("killed by signal {}", term_signal(status))
    } else {
        format!("status {status:#x}")
    }
}

/// Reap exited children and update service states. Returns true if any
/// service changed state.
fn reap(services: &mut [RunningService], log: &Logger) -> bool {
    let mut changed = false;
    loop {
        let reaped = match reap_one() {
            Ok(r) => r,
            Err(e) => {
                log.warn("dracinit", &format!("waitpid error: {e}"));
                break;
            }
        };
        let Some((pid, status)) = reaped else { break };
        changed = true;
        // A pid may belong to a service, or to a rescue shell / ExecStop
        // helper (already waited for synchronously — those never reach
        // here, but an orphan from a double-forking service could).
        if let Some(rs) = services.iter_mut().find(|s| s.pid == Some(pid)) {
            rs.pid = None;
            rs.stop_sent_at = None;
            let svc = rs.unit.service.as_ref().unwrap();
            let failed = !exited(status) || exit_code(status) != 0;
            // A stop was requested: the exit is the answer, not a
            // failure to restart from (without this, STOP of a
            // Restart=always service would be undone by the
            // supervisor a second later).
            if rs.stopping {
                log.info(
                    "dracinit",
                    &format!("{} stopped ({})", rs.name(), describe_status(status)),
                );
                rs.state = State::Done;
                rs.stopping = false;
            } else {
                match svc.restart {
                    RestartPolicy::Always => {
                        schedule_restart(rs, log, &format!("exited ({})", describe_status(status)));
                    }
                    RestartPolicy::OnFailure if failed => {
                        schedule_restart(rs, log, &format!("failed ({})", describe_status(status)));
                    }
                    _ => {
                        if failed {
                            log.error(
                                "dracinit",
                                &format!(
                                    "{} exited ({}) — Restart=no, not restarting",
                                    rs.name(),
                                    describe_status(status)
                                ),
                            );
                            rs.state = State::Failed;
                        } else {
                            log.info(
                                "dracinit",
                                &format!("{} exited cleanly (exit 0)", rs.name()),
                            );
                            rs.state = State::Done;
                        }
                    }
                }
            }
        } else {
            log.debug(
                "dracinit",
                &format!("reaped orphan pid {pid} ({})", describe_status(status)),
            );
        }
    }
    changed
}

/// Schedule a restart honouring the 5-restarts-in-60s rate limit.
fn schedule_restart(rs: &mut RunningService, log: &Logger, why: &str) {
    let now = Instant::now();
    rs.restarts
        .retain(|t| now.duration_since(*t) < Duration::from_secs(60));
    if rs.restarts.len() >= 5 {
        log.error(
            "dracinit",
            &format!(
                "{} {} — restart rate limit (5 in 60 s) reached, giving up",
                rs.name(),
                why
            ),
        );
        rs.state = State::Failed;
        return;
    }
    let delay = rs.unit.service.as_ref().unwrap().restart_sec;
    log.warn(
        "dracinit",
        &format!("{} {why} — restarting in {delay} s", rs.name()),
    );
    rs.restart_at = Some(now + Duration::from_secs(delay));
    rs.state = State::RestartPending;
}

/// Ensure the legacy runtime-state path `var_run` points at
/// `run_dir`: create the parent directory, link when missing,
/// replace a link that points elsewhere, and leave a real directory
/// alone (removing one could delete daemon state). Returns the
/// state found, for logging.
fn ensure_var_run_link(run_dir: &Path, var_run: &Path) -> io::Result<&'static str> {
    use std::os::unix::fs::symlink;
    if let Some(parent) = var_run.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::read_link(var_run) {
        Ok(target) if target == run_dir => Ok("already linked"),
        Ok(_) => {
            std::fs::remove_file(var_run)?;
            symlink(run_dir, var_run)?;
            Ok("relinked")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            symlink(run_dir, var_run)?;
            Ok("linked")
        }
        Err(_) => {
            // Not a symlink (a real directory, most likely) — leave
            // it alone; daemons can use it as-is.
            Ok("real directory present")
        }
    }
}

/// Hostname from `/etc/hostname` (Phase 9 M5, verify run 10): the
/// installer writes the file, but nothing ever called
/// sethostname(2), so `hostname` printed "(none)" on the installed
/// system while dracgetty's prompt read the same file and showed
/// "dracos" — the two disagreed. Pure: first line, trimmed.
fn parse_hostname_file(text: &str) -> Option<String> {
    let name = text.lines().next()?.trim();
    if name.is_empty() || name.len() > 64 {
        return None;
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return None;
    }
    if name.starts_with(['-', '.']) || name.ends_with(['-', '.']) {
        return None;
    }
    Some(name.to_string())
}

/// Set the kernel hostname from `/etc/hostname`. Best effort: a
/// missing or malformed file is logged, never fatal to the boot.
fn apply_hostname(log: &Logger) {
    match std::fs::read_to_string("/etc/hostname") {
        Ok(text) => match parse_hostname_file(&text) {
            Some(name) => match do_sethostname(&name) {
                Ok(()) => log.info("dracinit", &format!("hostname set to {name}")),
                Err(e) => log.error("dracinit", &format!("cannot set hostname {name}: {e}")),
            },
            None => log.warn("dracinit", "ignoring malformed /etc/hostname"),
        },
        Err(e) => log.warn("dracinit", &format!("cannot read /etc/hostname: {e}")),
    }
}

/// Mount a filesystem; EBUSY (already mounted) is fine, anything else is
/// an error.
fn mount_or_warn(log: &Logger, source: &str, target: &str, fstype: &str) {
    match do_mount(source, target, fstype, 0) {
        Ok(()) => log.info("dracinit", &format!("mounted {target} ({fstype})")),
        Err(e) if e.raw_os_error() == Some(16) => {
            log.debug("dracinit", &format!("{target} already mounted"));
        }
        Err(e) => log.error("dracinit", &format!("cannot mount {target}: {e}")),
    }
}

/// Rescue mode: a root shell on the console. When it exits, power off.
fn rescue_shell(log: &Logger) -> ! {
    log.error(
        "dracinit",
        "entering rescue mode — type 'exit' to power off",
    );
    let _ = write_all(
        2,
        b"\ndracOS rescue shell (PID 1 failed to boot normally)\n",
    );
    match do_fork() {
        Ok(0) => {
            // Same reset as a spawned service: the rescue shell must get
            // default signal behaviour (Ctrl-C interrupts, SIGTERM kills).
            default_signal(SIGTERM);
            default_signal(SIGINT);
            default_signal(SIGHUP);
            default_signal(SIGPIPE);
            let env = vec!["PATH=/usr/sbin:/usr/bin:/sbin:/bin".to_string()];
            // /bin/sh first; /bin/dracsh as the fallback. After a
            // failed root switch PID 1 is already chrooted in the
            // new root, so the name resolves there — and an installed
            // root may carry only /bin/dracsh (Phase 9 M5 verify run
            // 7: the installed /bin held no sh, so the lone exec
            // failed ENOENT and the shell exited ~180 ms after entry,
            // powering the machine off before any diagnosis could
            // run). A total failure is logged loudly, never silent:
            // the old code exited 127 with no message at all.
            for shell in [RESCUE_SHELL, RESCUE_SHELL_FALLBACK] {
                let argv = vec![shell.to_string()];
                match do_execve(shell, &argv, &env) {
                    Ok(()) => do_exit(0),
                    Err(e) => {
                        let _ = write_all(
                            2,
                            format!("dracinit: rescue shell exec {shell} failed: {e}\n").as_bytes(),
                        );
                    }
                }
            }
            do_exit(127);
        }
        Ok(pid) => {
            let _ = wait_for(pid);
            log.info("dracinit", "rescue shell exited — powering off");
        }
        Err(e) => {
            log.error("dracinit", &format!("cannot fork rescue shell: {e}"));
        }
    }
    shutdown(RB_POWER_OFF);
}

/// Stop all running services in reverse start order, sync, reboot.
fn shutdown(how: i32) -> ! {
    do_sync();
    match do_reboot(how) {
        Ok(()) => std::process::exit(0), // unreachable
        Err(e) => {
            eprintln!("dracinit: reboot(2) failed: {e} — halting in a loop");
            loop {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
    }
}

/// Stop one service (ExecStop, then SIGTERM, then SIGKILL after
/// TimeoutStopSec), reaping through the shared `reap` so other
/// services' exits are still recorded — the old `stop_all` loop
/// reaped with bare `reap_one` and discarded other children's
/// exits, leaving their pids stale. Sets `stopping` before the
/// SIGTERM so `reap` treats the exit as the answer, not a
/// restartable failure. No-op when the service is not running.
/// Used by `stop_all` (reverse start order) and by the control
/// channel (one service at a time).
fn stop_service(services: &mut [RunningService], idx: usize, log: &Logger) {
    if services[idx].state != State::Running || services[idx].pid.is_none() {
        return;
    }
    let pid = services[idx].pid.unwrap();
    let name = services[idx].name().to_string();
    let timeout = services[idx]
        .unit
        .service
        .as_ref()
        .unwrap()
        .timeout_stop_sec;
    // ExecStop first, if the unit defines one.
    if let Some(stop_cmd) = services[idx]
        .unit
        .service
        .as_ref()
        .unwrap()
        .exec_stop
        .clone()
    {
        log.info("dracinit", &format!("stopping {name} (ExecStop)"));
        let stop_unit = Unit {
            name: format!("{name}-stop"),
            description: String::new(),
            after: vec![],
            wants: vec![],
            requires: vec![],
            service: Some(dracinit::unit::Service {
                exec_start: stop_cmd,
                output: Output::Journal,
                ..Default::default()
            }),
            wanted_by: vec![],
        };
        let accounts = Accounts {
            passwd: HashMap::new(),
            group: HashMap::new(),
        };
        if let Ok(spid) = spawn(&stop_unit, &accounts, log) {
            let deadline = Instant::now() + Duration::from_secs(timeout);
            loop {
                reap(services, log);
                // kill(pid, 0) tests existence: ESRCH once the
                // ExecStop child has been reaped (by reap, as an
                // orphan) — a zombie still answers, so the next
                // reap clears it and the loop ends then.
                if do_kill(spid, 0).is_err() {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = do_kill(spid, SIGKILL);
                    let _ = wait_for(spid);
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    // The service may have exited on its own during ExecStop.
    if services[idx].pid.is_none() {
        services[idx].state = State::Done;
        services[idx].stopping = false;
        return;
    }
    log.info("dracinit", &format!("stopping {name} (SIGTERM)"));
    services[idx].stopping = true;
    let _ = do_kill(pid, SIGTERM);
    services[idx].stop_sent_at = Some(Instant::now());
    // Wait up to TimeoutStopSec for the exit.
    let deadline = Instant::now() + Duration::from_secs(timeout);
    loop {
        reap(services, log);
        if services[idx].pid.is_none() {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if services[idx].pid.is_some() {
        log.warn(
            "dracinit",
            &format!("{name} did not stop in {timeout} s — SIGKILL"),
        );
        let _ = do_kill(pid, SIGKILL);
        let _ = wait_for(pid);
    }
    services[idx].pid = None;
    services[idx].state = State::Done;
    services[idx].stopping = false;
}

fn stop_all(services: &mut [RunningService], log: &Logger) {
    // Reverse start order.
    for idx in (0..services.len()).rev() {
        stop_service(services, idx, log);
    }
}

/// The state word the control channel reports for a service.
fn state_label(rs: &RunningService) -> &'static str {
    match rs.state {
        State::Running => "running",
        State::RestartPending => "restart-pending",
        State::Failed => "failed",
        State::Done => "stopped",
    }
}

fn control_status(services: &[RunningService], name: Option<&str>) -> control::Reply {
    match name {
        Some(name) => match services.iter().find(|s| s.name() == name) {
            Some(rs) => {
                let detail = match rs.pid {
                    Some(pid) => format!("{} {} pid {pid}", rs.name(), state_label(rs)),
                    None => format!("{} {}", rs.name(), state_label(rs)),
                };
                control::Reply::ok(detail)
            }
            None => control::Reply::err(format!("unknown unit '{name}'")),
        },
        None => {
            let parts: Vec<String> = services
                .iter()
                .map(|rs| match rs.pid {
                    Some(pid) => format!("{} {} pid {}", rs.name(), state_label(rs), pid),
                    None => format!("{} {}", rs.name(), state_label(rs)),
                })
                .collect();
            control::Reply::ok(parts.join("; "))
        }
    }
}

fn control_start(
    services: &mut [RunningService],
    idx: usize,
    accounts: &Accounts,
    log: &Logger,
) -> control::Reply {
    if services[idx].unit.service.is_none() {
        return control::Reply::err(format!("'{}' is not a service", services[idx].name()));
    }
    if services[idx].state == State::Running {
        return control::Reply::ok(format!(
            "already running (pid {})",
            services[idx].pid.unwrap()
        ));
    }
    // A manual start resets the restart rate limit: the operator
    // asked for it, so five failures an hour ago must not refuse.
    services[idx].restarts.clear();
    log.info(
        "dracinit",
        &format!("control: starting {}", services[idx].name()),
    );
    match start_service(&mut services[idx], accounts, log) {
        StartResult::Started(pid) => control::Reply::ok(format!("started (pid {pid})")),
        StartResult::Finished => control::Reply::ok("finished (exit 0)".to_string()),
        StartResult::Failed(e) => control::Reply::err(format!("failed to start: {e}")),
    }
}

fn control_stop(services: &mut [RunningService], idx: usize, log: &Logger) -> control::Reply {
    if services[idx].unit.service.is_none() {
        return control::Reply::err(format!("'{}' is not a service", services[idx].name()));
    }
    // Phase 14 M3, guest run 2: a stop must cancel a pending
    // restart. A Restart=always service that exited on its own
    // (SIGTERM to the pid, crash) sits in RestartPending with a
    // timer armed; the old code answered "already stopped
    // (restart-pending)" and left the timer armed, so the service
    // respawned ~1 s later — "stop" did not stop it. Cancelling
    // the timer makes stop mean stop; a later manual start still
    // works (control_start clears the rate-limit history).
    if services[idx].state == State::RestartPending {
        services[idx].restart_at = None;
        services[idx].state = State::Done;
        log.info(
            "dracinit",
            &format!(
                "control: stopping {} (pending restart cancelled)",
                services[idx].name()
            ),
        );
        return control::Reply::ok("stopped".to_string());
    }
    if services[idx].state != State::Running {
        return control::Reply::ok(format!("already stopped ({})", state_label(&services[idx])));
    }
    log.info(
        "dracinit",
        &format!("control: stopping {}", services[idx].name()),
    );
    stop_service(services, idx, log);
    control::Reply::ok("stopped".to_string())
}

/// The greeter service whose exit signals a login (Phase 11 M4).
pub const GREETER_SERVICE: &str = "dracgreeter.service";
/// The lock-screen service, started by the lock trigger for the
/// session user (Phase 11 M5 step 3). Never in the boot closure:
/// it starts only on a lock trigger (ctl, idle timer, suspend).
pub const LOCK_SERVICE: &str = "draclock.service";
/// The session service started after a greeter handoff.
pub const SESSION_SERVICE: &str = "graphical-session.service";

/// Handle a clean greeter exit (Phase 11 M4 step 3): read, validate
/// and consume the session request the greeter wrote, then start the
/// graphical session for the authenticated user. The session unit's
/// `ExecStart` is set in memory for this start only (`dracsession
/// <user>`); the unit file ships a placeholder that fails without a
/// user, so the service can never start a session for nobody.
/// Failures are logged and no session starts — fail closed.
/// Returns the authenticated username when a session was started,
/// so the supervisor can record the session user (the lock trigger
/// needs it); `None` otherwise.
fn handle_greeter_handoff(
    services: &mut [RunningService],
    accounts: &Accounts,
    log: &Logger,
    greeter_user: Option<&str>,
) -> Option<String> {
    let Some(user) = greeter_user else {
        log.error(
            "dracinit",
            "greeter handoff: dracgreeter.service has no User= — cannot verify the request owner",
        );
        return None;
    };
    // No request file: the greeter exited without a login (an
    // operator stop, a crash, or a timeout) — nothing to do, and
    // not an error.
    let request =
        dracinit::session::request_path(std::path::Path::new(dracinit::session::HANDOFF_DIR));
    if !request.exists() {
        log.debug(
            "dracinit",
            "greeter exited with no session request — no session started",
        );
        return None;
    }
    let user = match dracinit::session::read_session_request(
        std::path::Path::new(dracinit::session::HANDOFF_DIR),
        std::path::Path::new("/"),
        user,
    ) {
        Ok(u) => u,
        Err(e) => {
            log.error("dracinit", &format!("greeter handoff rejected: {e}"));
            return None;
        }
    };
    log.info(
        "dracinit",
        &format!("greeter handoff: authenticated user '{user}'"),
    );
    let Some(idx) = services.iter().position(|s| s.name() == SESSION_SERVICE) else {
        log.error(
            "dracinit",
            "greeter handoff: graphical-session.service is not loaded — no session started",
        );
        return None;
    };
    if services[idx].state == State::Running {
        log.warn(
            "dracinit",
            "greeter handoff: a graphical session is already running — ignoring",
        );
        return None;
    }
    let Some(svc) = services[idx].unit.service.as_mut() else {
        log.error(
            "dracinit",
            "greeter handoff: graphical-session.service is not a service",
        );
        return None;
    };
    svc.exec_start = vec!["/usr/bin/dracsession".to_string(), user.clone()];
    services[idx].restarts.clear();
    match start_service(&mut services[idx], accounts, log) {
        StartResult::Started(pid) => {
            log.info(
                "dracinit",
                &format!("graphical session started for '{user}' (pid {pid})"),
            );
            Some(user)
        }
        StartResult::Finished => {
            log.info(
                "dracinit",
                &format!("graphical session for '{user}' finished (exit 0)"),
            );
            None
        }
        StartResult::Failed(e) => {
            log.error(
                "dracinit",
                &format!("graphical session for '{user}' failed to start: {e}"),
            );
            None
        }
    }
}

/// Validate a lock request and rewrite `draclock.service` for it
/// (Phase 11 M5 step 3): the lock unit's User= and ExecStart are set
/// in memory for this start only, exactly like the session service's
/// ExecStart rewrite at handoff. Returns the user to lock.
///
/// Fail-closed checks, in order: a session must be running (the
/// lock screen is a client of that session's compositor — locking
/// nothing would leave draclock talking to a dead socket); an
/// explicit user must be the session user (the argument is a
/// check, not a way to pick a session); the user must be a
/// loginable account (re-validated here, not trusted from the
/// caller); the lock unit must be loaded and not already running.
///
/// Note the reap ordering: the supervision loop drains control
/// connections before reaping, so a `ctl lock` can land in the
/// iteration where the session just died but still shows Running.
/// draclock then fails to connect and exits 1; the session-end
/// transition in the next iteration stops the lock service (with
/// `stopping` set, so its Restart=on-failure does not re-lock).
/// Bounded and logged, never a silent exposure.
fn prepare_lock(
    services: &mut [RunningService],
    root: &Path,
    session_user: Option<&str>,
    requested: Option<&str>,
    reason: &str,
) -> Result<String, String> {
    let Some(session) = session_user else {
        return Err("no graphical session is running — nothing to lock".to_string());
    };
    let user = match requested {
        Some(r) if r != session => {
            return Err(format!(
                "cannot lock '{r}': the running session belongs to '{session}'"
            ));
        }
        Some(r) => r.to_string(),
        None => session.to_string(),
    };
    dracinit::session::loginable_user(root, &user)
        .map_err(|e| format!("cannot lock '{user}': {e}"))?;
    let Some(sidx) = services.iter().position(|s| s.name() == SESSION_SERVICE) else {
        return Err(format!("{SESSION_SERVICE} is not loaded — cannot lock"));
    };
    if services[sidx].state != State::Running {
        return Err("no graphical session is running — nothing to lock".to_string());
    }
    let Some(idx) = services.iter().position(|s| s.name() == LOCK_SERVICE) else {
        return Err(format!("{LOCK_SERVICE} is not loaded — cannot lock"));
    };
    if services[idx].state == State::Running {
        return Err(format!(
            "session is already locked ({LOCK_SERVICE} running pid {})",
            services[idx]
                .pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "?".to_string())
        ));
    }
    let Some(svc) = services[idx].unit.service.as_mut() else {
        return Err(format!("{LOCK_SERVICE} is not a service"));
    };
    svc.user = Some(user.clone());
    svc.exec_start = dracinit::session::lock_exec_args(&user, reason);
    services[idx].restarts.clear();
    Ok(user)
}

/// Start the lock screen for the session user (Phase 11 M5 step 3):
/// validate + rewrite via `prepare_lock`, then start the service.
/// `reason` is `manual` (ctl), `idle:10` (idle timer) or `suspend`
/// (SIGUSR1). Returns the reply text for the control channel.
fn lock_session(
    services: &mut [RunningService],
    accounts: &Accounts,
    log: &Logger,
    root: &Path,
    session_user: Option<&str>,
    requested: Option<&str>,
    reason: &str,
) -> Result<String, String> {
    let user = prepare_lock(services, root, session_user, requested, reason)?;
    let idx = services
        .iter()
        .position(|s| s.name() == LOCK_SERVICE)
        .expect("prepare_lock proved the lock unit is loaded");
    match start_service(&mut services[idx], accounts, log) {
        StartResult::Started(pid) => {
            log.info(
                "dracinit",
                &format!("locked session for '{user}' (draclock pid {pid}, reason {reason})"),
            );
            Ok(format!("locked session for '{user}' (pid {pid})"))
        }
        StartResult::Finished => {
            Err("draclock.service finished immediately — lock did not start".to_string())
        }
        StartResult::Failed(e) => Err(format!("failed to start {LOCK_SERVICE}: {e}")),
    }
}

/// `LOCK [user]` from the control channel: lock the running
/// graphical session. `ctl lock` with no user locks the current
/// session user; an explicit user must match it.
fn control_lock(
    services: &mut [RunningService],
    accounts: &Accounts,
    log: &Logger,
    session_user: Option<&str>,
    requested: Option<String>,
) -> control::Reply {
    match lock_session(
        services,
        accounts,
        log,
        Path::new("/"),
        session_user,
        requested.as_deref(),
        "manual",
    ) {
        Ok(text) => control::Reply::ok(text),
        Err(e) => control::Reply::err(e),
    }
}

/// Dispatch one control request against the supervisor's service
/// table. Every loaded unit is known here (Phase 11 M4 step 3: the
/// table holds all service units, not just the boot closure); only
/// boot-closure units are started at boot, the rest wait for an
/// explicit START or the greeter handoff. `session_user` is the
/// user of the running graphical session, if any — the LOCK
/// command needs it (Phase 11 M5 step 3).
fn control_dispatch(
    services: &mut [RunningService],
    accounts: &Accounts,
    log: &Logger,
    session_user: Option<&str>,
    cmd: &control::Command,
) -> control::Reply {
    match cmd {
        control::Command::Status(name) => control_status(services, name.as_deref()),
        control::Command::Lock(user) => {
            control_lock(services, accounts, log, session_user, user.clone())
        }
        control::Command::Start(name)
        | control::Command::Stop(name)
        | control::Command::Restart(name) => {
            let Some(idx) = services.iter().position(|s| s.name() == name) else {
                return control::Reply::err(format!("unknown unit '{name}'"));
            };
            match cmd {
                control::Command::Start(_) => control_start(services, idx, accounts, log),
                control::Command::Stop(_) => control_stop(services, idx, log),
                control::Command::Restart(_) => {
                    let stopped = control_stop(services, idx, log);
                    if !stopped.ok {
                        return stopped;
                    }
                    control_start(services, idx, accounts, log)
                }
                _ => unreachable!(),
            }
        }
    }
}

/// `dracinit ctl ...` — the control-channel client. Runs as an
/// ordinary process (never PID 1), so it is handled before the
/// PID 1 check in `main`.
fn run_ctl(args: &[String]) -> ExitCode {
    const USAGE: &str = "usage: dracinit ctl status [unit] | start <unit> | stop <unit> | restart <unit> | lock [user]";
    let run = |cmd: control::Command| -> ExitCode {
        match control::send_command(&cmd) {
            Ok(reply) => {
                println!("{}", reply.text);
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("dracinit ctl: {e}");
                ExitCode::from(1)
            }
        }
    };
    match args.first().map(String::as_str) {
        Some("--help") | Some("-h") => {
            println!("dracinit ctl — talk to dracinit (PID 1) over /run/dracinit.sock");
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("status") => {
            if args.len() > 2 {
                eprintln!("dracinit ctl: status takes at most one unit");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
            run(control::Command::Status(args.get(1).cloned()))
        }
        Some("start") | Some("stop") | Some("restart") => {
            if args.len() != 2 {
                eprintln!("dracinit ctl: {} needs exactly one unit", args[0]);
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
            let name = args[1].clone();
            run(match args[0].as_str() {
                "start" => control::Command::Start(name),
                "stop" => control::Command::Stop(name),
                _ => control::Command::Restart(name),
            })
        }
        Some("lock") => {
            if args.len() > 2 {
                eprintln!("dracinit ctl: lock takes at most one user");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
            run(control::Command::Lock(args.get(1).cloned()))
        }
        Some(other) => {
            eprintln!("dracinit ctl: unknown command '{other}'");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        None => {
            eprintln!("dracinit ctl: no command given");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The control client runs as an ordinary process — handle it
    // before the PID 1 refusal below.
    if args.first().map(String::as_str) == Some("ctl") {
        return run_ctl(&args[1..]);
    }
    match args.first().map(String::as_str) {
        Some("--help") | Some("-h") => {
            println!("dracinit {VERSION} — dracOS init (PID 1)");
            println!("Usage: dracinit (must run as PID 1; reads /proc/cmdline and {SERVICES_DIR})");
            println!(
                "       dracinit ctl status [unit] | start <unit> | stop <unit> | restart <unit> | lock [user]"
            );
            return ExitCode::SUCCESS;
        }
        Some("--version") | Some("-V") => {
            println!("dracinit {VERSION}");
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("dracinit: unknown argument '{other}'");
            return ExitCode::from(2);
        }
        None => {}
    }

    if do_getpid() != 1 {
        eprintln!(
            "dracinit: refusing to run as PID {} (must be PID 1)",
            do_getpid()
        );
        return ExitCode::from(2);
    }

    // Console as stdio (best effort — if this fails, logging still goes to
    // the ring file once it opens).
    if let Ok(fd) = open_rw(CONSOLE) {
        let _ = do_dup2(fd, 0);
        let _ = do_dup2(fd, 1);
        let _ = do_dup2(fd, 2);
        if fd > 2 {
            do_close(fd);
        }
    }

    // Signals: PID 1 only receives signals it has a handler for, so
    // SIGTERM/SIGINT must be caught explicitly. Ignore SIGHUP/SIGPIPE.
    // SIGUSR1 is the suspend signal: lock the session before sleep.
    install_handler(SIGTERM, on_sigterm);
    install_handler(SIGINT, on_sigint);
    install_handler(SIGUSR1, on_sigusr1);
    ignore_signal(SIGHUP);
    ignore_signal(SIGPIPE);

    // Early console-only logging until the ring file opens.
    let early = Logger::console_only(Level::Info);
    early.info(
        "dracinit",
        &format!("dracOS dracinit {VERSION} starting (PID 1)"),
    );

    mount_or_warn(&early, "proc", "/proc", "proc");
    mount_or_warn(&early, "sysfs", "/sys", "sysfs");
    // devtmpfs on /dev (Phase 9 M5, run-6 fix): the kernel does NOT
    // auto-mount devtmpfs for an initramfs boot, so without this the
    // initramfs /dev holds only the seven static nodes created
    // below — no block devices at all. The early-boot blkid lookup
    // for root=UUID=… then finds nothing and the disk boot falls to
    // the rescue shell (verify run 6: "blkid found no device with
    // UUID=…" in both BIOS and UEFI, although the same UUID had
    // just been installed and resolved fine from the live shell —
    // dracdev's coldplug had created /dev/vda* there). Mounting
    // devtmpfs makes the kernel populate /dev/vda* itself. It must
    // come BEFORE the /dev/pts mount below, or the devpts mount is
    // hidden underneath it. If the mount fails, the static nodes
    // below are still created and dracdev's coldplug creates the
    // rest once services start — the boot can still reach the
    // rescue shell, never a silent hang.
    mount_or_warn(&early, "devtmpfs", "/dev", "devtmpfs");
    // /dev/pts: devpts for pty allocation (dropbear SSH sessions need
    // it — Phase 5 M4). /dev is devtmpfs (mounted just above), so the
    // directory must be created at runtime: it cannot ship in the
    // initramfs, because the devtmpfs mount hides anything underneath it.
    match std::fs::create_dir_all("/dev/pts") {
        Ok(()) => mount_or_warn(&early, "devpts", "/dev/pts", "devpts"),
        Err(e) => early.error("dracinit", &format!("cannot create /dev/pts: {e}")),
    }

    // Essential static /dev nodes (Phase 9 M5): the initramfs ships
    // almost no /dev entries and the kernel does not auto-mount devtmpfs
    // for an initramfs boot, so /dev/null does not exist yet — and every
    // std::process::Command spawn (blkid, cryptsetup, the dracpkg
    // sysupgrade check) opens /dev/null in the child and fails ENOENT
    // without it. dracdev's coldplug creates the same nodes later, so
    // this is best effort: failures are logged, never fatal.
    let dev_stats = dracinit::devnodes::ensure_essential_nodes(Path::new("/dev"), &early);
    if !dev_stats.errors.is_empty() {
        early.error(
            "dracinit",
            &format!(
                "essential /dev nodes incomplete: {} error(s) (dracdev coldplug will retry)",
                dev_stats.errors.len()
            ),
        );
    }

    // /run: tmpfs for runtime state (Phase 5 M5 — wpa_supplicant's
    // ctrl_interface lives under /var/run, and the image ships no
    // /var at all, so the daemon's mkdir failed with ENOENT). The
    // tmpfs mount hides the image's /run/draclog, so recreate it
    // before the ring log opens below; if the mount fails the image
    // directory is still there and create_dir_all is a no-op. Then
    // link the legacy /var/run path at /run, as on any Linux system.
    mount_or_warn(&early, "tmpfs", "/run", "tmpfs");
    match std::fs::create_dir_all("/run/draclog") {
        Ok(()) => {}
        Err(e) => early.error("dracinit", &format!("cannot create /run/draclog: {e}")),
    }
    if let Err(e) = ensure_var_run_link(Path::new("/run"), Path::new("/var/run")) {
        early.error("dracinit", &format!("cannot set up /var/run: {e}"));
    } else {
        early.info("dracinit", "/var/run ready");
    }

    // Loopback up: the kernel leaves `lo` DOWN and nothing else in
    // Core brings it up, so 127.0.0.1 traffic never flows (Phase 5
    // M4: guest SSH to itself timed out). Non-fatal — services that
    // need loopback log the failure; boot continues without it.
    match bring_up_loopback() {
        Ok(()) => early.info("dracinit", "loopback lo up"),
        Err(e) => early.error("dracinit", &format!("cannot bring up lo: {e}")),
    }

    let opts = read_cmdline();
    let log = match Logger::open(Path::new(LOG_FILE), true, opts.log_level) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dracinit: cannot open {LOG_FILE}: {e} — console logging only");
            Logger::console_only(opts.log_level)
        }
    };
    log.info(
        "dracinit",
        &format!(
            "boot target={} rescue={} log={}",
            opts.target, opts.rescue, opts.log_level
        ),
    );

    // Phase 9 M3: a kernel command line naming a root device
    // means the installed system boots from disk: unlock it
    // (when encrypted), mount it, and exec its init. On success
    // this never returns; on failure the rescue shell runs.
    // Skipped when the exec already happened once
    // (DRACOS_ROOT_MOUNTED=1) or when no root= was given — the
    // initramfs itself is then the root, as in every QEMU boot
    // so far. Also skipped (Phase 10 M4) when the kernel already
    // mounted the installed root itself — a direct disk boot
    // with no initramfs, as on the Pi images: dracinit IS the
    // installed init there, and the switch would mount the
    // same device a second time and need `blkid`, which the
    // Core rootfs does not ship.
    if std::env::var_os(dracinit::early::ROOT_MOUNTED_ENV).is_none() && opts.root.is_some() {
        let root = opts.root.clone().unwrap_or_default();
        if dracinit::early::already_on_installed_root(&root) {
            log.info(
                "dracinit",
                &format!(
                    "already on the installed root ({} mounted on /) — skipping root switch",
                    dracinit::early::root_mount_source().unwrap_or_default()
                ),
            );
        } else {
            match dracinit::early::setup_root(&opts, &dracinit::early::EarlyConfig::live()) {
                Ok(()) => {
                    log.error(
                        "dracinit",
                        "root switch returned unexpectedly — rescue shell",
                    );
                    rescue_shell(&log);
                }
                Err(e) => {
                    log.error(
                        "dracinit",
                        &format!("cannot switch to the installed root: {e}"),
                    );
                    rescue_shell(&log);
                }
            }
        }
    }

    // Hostname from /etc/hostname (Phase 9 M5, verify run 10): this
    // runs on the real root — after the root switch above, which
    // execs the installed init on success — so the installed
    // root's file is the one read, and the kernel hostname agrees
    // with the name dracgetty prints. Before any service starts.
    apply_hostname(&log);

    if opts.rescue {
        log.warn("dracinit", "rescue requested on the kernel command line");
        rescue_shell(&log);
    }

    // Phase 6 M5: a pending sysupgrade is checked before any
    // service starts — an interrupted upgrade is rolled back in
    // place, an unconfirmed one counts this boot. Best effort:
    // never fails the boot.
    sysupgrade_boot_check(&log);

    let accounts = load_accounts(&log);
    let units = load_all_units(&log);
    let load = |name: &str| units.get(name).cloned();
    let (ordered, warnings) = match boot_order(&opts.target, &load) {
        Ok(v) => v,
        Err(e) => {
            log.error("dracinit", &format!("cannot compute boot order: {e}"));
            rescue_shell(&log);
        }
    };
    for w in warnings {
        log.warn("dracinit", &w);
    }

    let mut services: Vec<RunningService> = ordered
        .into_iter()
        .filter(|u| u.service.is_some())
        .map(RunningService::new)
        .collect();
    // Only the boot closure is started at boot; the count below is
    // the boundary for the start loop.
    let boot_count = services.len();
    // Phase 11 M4 step 3: units outside the boot closure are still
    // known to the supervisor — startable through the control
    // channel and through the greeter handoff — but are never
    // started at boot. (Previously only closure units were in the
    // table at all; a unit file that existed but was not wanted by
    // the boot target could not be started this way.)
    for (name, unit) in units.iter() {
        if unit.service.is_some() && !services.iter().any(|s| s.name() == name) {
            services.push(RunningService::new(unit.clone()));
        }
    }
    // Phase 11 M4 step 3: the greeter handoff directory. The greeter
    // runs as a non-root user and cannot create a directory under
    // `/run` itself, so dracinit creates it (owned by the greeter's
    // uid, mode 0700) before any service starts. Absent or
    // misconfigured greeter unit: skipped, and the handoff fails
    // later with a clear error instead of silently.
    if let Some(greeter) = units
        .get(GREETER_SERVICE)
        .and_then(|u| u.service.as_ref())
        .and_then(|svc| svc.user.as_ref())
    {
        match accounts.passwd.get(greeter) {
            Some(entry) => {
                if let Err(e) = dracinit::session::create_handoff_dir(
                    std::path::Path::new(dracinit::session::HANDOFF_DIR),
                    entry.uid,
                    entry.gid,
                ) {
                    log.error(
                        "dracinit",
                        &format!("cannot create greeter handoff directory: {e}"),
                    );
                } else {
                    log.info(
                        "dracinit",
                        &format!(
                            "greeter handoff directory {} ready (uid {})",
                            dracinit::session::HANDOFF_DIR,
                            entry.uid
                        ),
                    );
                }
            }
            None => log.error(
                "dracinit",
                &format!("dracgreeter.service names unknown user '{greeter}'"),
            ),
        }
    }
    log.info("dracinit", &format!("starting {} service(s)", boot_count));
    for rs in services.iter_mut().take(boot_count) {
        start_service(rs, &accounts, &log);
    }

    log.info("dracinit", "all services started — supervising");
    // Phase 6 M5: reaching multi-user marks a pending sysupgrade's
    // boot good (confirm point = all services started; see
    // dracpkg sysupgrade docs for the known limitation).
    sysupgrade_confirm_boot(&log);
    // Phase 8 M7: the control channel. A bind failure is logged
    // loudly but never fails the boot — a system without
    // start/stop is still a booted system, and the gate catches a
    // missing socket.
    let control_listener = match control::bind_listener(control::SOCKET_PATH) {
        Ok(l) => {
            log.info(
                "dracinit",
                &format!("control channel listening on {}", control::SOCKET_PATH),
            );
            Some(l)
        }
        Err(e) => {
            log.error(
                "dracinit",
                &format!(
                    "cannot bind control socket {}: {e} — start/stop unavailable",
                    control::SOCKET_PATH
                ),
            );
            None
        }
    };
    // Supervision loop.
    // Phase 11 M4 step 3: whether the greeter was running last
    // iteration — a Running -> Done transition is the supervisor's
    // signal that a login may have completed (the greeter writes
    // the session request before exiting; the handler below acts
    // only when a fresh, valid request exists, so an operator stop
    // or a crash does nothing).
    let mut greeter_was_running = services
        .iter()
        .any(|s| s.name() == GREETER_SERVICE && s.state == State::Running);
    // Phase 11 M5 step 3: the running graphical session, if any.
    // `session_user` is set by the greeter handoff and cleared when
    // the session ends; the lock trigger (ctl / idle / suspend)
    // locks exactly this user, never anyone else.
    let mut session_user: Option<String> = None;
    let mut session_was_running = services
        .iter()
        .any(|s| s.name() == SESSION_SERVICE && s.state == State::Running);
    // When the session started (idle fallback: with no input feed
    // the session start is the last activity).
    let mut session_started_at: Option<SystemTime> = None;
    // Last idle-lock attempt, for the retry throttle: a failed
    // idle lock (e.g. the lock unit is not loaded) retries at most
    // once a minute, never once per 100 ms loop iteration.
    let mut idle_lock_last_tried: Option<Instant> = None;
    loop {
        if SHUTDOWN_POWEROFF.load(Ordering::SeqCst) {
            log.info("dracinit", "SIGTERM received — shutting down (power off)");
            stop_all(&mut services, &log);
            shutdown(RB_POWER_OFF);
        }
        if SHUTDOWN_REBOOT.load(Ordering::SeqCst) {
            log.info("dracinit", "SIGINT received — shutting down (reboot)");
            stop_all(&mut services, &log);
            shutdown(RB_AUTOBOOT);
        }
        // Drain pending control connections, a few per iteration
        // so a connection flood cannot starve supervision. Each
        // connection is handled inline with a 1 s read timeout
        // (see control.rs).
        if let Some(listener) = &control_listener {
            for _ in 0..8 {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let peer = control::connection_peer_uid(&stream).unwrap_or(u32::MAX);
                        let mut dispatch = |cmd: &control::Command| {
                            control_dispatch(
                                &mut services,
                                &accounts,
                                &log,
                                session_user.as_deref(),
                                cmd,
                            )
                        };
                        if let Err(e) = control::handle_connection(&mut stream, peer, &mut dispatch)
                        {
                            log.warn("dracinit", &format!("control connection failed: {e}"));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        log.warn("dracinit", &format!("control accept failed: {e}"));
                        break;
                    }
                }
            }
        }
        reap(&mut services, &log);
        // Phase 11 M4 step 3: the greeter stopped since the last
        // iteration — check for a session handoff. This watches the
        // service state, not reap's return, so an exit that happens
        // inside a stop_service call is still seen.
        let greeter_running_now = services
            .iter()
            .any(|s| s.name() == GREETER_SERVICE && s.state == State::Running);
        if greeter_was_running && !greeter_running_now {
            let greeter_user = services
                .iter()
                .find(|s| s.name() == GREETER_SERVICE)
                .and_then(|s| s.unit.service.as_ref())
                .and_then(|svc| svc.user.clone());
            if let Some(user) =
                handle_greeter_handoff(&mut services, &accounts, &log, greeter_user.as_deref())
            {
                session_user = Some(user);
                session_started_at = Some(SystemTime::now());
            }
        }
        greeter_was_running = greeter_running_now;
        // Phase 11 M5 step 3: the session ended since the last
        // iteration (logout or crash). Clear the session user, stop
        // a running lock screen (a lock for a dead session is
        // meaningless, and its Restart=on-failure would otherwise
        // re-lock against a dead compositor), and re-spawn the
        // greeter so the login screen returns — the greeter is
        // one-shot per boot no longer. The respawn happens once per
        // session end, so a crashing greeter cannot loop here; its
        // own restart policy governs it.
        let session_running_now = services
            .iter()
            .any(|s| s.name() == SESSION_SERVICE && s.state == State::Running);
        if session_was_running && !session_running_now {
            session_user = None;
            session_started_at = None;
            if let Some(lidx) = services.iter().position(|s| s.name() == LOCK_SERVICE) {
                if services[lidx].state == State::Running {
                    log.info(
                        "dracinit",
                        "graphical session ended — stopping the lock screen",
                    );
                    stop_service(&mut services, lidx, &log);
                }
            }
            if let Some(gidx) = services.iter().position(|s| s.name() == GREETER_SERVICE) {
                if services[gidx].state != State::Running {
                    services[gidx].restarts.clear();
                    match start_service(&mut services[gidx], &accounts, &log) {
                        StartResult::Started(pid) => log.info(
                            "dracinit",
                            &format!("greeter re-spawned after session end (pid {pid})"),
                        ),
                        StartResult::Finished => {
                            log.info("dracinit", "greeter re-spawn finished immediately (exit 0)")
                        }
                        StartResult::Failed(e) => {
                            log.error("dracinit", &format!("greeter re-spawn failed: {e}"))
                        }
                    }
                }
            }
        }
        session_was_running = session_running_now;
        // Phase 11 M5 step 3: suspend signal — SIGUSR1 arrived, a
        // suspend is imminent. Lock the session before the machine
        // sleeps (one-shot flag: a failed lock logs once per
        // signal, never per iteration).
        if SUSPEND_LOCK.swap(false, Ordering::SeqCst) {
            match &session_user {
                Some(user) => {
                    let user = user.clone();
                    if let Err(e) = lock_session(
                        &mut services,
                        &accounts,
                        &log,
                        Path::new("/"),
                        Some(&user),
                        None,
                        "suspend",
                    ) {
                        log.error("dracinit", &format!("suspend lock failed: {e}"));
                    }
                }
                None => log.debug(
                    "dracinit",
                    "suspend signal with no session running — nothing to lock",
                ),
            }
        }
        // Phase 11 M5 step 3: idle timer — no input for
        // LOCK_IDLE_SECS locks the session. Skipped while the lock
        // is already up (prepare_lock would refuse, and the loop
        // must not log that refusal every 100 ms); a failed attempt
        // retries at most once a minute.
        if let Some(user) = &session_user {
            let lock_running = services
                .iter()
                .any(|s| s.name() == LOCK_SERVICE && s.state == State::Running);
            let retry_due = idle_lock_last_tried
                .map(|t| t.elapsed() >= Duration::from_secs(60))
                .unwrap_or(true);
            if !lock_running && retry_due {
                let started = session_started_at.unwrap_or_else(SystemTime::now);
                let last = dracinit::session::read_last_input(Path::new(
                    dracinit::session::LAST_INPUT_PATH,
                ));
                if dracinit::session::idle_expired(
                    last,
                    started,
                    SystemTime::now(),
                    dracinit::session::LOCK_IDLE_SECS,
                ) {
                    idle_lock_last_tried = Some(Instant::now());
                    let user = user.clone();
                    if let Err(e) = lock_session(
                        &mut services,
                        &accounts,
                        &log,
                        Path::new("/"),
                        Some(&user),
                        None,
                        "idle:10",
                    ) {
                        log.error("dracinit", &format!("idle lock failed: {e}"));
                    }
                }
            }
        }
        // Due restarts.
        let now = Instant::now();
        for rs in services.iter_mut() {
            let due = matches!(rs.state, State::RestartPending)
                && rs.restart_at.map(|t| now >= t).unwrap_or(false);
            if due {
                rs.restart_at = None;
                log.info("dracinit", &format!("restarting {}", rs.name()));
                start_service(rs, &accounts, &log);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn status_description() {
        assert_eq!(describe_status(0), "exit 0");
        assert_eq!(describe_status(1 << 8), "exit 1");
        assert_eq!(describe_status(9), "killed by signal 9");
    }

    #[test]
    fn hostname_file_parsing() {
        // Phase 9 M5, verify run 10: /etc/hostname "dracos" must
        // parse; anything else is ignored, never fatal.
        assert_eq!(parse_hostname_file("dracos\n"), Some("dracos".to_string()));
        assert_eq!(
            parse_hostname_file("  dracos  \n"),
            Some("dracos".to_string())
        );
        assert_eq!(
            parse_hostname_file("drac-os.example\n"),
            Some("drac-os.example".to_string())
        );
        assert_eq!(
            parse_hostname_file("first\nsecond\n"),
            Some("first".to_string())
        );
        assert_eq!(parse_hostname_file(""), None);
        assert_eq!(parse_hostname_file("\n"), None);
        assert_eq!(parse_hostname_file("bad host\n"), None);
        assert_eq!(parse_hostname_file("-bad\n"), None);
        assert_eq!(parse_hostname_file("bad-\n"), None);
        assert_eq!(parse_hostname_file(".bad\n"), None);
        assert_eq!(parse_hostname_file("bad.\n"), None);
        assert_eq!(parse_hostname_file(&"a".repeat(65)), None);
        assert_eq!(parse_hostname_file(&"a".repeat(64)), Some("a".repeat(64)));
    }

    fn test_tmpdir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dracinit-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sysupgrade_hook_runs_fake_binary() {
        // Phase 6 M5: the boot hook shells out to dracpkg with fixed
        // argv; a fake script records what it was asked to do.
        let base = test_tmpdir("sysupgrade-hook");
        let script = base.join("dracpkg");
        fs::write(
            &script,
            "#!/bin/sh\necho \"args: $@\" >> \"$0.log\"\nif [ \"$2\" = \"--boot-check\" ]; then echo 'no sysupgrade pending'; exit 0; fi\necho 'sysupgrade boot confirmed'; exit 0\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (ok, out) = run_sysupgrade_at(&script, "--boot-check");
        assert!(ok);
        assert_eq!(out, "no sysupgrade pending");
        let (ok, out) = run_sysupgrade_at(&script, "--confirm-boot");
        assert!(ok);
        assert_eq!(out, "sysupgrade boot confirmed");
        let log = fs::read_to_string(base.join("dracpkg.log")).unwrap();
        assert!(log.contains("sysupgrade --boot-check"));
        assert!(log.contains("sysupgrade --confirm-boot"));
        // Missing binary: reports not-ran, never panics.
        let (ok, out) = run_sysupgrade_at(&base.join("no-such-binary"), "--boot-check");
        assert!(!ok);
        assert!(out.contains("cannot run"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sysupgrade_hook_reports_failure() {
        let base = test_tmpdir("sysupgrade-hook-fail");
        let script = base.join("dracpkg");
        fs::write(
            &script,
            "#!/bin/sh\necho 'rollback failed: backup missing' >&2\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (ok, out) = run_sysupgrade_at(&script, "--boot-check");
        assert!(!ok);
        assert!(out.contains("rollback failed"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ensure_var_run_link_cases() {
        // Missing entirely: parent created, link made.
        let base = test_tmpdir("var-run-missing");
        let run = base.join("run");
        fs::create_dir_all(&run).unwrap();
        let var_run = base.join("var").join("run");
        assert_eq!(ensure_var_run_link(&run, &var_run).unwrap(), "linked");
        assert_eq!(fs::read_link(&var_run).unwrap(), run);
        // Already correct: no change.
        assert_eq!(
            ensure_var_run_link(&run, &var_run).unwrap(),
            "already linked"
        );
        // Wrong target: replaced.
        let other = base.join("elsewhere");
        fs::create_dir_all(&other).unwrap();
        fs::remove_file(&var_run).unwrap();
        std::os::unix::fs::symlink(&other, &var_run).unwrap();
        assert_eq!(ensure_var_run_link(&run, &var_run).unwrap(), "relinked");
        assert_eq!(fs::read_link(&var_run).unwrap(), run);
        // A real directory: left alone.
        fs::remove_file(&var_run).unwrap();
        fs::create_dir_all(&var_run).unwrap();
        assert_eq!(
            ensure_var_run_link(&run, &var_run).unwrap(),
            "real directory present"
        );
        assert!(var_run.is_dir() && fs::read_link(&var_run).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    fn lock_test_unit(name: &str, exec: &str, restart: &str) -> RunningService {
        let text = format!(
            "[Unit]\nDescription=test\n\n[Service]\nType=simple\nExecStart={exec}\nRestart={restart}\n"
        );
        let (unit, _) = parse_unit(name, &text).unwrap();
        RunningService::new(unit)
    }

    /// Phase 14 M3, guest run 2: `ctl stop` on a restart-pending
    /// service must cancel the pending restart, not answer
    /// "already stopped" and let it respawn a second later.
    #[test]
    fn control_stop_cancels_pending_restart() {
        let log = Logger::console_only(Level::Info);
        let mut services = vec![lock_test_unit(
            "live-desktop.service",
            "/usr/bin/dracwm --live-desktop",
            "always",
        )];
        services[0].state = State::RestartPending;
        services[0].restart_at = Some(Instant::now() + Duration::from_secs(1));
        let reply = control_stop(&mut services, 0, &log);
        assert!(reply.ok);
        assert_eq!(reply.text, "stopped");
        assert_eq!(services[0].state, State::Done);
        assert!(services[0].restart_at.is_none());
    }

    /// A supervisor table for the lock tests: the session service
    /// (Running or Done) plus, unless `with_lock` is false, the
    /// lock service (Running with pid 123, or Done).
    fn lock_test_services(
        session_running: bool,
        lock_running: bool,
        with_lock: bool,
    ) -> Vec<RunningService> {
        let mut table = vec![lock_test_unit(
            "graphical-session.service",
            "/usr/bin/dracsession",
            "no",
        )];
        if with_lock {
            table.push(lock_test_unit(
                "draclock.service",
                "/usr/bin/draclock --live --exit-after 0",
                "on-failure",
            ));
        }
        table[0].state = if session_running {
            State::Running
        } else {
            State::Done
        };
        if with_lock {
            let lock = table
                .iter_mut()
                .find(|s| s.name() == "draclock.service")
                .unwrap();
            lock.state = if lock_running {
                State::Running
            } else {
                State::Done
            };
            if lock_running {
                lock.pid = Some(123);
            }
        }
        table
    }

    /// Fixture root for the lock tests: alice (the session user) +
    /// bob + drac + root. Each test uses its own directory name —
    /// cargo runs tests in parallel, so a shared fixture dir would
    /// race on remove_dir_all.
    fn lock_test_root(name: &str) -> std::path::PathBuf {
        let dir = test_tmpdir(name);
        fs::create_dir_all(dir.join("etc")).unwrap();
        fs::write(
            dir.join("etc/passwd"),
            "root:x:0:0:root:/root:/bin/dracsh\ndrac:x:1000:1000:dracOS greeter:/home/drac:/bin/dracsh\nalice:x:1001:1001:Alice Liddell:/home/alice:/bin/dracsh\nbob:x:1002:1002:Bob:/home/bob:/bin/dracsh\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn prepare_lock_rewrites_user_and_exec() {
        let root = lock_test_root("lock-root-ok");
        let mut table = lock_test_services(true, false, true);
        let user = prepare_lock(&mut table, &root, Some("alice"), None, "manual").unwrap();
        assert_eq!(user, "alice");
        let lock = table
            .iter()
            .find(|s| s.name() == "draclock.service")
            .unwrap();
        let svc = lock.unit.service.as_ref().unwrap();
        assert_eq!(svc.user.as_deref(), Some("alice"));
        assert_eq!(
            svc.exec_start,
            dracinit::session::lock_exec_args("alice", "manual")
        );
        // An explicit user that matches the session is accepted too.
        let mut table = lock_test_services(true, false, true);
        assert_eq!(
            prepare_lock(&mut table, &root, Some("alice"), Some("alice"), "suspend").unwrap(),
            "alice"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_lock_refuses_no_session() {
        let root = lock_test_root("lock-root-nosession");
        let mut table = lock_test_services(false, false, true);
        let err = prepare_lock(&mut table, &root, None, None, "manual").unwrap_err();
        assert!(err.contains("no graphical session"), "{err}");
        // Same when the caller names a session user but the service
        // is not running: the state, not the name, decides.
        let mut table = lock_test_services(false, false, true);
        let err = prepare_lock(&mut table, &root, Some("alice"), None, "manual").unwrap_err();
        assert!(err.contains("no graphical session"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_lock_refuses_other_user_and_system_users() {
        let root = lock_test_root("lock-root-other");
        let mut table = lock_test_services(true, false, true);
        let err =
            prepare_lock(&mut table, &root, Some("alice"), Some("bob"), "manual").unwrap_err();
        assert!(err.contains("belongs to 'alice'"), "{err}");
        // root is a system account even when named as the session user.
        let mut table = lock_test_services(true, false, true);
        let err = prepare_lock(&mut table, &root, Some("root"), None, "manual").unwrap_err();
        assert!(err.contains("system account"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_lock_refuses_already_locked_and_missing_unit() {
        let root = lock_test_root("lock-root-locked");
        let mut table = lock_test_services(true, true, true);
        let err = prepare_lock(&mut table, &root, Some("alice"), None, "manual").unwrap_err();
        assert!(err.contains("already locked"), "{err}");
        assert!(err.contains("pid 123"), "{err}");
        let mut table = lock_test_services(true, false, false);
        let err = prepare_lock(&mut table, &root, Some("alice"), None, "manual").unwrap_err();
        assert!(err.contains("not loaded"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }
}
