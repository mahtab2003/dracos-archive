//! dracpkg — dracOS package tool (Phase 6, M1–M3).
//!
//! Usage:
//!   dracpkg build <src-dir> [--key <openssh-key|seed>] [--level N] [-o <out.drac>]
//!   dracpkg info <file.drac>
//!   dracpkg verify <file.drac> --pubkey <pub.pem>
//!   dracpkg sign <file.drac> --key <private-key> [--level N] [-o <out.drac>]
//!   dracpkg repo-index <arch-dir> --key <private-key> [--channel C] [--generated YYYY-MM-DD]
//!   dracpkg verify-index <index.json> --pubkey <pub.pem> [--allow-missing-pool]
//!   dracpkg update [--repo URL] [--channel C] [--arch A] [--pubkey <pub.pem>] [--state-dir D]
//!   dracpkg search <term> [client options]
//!   dracpkg show <name> [client options]
//!   dracpkg download <name> [--version X.Y.Z] [--out <path>] [client options]
//!
//! `build` reads `<src-dir>/manifest.toml` (without payload fields —
//! they are computed) plus the payload tree, and writes a signed
//! `.drac`. Without `--key` it signs with the throwaway test seed
//! (all-zero except the last byte) and prints a warning — test
//! packages only, never for the repo. `verify` checks framing, tar
//! rules, manifest schema + filename, payload digest and the Ed25519
//! signature, and exits non-zero on any failure.
//!
//! `sign` re-signs a package's manifest with a real key (the key
//! file must be owner-private, mode 600 or stricter; key material
//! is never printed). `repo-index` regenerates an arch directory's
//! `index.json` + `index.json.sig` from its `pool/` and signs the
//! index. `verify-index` checks an index's signature, schema and
//! pool hashes. Signing runs on the build host only; the private
//! key is never copied to a guest image.
//!
//! The client commands (`update` / `search` / `show` /
//! `download`) share their options: `--repo` (default
//! `https://dracos-repo.vercel.app`, or `$DRACPKG_REPO`),
//! `--channel` (default `stable`, or `$DRACPKG_CHANNEL`),
//! `--arch` (default the build host's arch, or `$DRACPKG_ARCH`),
//! `--pubkey` (default `/usr/share/dracpkg/dracos-repo-signing.pub`,
//! or `$DRACPKG_PUBKEY`), `--state-dir` (default
//! `/var/lib/dracpkg`, or `$DRACPKG_STATE`). `update` fetches the
//! signed index and replaces the cache only after the signature
//! verifies; `search` / `show` / `download` re-verify the cached
//! index on every use. `download` additionally checks the package
//! sha256 + size against the index and verifies the package
//! signature before placing the file.

use dracpkg::client::{ClientConfig, RepoClient};
use dracpkg::package::{self, BuildInput};
use dracpkg::repo;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() -> ! {
    eprintln!("usage:");
    eprintln!("  dracpkg build <src-dir> [--key <openssh-key|seed>] [--level N] [-o <out.drac>]");
    eprintln!("  dracpkg info <file.drac>");
    eprintln!("  dracpkg verify <file.drac> --pubkey <pub.pem>");
    eprintln!("  dracpkg sign <file.drac> --key <private-key> [--level N] [-o <out.drac>]");
    eprintln!("  dracpkg repo-index <arch-dir> --key <private-key> [--channel C] [--generated YYYY-MM-DD]");
    eprintln!("  dracpkg verify-index <index.json> --pubkey <pub.pem> [--allow-missing-pool]");
    eprintln!("  dracpkg update [--repo URL] [--channel C] [--arch A] [--pubkey <pub.pem>] [--state-dir D]");
    eprintln!("  dracpkg search <term> [client options]");
    eprintln!("  dracpkg show <name> [client options]");
    eprintln!("  dracpkg download <name> [--version X.Y.Z] [--out <path>] [client options]");
    std::process::exit(2);
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() < 2 {
        usage();
    }
    match argv[1].as_str() {
        "build" => cmd_build(&argv[2..]),
        "info" => cmd_info(&argv[2..]),
        "verify" => cmd_verify(&argv[2..]),
        "sign" => cmd_sign(&argv[2..]),
        "repo-index" => cmd_repo_index(&argv[2..]),
        "verify-index" => cmd_verify_index(&argv[2..]),
        "update" => cmd_update(&argv[2..]),
        "search" => cmd_search(&argv[2..]),
        "show" => cmd_show(&argv[2..]),
        "download" => cmd_download(&argv[2..]),
        _ => usage(),
    }
}

