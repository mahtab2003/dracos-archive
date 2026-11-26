//! The `.drac` manifest: a strict TOML subset.
//!
//! Only the forms below are accepted — this is deliberately not a
//! general TOML parser. Anything outside the schema is a hard error,
//! so a malformed or hostile manifest can never be half-understood.
//!
//! ```toml
//! name = "hello-drac"
//! version = "0.1.0"
//! arch = "x86_64"
//! description = "…"
//! license = "GPL-3.0-or-later"
//! depends = ["dracnet (>= 0.1.0)"]   # optional
//! provides = ["hello"]               # optional
//! group = "drac-core"                # optional
//! hooks = []                         # optional, declared hooks only
//! payload_sha256 = "<64 lowercase hex>"
//! payload_size = 352
//! ```
//!
//! `payload_sha256` / `payload_size` describe the uncompressed tar
//! stream carrying the manifest and are verified on every read.

use crate::version::{Constraint, Version};

/// Architectures a package may target. `all` means architecture
/// independent (data, docs, scripts — no binaries).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    I686,
    Aarch64,
    Armv7,
    All,
}

impl Arch {
    pub fn parse(s: &str) -> Result<Arch, String> {
        match s {
            "x86_64" => Ok(Arch::X86_64),
            "i686" => Ok(Arch::I686),
            "aarch64" => Ok(Arch::Aarch64),
            "armv7" => Ok(Arch::Armv7),
            "all" => Ok(Arch::All),
            _ => Err(format!("unknown arch {s:?}")),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::I686 => "i686",
            Arch::Aarch64 => "aarch64",
            Arch::Armv7 => "armv7",
            Arch::All => "all",
        }
    }

    /// The five plan targets (§6). `all` matches every one of them.
    pub fn matches(&self, target: Arch) -> bool {
        *self == Arch::All || *self == target
    }
}

/// Hooks dracpkg itself knows how to perform (Phase 6 M4, design
/// decision 4: no arbitrary scriptlets, ever; hooks are a closed
/// list of named actions, each a fixed argv invocation of a system
/// tool — see `install::run_hooks`). A manifest naming any other
/// hook is rejected by the parser.
pub const KNOWN_HOOKS: &[&str] = &[
    "ldconfig",
    "refresh-mime-database",
    "update-desktop-database",
    "update-icon-cache",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: Version,
    pub arch: Arch,
    pub description: String,
    pub license: String,
    pub depends: Vec<Constraint>,
    pub provides: Vec<String>,
    pub group: Option<String>,
    pub hooks: Vec<String>,
    pub payload_sha256: String,
    pub payload_size: u64,
}

pub fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let mut chars = name.bytes();
    let first = chars.next().unwrap();
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    chars.all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'+' || b == b'.' || b == b'-'
    })
}

fn valid_provides(name: &str) -> bool {
    valid_name(name)
}

pub fn valid_group(name: &str) -> bool {
    // Groups are `drac-<word>` edition sets (plan §1): at least
    // one word character after the prefix.
    name.len() > 5
        && name.starts_with("drac-")
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Parse one `key = value` line. Returns (key, Value).
enum Value {
    Str(String),
    List(Vec<String>),
    Int(u64),
}

fn parse_value(text: &str) -> Result<Value, String> {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('"') {
        let body = inner
            .strip_suffix('"')
            .ok_or_else(|| format!("unterminated string {text:?}"))?;
        if body.contains('"') || body.contains('\n') || body.contains('\r') {
            return Err(format!("string {text:?} contains a quote or newline"));
        }
        // Only printable ASCII + space in string values (v1 manifests
        // are ASCII; descriptions with other text are a later phase).
        if !body.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            return Err("string contains non-printable characters".to_string());
        }
        return Ok(Value::Str(body.to_string()));
    }
    if let Some(inner) = text.strip_prefix('[') {
        let body = inner
            .strip_suffix(']')
            .ok_or_else(|| format!("unterminated list {text:?}"))?;
        let body = body.trim();
        if body.is_empty() {
            return Ok(Value::List(Vec::new()));
        }
        let mut items = Vec::new();
        for part in body.split(',') {
            let part = part.trim();
            let item = part
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .ok_or_else(|| format!("list item {part:?} is not a quoted string"))?;
            if item.contains('"') || item.contains('\n') {
                return Err("list item contains a quote or newline".to_string());
            }
            items.push(item.to_string());
        }
        return Ok(Value::List(items));
    }
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(Value::Int(
            text.parse::<u64>()
                .map_err(|_| format!("integer {text:?} is too large"))?,
        ));
    }
    Err(format!("cannot parse value {text:?}"))
}

