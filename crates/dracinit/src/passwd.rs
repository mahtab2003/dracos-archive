//! `/etc/passwd`, `/etc/shadow` and `/etc/group` parsing.
//!
//! dracOS Core has no NSS/glibc account database in the initramfs, so
//! `draclogin` reads these files directly. Parsing is strict: a malformed
//! line is an error, never silently skipped — a corrupt account database
//! must fail login loudly, not fall through to an unintended account.

use std::collections::HashMap;

/// One `/etc/passwd` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswdEntry {
    pub name: String,
    /// Password placeholder (`x` = see shadow; empty = no password).
    pub passwd: String,
    pub uid: u32,
    pub gid: u32,
    pub gecos: String,
    pub home: String,
    pub shell: String,
}

/// One `/etc/shadow` entry (only the fields login needs are kept).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowEntry {
    pub name: String,
    /// Full hash (`$6$...`, `$y$...`) or `!`/`*` (locked) or empty.
    pub hash: String,
}

/// One `/etc/group` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEntry {
    pub name: String,
    pub gid: u32,
    pub members: Vec<String>,
}

/// Parse `/etc/passwd` text into a name-keyed map.
pub fn parse_passwd(text: &str) -> Result<HashMap<String, PasswdEntry>, String> {
    let mut map = HashMap::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        if f.len() != 7 {
            return Err(format!(
                "/etc/passwd:{}: expected 7 fields, got {}: {line}",
                lineno + 1,
                f.len()
            ));
        }
        let uid: u32 = f[2]
            .parse()
            .map_err(|_| format!("/etc/passwd:{}: bad uid '{}'", lineno + 1, f[2]))?;
        let gid: u32 = f[3]
            .parse()
            .map_err(|_| format!("/etc/passwd:{}: bad gid '{}'", lineno + 1, f[3]))?;
        if map
            .insert(
                f[0].to_string(),
                PasswdEntry {
                    name: f[0].to_string(),
                    passwd: f[1].to_string(),
                    uid,
                    gid,
                    gecos: f[4].to_string(),
                    home: f[5].to_string(),
                    shell: f[6].to_string(),
                },
            )
            .is_some()
        {
            return Err(format!(
                "/etc/passwd:{}: duplicate user '{}'",
                lineno + 1,
                f[0]
            ));
        }
    }
    Ok(map)
}

/// Parse `/etc/shadow` text into a name-keyed map.
pub fn parse_shadow(text: &str) -> Result<HashMap<String, ShadowEntry>, String> {
    let mut map = HashMap::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        if f.len() < 2 {
            return Err(format!(
                "/etc/shadow:{}: expected at least 2 fields: {line}",
                lineno + 1
            ));
        }
        if map
            .insert(
                f[0].to_string(),
                ShadowEntry {
                    name: f[0].to_string(),
                    hash: f[1].to_string(),
                },
            )
            .is_some()
        {
            return Err(format!(
                "/etc/shadow:{}: duplicate user '{}'",
                lineno + 1,
                f[0]
            ));
        }
    }
    Ok(map)
}

/// Parse `/etc/group` text into a name-keyed map.
pub fn parse_group(text: &str) -> Result<HashMap<String, GroupEntry>, String> {
    let mut map = HashMap::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        if f.len() != 4 {
            return Err(format!(
                "/etc/group:{}: expected 4 fields, got {}: {line}",
                lineno + 1,
                f.len()
            ));
        }
        let gid: u32 = f[2]
            .parse()
            .map_err(|_| format!("/etc/group:{}: bad gid '{}'", lineno + 1, f[2]))?;
        let members: Vec<String> = if f[3].is_empty() {
            Vec::new()
        } else {
            f[3].split(',').map(str::to_string).collect()
        };
        if map
            .insert(
                f[0].to_string(),
                GroupEntry {
                    name: f[0].to_string(),
                    gid,
                    members,
                },
            )
            .is_some()
        {
            return Err(format!(
                "/etc/group:{}: duplicate group '{}'",
                lineno + 1,
                f[0]
            ));
        }
    }
    Ok(map)
}

/// Supplementary group ids for `user` (groups listing the user as a member),
/// excluding the primary gid (the caller adds that separately via
/// `initgroups` or the setgroups list).
pub fn supplementary_gids(groups: &HashMap<String, GroupEntry>, user: &str) -> Vec<u32> {
    let mut gids: Vec<u32> = groups
        .values()
        .filter(|g| g.members.iter().any(|m| m == user))
        .map(|g| g.gid)
        .collect();
    gids.sort_unstable();
    gids.dedup();
    gids
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\ndrac:x:1000:1000:Drac User:/home/drac:/bin/sh\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n";
    const SHADOW: &str = "root:$6$salt$hash:19000:0:99999:7:::\ndrac::19000:0:99999:7:::\nlocked:!:19000:0:99999:7:::\n";
    const GROUP: &str = "root:x:0:\ndrac:x:1000:\nwheel:x:10:drac,root\n";

    #[test]
    fn passwd_parses() {
        let m = parse_passwd(PASSWD).unwrap();
        assert_eq!(m.len(), 3);
        let d = &m["drac"];
        assert_eq!(d.uid, 1000);
        assert_eq!(d.home, "/home/drac");
        assert_eq!(d.shell, "/bin/sh");
    }

    #[test]
    fn passwd_malformed_rejected() {
        assert!(parse_passwd("bad:line:only\n").is_err());
        assert!(parse_passwd("x:x:notanumber:0::/:/bin/sh\n").is_err());
        assert!(parse_passwd("a:x:1:1::/:/bin/sh\na:x:1:1::/:/bin/sh\n").is_err());
    }

    #[test]
    fn shadow_states() {
        let m = parse_shadow(SHADOW).unwrap();
        assert!(m["root"].hash.starts_with("$6$"));
        assert_eq!(m["drac"].hash, "");
        assert_eq!(m["locked"].hash, "!");
    }

    #[test]
    fn group_supplementary() {
        let m = parse_group(GROUP).unwrap();
        assert_eq!(supplementary_gids(&m, "drac"), vec![10]);
        assert_eq!(supplementary_gids(&m, "root"), vec![10]);
        assert!(supplementary_gids(&m, "nobody").is_empty());
    }
}
