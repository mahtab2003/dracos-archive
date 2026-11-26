//! Repository index tooling for dracpkg (Phase 6, M2).
//!
//! The repo is a signed static tree (plan §7): per arch + channel,
//! `index.json` lists the pool packages with their sha256 + size,
//! and `index.json.sig` is a raw 64-byte Ed25519 signature over the
//! exact `index.json` bytes (Phase 0 scheme, unchanged).
//!
//! This module owns:
//! - a minimal JSON reader/writer for the fixed index schema (no
//!   external crates anywhere in the workspace, so no serde);
//! - `build_index`: regenerate `index.json` + `.sig` from a pool
//!   directory, deterministically ordered;
//! - `verify_index`: signature + schema + entry sanity + pool
//!   file hash/size checks, failing closed on any mismatch.
//!
//! The JSON parser is deliberately small: objects, arrays, strings
//! (with escapes), and non-negative integers only — exactly what the
//! index schema needs. Anything else is a parse error, never a
//! silent coercion. Nesting is capped so a crafted index cannot
//! blow the stack.

use crate::crypto::{sha256_hex, to_hex};
use crate::ed25519;
use crate::manifest::{valid_name, Arch};
use crate::package;
use crate::version::Version;
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum JSON nesting depth (objects/arrays). The index schema
/// nests at most 3 deep; 32 leaves ample headroom while bounding
/// recursion on adversarial input.
pub const MAX_JSON_DEPTH: usize = 32;

/// Maximum `index.json` size accepted (1 MiB — an index of 100k
/// packages is far smaller; anything bigger is not an index).
pub const MAX_INDEX_BYTES: u64 = 1024 * 1024;

// ---------------------------------------------------------------------------
// Minimal JSON value + parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// Non-negative integer only (the schema has no floats).
    Int(u64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a [u8]) -> Self {
        JsonParser {
            bytes: text,
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, ch: u8) -> Result<(), String> {
        self.skip_ws();
        match self.peek() {
            Some(b) if b == ch => {
                self.pos += 1;
                Ok(())
            }
            Some(b) => Err(format!(
                "JSON: expected {ch:?} at {pos}, found {b:?}",
                pos = self.pos
            )),
            None => Err(format!("JSON: expected {ch:?} at end of input")),
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON: nesting too deep".to_string());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(Json::Str(self.parse_string()?)),
            Some(b't') => self.parse_literal(b"true", Json::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", Json::Bool(false)),
            Some(b'n') => self.parse_literal(b"null", Json::Null),
            Some(b'0'..=b'9') | Some(b'-') => self.parse_number(),
            Some(b) => Err(format!("JSON: unexpected byte {b:?} at {}", self.pos)),
            None => Err("JSON: unexpected end of input".to_string()),
        }
    }

    fn parse_literal(&mut self, word: &[u8], value: Json) -> Result<Json, String> {
        if self.bytes.len() - self.pos < word.len()
            || &self.bytes[self.pos..self.pos + word.len()] != word
        {
            return Err(format!("JSON: bad literal at {}", self.pos));
        }
        self.pos += word.len();
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        // Non-negative integers only. A leading '-', fraction, or
        // exponent is a schema error, not something to coerce.
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(format!("JSON: bad number at {start}"));
        }
        match self.peek() {
            Some(b'.') | Some(b'e') | Some(b'E') | Some(b'-') | Some(b'+') => Err(format!(
                "JSON: only non-negative integers are supported (at {start})"
            )),
            _ => {
                let text = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "JSON: bad number".to_string())?;
                text.parse::<u64>()
                    .map(Json::Int)
                    .map_err(|_| format!("JSON: integer {text:?} out of range"))
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        // Caller guarantees peek() == b'"'.
        self.pos += 1;
        let mut out = String::new();
        loop {
            let b = match self.peek() {
                Some(b) => b,
                None => return Err("JSON: unterminated string".to_string()),
            };
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or("JSON: unterminated escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let cp = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                // High surrogate: a low surrogate must follow.
                                if self.peek() == Some(b'\\')
                                    && self.bytes.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let lo = self.parse_hex4()?;
                                    if !(0xDC00..0xE000).contains(&lo) {
                                        return Err("JSON: bad low surrogate".to_string());
                                    }
                                    let c = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                    out.push(char::from_u32(c).ok_or("JSON: bad surrogate pair")?);
                                } else {
                                    return Err("JSON: lone high surrogate".to_string());
                                }
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return Err("JSON: lone low surrogate".to_string());
                            } else {
                                out.push(char::from_u32(cp).ok_or("JSON: bad unicode escape")?);
                            }
                        }
                        _ => return Err(format!("JSON: bad escape \\{esc:?}")),
                    }
                }
                0x00..=0x1F => {
                    return Err("JSON: raw control character in string".to_string());
                }
                _ => {
                    // Copy one UTF-8 scalar (the input is validated as
                    // UTF-8 by the caller before parsing).
                    let rest = &self.bytes[self.pos - 1..];
                    let s = std::str::from_utf8(rest)
                        .map_err(|_| "JSON: invalid UTF-8 in string".to_string())?;
                    let ch = s.chars().next().unwrap();
                    out.push(ch);
                    self.pos += ch.len_utf8() - 1;
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, String> {
        if self.bytes.len() - self.pos < 4 {
            return Err("JSON: truncated \\u escape".to_string());
        }
        let mut v: u32 = 0;
        for _ in 0..4 {
            let b = self.bytes[self.pos];
            self.pos += 1;
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u32,
                b'a'..=b'f' => (b - b'a') as u32 + 10,
                b'A'..=b'F' => (b - b'A') as u32 + 10,
                _ => return Err("JSON: bad hex digit in \\u escape".to_string()),
            };
            v = (v << 4) | d;
        }
        Ok(v)
    }

    fn parse_array(&mut self, depth: usize) -> Result<Json, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.parse_value(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(format!("JSON: expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<Json, String> {
        self.pos += 1; // '{'
        let mut pairs: Vec<(String, Json)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(pairs));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("JSON: expected object key at {}", self.pos));
            }
            let key = self.parse_string()?;
            if pairs.iter().any(|(k, _)| *k == key) {
                return Err(format!("JSON: duplicate key {key:?}"));
            }
            self.expect(b':')?;
            let value = self.parse_value(depth + 1)?;
            pairs.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(pairs));
                }
                _ => return Err(format!("JSON: expected ',' or '}}' at {}", self.pos)),
            }
        }
    }
}