/// Parse + validate a manifest. `filename` (if given) must match
/// `<name>_<version>_<arch>.drac`.
pub fn parse_manifest(text: &str, filename: Option<&str>) -> Result<Manifest, String> {
    let mut name: Option<String> = None;
    let mut version: Option<Version> = None;
    let mut arch: Option<Arch> = None;
    let mut description: Option<String> = None;
    let mut license: Option<String> = None;
    let mut depends: Vec<Constraint> = Vec::new();
    let mut provides: Vec<String> = Vec::new();
    let mut group: Option<String> = None;
    let mut hooks: Vec<String> = Vec::new();
    let mut payload_sha256: Option<String> = None;
    let mut payload_size: Option<u64> = None;
    let mut seen: Vec<&str> = Vec::new();

    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let eq = line
            .find('=')
            .ok_or_else(|| format!("manifest line {}: no '=' in {line:?}", lineno + 1))?;
        let key = line[..eq].trim();
        if key.is_empty()
            || !key.bytes().next().unwrap().is_ascii_lowercase()
            || !key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(format!("manifest line {}: bad key {key:?}", lineno + 1));
        }
        if seen.contains(&key) {
            return Err(format!(
                "manifest line {}: duplicate key {key:?}",
                lineno + 1
            ));
        }
        seen.push(key);
        let value = parse_value(&line[eq + 1..])
            .map_err(|e| format!("manifest line {}: {e}", lineno + 1))?;
        match (key, value) {
            ("name", Value::Str(v)) => {
                if !valid_name(&v) {
                    return Err(format!("invalid package name {v:?}"));
                }
                name = Some(v);
            }
            ("version", Value::Str(v)) => version = Some(Version::parse(&v)?),
            ("arch", Value::Str(v)) => arch = Some(Arch::parse(&v)?),
            ("description", Value::Str(v)) => {
                if v.is_empty() || v.len() > 512 {
                    return Err("description must be 1..512 chars".to_string());
                }
                description = Some(v);
            }
            ("license", Value::Str(v)) => {
                if v.is_empty() || v.len() > 128 {
                    return Err("license must be 1..128 chars".to_string());
                }
                license = Some(v);
            }
            ("depends", Value::List(items)) => {
                for item in items {
                    depends.push(Constraint::parse(&item)?);
                }
            }
            ("provides", Value::List(items)) => {
                for item in items {
                    if !valid_provides(&item) {
                        return Err(format!("invalid provides entry {item:?}"));
                    }
                    provides.push(item);
                }
            }
            ("group", Value::Str(v)) => {
                if !valid_group(&v) {
                    return Err(format!("invalid group {v:?}"));
                }
                group = Some(v);
            }
            ("hooks", Value::List(items)) => {
                for item in items {
                    if !KNOWN_HOOKS.contains(&item.as_str()) {
                        return Err(format!("unknown hook {item:?}"));
                    }
                    hooks.push(item);
                }
            }
            ("payload_sha256", Value::Str(v)) => {
                if v.len() != 64 || crate::crypto::from_hex(&v).is_none() {
                    return Err("payload_sha256 must be 64 lowercase hex chars".to_string());
                }
                payload_sha256 = Some(v);
            }
            ("payload_size", Value::Int(v)) => payload_size = Some(v),
            (k, _) => return Err(format!("unknown manifest key {k:?}")),
        }
    }

    let name = name.ok_or("manifest is missing 'name'")?;
    let version = version.ok_or("manifest is missing 'version'")?;
    let arch = arch.ok_or("manifest is missing 'arch'")?;
    let description = description.ok_or("manifest is missing 'description'")?;
    let license = license.ok_or("manifest is missing 'license'")?;
    let payload_sha256 = payload_sha256.ok_or("manifest is missing 'payload_sha256'")?;
    let payload_size = payload_size.ok_or("manifest is missing 'payload_size'")?;
    if depends.iter().any(|d| d.name == name) {
        return Err("a package cannot depend on itself".to_string());
    }
    if let Some(file) = filename {
        let expected = format!("{name}_{version}_{}.drac", arch.as_str());
        if file != expected {
            return Err(format!(
                "filename {file:?} does not match manifest ({expected:?})"
            ));
        }
    }
    Ok(Manifest {
        name,
        version,
        arch,
        description,
        license,
        depends,
        provides,
        group,
        hooks,
        payload_sha256,
        payload_size,
    })
}

