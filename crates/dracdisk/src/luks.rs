//! LUKS2 encryption (Phase 4, M4): `luksFormat`, `luksOpen`,
//! `luksClose` wrappers around upstream `cryptsetup`, plus a pure-Rust
//! `luksDump` that parses the LUKS2 on-disk header itself.
//!
//! Layout (LUKS2 On-Disk Format Specification v1.1.1, §2.1–2.2 — the
//! authoritative source, verified against the spec text 2026-11-25):
//!
//! ```text
//! offset  size  field
//! 0       6     magic "LUKS\xba\xbe" (primary header; "SKUL\xba\xbe" is
//!                 the secondary header, which this parser does not read)
//! 6       2     version, big-endian (= 2)
//! 8       8     hdr_size, big-endian (binary header + JSON area; one of
//!                 16384, 32768, 65536, … 4194304)
//! 16      8     seqid, big-endian
//! 24      48    label (C string)
//! 72      32    csum_alg (C string, "sha256" by default)
//! 104     64    salt
//! 168     40    uuid (C string)
//! 208     48    subsystem (C string)
//! 256     8     hdr_offset, big-endian (must equal the physical offset)
//! 264     184   padding, zeroed
//! 448     64    csum: hash of the 4096-byte binary header (csum field
//!                 zeroed) followed by the JSON area, with `csum_alg`
//! 512     3584  padding, zeroed (binary header is exactly 4096 bytes)
//! 4096    …     JSON area (hdr_size − 4096 bytes, NUL-terminated string)
//! ```
//!
//! Design decisions (same rules as `ops.rs`):
//!
//! * dracdisk never implements LUKS crypto itself — format/open/close
//!   delegate to upstream `cryptsetup` 2.8.9 (built in M4b). Only the
//!   *dump* path parses the header in Rust, because the header is
//!   metadata, not crypto.
//! * The passphrase never appears in an argv (it would be visible in
//!   `/proc/<pid>/cmdline`): `luksFormat`/`luksOpen` take it from a
//!   `--key-file`, or from cryptsetup's own stdin prompt when no key
//!   file is given. A key file that is readable by group/other is
//!   refused — a secret that any local user can read is not a secret.
//! * `luksFormat` needs dracdisk `--force` (the confirmation) and
//!   passes `--batch-mode` to cryptsetup; the guard from `ops.rs`
//!   (unmounted, under `/dev`, not read-only) applies to format/open.
//! * `luksOpen` refuses a name that already has a `/dev/mapper/<name>`
//!   node; `luksClose` refuses a mapped device that is still mounted.
//! * Argon2id is the LUKS2 default KDF. Its default memory cost is
//!   1 GiB, which does not fit the 512 MB QEMU guest (or the 956 MB
//!   VPS host) — `luksFormat` exposes `--pbkdf-memory`,
//!   `--pbkdf-parallel` and `--iter-time` so a test volume can use a
//!   small memory cost; production volumes should use the defaults.

use crate::json::{self, Json};
use crate::ops::OpsConfig;
use crate::sha256;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Primary LUKS2 magic (`"LUKS\xba\xbe"`).
const MAGIC_1ST: &[u8; 6] = b"LUKS\xba\xbe";
/// Secondary LUKS2 magic (`"SKUL\xba\xbe"`).
const MAGIC_2ND: &[u8; 6] = b"SKUL\xba\xbe";
/// The binary header is exactly one 4096-byte sector.
const BIN_HDR_LEN: usize = 4096;
/// Offset of the `csum` field inside the binary header.
const CSUM_OFFSET: usize = 448;
/// Length of the `csum` field.
const CSUM_LEN: usize = 64;
/// Largest header cryptsetup accepts (4 MiB, spec Table 1).
const MAX_HDR_SIZE: u64 = 4 * 1024 * 1024;

