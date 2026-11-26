//! Building and verifying `.drac` packages.
//!
//! Layout of a built package (see `docs/PHASE6-DESIGN.md`):
//! `.drac` = zstd(tar) where the tar starts with `manifest.toml`,
//! then `manifest.toml.sig` (raw 64-byte Ed25519 signature over the
//! manifest bytes), then the payload entries in sorted order.
//!
//! Compression goes through the `zstd` CLI (design decision 2):
//! fixed argv, no shell, stdin/stdout pipes, exit code checked.
//! Legacy gzip framing is accepted on read only (Phase 0 dummy).

use crate::crypto::sha256;
use crate::ed25519;
use crate::keyfile;
use crate::manifest::{self, Manifest};
use crate::tar::{self, Entry, EntryKind};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Compression levels: dev builds are fast, release builds are small.
pub const ZSTD_LEVEL_DEV: u32 = 3;
pub const ZSTD_LEVEL_RELEASE: u32 = 19;

/// What `zstd` was asked to do, for error messages.
#[derive(Clone, Copy)]
enum ZstdOp {
    Compress,
    Decompress,
}

fn run_filter(op: ZstdOp, tool: &str, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {tool}: {e}"))?;
    // Write stdin on its own thread: writing ALL of `input` before
    // reading stdout deadlocks once the child's output exceeds the
    // 64 KiB pipe buffer — the child blocks writing stdout, stops
    // consuming stdin, and write_all never returns (found
    // 2026-11-26: `dracpkg build` of the 4,000-file hello-drac
    // 0.3.0 hung forever, dracpkg in pipe_write, zstd in
    // futex_wait_queue; the 1,200-file build only worked because
    // its 45 KiB compressed output fit the buffer). The writer
    // drops stdin when done, so the child sees EOF.
    let mut stdin = child.stdin.take().ok_or("no stdin on filter")?;
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        let r = stdin.write_all(&input);
        drop(stdin);
        r
    });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("waiting for {tool}: {e}"))?;
    // The child has exited, so the writer must be done too (its
    // pipe is closed); join it and report a write failure if the
    // child itself succeeded — a failed write with a successful
    // child would mean truncated output. A failed child takes
    // precedence: a writer EPIPE is expected when the child dies
    // early, and the child's stderr explains why.
    match writer.join() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            if out.status.success() {
                return Err(format!("writing to {tool}: {e}"));
            }
        }
        Err(_) => {
            if out.status.success() {
                return Err(format!("{tool} stdin writer thread panicked"));
            }
        }
    }
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{tool} failed ({}): {}", out.status, stderr.trim()));
    }
    let _ = op;
    Ok(out.stdout)
}

fn zstd_compress(data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    let level_arg = format!("-{level}");
    run_filter(ZstdOp::Compress, "zstd", &["-q", "-c", &level_arg], data)
}

fn zstd_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    run_filter(ZstdOp::Decompress, "zstd", &["-d", "-q", "-c"], data)
}

fn gzip_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    run_filter(ZstdOp::Decompress, "gzip", &["-d", "-c"], data)
}

/// Detect the outer framing of a `.drac` file by magic bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    Zstd,
    GzipLegacy,
}

pub fn detect_framing(data: &[u8]) -> Result<Framing, String> {
    if data.len() >= 4 && data[..4] == [0x28, 0xB5, 0x2F, 0xFD] {
        Ok(Framing::Zstd)
    } else if data.len() >= 2 && data[..2] == [0x1F, 0x8B] {
        Ok(Framing::GzipLegacy)
    } else {
        Err("not a .drac file: unknown magic bytes (want zstd or gzip)".to_string())
    }
}

/// Decompress a `.drac` file to its tar stream. The tar is capped at
/// 2 GiB by the tar reader; the decompressed size is checked here
/// too so a decompression bomb is caught before allocation grows.
pub fn decompress_drac(data: &[u8]) -> Result<Vec<u8>, String> {
    let framing = detect_framing(data)?;
    let tar = match framing {
        Framing::Zstd => zstd_decompress(data)?,
        Framing::GzipLegacy => gzip_decompress(data)?,
    };
    if tar.len() as u64 > tar::MAX_TAR_BYTES {
        return Err("decompressed tar exceeds 2 GiB".to_string());
    }
    Ok(tar)
}

