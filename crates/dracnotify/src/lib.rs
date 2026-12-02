//! `dracnotify` — the dracOS notification daemon protocol + store
//! (Phase 13 M5 step 1b, closes Phase 12 D8).
//!
//! The notification centre stops being in-memory-only: a daemon
//! (`dracnotifyd`) listens on a Unix stream socket, appends every
//! posted notification to an on-disk store, and answers `LIST` /
//! `DISMISS` / `CLEAR` from that store — so notifications survive a
//! shell restart. The shell (`dracdesk`) loads the store at start.
//!
//! Protocol (one command per line, replies one line unless noted;
//! max line 64 KiB, anything longer is rejected):
//!
//! ```text
//! POST <app>\t<title>\t<body>   -> OK <id>
//! LIST                          -> OK <n> + n record lines + END
//! DISMISS <id>                  -> OK | ERR no such notification
//! CLEAR                         -> OK
//! PING                          -> PONG
//! ```
//!
//! A record line is `id\treceived_at\tapp\ttitle\tbody` with
//! backslash escaping (`\` → `\\`, tab → `\t`, newline → `\n`,
//! CR → `\r`). The store file is append-only in shape: every
//! mutation rewrites it via a temp file + rename, so a crash
//! mid-write never leaves a torn file behind.
//!
//! Posting a notification is not privileged — the same trust model
//! as the in-memory centre — so the socket needs no peer
//! credential check (unlike `dracdo`'s socket). Any local user may
//! post; the daemon never executes anything from a notification.

use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// Default daemon socket (production).
pub const DEFAULT_SOCKET: &str = "/run/dracnotify.sock";
/// Default on-disk store (production).
pub const DEFAULT_STORE: &str = "/var/lib/dracos/notifications/notifications.log";
/// Maximum length of one protocol line (command or record).
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Maximum records the store keeps; the oldest is evicted on
/// append past the cap, so the file never grows unboundedly.
pub const STORE_CAP: usize = 100;

/// One notification. `received_at` is seconds since the Unix epoch
/// (UTC) — the same fields as `dracdesk`'s `Notification`, so the
/// centre maps 1:1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub id: u64,
    pub app: String,
    pub title: String,
    pub body: String,
    pub received_at: u64,
}

impl Notification {
    pub fn new(id: u64, app: &str, title: &str, body: &str, received_at: u64) -> Self {
        Notification {
            id,
            app: app.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            received_at,
        }
    }
}

// ------------------------------------------------------------ escaping

/// Escape one text field for a tab-separated line.
pub fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Unescape one text field. A trailing lone backslash or an unknown
/// escape is an error — the line is malformed, not silently fixed.
pub fn unescape_field(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => {
                return Err(format!("bad escape \\{other} in field"));
            }
            None => return Err("trailing backslash in field".to_string()),
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ records

/// Encode one record as a store/protocol line (no trailing newline).
pub fn encode_record(n: &Notification) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}",
        n.id,
        n.received_at,
        escape_field(&n.app),
        escape_field(&n.title),
        escape_field(&n.body)
    )
}

/// Decode one record line. Exactly 5 tab-separated fields; the
/// text fields are unescaped.
pub fn decode_record(line: &str) -> Result<Notification, String> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 5 {
        return Err(format!("record has {} fields, expected 5", parts.len()));
    }
    let id: u64 = parts[0]
        .parse()
        .map_err(|_| format!("record id {:?} is not a number", parts[0]))?;
    let received_at: u64 = parts[1]
        .parse()
        .map_err(|_| format!("record timestamp {:?} is not a number", parts[1]))?;
    Ok(Notification {
        id,
        app: unescape_field(parts[2])?,
        title: unescape_field(parts[3])?,
        body: unescape_field(parts[4])?,
        received_at,
    })
}

// ------------------------------------------------------------ store

/// The on-disk notification store: one record per line at `path`.
#[derive(Debug, Clone)]
pub struct NotificationStore {
    pub path: PathBuf,
}

impl NotificationStore {
    pub fn new(path: &Path) -> Self {
        NotificationStore {
            path: path.to_path_buf(),
        }
    }

    /// Default store path (production).
    pub fn default_path() -> PathBuf {
        PathBuf::from(DEFAULT_STORE)
    }