/// Write a file atomically: temp file in the same directory, then
/// rename, so a crash mid-write never leaves a half-written
/// package or index behind.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".dracpkg-tmp-{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("cannot write {tmp:?}: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot write {path:?}: {e}")
    })?;
    Ok(())
}

/// Zero a seed in place. Best effort only (no `zeroize` crate in
/// the workspace); callers invoke it before returning from any
/// command that loaded a signing key.
fn zero_seed(seed: &mut [u8; 32]) {
    for b in seed.iter_mut() {
        *b = 0;
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn cmd_build(args: &[String]) -> ExitCode {
    let mut src: Option<PathBuf> = None;
    let mut key: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut level = package::ZSTD_LEVEL_DEV;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--key" => {
                i += 1;
                key = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            "--level" => {
                i += 1;
                level = args
                    .get(i)
                    .unwrap_or_else(|| usage())
                    .parse::<u32>()
                    .unwrap_or_else(|_| {
                        eprintln!("bad --level");
                        std::process::exit(2);
                    });
                if !(1..=22).contains(&level) {
                    eprintln!("--level must be 1..22");
                    return ExitCode::from(2);
                }
            }
            "-o" => {
                i += 1;
                out = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            other if !other.starts_with('-') && src.is_none() => {
                src = Some(PathBuf::from(other));
            }
            _ => usage(),
        }
        i += 1;
    }
    let src = src.unwrap_or_else(|| usage());
    let seed = match &key {
        Some(k) => match package::load_signing_seed(k) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("dracpkg build: {e}");
                return ExitCode::from(1);
            }
        },
        None => {
            eprintln!("warning: no --key given; signing with the throwaway test seed");
            let mut s = [0u8; 32];
            s[31] = 1;
            s
        }
    };
    let input = BuildInput {
        src_dir: src.clone(),
        seed,
        zstd_level: level,
    };
    match package::build_package(&input) {
        Ok(bytes) => {
            let out_path = out.unwrap_or_else(|| {
                let name = src
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "package".to_string());
                PathBuf::from(format!("{name}.drac"))
            });
            if let Err(e) = std::fs::write(&out_path, &bytes) {
                eprintln!("dracpkg build: cannot write {out_path:?}: {e}");
                return ExitCode::from(1);
            }
            println!("built {} ({} bytes)", out_path.display(), bytes.len());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dracpkg build: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_info(args: &[String]) -> ExitCode {
    if args.len() != 1 {
        usage();
    }
    let path = PathBuf::from(&args[0]);
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("dracpkg info: cannot read {path:?}: {e}");
            return ExitCode::from(1);
        }
    };
    let framing = match package::detect_framing(&data) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("dracpkg info: {e}");
            return ExitCode::from(1);
        }
    };
    let tar_bytes = match package::decompress_drac(&data) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("dracpkg info: {e}");
            return ExitCode::from(1);
        }
    };
    let entries = match dracpkg::tar::read_tar(&tar_bytes) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("dracpkg info: tar error: {e}");
            return ExitCode::from(1);
        }
    };
    println!("file: {}", path.display());
    println!(
        "framing: {}",
        match framing {
            package::Framing::Zstd => "zstd (current)",
            package::Framing::GzipLegacy => "gzip (Phase 0 legacy, read-only)",
        }
    );
    println!("tar bytes: {}", tar_bytes.len());
    if entries.is_empty() || entries[0].path != "manifest.toml" {
        eprintln!("dracpkg info: first entry is not manifest.toml");
        return ExitCode::from(1);
    }
    match std::str::from_utf8(&entries[0].data) {
        Ok(text) => print!("{text}"),
        Err(_) => {
            eprintln!("dracpkg info: manifest.toml is not valid UTF-8");
            return ExitCode::from(1);
        }
    }
    println!("entries: {}", entries.len());
    for e in &entries[2..] {
        let kind = match e.kind {
            dracpkg::tar::EntryKind::File => "file",
            dracpkg::tar::EntryKind::Dir => "dir",
            dracpkg::tar::EntryKind::Symlink => "link",
        };
        println!("  {kind} {:o} {} ({} bytes)", e.mode, e.path, e.data.len());
    }
    // Show the signing key fingerprint (first 8 hex of the pubkey
    // derived from the manifest signature is not possible — instead
    // show the signature's first bytes as an identifier).
    if entries.len() > 1 && entries[1].data.len() == 64 {
        println!(
            "signature: {}…",
            dracpkg::crypto::to_hex(&entries[1].data[..8])
        );
    }
    ExitCode::SUCCESS
}