/// Canonical digest of the payload entries (everything after
/// `manifest.toml` / `manifest.toml.sig`, in tar order): for each
/// entry, path + NUL + octal mode + NUL + kind byte + NUL + size
/// (8 big-endian bytes) + NUL + content bytes + NUL. Returns
/// (sha256 hex, total payload file bytes).
///
/// The manifest cannot hash the tar stream that contains it (the
/// hash would have to describe itself), so the manifest binds the
/// payload this way and the signature binds the manifest.
pub fn payload_digest(entries: &[Entry]) -> (String, u64) {
    use crate::crypto::{to_hex, Sha256};
    let mut h = Sha256::new();
    let mut total: u64 = 0;
    for e in entries {
        h.update(e.path.as_bytes());
        h.update(&[0]);
        h.update(format!("{:o}", e.mode).as_bytes());
        h.update(&[0]);
        let kind = match e.kind {
            EntryKind::File => b'f',
            EntryKind::Dir => b'd',
            EntryKind::Symlink => b'l',
        };
        h.update(&[kind]);
        h.update(&[0]);
        h.update(&e.size.to_be_bytes());
        h.update(&[0]);
        h.update(&e.data);
        h.update(&[0]);
        if e.kind == EntryKind::File {
            total += e.data.len() as u64;
        }
    }
    (to_hex(&h.finalize()), total)
}
#[derive(Clone, Debug)]
pub struct VerifiedPackage {
    pub manifest: Manifest,
    pub entries: Vec<Entry>,
    pub framing: Framing,
    /// The raw manifest bytes, exactly as signed.
    pub manifest_bytes: Vec<u8>,
    /// The raw signature bytes.
    pub signature: [u8; 64],
}

/// Verify a `.drac` file end to end: framing, tar rules, manifest
/// schema + filename match, payload sha256/size, Ed25519 signature.
/// Returns the verified package, or the first failure encountered.
pub fn verify_package(path: &Path, pubkey: &[u8; 32]) -> Result<VerifiedPackage, String> {
    let file_name = path
        .file_name()
        .ok_or("package path has no file name")?
        .to_string_lossy()
        .into_owned();
    let compressed = fs::read(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    let framing = detect_framing(&compressed)?;
    let tar_bytes = decompress_drac(&compressed)?;
    verify_tar(&tar_bytes, &file_name, pubkey, framing)
}

/// Verify an in-memory tar stream (same checks as `verify_package`).
pub fn verify_tar(
    tar_bytes: &[u8],
    file_name: &str,
    pubkey: &[u8; 32],
    framing: Framing,
) -> Result<VerifiedPackage, String> {
    let entries = tar::read_tar(tar_bytes)?;
    if entries.len() < 2 {
        return Err("package must contain manifest.toml + manifest.toml.sig".to_string());
    }
    if entries[0].path != "manifest.toml" || entries[0].kind != EntryKind::File {
        return Err("first tar entry must be manifest.toml".to_string());
    }
    if entries[1].path != "manifest.toml.sig" || entries[1].kind != EntryKind::File {
        return Err("second tar entry must be manifest.toml.sig".to_string());
    }
    if entries[1].data.len() != 64 {
        return Err(format!(
            "manifest.toml.sig is {} bytes, expected 64",
            entries[1].data.len()
        ));
    }
    let manifest_text = std::str::from_utf8(&entries[0].data)
        .map_err(|_| "manifest.toml is not valid UTF-8".to_string())?;
    let manifest = manifest::parse_manifest(manifest_text, Some(file_name))?;
    let (payload_sha, payload_size) = payload_digest(&entries[2..]);
    if manifest.payload_sha256 != payload_sha {
        return Err(format!(
            "payload_sha256 mismatch: manifest says {}, payload is {payload_sha}",
            manifest.payload_sha256
        ));
    }
    if manifest.payload_size != payload_size {
        return Err(format!(
            "payload_size mismatch: manifest says {}, payload is {payload_size} bytes",
            manifest.payload_size
        ));
    }
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&entries[1].data);
    if !ed25519::verify(pubkey, &entries[0].data, &signature) {
        return Err("manifest signature verification failed".to_string());
    }
    // Payload entries must not shadow the manifest entries.
    for e in &entries[2..] {
        if e.path == "manifest.toml" || e.path == "manifest.toml.sig" {
            return Err(format!("payload redefines {}", e.path));
        }
    }
    Ok(VerifiedPackage {
        manifest,
        manifest_bytes: entries[0].data.clone(),
        signature,
        entries,
        framing,
    })
}