    /// Load all records in file order (oldest first). A missing file
    /// is an empty store, not an error. A malformed line is skipped
    /// and counted, never fatal. Returns `(records, skipped)`.
    pub fn load(&self) -> (Vec<Notification>, usize) {
        let mut records = Vec::new();
        let mut skipped = 0usize;
        let Ok(contents) = fs::read_to_string(&self.path) else {
            return (records, skipped);
        };
        for line in contents.lines() {
            if line.is_empty() {
                continue;
            }
            match decode_record(line) {
                Ok(n) => records.push(n),
                Err(_) => skipped += 1,
            }
        }
        (records, skipped)
    }

    /// Write `records` atomically (temp file + rename). Creates the
    /// parent directory when needed.
    pub fn save(&self, records: &[Notification]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let tmp = self.path.with_extension("tmp");
        let mut text = String::new();
        for n in records {
            text.push_str(&encode_record(n));
            text.push('\n');
        }
        fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &self.path)
            .map_err(|e| format!("cannot rename {}: {e}", tmp.display()))?;
        Ok(())
    }

    /// Append a notification, assigning the next id (max + 1, so ids
    /// stay monotonic across restarts). Evicts the oldest records
    /// past the cap. Returns the assigned id.
    pub fn append(
        &mut self,
        app: &str,
        title: &str,
        body: &str,
        received_at: u64,
    ) -> Result<u64, String> {
        let (mut records, _) = self.load();
        let id = records.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        records.push(Notification::new(id, app, title, body, received_at));
        while records.len() > STORE_CAP {
            records.remove(0);
        }
        self.save(&records)?;
        Ok(id)
    }

    /// Dismiss one notification by id. `false` means no such id —
    /// a no-op, never an error.
    pub fn dismiss(&mut self, id: u64) -> Result<bool, String> {
        let (mut records, _) = self.load();
        let before = records.len();
        records.retain(|n| n.id != id);
        if records.len() == before {
            return Ok(false);
        }
        self.save(&records)?;
        Ok(true)
    }

    /// Remove all records.
    pub fn clear(&mut self) -> Result<(), String> {
        self.save(&[])
    }
}

// ------------------------------------------------------------ protocol

/// One decoded client command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Post {
        app: String,
        title: String,
        body: String,
    },
    List,
    Dismiss(u64),
    Clear,
    Ping,
}

/// Encode a command as one protocol line (no trailing newline).
pub fn encode_command(cmd: &Command) -> String {
    match cmd {
        Command::Post { app, title, body } => format!(
            "POST {}\t{}\t{}",
            escape_field(app),
            escape_field(title),
            escape_field(body)
        ),
        Command::List => "LIST".to_string(),
        Command::Dismiss(id) => format!("DISMISS {id}"),
        Command::Clear => "CLEAR".to_string(),
        Command::Ping => "PING".to_string(),
    }
}