/// A parsed LUKS2 primary header.
#[derive(Debug)]
pub struct Luks2Header {
    pub version: u16,
    pub hdr_size: u64,
    pub seqid: u64,
    pub label: String,
    pub csum_alg: String,
    pub salt: [u8; 64],
    pub uuid: String,
    pub subsystem: String,
    pub hdr_offset: u64,
    /// The stored checksum bytes (first `hash_len` bytes are meaningful).
    pub csum: [u8; CSUM_LEN],
    /// `Some(true)` — checksum verified; `Some(false)` is an error at
    /// parse time, never stored; `None` — `csum_alg` is not one this
    /// parser can verify (only `sha256` is supported), so the header
    /// is reported with a warning instead of a verification.
    pub csum_verified: Option<bool>,
    /// The parsed JSON metadata object (`keyslots`, `segments`,
    /// `digests`, `config`, …).
    pub json: Json,
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// Read a NUL-terminated C string from a fixed-width field.
fn cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Parse a LUKS2 primary header from the first `hdr_size` bytes of a
/// device or image. `data` must hold at least the binary header; the
/// caller reads `hdr_size` bytes (see `read_header_bytes`).
pub fn parse_luks2_header(data: &[u8]) -> Result<Luks2Header, String> {
    if data.len() < BIN_HDR_LEN {
        return Err(format!(
            "file too small for a LUKS2 header: {} bytes (need {})",
            data.len(),
            BIN_HDR_LEN
        ));
    }
    if &data[..6] == MAGIC_2ND {
        return Err(
            "secondary LUKS2 header magic (SKUL) — this is the backup header, not the primary one"
                .to_string(),
        );
    }
    if &data[..6] != MAGIC_1ST {
        return Err("not a LUKS2 device (bad magic)".to_string());
    }
    let version = be16(&data[6..8]);
    if version != 2 {
        return Err(format!("unsupported LUKS version {version} (expected 2)"));
    }
    let hdr_size = be64(&data[8..16]);
    if hdr_size < BIN_HDR_LEN as u64 || hdr_size > MAX_HDR_SIZE || hdr_size % 4096 != 0 {
        return Err(format!("implausible LUKS2 header size {hdr_size}"));
    }
    if (data.len() as u64) < hdr_size {
        return Err(format!(
            "truncated LUKS2 header: header size is {hdr_size} bytes but only {} bytes were read",
            data.len()
        ));
    }
    let seqid = be64(&data[16..24]);
    let label = cstr(&data[24..72]);
    let csum_alg = cstr(&data[72..104]);
    let mut salt = [0u8; 64];
    salt.copy_from_slice(&data[104..168]);
    let uuid = cstr(&data[168..208]);
    let subsystem = cstr(&data[208..256]);
    let hdr_offset = be64(&data[256..264]);
    if hdr_offset != 0 {
        return Err(format!(
            "LUKS2 header offset {hdr_offset} does not match the physical offset 0 — misplaced header"
        ));
    }
    let mut csum = [0u8; CSUM_LEN];
    csum.copy_from_slice(&data[CSUM_OFFSET..CSUM_OFFSET + CSUM_LEN]);

    // JSON area: bytes 4096..hdr_size, a NUL-terminated string.
    let json_bytes = &data[BIN_HDR_LEN..hdr_size as usize];
    let json_end = json_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(json_bytes.len());
    let json_text = std::str::from_utf8(&json_bytes[..json_end])
        .map_err(|e| format!("LUKS2 JSON area is not valid UTF-8: {e}"))?;
    let json =
        json::parse(json_text).map_err(|e| format!("LUKS2 JSON area does not parse: {e}"))?;
    if !matches!(json, Json::Obj(_)) {
        return Err("LUKS2 JSON area is not an object".to_string());
    }

    // Checksum: hash of the binary header (csum field zeroed) + the
    // JSON area, with `csum_alg`. Only sha256 is implemented here.
    let csum_verified = match csum_alg.as_str() {
        "sha256" => verify_checksum(&data[..hdr_size as usize], &csum)?,
        _ => None,
    };
    Ok(Luks2Header {
        version,
        hdr_size,
        seqid,
        label,
        csum_alg,
        salt,
        uuid,
        subsystem,
        hdr_offset,
        csum,
        csum_verified,
        json,
    })
}

/// Verify the header checksum for the `sha256` algorithm: SHA-256 over
/// the binary header with the `csum` field zeroed, followed by the JSON
/// area bytes. Returns `Some(true)` on match, `Some(false)` never (a
/// mismatch is an error — a corrupted header must not be trusted).
fn verify_checksum(data: &[u8], stored: &[u8; CSUM_LEN]) -> Result<Option<bool>, String> {
    // Hash in one stream: binary header (csum zeroed) + JSON area.
    let mut input = data.to_vec();
    input[CSUM_OFFSET..CSUM_OFFSET + CSUM_LEN].fill(0);
    let digest = sha256::sha256(&input);
    if digest[..] == stored[..32] {
        Ok(Some(true))
    } else {
        Err(format!(
            "LUKS2 header checksum mismatch (stored {}, computed {})",
            sha256::hex(&stored[..32]),
            sha256::hex(&digest)
        ))
    }
}

/// Read the header bytes of `path`: first the 4096-byte binary header,
/// then the rest up to `hdr_size` (bounded by `MAX_HDR_SIZE`).
fn read_header_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    use std::io::Read;
    let mut head = vec![0u8; BIN_HDR_LEN];
    file.read_exact(&mut head)
        .map_err(|e| format!("read LUKS2 header of {}: {e}", path.display()))?;
    if &head[..6] != MAGIC_1ST {
        // Let the parser produce the precise error (bad magic, or the
        // secondary-header message).
        return Ok(head);
    }
    let hdr_size = be64(&head[8..16]);
    if hdr_size < BIN_HDR_LEN as u64 || hdr_size > MAX_HDR_SIZE || hdr_size % 4096 != 0 {
        return Ok(head);
    }
    let mut data = head;
    data.resize(hdr_size as usize, 0);
    file.read_exact(&mut data[BIN_HDR_LEN..])
        .map_err(|e| format!("read LUKS2 JSON area of {}: {e}", path.display()))?;
    Ok(data)
}

