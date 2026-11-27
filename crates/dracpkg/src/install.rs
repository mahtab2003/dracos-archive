//! Install / remove / upgrade + the ownership DB (Phase 6, M4).
//!
//! Layout under the state dir (`/var/lib/dracpkg`, or
//! `$DRACPKG_ROOT/var/lib/dracpkg` under a fake root):
//!
//! ```text
//! <state>/
//!   installed/<name>.db   one record per installed package:
//!                         version, arch, group, depends, provides,
//!                         and every owned file (path, mode, sha256)
//!                         or symlink (path, target)
//!   staging/<name>-<ver>/ extraction area for one install
//!   cache/                downloaded `.drac` files (shared with the
//!                         repo client, see `client::RepoClient`)
//!   indexes/<channel>-<arch>/  cached signed index (repo client)
//! ```
//!
//! Installs are staged, then placed file by file with `rename(2)`
//! (copy fallback across filesystems); the ownership DB is written
//! last, so a failed install leaves the previous files untouched
//! and the DB still describes the old state. Upgrades back up the
//! files they replace and restore them if placement fails. There is
//! no cross-package transaction rollback in v1: a multi-package
//! install that fails halfway leaves the earlier packages installed
//! and reports exactly which ones landed (M5 `sysupgrade` does the
//! transactional group upgrade). Hooks are the closed list in
//! `manifest::KNOWN_HOOKS` — fixed argv invocations of system tools,
//! never a shell, never user input in argv.
//!
//! The install root is `$DRACPKG_ROOT` (default `/`); host tests
//! run against a fake root in a temp dir, the same pattern as
//! `$DRACNET_PROFILE_DIR`.

use crate::crypto::{sha256, to_hex};
use crate::manifest::{self, Arch};
use crate::package::{self, VerifiedPackage};
use crate::repo::{IndexPackage, RepoIndex};
use crate::tar::{self, Entry, EntryKind};
use crate::version::{Constraint, Version};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A dependency-resolution attempt is bounded: this many
/// constraint resolutions per pass, and this many passes (a pass
/// restarts with every constraint learned so far, which gives the
/// solver its limited backtracking — see `solve`).
pub const MAX_SOLVE_STEPS: usize = 256;
pub const MAX_SOLVE_PASSES: usize = 8;

// ---------------------------------------------------------------------------
// Install root
// ---------------------------------------------------------------------------

/// The filesystem root packages install into, plus the state dir.
#[derive(Clone, Debug)]
pub struct InstallRoot {
    /// `$DRACPKG_ROOT`, default `/`.
    pub root: PathBuf,
    /// `--state-dir` / `$DRACPKG_STATE` / `<root>/var/lib/dracpkg`.
    pub state_dir: PathBuf,
}

impl InstallRoot {
    pub fn resolve(state_dir: Option<PathBuf>) -> InstallRoot {
        Self::resolve_with_root(None, state_dir)
    }

    pub fn resolve_with_root(root: Option<PathBuf>, state_dir: Option<PathBuf>) -> InstallRoot {
        let root = root
            .or_else(|| {
                std::env::var("DRACPKG_ROOT")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| PathBuf::from("/"));
        let state_dir = state_dir
            .or_else(|| std::env::var("DRACPKG_STATE").ok().map(PathBuf::from))
            .unwrap_or_else(|| root.join("var/lib/dracpkg"));
        InstallRoot { root, state_dir }
    }

    pub fn installed_dir(&self) -> PathBuf {
        self.state_dir.join("installed")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.state_dir.join("staging")
    }

    pub fn installed_path(&self, name: &str) -> PathBuf {
        self.installed_dir().join(format!("{name}.db"))
    }

    /// A payload-relative path joined under the install root.
    pub fn dest(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
}

// ---------------------------------------------------------------------------
// Ownership DB
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedKind {
    File,
    Symlink,
}

/// One owned path in an installed package's DB record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedFile {
    pub path: String,
    pub kind: OwnedKind,
    /// File mode (files only; symlinks carry 0o777 in the tar and
    /// have no mode on disk).
    pub mode: u32,
    /// sha256 hex of the file contents (files only).
    pub sha256: String,
    /// Symlink target (symlinks only).
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPackage {
    pub name: String,
    pub version: Version,
    pub arch: Arch,
    pub group: Option<String>,
    pub depends: Vec<Constraint>,
    pub provides: Vec<String>,
    /// Owned paths, sorted by path.
    pub files: Vec<OwnedFile>,
}

/// Escape one DB field: `\` -> `\\`, space -> `\ `, newline ->
/// `\n`, CR -> `\r`, tab -> `\t`. Payload paths may contain spaces
/// (the tar rules only forbid backslashes and NUL), so fields must
/// round-trip exactly.
pub fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ' ' => out.push_str("\\ "),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}

/// Split a DB record line on unescaped spaces, unescaping each
/// field. A trailing backslash or an unknown escape is an error.
pub fn split_escaped(line: &str) -> Result<Vec<String>, String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars();
    let mut in_field = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                in_field = true;
                match chars.next() {
                    Some('\\') => cur.push('\\'),
                    Some(' ') => cur.push(' '),
                    Some('n') => cur.push('\n'),
                    Some('r') => cur.push('\r'),
                    Some('t') => cur.push('\t'),
                    Some(other) => return Err(format!("bad escape \\{other} in DB line {line:?}")),
                    None => return Err(format!("trailing backslash in DB line {line:?}")),
                }
            }
            ' ' => {
                if in_field {
                    fields.push(std::mem::take(&mut cur));
                    in_field = false;
                }
                // Runs of spaces collapse (defensive; the writer
                // emits exactly one).
            }
            _ => {
                in_field = true;
                cur.push(c);
            }
        }
    }
    if in_field {
        fields.push(cur);
    }
    Ok(fields)
}

fn parse_header_string(value: &str) -> Result<String, String> {
    let body = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| format!("DB value {value:?} is not a quoted string"))?;
    if body.contains('"') || body.contains('\n') {
        return Err(format!("DB value {value:?} contains a quote or newline"));
    }
    Ok(body.to_string())
}

fn parse_header_list(value: &str) -> Result<Vec<String>, String> {
    let body = value
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| format!("DB value {value:?} is not a list"))?;
    let body = body.trim();
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for part in body.split(',') {
        items.push(parse_header_string(part.trim())?);
    }
    Ok(items)
}

/// Render an installed-package record. Deterministic: fixed header
/// order, files sorted by path.
pub fn render_db(pkg: &InstalledPackage) -> String {
    let mut out = String::new();
    out.push_str("# dracpkg installed package v1\n");
    out.push_str(&format!("name = \"{}\"\n", pkg.name));
    out.push_str(&format!("version = \"{}\"\n", pkg.version));
    out.push_str(&format!("arch = \"{}\"\n", pkg.arch.as_str()));
    if let Some(g) = &pkg.group {
        out.push_str(&format!("group = \"{g}\"\n"));
    }
    if !pkg.depends.is_empty() {
        let items: Vec<String> = pkg.depends.iter().map(|d| format!("\"{d}\"")).collect();
        out.push_str(&format!("depends = [{}]\n", items.join(", ")));
    }
    if !pkg.provides.is_empty() {
        let items: Vec<String> = pkg.provides.iter().map(|p| format!("\"{p}\"")).collect();
        out.push_str(&format!("provides = [{}]\n", items.join(", ")));
    }
    let mut files = pkg.files.clone();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    for f in &files {
        match f.kind {
            OwnedKind::File => out.push_str(&format!(
                "file {:o} {} {}\n",
                f.mode,
                f.sha256,
                escape_field(&f.path)
            )),
            OwnedKind::Symlink => out.push_str(&format!(
                "link {} {}\n",
                escape_field(&f.path),
                escape_field(&f.target)
            )),
        }
    }
    out
}

/// Parse an installed-package record. Strict: unknown keys,
/// duplicate keys, duplicate paths, bad modes/hashes and paths
/// outside the payload rules are all hard errors.
pub fn parse_db(text: &str) -> Result<InstalledPackage, String> {
    let mut name: Option<String> = None;
    let mut version: Option<Version> = None;
    let mut arch: Option<Arch> = None;
    let mut group: Option<String> = None;
    let mut depends: Vec<Constraint> = Vec::new();
    let mut provides: Vec<String> = Vec::new();
    let mut files: Vec<OwnedFile> = Vec::new();
    let mut seen_keys: HashSet<&str> = HashSet::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut saw_record = false;

    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tag = |what: &str| format!("DB line {}: {what}", lineno + 1);
        if let Some(eq) = line.find('=') {
            if saw_record {
                return Err(tag("header key after file records"));
            }
            let key = line[..eq].trim();
            if !seen_keys.insert(match key {
                "name" | "version" | "arch" | "group" | "depends" | "provides" => key,
                _ => return Err(tag(&format!("unknown key {key:?}"))),
            }) {
                return Err(tag(&format!("duplicate key {key:?}")));
            }
            let value = line[eq + 1..].trim();
            match key {
                "name" => {
                    let v = parse_header_string(value)?;
                    if !manifest::valid_name(&v) {
                        return Err(tag(&format!("invalid package name {v:?}")));
                    }
                    name = Some(v);
                }
                "version" => {
                    version = Some(Version::parse(value.trim_matches('"')).map_err(|e| tag(&e))?)
                }
                "arch" => {
                    arch = Some(Arch::parse(&parse_header_string(value)?).map_err(|e| tag(&e))?)
                }
                "group" => {
                    let v = parse_header_string(value)?;
                    if !valid_group(&v) {
                        return Err(tag(&format!("invalid group {v:?}")));
                    }
                    group = Some(v);
                }
                "depends" => {
                    for item in parse_header_list(value)? {
                        depends.push(Constraint::parse(&item).map_err(|e| tag(&e))?);
                    }
                }
                "provides" => {
                    for item in parse_header_list(value)? {
                        if !manifest::valid_name(&item) {
                            return Err(tag(&format!("invalid provides entry {item:?}")));
                        }
                        provides.push(item);
                    }
                }
                _ => unreachable!(),
            }
            continue;
        }
        saw_record = true;
        let fields = split_escaped(line).map_err(|e| tag(&e))?;
        match fields.first().map(|s| s.as_str()) {
            Some("file") => {
                if fields.len() != 4 {
                    return Err(tag("file record needs mode, sha256 and path"));
                }
                let mode = u32::from_str_radix(&fields[1], 8)
                    .map_err(|_| tag(&format!("bad file mode {:?}", fields[1])))?;
                if mode > 0o777 || mode & 0o7000 != 0 {
                    return Err(tag(&format!("file mode {:o} out of range", mode)));
                }
                if fields[2].len() != 64 || crate::crypto::from_hex(&fields[2]).is_none() {
                    return Err(tag("file sha256 must be 64 lowercase hex chars"));
                }
                tar::valid_payload_path(&fields[3]).map_err(|e| tag(&e))?;
                if !seen_paths.insert(fields[3].clone()) {
                    return Err(tag(&format!("duplicate path {:?}", fields[3])));
                }
                files.push(OwnedFile {
                    path: fields[3].clone(),
                    kind: OwnedKind::File,
                    mode,
                    sha256: fields[2].clone(),
                    target: String::new(),
                });
            }
            Some("link") => {
                if fields.len() != 3 {
                    return Err(tag("link record needs path and target"));
                }
                tar::valid_payload_path(&fields[1]).map_err(|e| tag(&e))?;
                if !seen_paths.insert(fields[1].clone()) {
                    return Err(tag(&format!("duplicate path {:?}", fields[1])));
                }
                files.push(OwnedFile {
                    path: fields[1].clone(),
                    kind: OwnedKind::Symlink,
                    mode: 0o777,
                    sha256: String::new(),
                    target: fields[2].clone(),
                });
            }
            Some(other) => return Err(tag(&format!("unknown record {other:?}"))),
            None => return Err(tag("empty record line")),
        }
    }

    let name = name.ok_or("DB record is missing 'name'")?;
    let version = version.ok_or("DB record is missing 'version'")?;
    let arch = arch.ok_or("DB record is missing 'arch'")?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(InstalledPackage {
        name,
        version,
        arch,
        group,
        depends,
        provides,
        files,
    })
}

