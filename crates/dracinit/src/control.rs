//! dracinit control channel (Phase 8 M7): the runtime start/stop
//! interface for PID 1.
//!
//! The settings TUI could only report running state and flip
//! enable state until now, because dracinit had no runtime control
//! channel — it only supervised children it started at boot. This
//! module is that channel: a root-only Unix stream socket at
//! `/run/dracinit.sock` speaking one line in, one line out:
//!
//! ```text
//! START dracdod.service   -> OK started (pid 123)
//! STOP dracdod.service    -> OK stopped
//! RESTART dracdod.service -> OK started (pid 124)
//! STATUS                  -> OK a.service running pid 1; b.service stopped
//! STATUS dracdod.service  -> OK dracdod.service running pid 123
//! LOCK alice              -> OK locked session for 'alice' (pid 456)
//! LOCK                    -> OK locked session for 'alice' (pid 456)
//! ```
//!
//! Every other input gets `ERR <reason>`. The protocol is
//! deliberately line-based and human-readable: `dracinit ctl`
//! speaks it, the settings TUI speaks it through this module's
//! client, and an operator can speak it with `socat` in rescue
//! mode.
//!
//! Authentication is two layers, both mandatory:
//! 1. the socket file is created mode 0600, owned by root, so a
//!    non-root process cannot even connect;
//! 2. the server checks the peer's uid with `SO_PEERCRED` on
//!    every connection and refuses anyone but uid 0 — a leaked fd
//!    or a loosened mode must not grant access.
//!
//! The server side is single-threaded and lives in PID 1's
//! supervision loop: the listener is non-blocking, pending
//! connections are drained a few per iteration, and each
//! connection is handled inline with a 1 s read timeout, so a
//! client that connects and stays silent can stall supervision
//! for at most one second. The dispatch itself (start/stop/status
//! against the supervisor's service table) is the caller's
//! closure — this module owns the wire, not the services.

use crate::sys;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

/// The control socket path on a live system.
pub const SOCKET_PATH: &str = "/run/dracinit.sock";
/// A request/reply line longer than this is refused, not read.
pub const MAX_LINE_BYTES: usize = 4096;
/// How long the server waits for a client's request line before
/// giving up on that connection (a silent client must not stall
/// PID 1's supervision loop for long).
pub const READ_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the client waits for PID 1's reply.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// One parsed control request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Start(String),
    Stop(String),
    Restart(String),
    /// `None` lists every service the supervisor knows.
    Status(Option<String>),
    /// `LOCK [user]` (Phase 11 M5 step 3): lock the running
    /// graphical session by starting `draclock.service` for the
    /// session user. `None` locks the current session user; `Some`
    /// must name that same user (a lock for anyone else is
    /// refused by the supervisor — the argument is a check, not a
    /// way to pick a session).
    Lock(Option<String>),
}

/// One reply: `OK <text>` or `ERR <reason>` on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub ok: bool,
    pub text: String,
}

impl Reply {
    pub fn ok(text: impl Into<String>) -> Reply {
        Reply {
            ok: true,
            text: into_single_line(text.into()),
        }
    }

    pub fn err(text: impl Into<String>) -> Reply {
        Reply {
            ok: false,
            text: into_single_line(text.into()),
        }
    }

    /// The wire form: one line, no trailing newline.
    pub fn render(&self) -> String {
        if self.ok {
            format!("OK {}", self.text)
        } else {
            format!("ERR {}", self.text)
        }
    }
}

