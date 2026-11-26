//! Package groups (Phase 6, M6 step 3 — design decision 8).
//!
//! Groups are **repo data, not code**: `groups.toml`, signed, lives
//! next to each `index.json` (`<repo>/<channel>/<arch>/groups.toml`
//! + `groups.toml.sig`, a raw 64-byte Ed25519 signature over the
//! exact file bytes — the same scheme as `index.json.sig`). It maps
//! group names (`drac-core`, `drac-tui`, `drac-gui`, `drac-server`)
//! to package lists. Editions are group sets over the identical
//! Core (plan §1): `dracpkg group remove drac-gui` on a Desktop
//! install must return it to a clean Core.
//!
//! ```toml
//! # dracOS package groups — signed repo data.
//! [drac-tui]
//! packages = ["draclog", "hello-drac"]
//!
//! [drac-gui]
//! packages = ["hello-drac"]
//! ```
//!
//! The parser is a strict TOML subset (same posture as the manifest
//! parser): section headers `[drac-<word>]` plus one
//! `packages = [...]` list per section, nothing else. Groups and
//! their members must be sorted and unique, so a signed file has
//! one canonical byte form and a maintainer's typo is a hard error
//! at `repo-index` time, never a silent mis-install.
//!
//! `groups.toml` is authoritative for group membership. A
//! package manifest's `group` field is advisory metadata only and
//! is never consulted by the group commands — a package joins a
//! group by being listed in the repo's `groups.toml`, which is
//! what `dracpkg repo-index` validates (every member must exist
//! in the index) and signs.

use crate::ed25519;
use crate::manifest::{valid_group, valid_name};
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum `groups.toml` size accepted (64 KiB — a group file with
/// 64 groups of 256 members is far smaller; anything bigger is not
/// a group file).
pub const MAX_GROUPS_BYTES: u64 = 64 * 1024;

/// Maximum number of groups in one file.
pub const MAX_GROUPS: usize = 64;

/// Maximum members in one group.
pub const MAX_MEMBERS: usize = 256;

/// One group: its name and its member package names, sorted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub packages: Vec<String>,
}

impl Group {
    pub fn find<'a>(groups: &'a [Group], name: &str) -> Option<&'a Group> {
        groups.iter().find(|g| g.name == name)
    }
}

/// Parse + validate a `groups.toml` document.
pub fn parse_groups(text: &str) -> Result<Vec<Group>, String> {
    if text.len() as u64 > MAX_GROUPS_BYTES {
        return Err(format!(
            "groups file is {} bytes, over the {MAX_GROUPS_BYTES}-byte cap",
            text.len()
        ));
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut current: Option<(String, Vec<String>)> = None;
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let n = lineno + 1;
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let name = name.trim();
            if !valid_group(name) {
                return Err(format!("groups line {n}: invalid group {name:?}"));
            }
            if groups.iter().any(|g| g.name == name)
                || current.as_ref().is_some_and(|(c, _)| c == name)
            {
                return Err(format!("groups line {n}: duplicate group {name:?}"));
            }
            if let Some((prev, pkgs)) = current.take() {
                finish_group(&mut groups, prev, pkgs, n)?;
            }
            if groups.len() >= MAX_GROUPS {
                return Err(format!("groups file has more than {MAX_GROUPS} groups"));
            }
            current = Some((name.to_string(), Vec::new()));
            continue;
        }
        let (name, pkgs) = current
            .as_mut()
            .ok_or_else(|| format!("groups line {n}: content before the first [group] section"))?;
        let eq = line
            .find('=')
            .ok_or_else(|| format!("groups line {n}: no '=' in {line:?}"))?;
        let key = line[..eq].trim();
        if key != "packages" {
            return Err(format!("groups line {n}: unknown key {key:?}"));
        }
        if !pkgs.is_empty() {
            return Err(format!("groups line {n}: duplicate 'packages' in [{name}]"));
        }
        let value = line[eq + 1..].trim();
        let inner = value
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or_else(|| format!("groups line {n}: 'packages' is not a list"))?;
        let inner = inner.trim();
        if inner.is_empty() {
            return Err(format!("groups line {n}: group [{name}] has no members"));
        }
        for part in inner.split(',') {
            let part = part.trim();
            let item = part
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .ok_or_else(|| {
                    format!("groups line {n}: member {part:?} is not a quoted string")
                })?;
            if item.contains('"') || item.contains('\n') {
                return Err(format!("groups line {n}: member {item:?} is malformed"));
            }
            if !valid_name(item) {
                return Err(format!("groups line {n}: invalid package name {item:?}"));
            }
            if pkgs.len() >= MAX_MEMBERS {
                return Err(format!(
                    "groups line {n}: group [{name}] has more than {MAX_MEMBERS} members"
                ));
            }
            pkgs.push(item.to_string());
        }
    }
    if let Some((name, pkgs)) = current.take() {
        finish_group(&mut groups, name, pkgs, text.lines().count() + 1)?;
    }
    // Canonical order: strictly increasing group names.
    for w in groups.windows(2) {
        if w[0].name >= w[1].name {
            return Err(format!("groups are not in sorted order at {:?}", w[1].name));
        }
    }
    Ok(groups)
}