fn cmd_verify(args: &[String]) -> ExitCode {
    let mut file: Option<PathBuf> = None;
    let mut pubkey_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pubkey" => {
                i += 1;
                pubkey_path = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            other if !other.starts_with('-') && file.is_none() => {
                file = Some(PathBuf::from(other));
            }
            _ => usage(),
        }
        i += 1;
    }
    let file = file.unwrap_or_else(|| usage());
    let pubkey_path = pubkey_path.unwrap_or_else(|| usage());
    let pubkey = match package::load_pubkey(&pubkey_path) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("dracpkg verify: {e}");
            return ExitCode::from(1);
        }
    };
    match package::verify_package(&file, &pubkey) {
        Ok(pkg) => {
            println!(
                "OK: {} {} {} ({} payload entries, {} payload bytes)",
                pkg.manifest.name,
                pkg.manifest.version,
                pkg.manifest.arch.as_str(),
                pkg.entries.len().saturating_sub(2),
                pkg.manifest.payload_size
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("FAIL: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_sign(args: &[String]) -> ExitCode {
    let mut file: Option<PathBuf> = None;
    let mut key: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut level = package::ZSTD_LEVEL_RELEASE;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--key" => {
                i += 1;
                key = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            "--level" => {
                i += 1;
                level = args
                    .get(i)
                    .unwrap_or_else(|| usage())
                    .parse::<u32>()
                    .unwrap_or_else(|_| {
                        eprintln!("bad --level");
                        std::process::exit(2);
                    });
                if !(1..=22).contains(&level) {
                    eprintln!("--level must be 1..22");
                    return ExitCode::from(2);
                }
            }
            "-o" => {
                i += 1;
                out = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            other if !other.starts_with('-') && file.is_none() => {
                file = Some(PathBuf::from(other));
            }
            _ => usage(),
        }
        i += 1;
    }
    let file = file.unwrap_or_else(|| usage());
    let key = key.unwrap_or_else(|| usage());
    let mut seed = match package::load_signing_seed_checked(&key) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracpkg sign: {e}");
            return ExitCode::from(1);
        }
    };
    let result = package::resign_package(&file, &seed, level);
    zero_seed(&mut seed);
    match result {
        Ok(bytes) => {
            let out_path = out.unwrap_or_else(|| file.clone());
            if let Err(e) = write_atomic(&out_path, &bytes) {
                eprintln!("dracpkg sign: {e}");
                return ExitCode::from(1);
            }
            println!("signed {} ({} bytes)", out_path.display(), bytes.len());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dracpkg sign: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_repo_index(args: &[String]) -> ExitCode {
    let mut dir: Option<PathBuf> = None;
    let mut key: Option<PathBuf> = None;
    let mut channel = "stable".to_string();
    let mut generated: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--key" => {
                i += 1;
                key = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            "--channel" => {
                i += 1;
                channel = args.get(i).unwrap_or_else(|| usage()).clone();
            }
            "--generated" => {
                i += 1;
                generated = Some(args.get(i).unwrap_or_else(|| usage()).clone());
            }
            other if !other.starts_with('-') && dir.is_none() => {
                dir = Some(PathBuf::from(other));
            }
            _ => usage(),
        }
        i += 1;
    }
    let dir = dir.unwrap_or_else(|| usage());
    let key = key.unwrap_or_else(|| usage());
    let generated = generated.unwrap_or_else(repo::today_utc);
    let mut seed = match package::load_signing_seed_checked(&key) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("dracpkg repo-index: {e}");
            return ExitCode::from(1);
        }
    };
    let result = repo::build_index(&dir, &channel, &generated, &seed);
    zero_seed(&mut seed);
    match result {
        Ok((index_bytes, sig)) => {
            let index_path = dir.join("index.json");
            let sig_path = repo::index_sig_path(&index_path);
            if let Err(e) =
                write_atomic(&index_path, &index_bytes).and_then(|()| write_atomic(&sig_path, &sig))
            {
                eprintln!("dracpkg repo-index: {e}");
                return ExitCode::from(1);
            }
            let count = repo::parse_index(std::str::from_utf8(&index_bytes).unwrap_or(""))
                .map(|idx| idx.packages.len())
                .unwrap_or(0);
            println!(
                "index {} ({}): {} packages, {} bytes, signed {}",
                dir.display(),
                channel,
                count,
                index_bytes.len(),
                index_path.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dracpkg repo-index: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_verify_index(args: &[String]) -> ExitCode {
    let mut file: Option<PathBuf> = None;
    let mut pubkey_path: Option<PathBuf> = None;
    let mut allow_missing_pool = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pubkey" => {
                i += 1;
                pubkey_path = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            "--allow-missing-pool" => {
                allow_missing_pool = true;
            }
            other if !other.starts_with('-') && file.is_none() => {
                file = Some(PathBuf::from(other));
            }
            _ => usage(),
        }
        i += 1;
    }
    let file = file.unwrap_or_else(|| usage());
    let pubkey_path = pubkey_path.unwrap_or_else(|| usage());
    let pubkey = match package::load_pubkey(&pubkey_path) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("dracpkg verify-index: {e}");
            return ExitCode::from(1);
        }
    };
    match repo::verify_index(&file, &pubkey, allow_missing_pool) {
        Ok(index) => {
            println!(
                "OK: index {} / {} (generated {}), {} packages, signature valid (key {}…), pool {}",
                index.channel,
                index.arch.as_str(),
                index.generated,
                index.packages.len(),
                repo::pubkey_fingerprint(&pubkey),
                if allow_missing_pool {
                    "not checked"
                } else {
                    "hashes match"
                }
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("FAIL: {e}");
            ExitCode::from(1)
        }
    }
}