/// Parse a whole JSON document: one value, then only whitespace.
pub fn parse_json(text: &str) -> Result<Json, String> {
    let bytes = text.as_bytes();
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        return Err(format!(
            "JSON: input is {} bytes, over the {MAX_INDEX_BYTES}-byte cap",
            bytes.len()
        ));
    }
    let mut p = JsonParser::new(bytes);
    let value = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != bytes.len() {
        return Err(format!("JSON: trailing data at {}", p.pos));
    }
    Ok(value)
}

fn obj_get<'a>(obj: &'a [(String, Json)], key: &str) -> Result<&'a Json, String> {
    obj.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .ok_or_else(|| format!("index: missing key {key:?}"))
}

fn obj_str<'a>(obj: &'a [(String, Json)], key: &str) -> Result<&'a str, String> {
    match obj_get(obj, key)? {
        Json::Str(s) => Ok(s),
        _ => Err(format!("index: key {key:?} is not a string")),
    }
}

fn obj_int(obj: &[(String, Json)], key: &str) -> Result<u64, String> {
    match obj_get(obj, key)? {
        Json::Int(n) => Ok(*n),
        _ => Err(format!("index: key {key:?} is not an integer")),
    }
}

fn obj_exact_keys(obj: &[(String, Json)], expected: &[&str], what: &str) -> Result<(), String> {
    if obj.len() != expected.len() {
        return Err(format!(
            "index: {what} has {} keys, expected {} ({})",
            obj.len(),
            expected.len(),
            expected.join(", ")
        ));
    }
    for key in expected {
        if !obj.iter().any(|(k, _)| k == key) {
            return Err(format!("index: {what} is missing key {key:?}"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Index schema
// ---------------------------------------------------------------------------

/// One package entry in `index.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPackage {
    pub name: String,
    pub version: Version,
    pub arch: Arch,
    /// Relative path inside the arch dir, always
    /// `pool/<name>_<version>_<arch>.drac`.
    pub file: String,
    pub sha256: String,
    pub size: u64,
}

/// A parsed `index.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoIndex {
    pub repo: String,
    pub channel: String,
    pub arch: Arch,
    pub generated: String,
    pub packages: Vec<IndexPackage>,
}

impl RepoIndex {
    /// Canonical sort order: (name, version).
    pub fn sort_key(p: &IndexPackage) -> (String, Version) {
        (p.name.clone(), p.version)
    }
}

fn valid_generated(date: &str) -> bool {
    // Strict YYYY-MM-DD with a real calendar date.
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return false;
    }
    let y: u32 = date[0..4].parse().unwrap_or(0);
    let m: u32 = date[5..7].parse().unwrap_or(0);
    let d: u32 = date[8..10].parse().unwrap_or(0);
    if !(1..=12).contains(&m) || d == 0 {
        return false;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let dim = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    d <= dim
}

fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Parse + validate an `index.json` document (schema only — the
/// signature is checked separately by `verify_index`).
pub fn parse_index(text: &str) -> Result<RepoIndex, String> {
    let json = parse_json(text)?;
    let top = match &json {
        Json::Obj(pairs) => pairs,
        _ => return Err("index: top level is not an object".to_string()),
    };
    obj_exact_keys(
        top,
        &["repo", "channel", "arch", "generated", "packages"],
        "index",
    )?;
    let repo = obj_str(top, "repo")?.to_string();
    if repo != "dracos" {
        return Err(format!("index: repo is {repo:?}, expected \"dracos\""));
    }
    let channel = obj_str(top, "channel")?.to_string();
    if channel.is_empty()
        || !channel
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!("index: bad channel {channel:?}"));
    }
    let arch = Arch::parse(obj_str(top, "arch")?)?;
    if arch == Arch::All {
        return Err("index: arch \"all\" is not a per-arch index".to_string());
    }
    let generated = obj_str(top, "generated")?.to_string();
    if !valid_generated(&generated) {
        return Err(format!("index: bad generated date {generated:?}"));
    }
    let pkgs = match obj_get(top, "packages")? {
        Json::Arr(items) => items,
        _ => return Err("index: \"packages\" is not an array".to_string()),
    };
    let mut packages = Vec::with_capacity(pkgs.len());
    for item in pkgs {
        let entry = match item {
            Json::Obj(pairs) => pairs,
            _ => return Err("index: package entry is not an object".to_string()),
        };
        obj_exact_keys(
            entry,
            &["name", "version", "arch", "file", "sha256", "size"],
            "package entry",
        )?;
        let name = obj_str(entry, "name")?.to_string();
        if !valid_name(&name) {
            return Err(format!("index: bad package name {name:?}"));
        }
        let version = Version::parse(obj_str(entry, "version")?)?;
        let parch = Arch::parse(obj_str(entry, "arch")?)?;
        if parch != arch && parch != Arch::All {
            return Err(format!(
                "index: package {name} arch {} does not match index arch {}",
                parch.as_str(),
                arch.as_str()
            ));
        }
        let file = obj_str(entry, "file")?.to_string();
        let want_file = format!("pool/{name}_{version}_{}.drac", parch.as_str());
        if file != want_file {
            return Err(format!(
                "index: package {name} file is {file:?}, expected {want_file:?}"
            ));
        }
        let sha256 = obj_str(entry, "sha256")?.to_string();
        if !valid_sha256_hex(&sha256) {
            return Err(format!("index: package {name} has a bad sha256"));
        }
        let size = obj_int(entry, "size")?;
        if size == 0 {
            return Err(format!("index: package {name} has size 0"));
        }
        packages.push(IndexPackage {
            name,
            version,
            arch: parch,
            file,
            sha256,
            size,
        });
    }
    // Canonical order: strictly increasing (name, version), no dupes.
    for w in packages.windows(2) {
        if RepoIndex::sort_key(&w[0]) >= RepoIndex::sort_key(&w[1]) {
            return Err(format!(
                "index: packages are not in canonical (name, version) order at {}",
                w[1].name
            ));
        }
    }
    Ok(RepoIndex {
        repo,
        channel,
        arch,
        generated,
        packages,
    })
}

/// Escape a string for JSON output (index strings are validated
/// identifiers, so this only ever fires on `"` / `\` / controls).
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Render an index in the exact Phase 0 byte format (2-space
/// indent, fixed key order, trailing newline) so regenerating an
/// unchanged pool reproduces the file byte for byte.
pub fn render_index(index: &RepoIndex) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"repo\": \"{}\",\n", json_escape(&index.repo)));
    out.push_str(&format!(
        "  \"channel\": \"{}\",\n",
        json_escape(&index.channel)
    ));
    out.push_str(&format!("  \"arch\": \"{}\",\n", index.arch.as_str()));
    out.push_str(&format!(
        "  \"generated\": \"{}\",\n",
        json_escape(&index.generated)
    ));
    if index.packages.is_empty() {
        out.push_str("  \"packages\": []\n");
    } else {
        out.push_str("  \"packages\": [\n");
        for (i, p) in index.packages.iter().enumerate() {
            out.push_str("    {\n");
            out.push_str(&format!("      \"name\": \"{}\",\n", json_escape(&p.name)));
            out.push_str(&format!("      \"version\": \"{p}\",\n", p = p.version));
            out.push_str(&format!("      \"arch\": \"{}\",\n", p.arch.as_str()));
            out.push_str(&format!("      \"file\": \"{}\",\n", json_escape(&p.file)));
            out.push_str(&format!("      \"sha256\": \"{}\",\n", p.sha256));
            out.push_str(&format!("      \"size\": {}\n", p.size));
            if i + 1 == index.packages.len() {
                out.push_str("    }\n");
            } else {
                out.push_str("    },\n");
            }
        }
        out.push_str("  ]\n");
    }
    out.push_str("}\n");
    out
}