/// Decode one protocol line. Strict: unknown commands, wrong field
/// counts, and bad escapes are errors.
pub fn decode_command(line: &str) -> Result<Command, String> {
    if line.len() > MAX_LINE_BYTES {
        return Err(format!(
            "command line {} bytes exceeds the {} byte cap",
            line.len(),
            MAX_LINE_BYTES
        ));
    }
    let (verb, rest) = match line.split_once(' ') {
        Some((v, r)) => (v, Some(r)),
        None => (line, None),
    };
    match verb {
        "POST" => {
            let rest = rest.ok_or_else(|| "POST needs app, title and body".to_string())?;
            let parts: Vec<&str> = rest.split('\t').collect();
            if parts.len() != 3 {
                return Err(format!(
                    "POST has {} fields, expected 3 (app, title, body)",
                    parts.len()
                ));
            }
            Ok(Command::Post {
                app: unescape_field(parts[0])?,
                title: unescape_field(parts[1])?,
                body: unescape_field(parts[2])?,
            })
        }
        "LIST" => {
            if rest.is_some() {
                return Err("LIST takes no arguments".to_string());
            }
            Ok(Command::List)
        }
        "DISMISS" => {
            let rest = rest.ok_or_else(|| "DISMISS needs an id".to_string())?;
            let id: u64 = rest
                .trim()
                .parse()
                .map_err(|_| format!("DISMISS id {rest:?} is not a number"))?;
            Ok(Command::Dismiss(id))
        }
        "CLEAR" => {
            if rest.is_some() {
                return Err("CLEAR takes no arguments".to_string());
            }
            Ok(Command::Clear)
        }
        "PING" => {
            if rest.is_some() {
                return Err("PING takes no arguments".to_string());
            }
            Ok(Command::Ping)
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

/// A decoded daemon reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    OkId(u64),
    OkList(Vec<Notification>),
    Ok,
    Pong,
    Err(String),
}

/// Handle one command against `store`, returning the reply lines
/// (without trailing newlines). This is the daemon core, unit-testable
/// without a socket.
pub fn handle_command(store: &mut NotificationStore, cmd: &Command) -> Vec<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match cmd {
        Command::Post { app, title, body } => match store.append(app, title, body, now) {
            Ok(id) => vec![format!("OK {id}")],
            Err(e) => vec![format!("ERR {e}")],
        },
        Command::List => {
            let (records, _) = store.load();
            let mut out = vec![format!("OK {}", records.len())];
            for n in &records {
                out.push(encode_record(n));
            }
            out.push("END".to_string());
            out
        }
        Command::Dismiss(id) => match store.dismiss(*id) {
            Ok(true) => vec!["OK".to_string()],
            Ok(false) => vec!["ERR no such notification".to_string()],
            Err(e) => vec![format!("ERR {e}")],
        },
        Command::Clear => match store.clear() {
            Ok(()) => vec!["OK".to_string()],
            Err(e) => vec![format!("ERR {e}")],
        },
        Command::Ping => vec!["PONG".to_string()],
    }
}

/// Decode reply lines into a `Reply`. `lines` is the full reply:
/// one line, except `LIST` which is `OK n` + n record lines + `END`.
pub fn decode_reply(lines: &[String]) -> Result<Reply, String> {
    let Some(first) = lines.first() else {
        return Err("empty reply".to_string());
    };
    if first == "PONG" {
        if lines.len() != 1 {
            return Err("PONG with trailing lines".to_string());
        }
        return Ok(Reply::Pong);
    }
    if first == "OK" {
        if lines.len() != 1 {
            return Err("OK with trailing lines".to_string());
        }
        return Ok(Reply::Ok);
    }
    if let Some(id) = first.strip_prefix("OK ") {
        // Either `OK <id>` (one line) or `OK <n>` + records + END.
        if lines.len() == 1 {
            let id: u64 = id
                .parse()
                .map_err(|_| format!("reply id {id:?} is not a number"))?;
            return Ok(Reply::OkId(id));
        }
        let n: usize = id
            .parse()
            .map_err(|_| format!("reply count {id:?} is not a number"))?;
        if lines.len() != n + 2 || lines.last().map(|s| s.as_str()) != Some("END") {
            return Err(format!(
                "LIST reply has {} lines for {n} records (expected {})",
                lines.len(),
                n + 2
            ));
        }
        let mut records = Vec::with_capacity(n);
        for line in &lines[1..lines.len() - 1] {
            records.push(decode_record(line)?);
        }
        return Ok(Reply::OkList(records));
    }
    if let Some(msg) = first.strip_prefix("ERR ") {
        return Ok(Reply::Err(msg.to_string()));
    }
    Err(format!("unrecognised reply {first:?}"))
}

// ------------------------------------------------------------ client

/// A client for one daemon connection: send one command, read the
/// reply. A connection carries exactly one command, like `dracdo`'s
/// one-shot requests.
pub struct Client {
    stream: UnixStream,
}

impl Client {
    pub fn connect(socket_path: &Path) -> Result<Client, String> {
        let stream = UnixStream::connect(socket_path)
            .map_err(|e| format!("cannot connect to {}: {e}", socket_path.display()))?;
        Ok(Client { stream })
    }

    /// Send `cmd` and read the full reply. Consumes the client: a
    /// connection carries exactly one command, so a second call on
    /// the same connection would write to a closed socket.
    pub fn call(mut self, cmd: &Command) -> Result<Reply, String> {
        let line = encode_command(cmd);
        if line.len() > MAX_LINE_BYTES {
            return Err("command line exceeds the 64 KiB cap".to_string());
        }
        self.stream
            .write_all(line.as_bytes())
            .and_then(|()| self.stream.write_all(b"\n"))
            .map_err(|e| format!("cannot send command: {e}"))?;
        self.stream
            .flush()
            .map_err(|e| format!("cannot flush command: {e}"))?;
        let mut reader = BufReader::new(
            self.stream
                .try_clone()
                .map_err(|e| format!("cannot clone stream: {e}"))?,
        );
        let mut lines: Vec<String> = Vec::new();
        loop {
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| format!("cannot read reply: {e}"))?;
            if n == 0 {
                return Err("daemon closed the connection mid-reply".to_string());
            }
            if line.len() > MAX_LINE_BYTES + 1 {
                return Err("reply line exceeds the 64 KiB cap".to_string());
            }
            let line = line.trim_end_matches(['\r', '\n']).to_string();
            let is_list_head =
                lines.is_empty() && matches!(cmd, Command::List) && line.starts_with("OK ");
            lines.push(line);
            if is_list_head {
                continue; // record lines + END follow
            }
            if matches!(cmd, Command::List) && lines.len() > 1 && lines.last().unwrap() == "END" {
                break;
            }
            if !matches!(cmd, Command::List) {
                break;
            }
        }
        decode_reply(&lines)
    }
}

