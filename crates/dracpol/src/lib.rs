//! `dracpol` — policy decisions for privileged actions (Phase 7 M5).
//!
//! `/etc/dracpol.conf` holds ordered rules, one per line:
//!
//! ```text
//! reboot   %wheel  auth
//! shutdown %wheel  auth
//! *        *       deny
//! ```
//!
//! Fields: `<action> <subject> <decision>`. The action is a name
//! (`[a-z][a-z0-9._-]*`) or `*`; the subject is a username, a group
//! (`%name`), or `*`; the decision is `allow`, `deny`, or `auth`
//! (authenticate first, through the dracpam `dracpol` service).
//! First match wins; no match denies — fail closed. A missing file
//! also denies everything; a malformed file is an error and the
//! caller must refuse to decide at all.
//!
//! The `dracpol` CLI (`check` / `ask`) audits every decision through
//! the `draclog` audit facility; the decision functions here are
//! pure and never touch the log themselves.

use dracaccount::{parse_group, parse_passwd};
use std::path::{Path, PathBuf};

/// The built-in default policy (this crate's `dracpol.conf`).
pub const DEFAULT_CONFIG: &str = include_str!("../dracpol.conf");

/// Default policy path in the live system.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/dracpol.conf";

/// Maximum policy file size in bytes.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;

/// Maximum number of rules.
pub const MAX_RULES: usize = 256;

/// A caller asking for a privileged action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub groups: Vec<String>,
}

/// A rule's subject: one user, one group (`%name`), or anyone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    User(String),
    Group(String),
    Any,
}

/// A rule's action: one action name, or any action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Name(String),
    Any,
}

/// A policy decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    AuthRequired,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Deny => "deny",
            Decision::AuthRequired => "auth-required",
        }
    }

    /// Exit status for `dracpol check`: 0 allow, 1 deny, 2 auth.
    pub fn exit_code(self) -> u8 {
        match self {
            Decision::Allow => 0,
            Decision::Deny => 1,
            Decision::AuthRequired => 2,
        }
    }
}

/// One parsed `/etc/dracpol.conf` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub action: Action,
    pub subject: Subject,
    pub decision: Decision,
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
        Policy::parse(DEFAULT_CONFIG).expect("built-in dracpol.conf must parse")
    }

    /// Parse policy text. Strict: a malformed line, an unknown
    /// subject/decision, a bad action name, or a bad user/group name
    /// is an error — the caller must fail closed.
    pub fn parse(text: &str) -> Result<Policy, String> {
        if text.len() > MAX_CONFIG_BYTES {
            return Err(format!(
                "dracpol.conf: file too large ({} bytes, max {MAX_CONFIG_BYTES})",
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
                return Err(format!("dracpol.conf:{}: line too long", lineno + 1));
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() != 3 {
                return Err(format!(
                    "dracpol.conf:{}: expected 'action subject allow|deny|auth', got: {line}",
                    lineno + 1
                ));
            }
            let action =
                parse_action(fields[0]).map_err(|e| format!("dracpol.conf:{}: {e}", lineno + 1))?;
            let subject = parse_subject(fields[1])
                .map_err(|e| format!("dracpol.conf:{}: {e}", lineno + 1))?;
            let decision = match fields[2] {
                "allow" => Decision::Allow,
                "deny" => Decision::Deny,
                "auth" => Decision::AuthRequired,
                other => {
                    return Err(format!(
                    "dracpol.conf:{}: decision must be 'allow', 'deny' or 'auth', got '{other}'",
                    lineno + 1
                ))
                }
            };
            rules.push(Rule {
                action,
                subject,
                decision,
            });
            if rules.len() > MAX_RULES {
                return Err(format!("dracpol.conf: too many rules (max {MAX_RULES})"));
            }
        }
        Ok(Policy { rules })
    }

    /// The decision for `caller` asking for `action`: the first
    /// matching rule wins; no match denies (fail closed).
    pub fn decide(&self, action: &str, caller: &Caller) -> Decision {
        for rule in &self.rules {
            if action_matches(&rule.action, action) && subject_matches(&rule.subject, caller) {
                return rule.decision;
            }
        }
        Decision::Deny
    }
}

fn valid_action_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-' || c == '_'
        })
}

fn parse_action(s: &str) -> Result<Action, String> {
    if s == "*" {
        Ok(Action::Any)
    } else if valid_action_name(s) {
        Ok(Action::Name(s.to_string()))
    } else {
        Err(format!("bad action '{s}'"))
    }
}

fn parse_subject(s: &str) -> Result<Subject, String> {
    if s == "*" {
        Ok(Subject::Any)
    } else if let Some(group) = s.strip_prefix('%') {
        dracaccount::validate_name(group)
            .map_err(|e| format!("bad group subject '%{group}': {e}"))?;
        Ok(Subject::Group(group.to_string()))
    } else {
        dracaccount::validate_name(s).map_err(|e| format!("bad user subject '{s}': {e}"))?;
        Ok(Subject::User(s.to_string()))
    }
}

fn action_matches(action: &Action, name: &str) -> bool {
    match action {
        Action::Any => true,
        Action::Name(n) => n == name,
    }
}

fn subject_matches(subject: &Subject, caller: &Caller) -> bool {
    match subject {
        Subject::Any => true,
        Subject::User(name) => caller.name == *name,
        Subject::Group(group) => caller.groups.iter().any(|g| g == group),
    }
}