/// Validate one finished group (sorted unique members) and push it.
fn finish_group(
    groups: &mut Vec<Group>,
    name: String,
    pkgs: Vec<String>,
    lineno: usize,
) -> Result<(), String> {
    if pkgs.is_empty() {
        return Err(format!("group [{name}] has no members"));
    }
    for w in pkgs.windows(2) {
        if w[0] >= w[1] {
            return Err(format!(
                "groups line {lineno}: members of [{name}] are not sorted and unique (at {:?})",
                w[1]
            ));
        }
    }
    groups.push(Group {
        name,
        packages: pkgs,
    });
    Ok(())
}

/// Render groups in canonical form (sorted groups, sorted members,
/// one section each). Used by tests; `repo-index` signs the
/// maintainer's file as authored, it does not rewrite it.
pub fn render_groups(groups: &[Group]) -> String {
    let mut out = String::new();
    for (i, g) in groups.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("[{}]\n", g.name));
        let items: Vec<String> = g.packages.iter().map(|p| format!("\"{p}\"")).collect();
        out.push_str(&format!("packages = [{}]\n", items.join(", ")));
    }
    out
}

/// Sign exact `groups.toml` bytes (raw Ed25519, same scheme as the
/// index signature).
pub fn sign_groups(bytes: &[u8], seed: &[u8; 32]) -> [u8; 64] {
    ed25519::sign(seed, bytes)
}

/// Verify a `groups.toml` document: the signature over the exact
/// bytes, then the schema. Returns the parsed groups.
pub fn verify_groups_bytes(
    bytes: &[u8],
    sig: &[u8; 64],
    pubkey: &[u8; 32],
) -> Result<Vec<Group>, String> {
    if !ed25519::verify(pubkey, bytes, sig) {
        return Err("groups signature verification failed".to_string());
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "groups.toml is not valid UTF-8".to_string())?;
    parse_groups(text)
}

/// Verify a `groups.toml` file on disk next to its `.sig`
/// (`groups.toml.sig`). Signature + schema, failing closed.
pub fn verify_groups_file(path: &Path, pubkey: &[u8; 32]) -> Result<Vec<Group>, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    if bytes.len() as u64 > MAX_GROUPS_BYTES {
        return Err(format!(
            "groups file is {} bytes, over the {MAX_GROUPS_BYTES}-byte cap",
            bytes.len()
        ));
    }
    let sig_path = groups_sig_path(path);
    let sig_bytes = fs::read(&sig_path).map_err(|e| format!("cannot read {sig_path:?}: {e}"))?;
    if sig_bytes.len() != 64 {
        return Err(format!(
            "groups signature is {} bytes, expected 64",
            sig_bytes.len()
        ));
    }
    let mut sig = [0u8; 64];
    sig.copy_from_slice(&sig_bytes);
    verify_groups_bytes(&bytes, &sig, pubkey)
}