/// `dracdisk luksDump <dev>` — parse and print the LUKS2 header.
/// Read-only; accepts a block device or an image file.
pub fn cmd_luks_dump(path: &Path) -> Result<(), String> {
    let data = read_header_bytes(path)?;
    let h = parse_luks2_header(&data)?;
    println!("LUKS header information");
    println!("Version:        {}", h.version);
    println!("UUID:           {}", h.uuid);
    println!(
        "Label:          {}",
        if h.label.is_empty() {
            "(no label)".to_string()
        } else {
            h.label.clone()
        }
    );
    if !h.subsystem.is_empty() {
        println!("Subsystem:      {}", h.subsystem);
    }
    println!("Sequence ID:    {}", h.seqid);
    println!("Header size:    {} bytes", h.hdr_size);
    match h.csum_verified {
        Some(true) => println!("Checksum:       {} (verified)", h.csum_alg),
        Some(false) => unreachable!("mismatch is an error at parse time"),
        None => println!(
            "Checksum:       {} (not verified — algorithm not supported by dracdisk)",
            h.csum_alg
        ),
    }
    if let Some(segments) = h.json.get("segments").and_then(|v| v.as_object()) {
        for (id, seg) in segments {
            let enc = seg
                .get("encryption")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let off = seg.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            let size = seg.get("size").and_then(|v| v.as_u64());
            let sector = seg
                .get("sector_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(512);
            println!(
                "Segment {id}:      {}",
                seg.get("type").and_then(|v| v.as_str()).unwrap_or("?")
            );
            println!("  encryption    {enc}");
            println!("  offset        {off} bytes");
            if let Some(s) = size {
                println!("  size          {s} bytes");
            }
            println!("  sector size   {sector} bytes");
            if let Some(flags) = seg.get("flags").and_then(|v| v.as_array()) {
                let names: Vec<&str> = flags.iter().filter_map(|f| f.as_str()).collect();
                if !names.is_empty() {
                    println!("  flags         {}", names.join(", "));
                }
            }
        }
    }
    if let Some(keyslots) = h.json.get("keyslots").and_then(|v| v.as_object()) {
        println!("Keyslots:");
        for (id, ks) in keyslots {
            let ktype = ks.get("type").and_then(|v| v.as_str()).unwrap_or("?");
            let key_size = ks.get("key_size").and_then(|v| v.as_u64());
            println!("  {id}: {ktype}");
            if let Some(k) = key_size {
                println!("    key size    {} bits", k * 8);
            }
            if let Some(p) = ks.get("priority").and_then(|v| v.as_u64()) {
                println!("    priority    {p}");
            }
            if let Some(kdf) = ks.get("kdf") {
                let ktype = kdf.get("type").and_then(|v| v.as_str()).unwrap_or("?");
                println!("    kdf         {ktype}");
                if ktype == "argon2id" || ktype == "argon2i" {
                    if let Some(t) = kdf.get("time").and_then(|v| v.as_u64()) {
                        println!("      time      {t}");
                    }
                    if let Some(m) = kdf.get("memory").and_then(|v| v.as_u64()) {
                        println!("      memory    {m} KiB");
                    }
                    if let Some(c) = kdf.get("cpus").and_then(|v| v.as_u64()) {
                        println!("      cpus      {c}");
                    }
                }
            }
            if let Some(area) = ks.get("area") {
                if let Some(o) = area.get("offset").and_then(|v| v.as_u64()) {
                    println!("    area offset {o} bytes");
                }
                if let Some(s) = area.get("size").and_then(|v| v.as_u64()) {
                    println!("    area size   {s} bytes");
                }
            }
        }
        if keyslots.is_empty() {
            println!("  (none)");
        }
    }
    if let Some(digests) = h.json.get("digests").and_then(|v| v.as_object()) {
        println!("Digests:");
        for (id, d) in digests {
            let dtype = d.get("type").and_then(|v| v.as_str()).unwrap_or("?");
            println!("  {id}: {dtype}");
            for field in ["keyslots", "segments"] {
                if let Some(list) = d.get(field).and_then(|v| v.as_array()) {
                    let names: Vec<String> = list
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect();
                    if !names.is_empty() {
                        println!("    {field}     {}", names.join(", "));
                    }
                }
            }
        }
        if digests.is_empty() {
            println!("  (none)");
        }
    }
    if let Some(config) = h.json.get("config") {
        if let Some(flags) = config.get("flags").and_then(|v| v.as_array()) {
            let names: Vec<&str> = flags.iter().filter_map(|f| f.as_str()).collect();
            if !names.is_empty() {
                println!("Flags:          {}", names.join(", "));
            }
        }
        if let Some(reqs) = config.get("requirements").and_then(|v| v.as_array()) {
            let names: Vec<&str> = reqs.iter().filter_map(|f| f.as_str()).collect();
            if !names.is_empty() {
                println!("Requirements:   {}", names.join(", "));
            }
        }
    }
    Ok(())
}

/// Validate a `/dev/mapper/<name>` name: non-empty, no `/`, no NUL,
/// not `.`/`..`, not starting with `-` (option injection into the
/// cryptsetup argv).
fn check_mapper_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("mapper name must not be empty".to_string());
    }
    if name.contains('/') || name.contains('\0') || name == "." || name == ".." {
        return Err(format!("invalid mapper name {name:?}"));
    }
    if let Some(rest) = name.strip_prefix('-') {
        if !rest.is_empty() {
            return Err(format!("invalid mapper name {name:?}"));
        }
    }
    Ok(())
}