/// Policy path under `root` (`<root>/etc/dracpol.conf`).
pub fn config_path(root: &Path) -> PathBuf {
    root.join("etc/dracpol.conf")
}

/// Load the policy under `root`. A missing file denies everything
/// (fail closed, logged by the caller); a present-but-malformed
/// file is an error and the caller must refuse to decide.
pub fn load_policy(root: &Path) -> Result<Policy, String> {
    match std::fs::read_to_string(config_path(root)) {
        Ok(text) => {
            Policy::parse(&text).map_err(|e| format!("{}: {e}", config_path(root).display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Policy::deny_all()),
        Err(e) => Err(format!("cannot read {}: {e}", config_path(root).display())),
    }
}

/// Resolve a uid to its caller identity from `<root>/etc/passwd` +
/// `<root>/etc/group` (primary group name first, then supplementary
/// groups). Mirrors `dracdod`'s resolver; `gid` is taken from the
/// passwd entry, so callers that only know the uid can use this.
pub fn resolve_caller(root: &Path, uid: u32) -> Result<Caller, String> {
    let passwd_text = std::fs::read_to_string(root.join("etc/passwd"))
        .map_err(|e| format!("cannot read etc/passwd: {e}"))?;
    let passwd =
        parse_passwd(&passwd_text).map_err(|e| format!("account database corrupt: {e}"))?;
    let entry = passwd
        .iter()
        .find(|e| e.uid == uid)
        .ok_or_else(|| format!("no passwd entry for uid {uid}"))?;
    let group_text = std::fs::read_to_string(root.join("etc/group")).unwrap_or_default();
    let groups = parse_group(&group_text).unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    if let Some(g) = groups.iter().find(|g| g.gid == entry.gid) {
        names.push(g.name.clone());
    }
    for g in &groups {
        if g.members.iter().any(|m| m == &entry.name) && !names.contains(&g.name) {
            names.push(g.name.clone());
        }
    }
    Ok(Caller {
        name: entry.name.clone(),
        uid,
        gid: entry.gid,
        groups: names,
    })
}

/// Resolve a username to its caller identity. `None` when the user
/// does not exist.
pub fn resolve_caller_by_name(root: &Path, name: &str) -> Option<Caller> {
    let passwd_text = std::fs::read_to_string(root.join("etc/passwd")).ok()?;
    let passwd = parse_passwd(&passwd_text).ok()?;
    let entry = passwd.iter().find(|e| e.name == name)?;
    resolve_caller(root, entry.uid).ok()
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

    const GOOD: &str = "reboot %wheel auth\nshutdown %wheel auth\npoweroff %wheel auth\n* * deny\n";

    #[test]
    fn default_policy_decides() {
        let p = Policy::default();
        assert_eq!(
            p.decide("reboot", &caller("drac", &["wheel"])),
            Decision::AuthRequired
        );
        assert_eq!(p.decide("reboot", &caller("drac", &[])), Decision::Deny);
        assert_eq!(
            p.decide("unknown-action", &caller("root", &[])),
            Decision::Deny
        );
    }

    #[test]
    fn first_match_wins() {
        let p = Policy::parse("reboot drac allow\nreboot * deny\n").unwrap();
        assert_eq!(p.decide("reboot", &caller("drac", &[])), Decision::Allow);
        assert_eq!(p.decide("reboot", &caller("bob", &[])), Decision::Deny);
    }

    #[test]
    fn no_match_denies() {
        let p = Policy::parse("reboot %wheel auth\n").unwrap();
        assert_eq!(
            p.decide("shutdown", &caller("drac", &["wheel"])),
            Decision::Deny
        );
    }

    #[test]
    fn group_and_user_subjects() {
        let p = Policy::parse("backup bob allow\nbackup %ops allow\n").unwrap();
        assert_eq!(p.decide("backup", &caller("bob", &[])), Decision::Allow);
        assert_eq!(
            p.decide("backup", &caller("amy", &["ops"])),
            Decision::Allow
        );
        assert_eq!(p.decide("backup", &caller("amy", &[])), Decision::Deny);
    }

    #[test]
    fn action_wildcard_matches_any() {
        let p = Policy::parse("* drac allow\n").unwrap();
        assert_eq!(
            p.decide("anything.at-all", &caller("drac", &[])),
            Decision::Allow
        );
        assert_eq!(p.decide("reboot", &caller("bob", &[])), Decision::Deny);
    }

    #[test]
    fn parse_rejects_malformed() {
        assert!(Policy::parse("reboot %wheel\n").is_err()); // too few fields
        assert!(Policy::parse("reboot %wheel auth extra\n").is_err()); // too many
        assert!(Policy::parse("reboot %wheel maybe\n").is_err()); // bad decision
        assert!(Policy::parse("Reboot %wheel auth\n").is_err()); // bad action
        assert!(Policy::parse("reboot %bad-name! auth\n").is_err()); // bad group
        assert!(Policy::parse("reboot drac allow # trailing comment\n").is_err());
        assert!(Policy::parse("reboot\tdrac\tallow\n").is_ok()); // tabs are whitespace
        assert!(Policy::parse("# comment\n\nreboot drac allow\n").is_ok());
    }

    #[test]
    fn empty_policy_denies_all() {
        let p = Policy::deny_all();
        assert_eq!(p.decide("reboot", &caller("root", &[])), Decision::Deny);
    }
}