/// `groups.toml` -> `groups.toml.sig` (same convention as
/// `index.json` -> `index.json.sig`).
pub fn groups_sig_path(groups_path: &Path) -> PathBuf {
    let mut s = groups_path.as_os_str().to_owned();
    s.push(".sig");
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ed25519;

    const GOOD_GROUPS: &str = "[drac-gui]\npackages = [\"hello-drac\"]\n\n[drac-tui]\npackages = [\"draclog\", \"hello-drac\"]\n";

    fn test_seed() -> [u8; 32] {
        let mut s = [0u8; 32];
        s[31] = 1;
        s
    }

    #[test]
    fn parses_and_roundtrips() {
        let groups = parse_groups(GOOD_GROUPS).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "drac-gui");
        assert_eq!(groups[0].packages, vec!["hello-drac"]);
        assert_eq!(groups[1].name, "drac-tui");
        assert_eq!(groups[1].packages, vec!["draclog", "hello-drac"]);
        assert_eq!(render_groups(&groups), GOOD_GROUPS);
        assert_eq!(
            Group::find(&groups, "drac-tui").unwrap().packages,
            vec!["draclog", "hello-drac"]
        );
        assert!(Group::find(&groups, "drac-nope").is_none());
    }

    #[test]
    fn rejections() {
        // Bad group name (must be drac-<word>).
        assert!(parse_groups("[gui]\npackages = [\"a\"]\n").is_err());
        assert!(parse_groups("[drac-]\npackages = [\"a\"]\n").is_err());
        assert!(parse_groups("[drac-TUI]\npackages = [\"a\"]\n").is_err());
        // Bad member name.
        assert!(parse_groups("[drac-tui]\npackages = [\"Hello\"]\n").is_err());
        // Empty group.
        assert!(parse_groups("[drac-tui]\npackages = []\n").is_err());
        assert!(parse_groups("[drac-tui]\n").is_err());
        // Duplicate group / duplicate packages key / duplicate member.
        assert!(
            parse_groups("[drac-tui]\npackages = [\"a\"]\n[drac-tui]\npackages = [\"b\"]\n")
                .is_err()
        );
        assert!(parse_groups("[drac-tui]\npackages = [\"a\"]\npackages = [\"b\"]\n").is_err());
        assert!(parse_groups("[drac-tui]\npackages = [\"a\", \"a\"]\n").is_err());
        // Unsorted groups / members.
        assert!(
            parse_groups("[drac-tui]\npackages = [\"a\"]\n[drac-gui]\npackages = [\"a\"]\n")
                .is_err()
        );
        assert!(parse_groups("[drac-tui]\npackages = [\"b\", \"a\"]\n").is_err());
        // Unknown key / content before first section / bad list.
        assert!(parse_groups("[drac-tui]\nfoo = 1\n").is_err());
        assert!(parse_groups("packages = [\"a\"]\n").is_err());
        assert!(parse_groups("[drac-tui]\npackages = \"a\"\n").is_err());
        assert!(parse_groups("[drac-tui]\npackages = [a]\n").is_err());
        // Comments and blank lines are fine.
        assert!(parse_groups("# comment\n\n[drac-tui]\n# inner\npackages = [\"a\"]\n").is_ok());
        // Empty file: no groups at all is valid (a repo with no groups).
        assert_eq!(parse_groups("").unwrap(), Vec::new());
        assert_eq!(parse_groups("# only a comment\n").unwrap(), Vec::new());
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let seed = test_seed();
        let pubkey = ed25519::public_key(&seed);
        let sig = sign_groups(GOOD_GROUPS.as_bytes(), &seed);
        let groups = verify_groups_bytes(GOOD_GROUPS.as_bytes(), &sig, &pubkey).unwrap();
        assert_eq!(groups.len(), 2);
        // One tampered byte fails the signature before parsing.
        let mut bad = GOOD_GROUPS.as_bytes().to_vec();
        bad[10] ^= 1;
        assert!(verify_groups_bytes(&bad, &sig, &pubkey).is_err());
        // Wrong key fails.
        let wrong = ed25519::public_key(&[9u8; 32]);
        assert!(verify_groups_bytes(GOOD_GROUPS.as_bytes(), &sig, &wrong).is_err());
        // Valid signature but a schema violation still fails.
        let bad_schema = b"[drac-tui]\npackages = []\n";
        let sig2 = sign_groups(bad_schema, &seed);
        assert!(verify_groups_bytes(bad_schema, &sig2, &pubkey).is_err());
    }

    #[test]
    fn sig_path() {
        assert_eq!(
            groups_sig_path(Path::new("/x/stable/x86_64/groups.toml")),
            PathBuf::from("/x/stable/x86_64/groups.toml.sig")
        );
    }
}