/// The mapped device path for `name` under the dev root.
fn mapper_path(name: &str, cfg: &OpsConfig) -> PathBuf {
    cfg.dev_root.join("mapper").join(name)
}

/// Check a `--key-file`: it must exist and must not be readable by
/// group or other (mode `& 0o077 == 0`). A passphrase file any local
/// user can read is not a secret.
fn check_key_file(path: &Path) -> Result<(), String> {
    let md = fs::metadata(path).map_err(|e| format!("key file {}: {e}", path.display()))?;
    if md.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "key file {} is readable by group/other (mode {:o}); make it 0600",
            path.display(),
            md.permissions().mode() & 0o777
        ));
    }
    Ok(())
}

/// Options for `luksFormat` beyond the device and the key file.
#[derive(Debug, Default)]
pub struct LuksFormatOpts {
    pub cipher: Option<String>,
    pub key_size: Option<u32>,
    pub hash: Option<String>,
    pub pbkdf: Option<String>,
    pub pbkdf_memory: Option<u64>,
    pub pbkdf_parallel: Option<u32>,
    pub iter_time: Option<u64>,
    pub label: Option<String>,
    pub key_file: Option<PathBuf>,
}

/// `dracdisk luksFormat <dev> --force [--key-file FILE] [options]`
pub fn cmd_luks_format(
    dev: &Path,
    force: bool,
    opts: &LuksFormatOpts,
    cfg: &OpsConfig,
) -> Result<(), String> {
    if !force {
        return Err(format!(
            "luksFormat on {} needs --force (this destroys any data on the device)",
            dev.display()
        ));
    }
    crate::ops::guard_device(dev, cfg)?;
    if let Some(kf) = &opts.key_file {
        check_key_file(kf)?;
    }
    let mut args: Vec<String> = vec![
        "luksFormat".to_string(),
        "--type".to_string(),
        "luks2".to_string(),
        "--cipher".to_string(),
        opts.cipher
            .clone()
            .unwrap_or_else(|| "aes-xts-plain64".to_string()),
        "--key-size".to_string(),
        opts.key_size.unwrap_or(512).to_string(),
        "--hash".to_string(),
        opts.hash.clone().unwrap_or_else(|| "sha256".to_string()),
        "--pbkdf".to_string(),
        opts.pbkdf.clone().unwrap_or_else(|| "argon2id".to_string()),
    ];
    if let Some(m) = opts.pbkdf_memory {
        args.push("--pbkdf-memory".to_string());
        args.push(m.to_string());
    }
    if let Some(p) = opts.pbkdf_parallel {
        args.push("--pbkdf-parallel".to_string());
        args.push(p.to_string());
    }
    if let Some(t) = opts.iter_time {
        args.push("--iter-time".to_string());
        args.push(t.to_string());
    }
    if let Some(l) = &opts.label {
        args.push("--label".to_string());
        args.push(l.clone());
    }
    // --batch-mode suppresses cryptsetup's own "Are you sure?"
    // prompt; dracdisk's --force is the confirmation.
    args.push("--batch-mode".to_string());
    if let Some(kf) = &opts.key_file {
        args.push("--key-file".to_string());
        args.push(kf.display().to_string());
    }
    args.push(dev.display().to_string());
    let _ = crate::ops::run_tool("cryptsetup", &args, &[0], cfg)?;
    // Self-check: the device must now be a LUKS device.
    let _ = crate::ops::run_tool(
        "cryptsetup",
        &["isLuks".to_string(), dev.display().to_string()],
        &[0],
        cfg,
    )?;
    println!("luksFormat LUKS2 on {}: done", dev.display());
    Ok(())
}

