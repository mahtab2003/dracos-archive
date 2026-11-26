//! dracpkg — dracOS package tool (Phase 6, M1–M5).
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
//!   dracpkg install <name|file.drac> [--version X.Y.Z] [--allow-downgrade] [--reinstall] [--root R] [client options]
//!   dracpkg remove <name> [--root R] [--state-dir D]
//!   dracpkg upgrade [name] [--allow-downgrade] [--root R] [client options]
//!   dracpkg list [--root R] [--state-dir D]
//!   dracpkg verify-installed [--root R] [--state-dir D]
//!   dracpkg group install <name> [--allow-downgrade] [--root R] [client options]
//!   dracpkg group remove <name> [--root R] [client options]
//!   dracpkg group list [client options]
//!   dracpkg verify-groups <groups.toml> --pubkey <pub.pem>
//!   dracpkg sysupgrade [--dry-run] [--allow-downgrade] [--root R] [client options]
//!   dracpkg sysupgrade --rollback | --confirm-boot | --boot-check | --status [--root R] [--state-dir D]
//!
//! `build` reads `<src-dir>/manifest.toml` (without payload fields —
//! they are computed) plus the payload tree, and writes a signed
//! `.drac`. A `--key` file must be owner-private, mode 600 or
//! stricter (same rule as `sign` / `repo-index`). Without `--key` it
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
//!
//! The install commands (`install` / `remove` / `upgrade` /
//! `list` / `verify-installed`) work on an install root
//! (`--root`, or `$DRACPKG_ROOT`, default `/`) and the state dir
//! under it (`--state-dir` / `$DRACPKG_STATE` /
//! `<root>/var/lib/dracpkg`). `install` takes a repo name (the
//! cached index must exist — run `dracpkg update` first) or a local
//! `.drac` file, solves dependencies, stages the package, places
//! its files, writes the ownership DB last, then runs the
//! manifest's declared hooks. `upgrade` with no name upgrades
//! every installed package that has a newer version in the index.
//! `verify-installed` re-hashes every owned file and reports drift.
//!
//! `sysupgrade` (Phase 6 M5) upgrades every installed package
//! with a newer version in the index as one transaction: it backs
//! up the files it will touch, writes a pending marker, tries a
//! btrfs snapshot of the root via `dracdisk`, applies the upgrade,
//! and marks it `applied`. `--rollback` restores the pre-upgrade
//! files from the backup. `--confirm-boot` (run by dracinit once
//! it reaches multi-user) clears the pending marker.
//! `--boot-check` (run by dracinit early in every boot) rolls back
//! an upgrade cut off mid-apply, and an `applied` upgrade that
//! survives 3 unconfirmed boots. `--status` shows the pending
//! marker, if any. `--dry-run` prints the upgrade plan without
//! changing anything.

use dracpkg::client::{ClientConfig, RepoClient};
use dracpkg::install::{self, InstallRoot, PackageSource, RepoSource};
use dracpkg::package::{self, BuildInput};
use dracpkg::repo;
use dracpkg::sysupgrade;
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
    eprintln!("  dracpkg install <name|file.drac> [--version X.Y.Z] [--allow-downgrade] [--reinstall] [--root R] [client options]");
    eprintln!("  dracpkg remove <name> [--root R] [--state-dir D]");
    eprintln!("  dracpkg upgrade [name] [--allow-downgrade] [--root R] [client options]");
    eprintln!("  dracpkg list [--root R] [--state-dir D]");
    eprintln!("  dracpkg verify-installed [--root R] [--state-dir D]");
    eprintln!("  dracpkg group install <name> [--allow-downgrade] [--root R] [client options]");
    eprintln!("  dracpkg group remove <name> [--root R] [client options]");
    eprintln!("  dracpkg group list [client options]");
    eprintln!("  dracpkg verify-groups <groups.toml> --pubkey <pub.pem>");
    eprintln!("  dracpkg sysupgrade [--dry-run] [--allow-downgrade] [--root R] [client options]");
    eprintln!("  dracpkg sysupgrade --rollback | --confirm-boot | --boot-check | --status [--root R] [--state-dir D]");
    std::process::exit(2);
}

