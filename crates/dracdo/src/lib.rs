//! `dracdo` — privilege escalation for dracOS (Phase 7 M3).
//!
//! `dracdo` is a client plus a root daemon (`dracdod`); there is no
//! setuid/setgid file of any kind in the image. The daemon listens on
//! a Unix socket (`/run/dracdo.sock`, 0666 — any local user must be
//! able to connect; the boundary is the policy file plus
//! `SO_PEERCRED`, not the socket mode, the same model as sudo's
//! setuid binary), identifies the caller by `SO_PEERCRED`
//! never trusts a client-supplied uid), matches
//! `/etc/dracdo.conf` rules (user/group, target user, command +
//! argument glob, require-password flag, per-rule timeout), and, when
//! a rule requires authentication, verifies the password through the
//! dracpam `dracdo` service (the client reads it from its tty with
//! echo off and sends it over the socket; the daemon zeroizes the
//! buffer immediately after verification).
//!
//! The command's stdio is the client's own stdin/stdout/stderr,
//! passed to the daemon with `SCM_RIGHTS` in the request message, so
//! the daemon's exec child writes straight to the caller's terminal
//! or pipes. The daemon forks one handler child per connection; the
//! handler forks the command, waits for it (killing it past the
//! rule's timeout), and reports the exit status back over the
//! socket. The policy file is re-read on SIGHUP; a malformed policy
//! fails closed (deny all) and is logged.
//!
//! Policy file format (`/etc/dracdo.conf`), one rule per line:
//! ```text
//! # comment
//! <subject> <target> <auth|nopass> [timeout=N] <command> [arg-glob ...]
//! ```
//! * subject: a username, or `%group` for a group.
//! * target: a username, or `*` for any target user.
//! * command: an absolute path, or `*` for any command.
//! * arg-glob: `*` matches any sequence, `?` matches one character;
//!   a trailing `*` pattern matches all remaining arguments; with no
//!   patterns the command must take no arguments. The first matching
//!   rule wins; no matching rule means deny.
//! * `timeout=N` (1..=86400 seconds, 0 = no timeout when absent).
//!
//! The environment of the executed command is scrubbed to a fixed
//! allowlist (`TERM`, `LANG`, `LC_*` passed through when printable)
//! plus `HOME`/`USER`/`LOGNAME`/`SHELL`/`PATH` set from the target
//! account and `DRACDO_USER` set to the caller. The daemon never
//! executes anything it has not matched against a rule, and it never
//! follows a client-supplied uid, path, or environment variable.

use std::path::PathBuf;

pub mod sys;

/// The built-in default policy (the file shipped as
/// `/etc/dracdo.conf`). Members of `wheel` may run any command as
/// root after authenticating; nobody else is granted anything.
pub const DEFAULT_CONFIG: &str = include_str!("../dracdo.conf");

/// Default socket path (production).
pub const DEFAULT_SOCKET: &str = "/run/dracdo.sock";

/// Default policy path (production).
pub const DEFAULT_CONFIG_PATH: &str = "/etc/dracdo.conf";

/// Maximum policy file size (1 MiB) and maximum rules, so a hostile
/// or corrupt file cannot make the daemon allocate unboundedly.
pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;
pub const MAX_RULES: usize = 1024;

/// Maximum length of one request field / frame payload (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Maximum length of one protocol reply line.
pub const MAX_LINE_BYTES: usize = 4096;

/// Authentication attempts allowed per connection.
pub const MAX_AUTH_ATTEMPTS: u32 = 3;

/// Who the caller is: username, uid, primary gid, and group names
/// (primary group first, then supplementary groups).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub groups: Vec<String>,
}

/// A rule's subject: one user, or one group (`%name` in the file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    User(String),
    Group(String),
}

/// A rule's target: one user, or any user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    User(String),
    Any,
}

/// A rule's command: one absolute path, or any command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Path(String),
    Any,
}