// ---------------------------------------------------------------------------
// Manifest identity (for indexing without full verification)
// ---------------------------------------------------------------------------

/// Extract (name, version, arch) from a manifest text without
/// requiring the payload fields. Used by `build_index`: the Phase 0
/// dummy has no payload digest fields yet (M3 re-packs it), but its
/// identity is still well-formed and must match its filename.
/// Values are validated with the same rules as the strict parser;
/// anything escaped or malformed is an error.
pub fn manifest_identity(text: &str) -> Result<(String, Version, Arch), String> {
    let mut name: Option<String> = None;
    let mut version: Option<Version> = None;
    let mut arch: Option<Arch> = None;
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let eq = line
            .find('=')
            .ok_or_else(|| format!("manifest line {}: no '='", lineno + 1))?;
        let key = line[..eq].trim();
        if !matches!(key, "name" | "version" | "arch") {
            continue;
        }
        let value = line[eq + 1..].trim();
        if !(value.starts_with('"') && value.ends_with('"') && value.len() >= 2) {
            return Err(format!(
                "manifest line {}: {key} is not a quoted string",
                lineno + 1
            ));
        }
        let inner = &value[1..value.len() - 1];
        if inner.contains('\\') {
            return Err(format!("manifest line {}: {key} has an escape", lineno + 1));
        }
        match key {
            "name" => {
                if name.is_some() {
                    return Err(format!("manifest line {}: duplicate name", lineno + 1));
                }
                if !valid_name(inner) {
                    return Err(format!("manifest: bad package name {inner:?}"));
                }
                name = Some(inner.to_string());
            }
            "version" => {
                if version.is_some() {
                    return Err(format!("manifest line {}: duplicate version", lineno + 1));
                }
                version = Some(Version::parse(inner)?);
            }
            "arch" => {
                if arch.is_some() {
                    return Err(format!("manifest line {}: duplicate arch", lineno + 1));
                }
                arch = Some(Arch::parse(inner)?);
            }
            _ => unreachable!(),
        }
    }
    let name = name.ok_or("manifest: missing name")?;
    let version = version.ok_or("manifest: missing version")?;
    let arch = arch.ok_or("manifest: missing arch")?;
    Ok((name, version, arch))
}