// ---------------------------------------------------------------------------
// Repo client commands (M3)
// ---------------------------------------------------------------------------

/// Shared client options (`--repo` / `--channel` / `--arch` /
/// `--pubkey` / `--state-dir`), parsed out of an argument list.
/// Returns (config, remaining positional args).
fn parse_client_opts(args: &[String]) -> (ClientConfig, Vec<String>) {
    let mut repo: Option<String> = None;
    let mut channel: Option<String> = None;
    let mut arch: Option<String> = None;
    let mut pubkey: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repo" => {
                i += 1;
                repo = Some(args.get(i).unwrap_or_else(|| usage()).clone());
            }
            "--channel" => {
                i += 1;
                channel = Some(args.get(i).unwrap_or_else(|| usage()).clone());
            }
            "--arch" => {
                i += 1;
                arch = Some(args.get(i).unwrap_or_else(|| usage()).clone());
            }
            "--pubkey" => {
                i += 1;
                pubkey = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            "--state-dir" => {
                i += 1;
                state_dir = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            other if other.starts_with("--") => usage(),
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    let config = match ClientConfig::resolve(repo, channel, arch, pubkey, state_dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dracpkg: {e}");
            std::process::exit(2);
        }
    };
    (config, positional)
}

fn cmd_update(args: &[String]) -> ExitCode {
    let (config, positional) = parse_client_opts(args);
    if !positional.is_empty() {
        usage();
    }
    let client = RepoClient::new(config);
    match client.update() {
        Ok(index) => {
            println!(
                "updated {}/{}: {} packages, index {} bytes, signature valid (cache {})",
                index.channel,
                index.arch.as_str(),
                index.packages.len(),
                std::fs::metadata(client.cached_index_path())
                    .map(|m| m.len())
                    .unwrap_or(0),
                client.cached_index_path().display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dracpkg update: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_search(args: &[String]) -> ExitCode {
    let (config, positional) = parse_client_opts(args);
    if positional.len() != 1 {
        usage();
    }
    let term = positional[0].clone();
    let client = RepoClient::new(config);
    let index = match client.load_cached() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("dracpkg search: {e}");
            return ExitCode::from(1);
        }
    };
    let found = client.search(&index, &term);
    for p in &found {
        println!(
            "{} {} {} ({} bytes)",
            p.name,
            p.version,
            p.arch.as_str(),
            p.size
        );
    }
    if found.is_empty() {
        println!("no packages matching {term:?}");
    }
    ExitCode::SUCCESS
}

fn cmd_show(args: &[String]) -> ExitCode {
    let (config, positional) = parse_client_opts(args);
    if positional.len() != 1 {
        usage();
    }
    let name = positional[0].clone();
    let client = RepoClient::new(config);
    let index = match client.load_cached() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("dracpkg show: {e}");
            return ExitCode::from(1);
        }
    };
    let found = client.show(&index, &name);
    if found.is_empty() {
        eprintln!("dracpkg show: no package named {name:?} in the index");
        return ExitCode::from(1);
    }
    for (n, p) in found.iter().enumerate() {
        if n > 0 {
            println!();
        }
        println!("name:    {}", p.name);
        println!("version: {}", p.version);
        println!("arch:    {}", p.arch.as_str());
        println!("file:    {}", p.file);
        println!("sha256:  {}", p.sha256);
        println!("size:    {} bytes", p.size);
    }
    ExitCode::SUCCESS
}

fn cmd_download(args: &[String]) -> ExitCode {
    let mut version: Option<dracpkg::version::Version> = None;
    let mut out: Option<PathBuf> = None;
    // Pull --version / --out out first; the rest goes through the
    // shared client option parser.
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" => {
                i += 1;
                let text = args.get(i).unwrap_or_else(|| usage());
                version = Some(dracpkg::version::Version::parse(text).unwrap_or_else(|e| {
                    eprintln!("dracpkg download: bad --version: {e}");
                    std::process::exit(2);
                }));
            }
            "--out" => {
                i += 1;
                out = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    let (config, positional) = parse_client_opts(&rest);
    if positional.len() != 1 {
        usage();
    }
    let name = positional[0].clone();
    let client = RepoClient::new(config);
    let index = match client.load_cached() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("dracpkg download: {e}");
            return ExitCode::from(1);
        }
    };
    match client.download(&index, &name, version, out.as_deref()) {
        Ok(path) => {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            println!("downloaded {} ({} bytes, verified)", path.display(), size);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dracpkg download: {e}");
            ExitCode::from(1)
        }
    }
}