/// One parsed `/etc/dracdo.conf` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub subject: Subject,
    pub target: Target,
    /// True when the caller must authenticate (password) first.
    pub require_auth: bool,
    /// Seconds the command may run; 0 = no timeout.
    pub timeout_secs: u32,
    pub command: Command,
    /// Argument glob patterns (see the module docs).
    pub arg_patterns: Vec<String>,
}

/// The parsed policy file: ordered rules, first match wins.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    pub rules: Vec<Rule>,
}

impl Policy {
    /// An empty policy: denies everything.
    pub fn deny_all() -> Policy {
        Policy { rules: Vec::new() }
    }

    /// The built-in default policy.
    pub fn default() -> Policy {
        Policy::parse(DEFAULT_CONFIG).expect("built-in dracdo.conf must parse")
    }

    /// Parse policy text. Strict: a malformed line, an unknown
    /// subject/target/auth flag, a bad timeout, a relative command,
    /// or a bad name is an error — the caller must fail closed.
    pub fn parse(text: &str) -> Result<Policy, String> {
        if text.len() > MAX_CONFIG_BYTES {
            return Err(format!(
                "dracdo.conf: file too large ({} bytes, max {MAX_CONFIG_BYTES})",
                text.len()
            ));
        }
        let mut rules = Vec::new();
        for (lineno, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.len() > 1024 {
                return Err(format!("dracdo.conf:{}: line too long", lineno + 1));
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 4 {
                return Err(format!(
                    "dracdo.conf:{}: expected 'subject target auth|nopass [timeout=N] command [args...]', got: {line}",
                    lineno + 1
                ));
            }
            let subject =
                parse_subject(fields[0]).map_err(|e| format!("dracdo.conf:{}: {e}", lineno + 1))?;
            let target =
                parse_target(fields[1]).map_err(|e| format!("dracdo.conf:{}: {e}", lineno + 1))?;
            let require_auth = match fields[2] {
                "auth" => true,
                "nopass" => false,
                other => {
                    return Err(format!(
                        "dracdo.conf:{}: auth flag must be 'auth' or 'nopass', got '{other}'",
                        lineno + 1
                    ))
                }
            };
            let mut idx = 3;
            let mut timeout_secs: u32 = 0;
            if let Some(rest) = fields.get(idx) {
                if let Some(v) = rest.strip_prefix("timeout=") {
                    let n: u32 = v.parse().map_err(|_| {
                        format!(
                            "dracdo.conf:{}: timeout must be a number, got '{v}'",
                            lineno + 1
                        )
                    })?;
                    if !(1..=86400).contains(&n) {
                        return Err(format!(
                            "dracdo.conf:{}: timeout {n} out of range 1..=86400",
                            lineno + 1
                        ));
                    }
                    timeout_secs = n;
                    idx += 1;
                }
            }
            let Some(cmd) = fields.get(idx) else {
                return Err(format!("dracdo.conf:{}: missing command", lineno + 1));
            };
            let command =
                parse_command(cmd).map_err(|e| format!("dracdo.conf:{}: {e}", lineno + 1))?;
            let arg_patterns: Vec<String> =
                fields[idx + 1..].iter().map(|s| s.to_string()).collect();
            // A `*` pattern in a non-final position still means
            // "one argument, any value" — only a trailing `*`
            // matches the remaining arguments. That is the documented
            // behaviour; no special-casing is needed here.
            rules.push(Rule {
                subject,
                target,
                require_auth,
                timeout_secs,
                command,
                arg_patterns,
            });
            if rules.len() > MAX_RULES {
                return Err(format!("dracdo.conf: too many rules (max {MAX_RULES})"));
            }
        }
        Ok(Policy { rules })
    }

    /// The first rule that allows `caller` to run `command` with
    /// `args` as `target`, or `None` when no rule allows it.
    pub fn allows(
        &self,
        caller: &Caller,
        target: &str,
        command: &str,
        args: &[String],
    ) -> Option<&Rule> {
        self.rules.iter().find(|r| {
            subject_matches(&r.subject, caller)
                && target_matches(&r.target, target)
                && command_matches(&r.command, command)
                && args_match(&r.arg_patterns, args)
        })
    }
}

fn parse_subject(s: &str) -> Result<Subject, String> {
    if let Some(group) = s.strip_prefix('%') {
        dracaccount::validate_name(group)
            .map_err(|e| format!("bad group subject '%{group}': {e}"))?;
        Ok(Subject::Group(group.to_string()))
    } else {
        dracaccount::validate_name(s).map_err(|e| format!("bad user subject '{s}': {e}"))?;
        Ok(Subject::User(s.to_string()))
    }
}

fn parse_target(s: &str) -> Result<Target, String> {
    if s == "*" {
        Ok(Target::Any)
    } else {
        dracaccount::validate_name(s).map_err(|e| format!("bad target user '{s}': {e}"))?;
        Ok(Target::User(s.to_string()))
    }
}

fn parse_command(s: &str) -> Result<Command, String> {
    if s == "*" {
        Ok(Command::Any)
    } else if s.starts_with('/') {
        if s.contains('\0') {
            return Err(format!("bad command '{s}': contains NUL"));
        }
        Ok(Command::Path(s.to_string()))
    } else {
        Err(format!(
            "command must be an absolute path or '*', got '{s}'"
        ))
    }
}

fn subject_matches(subject: &Subject, caller: &Caller) -> bool {
    match subject {
        Subject::User(name) => caller.name == *name,
        Subject::Group(group) => caller.groups.iter().any(|g| g == group),
    }
}

fn target_matches(target: &Target, name: &str) -> bool {
    match target {
        Target::Any => true,
        Target::User(u) => u == name,
    }
}

fn command_matches(command: &Command, path: &str) -> bool {
    match command {
        Command::Any => path.starts_with('/'),
        Command::Path(p) => p == path,
    }
}

/// Glob match: `*` matches any (possibly empty) sequence, `?`
/// matches exactly one character; anything else matches literally.
/// The whole string must match.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_at(&p, 0, &t, 0)
}