/// Groups are `drac-<word>` edition sets (same rule as the
/// manifest parser).
fn valid_group(name: &str) -> bool {
    name.starts_with("drac-")
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Build the DB record for a verified package: sha256 per file,
/// target per symlink, straight from the verified payload.
pub fn installed_from_verified(pkg: &VerifiedPackage) -> InstalledPackage {
    let mut files: Vec<OwnedFile> = Vec::new();
    for e in &pkg.entries[2..] {
        match e.kind {
            EntryKind::File => files.push(OwnedFile {
                path: e.path.clone(),
                kind: OwnedKind::File,
                mode: e.mode,
                sha256: to_hex(&sha256(&e.data)),
                target: String::new(),
            }),
            EntryKind::Symlink => files.push(OwnedFile {
                path: e.path.clone(),
                kind: OwnedKind::Symlink,
                mode: 0o777,
                sha256: String::new(),
                target: String::from_utf8_lossy(&e.data).into_owned(),
            }),
            EntryKind::Dir => {}
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    InstalledPackage {
        name: pkg.manifest.name.clone(),
        version: pkg.manifest.version,
        arch: pkg.manifest.arch,
        group: pkg.manifest.group.clone(),
        depends: pkg.manifest.depends.clone(),
        provides: pkg.manifest.provides.clone(),
        files,
    }
}

/// Load one installed record, or `None` if the package is not
/// installed. A corrupt record is a hard error, never silently
/// treated as "not installed".
pub fn load_installed(root: &InstallRoot, name: &str) -> Result<Option<InstalledPackage>, String> {
    let path = root.installed_path(name);
    match fs::read_to_string(&path) {
        Ok(text) => {
            let text = text;
            let pkg = parse_db(&text)
                .map_err(|e| format!("installed record {path:?} is corrupt: {e}"))?;
            if pkg.name != name {
                return Err(format!(
                    "installed record {path:?} is for {:?}, not {name:?}",
                    pkg.name
                ));
            }
            Ok(Some(pkg))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read installed record {path:?}: {e}")),
    }
}

/// All installed packages, sorted by name.
pub fn list_installed(root: &InstallRoot) -> Result<Vec<InstalledPackage>, String> {
    let dir = root.installed_dir();
    let mut out = Vec::new();
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("cannot list {dir:?}: {e}")),
    };
    for item in rd {
        let item = item.map_err(|e| format!("cannot list {dir:?}: {e}"))?;
        let name = item.file_name().to_string_lossy().into_owned();
        let Some(base) = name.strip_suffix(".db") else {
            continue;
        };
        let pkg = load_installed(root, base)?
            .ok_or_else(|| format!("installed record {name:?} vanished while listing"))?;
        out.push(pkg);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn write_db(root: &InstallRoot, pkg: &InstalledPackage) -> Result<(), String> {
    let dir = root.installed_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {dir:?}: {e}"))?;
    let path = root.installed_path(&pkg.name);
    write_atomic(&path, render_db(pkg).as_bytes())?;
    fsync_dir(&dir);
    Ok(())
}

fn remove_db(root: &InstallRoot, name: &str) -> Result<(), String> {
    let path = root.installed_path(name);
    fs::remove_file(&path).map_err(|e| format!("cannot remove installed record {path:?}: {e}"))?;
    fsync_dir(&root.installed_dir());
    Ok(())
}

/// Write (or overwrite) one installed-package DB record. Public
/// for the sysupgrade transaction restore (Phase 6 M5), which
/// reinstates the pre-upgrade record after putting the old files
/// back.
pub fn save_installed(root: &InstallRoot, pkg: &InstalledPackage) -> Result<(), String> {
    write_db(root, pkg)
}

/// Delete one installed-package DB record. Public for the
/// sysupgrade transaction restore (Phase 6 M5): a package the
/// upgrade newly installed has its record dropped when the upgrade
/// is rolled back.
pub fn drop_installed(root: &InstallRoot, name: &str) -> Result<(), String> {
    remove_db(root, name)
}

/// Write a file atomically: temp file in the same directory, then
/// rename (same pattern as the repo client) — with the temp file
/// fsynced first, so the record's *contents* survive a power cut,
/// not just its name (the matching `write_db` already fsyncs the
/// directory after the rename; without the file fsync a cut could
/// still leave a 0-byte record behind — the M6 QEMU finding).
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".dracpkg-tmp-{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("cannot write {tmp:?}: {e}"))?;
    {
        let f =
            fs::File::open(&tmp).map_err(|e| format!("cannot re-open {tmp:?} for fsync: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("cannot fsync {tmp:?}: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot write {path:?}: {e}")
    })?;
    Ok(())
}

#[cfg(unix)]
fn fsync_dir(path: &Path) {
    if let Ok(f) = fs::File::open(path) {
        let _ = f.sync_all();
    }
}

#[cfg(not(unix))]
fn fsync_dir(_path: &Path) {}

// ---------------------------------------------------------------------------
// Staging + placement
// ---------------------------------------------------------------------------

/// Re-read a staged tree into payload entries (dirs implicit, as
/// in `build_package`), for the post-staging digest check.
fn read_staged_tree(stage: &Path) -> Result<Vec<Entry>, String> {
    fn walk(dir: &Path, rel: &Path, out: &mut Vec<Entry>) -> Result<(), String> {
        let mut names: Vec<String> = Vec::new();
        let rd = fs::read_dir(dir).map_err(|e| format!("cannot read staged {dir:?}: {e}"))?;
        for item in rd {
            let item = item.map_err(|e| format!("cannot list staged {dir:?}: {e}"))?;
            names.push(item.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        for name in names {
            let path = dir.join(&name);
            let rel_path = rel.join(&name);
            let rel_str = rel_path.to_string_lossy().into_owned();
            let md = fs::symlink_metadata(&path)
                .map_err(|e| format!("cannot stat staged {path:?}: {e}"))?;
            if md.file_type().is_symlink() {
                let target = fs::read_link(&path)
                    .map_err(|e| format!("cannot read staged link {path:?}: {e}"))?;
                out.push(Entry {
                    path: rel_str,
                    kind: EntryKind::Symlink,
                    mode: 0o777,
                    size: 0,
                    data: target.to_string_lossy().into_owned().into_bytes(),
                });
            } else if md.is_dir() {
                walk(&path, &rel_path, out)?;
            } else if md.is_file() {
                let data =
                    fs::read(&path).map_err(|e| format!("cannot read staged {path:?}: {e}"))?;
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    md.permissions().mode() & 0o777
                };
                #[cfg(not(unix))]
                let mode = 0o644;
                out.push(Entry {
                    path: rel_str,
                    kind: EntryKind::File,
                    mode,
                    size: data.len() as u64,
                    data,
                });
            } else {
                return Err(format!("unsupported staged file type at {path:?}"));
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    walk(stage, Path::new(""), &mut entries)?;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

/// Extract a verified package into the staging dir and re-check
/// the payload digest against the manifest, so a disk or staging
/// fault is caught before anything lands in the install root.
fn stage_package(root: &InstallRoot, pkg: &VerifiedPackage) -> Result<PathBuf, String> {
    let stage = root
        .staging_dir()
        .join(format!("{}-{}", pkg.manifest.name, pkg.manifest.version));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|e| format!("cannot create staging dir {stage:?}: {e}"))?;
    for e in &pkg.entries[2..] {
        let dest = stage.join(&e.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create staged parent {parent:?}: {e}"))?;
        }
        match e.kind {
            EntryKind::File => {
                fs::write(&dest, &e.data).map_err(|e| format!("cannot stage {dest:?}: {e}"))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&dest, fs::Permissions::from_mode(e.mode))
                        .map_err(|e| format!("cannot set mode on staged {dest:?}: {e}"))?;
                }
            }
            EntryKind::Symlink => {
                let target = std::str::from_utf8(&e.data)
                    .map_err(|_| format!("symlink {} has a non-UTF-8 target", e.path))?;
                #[cfg(unix)]
                std::os::unix::fs::symlink(target, &dest)
                    .map_err(|e| format!("cannot stage link {dest:?}: {e}"))?;
                #[cfg(not(unix))]
                return Err("symlink staging is not supported on this platform".to_string());
            }
            EntryKind::Dir => {
                fs::create_dir_all(&dest).map_err(|e| format!("cannot stage dir {dest:?}: {e}"))?;
            }
        }
    }
    let staged = read_staged_tree(&stage)?;
    let (sha, size) = package::payload_digest(&staged);
    if sha != pkg.manifest.payload_sha256 || size != pkg.manifest.payload_size {
        let _ = fs::remove_dir_all(&stage);
        return Err(format!(
            "staged payload digest mismatch for {} {} (staged {sha} / {size} bytes)",
            pkg.manifest.name, pkg.manifest.version
        ));
    }
    Ok(stage)
}

/// What one placement did, so a failure can roll it back.
#[derive(Default)]
struct Placed {
    placed: Vec<PathBuf>,
    /// (live path, backup path) for files this placement replaced.
    backups: Vec<(PathBuf, PathBuf)>,
    /// Directories this placement created (removed if still empty
    /// on rollback).
    created_dirs: Vec<PathBuf>,
}

/// Check the payload against the live tree before placing: a path
/// that exists on disk but is owned by another package (or by
/// nobody) is a conflict. Paths owned by `old` are fine — the
/// upgrade replaces them.
fn preflight_conflicts(
    root: &InstallRoot,
    pkg: &VerifiedPackage,
    old: Option<&InstalledPackage>,
    owned_by_other: &HashMap<String, String>,
) -> Result<(), String> {
    let mut conflicts: Vec<String> = Vec::new();
    for e in &pkg.entries[2..] {
        if e.kind == EntryKind::Dir {
            continue;
        }
        if let Some(owner) = owned_by_other.get(&e.path) {
            if old.map(|o| &o.name) != Some(owner) {
                conflicts.push(format!("{} (owned by {})", e.path, owner));
                continue;
            }
        }
        let dest = root.dest(&e.path);
        if let Ok(md) = fs::symlink_metadata(&dest) {
            let owned_by_self = old
                .map(|o| o.files.iter().any(|f| f.path == e.path))
                .unwrap_or(false);
            if !owned_by_self {
                if md.is_dir() {
                    conflicts.push(format!("{} (a directory is in the way)", e.path));
                } else {
                    conflicts.push(format!("{} (already exists, owned by nobody)", e.path));
                }
            }
        }
    }
    if conflicts.is_empty() {
        Ok(())
    } else {
        let mut msg = format!(
            "cannot install {} {}: {} conflicting path(s):",
            pkg.manifest.name,
            pkg.manifest.version,
            conflicts.len()
        );
        for c in conflicts.iter().take(10) {
            msg.push_str(&format!("\n  {c}"));
        }
        if conflicts.len() > 10 {
            msg.push_str(&format!("\n  ... and {} more", conflicts.len() - 10));
        }
        Err(msg)
    }
}

fn move_into_place(from: &Path, to: &Path) -> Result<(), String> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Cross-filesystem staging (e.g. a `--state-dir` on
            // another mount): copy, then remove the staged file.
            let md = fs::symlink_metadata(from)
                .map_err(|e| format!("cannot stat staged {from:?}: {e}"))?;
            if md.file_type().is_symlink() {
                let target = fs::read_link(from)
                    .map_err(|e| format!("cannot read staged link {from:?}: {e}"))?;
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, to)
                    .map_err(|e| format!("cannot place link {to:?}: {e}"))?;
                #[cfg(not(unix))]
                return Err("symlink placement is not supported here".to_string());
            } else {
                fs::copy(from, to).map_err(|e| format!("cannot place {to:?}: {e}"))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = md.permissions().mode() & 0o777;
                    let _ = fs::set_permissions(to, fs::Permissions::from_mode(mode));
                }
            }
            fs::remove_file(from).map_err(|e| format!("cannot clean staged {from:?}: {e}"))?;
            Ok(())
        }
    }
}

/// Place a staged package into the install root. Files the old
/// version owned are backed up first; on any error the backups
/// are restored and the newly placed files removed.
fn place_stage(
    root: &InstallRoot,
    stage: &Path,
    pkg: &VerifiedPackage,
    old: Option<&InstalledPackage>,
) -> Result<Placed, String> {
    let mut placed = Placed::default();
    let backup_dir = root.staging_dir().join(format!(
        ".backup-{}-{}",
        pkg.manifest.name, pkg.manifest.version
    ));
    let _ = fs::remove_dir_all(&backup_dir);
    let result = place_stage_inner(root, stage, pkg, old, &backup_dir, &mut placed);
    match result {
        Ok(()) => {
            let _ = fs::remove_dir_all(&backup_dir);
            Ok(placed)
        }
        Err(e) => {
            rollback(root, &placed, &backup_dir);
            let _ = fs::remove_dir_all(&backup_dir);
            Err(e)
        }
    }
}

fn place_stage_inner(
    root: &InstallRoot,
    stage: &Path,
    pkg: &VerifiedPackage,
    old: Option<&InstalledPackage>,
    backup_dir: &Path,
    placed: &mut Placed,
) -> Result<(), String> {
    let mut synced_dirs: HashSet<PathBuf> = HashSet::new();
    for e in &pkg.entries[2..] {
        if e.kind == EntryKind::Dir {
            continue;
        }
        let dest = root.dest(&e.path);
        let staged = stage.join(&e.path);
        if let Some(parent) = dest.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent).map_err(|e| format!("cannot create {parent:?}: {e}"))?;
                placed.created_dirs.push(parent.to_path_buf());
            }
        }
        if let Ok(md) = fs::symlink_metadata(&dest) {
            if md.is_dir() {
                return Err(format!(
                    "cannot place {}: a directory is in the way",
                    e.path
                ));
            }
            // Defensive: only the old version's files may be
            // overwritten (the pre-flight check already enforced
            // this; a race or a missed case must fail, not clobber).
            let owned_by_old = old
                .map(|o| o.files.iter().any(|f| f.path == e.path))
                .unwrap_or(false);
            if !owned_by_old {
                return Err(format!(
                    "cannot place {}: already exists and is not owned by the package being replaced",
                    e.path
                ));
            }
            // Only the old version's files may be overwritten (the
            // pre-flight check already enforced this).
            let backup = backup_dir.join(&e.path);
            if let Some(parent) = backup.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create backup dir {parent:?}: {e}"))?;
            }
            fs::rename(&dest, &backup).map_err(|e| format!("cannot back up {dest:?}: {e}"))?;
            placed.backups.push((dest.clone(), backup));
        }
        move_into_place(&staged, &dest)?;
        placed.placed.push(dest.clone());
        if let Some(parent) = dest.parent() {
            if synced_dirs.insert(parent.to_path_buf()) {
                fsync_dir(parent);
            }
        }
    }
    Ok(())
}