/// Inputs for building a package from a directory.
pub struct BuildInput {
    /// Directory holding `manifest.toml` (without payload fields —
    /// they are computed here) plus the payload tree.
    pub src_dir: PathBuf,
    /// 32-byte Ed25519 seed used to sign the manifest.
    pub seed: [u8; 32],
    pub zstd_level: u32,
}

/// Build a `.drac` file. The source manifest must NOT contain
/// `payload_sha256` / `payload_size` (they are computed here); every
/// other field is validated by the manifest parser. Payload files
/// are every regular file / symlink under the source dir except
/// `manifest.toml` itself; directories are added implicitly.
/// Entries are sorted for deterministic output.
pub fn build_package(input: &BuildInput) -> Result<Vec<u8>, String> {
    let manifest_path = input.src_dir.join("manifest.toml");
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read {manifest_path:?}: {e}"))?;
    if manifest_text.contains("payload_sha256") || manifest_text.contains("payload_size") {
        return Err(
            "source manifest must not contain payload_sha256/payload_size (computed at build)"
                .to_string(),
        );
    }
    // Parse once with dummy payload fields to validate the rest.
    let probe = format!(
        "{manifest_text}payload_sha256 = \"{}\"\npayload_size = 0\n",
        "0".repeat(64)
    );
    let partial = manifest::parse_manifest(&probe, None)?;

    // Collect the payload tree (sorted, deterministic).
    let mut payload: Vec<Entry> = Vec::new();
    collect_dir(&input.src_dir, Path::new(""), &mut payload)?;
    payload.sort_by(|a, b| a.path.cmp(&b.path));

    // The payload digest is computable before the manifest is
    // written (it covers the payload only — see `payload_digest`).
    let (sha, size) = payload_digest(&payload);
    let mut manifest = partial.clone();
    manifest.payload_sha256 = sha;
    manifest.payload_size = size;
    let manifest_bytes = manifest::render_manifest(&manifest).into_bytes();
    let signature = ed25519::sign(&input.seed, &manifest_bytes);
    let final_tar = assemble_tar(&manifest, &payload, &signature)?;
    // The signature does not change the payload digest: the manifest
    // entry is identical, so the digest still matches.
    let (sha2, size2) = payload_digest(&payload);
    if sha2 != manifest.payload_sha256 || size2 != manifest.payload_size {
        return Err("internal error: payload digest mismatch".to_string());
    }
    zstd_compress(&final_tar, input.zstd_level)
}

/// Assemble the tar for a manifest + payload. The signature is
/// written into `manifest.toml.sig` (the manifest bytes themselves
/// are rendered here, so the caller must have filled in the payload
/// fields already).
fn assemble_tar(
    manifest: &Manifest,
    payload: &[Entry],
    signature: &[u8; 64],
) -> Result<Vec<u8>, String> {
    let mut entries: Vec<Entry> = Vec::with_capacity(payload.len() + 2);
    let manifest_bytes = manifest::render_manifest(manifest).into_bytes();
    entries.push(Entry {
        path: "manifest.toml".to_string(),
        kind: EntryKind::File,
        mode: 0o644,
        size: manifest_bytes.len() as u64,
        data: manifest_bytes,
    });
    entries.push(Entry {
        path: "manifest.toml.sig".to_string(),
        kind: EntryKind::File,
        mode: 0o644,
        size: 64,
        data: signature.to_vec(),
    });
    entries.extend(payload.iter().cloned());
    tar::write_tar(&entries)
}