// ------------------------------------------------------------ daemon

/// Serve forever on `socket_path`, persisting to `store_path`.
/// Single-threaded accept loop; each connection carries one
/// command and is handled inline (commands are tiny). Removes a
/// stale socket file before binding.
pub fn run_daemon(socket_path: &Path, store_path: &Path) -> Result<(), String> {
    run_daemon_with_ready(socket_path, store_path, || {})
}

/// As `run_daemon`, but calls `on_ready` once the socket is bound
/// and listening (the daemon binary prints `DRACNOTIFYD-READY`
/// from it; the library stays silent for tests).
pub fn run_daemon_with_ready(
    socket_path: &Path,
    store_path: &Path,
    on_ready: impl FnOnce(),
) -> Result<(), String> {
    if socket_path.exists() {
        fs::remove_file(socket_path)
            .map_err(|e| format!("cannot remove stale socket {}: {e}", socket_path.display()))?;
    }
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create socket dir {}: {e}", parent.display()))?;
        }
    }
    let listener = UnixListener::bind(socket_path)
        .map_err(|e| format!("cannot bind {}: {e}", socket_path.display()))?;
    on_ready();
    let mut store = NotificationStore::new(store_path);
    for conn in listener.incoming() {
        let stream = match conn {
            Ok(s) => s,
            Err(_) => continue,
        };
        serve_one(stream, &mut store);
    }
    Ok(())
}