fn rollback(_root: &InstallRoot, placed: &Placed, _backup_dir: &Path) {
    for dest in placed.placed.iter().rev() {
        let _ = fs::remove_file(dest);
    }
    for (dest, backup) in placed.backups.iter().rev() {
        let _ = fs::rename(backup, dest);
    }
    for dir in placed.created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir); // only succeeds while empty
    }
}

/// After an upgrade, delete files the old version owned that the
/// new payload does not contain, and prune parent dirs left empty
/// (only dirs that are empty now — never a non-empty dir).
fn remove_stale(
    root: &InstallRoot,
    old: &InstalledPackage,
    pkg: &VerifiedPackage,
) -> Result<(), String> {
    let new_paths: HashSet<&str> = pkg.entries[2..].iter().map(|e| e.path.as_str()).collect();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for f in &old.files {
        if new_paths.contains(f.path.as_str()) {
            continue;
        }
        let dest = root.dest(&f.path);
        match fs::symlink_metadata(&dest) {
            Ok(_) => {
                fs::remove_file(&dest).map_err(|e| format!("cannot remove stale {dest:?}: {e}"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot stat stale {dest:?}: {e}")),
        }
        if let Some(parent) = dest.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    // Deepest first, so a parent is pruned only after its children.
    dirs.sort_by(|a, b| b.components().count().cmp(&a.components().count()));
    dirs.dedup();
    for dir in dirs {
        // Never prune above the install root.
        if dir == root.root {
            continue;
        }
        let _ = fs::remove_dir(&dir);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Hooks (design decision 4)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookResult {
    Ok,
    Skipped(String),
    Failed(String),
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).map(|m| m.is_file()).unwrap_or(false)
    }
}

/// Run one declared hook. Tools are looked up under the install
/// root (so a fake root's tools are used in tests); a missing tool
/// or a missing target directory skips the hook, a tool that runs
/// and fails fails it. Fixed argv throughout, no shell.
fn run_hook(root: &InstallRoot, hook: &str) -> HookResult {
    let (tools, args, need_dir): (Vec<&str>, Vec<String>, Option<PathBuf>) = match hook {
        "ldconfig" => (vec!["sbin/ldconfig", "usr/sbin/ldconfig"], vec![], None),
        "refresh-mime-database" => (
            vec!["usr/bin/update-mime-database"],
            vec![root.dest("usr/share/mime").display().to_string()],
            Some(root.dest("usr/share/mime")),
        ),
        "update-desktop-database" => (
            vec!["usr/bin/update-desktop-database"],
            vec![root.dest("usr/share/applications").display().to_string()],
            Some(root.dest("usr/share/applications")),
        ),
        "update-icon-cache" => (
            vec!["usr/bin/gtk-update-icon-cache"],
            vec![
                "-q".to_string(),
                "-t".to_string(),
                "-f".to_string(),
                root.dest("usr/share/icons/hicolor").display().to_string(),
            ],
            Some(root.dest("usr/share/icons/hicolor")),
        ),
        other => {
            return HookResult::Failed(format!("unknown hook {other:?}"));
        }
    };
    if let Some(dir) = &need_dir {
        if !dir.is_dir() {
            return HookResult::Skipped(format!(
                "{} is not present, nothing to refresh",
                dir.display()
            ));
        }
    }
    let tool = tools
        .iter()
        .map(|t| root.root.join(t))
        .find(|p| is_executable(p));
    let Some(tool) = tool else {
        return HookResult::Skipped("tool is not installed".to_string());
    };
    match Command::new(&tool).args(&args).output() {
        Ok(out) if out.status.success() => HookResult::Ok,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first = stderr
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(200)
                .collect::<String>();
            HookResult::Failed(format!(
                "{} exited {}: {}",
                tool.display(),
                out.status,
                first
            ))
        }
        Err(e) => HookResult::Failed(format!("cannot run {}: {e}", tool.display())),
    }
}

/// Run every hook a manifest declares, in manifest order.
pub fn run_hooks(root: &InstallRoot, hooks: &[String]) -> Vec<(String, HookResult)> {
    hooks
        .iter()
        .map(|h| (h.clone(), run_hook(root, h)))
        .collect()
}

// ---------------------------------------------------------------------------
// Dependency solver (design decision 6)
// ---------------------------------------------------------------------------

/// Where candidate packages come from. The repo implementation
/// downloads + verifies; tests use an in-memory source.
pub trait PackageSource {
    /// Index entries for `name` (any version), highest first.
    /// `arch` filters by the target arch (`all` matches everything).
    fn candidates(&self, name: &str, arch: Arch) -> Vec<IndexPackage>;
    /// Fetch + verify one exact package version.
    fn fetch(&self, name: &str, version: Version) -> Result<VerifiedPackage, String>;
}

/// A `PackageSource` backed by a repo client + cached index.
pub struct RepoSource<'a> {
    pub client: &'a crate::client::RepoClient,
    pub index: &'a RepoIndex,
}

impl PackageSource for RepoSource<'_> {
    fn candidates(&self, name: &str, arch: Arch) -> Vec<IndexPackage> {
        let mut out: Vec<IndexPackage> = self
            .index
            .packages
            .iter()
            .filter(|p| p.name == name && p.arch.matches(arch))
            .cloned()
            .collect();
        out.sort_by(|a, b| b.version.cmp(&a.version));
        out
    }

    fn fetch(&self, name: &str, version: Version) -> Result<VerifiedPackage, String> {
        // `download_verified` returns the package it already
        // verified in memory; re-reading the cached file and
        // verifying it again would double the cost of every
        // install of a large package (M7).
        let (_path, pkg) = self
            .client
            .download_verified(self.index, name, Some(version), None)?;
        Ok(pkg)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Install,
    Upgrade,
}

#[derive(Clone, Debug)]
pub struct PlanItem {
    pub package: VerifiedPackage,
    pub action: Action,
}

/// A solved transaction, in application order (dependencies first).
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub items: Vec<PlanItem>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

enum SolveError {
    /// No version satisfies every accumulated constraint on a name.
    Conflict {
        name: String,
        constraints: Vec<Constraint>,
    },
    /// Nothing provides this name at all.
    Missing(String),
    /// A dependency cycle through packages being resolved now.
    Cycle(String),
    /// Any other failure (fetch error, downgrade refusal, ...).
    Other(String),
}

impl SolveError {
    fn message(&self) -> String {
        match self {
            SolveError::Conflict { name, constraints } => {
                let list: Vec<String> = constraints.iter().map(|c| c.to_string()).collect();
                format!(
                    "conflicting requirements for {name:?}: no version satisfies all of {}",
                    list.join(", ")
                )
            }
            SolveError::Missing(m) => m.clone(),
            SolveError::Cycle(m) => m.clone(),
            SolveError::Other(m) => m.clone(),
        }
    }
}

struct SolveState<'a> {
    source: &'a dyn PackageSource,
    arch: Arch,
    allow_downgrade: bool,
    installed: HashMap<String, InstalledPackage>,
    /// Virtual name -> installed package name.
    installed_provides: HashMap<String, String>,
    selected: HashMap<String, Version>,
    /// Virtual name -> selected package name.
    selected_provides: HashMap<String, String>,
    /// Every constraint seen on a name, in arrival order.
    constraints: HashMap<String, Vec<Constraint>>,
    /// Packages currently being resolved (cycle detection).
    stack: Vec<String>,
    fetched: HashMap<(String, Version), VerifiedPackage>,
    steps: usize,
    plan: Vec<PlanItem>,
}

impl<'a> SolveState<'a> {
    fn new(
        source: &'a dyn PackageSource,
        arch: Arch,
        allow_downgrade: bool,
        installed: Vec<InstalledPackage>,
        seed: HashMap<String, Vec<Constraint>>,
    ) -> SolveState<'a> {
        let mut installed_provides = HashMap::new();
        let mut installed_map = HashMap::new();
        for pkg in installed {
            for p in &pkg.provides {
                installed_provides
                    .entry(p.clone())
                    .or_insert_with(|| pkg.name.clone());
            }
            installed_map.insert(pkg.name.clone(), pkg);
        }
        SolveState {
            source,
            arch,
            allow_downgrade,
            installed: installed_map,
            installed_provides,
            selected: HashMap::new(),
            selected_provides: HashMap::new(),
            constraints: seed,
            stack: Vec::new(),
            fetched: HashMap::new(),
            steps: 0,
            plan: Vec::new(),
        }
    }

    /// The installed package satisfying a constraint by real name
    /// or by a provided virtual name.
    fn installed_provider(&self, name: &str) -> Option<&InstalledPackage> {
        if let Some(pkg) = self.installed.get(name) {
            return Some(pkg);
        }
        self.installed_provides
            .get(name)
            .and_then(|owner| self.installed.get(owner))
    }

    /// (package name, version) of a selected package satisfying a
    /// constraint by real name or by a provided virtual name.
    fn selected_provider(&self, name: &str) -> Option<(String, Version)> {
        if let Some(version) = self.selected.get(name) {
            return Some((name.to_string(), *version));
        }
        self.selected_provides
            .get(name)
            .and_then(|owner| self.selected.get(owner).map(|v| (owner.clone(), *v)))
    }

    fn resolve_constraint(&mut self, c: &Constraint) -> Result<(), SolveError> {
        self.steps += 1;
        if self.steps > MAX_SOLVE_STEPS {
            return Err(SolveError::Other(
                "dependency resolution did not converge (too many steps)".to_string(),
            ));
        }
        // Accumulate every constraint seen on this name.
        let entry = self.constraints.entry(c.name.clone()).or_default();
        if !entry.iter().any(|x| x == c) {
            entry.push(c.clone());
        }
        let all = self.constraints[&c.name].clone();

        // 1. Already selected (by name or provides)?
        if let Some((owner, version)) = self.selected_provider(&c.name) {
            if self.stack.contains(&owner) {
                let mut chain = self.stack.clone();
                chain.push(owner.clone());
                return Err(SolveError::Cycle(format!(
                    "dependency cycle: {}",
                    chain.join(" -> ")
                )));
            }
            if all.iter().all(|cc| cc.satisfied_by(version)) {
                return Ok(());
            }
            return Err(SolveError::Conflict {
                name: c.name.clone(),
                constraints: all,
            });
        }

        // 2. Installed (by name or provides)?
        if let Some(inst) = self.installed_provider(&c.name) {
            if all.iter().all(|cc| cc.satisfied_by(inst.version)) {
                return Ok(());
            }
            // The installed version is too old. Only a real-name
            // constraint can upgrade it: a virtual name has no
            // index entry to upgrade *to* in v1 (the index carries
            // no provides data), so that is a hard error.
            if inst.name != c.name {
                return Err(SolveError::Other(format!(
                    "installed {} {} provides {:?} but does not satisfy {}; \
                     virtual-name upgrades are not supported in v1",
                    inst.name,
                    inst.version,
                    c.name,
                    all.iter()
                        .map(|cc| cc.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            // Fall through to index selection (an upgrade).
        }

        // 3. Select the highest indexed version satisfying every
        // accumulated constraint on this exact name.
        let name = c.name.clone();
        if self.stack.contains(&name) {
            let mut chain = self.stack.clone();
            chain.push(name.clone());
            return Err(SolveError::Cycle(format!(
                "dependency cycle: {}",
                chain.join(" -> ")
            )));
        }
        let candidates = self.source.candidates(&name, self.arch);
        if candidates.is_empty() {
            return Err(SolveError::Missing(format!(
                "no package named {name:?} is available{}",
                if self.installed.contains_key(&name) {
                    " (and the installed version does not satisfy the requirements)"
                } else {
                    " (run `dracpkg update` first, or check the name)"
                }
            )));
        }
        let chosen = candidates
            .iter()
            .filter(|p| all.iter().all(|cc| cc.satisfied_by(p.version)))
            .max_by(|a, b| a.version.cmp(&b.version));
        let Some(chosen) = chosen else {
            return Err(SolveError::Conflict {
                name: name.clone(),
                constraints: all,
            });
        };
        let chosen_version = chosen.version;
        if let Some(inst) = self.installed.get(&name) {
            if chosen_version < inst.version && !self.allow_downgrade {
                return Err(SolveError::Other(format!(
                    "resolving {name:?} would downgrade {} to {} \
                     (use --allow-downgrade to permit it)",
                    inst.version, chosen_version
                )));
            }
            if chosen_version == inst.version {
                // Satisfies every constraint and is already
                // installed: nothing to do (unreachable in
                // practice — step 2 would have pinned it — but
                // fail safe rather than looping).
                return Ok(());
            }
        }
        let key = (name.clone(), chosen_version);
        let pkg = match self.fetched.get(&key) {
            Some(p) => p.clone(),
            None => {
                let p = self
                    .source
                    .fetch(&name, chosen_version)
                    .map_err(SolveError::Other)?;
                self.fetched.insert(key, p.clone());
                p
            }
        };
        if !pkg.manifest.arch.matches(self.arch) {
            return Err(SolveError::Other(format!(
                "package {name} {chosen_version} is for arch {}, not {}",
                pkg.manifest.arch.as_str(),
                self.arch.as_str()
            )));
        }
        let action = if self.installed.contains_key(&name) {
            Action::Upgrade
        } else {
            Action::Install
        };
        self.selected.insert(name.clone(), chosen_version);
        for p in &pkg.manifest.provides {
            self.selected_provides
                .entry(p.clone())
                .or_insert_with(|| name.clone());
        }
        self.stack.push(name.clone());
        let deps = pkg.manifest.depends.clone();
        for dep in &deps {
            self.resolve_constraint(dep)?;
        }
        self.stack.pop();
        self.plan.push(PlanItem {
            package: pkg,
            action,
        });
        Ok(())
    }
}

/// Solve a set of root constraints against the installed set and a
/// package source. Highest version satisfying every constraint
/// wins; conflicts, missing packages and cycles fail closed.
/// Runs up to `MAX_SOLVE_PASSES` passes, each seeded with every
/// constraint learned so far — a later constraint can force a
/// re-pick of an earlier choice (limited backtracking).
pub fn solve(
    source: &dyn PackageSource,
    arch: Arch,
    installed: Vec<InstalledPackage>,
    roots: &[Constraint],
    allow_downgrade: bool,
) -> Result<Plan, String> {
    let mut seed: HashMap<String, Vec<Constraint>> = HashMap::new();
    for r in roots {
        seed.entry(r.name.clone()).or_default().push(r.clone());
    }
    let mut last_err: Option<String> = None;
    for _pass in 0..MAX_SOLVE_PASSES {
        let mut state = SolveState::new(
            source,
            arch,
            allow_downgrade,
            installed.clone(),
            seed.clone(),
        );
        let mut result = Ok(());
        for r in roots {
            if let Err(e) = state.resolve_constraint(r) {
                result = Err(e);
                break;
            }
        }
        match result {
            Ok(()) => return Ok(Plan { items: state.plan }),
            Err(e @ SolveError::Conflict { .. }) => {
                last_err = Some(e.message());
                // Merge what this pass learned and retry: the next
                // pass picks versions satisfying all of it.
                let before = seed.values().map(|v| v.len()).sum::<usize>();
                for (name, cons) in &state.constraints {
                    let slot = seed.entry(name.clone()).or_default();
                    for c in cons {
                        if !slot.iter().any(|x| x == c) {
                            slot.push(c.clone());
                        }
                    }
                }
                let after = seed.values().map(|v| v.len()).sum::<usize>();
                if after == before {
                    break;
                }
            }
            Err(e) => return Err(e.message()),
        }
    }
    Err(last_err.unwrap_or_else(|| "dependency resolution did not converge".to_string()))
}

/// Check a solved plan against every installed package's
/// dependency constraints — including packages the plan does NOT
/// touch. The solver only accumulates constraints for packages it
/// resolves, so without this an upgrade picked for one package
/// could break an installed dependent (M7 finding: `install
/// appconf` upgraded libfoo 1.0.0 -> 2.0.0 under installed libbar,
/// which needs libfoo < 2.0.0 — the install succeeded and left
/// libbar broken). Fails closed, naming the conflict.
///
/// The check uses each plan item's NEW manifest for packages the
/// plan touches, so upgrading the dependent itself to a version
/// with looser constraints still passes. Called at plan time by
/// every planning entry point (install/upgrade/group/sysupgrade/
/// local install) and again as a backstop at the top of
/// [`apply_plan`], which re-reads the installed set from disk.
pub fn verify_plan_against_installed(
    installed: &[InstalledPackage],
    plan: &Plan,
) -> Result<(), String> {
    use std::collections::HashMap;
    // Post-plan version + provides map (real name and virtual
    // names -> owning package + version).
    let mut versions: HashMap<String, Version> = HashMap::new();
    let mut providers: HashMap<String, String> = HashMap::new();
    for pkg in installed {
        versions.insert(pkg.name.clone(), pkg.version);
        for p in &pkg.provides {
            providers
                .entry(p.clone())
                .or_insert_with(|| pkg.name.clone());
        }
    }
    // The plan's manifests (new versions, new provides, new deps).
    let mut new_depends: HashMap<String, Vec<Constraint>> = HashMap::new();
    for item in &plan.items {
        let m = &item.package.manifest;
        versions.insert(m.name.clone(), m.version);
        for p in &m.provides {
            providers.insert(p.clone(), m.name.clone());
        }
        new_depends.insert(m.name.clone(), m.depends.clone());
    }
    let depends_of = |name: &str| -> Vec<Constraint> {
        if let Some(d) = new_depends.get(name) {
            return d.clone();
        }
        installed
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.depends.clone())
            .unwrap_or_default()
    };
    for pkg in installed {
        for dep in depends_of(&pkg.name) {
            let owner = versions
                .get(&dep.name)
                .map(|v| (dep.name.clone(), *v))
                .or_else(|| {
                    providers
                        .get(&dep.name)
                        .and_then(|o| versions.get(o).map(|v| (o.clone(), *v)))
                });
            let Some((owner, version)) = owner else {
                return Err(format!(
                    "plan would break {}: {:?} would no longer be provided",
                    pkg.name, dep.name
                ));
            };
            if !dep.satisfied_by(version) {
                return Err(format!(
                    "plan would break {}: it needs {} but {} would be {}",
                    pkg.name, dep, owner, version
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Applying a plan + the public operations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct InstallReport {
    pub installed: Vec<(String, Version)>,
    pub upgraded: Vec<(String, Version, Version)>,
    pub files_placed: usize,
    pub hooks: Vec<(String, HookResult)>,
    /// Hooks that failed (the package is still installed).
    pub hook_failures: Vec<String>,
}

/// Apply one solved plan item: stage, pre-flight, place, remove
/// stale files (upgrade), write the DB record, run hooks.
/// On failure the item's placement is rolled back and the error
/// names the item.
fn apply_item(
    root: &InstallRoot,
    item: &PlanItem,
    old: Option<&InstalledPackage>,
    owned_by_other: &HashMap<String, String>,
) -> Result<(usize, Vec<(String, HookResult)>), String> {
    let name = &item.package.manifest.name;
    let stage = stage_package(root, &item.package)?;
    let placed = match (|| -> Result<Placed, String> {
        preflight_conflicts(root, &item.package, old, owned_by_other)?;
        place_stage(root, &stage, &item.package, old)
    })() {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!("installing {name}: {e}"));
        }
    };
    let count = placed.placed.len();
    if let Some(old_pkg) = old {
        if let Err(e) = remove_stale(root, old_pkg, &item.package) {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!(
                "installing {name}: {e} (files are placed, DB still describes the old version)"
            ));
        }
    }
    let record = installed_from_verified(&item.package);
    if let Err(e) = write_db(root, &record) {
        let _ = fs::remove_dir_all(&stage);
        return Err(format!(
            "installing {name}: {e} (files are placed, DB write failed)"
        ));
    }
    let hooks = run_hooks(root, &item.package.manifest.hooks);
    let _ = fs::remove_dir_all(&stage);
    Ok((count, hooks))
}

/// Apply a whole plan in order. Items already applied stay
/// applied if a later item fails — the error lists what landed.
pub fn apply_plan(root: &InstallRoot, plan: &Plan) -> Result<InstallReport, String> {
    // Backstop: refuse a plan that would break an installed
    // dependent. Callers verify at plan time too; this re-reads
    // the installed set, so a plan built against stale state is
    // still refused before anything is placed.
    let installed = list_installed(root)?;
    verify_plan_against_installed(&installed, plan)?;
    let mut report = InstallReport::default();
    let mut done: Vec<String> = Vec::new();
    for item in &plan.items {
        let name = item.package.manifest.name.clone();
        let old = load_installed(root, &name)?;
        // Ownership map of every *other* installed package, for
        // the pre-flight conflict check.
        let mut owned_by_other: HashMap<String, String> = HashMap::new();
        for other in list_installed(root)? {
            if other.name == name {
                continue;
            }
            for f in &other.files {
                owned_by_other
                    .entry(f.path.clone())
                    .or_insert_with(|| other.name.clone());
            }
        }
        match apply_item(root, item, old.as_ref(), &owned_by_other) {
            Ok((count, hooks)) => {
                report.files_placed += count;
                for (hook, result) in &hooks {
                    if let HookResult::Failed(msg) = result {
                        report
                            .hook_failures
                            .push(format!("{name}: hook {hook}: {msg}"));
                    }
                }
                report.hooks.extend(hooks);
                match item.action {
                    Action::Install => {
                        report
                            .installed
                            .push((name.clone(), item.package.manifest.version));
                    }
                    Action::Upgrade => {
                        let from = old
                            .map(|o| o.version)
                            .unwrap_or(item.package.manifest.version);
                        report
                            .upgraded
                            .push((name.clone(), from, item.package.manifest.version));
                    }
                }
                done.push(name);
            }
            Err(e) => {
                let mut msg = e;
                if !done.is_empty() {
                    msg.push_str(&format!(
                        " (already applied in this run, left installed: {})",
                        done.join(", ")
                    ));
                }
                return Err(msg);
            }
        }
    }
    Ok(report)
}

/// Remove an installed package: refuse while another installed
/// package depends on it (by name or by a provided virtual name),
/// delete exactly the files the DB owns, prune empty parent dirs,
/// drop the DB record.
pub fn remove_package(root: &InstallRoot, name: &str) -> Result<InstalledPackage, String> {
    let inst =
        load_installed(root, name)?.ok_or_else(|| format!("package {name:?} is not installed"))?;
    let mut dependents: Vec<String> = Vec::new();
    for other in list_installed(root)? {
        if other.name == name {
            continue;
        }
        for dep in &other.depends {
            if dep.name == name || inst.provides.iter().any(|p| p == &dep.name) {
                dependents.push(other.name.clone());
                break;
            }
        }
    }
    if !dependents.is_empty() {
        return Err(format!(
            "cannot remove {name:?}: still required by {}",
            dependents.join(", ")
        ));
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for f in &inst.files {
        let dest = root.dest(&f.path);
        match fs::symlink_metadata(&dest) {
            Ok(_) => {
                fs::remove_file(&dest).map_err(|e| format!("cannot remove {dest:?}: {e}"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot stat {dest:?}: {e}")),
        }
        if let Some(parent) = dest.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    dirs.sort_by(|a, b| b.components().count().cmp(&a.components().count()));
    dirs.dedup();
    for dir in dirs {
        if dir == root.root {
            continue;
        }
        let _ = fs::remove_dir(&dir);
    }
    remove_db(root, name)?;
    Ok(inst)
}

/// One drifted path found by `verify_installed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drift {
    pub package: String,
    pub path: String,
    pub problem: String,
}

/// Re-hash every owned file of every installed package and report
/// drift (missing, changed content, changed mode, changed link
/// target). An empty vec means the installed tree matches the DB.
pub fn verify_installed(root: &InstallRoot) -> Result<Vec<Drift>, String> {
    let mut drifts = Vec::new();
    for pkg in list_installed(root)? {
        for f in &pkg.files {
            let dest = root.dest(&f.path);
            let md = match fs::symlink_metadata(&dest) {
                Ok(md) => md,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    drifts.push(Drift {
                        package: pkg.name.clone(),
                        path: f.path.clone(),
                        problem: "missing".to_string(),
                    });
                    continue;
                }
                Err(e) => {
                    return Err(format!("cannot stat {dest:?}: {e}"));
                }
            };
            match f.kind {
                OwnedKind::File => {
                    if !md.is_file() {
                        drifts.push(Drift {
                            package: pkg.name.clone(),
                            path: f.path.clone(),
                            problem: format!("is not a regular file"),
                        });
                        continue;
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let mode = md.permissions().mode() & 0o777;
                        if mode != f.mode {
                            drifts.push(Drift {
                                package: pkg.name.clone(),
                                path: f.path.clone(),
                                problem: format!("mode is {:o}, DB says {:o}", mode, f.mode),
                            });
                        }
                    }
                    let data = fs::read(&dest).map_err(|e| format!("cannot read {dest:?}: {e}"))?;
                    if to_hex(&sha256(&data)) != f.sha256 {
                        drifts.push(Drift {
                            package: pkg.name.clone(),
                            path: f.path.clone(),
                            problem: "content differs from the DB hash".to_string(),
                        });
                    }
                }
                OwnedKind::Symlink => {
                    if !md.file_type().is_symlink() {
                        drifts.push(Drift {
                            package: pkg.name.clone(),
                            path: f.path.clone(),
                            problem: "is not a symlink".to_string(),
                        });
                        continue;
                    }
                    let target = fs::read_link(&dest)
                        .map_err(|e| format!("cannot read link {dest:?}: {e}"))?;
                    if target.to_string_lossy() != f.target {
                        drifts.push(Drift {
                            package: pkg.name.clone(),
                            path: f.path.clone(),
                            problem: format!(
                                "link target is {:?}, DB says {:?}",
                                target.to_string_lossy(),
                                f.target
                            ),
                        });
                    }
                }
            }
        }
    }
    Ok(drifts)
}

/// A `PackageSource` with nothing in it: local-file installs with
/// no cached index (dependencies must already be installed).
pub struct EmptySource;

impl PackageSource for EmptySource {
    fn candidates(&self, _name: &str, _arch: Arch) -> Vec<IndexPackage> {
        Vec::new()
    }

    fn fetch(&self, name: &str, _version: Version) -> Result<VerifiedPackage, String> {
        Err(format!(
            "no package named {name:?} is available (run `dracpkg update` first, or check the name)"
        ))
    }
}

/// Plan installing one already-verified package (a local `.drac`
/// file, or a repo package for `--reinstall`) plus its
/// dependencies. The package itself is appended last, after its
/// dependencies. Downgrades follow `allow_downgrade`; installing
/// the exact version already installed is an error unless
/// `reinstall` is set.
pub fn plan_local_install(
    source: &dyn PackageSource,
    arch: Arch,
    installed: Vec<InstalledPackage>,
    pkg: &VerifiedPackage,
    allow_downgrade: bool,
    reinstall: bool,
) -> Result<Plan, String> {
    let name = &pkg.manifest.name;
    let action = match installed.iter().find(|p| &p.name == name) {
        Some(inst) if inst.version == pkg.manifest.version && !reinstall => {
            return Err(format!(
                "{name} {} is already installed (use `dracpkg upgrade` or --reinstall)",
                pkg.manifest.version
            ));
        }
        Some(inst) if pkg.manifest.version < inst.version && !allow_downgrade => {
            return Err(format!(
                "installing {name} {} would downgrade {} (use --allow-downgrade to permit it)",
                pkg.manifest.version, inst.version
            ));
        }
        Some(_) => Action::Upgrade,
        None => Action::Install,
    };
    // Dependencies, minus any the package itself satisfies (by
    // name or by a provided virtual name).
    let roots: Vec<Constraint> = pkg
        .manifest
        .depends
        .iter()
        .filter(|d| d.name != *name && !pkg.manifest.provides.iter().any(|p| p == &d.name))
        .cloned()
        .collect();
    let mut plan = solve(source, arch, installed.clone(), &roots, allow_downgrade)?;
    if plan.items.iter().any(|i| &i.package.manifest.name == name) {
        return Err(format!(
            "a dependency of {name} requires a different version of {name} itself"
        ));
    }
    plan.items.push(PlanItem {
        package: pkg.clone(),
        action,
    });
    // The local package itself can supersede an installed
    // dependent's pin (its new manifest replaces the old one), so
    // this runs after the push, not inside solve().
    verify_plan_against_installed(&installed, &plan)?;
    Ok(plan)
}

/// The solver-facing entry for `install` / `upgrade`: resolve the
/// root constraints, then apply the plan.
pub fn install_with_plan(root: &InstallRoot, plan: &Plan) -> Result<InstallReport, String> {
    apply_plan(root, plan)
}

/// Solve + verify + apply for a set of repo package names (the
/// shared core of `dracpkg group install` and the `dracpkg tui`
/// front-end — the front-end wraps the library, it never
/// re-implements solving). An empty report means everything
/// requested was already installed. Version pinning is not
/// supported here; `dracpkg install --version` keeps its own
/// path through [`solve`] for that.
pub fn install_packages(
    root: &InstallRoot,
    source: &dyn PackageSource,
    arch: Arch,
    installed: Vec<InstalledPackage>,
    names: &[String],
    allow_downgrade: bool,
) -> Result<InstallReport, String> {
    let roots: Vec<Constraint> = names
        .iter()
        .map(|n| Constraint {
            name: n.clone(),
            op: None,
        })
        .collect();
    let plan = solve(source, arch, installed.clone(), &roots, allow_downgrade)
        .and_then(|p| verify_plan_against_installed(&installed, &p).map(|_| p))?;
    apply_plan(root, &plan)
}

/// Remove every installed member of `group`, refusing the whole
/// removal (removing nothing) when an installed package OUTSIDE
/// the group depends on a member. Returns the removed records in
/// removal order (dependents first). Shared by `dracpkg group
/// remove` and the `dracpkg tui` front-end, so the rule lives in
/// one place.
pub fn remove_group(
    root: &InstallRoot,
    group: &crate::groups::Group,
    installed: &[InstalledPackage],
) -> Result<Vec<InstalledPackage>, String> {
    let mut remaining: Vec<String> = group
        .packages
        .iter()
        .filter(|m| installed.iter().any(|p| &p.name == *m))
        .cloned()
        .collect();
    if remaining.is_empty() {
        return Ok(Vec::new());
    }
    // Pre-check, before removing anything: no installed package
    // OUTSIDE the removal set may depend on a member. A blocked
    // group remove removes nothing.
    for m in &remaining {
        let inst = installed.iter().find(|p| &p.name == m).unwrap();
        for other in installed {
            if remaining.contains(&other.name) {
                continue;
            }
            for dep in &other.depends {
                if dep.name == *m || inst.provides.iter().any(|p| p == &dep.name) {
                    return Err(format!(
                        "cannot remove {m:?}: still required by {:?}",
                        other.name
                    ));
                }
            }
        }
    }
    // Remove dependents first: each pass removes a member no
    // still-remaining member depends on. `remove_package`
    // re-checks the live installed set, so this ordering is
    // defence in depth, not the only guard.
    let mut removed: Vec<InstalledPackage> = Vec::new();
    while !remaining.is_empty() {
        let mut progress = false;
        let mut i = 0;
        while i < remaining.len() {
            let m = remaining[i].clone();
            let inst = installed.iter().find(|p| p.name == m).unwrap();
            let blocked = remaining.iter().any(|other| {
                other != &m
                    && installed
                        .iter()
                        .find(|p| &p.name == other)
                        .is_some_and(|o| {
                            o.depends
                                .iter()
                                .any(|d| d.name == m || inst.provides.iter().any(|p| p == &d.name))
                        })
            });
            if blocked {
                i += 1;
                continue;
            }
            match remove_package(root, &m) {
                Ok(r) => {
                    removed.push(r);
                    remaining.remove(i);
                    progress = true;
                }
                Err(e) => return Err(e),
            }
        }
        if !progress {
            return Err(format!(
                "dependency cycle among group members: {}",
                remaining.join(", ")
            ));
        }
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ed25519;
    use crate::package::BuildInput;

    fn test_seed() -> [u8; 32] {
        let mut s = [0u8; 32];
        s[31] = 1;
        s
    }

    fn zstd_present() -> bool {
        Command::new("zstd").arg("--version").output().is_ok()
    }

    // -- DB format -----------------------------------------------------------

    fn sample_record() -> InstalledPackage {
        InstalledPackage {
            name: "hello-drac".to_string(),
            version: Version::parse("0.1.0").unwrap(),
            arch: Arch::X86_64,
            group: Some("drac-core".to_string()),
            depends: vec![Constraint::parse("draclog (>= 0.1.0)").unwrap()],
            provides: vec!["hello".to_string()],
            files: vec![
                OwnedFile {
                    path: "usr/bin/hello".to_string(),
                    kind: OwnedKind::File,
                    mode: 0o755,
                    sha256: "a".repeat(64),
                    target: String::new(),
                },
                OwnedFile {
                    path: "usr/bin/hlink".to_string(),
                    kind: OwnedKind::Symlink,
                    mode: 0o777,
                    sha256: String::new(),
                    target: "hello".to_string(),
                },
                OwnedFile {
                    path: "usr/share/doc with space/readme.txt".to_string(),
                    kind: OwnedKind::File,
                    mode: 0o644,
                    sha256: "b".repeat(64),
                    target: String::new(),
                },
            ],
        }
    }

    #[test]
    fn db_roundtrip_and_escapes() {
        let pkg = sample_record();
        let text = render_db(&pkg);
        let back = parse_db(&text).unwrap();
        assert_eq!(back, pkg);
        // The spaced path survives as one field.
        assert!(text.contains("usr/share/doc\\ with\\ space/readme.txt"));
        // Field escaping round-trips exactly.
        assert_eq!(escape_field("a b\\c"), "a\\ b\\\\c");
        assert_eq!(split_escaped("a\\ b\\\\c").unwrap(), vec!["a b\\c"]);
        assert!(split_escaped("trailing\\").is_err());
        assert!(split_escaped("bad\\q").is_err());
    }

    #[test]
    fn db_rejections() {
        let good = render_db(&sample_record());
        // Unknown key.
        assert!(parse_db(&good.replace("arch =", "arhc =")).is_err());
        // Duplicate key.
        assert!(parse_db(&format!("{good}arch = \"i686\"\n")).is_err());
        // Missing required key.
        assert!(parse_db(&good.replace("version = \"0.1.0\"\n", "")).is_err());
        // Bad sha / mode / path.
        assert!(parse_db(&good.replace(&"a".repeat(64), &"A".repeat(64))).is_err());
        assert!(parse_db(&good.replace("file 755 ", "file 7777 ")).is_err());
        assert!(parse_db(&good.replace("usr/bin/hello", "../etc/passwd")).is_err());
        // Duplicate path.
        assert!(parse_db(&format!(
            "{good}file 644 {} usr/bin/hello\n",
            "c".repeat(64)
        ))
        .is_err());
        // Header after records.
        assert!(parse_db(&format!("{good}group = \"drac-tui\"\n")).is_err());
        // Unknown record kind.
        assert!(parse_db(&format!("{good}blob 1 2 3\n")).is_err());
        // Truncated / garbage.
        assert!(parse_db("").is_err());
        assert!(parse_db("garbage\n").is_err());
        // Wrong version string.
        assert!(parse_db(&good.replace("0.1.0", "0.1")).is_err());
    }

    // -- Solver (in-memory source, no zstd needed) ---------------------------

    fn fake_pkg(name: &str, version: &str, depends: &[&str], provides: &[&str]) -> VerifiedPackage {
        let mut text = format!(
            "name = \"{name}\"\nversion = \"{version}\"\narch = \"x86_64\"\ndescription = \"fixture\"\nlicense = \"GPL-3.0-or-later\"\n"
        );
        if !depends.is_empty() {
            let items: Vec<String> = depends.iter().map(|d| format!("\"{d}\"")).collect();
            text.push_str(&format!("depends = [{}]\n", items.join(", ")));
        }
        if !provides.is_empty() {
            let items: Vec<String> = provides.iter().map(|p| format!("\"{p}\"")).collect();
            text.push_str(&format!("provides = [{}]\n", items.join(", ")));
        }
        text.push_str(&format!(
            "payload_sha256 = \"{}\"\npayload_size = 0\n",
            "0".repeat(64)
        ));
        let manifest = manifest::parse_manifest(&text, None).unwrap();
        VerifiedPackage {
            manifest,
            entries: vec![],
            framing: package::Framing::Zstd,
            manifest_bytes: vec![],
            signature: [0u8; 64],
        }
    }

    struct MemSource {
        pkgs: HashMap<String, Vec<VerifiedPackage>>,
    }

    impl MemSource {
        fn new(list: Vec<VerifiedPackage>) -> MemSource {
            let mut pkgs: HashMap<String, Vec<VerifiedPackage>> = HashMap::new();
            for p in list {
                pkgs.entry(p.manifest.name.clone()).or_default().push(p);
            }
            MemSource { pkgs }
        }
    }

    impl PackageSource for MemSource {
        fn candidates(&self, name: &str, arch: Arch) -> Vec<IndexPackage> {
            let mut out: Vec<IndexPackage> = self
                .pkgs
                .get(name)
                .map(|v| {
                    v.iter()
                        .filter(|p| p.manifest.arch.matches(arch))
                        .map(|p| IndexPackage {
                            name: p.manifest.name.clone(),
                            version: p.manifest.version,
                            arch: p.manifest.arch,
                            file: format!(
                                "pool/{}_{}_{}.drac",
                                p.manifest.name,
                                p.manifest.version,
                                p.manifest.arch.as_str()
                            ),
                            sha256: "0".repeat(64),
                            size: 0,
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.sort_by(|a, b| b.version.cmp(&a.version));
            out
        }

        fn fetch(&self, name: &str, version: Version) -> Result<VerifiedPackage, String> {
            self.pkgs
                .get(name)
                .and_then(|v| v.iter().find(|p| p.manifest.version == version).cloned())
                .ok_or_else(|| format!("no fixture package {name} {version}"))
        }
    }

    fn installed_fixture(
        name: &str,
        version: &str,
        depends: &[&str],
        provides: &[&str],
    ) -> InstalledPackage {
        InstalledPackage {
            name: name.to_string(),
            version: Version::parse(version).unwrap(),
            arch: Arch::X86_64,
            group: None,
            depends: depends
                .iter()
                .map(|d| Constraint::parse(d).unwrap())
                .collect(),
            provides: provides.iter().map(|s| s.to_string()).collect(),
            files: vec![],
        }
    }

    fn plan_names(plan: &Plan) -> Vec<(String, String, Action)> {
        plan.items
            .iter()
            .map(|i| {
                (
                    i.package.manifest.name.clone(),
                    i.package.manifest.version.to_string(),
                    i.action,
                )
            })
            .collect()
    }

    #[test]
    fn solver_simple_and_chain() {
        let src = MemSource::new(vec![
            fake_pkg("app", "1.0.0", &["lib (>= 1.0.0)"], &[]),
            fake_pkg("lib", "1.0.0", &[], &[]),
            fake_pkg("lib", "2.0.0", &[], &[]),
        ]);
        let plan = solve(
            &src,
            Arch::X86_64,
            vec![],
            &[Constraint::parse("app").unwrap()],
            false,
        )
        .unwrap();
        // Highest lib satisfying >= 1.0.0, deps first.
        assert_eq!(
            plan_names(&plan),
            vec![
                ("lib".to_string(), "2.0.0".to_string(), Action::Install),
                ("app".to_string(), "1.0.0".to_string(), Action::Install),
            ]
        );
    }

    #[test]
    fn solver_backtracks_to_lower_version() {
        // app takes any lib (picks 2.0.0 first); util needs lib < 1.5.0.
        // The solver must re-pick lib 1.0.0 on the second pass.
        let src = MemSource::new(vec![
            fake_pkg("app", "1.0.0", &["lib"], &[]),
            fake_pkg("util", "1.0.0", &["lib (< 1.5.0)"], &[]),
            fake_pkg("lib", "1.0.0", &[], &[]),
            fake_pkg("lib", "2.0.0", &[], &[]),
        ]);
        let plan = solve(
            &src,
            Arch::X86_64,
            vec![],
            &[
                Constraint::parse("app").unwrap(),
                Constraint::parse("util").unwrap(),
            ],
            false,
        )
        .unwrap();
        assert_eq!(
            plan_names(&plan),
            vec![
                ("lib".to_string(), "1.0.0".to_string(), Action::Install),
                ("app".to_string(), "1.0.0".to_string(), Action::Install),
                ("util".to_string(), "1.0.0".to_string(), Action::Install),
            ]
        );
    }

    #[test]
    fn solver_conflict_missing_cycle() {
        // Genuine conflict: foo needs baz >= 2.0.0, bar needs baz < 2.0.0.
        let src = MemSource::new(vec![
            fake_pkg("foo", "1.0.0", &["baz (>= 2.0.0)"], &[]),
            fake_pkg("bar", "1.0.0", &["baz (< 2.0.0)"], &[]),
            fake_pkg("baz", "1.0.0", &[], &[]),
            fake_pkg("baz", "2.0.0", &[], &[]),
        ]);
        let err = solve(
            &src,
            Arch::X86_64,
            vec![],
            &[
                Constraint::parse("foo").unwrap(),
                Constraint::parse("bar").unwrap(),
            ],
            false,
        )
        .unwrap_err();
        assert!(err.contains("conflicting"), "unexpected error: {err}");
        // Missing dependency.
        let src = MemSource::new(vec![fake_pkg("lonely", "1.0.0", &["ghost"], &[])]);
        let err = solve(
            &src,
            Arch::X86_64,
            vec![],
            &[Constraint::parse("lonely").unwrap()],
            false,
        )
        .unwrap_err();
        assert!(
            err.contains("no package named \"ghost\""),
            "unexpected error: {err}"
        );
        // Cycle: a <-> b.
        let src = MemSource::new(vec![
            fake_pkg("a", "1.0.0", &["b"], &[]),
            fake_pkg("b", "1.0.0", &["a"], &[]),
        ]);
        let err = solve(
            &src,
            Arch::X86_64,
            vec![],
            &[Constraint::parse("a").unwrap()],
            false,
        )
        .unwrap_err();
        assert!(err.contains("cycle"), "unexpected error: {err}");
    }

    #[test]
    fn solver_installed_and_downgrade() {
        let src = MemSource::new(vec![
            fake_pkg("app", "1.0.0", &["lib (>= 2.0.0)"], &[]),
            fake_pkg("lib", "1.0.0", &[], &[]),
            fake_pkg("lib", "2.0.0", &[], &[]),
        ]);
        // Installed lib 1.0.0 is too old: upgrade it, then install app.
        let plan = solve(
            &src,
            Arch::X86_64,
            vec![installed_fixture("lib", "1.0.0", &[], &[])],
            &[Constraint::parse("app").unwrap()],
            false,
        )
        .unwrap();
        assert_eq!(
            plan_names(&plan),
            vec![
                ("lib".to_string(), "2.0.0".to_string(), Action::Upgrade),
                ("app".to_string(), "1.0.0".to_string(), Action::Install),
            ]
        );
        // Installed lib 2.0.0 already satisfies: only app is planned.
        let plan = solve(
            &src,
            Arch::X86_64,
            vec![installed_fixture("lib", "2.0.0", &[], &[])],
            &[Constraint::parse("app").unwrap()],
            false,
        )
        .unwrap();
        assert_eq!(
            plan_names(&plan),
            vec![("app".to_string(), "1.0.0".to_string(), Action::Install)]
        );
        // Downgrade refused without the flag, allowed with it.
        let err = solve(
            &src,
            Arch::X86_64,
            vec![installed_fixture("lib", "2.0.0", &[], &[])],
            &[Constraint::parse("lib (= 1.0.0)").unwrap()],
            false,
        )
        .unwrap_err();
        assert!(err.contains("downgrade"), "unexpected error: {err}");
        let plan = solve(
            &src,
            Arch::X86_64,
            vec![installed_fixture("lib", "2.0.0", &[], &[])],
            &[Constraint::parse("lib (= 1.0.0)").unwrap()],
            true,
        )
        .unwrap();
        assert_eq!(
            plan_names(&plan),
            vec![("lib".to_string(), "1.0.0".to_string(), Action::Upgrade)]
        );
        // A provided virtual name satisfies the constraint.
        let plan = solve(
            &src,
            Arch::X86_64,
            vec![installed_fixture("hello-drac", "0.1.0", &[], &["hello"])],
            &[Constraint::parse("hello").unwrap()],
            false,
        )
        .unwrap();
        assert!(plan.is_empty());
    }

    // -- Plans must not break installed dependents (M7) --------------------
    //
    // The solver only accumulates constraints for packages it
    // resolves, so `verify_plan_against_installed` is the check
    // that stops an upgrade picked for one package breaking an
    // installed dependent. Regression tests for the M7 gate
    // finding: `install appconf` upgraded libfoo 1.0.0 -> 2.0.0
    // under installed libbar (libfoo < 2.0.0) and succeeded.

    fn m7_source() -> MemSource {
        MemSource::new(vec![
            fake_pkg("libfoo", "1.0.0", &[], &[]),
            fake_pkg("libfoo", "2.0.0", &[], &[]),
            fake_pkg("libbar", "1.0.0", &["libfoo (< 2.0.0)"], &[]),
            fake_pkg("appconf", "1.0.0", &["libfoo (>= 2.0.0)"], &[]),
        ])
    }

    fn m7_installed() -> Vec<InstalledPackage> {
        vec![
            installed_fixture("libfoo", "1.0.0", &[], &[]),
            installed_fixture("libbar", "1.0.0", &["libfoo (< 2.0.0)"], &[]),
        ]
    }

    #[test]
    fn plan_refuses_install_breaking_installed_dependent() {
        let src = m7_source();
        let installed = m7_installed();
        let plan = solve(
            &src,
            Arch::X86_64,
            installed.clone(),
            &[Constraint::parse("appconf").unwrap()],
            false,
        )
        .unwrap();
        // The solver picks libfoo 2.0.0 for appconf; the plan-time
        // check refuses it because installed libbar pins libfoo.
        let err = verify_plan_against_installed(&installed, &plan).unwrap_err();
        assert!(
            err.contains("would break libbar"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn plan_refuses_upgrade_breaking_installed_dependent() {
        let src = m7_source();
        let installed = m7_installed();
        let plan = solve(
            &src,
            Arch::X86_64,
            installed.clone(),
            &[Constraint::parse("libfoo (> 1.0.0)").unwrap()],
            false,
        )
        .unwrap();
        let err = verify_plan_against_installed(&installed, &plan).unwrap_err();
        assert!(
            err.contains("would break libbar"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn plan_allows_install_once_blocker_is_gone() {
        let src = m7_source();
        let installed = vec![installed_fixture("libfoo", "1.0.0", &[], &[])];
        let plan = solve(
            &src,
            Arch::X86_64,
            installed.clone(),
            &[Constraint::parse("appconf").unwrap()],
            false,
        )
        .unwrap();
        verify_plan_against_installed(&installed, &plan).unwrap();
        assert_eq!(
            plan_names(&plan),
            vec![
                ("libfoo".to_string(), "2.0.0".to_string(), Action::Upgrade),
                ("appconf".to_string(), "1.0.0".to_string(), Action::Install),
            ]
        );
    }

    #[test]
    fn plan_allows_upgrade_when_dependent_also_upgraded() {
        // appfoo 1.0.0 pins libfoo < 2.0.0, but appfoo 2.0.0 allows
        // libfoo >= 2.0.0: upgrading both must pass, because the
        // check reads the dependent's NEW manifest.
        let src = MemSource::new(vec![
            fake_pkg("libfoo", "2.0.0", &[], &[]),
            fake_pkg("appfoo", "2.0.0", &["libfoo (>= 2.0.0)"], &[]),
        ]);
        let installed = vec![
            installed_fixture("libfoo", "1.0.0", &[], &[]),
            installed_fixture("appfoo", "1.0.0", &["libfoo (< 2.0.0)"], &[]),
        ];
        let plan = solve(
            &src,
            Arch::X86_64,
            installed.clone(),
            &[
                Constraint::parse("appfoo (> 1.0.0)").unwrap(),
                Constraint::parse("libfoo (> 1.0.0)").unwrap(),
            ],
            false,
        )
        .unwrap();
        verify_plan_against_installed(&installed, &plan).unwrap();
    }

    #[test]
    fn local_install_allows_upgrading_the_blocker_itself() {
        // Installing libbar 2.0.0 from a local file supersedes
        // libbar 1.0.0's pin on libfoo, so the libfoo upgrade its
        // new manifest needs is allowed.
        let src = MemSource::new(vec![fake_pkg("libfoo", "2.0.0", &[], &[])]);
        let installed = m7_installed();
        let pkg = fake_pkg("libbar", "2.0.0", &["libfoo (>= 2.0.0)"], &[]);
        let plan = plan_local_install(&src, Arch::X86_64, installed, &pkg, false, false).unwrap();
        assert_eq!(
            plan_names(&plan),
            vec![
                ("libfoo".to_string(), "2.0.0".to_string(), Action::Upgrade),
                ("libbar".to_string(), "2.0.0".to_string(), Action::Upgrade),
            ]
        );
    }

    #[test]
    fn local_install_refuses_breaking_installed_dependent() {
        // Same fixture, but the local package is appconf: libbar
        // stays installed and pins libfoo, so this must fail.
        let src = m7_source();
        let installed = m7_installed();
        let pkg = fake_pkg("appconf", "1.0.0", &["libfoo (>= 2.0.0)"], &[]);
        let err =
            plan_local_install(&src, Arch::X86_64, installed, &pkg, false, false).unwrap_err();
        assert!(
            err.contains("would break libbar"),
            "unexpected error: {err}"
        );
    }

    // -- End-to-end install / upgrade / remove (needs zstd) ---------------

    fn fixture_pkg_dir(
        tag: &str,
        name: &str,
        version: &str,
        depends: &[&str],
        bin_name: &str,
    ) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dracpkg-m4-{tag}-{name}-{version}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/bin")).unwrap();
        fs::create_dir_all(dir.join("usr/share/doc").join(name)).unwrap();
        let mut manifest = format!(
            "name = \"{name}\"\nversion = \"{version}\"\narch = \"x86_64\"\ndescription = \"M4 fixture\"\nlicense = \"GPL-3.0-or-later\"\n"
        );
        if !depends.is_empty() {
            let items: Vec<String> = depends.iter().map(|d| format!("\"{d}\"")).collect();
            manifest.push_str(&format!("depends = [{}]\n", items.join(", ")));
        }
        fs::write(dir.join("manifest.toml"), manifest).unwrap();
        fs::write(
            dir.join("usr/bin").join(bin_name),
            format!("{name} {version}\n"),
        )
        .unwrap();
        fs::write(
            dir.join("usr/share/doc").join(name).join("readme.txt"),
            format!("readme {name} {version}\n"),
        )
        .unwrap();
        dir
    }

    fn build_fixture(tag: &str, name: &str, version: &str, depends: &[&str]) -> PathBuf {
        build_fixture_bin(tag, name, version, depends, name)
    }

    fn build_fixture_bin(
        tag: &str,
        name: &str,
        version: &str,
        depends: &[&str],
        bin_name: &str,
    ) -> PathBuf {
        let dir = fixture_pkg_dir(tag, name, version, depends, bin_name);
        let bytes = package::build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        // The file name must match the manifest
        // (`<name>_<version>_<arch>.drac`); the per-test dir keeps
        // parallel tests from sharing it.
        let out_dir = std::env::temp_dir().join(format!("dracpkg-m4-{tag}"));
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join(format!("{name}_{version}_x86_64.drac"));
        fs::write(&out, &bytes).unwrap();
        let _ = fs::remove_dir_all(&dir);
        out
    }

    fn fake_root(tag: &str) -> InstallRoot {
        let root = std::env::temp_dir().join(format!("dracpkg-m4-root-{tag}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        InstallRoot {
            root: root.clone(),
            state_dir: root.join("var/lib/dracpkg"),
        }
    }

    fn pubkey() -> [u8; 32] {
        ed25519::public_key(&test_seed())
    }

    fn install_file(root: &InstallRoot, path: &Path) -> InstallReport {
        let pkg = package::verify_package(path, &pubkey()).unwrap();
        let plan = Plan {
            items: vec![PlanItem {
                package: pkg,
                action: Action::Install,
            }],
        };
        apply_plan(root, &plan).unwrap()
    }

    #[test]
    fn e2e_install_upgrade_remove_verify() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let root = fake_root("e2e");
        let v1 = build_fixture("e2e", "hello-drac", "0.1.0", &[]);
        let rep = install_file(&root, &v1);
        assert_eq!(rep.installed.len(), 1);
        assert_eq!(rep.files_placed, 2);
        assert!(root.dest("usr/bin/hello-drac").exists());
        assert_eq!(
            fs::read_to_string(root.dest("usr/bin/hello-drac")).unwrap(),
            "hello-drac 0.1.0\n"
        );
        let listed = list_installed(&root).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].version.to_string(), "0.1.0");
        assert_eq!(listed[0].files.len(), 2);
        // Clean verify.
        assert!(verify_installed(&root).unwrap().is_empty());
        // Tamper + delete -> drift.
        fs::write(root.dest("usr/bin/hello-drac"), "tampered\n").unwrap();
        let drifts = verify_installed(&root).unwrap();
        assert_eq!(drifts.len(), 1);
        assert!(drifts[0].problem.contains("differs"));
        fs::remove_file(root.dest("usr/share/doc/hello-drac/readme.txt")).unwrap();
        let drifts = verify_installed(&root).unwrap();
        assert_eq!(drifts.len(), 2);
        assert!(drifts.iter().any(|d| d.problem == "missing"));
        // Upgrade to 0.2.0: file content changes; a file only in
        // 0.1.0 must be gone afterwards.
        let v2 = build_fixture("e2e", "hello-drac", "0.2.0", &[]);
        let pkg = package::verify_package(&v2, &pubkey()).unwrap();
        let plan = Plan {
            items: vec![PlanItem {
                package: pkg,
                action: Action::Upgrade,
            }],
        };
        let rep = apply_plan(&root, &plan).unwrap();
        assert_eq!(rep.upgraded.len(), 1);
        assert_eq!(rep.upgraded[0].1.to_string(), "0.1.0");
        assert_eq!(
            fs::read_to_string(root.dest("usr/bin/hello-drac")).unwrap(),
            "hello-drac 0.2.0\n"
        );
        assert!(verify_installed(&root).unwrap().is_empty());
        assert_eq!(
            load_installed(&root, "hello-drac")
                .unwrap()
                .unwrap()
                .version
                .to_string(),
            "0.2.0"
        );
        // Remove: files + DB gone, empty parent dirs pruned.
        let removed = remove_package(&root, "hello-drac").unwrap();
        assert_eq!(removed.version.to_string(), "0.2.0");
        assert!(!root.dest("usr/bin/hello-drac").exists());
        assert!(!root.dest("usr/bin").exists());
        assert!(list_installed(&root).unwrap().is_empty());
        assert!(remove_package(&root, "hello-drac").is_err());
        let _ = fs::remove_dir_all(&root.root);
        let _ = fs::remove_file(&v1);
        let _ = fs::remove_file(&v2);
    }

    #[test]
    fn e2e_remove_refused_with_dependent_and_conflict() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let root = fake_root("dep");
        let lib = build_fixture("dep", "libfoo", "1.0.0", &[]);
        let app = build_fixture("dep", "appfoo", "1.0.0", &["libfoo (>= 1.0.0)"]);
        install_file(&root, &lib);
        install_file(&root, &app);
        // libfoo is required by appfoo.
        let err = remove_package(&root, "libfoo").unwrap_err();
        assert!(err.contains("appfoo"), "unexpected error: {err}");
        assert!(root.dest("usr/bin/libfoo").exists());
        // A second package owning the same path cannot install.
        let clash = build_fixture_bin("dep", "clashfoo", "1.0.0", &[], "libfoo");
        let pkg = package::verify_package(&clash, &pubkey()).unwrap();
        let plan = Plan {
            items: vec![PlanItem {
                package: pkg,
                action: Action::Install,
            }],
        };
        let err = apply_plan(&root, &plan).unwrap_err();
        assert!(err.contains("conflicting"), "unexpected error: {err}");
        // The first package is untouched.
        assert!(verify_installed(&root).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root.root);
        for f in [lib, app, clash] {
            let _ = fs::remove_file(f);
        }
    }

    #[test]
    fn e2e_symlink_payload_and_hooks() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let root = fake_root("hooks");
        // A fake update-mime-database under the fake root, logging
        // its invocations.
        let bin = root.dest("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(root.dest("usr/share/mime")).unwrap();
        let log = root.dest("hook.log");
        fs::write(
            bin.join("update-mime-database"),
            format!("#!/bin/sh\necho mime \"$@\" >> {}\n", log.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                bin.join("update-mime-database"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        // Package with a symlink + the mime hook.
        let dir = std::env::temp_dir().join("dracpkg-m4-hooks-src");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/bin")).unwrap();
        fs::write(
            dir.join("manifest.toml"),
            "name = \"hookfoo\"\nversion = \"1.0.0\"\narch = \"x86_64\"\ndescription = \"hook fixture\"\nlicense = \"GPL-3.0-or-later\"\nhooks = [\"refresh-mime-database\", \"ldconfig\"]\n",
        )
        .unwrap();
        fs::write(dir.join("usr/bin/tool"), "tool\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("tool", dir.join("usr/bin/tool-link")).unwrap();
        let bytes = package::build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        let out_dir = std::env::temp_dir().join("dracpkg-m4-hooks");
        fs::create_dir_all(&out_dir).unwrap();
        let file = out_dir.join("hookfoo_1.0.0_x86_64.drac");
        fs::write(&file, &bytes).unwrap();
        let _ = fs::remove_dir_all(&dir);
        let rep = install_file(&root, &file);
        assert_eq!(rep.installed.len(), 1);
        // The symlink landed as a symlink, pointing inside.
        let link = root.dest("usr/bin/tool-link");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&link).unwrap().to_string_lossy(), "tool");
        assert!(verify_installed(&root).unwrap().is_empty());
        // refresh-mime-database ran (fake tool logged); ldconfig
        // skipped (no ldconfig under the fake root).
        assert!(fs::read_to_string(&log)
            .unwrap()
            .contains(&root.dest("usr/share/mime").display().to_string()));
        assert_eq!(rep.hooks.len(), 2);
        assert!(matches!(rep.hooks[0].1, HookResult::Ok));
        assert!(matches!(rep.hooks[1].1, HookResult::Skipped(_)));
        assert!(rep.hook_failures.is_empty());
        let _ = fs::remove_dir_all(&root.root);
        let _ = fs::remove_file(&file);
    }

    // -- install_packages / remove_group (Phase 8 M5 shared core) --------

    fn test_root(tag: &str) -> InstallRoot {
        let root = std::env::temp_dir().join(format!("dracpkg-m5-{tag}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        InstallRoot {
            root: root.clone(),
            state_dir: root.join("var/lib/dracpkg"),
        }
    }

    #[test]
    fn install_packages_already_installed_is_empty_report() {
        // Everything requested is already installed: solve yields
        // an empty plan and apply does nothing — no fetch, no zstd.
        let src = MemSource::new(vec![fake_pkg("libbar", "1.0.0", &[], &[])]);
        let installed = vec![installed_fixture("libbar", "1.0.0", &[], &[])];
        let root = test_root("already");
        let rep = install_packages(
            &root,
            &src,
            Arch::X86_64,
            installed,
            &["libbar".to_string()],
            false,
        )
        .unwrap();
        assert!(rep.installed.is_empty() && rep.upgraded.is_empty());
        assert_eq!(rep.files_placed, 0);
        let _ = fs::remove_dir_all(&root.root);
    }

    #[test]
    fn install_packages_missing_dep_fails_closed() {
        let src = MemSource::new(vec![fake_pkg("lonely", "1.0.0", &["ghost"], &[])]);
        let root = test_root("missing");
        let err = install_packages(
            &root,
            &src,
            Arch::X86_64,
            vec![],
            &["lonely".to_string()],
            false,
        )
        .unwrap_err();
        assert!(
            err.contains("no package named \"ghost\""),
            "unexpected error: {err}"
        );
        let _ = fs::remove_dir_all(&root.root);
    }

    #[test]
    fn remove_group_orders_and_blocks() {
        use crate::groups::Group;
        // appbar depends on libbar; appbaz (outside the group)
        // also depends on libbar.
        let root = test_root("group");
        for (name, deps) in [
            ("libbar", &[][..]),
            ("appbar", &["libbar"][..]),
            ("appbaz", &["libbar"][..]),
        ] {
            save_installed(&root, &installed_fixture(name, "1.0.0", deps, &[])).unwrap();
        }
        let group = Group {
            name: "drac-tui".to_string(),
            packages: vec!["appbar".to_string(), "libbar".to_string()],
        };
        // Blocked: appbaz outside the group needs libbar — nothing removed.
        let err = remove_group(&root, &group, &list_installed(&root).unwrap()).unwrap_err();
        assert!(err.contains("appbaz"), "unexpected error: {err}");
        assert_eq!(list_installed(&root).unwrap().len(), 3);
        // With appbaz gone, removal succeeds, dependents first.
        remove_package(&root, "appbaz").unwrap();
        let removed = remove_group(&root, &group, &list_installed(&root).unwrap()).unwrap();
        assert_eq!(
            removed.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["appbar", "libbar"]
        );
        assert!(list_installed(&root).unwrap().is_empty());
        // Removing an already-absent group is an empty success.
        let removed = remove_group(&root, &group, &list_installed(&root).unwrap()).unwrap();
        assert!(removed.is_empty());
        let _ = fs::remove_dir_all(&root.root);
    }
}