fn collect_dir(dir: &Path, rel: &Path, out: &mut Vec<Entry>) -> Result<(), String> {
    let mut names: Vec<String> = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("cannot read {dir:?}: {e}"))?;
    for item in rd {
        let item = item.map_err(|e| format!("cannot list {dir:?}: {e}"))?;
        let name = item.file_name().to_string_lossy().into_owned();
        if rel.as_os_str().is_empty() && name == "manifest.toml" {
            continue; // the manifest is entry 1, not payload
        }
        names.push(name);
    }
    names.sort();
    for name in names {
        let path = dir.join(&name);
        let rel_path = rel.join(&name);
        let rel_str = rel_path.to_string_lossy().into_owned();
        let md = fs::symlink_metadata(&path).map_err(|e| format!("cannot stat {path:?}: {e}"))?;
        if md.file_type().is_symlink() {
            let target =
                fs::read_link(&path).map_err(|e| format!("cannot read link {path:?}: {e}"))?;
            let target_str = target.to_string_lossy().into_owned();
            tar::symlink_target_ok(&rel_str, &target_str)?;
            out.push(Entry {
                path: rel_str,
                kind: EntryKind::Symlink,
                mode: 0o777,
                size: 0,
                data: target_str.into_bytes(),
            });
        } else if md.is_dir() {
            collect_dir(&path, &rel_path, out)?;
        } else if md.is_file() {
            let data = fs::read(&path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
            if data.len() as u64 > tar::MAX_ENTRY_BYTES {
                return Err(format!("file {rel_str:?} exceeds 512 MiB"));
            }
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                md.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let mode = 0o644;
            if mode & 0o6000 != 0 {
                return Err(format!("file {rel_str:?} has setuid/setgid bits"));
            }
            out.push(Entry {
                path: rel_str,
                kind: EntryKind::File,
                mode,
                size: data.len() as u64,
                data,
            });
        } else {
            return Err(format!("unsupported file type at {path:?}"));
        }
    }
    Ok(())
}

/// Load a private key for signing. Accepts an OpenSSH private key
/// file (unencrypted), a PKCS#8 private key file (the format the
/// Phase 0 repo key is in), or a 32-byte raw seed file.
pub fn load_signing_seed(path: &Path) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    if text.contains("OPENSSH PRIVATE KEY") {
        return keyfile::parse_openssh_private_key(&text);
    }
    if text.contains("PRIVATE KEY") {
        return keyfile::parse_pkcs8_private_key(&text);
    }
    let bytes = fs::read(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    if bytes.len() == 32 {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&bytes);
        return Ok(seed);
    }
    Err("signing key must be an OpenSSH/PKCS#8 private key or a 32-byte seed file".to_string())
}

/// Load a public key for verification (PEM SPKI).
pub fn load_pubkey(path: &Path) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    keyfile::parse_spki_pem(&text)
}

/// Check that a signing-key file is private to its owner: no group
/// or other access bits. Refuses loudly — a repo signing key that
/// other users on the build host can read is a compromised key.
/// (Unix only; on other platforms this is a no-op.)
pub fn check_key_permissions(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let md = fs::metadata(path).map_err(|e| format!("cannot stat {path:?}: {e}"))?;
        let mode = md.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "signing key {path:?} has mode {mode:03o}: remove group/other access (chmod 600)"
            ));
        }
    }
    Ok(())
}

/// Load a signing key with the permission check enforced. This is
/// the entry point for every CLI command that takes a signing key
/// (`build`, `sign`, `repo-index`); the unchecked `load_signing_seed`
/// stays available for library/test use only.
pub fn load_signing_seed_checked(path: &Path) -> Result<[u8; 32], String> {
    check_key_permissions(path)?;
    load_signing_seed(path)
}