/// Parse a pool filename `<name>_<version>_<arch>.drac`.
/// The split is unambiguous: package names and versions never
/// contain `_` (see `manifest::valid_name` / `Version::parse`),
/// so the first field is the name, the second the version, and
/// everything after the second `_` is the arch (`x86_64` itself
/// contains an underscore — splitting from the right would break
/// on it).
pub fn parse_pool_filename(file_name: &str) -> Result<(String, Version, Arch), String> {
    let stem = file_name
        .strip_suffix(".drac")
        .ok_or_else(|| format!("pool file {file_name:?} does not end in .drac"))?;
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() < 3 {
        return Err(format!(
            "pool file {file_name:?} is not <name>_<version>_<arch>.drac"
        ));
    }
    let name = parts[0];
    if !valid_name(name) {
        return Err(format!("pool file {file_name:?}: bad package name"));
    }
    let version = Version::parse(parts[1])?;
    let arch = Arch::parse(&parts[2..].join("_"))?;
    Ok((name.to_string(), version, arch))
}

// ---------------------------------------------------------------------------
// Index generation
// ---------------------------------------------------------------------------

/// Scan a pool directory and build the index entries for it.
/// Structural validation per package: framing readable, tar parses,
/// first entry is `manifest.toml`, and the manifest identity matches
/// the filename. Full package verification (payload digest +
/// signature) is NOT done here — the Phase 0 dummy cannot pass it
/// yet (M3 re-packs it), and the index's own signature + the
/// per-package sha256 are what clients check at fetch time; a
/// package that fails `dracpkg verify` is never installed.
pub fn scan_pool(pool_dir: &Path, index_arch: Arch) -> Result<Vec<IndexPackage>, String> {
    let mut names: Vec<String> = Vec::new();
    let rd = fs::read_dir(pool_dir).map_err(|e| format!("cannot read pool {pool_dir:?}: {e}"))?;
    for item in rd {
        let item = item.map_err(|e| format!("cannot list pool {pool_dir:?}: {e}"))?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.ends_with(".drac") {
            names.push(name);
        }
    }
    names.sort();
    let mut packages = Vec::new();
    for file_name in names {
        let path = pool_dir.join(&file_name);
        let (name, version, parch) = parse_pool_filename(&file_name)?;
        if parch != index_arch && parch != Arch::All {
            return Err(format!(
                "pool file {file_name:?}: arch {} does not belong in the {} index",
                parch.as_str(),
                index_arch.as_str()
            ));
        }
        let bytes = fs::read(&path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
        let sha256 = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        // Structural validation: framing + tar + manifest identity.
        let tar_bytes = package::decompress_drac(&bytes)
            .map_err(|e| format!("pool file {file_name:?}: {e}"))?;
        let entries = crate::tar::read_tar(&tar_bytes)
            .map_err(|e| format!("pool file {file_name:?}: tar error: {e}"))?;
        if entries.is_empty()
            || entries[0].path != "manifest.toml"
            || entries[0].kind != crate::tar::EntryKind::File
        {
            return Err(format!(
                "pool file {file_name:?}: first tar entry is not manifest.toml"
            ));
        }
        let text = std::str::from_utf8(&entries[0].data)
            .map_err(|_| format!("pool file {file_name:?}: manifest.toml is not valid UTF-8"))?;
        let (mname, mversion, march) =
            manifest_identity(text).map_err(|e| format!("pool file {file_name:?}: {e}"))?;
        if mname != name || mversion != version || march != parch {
            return Err(format!(
                "pool file {file_name:?}: manifest identity {mname} {mversion} {} does not match filename",
                march.as_str()
            ));
        }
        packages.push(IndexPackage {
            name,
            version,
            arch: parch,
            file: format!("pool/{file_name}"),
            sha256,
            size,
        });
    }
    packages.sort_by(|a, b| RepoIndex::sort_key(a).cmp(&RepoIndex::sort_key(b)));
    for w in packages.windows(2) {
        if RepoIndex::sort_key(&w[0]) == RepoIndex::sort_key(&w[1]) {
            return Err(format!(
                "pool has two packages named {} {}",
                w[0].name, w[0].version
            ));
        }
    }
    Ok(packages)
}

/// Build the index for one arch directory (which must contain a
/// `pool/` subdirectory), sign it, and return (index bytes, sig).
/// The arch is taken from the directory name. `generated` must be a
/// valid YYYY-MM-DD date.
pub fn build_index(
    arch_dir: &Path,
    channel: &str,
    generated: &str,
    seed: &[u8; 32],
) -> Result<(Vec<u8>, [u8; 64]), String> {
    let arch_name = arch_dir
        .file_name()
        .ok_or("arch dir has no name")?
        .to_string_lossy()
        .into_owned();
    let arch = Arch::parse(&arch_name).map_err(|e| format!("arch dir {arch_dir:?}: {e}"))?;
    if arch == Arch::All {
        return Err("arch dir \"all\" is not a per-arch index".to_string());
    }
    if channel.is_empty()
        || !channel
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!("bad channel {channel:?}"));
    }
    if !valid_generated(generated) {
        return Err(format!("bad generated date {generated:?}"));
    }
    let pool_dir = arch_dir.join("pool");
    let packages = scan_pool(&pool_dir, arch)?;
    let index = RepoIndex {
        repo: "dracos".to_string(),
        channel: channel.to_string(),
        arch,
        generated: generated.to_string(),
        packages,
    };
    let bytes = render_index(&index).into_bytes();
    let sig = ed25519::sign(seed, &bytes);
    Ok((bytes, sig))
}