/// A reply's text is a single line by construction: newlines (and
/// carriage returns) in caller-supplied detail are flattened, so a
/// service name or error can never smuggle a second protocol line.
fn into_single_line(text: String) -> String {
    text.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

/// Validate a unit name from the wire. Start/stop/restart take a
/// `.service` only; status also accepts a `.target`. Rejects
/// slashes, `..`, whitespace and empty names — a name is a file
/// name under `/etc/dracinit/services`, never a path.
fn valid_unit_name(name: &str, allow_target: bool) -> bool {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(char::is_whitespace)
    {
        return false;
    }
    if name.ends_with(".service") {
        return true;
    }
    allow_target && name.ends_with(".target")
}

/// Parse one request line (without the trailing newline).
/// Verbs are upper-case; anything else is an error naming what
/// was wrong, so a client typo gets a usable message back.
pub fn parse_command(line: &str) -> Result<Command, String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("empty command".to_string());
    }
    let mut parts = line.split_ascii_whitespace();
    let verb = parts.next().unwrap_or("");
    let name = parts.next();
    if parts.next().is_some() {
        return Err(format!("too many arguments in '{line}'"));
    }
    match verb {
        "START" | "STOP" | "RESTART" => {
            let Some(name) = name else {
                return Err(format!("{verb} needs a unit name"));
            };
            if !valid_unit_name(name, false) {
                return Err(format!("'{name}' is not a service name"));
            }
            Ok(match verb {
                "START" => Command::Start(name.to_string()),
                "STOP" => Command::Stop(name.to_string()),
                _ => Command::Restart(name.to_string()),
            })
        }
        "STATUS" => {
            if let Some(name) = name {
                if !valid_unit_name(name, true) {
                    return Err(format!("'{name}' is not a unit name"));
                }
                Ok(Command::Status(Some(name.to_string())))
            } else {
                Ok(Command::Status(None))
            }
        }
        "LOCK" => {
            // The user is a login name, not a unit name: reject
            // slashes and whitespace; the supervisor validates it
            // against the live account database and the running
            // session before acting.
            if let Some(user) = name {
                if user.is_empty()
                    || user.contains('/')
                    || user.contains('\\')
                    || user.contains("..")
                    || user.chars().any(char::is_whitespace)
                {
                    return Err(format!("'{user}' is not a login name"));
                }
                Ok(Command::Lock(Some(user.to_string())))
            } else {
                Ok(Command::Lock(None))
            }
        }
        _ => Err(format!(
            "unknown command '{verb}' (want START, STOP, RESTART, STATUS or LOCK)"
        )),
    }
}

/// Render a request as its wire line (no trailing newline).
pub fn render_command(cmd: &Command) -> String {
    match cmd {
        Command::Start(n) => format!("START {n}"),
        Command::Stop(n) => format!("STOP {n}"),
        Command::Restart(n) => format!("RESTART {n}"),
        Command::Status(None) => "STATUS".to_string(),
        Command::Status(Some(n)) => format!("STATUS {n}"),
        Command::Lock(None) => "LOCK".to_string(),
        Command::Lock(Some(u)) => format!("LOCK {u}"),
    }
}

/// Parse one reply line (without the trailing newline).
pub fn parse_reply(line: &str) -> Result<Reply, String> {
    let line = line.trim_end_matches(['\n', '\r']);
    if let Some(text) = line.strip_prefix("OK ") {
        Ok(Reply::ok(text))
    } else if line == "OK" {
        Ok(Reply::ok(""))
    } else if let Some(text) = line.strip_prefix("ERR ") {
        Ok(Reply::err(text))
    } else if line == "ERR" {
        Ok(Reply::err(""))
    } else {
        Err(format!("not a control reply: '{line}'"))
    }
}

/// Read one `\n`-terminated line from a stream (without the
/// newline). Caps the line at [`MAX_LINE_BYTES`]; anything longer
/// is an error, not a truncation — a truncated command must never
/// execute as a different command.
fn read_line(stream: &mut UnixStream) -> std::io::Result<String> {
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if out.len() >= MAX_LINE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "request line too long",
            ));
        }
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "peer closed the connection",
                ));
            }
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                out.push(byte[0]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    String::from_utf8(out).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "request line is not UTF-8")
    })
}

fn write_line(stream: &mut UnixStream, line: &str) -> std::io::Result<()> {
    let mut bytes = line.as_bytes().to_vec();
    bytes.push(b'\n');
    stream.write_all(&bytes)
}