/// Render a manifest in canonical (deterministic) order. Used when
/// building a package; `payload_sha256`/`payload_size` must already
/// be filled in by the builder.
pub fn render_manifest(m: &Manifest) -> String {
    let mut out = String::new();
    out.push_str(&format!("name = \"{}\"\n", m.name));
    out.push_str(&format!("version = \"{0}\"\n", m.version));
    out.push_str(&format!("arch = \"{}\"\n", m.arch.as_str()));
    out.push_str(&format!("description = \"{}\"\n", m.description));
    out.push_str(&format!("license = \"{}\"\n", m.license));
    if !m.depends.is_empty() {
        let items: Vec<String> = m.depends.iter().map(|d| format!("\"{d}\"")).collect();
        out.push_str(&format!("depends = [{}]\n", items.join(", ")));
    }
    if !m.provides.is_empty() {
        let items: Vec<String> = m.provides.iter().map(|p| format!("\"{p}\"")).collect();
        out.push_str(&format!("provides = [{}]\n", items.join(", ")));
    }
    if let Some(g) = &m.group {
        out.push_str(&format!("group = \"{g}\"\n"));
    }
    if !m.hooks.is_empty() {
        let items: Vec<String> = m.hooks.iter().map(|h| format!("\"{h}\"")).collect();
        out.push_str(&format!("hooks = [{}]\n", items.join(", ")));
    }
    out.push_str(&format!("payload_sha256 = \"{}\"\n", m.payload_sha256));
    out.push_str(&format!("payload_size = {}\n", m.payload_size));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_manifest() -> String {
        "name = \"hello-drac\"\nversion = \"0.1.0\"\narch = \"x86_64\"\ndescription = \"Phase 0 repo-spike dummy package\"\nlicense = \"GPL-3.0-or-later\"\npayload_sha256 = \"7ff855fb0b5c087018fed3acd2c7eed5345b47f4cbce42973c8db9d9f900e33d\"\npayload_size = 352\n"
            .to_string()
    }

    #[test]
    fn parses_and_roundtrips() {
        let m = parse_manifest(&good_manifest(), Some("hello-drac_0.1.0_x86_64.drac")).unwrap();
        assert_eq!(m.name, "hello-drac");
        assert_eq!(m.version.to_string(), "0.1.0");
        assert_eq!(m.arch, Arch::X86_64);
        assert!(m.depends.is_empty());
        assert_eq!(render_manifest(&m), good_manifest());
    }

    #[test]
    fn full_manifest_with_lists() {
        let text = "name = \"dracnet\"\nversion = \"0.1.0\"\narch = \"all\"\ndescription = \"network manager\"\nlicense = \"GPL-3.0-or-later\"\ndepends = [\"draclog (>= 0.1.0)\", \"drac-coreutils\"]\nprovides = [\"net\"]\ngroup = \"drac-core\"\npayload_sha256 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\npayload_size = 10\n";
        let m = parse_manifest(text, None).unwrap();
        assert_eq!(m.depends.len(), 2);
        assert_eq!(m.depends[0].name, "draclog");
        assert_eq!(m.depends[1].name, "drac-coreutils");
        assert_eq!(m.provides, vec!["net"]);
        assert_eq!(m.group.as_deref(), Some("drac-core"));
    }

    #[test]
    fn rejections() {
        // Missing required key.
        assert!(parse_manifest("name = \"x\"\n", None).is_err());
        // Duplicate key.
        assert!(parse_manifest(
            &good_manifest().replace("arch = \"x86_64\"", "arch = \"x86_64\"\narch = \"i686\""),
            None
        )
        .is_err());
        // Unknown key.
        assert!(parse_manifest(&good_manifest().replace("license =", "licence ="), None).is_err());
        // Bad name / version / arch / sha.
        for bad in [
            good_manifest().replace("hello-drac", "Hello_Drac"),
            good_manifest().replace("0.1.0", "0.1"),
            good_manifest().replace("x86_64", "mips"),
            good_manifest().replace("7ff855fb", "7FF855FB"),
            good_manifest().replace("payload_size = 352", "payload_size = -1"),
        ] {
            assert!(parse_manifest(&bad, None).is_err(), "should reject: {bad}");
        }
        // Filename mismatch.
        assert!(parse_manifest(&good_manifest(), Some("other_0.1.0_x86_64.drac")).is_err());
        // Self-dependency.
        assert!(parse_manifest(
            &good_manifest().replace(
                "payload_sha256",
                "depends = [\"hello-drac\"]\npayload_sha256"
            ),
            None
        )
        .is_err());
        // Unknown hook (v1 knows four — see KNOWN_HOOKS).
        assert!(parse_manifest(
            &good_manifest().replace(
                "payload_sha256",
                "hooks = [\"run-arbitrary-script\"]\npayload_sha256"
            ),
            None
        )
        .is_err());
        // A known hook parses.
        assert!(parse_manifest(
            &good_manifest().replace(
                "payload_sha256",
                "hooks = [\"refresh-mime-database\"]\npayload_sha256"
            ),
            None
        )
        .is_ok());
        // Non-ASCII description.
        assert!(parse_manifest(
            &good_manifest().replace("dummy package", "dümmÿ package"),
            None
        )
        .is_err());
    }

    #[test]
    fn names() {
        assert!(valid_name("dracnet"));
        assert!(valid_name("hello-drac"));
        assert!(valid_name("lib2.0"));
        assert!(!valid_name(""));
        assert!(!valid_name("Hello"));
        assert!(!valid_name("-abc"));
        assert!(!valid_name("a/b"));
        assert!(!valid_name("a b"));
    }
}