/// `dracdisk luksOpen <dev> <name> [--key-file FILE]`
pub fn cmd_luks_open(
    dev: &Path,
    name: &str,
    key_file: Option<&Path>,
    cfg: &OpsConfig,
) -> Result<(), String> {
    check_mapper_name(name)?;
    crate::ops::guard_device(dev, cfg)?;
    let mp = mapper_path(name, cfg);
    if mp.exists() {
        return Err(format!("/dev/mapper/{name} already exists"));
    }
    if let Some(kf) = key_file {
        check_key_file(kf)?;
    }
    let mut args: Vec<String> = vec![
        "open".to_string(),
        "--type".to_string(),
        "luks2".to_string(),
        dev.display().to_string(),
        name.to_string(),
    ];
    if let Some(kf) = key_file {
        args.push("--key-file".to_string());
        args.push(kf.display().to_string());
    }
    let _ = crate::ops::run_tool("cryptsetup", &args, &[0], cfg)?;
    println!("luksOpen {} as /dev/mapper/{name}: done", dev.display());
    Ok(())
}

/// `dracdisk luksClose <name>`
pub fn cmd_luks_close(name: &str, cfg: &OpsConfig) -> Result<(), String> {
    check_mapper_name(name)?;
    let mp = mapper_path(name, cfg);
    if !mp.exists() {
        return Err(format!("no mapped device /dev/mapper/{name}"));
    }
    let mounts = crate::mounts::read_mounts(&cfg.proc_root).unwrap_or_default();
    let mp_s = mp.display().to_string();
    if let Some(m) = mounts.iter().find(|m| m.device == mp_s) {
        return Err(format!(
            "/dev/mapper/{name} is mounted on {}; unmount it first",
            m.mountpoint
        ));
    }
    let _ = crate::ops::run_tool(
        "cryptsetup",
        &["close".to_string(), name.to_string()],
        &[0],
        cfg,
    )?;
    println!("luksClose /dev/mapper/{name}: done");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic LUKS2 header (binary + JSON) with a correct
    /// SHA-256 checksum, for parser tests. The layout is the spec's,
    /// not the parser's — fields are written by hand here.
    fn build_test_header(json: &str, uuid: &str) -> Vec<u8> {
        let hdr_size: u64 = 16384;
        let mut data = vec![0u8; hdr_size as usize];
        data[0..6].copy_from_slice(b"LUKS\xba\xbe");
        data[6..8].copy_from_slice(&2u16.to_be_bytes());
        data[8..16].copy_from_slice(&hdr_size.to_be_bytes());
        data[16..24].copy_from_slice(&1u64.to_be_bytes()); // seqid
        data[24..24 + 5].copy_from_slice(b"test1");
        data[72..72 + 6].copy_from_slice(b"sha256");
        data[104..168].copy_from_slice(&[0xABu8; 64]); // salt
        data[168..168 + uuid.len()].copy_from_slice(uuid.as_bytes());
        data[208..208 + 7].copy_from_slice(b"dracos\0");
        data[256..264].copy_from_slice(&0u64.to_be_bytes()); // hdr_offset
        data[4096..4096 + json.len()].copy_from_slice(json.as_bytes());
        // Checksum over binary header (csum zeroed) + JSON area.
        let digest = sha256::sha256(&data);
        data[448..480].copy_from_slice(&digest);
        data
    }

    const TEST_JSON: &str = r#"{"keyslots":{"0":{"type":"luks2","key_size":64,"priority":0,"kdf":{"type":"argon2id","time":4,"memory":32,"cpus":1,"salt":"AA=="},"af":{"type":"luks1","stripes":4000,"hash":"sha256"},"area":{"offset":"32768","size":"258048","encryption":"aes-xts-plain64","key_size":64}}},"segments":{"0":{"type":"crypt","offset":"16777216","size":"268435456","encryption":"aes-xts-plain64","sector_size":4096}},"digests":{"0":{"type":"pbkdf2","keyslots":["0"],"segments":["0"],"hash":"sha256","iterations":1000,"salt":"AA==","digest":"AA=="}},"config":{"flags":[],"requirements":[]}}"#;

    #[test]
    fn parse_valid_header() {
        let data = build_test_header(TEST_JSON, "12345678-1234-1234-1234-123456789abc");
        let h = parse_luks2_header(&data).unwrap();
        assert_eq!(h.version, 2);
        assert_eq!(h.hdr_size, 16384);
        assert_eq!(h.seqid, 1);
        assert_eq!(h.label, "test1");
        assert_eq!(h.csum_alg, "sha256");
        assert_eq!(h.uuid, "12345678-1234-1234-1234-123456789abc");
        assert_eq!(h.subsystem, "dracos");
        assert_eq!(h.csum_verified, Some(true));
        assert_eq!(
            h.json
                .get("segments")
                .and_then(|s| s.get("0"))
                .and_then(|s| s.get("encryption"))
                .and_then(|v| v.as_str()),
            Some("aes-xts-plain64")
        );
        assert_eq!(
            h.json
                .get("keyslots")
                .and_then(|s| s.get("0"))
                .and_then(|s| s.get("key_size"))
                .and_then(|v| v.as_u64()),
            Some(64)
        );
    }

    #[test]
    fn rejects_bad_magic() {
        let mut data = build_test_header(TEST_JSON, "12345678-1234-1234-1234-123456789abc");
        data[0] = b'X';
        let err = parse_luks2_header(&data).unwrap_err();
        assert!(err.contains("bad magic"), "{err}");
    }

    #[test]
    fn rejects_secondary_magic() {
        let mut data = build_test_header(TEST_JSON, "12345678-1234-1234-1234-123456789abc");
        data[0..6].copy_from_slice(b"SKUL\xba\xbe");
        let err = parse_luks2_header(&data).unwrap_err();
        assert!(err.contains("secondary"), "{err}");
    }

    #[test]
    fn rejects_bad_version() {
        let mut data = build_test_header(TEST_JSON, "12345678-1234-1234-1234-123456789abc");
        data[6..8].copy_from_slice(&1u16.to_be_bytes());
        let err = parse_luks2_header(&data).unwrap_err();
        assert!(err.contains("version 1"), "{err}");
    }

    #[test]
    fn rejects_truncated_header() {
        let data = build_test_header(TEST_JSON, "12345678-1234-1234-1234-123456789abc");
        let err = parse_luks2_header(&data[..8192]).unwrap_err();
        assert!(err.contains("truncated"), "{err}");
    }

    #[test]
    fn rejects_bad_json() {
        let data = build_test_header("{not json", "12345678-1234-1234-1234-123456789abc");
        let err = parse_luks2_header(&data).unwrap_err();
        assert!(err.contains("JSON"), "{err}");
    }

    #[test]
    fn rejects_checksum_mismatch() {
        // Flip a label byte AFTER the checksum was computed: the
        // header is structurally fine but the checksum no longer
        // matches — a corrupted header must not be trusted.
        let mut data = build_test_header(TEST_JSON, "12345678-1234-1234-1234-123456789abc");
        data[24] = b'X';
        let err = parse_luks2_header(&data).unwrap_err();
        assert!(err.contains("checksum mismatch"), "{err}");
    }

    #[test]
    fn rejects_nonzero_hdr_offset() {
        let mut data = build_test_header(TEST_JSON, "12345678-1234-1234-1234-123456789abc");
        // hdr_offset 4096: the checksum covers it, so recompute.
        data[256..264].copy_from_slice(&4096u64.to_be_bytes());
        data[448..512].fill(0);
        let digest = sha256::sha256(&data);
        data[448..480].copy_from_slice(&digest);
        let err = parse_luks2_header(&data).unwrap_err();
        assert!(err.contains("misplaced"), "{err}");
    }

    #[test]
    fn mapper_name_validation() {
        assert!(check_mapper_name("testvol").is_ok());
        assert!(check_mapper_name("").is_err());
        assert!(check_mapper_name("../evil").is_err());
        assert!(check_mapper_name("a/b").is_err());
        assert!(check_mapper_name("-x").is_err());
        assert!(check_mapper_name(".").is_err());
    }

    #[test]
    fn key_file_mode_check() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base =
            std::env::temp_dir().join(format!("dracdisk-luks-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let kf = base.join("key");
        fs::write(&kf, b"secret").unwrap();
        // Default mode (umask 022 -> 644): refused.
        assert!(check_key_file(&kf).is_err());
        fs::set_permissions(&kf, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(check_key_file(&kf).is_ok());
        let _ = fs::remove_dir_all(&base);
    }
}