fn serve_one(stream: UnixStream, store: &mut NotificationStore) {
    let mut reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(_) => return,
    };
    // One command per connection; cap the read so a client that
    // streams forever cannot grow the daemon's memory.
    let mut limited = reader.by_ref().take((MAX_LINE_BYTES + 1) as u64);
    let mut line = String::new();
    let reply_lines: Vec<String> = match limited.read_line(&mut line) {
        Ok(0) => return,
        Ok(_) => {
            if line.len() > MAX_LINE_BYTES + 1 {
                vec!["ERR command line exceeds the 64 KiB cap".to_string()]
            } else {
                let line = line.trim_end_matches(['\r', '\n']);
                match decode_command(line) {
                    Ok(cmd) => handle_command(store, &cmd),
                    Err(e) => vec![format!("ERR {e}")],
                }
            }
        }
        Err(_) => return,
    };
    let mut writer = BufWriter::new(stream);
    for l in &reply_lines {
        if writer.write_all(l.as_bytes()).is_err() {
            return;
        }
        if writer.write_all(b"\n").is_err() {
            return;
        }
    }
    let _ = writer.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn store_in(dir: &Path) -> NotificationStore {
        NotificationStore::new(&dir.join("notifications.log"))
    }

    #[test]
    fn record_round_trip_with_escapes() {
        let n = Notification::new(
            7,
            "Files",
            "USB\tdrive\nconnected\rnow",
            "back\\slash and\ttab",
            1_795_531_920,
        );
        let line = encode_record(&n);
        assert!(!line.contains('\t') || line.matches('\t').count() == 4);
        let back = decode_record(&line).expect("round-trip must parse");
        assert_eq!(back, n);
        // The escaping is what makes the field count exact: the
        // raw tab/newline never reach the line as separators.
        assert!(line.contains("\\t"));
        assert!(line.contains("\\n"));
        assert!(line.contains("\\r"));
        assert!(line.contains("\\\\"));
    }

    #[test]
    fn record_decode_rejects_bad_lines() {
        assert!(decode_record("1\t2\tapp\ttitle").is_err()); // 4 fields
        assert!(decode_record("x\t2\tapp\ttitle\tbody").is_err()); // bad id
        assert!(decode_record("1\tx\tapp\ttitle\tbody").is_err()); // bad ts
        assert!(decode_record("1\t2\tapp\tbad\\q\tbody").is_err()); // bad escape in title
        assert!(decode_record("1\t2\tapp\ttitle\tbody\\").is_err()); // trailing backslash
        assert!(decode_record("").is_err());
    }

    #[test]
    fn store_round_trip_and_malformed_lines() {
        let dir = tmp_dir("dracnotify-store");
        let mut store = store_in(&dir);
        // Missing file loads empty.
        let (records, skipped) = store.load();
        assert!(records.is_empty() && skipped == 0);
        let id1 = store.append("A", "First", "hello", 100).unwrap();
        let id2 = store.append("B", "Second", "tab\there", 200).unwrap();
        assert_eq!((id1, id2), (1, 2));
        // A malformed line + a blank line in the file are skipped.
        let mut text = fs::read_to_string(&store.path).unwrap();
        text.push_str("garbage line\n\n");
        fs::write(&store.path, text).unwrap();
        let (records, skipped) = store.load();
        assert_eq!(records.len(), 2);
        assert_eq!(skipped, 1);
        assert_eq!(records[1].body, "tab\there");
        // Ids stay monotonic across a reload.
        let id3 = store.append("C", "Third", "x", 300).unwrap();
        assert_eq!(id3, 3);
    }

    #[test]
    fn store_cap_evicts_oldest() {
        let dir = tmp_dir("dracnotify-cap");
        let mut store = store_in(&dir);
        for i in 0..STORE_CAP + 5 {
            store.append("A", &format!("n{i}"), "b", i as u64).unwrap();
        }
        let (records, _) = store.load();
        assert_eq!(records.len(), STORE_CAP);
        assert_eq!(records[0].title, "n5");
        assert_eq!(records[STORE_CAP - 1].title, format!("n{}", STORE_CAP + 4));
    }

    #[test]
    fn store_dismiss_and_clear() {
        let dir = tmp_dir("dracnotify-dismiss");
        let mut store = store_in(&dir);
        let a = store.append("A", "one", "b", 1).unwrap();
        let b = store.append("A", "two", "b", 2).unwrap();
        assert!(store.dismiss(a).unwrap());
        assert!(!store.dismiss(a).unwrap()); // already gone: no-op
        assert!(!store.dismiss(9999).unwrap()); // unknown id: no-op
        let (records, _) = store.load();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, b);
        store.clear().unwrap();
        let (records, _) = store.load();
        assert!(records.is_empty());
        // The file still exists (empty) after clear.
        assert!(store.path.exists());
    }

    #[test]
    fn command_encode_decode() {
        let post = Command::Post {
            app: "Files".to_string(),
            title: "t\twith tab".to_string(),
            body: "line1\nline2".to_string(),
        };
        assert_eq!(decode_command(&encode_command(&post)).unwrap(), post);
        assert_eq!(
            decode_command(&encode_command(&Command::List)).unwrap(),
            Command::List
        );
        assert_eq!(
            decode_command(&encode_command(&Command::Dismiss(42))).unwrap(),
            Command::Dismiss(42)
        );
        assert_eq!(
            decode_command(&encode_command(&Command::Clear)).unwrap(),
            Command::Clear
        );
        assert_eq!(
            decode_command(&encode_command(&Command::Ping)).unwrap(),
            Command::Ping
        );
        assert!(decode_command("BOGUS").is_err());
        assert!(decode_command("LIST extra").is_err());
        assert!(decode_command("DISMISS nope").is_err());
        assert!(decode_command("POST only-one-field").is_err());
        assert!(decode_command("POST a\tb").is_err());
        // Over-long line rejected.
        let big = format!("POST {}", "x".repeat(MAX_LINE_BYTES));
        assert!(decode_command(&big).is_err());
    }

    #[test]
    fn handle_command_covers_all_verbs() {
        let dir = tmp_dir("dracnotify-handle");
        let mut store = store_in(&dir);
        let post = Command::Post {
            app: "Term".to_string(),
            title: "Build finished".to_string(),
            body: "ok".to_string(),
        };
        assert_eq!(handle_command(&mut store, &post), vec!["OK 1"]);
        assert_eq!(handle_command(&mut store, &Command::Ping), vec!["PONG"]);
        let list = handle_command(&mut store, &Command::List);
        assert_eq!(list[0], "OK 1");
        assert_eq!(list.len(), 3); // OK n + 1 record + END
        assert_eq!(list[2], "END");
        let reply = decode_reply(&list).unwrap();
        assert!(matches!(reply, Reply::OkList(ref r) if r.len() == 1));
        assert_eq!(
            handle_command(&mut store, &Command::Dismiss(99)),
            vec!["ERR no such notification"]
        );
        assert_eq!(handle_command(&mut store, &Command::Dismiss(1)), vec!["OK"]);
        assert_eq!(handle_command(&mut store, &Command::Clear), vec!["OK"]);
        let list = handle_command(&mut store, &Command::List);
        assert_eq!(list, vec!["OK 0", "END"]);
    }

    #[test]
    fn reply_decode_rejects_malformed() {
        assert!(decode_reply(&[]).is_err());
        assert!(decode_reply(&["WAT".to_string()]).is_err());
        assert_eq!(decode_reply(&["PONG".to_string()]).unwrap(), Reply::Pong);
        assert_eq!(decode_reply(&["OK".to_string()]).unwrap(), Reply::Ok);
        assert_eq!(decode_reply(&["OK 5".to_string()]).unwrap(), Reply::OkId(5));
        assert_eq!(
            decode_reply(&["ERR boom".to_string()]).unwrap(),
            Reply::Err("boom".to_string())
        );
        // LIST count/lines mismatch.
        assert!(decode_reply(&["OK 2".to_string(), "END".to_string()]).is_err());
        assert!(decode_reply(&["OK 1".to_string(), "1\t2\ta\tt\tb".to_string()]).is_err());
    }

    #[test]
    fn daemon_round_trip_and_persistence() {
        let dir = tmp_dir("dracnotify-daemon");
        let socket = dir.join("notify.sock");
        let store_path = dir.join("notifications.log");
        // Spawn the daemon on a thread; it blocks on accept, and
        // the test process exiting ends it (documented, like the
        // dracdo daemon tests' long-lived listener).
        let sock2 = socket.clone();
        let store2 = store_path.clone();
        std::thread::spawn(move || {
            let _ = run_daemon(&sock2, &store2);
        });
        // Wait for the socket to appear.
        for _ in 0..100 {
            if socket.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(socket.exists(), "daemon socket never appeared");
        // One command per connection: a fresh client per call.
        let ping = Client::connect(&socket)
            .expect("connect")
            .call(&Command::Ping)
            .unwrap();
        assert_eq!(ping, Reply::Pong);
        let id = match Client::connect(&socket)
            .expect("connect")
            .call(&Command::Post {
                app: "Store".to_string(),
                title: "Hello".to_string(),
                body: "persist me".to_string(),
            })
            .unwrap()
        {
            Reply::OkId(id) => id,
            other => panic!("POST reply: {other:?}"),
        };
        assert_eq!(id, 1);
        let list = match Client::connect(&socket)
            .unwrap()
            .call(&Command::List)
            .unwrap()
        {
            Reply::OkList(r) => r,
            other => panic!("LIST reply: {other:?}"),
        };
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Hello");
        // Persistence proof: the store file on disk already holds
        // the record — a fresh store handle reads it back.
        let (records, _) = NotificationStore::new(&store_path).load();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, 1);
        // Dismiss over the socket, then LIST is empty.
        assert_eq!(
            Client::connect(&socket)
                .unwrap()
                .call(&Command::Dismiss(1))
                .unwrap(),
            Reply::Ok
        );
        let list = match Client::connect(&socket)
            .unwrap()
            .call(&Command::List)
            .unwrap()
        {
            Reply::OkList(r) => r,
            other => panic!("LIST reply: {other:?}"),
        };
        assert!(list.is_empty());
        // A second daemon on the same store file sees the same
        // (now empty) state — restart persistence.
        let socket2 = dir.join("notify2.sock");
        let sock3 = socket2.clone();
        let store3 = store_path.clone();
        std::thread::spawn(move || {
            let _ = run_daemon(&sock3, &store3);
        });
        for _ in 0..100 {
            if socket2.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let list = match Client::connect(&socket2)
            .unwrap()
            .call(&Command::List)
            .unwrap()
        {
            Reply::OkList(r) => r,
            other => panic!("LIST reply: {other:?}"),
        };
        assert!(list.is_empty());
        // Unknown command over the wire → ERR, connection stays usable.
        let mut raw = UnixStream::connect(&socket).unwrap();
        raw.write_all(b"BOGUS\n").unwrap();
        let mut reader = BufReader::new(raw.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("ERR"));
    }
}