/// Re-sign a `.drac` package: replace (or insert, if the package
/// has none yet — the Phase 0 dummy is unsigned) the
/// `manifest.toml.sig` entry with a fresh Ed25519 signature over
/// the manifest bytes, and re-compress with zstd. The manifest
/// bytes themselves are untouched, so the payload digest still
/// matches; the package is NOT re-validated here — signing a
/// package does not make it valid, and `verify` still has to pass
/// before it is published. Output is always zstd framing, never
/// gzip (read-only legacy path).
pub fn resign_package(path: &Path, seed: &[u8; 32], zstd_level: u32) -> Result<Vec<u8>, String> {
    let compressed = fs::read(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    let tar_bytes = decompress_drac(&compressed)?;
    let mut entries = tar::read_tar(&tar_bytes)?;
    if entries.is_empty()
        || entries[0].path != "manifest.toml"
        || entries[0].kind != EntryKind::File
    {
        return Err("first tar entry must be manifest.toml".to_string());
    }
    let signature = ed25519::sign(seed, &entries[0].data);
    let sig_entry = Entry {
        path: "manifest.toml.sig".to_string(),
        kind: EntryKind::File,
        mode: 0o644,
        size: 64,
        data: signature.to_vec(),
    };
    if entries.len() > 1
        && entries[1].path == "manifest.toml.sig"
        && entries[1].kind == EntryKind::File
    {
        entries[1] = sig_entry;
    } else {
        entries.insert(1, sig_entry);
    }
    let tar_out = tar::write_tar(&entries)?;
    zstd_compress(&tar_out, zstd_level)
}

/// Verify the sha256 of raw bytes (helper for tests/CLI).
pub fn sha256_of(data: &[u8]) -> [u8; 32] {
    sha256(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn zstd_present() -> bool {
        Command::new("zstd").arg("--version").output().is_ok()
    }

    fn fixture_dir(tag: &str) -> PathBuf {
        // Per-test dir: the lib tests run in parallel and must not
        // share (or delete) each other's fixture trees.
        let dir = std::env::temp_dir().join(format!("dracpkg-m1-fixture-{tag}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/share/dracos-hello")).unwrap();
        fs::write(
            dir.join("manifest.toml"),
            "name = \"hello-drac\"\nversion = \"0.2.0\"\narch = \"x86_64\"\ndescription = \"M1 fixture package\"\nlicense = \"GPL-3.0-or-later\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("usr/share/dracos-hello/hello.txt"),
            "hello dracos\n",
        )
        .unwrap();
        let mut bin = fs::File::create(dir.join("usr/share/dracos-hello/run.sh")).unwrap();
        bin.write_all(b"#!/bin/sh\necho hi\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                dir.join("usr/share/dracos-hello/run.sh"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        dir
    }

    fn test_seed() -> [u8; 32] {
        let mut s = [0u8; 32];
        s[31] = 1;
        s
    }

    fn test_pubkey() -> [u8; 32] {
        ed25519::public_key(&test_seed())
    }

    #[test]
    fn build_verify_roundtrip() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let dir = fixture_dir("roundtrip");
        let bytes = build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        // Deterministic: same tree, same bytes.
        let bytes2 = build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        assert_eq!(bytes, bytes2);
        let out_dir = std::env::temp_dir().join("dracpkg-m1-roundtrip");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("hello-drac_0.2.0_x86_64.drac");
        fs::write(&out, &bytes).unwrap();
        let pkg = verify_package(&out, &test_pubkey()).unwrap();
        assert_eq!(pkg.manifest.name, "hello-drac");
        assert_eq!(pkg.manifest.version.to_string(), "0.2.0");
        assert_eq!(pkg.entries.len(), 4); // manifest + sig + 2 files
        assert_eq!(pkg.framing, Framing::Zstd);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn tampered_package_fails() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let dir = fixture_dir("tampered");
        let bytes = build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 3,
        })
        .unwrap();
        let out_dir = std::env::temp_dir().join("dracpkg-m1-tampered");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("hello-drac_0.2.0_x86_64.drac");
        fs::write(&out, &bytes).unwrap();
        // Wrong key.
        let wrong = ed25519::public_key(&[9u8; 32]);
        assert!(verify_package(&out, &wrong).is_err());
        // Flip a byte in the compressed stream (breaks zstd or tar).
        let mut bad = bytes.clone();
        let mid = bad.len() / 2;
        bad[mid] ^= 0x01;
        let bad_path = out_dir.join("hello-drac_0.2.0_x86_64-bad.drac");
        fs::write(&bad_path, &bad).unwrap();
        assert!(verify_package(&bad_path, &test_pubkey()).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn phase0_dummy_still_reads() {
        // M3 re-packed the Phase 0 dummy as tar.zst (level 19, real
        // repo key); the current dummy is zstd. The original gzip
        // dummy is kept as `build/phase6/*.gzip-orig` and the legacy
        // gzip read path is still exercised against it below.
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let dummy = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../repo/stable/x86_64/pool/hello-drac_0.1.0_x86_64.drac");
        if !dummy.exists() {
            eprintln!("SKIP: dummy package not present in this checkout");
            return;
        }
        let data = fs::read(&dummy).unwrap();
        assert_eq!(detect_framing(&data).unwrap(), Framing::Zstd);
        let tar_bytes = decompress_drac(&data).unwrap();
        let entries = tar::read_tar(&tar_bytes).unwrap();
        assert_eq!(entries[0].path, "manifest.toml");
        let text = std::str::from_utf8(&entries[0].data).unwrap();
        assert!(text.contains("hello-drac"));
        // Legacy gzip framing still reads (original Phase 0 dummy).
        let orig = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../build/phase6/hello-drac_0.1.0_x86_64.drac.gzip-orig");
        if !orig.exists() {
            eprintln!("SKIP: gzip-orig dummy backup not present in this checkout");
            return;
        }
        let data = fs::read(&orig).unwrap();
        assert_eq!(detect_framing(&data).unwrap(), Framing::GzipLegacy);
        let tar_bytes = decompress_drac(&data).unwrap();
        let entries = tar::read_tar(&tar_bytes).unwrap();
        assert_eq!(entries[0].path, "manifest.toml");
    }

    #[test]
    fn resign_roundtrip_and_new_key() {
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let dir = fixture_dir("resign");
        let bytes = build_package(&BuildInput {
            src_dir: dir.clone(),
            seed: test_seed(),
            zstd_level: 19,
        })
        .unwrap();
        let out_dir = std::env::temp_dir().join("dracpkg-m1-resign");
        fs::create_dir_all(&out_dir).unwrap();
        let out = out_dir.join("hello-drac_0.2.0_x86_64.drac");
        fs::write(&out, &bytes).unwrap();
        // Same key + same level: re-signing is byte-identical
        // (deterministic tar + deterministic zstd).
        let resigned = resign_package(&out, &test_seed(), 19).unwrap();
        assert_eq!(resigned, bytes);
        assert!(verify_package(&out, &test_pubkey()).is_ok());
        // A different key: old pubkey fails, new pubkey passes.
        let mut other = [0u8; 32];
        other[31] = 7;
        let resigned2 = resign_package(&out, &other, 19).unwrap();
        assert_ne!(resigned2, bytes);
        fs::write(&out, &resigned2).unwrap();
        assert!(verify_package(&out, &test_pubkey()).is_err());
        assert!(verify_package(&out, &ed25519::public_key(&other)).is_ok());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn key_permission_check() {
        let key_path = std::env::temp_dir().join("dracpkg-m2-key.pem");
        fs::write(
            &key_path,
            b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(check_key_permissions(&key_path).is_err());
            assert!(load_signing_seed_checked(&key_path).is_err());
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(check_key_permissions(&key_path).is_ok());
        }
        let _ = fs::remove_file(&key_path);
    }

    #[test]
    fn zstd_roundtrip_large_output() {
        // Regression test for the run_filter pipe deadlock (found
        // 2026-11-26): `dracpkg build` of a package whose COMPRESSED
        // output exceeds the 64 KiB pipe buffer hung forever — the
        // pre-fix code wrote all of stdin before reading stdout,
        // so zstd blocked writing stdout and stopped consuming
        // stdin. 512 KiB of deterministic xorshift bytes is
        // incompressible enough that the level-3 output stays well
        // above 64 KiB, exercising both directions (compress: big
        // input + big output; decompress: big output).
        if !zstd_present() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let mut data = Vec::with_capacity(512 * 1024);
        let mut x: u64 = 0x9E3779B97F4A7C15;
        for _ in 0..512 * 1024 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            data.push((x >> 32) as u8);
        }
        let compressed = zstd_compress(&data, 3).unwrap();
        assert!(
            compressed.len() > 64 * 1024,
            "fixture must exceed the 64 KiB pipe buffer, got {} bytes",
            compressed.len()
        );
        let back = zstd_decompress(&compressed).unwrap();
        assert_eq!(back, data);
    }
}