fn glob_match_at(p: &[char], mut pi: usize, t: &[char], mut ti: usize) -> bool {
    // Iterative wildcard match with backtracking on the last `*`.
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            // The last `*` swallows one more character.
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Do `patterns` match `args`? With no patterns the command must
/// take no arguments; otherwise each pattern matches one argument,
/// except a trailing `*` pattern, which matches all remaining
/// arguments (including zero).
pub fn args_match(patterns: &[String], args: &[String]) -> bool {
    if patterns.is_empty() {
        return args.is_empty();
    }
    let mut i = 0;
    for (j, pat) in patterns.iter().enumerate() {
        if pat == "*" && j == patterns.len() - 1 {
            return true; // trailing `*` swallows the rest.
        }
        if i >= args.len() || !glob_match(pat, &args[i]) {
            return false;
        }
        i += 1;
    }
    i == args.len()
}

// ------------------------------------------------------------ protocol

/// Encode a request: target user + argv. Length-prefixed fields
/// (u32 big-endian length + bytes); the daemon rejects anything
/// over [`MAX_FRAME_BYTES`] or with a bad count.
pub fn encode_request(target: &str, argv: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(argv.len() as u32).to_be_bytes());
    push_field(&mut out, target.as_bytes());
    for arg in argv {
        push_field(&mut out, arg.as_bytes());
    }
    out
}