/// Sign the arch directory's `groups.toml` (if one exists) with the
/// repo key: parse + validate it, check every member exists in the
/// index, and return the signature over the exact authored bytes —
/// the maintainer's file is signed as written (comments kept), it
/// is never rewritten. Returns `None` when the arch dir has no
/// `groups.toml`. The caller writes the returned signature to
/// `groups.toml.sig` next to the file.
pub fn sign_groups_file(
    arch_dir: &Path,
    index: &RepoIndex,
    seed: &[u8; 32],
) -> Result<Option<[u8; 64]>, String> {
    let path = arch_dir.join("groups.toml");
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(&path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    let text =
        std::str::from_utf8(&bytes).map_err(|_| "groups.toml is not valid UTF-8".to_string())?;
    let groups = crate::groups::parse_groups(text).map_err(|e| format!("groups.toml: {e}"))?;
    for g in &groups {
        for member in &g.packages {
            if !index.packages.iter().any(|p| &p.name == member) {
                return Err(format!(
                    "group {:?} lists {member:?}, which is not in the index",
                    g.name
                ));
            }
        }
    }
    Ok(Some(crate::groups::sign_groups(&bytes, seed)))
}

/// Today's UTC date as YYYY-MM-DD (Howard Hinnant's civil-from-days
/// algorithm; days since the Unix epoch).
pub fn today_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    civil_from_days((secs / 86_400) as i64)
}