/// Bind the control listener at `path`: unlink a stale socket
/// first (a previous PID 1 always unlinks on a clean shutdown,
/// but a crash or a power cut leaves the file behind), listen,
/// and chmod 0600 — only root may connect. The listener is set
/// non-blocking: PID 1 polls it from the supervision loop and
/// must never block in `accept`.
pub fn bind_listener(path: &str) -> std::io::Result<UnixListener> {
    let p = Path::new(path);
    if p.exists() {
        std::fs::remove_file(p)?;
    }
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(p)?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Handle one accepted connection: authenticate the peer
/// (`SO_PEERCRED`, uid 0 only), read one request line, dispatch
/// it through `handler`, and write one reply line. The `peer_uid`
/// parameter is the credential just read from the socket — the
/// production caller passes the real one; tests pass a chosen
/// uid to prove the refusal without forking.
///
/// Any transport failure is returned; a refused peer still gets
/// its `ERR` reply first, so the client learns why instead of
/// seeing a bare disconnect.
pub fn handle_connection(
    stream: &mut UnixStream,
    peer_uid: u32,
    handler: &mut dyn FnMut(&Command) -> Reply,
) -> std::io::Result<()> {
    if peer_uid != 0 {
        let _ = write_line(
            stream,
            &Reply::err("not root: the control channel is root-only").render(),
        );
        return Ok(());
    }
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let reply = match read_line(stream) {
        Ok(line) => match parse_command(&line) {
            Ok(cmd) => handler(&cmd),
            Err(e) => Reply::err(e),
        },
        Err(e) => Reply::err(format!("cannot read request: {e}")),
    };
    write_line(stream, &reply.render())
}

/// Read the peer's uid from a connected stream (`SO_PEERCRED`).
/// The caller passes this into [`handle_connection`].
pub fn connection_peer_uid(stream: &UnixStream) -> std::io::Result<u32> {
    Ok(sys::peer_cred(stream.as_raw_fd())?.uid)
}

/// Send one command to the control socket at `path` and return
/// PID 1's reply. A missing socket is reported as "cannot connect
/// … — is dracinit (PID 1) running?", not a bare OS error, and an
/// `ERR` reply is returned as `Err` carrying the reason, so
/// callers (`dracinit ctl`, the settings TUI) show one message
/// either way.
pub fn send_command_at(path: &str, cmd: &Command) -> Result<Reply, String> {
    let mut stream = UnixStream::connect(path)
        .map_err(|e| format!("cannot connect to {path}: {e} — is dracinit (PID 1) running?"))?;
    stream
        .set_read_timeout(Some(CLIENT_TIMEOUT))
        .map_err(|e| format!("cannot set a read timeout on {path}: {e}"))?;
    stream
        .set_write_timeout(Some(CLIENT_TIMEOUT))
        .map_err(|e| format!("cannot set a write timeout on {path}: {e}"))?;
    write_line(&mut stream, &render_command(cmd))
        .map_err(|e| format!("cannot send to {path}: {e}"))?;
    let line =
        read_line(&mut stream).map_err(|e| format!("cannot read a reply from {path}: {e}"))?;
    let reply = parse_reply(&line)?;
    if reply.ok {
        Ok(reply)
    } else {
        Err(reply.text)
    }
}

/// [`send_command_at`] against the live socket path.
pub fn send_command(cmd: &Command) -> Result<Reply, String> {
    send_command_at(SOCKET_PATH, cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn parse_valid_commands() {
        assert_eq!(
            parse_command("START dracdod.service").unwrap(),
            Command::Start("dracdod.service".to_string())
        );
        assert_eq!(
            parse_command("STOP idle.service").unwrap(),
            Command::Stop("idle.service".to_string())
        );
        assert_eq!(
            parse_command("RESTART x.service").unwrap(),
            Command::Restart("x.service".to_string())
        );
        assert_eq!(parse_command("STATUS").unwrap(), Command::Status(None));
        assert_eq!(
            parse_command("STATUS multi-user.target").unwrap(),
            Command::Status(Some("multi-user.target".to_string()))
        );
        assert_eq!(parse_command("LOCK").unwrap(), Command::Lock(None));
        assert_eq!(
            parse_command("LOCK alice").unwrap(),
            Command::Lock(Some("alice".to_string()))
        );
        // Surrounding whitespace is tolerated; the verb is not
        // case-folded (a typo must fail loudly, not half-work).
        assert_eq!(parse_command("  STATUS  ").unwrap(), Command::Status(None));
    }

    #[test]
    fn parse_rejects_bad_input() {
        for bad in [
            "",
            "   ",
            "start dracdod.service",
            "START",
            "STOP dracdod.service extra",
            "START /etc/passwd",
            "START ../x.service",
            "START x.target",
            "STATUS x",
            "STATUS x.service extra",
            "STATUS ../x.target",
            "LOCK alice bob",
            "LOCK ../alice",
            "LOCK /etc/passwd",
            "lock alice",
            "KILL dracdod.service",
        ] {
            assert!(parse_command(bad).is_err(), "'{bad}' must be rejected");
        }
    }

    #[test]
    fn reply_round_trips_through_parse() {
        for reply in [
            Reply::ok("started (pid 123)"),
            Reply::err("unknown unit 'x.service'"),
            Reply::ok(""),
        ] {
            assert_eq!(parse_reply(&reply.render()).unwrap(), reply);
        }
        assert!(parse_reply("GARBAGE").is_err());
        // A newline in caller detail never smuggles a second line.
        let r = Reply::ok("one\ntwo");
        assert_eq!(r.render(), "OK one two");
        assert_eq!(parse_reply(&r.render()).unwrap(), r);
    }

    #[test]
    fn render_command_round_trip() {
        for cmd in [
            Command::Start("a.service".to_string()),
            Command::Stop("a.service".to_string()),
            Command::Restart("a.service".to_string()),
            Command::Status(None),
            Command::Status(Some("a.target".to_string())),
            Command::Lock(None),
            Command::Lock(Some("alice".to_string())),
        ] {
            assert_eq!(parse_command(&render_command(&cmd)).unwrap(), cmd);
        }
    }

    fn temp_socket_path(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dracinit-ctl-test-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("sock")
    }

    /// Client + server over a real socket, with a fake handler
    /// that records what it was asked. The peer uid is passed in
    /// as 0 here (the allow path): the real credential lookup is
    /// covered by `sys::tests::peer_cred_reports_our_uid`, and the
    /// refusal is covered by `non_root_peer_is_refused` below —
    /// passing the runner's real uid would make this test fail on
    /// any non-root runner (the VPS runs it as uid 1001).
    #[test]
    fn client_server_round_trip() {
        let path = temp_socket_path("roundtrip");
        let path_s = path.to_string_lossy().to_string();
        let listener = bind_listener(&path_s).unwrap();
        // The socket file is root-only by construction.
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let seen: Arc<Mutex<Vec<Command>>> = Arc::new(Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        let handle = std::thread::spawn(move || {
            // bind_listener leaves the listener non-blocking (PID 1
            // polls it); the test thread blocks on accept instead.
            listener.set_nonblocking(false).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            let mut handler = move |cmd: &Command| -> Reply {
                seen2.lock().unwrap().push(cmd.clone());
                Reply::ok(format!("handled {cmd:?}"))
            };
            handle_connection(&mut stream, 0, &mut handler).unwrap();
        });
        let reply =
            send_command_at(&path_s, &Command::Start("dracdod.service".to_string())).unwrap();
        assert!(reply.ok);
        assert!(reply.text.contains("handled"));
        handle.join().unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Command::Start("dracdod.service".to_string())]
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn non_root_peer_is_refused_without_dispatch() {
        let path = temp_socket_path("nonroot");
        let path_s = path.to_string_lossy().to_string();
        let listener = bind_listener(&path_s).unwrap();
        let called = Arc::new(Mutex::new(false));
        let called2 = Arc::clone(&called);
        let handle = std::thread::spawn(move || {
            // bind_listener leaves the listener non-blocking (PID 1
            // polls it); the test thread blocks on accept instead.
            listener.set_nonblocking(false).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            let mut handler = move |_: &Command| -> Reply {
                *called2.lock().unwrap() = true;
                Reply::ok("must not happen")
            };
            // uid 1000: a non-root peer, whatever the runner is.
            handle_connection(&mut stream, 1000, &mut handler).unwrap();
        });
        let mut stream = UnixStream::connect(&path_s).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let line = read_line(&mut stream).unwrap();
        let reply = parse_reply(&line).unwrap();
        assert!(!reply.ok);
        assert!(reply.text.contains("not root"));
        handle.join().unwrap();
        assert!(!*called.lock().unwrap(), "handler must not run");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn garbage_request_gets_err_not_a_dispatch() {
        let path = temp_socket_path("garbage");
        let path_s = path.to_string_lossy().to_string();
        let listener = bind_listener(&path_s).unwrap();
        let called = Arc::new(Mutex::new(false));
        let called2 = Arc::clone(&called);
        let handle = std::thread::spawn(move || {
            // bind_listener leaves the listener non-blocking (PID 1
            // polls it); the test thread blocks on accept instead.
            listener.set_nonblocking(false).unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            let mut handler = move |_: &Command| -> Reply {
                *called2.lock().unwrap() = true;
                Reply::ok("must not happen")
            };
            handle_connection(&mut stream, 0, &mut handler).unwrap();
        });
        let mut stream = UnixStream::connect(&path_s).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write_line(&mut stream, "BOGUS x.service").unwrap();
        let line = read_line(&mut stream).unwrap();
        assert!(parse_reply(&line).unwrap().ok == false);
        handle.join().unwrap();
        assert!(!*called.lock().unwrap());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn missing_socket_reports_clearly() {
        let err = send_command_at(
            "/tmp/dracinit-ctl-test-no-such-dir/sock",
            &Command::Status(None),
        )
        .unwrap_err();
        assert!(err.contains("cannot connect"), "{err}");
        assert!(err.contains("is dracinit (PID 1) running?"), "{err}");
    }
}