/// Reset SIGPIPE to its default disposition (Unix only). Rust
/// ignores SIGPIPE by default, so `dracpkg info … | head -1`
/// panics inside `println!` ("failed printing to stdout: Broken
/// pipe") instead of dying on the signal like any Unix filter.
/// This is the same `signal(2)` call the `#[unix_sigpipe]`
/// attribute would emit — that attribute is not available on the
/// toolchains here (rustc 1.99.1 rejects it) — so the workspace's
/// own no-external-crates FFI pattern (dracinit `sys.rs`) is used.
/// No-op on non-Unix targets.
#[cfg(unix)]
fn reset_sigpipe() {
    extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn main() -> ExitCode {
    reset_sigpipe();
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
        "install" => cmd_install(&argv[2..]),
        "remove" => cmd_remove(&argv[2..]),
        "upgrade" => cmd_upgrade(&argv[2..]),
        "list" => cmd_list(&argv[2..]),
        "verify-installed" => cmd_verify_installed(&argv[2..]),
        "group" => cmd_group(&argv[2..]),
        "verify-groups" => cmd_verify_groups(&argv[2..]),
        "sysupgrade" => cmd_sysupgrade(&argv[2..]),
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
    // The key file must be owner-private (600 or stricter), like
    // `sign` / `repo-index` — a signing key readable by other users
    // on the build host is a compromised key (M7 hardening: `build
    // --key` used the unchecked loader until M7).
    let seed = match &key {
        Some(k) => match package::load_signing_seed_checked(k) {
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
    let groups_sig = match &result {
        Ok((index_bytes, _)) => {
            let text = std::str::from_utf8(index_bytes).unwrap_or("");
            match repo::parse_index(text) {
                Ok(index) => match repo::sign_groups_file(&dir, &index, &seed) {
                    Ok(sig) => sig,
                    Err(e) => {
                        eprintln!("dracpkg repo-index: {e}");
                        return ExitCode::from(1);
                    }
                },
                Err(e) => {
                    eprintln!("dracpkg repo-index: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        Err(_) => None,
    };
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
            if let Some(gsig) = groups_sig {
                let groups_path = dir.join("groups.toml");
                let groups_sig_path = dracpkg::groups::groups_sig_path(&groups_path);
                if let Err(e) = write_atomic(&groups_sig_path, &gsig) {
                    eprintln!("dracpkg repo-index: {e}");
                    return ExitCode::from(1);
                }
                println!(
                    "groups {}: signed {}",
                    groups_path.display(),
                    groups_sig_path.display()
                );
            }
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
/// Returns (config, remaining positional args). `state_default`
/// overrides the state-dir fallback (the install commands pass
/// `<install-root>/var/lib/dracpkg`); `None` keeps the plain
/// default.
fn parse_client_opts(
    args: &[String],
    state_default: Option<PathBuf>,
) -> (ClientConfig, Vec<String>) {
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
    let config = match ClientConfig::resolve_with_state_default(
        repo,
        channel,
        arch,
        pubkey,
        state_dir,
        state_default,
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dracpkg: {e}");
            std::process::exit(2);
        }
    };
    (config, positional)
}

fn cmd_update(args: &[String]) -> ExitCode {
    let (config, positional) = parse_client_opts(args, None);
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
    let (config, positional) = parse_client_opts(args, None);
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
    let (config, positional) = parse_client_opts(args, None);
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
    let (config, positional) = parse_client_opts(&rest, None);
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

// ---------------------------------------------------------------------------
// Install commands (M4)
// ---------------------------------------------------------------------------

/// Pull `--root` out of an argument list; returns (root, rest).
/// `--state-dir` is deliberately left in `rest`: the install /
/// upgrade commands pass it to the client option parser (which
/// resolves it against the install root), while the state-only
/// commands (`remove` / `list` / `verify-installed`) take it out
/// with `parse_state_dir` below.
fn parse_root_opts(args: &[String]) -> (Option<PathBuf>, Vec<String>) {
    let mut root: Option<PathBuf> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                root = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    (root, rest)
}

/// Pull `--state-dir` out of an argument list; returns
/// (state_dir, rest). Used by the commands with no client options.
fn parse_state_dir(args: &[String]) -> (Option<PathBuf>, Vec<String>) {
    let mut state_dir: Option<PathBuf> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--state-dir" => {
                i += 1;
                state_dir = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    (state_dir, rest)
}

/// Print an install/upgrade report. Exit 1 when a hook failed —
/// the package is still installed, but the failure must not pass
/// silently.
fn report_install(rep: &install::InstallReport) -> ExitCode {
    for (name, version) in &rep.installed {
        println!("installed {name} {version}");
    }
    for (name, from, to) in &rep.upgraded {
        println!("upgraded {name} {from} -> {to}");
    }
    if rep.installed.is_empty() && rep.upgraded.is_empty() {
        println!("nothing to do");
    } else {
        println!("{} file(s) placed", rep.files_placed);
    }
    for (hook, result) in &rep.hooks {
        match result {
            install::HookResult::Ok => println!("hook {hook}: ok"),
            install::HookResult::Skipped(why) => println!("hook {hook}: skipped ({why})"),
            install::HookResult::Failed(msg) => eprintln!("hook {hook}: FAILED: {msg}"),
        }
    }
    if rep.hook_failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        eprintln!("installed, but {} hook(s) failed", rep.hook_failures.len());
        ExitCode::from(1)
    }
}

fn cmd_install(args: &[String]) -> ExitCode {
    let mut version: Option<dracpkg::version::Version> = None;
    let mut allow_downgrade = false;
    let mut reinstall = false;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" => {
                i += 1;
                let text = args.get(i).unwrap_or_else(|| usage());
                version = Some(dracpkg::version::Version::parse(text).unwrap_or_else(|e| {
                    eprintln!("dracpkg install: bad --version: {e}");
                    std::process::exit(2);
                }));
            }
            "--allow-downgrade" => allow_downgrade = true,
            "--reinstall" => reinstall = true,
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    let (root_arg, rest) = parse_root_opts(&rest);
    let root_path = root_arg.unwrap_or_else(|| {
        std::env::var("DRACPKG_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    });
    let state_default = root_path.join("var/lib/dracpkg");
    let (config, positional) = parse_client_opts(&rest, Some(state_default));
    if positional.len() != 1 {
        usage();
    }
    let target = positional[0].clone();
    let install_root = InstallRoot {
        root: root_path,
        state_dir: config.state_dir.clone(),
    };
    let client = RepoClient::new(config);
    let installed = match install::list_installed(&install_root) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("dracpkg install: {e}");
            return ExitCode::from(1);
        }
    };

    // Local `.drac` file.
    if target.ends_with(".drac") {
        if version.is_some() {
            eprintln!("dracpkg install: --version applies to repo installs only");
            return ExitCode::from(2);
        }
        let path = PathBuf::from(&target);
        if !path.exists() {
            eprintln!("dracpkg install: no such file {path:?}");
            return ExitCode::from(1);
        }
        let pkg = match package::verify_package(&path, &client.config.pubkey) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("dracpkg install: {e}");
                return ExitCode::from(1);
            }
        };
        if !pkg.manifest.arch.matches(client.config.arch) {
            eprintln!(
                "dracpkg install: package is for arch {}, not {}",
                pkg.manifest.arch.as_str(),
                client.config.arch.as_str()
            );
            return ExitCode::from(1);
        }
        let index = client.load_cached().ok();
        let plan = match &index {
            Some(idx) => {
                let source = RepoSource {
                    client: &client,
                    index: idx,
                };
                install::plan_local_install(
                    &source,
                    client.config.arch,
                    installed,
                    &pkg,
                    allow_downgrade,
                    reinstall,
                )
            }
            None => install::plan_local_install(
                &install::EmptySource,
                client.config.arch,
                installed,
                &pkg,
                allow_downgrade,
                reinstall,
            ),
        };
        return match plan.and_then(|p| install::apply_plan(&install_root, &p)) {
            Ok(rep) => report_install(&rep),
            Err(e) => {
                eprintln!("dracpkg install: {e}");
                ExitCode::from(1)
            }
        };
    }

    // Repo package by name.
    if !dracpkg::manifest::valid_name(&target) {
        eprintln!("dracpkg install: bad package name {target:?}");
        return ExitCode::from(2);
    }
    let index = match client.load_cached() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("dracpkg install: {e}");
            return ExitCode::from(1);
        }
    };
    let source = RepoSource {
        client: &client,
        index: &index,
    };
    if reinstall {
        // Fetch the target version explicitly, then force the plan.
        let entry = {
            let cands = source.candidates(&target, client.config.arch);
            match version {
                Some(v) => cands.into_iter().find(|p| p.version == v),
                None => cands.into_iter().next(),
            }
        };
        let Some(entry) = entry else {
            eprintln!("dracpkg install: no package {target:?} in the index");
            return ExitCode::from(1);
        };
        let path = match client.download(&index, &target, Some(entry.version), None) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("dracpkg install: {e}");
                return ExitCode::from(1);
            }
        };
        let pkg = match package::verify_package(&path, &client.config.pubkey) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("dracpkg install: {e}");
                return ExitCode::from(1);
            }
        };
        return match install::plan_local_install(
            &source,
            client.config.arch,
            installed,
            &pkg,
            allow_downgrade,
            true,
        )
        .and_then(|p| install::apply_plan(&install_root, &p))
        {
            Ok(rep) => report_install(&rep),
            Err(e) => {
                eprintln!("dracpkg install: {e}");
                ExitCode::from(1)
            }
        };
    }
    let constraint = dracpkg::version::Constraint {
        name: target.clone(),
        op: version.map(|v| (dracpkg::version::Op::Eq, v)),
    };
    match install::solve(
        &source,
        client.config.arch,
        installed.clone(),
        &[constraint],
        allow_downgrade,
    )
    .and_then(|p| install::verify_plan_against_installed(&installed, &p).map(|_| p))
    {
        Ok(plan) => {
            if plan.is_empty() {
                let v = installed
                    .iter()
                    .find(|p| p.name == target)
                    .map(|p| p.version.to_string())
                    .unwrap_or_default();
                println!("{target} {v} is already installed");
                return ExitCode::SUCCESS;
            }
            match install::apply_plan(&install_root, &plan) {
                Ok(rep) => report_install(&rep),
                Err(e) => {
                    eprintln!("dracpkg install: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Err(e) => {
            eprintln!("dracpkg install: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_remove(args: &[String]) -> ExitCode {
    let (root_arg, rest) = parse_root_opts(args);
    let (state_arg, rest) = parse_state_dir(&rest);
    if rest.len() != 1 {
        usage();
    }
    let name = rest[0].clone();
    let root = InstallRoot::resolve_with_root(root_arg, state_arg);
    match install::remove_package(&root, &name) {
        Ok(removed) => {
            println!(
                "removed {} {} ({} file(s))",
                removed.name,
                removed.version,
                removed.files.len()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dracpkg remove: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_upgrade(args: &[String]) -> ExitCode {
    let mut allow_downgrade = false;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--allow-downgrade" => allow_downgrade = true,
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    let (root_arg, rest) = parse_root_opts(&rest);
    let root_path = root_arg.unwrap_or_else(|| {
        std::env::var("DRACPKG_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    });
    let state_default = root_path.join("var/lib/dracpkg");
    let (config, positional) = parse_client_opts(&rest, Some(state_default));
    let install_root = InstallRoot {
        root: root_path,
        state_dir: config.state_dir.clone(),
    };
    let client = RepoClient::new(config);
    let index = match client.load_cached() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("dracpkg upgrade: {e}");
            return ExitCode::from(1);
        }
    };
    let installed = match install::list_installed(&install_root) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("dracpkg upgrade: {e}");
            return ExitCode::from(1);
        }
    };
    let no_name_given = positional.is_empty();
    let targets: Vec<String> = if no_name_given {
        installed.iter().map(|p| p.name.clone()).collect()
    } else {
        positional
    };
    let source = RepoSource {
        client: &client,
        index: &index,
    };
    let mut roots: Vec<dracpkg::version::Constraint> = Vec::new();
    let mut newest: Vec<String> = Vec::new();
    for name in &targets {
        let Some(inst) = installed.iter().find(|p| &p.name == name) else {
            eprintln!("dracpkg upgrade: {name:?} is not installed");
            return ExitCode::from(1);
        };
        let latest = source
            .candidates(name, client.config.arch)
            .into_iter()
            .filter(|p| p.version > inst.version)
            .max_by(|a, b| a.version.cmp(&b.version));
        match latest {
            Some(p) => roots.push(dracpkg::version::Constraint {
                name: name.clone(),
                op: Some((dracpkg::version::Op::Ge, p.version)),
            }),
            None => newest.push(format!("{name} {}", inst.version)),
        }
    }
    if roots.is_empty() {
        if no_name_given {
            println!("all packages are up to date");
        } else {
            for n in &newest {
                println!("{n} is already the newest version");
            }
        }
        return ExitCode::SUCCESS;
    }
    match install::solve(
        &source,
        client.config.arch,
        installed.clone(),
        &roots,
        allow_downgrade,
    )
    .and_then(|p| install::verify_plan_against_installed(&installed, &p).map(|_| p))
    .and_then(|p| install::apply_plan(&install_root, &p))
    {
        Ok(rep) => report_install(&rep),
        Err(e) => {
            eprintln!("dracpkg upgrade: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_list(args: &[String]) -> ExitCode {
    let (root_arg, rest) = parse_root_opts(args);
    let (state_arg, rest) = parse_state_dir(&rest);
    if !rest.is_empty() {
        usage();
    }
    let root = InstallRoot::resolve_with_root(root_arg, state_arg);
    match install::list_installed(&root) {
        Ok(list) => {
            if list.is_empty() {
                println!("no packages installed");
            }
            for p in &list {
                println!("{} {} {}", p.name, p.version, p.arch.as_str());
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dracpkg list: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_verify_installed(args: &[String]) -> ExitCode {
    let (root_arg, rest) = parse_root_opts(args);
    let (state_arg, rest) = parse_state_dir(&rest);
    if !rest.is_empty() {
        usage();
    }
    let root = InstallRoot::resolve_with_root(root_arg, state_arg);
    match install::verify_installed(&root) {
        Ok(drifts) => {
            if drifts.is_empty() {
                let count = install::list_installed(&root).map(|l| l.len()).unwrap_or(0);
                println!("installed files OK ({count} package(s))");
                ExitCode::SUCCESS
            } else {
                for d in &drifts {
                    println!("{}: {}: {}", d.package, d.path, d.problem);
                }
                eprintln!("{} drifted file(s)", drifts.len());
                ExitCode::from(1)
            }
        }
        Err(e) => {
            eprintln!("dracpkg verify-installed: {e}");
            ExitCode::from(1)
        }
    }
}

// ---------------------------------------------------------------------------
// Group commands (M6 step 3 — design decision 8: groups are signed
// repo data, `groups.toml` next to the index; the cached groups file
// is signature-verified on every use, like the cached index)
// ---------------------------------------------------------------------------

fn cmd_group(args: &[String]) -> ExitCode {
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "install" => cmd_group_install(&args[1..]),
        "remove" => cmd_group_remove(&args[1..]),
        "list" => cmd_group_list(&args[1..]),
        _ => usage(),
    }
}

/// Shared setup for the group commands: resolve the install root +
/// client config, load the cached index + groups, find the named
/// group. Returns (install_root, client, index, group) or None
/// with the error already printed. Callers strip their own flags
/// (`--allow-downgrade` for install) before calling this.
fn group_setup(
    args: &[String],
) -> Option<(
    InstallRoot,
    RepoClient,
    repo::RepoIndex,
    dracpkg::groups::Group,
)> {
    let (root_arg, rest) = parse_root_opts(args);
    let root_path = root_arg.unwrap_or_else(|| {
        std::env::var("DRACPKG_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    });
    let state_default = root_path.join("var/lib/dracpkg");
    let (config, positional) = parse_client_opts(&rest, Some(state_default));
    if positional.len() != 1 {
        usage();
    }
    let name = positional[0].clone();
    if !dracpkg::manifest::valid_group(&name) {
        eprintln!("dracpkg group: bad group name {name:?} (groups are drac-<word>)");
        std::process::exit(2);
    }
    let install_root = InstallRoot {
        root: root_path,
        state_dir: config.state_dir.clone(),
    };
    let client = RepoClient::new(config);
    let index = match client.load_cached() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("dracpkg group: {e}");
            return None;
        }
    };
    let groups = match client.load_cached_groups() {
        Ok(Some(g)) => g,
        Ok(None) => {
            eprintln!(
                "dracpkg group: no groups file cached for {}/{} — run `dracpkg update` first (this repo may not publish groups)",
                index.channel,
                index.arch.as_str()
            );
            return None;
        }
        Err(e) => {
            eprintln!("dracpkg group: {e}");
            return None;
        }
    };
    let group = match dracpkg::groups::Group::find(&groups, &name) {
        Some(g) => g.clone(),
        None => {
            let available: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
            eprintln!(
                "dracpkg group: unknown group {name:?} (available: {})",
                available.join(", ")
            );
            return None;
        }
    };
    Some((install_root, client, index, group))
}

fn cmd_group_install(args: &[String]) -> ExitCode {
    let mut allow_downgrade = false;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--allow-downgrade" => allow_downgrade = true,
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    let Some((install_root, client, index, group)) = group_setup(&rest) else {
        return ExitCode::from(1);
    };
    let name = group.name.clone();
    // Every member must exist in the index — `repo-index` guarantees
    // this at publish time, but the cached index may be from another
    // repo generation; fail closed rather than solving a half-group.
    let source = install::RepoSource {
        client: &client,
        index: &index,
    };
    for member in &group.packages {
        if source.candidates(member, client.config.arch).is_empty() {
            eprintln!(
                "dracpkg group install: member {member:?} of group {name:?} is not in the index"
            );
            return ExitCode::from(1);
        }
    }
    let installed = match install::list_installed(&install_root) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("dracpkg group install: {e}");
            return ExitCode::from(1);
        }
    };
    let roots: Vec<dracpkg::version::Constraint> = group
        .packages
        .iter()
        .map(|m| dracpkg::version::Constraint {
            name: m.clone(),
            op: None,
        })
        .collect();
    match install::solve(
        &source,
        client.config.arch,
        installed.clone(),
        &roots,
        allow_downgrade,
    )
    .and_then(|p| install::verify_plan_against_installed(&installed, &p).map(|_| p))
    {
        Ok(plan) => {
            if plan.is_empty() {
                println!("group {name} is already installed");
                return ExitCode::SUCCESS;
            }
            match install::apply_plan(&install_root, &plan) {
                Ok(rep) => report_install(&rep),
                Err(e) => {
                    eprintln!("dracpkg group install: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Err(e) => {
            eprintln!("dracpkg group install: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_group_remove(args: &[String]) -> ExitCode {
    let Some((install_root, _client, _index, group)) = group_setup(args) else {
        return ExitCode::from(1);
    };
    let name = group.name.clone();
    let installed = match install::list_installed(&install_root) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("dracpkg group remove: {e}");
            return ExitCode::from(1);
        }
    };
    let mut remaining: Vec<String> = group
        .packages
        .iter()
        .filter(|m| installed.iter().any(|p| &p.name == *m))
        .cloned()
        .collect();
    if remaining.is_empty() {
        println!("group {name} is not installed");
        return ExitCode::SUCCESS;
    }
    // Pre-check, before removing anything: no installed package
    // OUTSIDE the removal set may depend on a member. A blocked
    // group remove removes nothing.
    for m in &remaining {
        let inst = installed.iter().find(|p| &p.name == m).unwrap();
        for other in &installed {
            if remaining.contains(&other.name) {
                continue;
            }
            for dep in &other.depends {
                if dep.name == *m || inst.provides.iter().any(|p| p == &dep.name) {
                    eprintln!(
                        "dracpkg group remove: cannot remove {m:?}: still required by {:?}",
                        other.name
                    );
                    return ExitCode::from(1);
                }
            }
        }
    }
    // Remove dependents first: each pass removes a member no
    // still-remaining member depends on. `remove_package` re-checks
    // the live installed set, so this ordering is defence in depth,
    // not the only guard.
    let mut removed: Vec<String> = Vec::new();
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
            match install::remove_package(&install_root, &m) {
                Ok(r) => {
                    println!(
                        "removed {} {} ({} file(s))",
                        r.name,
                        r.version,
                        r.files.len()
                    );
                    removed.push(m);
                    remaining.remove(i);
                    progress = true;
                }
                Err(e) => {
                    eprintln!("dracpkg group remove: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        if !progress {
            eprintln!(
                "dracpkg group remove: dependency cycle among group members: {}",
                remaining.join(", ")
            );
            return ExitCode::from(1);
        }
    }
    println!("group {name} removed ({} package(s))", removed.len());
    ExitCode::SUCCESS
}

fn cmd_group_list(args: &[String]) -> ExitCode {
    let (config, positional) = parse_client_opts(args, None);
    if !positional.is_empty() {
        usage();
    }
    let client = RepoClient::new(config);
    let groups = match client.load_cached_groups() {
        Ok(Some(g)) => g,
        Ok(None) => {
            eprintln!(
                "dracpkg group list: no groups file cached for {}/{} — run `dracpkg update` first (this repo may not publish groups)",
                client.config.channel,
                client.config.arch.as_str()
            );
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("dracpkg group list: {e}");
            return ExitCode::from(1);
        }
    };
    if groups.is_empty() {
        println!("no groups defined in this repo");
        return ExitCode::SUCCESS;
    }
    for g in &groups {
        println!("{}: {}", g.name, g.packages.join(", "));
    }
    ExitCode::SUCCESS
}

fn cmd_verify_groups(args: &[String]) -> ExitCode {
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
            eprintln!("dracpkg verify-groups: {e}");
            return ExitCode::from(1);
        }
    };
    match dracpkg::groups::verify_groups_file(&file, &pubkey) {
        Ok(gs) => {
            let members: usize = gs.iter().map(|g| g.packages.len()).sum();
            println!(
                "OK: {} group(s), {} member(s), signature valid (key {}…)",
                gs.len(),
                members,
                repo::pubkey_fingerprint(&pubkey)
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
// Sysupgrade commands (M5)
// ---------------------------------------------------------------------------

fn report_sysupgrade(rep: &sysupgrade::SysupgradeReport) -> ExitCode {
    for (name, version) in &rep.installed {
        println!("installed {name} {version}");
    }
    for (name, from, to) in &rep.upgraded {
        println!("upgraded {name} {from} -> {to}");
    }
    if rep.installed.is_empty() && rep.upgraded.is_empty() {
        println!("nothing to do");
    } else {
        println!("{} file(s) placed", rep.files_placed);
    }
    match &rep.snapshot {
        Some(s) => println!("pre-upgrade snapshot: {s}"),
        None => println!("no btrfs snapshot (root is not btrfs, or dracdisk unavailable) — file-level backup is the rollback path"),
    }
    if rep.hook_failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        for f in &rep.hook_failures {
            eprintln!("hook FAILED: {f}");
        }
        eprintln!("upgraded, but {} hook(s) failed", rep.hook_failures.len());
        ExitCode::from(1)
    }
}

fn cmd_sysupgrade(args: &[String]) -> ExitCode {
    // Modes are mutually exclusive, and only one may be given.
    let mut mode: Option<&str> = None;
    let mut dry_run = false;
    let mut allow_downgrade = false;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rollback" | "--confirm-boot" | "--boot-check" | "--status" => {
                if mode.is_some() {
                    eprintln!("dracpkg sysupgrade: only one of --rollback/--confirm-boot/--boot-check/--status");
                    return ExitCode::from(2);
                }
                mode = Some(args[i].as_str());
            }
            "--dry-run" => dry_run = true,
            "--allow-downgrade" => allow_downgrade = true,
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    if dry_run && mode.is_some() {
        eprintln!("dracpkg sysupgrade: --dry-run applies to the upgrade action only");
        return ExitCode::from(2);
    }
    if allow_downgrade && mode.is_some() {
        eprintln!("dracpkg sysupgrade: --allow-downgrade applies to the upgrade action only");
        return ExitCode::from(2);
    }

    // The mode commands take only --root / --state-dir.
    if let Some(m) = mode {
        let (root_arg, rest) = parse_root_opts(&rest);
        let (state_arg, rest) = parse_state_dir(&rest);
        if !rest.is_empty() {
            usage();
        }
        let root = InstallRoot::resolve_with_root(root_arg, state_arg);
        return match m {
            "--rollback" => match sysupgrade::rollback(&root) {
                Ok(rep) => {
                    for (name, version) in &rep.restored {
                        println!("restored {name} {version}");
                    }
                    for name in &rep.removed {
                        println!("removed newly-installed {name}");
                    }
                    if rep.restored.is_empty() && rep.removed.is_empty() {
                        println!("nothing to restore");
                    } else {
                        println!("sysupgrade rolled back");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("dracpkg sysupgrade --rollback: {e}");
                    ExitCode::from(1)
                }
            },
            "--confirm-boot" => match sysupgrade::confirm_boot(&root) {
                Ok(true) => {
                    println!("sysupgrade boot confirmed");
                    ExitCode::SUCCESS
                }
                Ok(false) => {
                    println!("no sysupgrade pending");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("dracpkg sysupgrade --confirm-boot: {e}");
                    ExitCode::from(1)
                }
            },
            "--boot-check" => match sysupgrade::boot_check(&root) {
                Ok(sysupgrade::BootCheck::NothingPending) => {
                    println!("no sysupgrade pending");
                    ExitCode::SUCCESS
                }
                Ok(sysupgrade::BootCheck::Pending { boots }) => {
                    println!(
                        "sysupgrade pending, unconfirmed boot {boots} of {}",
                        sysupgrade::MAX_UNCONFIRMED_BOOTS
                    );
                    ExitCode::SUCCESS
                }
                Ok(sysupgrade::BootCheck::RolledBackIncomplete { restored }) => {
                    println!(
                        "incomplete sysupgrade rolled back ({} package(s): {})",
                        restored.len(),
                        restored.join(", ")
                    );
                    ExitCode::SUCCESS
                }
                Ok(sysupgrade::BootCheck::RolledBackUnconfirmed { restored }) => {
                    println!(
                        "unconfirmed sysupgrade rolled back after {} boots ({} package(s): {})",
                        sysupgrade::MAX_UNCONFIRMED_BOOTS,
                        restored.len(),
                        restored.join(", ")
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("dracpkg sysupgrade --boot-check: {e}");
                    ExitCode::from(1)
                }
            },
            "--status" => match sysupgrade::load_marker(&root) {
                Ok(Some(m)) => {
                    println!(
                        "status: {} (started {}, {} unconfirmed boot(s))",
                        match m.status {
                            sysupgrade::MarkerStatus::InProgress => "in-progress",
                            sysupgrade::MarkerStatus::Applied => "applied",
                        },
                        m.started,
                        m.boots
                    );
                    println!("snapshot: {}", m.snapshot.as_deref().unwrap_or("none"));
                    for p in &m.packages {
                        match p.old {
                            Some(old) => println!("  {} {} -> {}", p.name, old, p.new),
                            None => println!("  {} (new) {}", p.name, p.new),
                        }
                    }
                    ExitCode::SUCCESS
                }
                Ok(None) => {
                    println!("no sysupgrade pending");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("dracpkg sysupgrade --status: {e}");
                    ExitCode::from(1)
                }
            },
            _ => unreachable!(),
        };
    }

    // The upgrade action: like `upgrade` with no name, but
    // transactional (sysupgrade.rs), with the plan verified against
    // every installed dependent's constraints.
    let (root_arg, rest) = parse_root_opts(&rest);
    let root_path = root_arg.unwrap_or_else(|| {
        std::env::var("DRACPKG_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    });
    let state_default = root_path.join("var/lib/dracpkg");
    let (config, positional) = parse_client_opts(&rest, Some(state_default));
    if !positional.is_empty() {
        usage();
    }
    let install_root = InstallRoot {
        root: root_path,
        state_dir: config.state_dir.clone(),
    };
    // Refuse to plan a new upgrade while one is pending — the
    // transaction check in `apply_sysupgrade` would catch it too,
    // but only after planning (and an empty plan would report "up
    // to date" instead of refusing).
    match sysupgrade::load_marker(&install_root) {
        Ok(Some(_)) => {
            eprintln!("dracpkg sysupgrade: a sysupgrade is already pending — resolve it first (`dracpkg sysupgrade --rollback` or `--confirm-boot`)");
            return ExitCode::from(1);
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("dracpkg sysupgrade: {e}");
            return ExitCode::from(1);
        }
    }
    let client = RepoClient::new(config);
    let index = match client.load_cached() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("dracpkg sysupgrade: {e}");
            return ExitCode::from(1);
        }
    };
    let installed = match install::list_installed(&install_root) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("dracpkg sysupgrade: {e}");
            return ExitCode::from(1);
        }
    };
    let source = RepoSource {
        client: &client,
        index: &index,
    };
    let plan = match sysupgrade::plan_sysupgrade(
        &source,
        client.config.arch,
        installed,
        allow_downgrade,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("dracpkg sysupgrade: {e}");
            return ExitCode::from(1);
        }
    };
    if plan.is_empty() {
        println!("system is up to date");
        return ExitCode::SUCCESS;
    }
    if dry_run {
        for item in &plan.items {
            let old = install::list_installed(&install_root).ok().and_then(|l| {
                l.into_iter()
                    .find(|p| p.name == item.package.manifest.name)
                    .map(|p| p.version)
            });
            match old {
                Some(v) => println!(
                    "would upgrade {} {} -> {}",
                    item.package.manifest.name, v, item.package.manifest.version
                ),
                None => println!(
                    "would install {} {}",
                    item.package.manifest.name, item.package.manifest.version
                ),
            }
        }
        return ExitCode::SUCCESS;
    }
    match sysupgrade::apply_sysupgrade(&install_root, &plan) {
        Ok(rep) => report_sysupgrade(&rep),
        Err(e) => {
            eprintln!("dracpkg sysupgrade: {e}");
            ExitCode::from(1)
        }
    }
}