fn push_field(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// Decode a request. Strict: counts and lengths must fit inside the
/// buffer, fields must be valid UTF-8, argv must be non-empty, and
/// the target must be a valid username.
pub fn decode_request(bytes: &[u8]) -> Result<(String, Vec<String>), String> {
    let mut off = 0usize;
    let take_u32 = |off: &mut usize| -> Result<u32, String> {
        if *off + 4 > bytes.len() {
            return Err("request truncated (u32)".to_string());
        }
        let v = u32::from_be_bytes([
            bytes[*off],
            bytes[*off + 1],
            bytes[*off + 2],
            bytes[*off + 3],
        ]);
        *off += 4;
        Ok(v)
    };
    let take_field = |off: &mut usize| -> Result<String, String> {
        let len = take_u32(off)? as usize;
        if len > MAX_FRAME_BYTES || *off + len > bytes.len() {
            return Err("request field length out of bounds".to_string());
        }
        let s = std::str::from_utf8(&bytes[*off..*off + len])
            .map_err(|_| "request field is not valid UTF-8".to_string())?;
        *off += len;
        Ok(s.to_string())
    };
    let argc = take_u32(&mut off)?;
    if argc == 0 || argc > 1024 {
        return Err(format!("request argc {argc} out of range 1..=1024"));
    }
    let target = take_field(&mut off)?;
    dracaccount::validate_name(&target).map_err(|e| format!("request target user invalid: {e}"))?;
    let mut argv = Vec::with_capacity(argc as usize);
    for _ in 0..argc {
        argv.push(take_field(&mut off)?);
    }
    if off != bytes.len() {
        return Err("request has trailing bytes".to_string());
    }
    Ok((target, argv))
}

/// Encode a password for the wire: one length-prefixed field.
/// The caller must zeroize the password buffer after sending.
pub fn encode_password(password: &str) -> Vec<u8> {
    let mut out = Vec::new();
    push_field(&mut out, password.as_bytes());
    out
}

/// Decode a password frame. The returned `String` is the caller's
/// to zeroize once verified.
pub fn decode_password(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() < 4 {
        return Err("password frame truncated".to_string());
    }
    let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if len > MAX_FRAME_BYTES || 4 + len != bytes.len() {
        return Err("password frame length out of bounds".to_string());
    }
    std::str::from_utf8(&bytes[4..])
        .map(|s| s.to_string())
        .map_err(|_| "password is not valid UTF-8".to_string())
}

// ------------------------------------------------------------ env scrub

/// Environment variables passed through from the caller, when their
/// value is printable ASCII and short. Everything else is dropped.
pub const ENV_ALLOWLIST: &[&str] = &[
    "TERM",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
];

/// The fixed safe PATH for executed commands.
pub const SAFE_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Build the environment for the executed command: the allowlist
/// passthrough, plus `HOME`/`USER`/`LOGNAME`/`SHELL` from the target
/// account, the fixed `PATH`, and `DRACDO_USER` (the caller).
/// `caller_env` is the daemon's own environment (the client's
/// environment never reaches the daemon — only the allowlisted
/// values the client sent would, and v1 sends none; the daemon
/// passes through only its own, which dracinit set).
pub fn build_env(
    target_user: &str,
    target_home: &str,
    target_shell: &str,
    caller_name: &str,
    caller_env: &[(String, String)],
) -> Vec<String> {
    let mut env: Vec<String> = Vec::new();
    for (k, v) in caller_env {
        if ENV_ALLOWLIST.contains(&k.as_str())
            && v.len() <= 256
            && v.chars().all(|c| (' '..='~').contains(&c))
        {
            env.push(format!("{k}={v}"));
        }
    }
    env.push(format!("HOME={target_home}"));
    env.push(format!("USER={target_user}"));
    env.push(format!("LOGNAME={target_user}"));
    env.push(format!("SHELL={target_shell}"));
    env.push(format!("PATH={SAFE_PATH}"));
    env.push(format!("DRACDO_USER={caller_name}"));
    env
}

/// The daemon's root (filesystem root for `/etc/passwd` etc.),
/// socket path, and config path.
#[derive(Debug, Clone)]
pub struct DaemonPaths {
    pub root: PathBuf,
    pub socket: PathBuf,
    pub config: PathBuf,
    pub log: PathBuf,
}

impl DaemonPaths {
    pub fn new(root: &PathBuf, socket: Option<PathBuf>) -> DaemonPaths {
        let socket = socket.unwrap_or_else(|| root.join("run/dracdo.sock"));
        DaemonPaths {
            config: root.join("etc/dracdo.conf"),
            log: root.join("run/draclog/dracdo.log"),
            root: root.clone(),
            socket,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(name: &str, groups: &[&str]) -> Caller {
        Caller {
            name: name.to_string(),
            uid: 1000,
            gid: 1000,
            groups: groups.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn glob_match_basics() {
        assert!(glob_match("*", ""));
        assert!(glob_match("*", "anything at all"));
        assert!(glob_match("*.txt", "a.txt"));
        assert!(!glob_match("*.txt", "a.md"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
        assert!(!glob_match("a?c", "abbc"));
        assert!(glob_match("a*c*e", "abcde"));
        assert!(glob_match("**", "x"));
        assert!(glob_match("", ""));
        assert!(!glob_match("", "x"));
        assert!(glob_match("restart", "restart"));
        assert!(!glob_match("restart", "restar"));
        // Backtracking: the `*` must give back characters.
        assert!(glob_match("*a*a", "banana"));
        assert!(!glob_match("*a*a", "banana peel x"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
    }

    #[test]
    fn args_match_rules() {
        assert!(args_match(&[], &[]));
        assert!(!args_match(&[], &["x".to_string()]));
        assert!(args_match(&["*".to_string()], &[]));
        assert!(args_match(
            &["*".to_string()],
            &["a".to_string(), "b".to_string()]
        ));
        assert!(args_match(
            &["restart".to_string(), "*".to_string()],
            &["restart".to_string(), "x".to_string(), "y".to_string()]
        ));
        assert!(!args_match(
            &["restart".to_string()],
            &["restart".to_string(), "x".to_string()]
        ));
        assert!(args_match(
            &["--user=*".to_string()],
            &["--user=root".to_string()]
        ));
        assert!(!args_match(
            &["--user=*".to_string()],
            &["--user=".to_string(), "extra".to_string()]
        ));
    }

    #[test]
    fn parse_policy() {
        let p = Policy::parse(
            "# comment\n\nalice root auth /bin/systemctl *\n%wheel root auth /usr/bin/id\n\
             drac drac nopass timeout=30 /bin/echo hello\n",
        )
        .unwrap();
        assert_eq!(p.rules.len(), 3);
        assert_eq!(p.rules[0].subject, Subject::User("alice".to_string()));
        assert_eq!(p.rules[0].target, Target::User("root".to_string()));
        assert!(p.rules[0].require_auth);
        assert_eq!(
            p.rules[0].command,
            Command::Path("/bin/systemctl".to_string())
        );
        assert_eq!(p.rules[0].arg_patterns, vec!["*".to_string()]);
        assert_eq!(p.rules[1].subject, Subject::Group("wheel".to_string()));
        assert!(!p.rules[2].require_auth);
        assert_eq!(p.rules[2].timeout_secs, 30);
        assert_eq!(p.rules[2].target, Target::User("drac".to_string()));

        // First matching rule wins.
        let c = caller("drac", &[]);
        let r = p
            .allows(&c, "drac", "/bin/echo", &["hello".to_string()])
            .unwrap();
        assert!(!r.require_auth);
        assert_eq!(r.timeout_secs, 30);
        // Wrong arg → no match.
        assert!(p
            .allows(&c, "drac", "/bin/echo", &["bye".to_string()])
            .is_none());
        // Group subject.
        let w = caller("bob", &["wheel"]);
        assert!(p.allows(&w, "root", "/usr/bin/id", &[]).is_some());
        let plain = caller("bob", &[]);
        assert!(p.allows(&plain, "root", "/usr/bin/id", &[]).is_none());
        // `*` target and `*` command.
        let p2 = Policy::parse("%wheel * auth * *\n").unwrap();
        assert!(p2
            .allows(&w, "anyone", "/bin/anything", &["a".to_string()])
            .is_some());
        // A relative command is not a rule.
        assert!(Policy::parse("alice root auth bin/echo\n").is_err());
    }

    #[test]
    fn parse_policy_rejects_malformed() {
        assert!(Policy::parse("alice root auth\n").is_err()); // too few fields
        assert!(Policy::parse("alice root maybe /bin/echo\n").is_err());
        assert!(Policy::parse("alice root auth timeout=0 /bin/echo\n").is_err());
        assert!(Policy::parse("alice root auth timeout=86401 /bin/echo\n").is_err());
        assert!(Policy::parse("alice root auth timeout=abc /bin/echo\n").is_err());
        assert!(Policy::parse("ALICE root auth /bin/echo\n").is_err()); // bad name
        assert!(Policy::parse("% root auth /bin/echo\n").is_err()); // empty group
        assert!(Policy::parse("alice root auth *\n").is_ok()); // `*` command
                                                               // A `timeout=` token after the command is an argument glob,
                                                               // not a timeout — the timeout must come before the command.
        let p = Policy::parse("alice root auth /bin/echo timeout=30\n").unwrap();
        assert_eq!(p.rules[0].timeout_secs, 0);
        assert_eq!(p.rules[0].arg_patterns, vec!["timeout=30".to_string()]);
    }

    #[test]
    fn default_policy_parses_and_denies() {
        let p = Policy::default();
        assert!(!p.rules.is_empty());
        let c = caller("mallory", &[]);
        assert!(p.allows(&c, "root", "/bin/echo", &[]).is_none());
        let w = caller("wendy", &["wheel"]);
        assert!(p.allows(&w, "root", "/bin/id", &[]).is_some());
    }

    #[test]
    fn request_round_trip() {
        let argv = vec!["/bin/echo".to_string(), "hello world".to_string()];
        let bytes = encode_request("root", &argv);
        let (target, got) = decode_request(&bytes).unwrap();
        assert_eq!(target, "root");
        assert_eq!(got, argv);
        // Truncated, trailing bytes, bad target, empty argv.
        assert!(decode_request(&bytes[..bytes.len() - 2]).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(decode_request(&extra).is_err());
        assert!(decode_request(&encode_request("bad name!", &argv)).is_err());
        assert!(decode_request(&encode_request("root", &[])).is_err());
    }

    #[test]
    fn password_round_trip() {
        let bytes = encode_password("s3cret phrase");
        assert_eq!(decode_password(&bytes).unwrap(), "s3cret phrase");
        assert!(decode_password(b"\x00\x00\x00\x05abc").is_err());
        assert!(decode_password(b"abc").is_err());
    }

    #[test]
    fn env_scrub() {
        let env = build_env(
            "root",
            "/root",
            "/bin/dracsh",
            "alice",
            &[
                ("TERM".to_string(), "linux".to_string()),
                ("LANG".to_string(), "C.UTF-8".to_string()),
                ("EVIL".to_string(), "x".to_string()),
                ("PATH".to_string(), "/tmp/evil".to_string()),
                ("TERM".to_string(), "bad\x01value".to_string()),
            ],
        );
        assert!(env.contains(&"TERM=linux".to_string()));
        assert!(env.contains(&"LANG=C.UTF-8".to_string()));
        assert!(!env.iter().any(|e| e.starts_with("EVIL=")));
        assert!(env.contains(&format!("PATH={SAFE_PATH}")));
        assert!(env.contains(&"HOME=/root".to_string()));
        assert!(env.contains(&"USER=root".to_string()));
        assert!(env.contains(&"DRACDO_USER=alice".to_string()));
        assert!(!env.iter().any(|e| e.contains('\x01')));
    }
}