pub fn civil_from_days(z: i64) -> String {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

// ---------------------------------------------------------------------------
// Index verification
// ---------------------------------------------------------------------------

/// Verify an index end to end: the signature over the exact bytes,
/// the schema, entry sanity, and — unless `allow_missing_pool` —
/// that every listed pool file exists next to the index and matches
/// its recorded sha256 + size. Returns the parsed index.
pub fn verify_index(
    index_path: &Path,
    pubkey: &[u8; 32],
    allow_missing_pool: bool,
) -> Result<RepoIndex, String> {
    let index_bytes =
        fs::read(index_path).map_err(|e| format!("cannot read {index_path:?}: {e}"))?;
    if index_bytes.len() as u64 > MAX_INDEX_BYTES {
        return Err(format!(
            "index is {} bytes, over the {MAX_INDEX_BYTES}-byte cap",
            index_bytes.len()
        ));
    }
    let sig_path = index_sig_path(index_path);
    let sig_bytes = fs::read(&sig_path).map_err(|e| format!("cannot read {sig_path:?}: {e}"))?;
    if sig_bytes.len() != 64 {
        return Err(format!(
            "index signature is {} bytes, expected 64",
            sig_bytes.len()
        ));
    }
    let mut sig = [0u8; 64];
    sig.copy_from_slice(&sig_bytes);
    if !ed25519::verify(pubkey, &index_bytes, &sig) {
        return Err("index signature verification failed".to_string());
    }
    let text = std::str::from_utf8(&index_bytes)
        .map_err(|_| "index.json is not valid UTF-8".to_string())?;
    let index = parse_index(text)?;
    if !allow_missing_pool {
        let base = index_path
            .parent()
            .ok_or("index path has no parent directory")?;
        for p in &index.packages {
            let file_path = base.join(&p.file);
            let data = fs::read(&file_path)
                .map_err(|e| format!("index lists {}, cannot read it: {e}", p.file))?;
            if data.len() as u64 != p.size {
                return Err(format!(
                    "index lists {} size {}, file is {} bytes",
                    p.file,
                    p.size,
                    data.len()
                ));
            }
            let actual = sha256_hex(&data);
            if actual != p.sha256 {
                return Err(format!(
                    "index lists {} sha256 {}, file hashes to {actual}",
                    p.file, p.sha256
                ));
            }
        }
    }
    Ok(index)
}

/// The public key fingerprint (first 8 hex chars of the raw key) —
/// for display only; a public key is not secret, and no private key
/// material is ever printed by this crate.
pub fn pubkey_fingerprint(pubkey: &[u8; 32]) -> String {
    to_hex(&pubkey[..4])
}

pub fn index_sig_path(index_path: &Path) -> PathBuf {
    index_path.with_extension("json.sig")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::BuildInput;

    const GOOD_INDEX: &str = "{\n  \"repo\": \"dracos\",\n  \"channel\": \"stable\",\n  \"arch\": \"x86_64\",\n  \"generated\": \"2026-11-24\",\n  \"packages\": [\n    {\n      \"name\": \"hello-drac\",\n      \"version\": \"0.1.0\",\n      \"arch\": \"x86_64\",\n      \"file\": \"pool/hello-drac_0.1.0_x86_64.drac\",\n      \"sha256\": \"7ff855fb0b5c087018fed3acd2c7eed5345b47f4cbce42973c8db9d9f900e33d\",\n      \"size\": 352\n    }\n  ]\n}\n";

    fn test_seed() -> [u8; 32] {
        let mut s = [0u8; 32];
        s[31] = 1;
        s
    }

    fn test_pubkey() -> [u8; 32] {
        ed25519::public_key(&test_seed())
    }

    #[test]
    fn render_matches_phase0_bytes() {
        // The renderer must reproduce the Phase 0 file byte for byte
        // when the content is the same.
        let index = parse_index(GOOD_INDEX).unwrap();
        assert_eq!(render_index(&index), GOOD_INDEX);
        let empty = RepoIndex {
            repo: "dracos".to_string(),
            channel: "stable".to_string(),
            arch: Arch::Aarch64,
            generated: "2026-11-24".to_string(),
            packages: vec![],
        };
        assert_eq!(
            render_index(&empty),
            "{\n  \"repo\": \"dracos\",\n  \"channel\": \"stable\",\n  \"arch\": \"aarch64\",\n  \"generated\": \"2026-11-24\",\n  \"packages\": []\n}\n"
        );
    }

    #[test]
    fn json_parser_rejects_garbage() {
        for bad in [
            "",
            "{",
            "{\"a\":}",
            "{\"a\":1} extra",
            "{\"a\":1,\"a\":2}",
            "{\"a\": 1.5}",
            "{\"a\": -1}",
            "{\"a\": \"\\x\"}",
            "{\"a\": \"\\ud800\"}",
            "{\"a\": \"\\udc00\"}",
            "{\"a\": \"unterminated}",
            "[1,2,",
            "{\"a\": tru}",
            &"[".repeat(40),
            "{\"a\": 18446744073709551616}",
        ] {
            assert!(parse_json(bad).is_err(), "accepted: {bad:?}");
        }
        // Valid inputs the parser must accept.
        assert_eq!(
            parse_json("{\"a\": [1, true, null, \"x\\n\\u0041\"]}").unwrap(),
            Json::Obj(vec![(
                "a".to_string(),
                Json::Arr(vec![
                    Json::Int(1),
                    Json::Bool(true),
                    Json::Null,
                    Json::Str("x\nA".to_string())
                ])
            )])
        );
        assert_eq!(
            parse_json("\"\\ud83d\\ude00\"").unwrap(),
            Json::Str("\u{1F600}".to_string())
        );
    }

    #[test]
    fn parse_index_rejects_bad_entries() {
        // Unknown top-level key.
        assert!(parse_index(
            GOOD_INDEX
                .replace(
                    "\"repo\": \"dracos\"",
                    "\"repo\": \"dracos\",\n  \"extra\": 1"
                )
                .as_str()
        )
        .is_err());
        // Package file does not match name/version/arch.
        assert!(parse_index(
            GOOD_INDEX
                .replace(
                    "pool/hello-drac_0.1.0_x86_64.drac",
                    "pool/other_0.1.0_x86_64.drac"
                )
                .as_str()
        )
        .is_err());
        // Unsorted packages.
        let two = GOOD_INDEX.replace(
            "  ]",
            "    {\n      \"name\": \"aaa\",\n      \"version\": \"0.1.0\",\n      \"arch\": \"x86_64\",\n      \"file\": \"pool/aaa_0.1.0_x86_64.drac\",\n      \"sha256\": \"0000000000000000000000000000000000000000000000000000000000000000\",\n      \"size\": 1\n    }\n  ]",
        );
        assert!(parse_index(&two).is_err());
        // Bad sha + zero size.
        assert!(parse_index(
            GOOD_INDEX
                .replace(
                    "7ff855fb0b5c087018fed3acd2c7eed5345b47f4cbce42973c8db9d9f900e33d",
                    "XYZ"
                )
                .as_str()
        )
        .is_err());
        assert!(parse_index(GOOD_INDEX.replace("\"size\": 352", "\"size\": 0").as_str()).is_err());
        // Bad generated date.
        assert!(parse_index(GOOD_INDEX.replace("2026-11-24", "2026-13-40").as_str()).is_err());
        assert!(valid_generated("2024-02-29"));
        assert!(!valid_generated("2023-02-29"));
    }

    #[test]
    fn civil_from_days_known_dates() {
        assert_eq!(civil_from_days(0), "1970-01-01");
        assert_eq!(civil_from_days(20783), "2026-11-26");
        assert_eq!(civil_from_days(19358), "2023-01-01");
        assert_eq!(civil_from_days(-1), "1969-12-31");
    }

    #[test]
    fn pool_filenames() {
        // x86_64 contains an underscore: a right-split would read
        // the arch as "64". Names/versions never contain '_'.
        let (n, v, a) = parse_pool_filename("hello-drac_0.1.0_x86_64.drac").unwrap();
        assert_eq!(
            (n.as_str(), v.to_string(), a.as_str()),
            ("hello-drac", "0.1.0".to_string(), "x86_64")
        );
        let (_, _, a) = parse_pool_filename("foo_1.2.3_all.drac").unwrap();
        assert_eq!(a, Arch::All);
        assert!(parse_pool_filename("foo_1.2.3.drac").is_err());
        assert!(parse_pool_filename("foo_1.2.3_x86_64.tar").is_err());
        assert!(parse_pool_filename("Bad_Name_1.0.0_x86_64.drac").is_err());
    }

    fn fixture_pkg_dir(tag: &str, name: &str, version: &str) -> PathBuf {
        // Per-test dir: the lib tests run in parallel and must not
        // share (or delete) each other's fixture trees.
        let dir = std::env::temp_dir().join(format!("dracpkg-m2-{tag}-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/share")).unwrap();
        fs::write(
            dir.join("manifest.toml"),
            format!(
                "name = \"{name}\"\nversion = \"{version}\"\narch = \"x86_64\"\ndescription = \"M2 fixture\"\nlicense = \"GPL-3.0-or-later\"\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("usr/share/data.txt"),
            format!("{name} {version}\n"),
        )
        .unwrap();
        dir
    }

    fn build_fixture(tag: &str, name: &str, version: &str, out_dir: &Path) -> PathBuf {
        let dir = fixture_pkg_dir(tag, name, version);
        let bytes = package::build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        let out = out_dir.join(format!("{name}_{version}_x86_64.drac"));
        fs::write(&out, &bytes).unwrap();
        let _ = fs::remove_dir_all(&dir);
        out
    }

    #[test]
    fn build_and_verify_index_roundtrip() {
        if std::process::Command::new("zstd")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let root = std::env::temp_dir().join("dracpkg-m2-repo");
        let _ = fs::remove_dir_all(&root);
        let pool = root.join("x86_64").join("pool");
        fs::create_dir_all(&pool).unwrap();
        build_fixture("roundtrip", "beta", "0.2.0", &pool);
        build_fixture("roundtrip", "alpha", "0.1.0", &pool);
        build_fixture("roundtrip", "alpha", "0.2.0", &pool);
        let (bytes, sig) =
            build_index(&root.join("x86_64"), "stable", "2026-11-26", &test_seed()).unwrap();
        // Deterministic: same pool, same bytes + sig.
        let (bytes2, sig2) =
            build_index(&root.join("x86_64"), "stable", "2026-11-26", &test_seed()).unwrap();
        assert_eq!(bytes, bytes2);
        assert_eq!(sig, sig2);
        let index_path = root.join("x86_64").join("index.json");
        fs::write(&index_path, &bytes).unwrap();
        fs::write(index_path.with_extension("json.sig"), sig).unwrap();
        let index = verify_index(&index_path, &test_pubkey(), false).unwrap();
        assert_eq!(index.packages.len(), 3);
        // Canonical order: alpha 0.1.0, alpha 0.2.0, beta 0.2.0.
        assert_eq!(index.packages[0].name, "alpha");
        assert_eq!(index.packages[0].version.to_string(), "0.1.0");
        assert_eq!(index.packages[1].version.to_string(), "0.2.0");
        assert_eq!(index.packages[2].name, "beta");
        // Wrong key fails.
        let wrong = ed25519::public_key(&[9u8; 32]);
        assert!(verify_index(&index_path, &wrong, false).is_err());
        // Tampered index bytes fail the signature before parsing.
        let mut bad = bytes.clone();
        bad[20] ^= 1;
        fs::write(&index_path, &bad).unwrap();
        assert!(verify_index(&index_path, &test_pubkey(), false).is_err());
        fs::write(&index_path, &bytes).unwrap();
        // Tampered pool file fails the hash check.
        let pool_file = pool.join("beta_0.2.0_x86_64.drac");
        let mut pbytes = fs::read(&pool_file).unwrap();
        pbytes[10] ^= 1;
        fs::write(&pool_file, &pbytes).unwrap();
        assert!(verify_index(&index_path, &test_pubkey(), false).is_err());
        // ...but passes with the pool check skipped.
        assert!(verify_index(&index_path, &test_pubkey(), true).is_ok());
        // Missing pool file fails closed.
        let _ = fs::remove_file(&pool_file);
        assert!(verify_index(&index_path, &test_pubkey(), false).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_pool_rejects_mismatched_identity() {
        if std::process::Command::new("zstd")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let root = std::env::temp_dir().join("dracpkg-m2-badpool");
        let _ = fs::remove_dir_all(&root);
        let pool = root.join("x86_64").join("pool");
        fs::create_dir_all(&pool).unwrap();
        // Build "alpha" but save it under beta's filename.
        let dir = fixture_pkg_dir("badpool", "alpha", "0.1.0");
        let bytes = package::build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        fs::write(pool.join("beta_0.1.0_x86_64.drac"), &bytes).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(build_index(&root.join("x86_64"), "stable", "2026-11-26", &test_seed()).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
