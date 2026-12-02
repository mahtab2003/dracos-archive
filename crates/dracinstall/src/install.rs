//! `dracinstall install` (Phase 9 M3): install the system into a
//! target root prepared by [`crate::apply::apply_layout`].
//!
//! The flow is: install the packages for the chosen edition from
//! the signed repo (`dracpkg update` + `group install drac-core`,
//! then `drac-tui` for the TUI edition) into the target root, then
//! write the base configuration — hostname, timezone, locale,
//! keyboard, root password + first user (via `dracaccount`),
//! `/etc/fstab`, the kernel command line (`/etc/dracos/cmdline`,
//! which M4's `grub.cfg` generation reads), the repo signing
//! pubkey, `/sbin/init`, and the blkid cache
//! (`/etc/blkid.tab` + `/etc/blkid.conf`, M5 — the unprivileged
//! UUID lookup needs it) — and copy the install log into the
//! target root.
//!
//! Packages are installed by running the `dracpkg` binary (the
//! same binary the live media ships), not by linking the package
//! code in: the installer and the package manager stay separate
//! tools, and the installer's package step is exactly what an
//! operator would run by hand. `InstallConfig::dracpkg_bin` is
//! injectable so tests can point at a fake.
//!
//! Secrets (the user/root passwords, the LUKS passphrase) are
//! never written to the install log. The LUKS passphrase is not
//! needed here at all — `apply_layout` already consumed it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use dracaccount::{hash_password, AccountDb, NewUser};
use dracdisk::ops::{populate_blkid_cache, OpsConfig};

use crate::apply::{AppliedLayout, LUKS_ROOT_NAME};
use crate::fstab::{entry_for, generate_fstab, swap_entry, FstabEntry};
use crate::log::InstallLog;
use crate::plan::{validate, Filesystem, InstallPlan};
use crate::progress::{emit, ProgressEvent, ProgressSender, PHASE_CONFIG, PHASE_PACKAGES};

/// Default repo for the installed system (design decision 7):
/// the live Vercel repo. The installer itself usually runs from
/// the live media with `--repo file:///repo`, but the installed
/// system points at this URL afterwards — that is the default
/// `dracpkg` behaviour, so M3 only has to make sure the signing
/// pubkey is present in the target root.
pub const DEFAULT_INSTALLED_REPO: &str = "https://dracos-repo.vercel.app";

/// Path of the repo signing pubkey inside an installed system
/// (also `dracpkg`'s default pubkey path).
pub const REPO_PUBKEY_PATH: &str = "/usr/share/dracpkg/dracos-repo-signing.pub";

/// Package group installed for every edition.
pub const CORE_GROUP: &str = "drac-core";

/// Package group installed for the TUI edition.
pub const TUI_GROUP: &str = "drac-tui";

/// Package group installed for the Desktop edition (Phase 14:
/// on top of `drac-tui` — see [`Edition::extra_groups`]).
pub const GUI_GROUP: &str = "drac-gui";

/// Runtime configuration for [`install_system`]. `--repo`,
/// `--pubkey` and `--dracpkg-bin` are test/CLI overrides; the
/// live installer runs with the media repo and the shipped
/// `dracpkg` binary.
#[derive(Debug, Clone)]
pub struct InstallConfig {
    /// Repo to install from: `file:///repo` on the live media,
    /// or an `https://` URL.
    pub repo: String,
    /// Signing pubkey (PEM SPKI) for the repo. `None` means
    /// "let `dracpkg` use its default path".
    pub pubkey: Option<PathBuf>,
    /// `dracpkg` binary to run (default `/usr/bin/dracpkg`).
    pub dracpkg_bin: PathBuf,
    /// Repo channel (default `stable`).
    pub channel: String,
    /// Repo architecture (default `x86_64`).
    pub arch: String,
    /// Directory holding the storage tools (`blkid` for the
    /// blkid-cache step). `None` means "search `PATH`, then the
    /// FHS system dirs" — the live installer runs with `None`;
    /// tests point at a fake. Same override as `apply-layout
    /// --tool-dir`.
    pub tool_dir: Option<PathBuf>,
    /// Where the install engine sends progress events (M6):
    /// `Started`/`Finished` per phase, `Detail` per partition.
    /// `None` means "no front-end attached".
    pub progress: Option<ProgressSender>,
    /// Print the steps without installing or writing anything.
    pub dry_run: bool,
}

impl InstallConfig {
    pub fn live(repo: String) -> Self {
        InstallConfig {
            repo,
            pubkey: None,
            dracpkg_bin: PathBuf::from("/usr/bin/dracpkg"),
            channel: "stable".to_string(),
            arch: "x86_64".to_string(),
            tool_dir: None,
            progress: None,
            dry_run: false,
        }
    }
}

/// What [`install_system`] installed and wrote.
#[derive(Debug, Clone)]
pub struct InstalledSystem {
    /// Package groups installed, in order.
    pub groups: Vec<String>,
    /// Kernel command line written to `/etc/dracos/cmdline`.
    pub cmdline: String,
    /// Target root.
    pub target_root: PathBuf,
}

/// Build the kernel command line for the installed system, from
/// the plan and the applied layout. Pure — no disk is touched.
///
/// * Plain root: `root=UUID=<fs-uuid> ro` (the device path when
///   no UUID was read back).
/// * Encrypted root: `root=/dev/mapper/dracos-root
///   dracos.root=UUID=<luks-uuid> ro` — `dracinit` unlocks the
///   LUKS volume named by `dracos.root` before mounting the
///   mapper device (design decision 8).
pub fn build_kernel_cmdline(plan: &InstallPlan, layout: &AppliedLayout) -> Result<String, String> {
    let root = layout
        .partitions
        .iter()
        .find(|p| p.spec.mountpoint.as_deref() == Some("/"))
        .ok_or("applied layout has no root partition".to_string())?;
    let _ = plan;
    if root.spec.encrypted {
        let luks = root.luks_uuid.as_deref().ok_or(
            "encrypted root has no LUKS UUID (apply_layout did not read it back)".to_string(),
        )?;
        Ok(format!(
            "root=/dev/mapper/{LUKS_ROOT_NAME} dracos.root=UUID={luks} ro"
        ))
    } else {
        match &root.uuid {
            Some(u) => Ok(format!("root=UUID={u} ro")),
            None => Ok(format!("root={} ro", root.raw_device)),
        }
    }
}

/// Build the fstab entries for an applied layout: one line per
/// mounted partition (UUID-keyed when known) plus swap. Pure.
pub fn fstab_entries_for(layout: &AppliedLayout) -> Result<Vec<FstabEntry>, String> {
    let mut entries = Vec::new();
    for p in &layout.partitions {
        match p.spec.fs {
            Filesystem::Swap => {
                entries.push(swap_entry(&p.raw_device, p.uuid.as_deref())?);
            }
            _ => {
                let mp = p
                    .spec
                    .mountpoint
                    .as_ref()
                    .ok_or("a non-swap partition has no mount point".to_string())?;
                // The fallback device for a LUKS root is the
                // mapper device, not the raw partition: the
                // filesystem lives on /dev/mapper/dracos-root.
                let dev = if p.spec.encrypted {
                    format!("mapper/{LUKS_ROOT_NAME}")
                } else {
                    p.raw_device
                        .strip_prefix("/dev/")
                        .unwrap_or(&p.raw_device)
                        .to_string()
                };
                entries.push(entry_for(&dev, p.uuid.as_deref(), mp, p.spec.fs)?);
            }
        }
    }
    Ok(entries)
}

/// Run one `dracpkg` invocation, capturing its output. The
/// command line is logged (it contains no secrets); on failure
/// the error carries the command's stderr tail so the install
/// log says what actually failed.
fn run_dracpkg(
    bin: &Path,
    args: &[String],
    log: &InstallLog,
    step: &str,
) -> Result<String, String> {
    let fail = |detail: &str| -> String {
        let _ = log.record(step, false, detail);
        format!("{step}: {detail}")
    };
    let out = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| fail(&format!("run {}: {e}", bin.display())))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    if out.status.success() {
        let _ = log.record(step, true, text.trim());
        Ok(text)
    } else {
        // Keep the tail: the interesting line is usually last.
        let tail: String = text.lines().rev().take(5).collect::<Vec<_>>().join("\n");
        Err(fail(&format!(
            "{} exited {}: {tail}",
            args.join(" "),
            out.status
        )))
    }
}

/// Shared `dracpkg` client flags for one install: repo, channel,
/// arch, pubkey, and the state dir under the target root (so the
/// cached index + groups belong to the installed system, not to
/// the live media).
fn client_flags(cfg: &InstallConfig, target_root: &Path) -> Vec<String> {
    let mut flags = vec![
        "--repo".to_string(),
        cfg.repo.clone(),
        "--channel".to_string(),
        cfg.channel.clone(),
        "--arch".to_string(),
        cfg.arch.clone(),
        "--state-dir".to_string(),
        target_root.join("var/lib/dracpkg").display().to_string(),
    ];
    if let Some(pubkey) = &cfg.pubkey {
        flags.push("--pubkey".to_string());
        flags.push(pubkey.display().to_string());
    }
    flags
}

/// The package groups for the plan's edition, in install
/// order: Core always, then the edition's extra groups
/// (`drac-tui` for TUI; `drac-tui` + `drac-gui` for Desktop).
fn planned_groups(plan: &InstallPlan) -> Vec<String> {
    let mut groups = vec![CORE_GROUP.to_string()];
    for extra in plan.edition.extra_groups() {
        // The group names are constants from the edition
        // definition, not free text — but assert the mapping
        // stays inside the known set so a typo in plan.rs
        // fails here, not at install time in the guest.
        debug_assert!(
            *extra == TUI_GROUP || *extra == GUI_GROUP,
            "unknown extra group {extra}"
        );
        groups.push((*extra).to_string());
    }
    groups
}

/// Install the packages for the plan's edition into the target
/// root: `dracpkg update`, then `group install drac-core`, then
/// the edition's extra groups (`drac-tui` for TUI, `drac-tui` +
/// `drac-gui` for Desktop). Returns the groups installed, in
/// order.
fn install_packages(
    plan: &InstallPlan,
    target_root: &Path,
    cfg: &InstallConfig,
    log: &InstallLog,
) -> Result<Vec<String>, String> {
    emit(&cfg.progress, ProgressEvent::Started(PHASE_PACKAGES));
    let flags = client_flags(cfg, target_root);
    let mut update_args = vec!["update".to_string()];
    update_args.extend(flags.iter().cloned());
    run_dracpkg(&cfg.dracpkg_bin, &update_args, log, "packages-update")?;
    let groups = planned_groups(plan);
    for group in &groups {
        emit(
            &cfg.progress,
            ProgressEvent::Detail(format!("Installing package group {group}")),
        );
        let mut args = vec![
            "group".to_string(),
            "install".to_string(),
            group.clone(),
            "--root".to_string(),
            target_root.display().to_string(),
        ];
        args.extend(flags.iter().cloned());
        run_dracpkg(&cfg.dracpkg_bin, &args, log, "packages-install")?;
    }
    emit(&cfg.progress, ProgressEvent::Finished(PHASE_PACKAGES));
    Ok(groups)
}

/// Write `text` to `path` (creating parent directories),
/// recording the step in the install log.
fn write_file(path: &Path, text: &str, log: &InstallLog, step: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("{step}: create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{step}: write {}: {e}", path.display()))?;
    let _ = log.record(step, true, &format!("wrote {}", path.display()));
    Ok(())
}

/// Populate the installed system's blkid cache
/// (`<target>/etc/blkid.tab`, pointed at by
/// `<target>/etc/blkid.conf`) by probing every layout partition
/// as root, then verify the root UUID is in it.
///
/// WHY (Phase 9 M5 verify runs 11–12): block devices are 0660
/// root-only by design and the installed system has no `disk`
/// group, so `blkid -t UUID=… -o device` as the installed user
/// cannot open any block device and prints nothing — while the
/// same command works as root. On a real Linux it works for
/// users too, because `blkid` reads the world-readable cache
/// that root-populated runs keep filled. The installer is the
/// only component that runs as root with the target mounted
/// read-write, so it writes the cache.
///
/// WHERE (run 12): the run-11 fix put the cache at
/// `<target>/run/blkid/blkid.tab` — and the disk boot still
/// failed the same check, although the live phase proved the
/// file was written with the root UUID. The premise was wrong:
/// dracinit mounts a tmpfs over `/run` at EVERY PID 1 start
/// (`crates/dracinit/src/bin/dracinit.rs`, the unconditional
/// `mount_or_warn(&early, "tmpfs", "/run", "tmpfs")` before the
/// root switch), so after the switch a second dracinit mounts a
/// FRESH tmpfs over the installed root's `/run` and hides
/// anything the installer left there — the run-12 disk serial
/// shows both mounts (`mounted /run (tmpfs)` twice). The cache
/// therefore lives on the persistent root instead:
/// `/etc/blkid.tab`, with `/etc/blkid.conf` carrying
/// `CACHE_FILE=/etc/blkid.tab` so blkid reads it by default
/// (proven with the shipped util-linux 2.42.4: a root-written
/// `/etc/blkid.tab` resolves the UUID for uid 1001 with the
/// device itself 0600, the host default cache stays absent so
/// the answer provably comes from the conf path, and with no
/// blkid.conf the lookup prints nothing, rc 2 — the exact guest
/// symptom; root probing also tolerates a read-only cache,
/// rc 0, so the read-only installed root is no problem).
/// Without it the M5 disk-phase check "blkid resolves installed
/// root UUID" fails on an otherwise healthy install.
///
/// The root UUID comes from the layout (the same UUID the
/// cmdline and fstab use), so a cache that lacks it is a failed
/// install, not a warning. When the layout has no root UUID at
/// all (an unformatted root — the cmdline then names the device
/// path), the cache is still written for the other partitions
/// and the verification is skipped, logged, not failed.
fn write_blkid_cache(
    layout: &AppliedLayout,
    tool_dir: &Option<PathBuf>,
    log: &InstallLog,
) -> Result<(), String> {
    let root = &layout.target_root;
    let cache_file = root.join("etc/blkid.tab");
    // Point blkid at the persistent cache (M5 verify run 12):
    // without this blkid reads only the default /run cache, which
    // dracinit's tmpfs hides at boot. Written before the probe so
    // a failed install never leaves a cache no blkid will read.
    // 0644, like the cache itself: the installed user must be able
    // to read the config, or the lookup silently falls back to
    // the default (empty) cache.
    let conf_file = root.join("etc/blkid.conf");
    write_file(
        &conf_file,
        "CACHE_FILE=/etc/blkid.tab\n",
        log,
        "config-blkid-cache",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&conf_file, std::fs::Permissions::from_mode(0o644))
            .map_err(|e| format!("config-blkid-cache: chmod {}: {e}", conf_file.display()))?;
    }
    // Both nodes per partition: the raw partition node (whose
    // UUID the cmdline names for a plain root) and the mount
    // node (the mapper device for an encrypted root, whose
    // filesystem UUID the cmdline names there). Identical for
    // unencrypted layouts; dedup keeps the probe to one call.
    let mut devices: Vec<&Path> = Vec::new();
    for p in &layout.partitions {
        for d in [&p.raw_device, &p.device] {
            let path = Path::new(d);
            if !devices.contains(&path) {
                devices.push(path);
            }
        }
    }
    let ops_cfg = OpsConfig::new(
        PathBuf::from("/proc"),
        PathBuf::from("/dev"),
        tool_dir.clone(),
    );
    populate_blkid_cache(&devices, &cache_file, &ops_cfg)
        .map_err(|e| format!("config-blkid-cache: {e}"))?;
    let root_uuid = layout
        .partitions
        .iter()
        .find(|p| p.spec.mountpoint.as_deref() == Some("/"))
        .and_then(|p| p.uuid.clone());
    match root_uuid {
        None => {
            let _ = log.record(
                "config-blkid-cache",
                true,
                "blkid cache written; layout has no root UUID, so no root entry was verified",
            );
        }
        Some(uuid) => {
            let cache = std::fs::read_to_string(&cache_file)
                .map_err(|e| format!("config-blkid-cache: read {}: {e}", cache_file.display()))?;
            if !cache.contains(&format!("UUID=\"{uuid}\"")) {
                return Err(format!(
                    "config-blkid-cache: cache has no entry for the root UUID {uuid}"
                ));
            }
            let _ = log.record(
                "config-blkid-cache",
                true,
                &format!("blkid cache written with root UUID {uuid}"),
            );
        }
    }
    Ok(())
}

/// Base configuration: hostname, timezone, locale, keyboard,
/// repo pubkey, `/sbin/init`, users, fstab, kernel cmdline.
/// Each step is logged; a failure names the file.
fn write_base_config(
    plan: &InstallPlan,
    layout: &AppliedLayout,
    cfg: &InstallConfig,
    log: &InstallLog,
) -> Result<String, String> {
    emit(&cfg.progress, ProgressEvent::Started(PHASE_CONFIG));
    let root = &layout.target_root;
    // Standard directories the installed system expects
    // (packages may already have made them; create_dir_all is
    // idempotent). `/dev` must exist for the early-boot
    // mount --move (dracinit::early) and `/proc` + `/sys` for
    // the mounts PID 1 performs after the root switch.
    for dir in [
        "etc/dracos",
        "var/log",
        "dev",
        "proc",
        "sys",
        "run",
        "root",
        "home",
        "sbin",
        "usr/share/dracpkg",
    ] {
        std::fs::create_dir_all(root.join(dir))
            .map_err(|e| format!("config-dirs: create {}: {e}", root.join(dir).display()))?;
    }
    // --- hostname ---
    write_file(
        &root.join("etc/hostname"),
        &format!("{}\n", plan.hostname),
        log,
        "config-hostname",
    )?;
    // --- timezone ---
    write_file(
        &root.join("etc/timezone"),
        &format!("{}\n", plan.timezone),
        log,
        "config-timezone",
    )?;
    let zone_file = root.join("usr/share/zoneinfo").join(&plan.timezone);
    let localtime = root.join("etc/localtime");
    if zone_file.is_file() {
        let _ = std::fs::remove_file(&localtime);
        std::os::unix::fs::symlink(format!("/usr/share/zoneinfo/{}", plan.timezone), &localtime)
            .map_err(|e| format!("config-timezone: link {}: {e}", localtime.display()))?;
        let _ = log.record(
            "config-timezone",
            true,
            &format!("/etc/localtime -> /usr/share/zoneinfo/{}", plan.timezone),
        );
    } else {
        // The Core package set does not carry tzdata yet (debt,
        // recorded in the design doc): /etc/timezone is written
        // and the missing zoneinfo file is logged, not hidden.
        let _ = log.record(
            "config-timezone",
            true,
            &format!(
                "zoneinfo for {} is not installed in the target root; /etc/localtime not linked (tzdata debt)",
                plan.timezone
            ),
        );
    }
    // --- locale + keyboard (no reader for these exists yet in
    // Core; the files are the standard Linux locations, read by
    // the login shell and console setup when they land) ---
    write_file(
        &root.join("etc/locale.conf"),
        &format!("LANG={}\n", plan.locale),
        log,
        "config-locale",
    )?;
    write_file(
        &root.join("etc/vconsole.conf"),
        &format!("KEYMAP={}\n", plan.keyboard),
        log,
        "config-keyboard",
    )?;
    // --- repo signing pubkey: the installed system verifies
    // the live Vercel repo with this key (design decision 7).
    // When the caller supplied a pubkey and the dracpkg package
    // did not already install one, copy it in.
    if let Some(pubkey) = &cfg.pubkey {
        let dest = root.join(REPO_PUBKEY_PATH.trim_start_matches('/'));
        if !dest.exists() {
            std::fs::copy(pubkey, &dest)
                .map_err(|e| format!("config-pubkey: copy {}: {e}", dest.display()))?;
            let _ = log.record(
                "config-pubkey",
                true,
                &format!("repo pubkey installed at {REPO_PUBKEY_PATH}"),
            );
        }
    }
    let _ = log.record(
        "config-repo",
        true,
        &format!("installed system will use repo {DEFAULT_INSTALLED_REPO}"),
    );
    // --- /sbin/init: PID 1. The dracinit package installs
    // /sbin/dracinit; the installer links the init name so the
    // kernel (and dracinit's own root switch) can exec it.
    let dracinit = root.join("sbin/dracinit");
    let init = root.join("sbin/init");
    if dracinit.exists() && !init.exists() && !init.is_symlink() {
        std::os::unix::fs::symlink("dracinit", &init)
            .map_err(|e| format!("config-init: link {}: {e}", init.display()))?;
        let _ = log.record("config-init", true, "/sbin/init -> dracinit");
    }
    // --- /bin/sh: the rescue shell. dracinit execs /bin/sh after a
    // failed root switch — and after the chroot the name resolves
    // inside the NEW root, where the dracsh package installs only
    // /bin/dracsh. Without the link the rescue exec fails ENOENT
    // and the shell exits at once, powering the machine off before
    // any diagnosis can run (Phase 9 M5 verify run 7: the installed
    // /bin held only dracsh, rescue exited ~180 ms after entry).
    // Linked like /sbin/init above; dracinit also falls back to
    // /bin/dracsh directly, so an older install still gets a shell.
    let dracsh = root.join("bin/dracsh");
    let sh = root.join("bin/sh");
    if dracsh.exists() && !sh.exists() && !sh.is_symlink() {
        std::os::unix::fs::symlink("dracsh", &sh)
            .map_err(|e| format!("config-sh: link {}: {e}", sh.display()))?;
        let _ = log.record("config-sh", true, "/bin/sh -> dracsh");
    }
    // --- users (dracaccount, rooted at the target) ---
    write_users(plan, root, log)?;
    // --- fstab ---
    let entries = fstab_entries_for(layout)?;
    let fstab_text = generate_fstab(&entries)?;
    let fstab_path = root.join("etc/fstab");
    if fstab_path.exists() {
        let existing = std::fs::read_to_string(&fstab_path)
            .map_err(|e| format!("config-fstab: read {}: {e}", fstab_path.display()))?;
        if !crate::fstab::is_generated(&existing) {
            return Err(
                "config-fstab: /etc/fstab already exists and was not generated by dracinstall; refusing to overwrite it".to_string(),
            );
        }
    }
    write_file(&fstab_path, &fstab_text, log, "config-fstab")?;
    // --- kernel cmdline (M4's grub.cfg reads this file) ---
    let cmdline = build_kernel_cmdline(plan, layout)?;
    write_file(
        &root.join("etc/dracos/cmdline"),
        &format!("{cmdline}\n"),
        log,
        "config-cmdline",
    )?;
    // --- blkid cache (M5): an unprivileged blkid on the
    // installed system can only resolve UUIDs through the
    // root-populated cache — see write_blkid_cache.
    write_blkid_cache(layout, &cfg.tool_dir, log)?;
    emit(&cfg.progress, ProgressEvent::Finished(PHASE_CONFIG));
    Ok(cmdline)
}

/// Create the first user + root password in the target root's
/// account database. The database must start from the layout's
/// fresh files: a pre-existing user of the same name is an
/// error (reinstall from a fresh `apply_layout` instead of
/// silently reusing an account).
fn write_users(plan: &InstallPlan, target_root: &Path, log: &InstallLog) -> Result<(), String> {
    let etc = target_root.join("etc");
    // /etc/passwd must exist for AccountDb::open; a fresh target
    // root has none, so seed the root account (locked until a
    // root password is set below).
    let passwd_path = etc.join("passwd");
    if !passwd_path.exists() {
        std::fs::write(&passwd_path, "root:x:0:0:root:/root:/bin/dracsh\n")
            .map_err(|e| format!("config-users: seed {}: {e}", passwd_path.display()))?;
        // The shadow seed gives root a shadow entry too —
        // lock_account/set_password need one.
        let shadow_path = etc.join("shadow");
        if !shadow_path.exists() {
            std::fs::write(&shadow_path, "root:!:20000:0:99999:7:::\n")
                .map_err(|e| format!("config-users: seed {}: {e}", shadow_path.display()))?;
        }
    }
    // Root must also have a shadow entry: lock_account and
    // set_password both need one, and a target whose passwd
    // came from a package may have no shadow file at all.
    let shadow_path = etc.join("shadow");
    let shadow_has_root = std::fs::read_to_string(&shadow_path)
        .map(|t| t.lines().any(|l| l.starts_with("root:")))
        .unwrap_or(false);
    if !shadow_has_root {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&shadow_path)
            .map_err(|e| format!("config-users: seed {}: {e}", shadow_path.display()))?;
        f.write_all(b"root:!:20000:0:99999:7:::\n")
            .map_err(|e| format!("config-users: seed {}: {e}", shadow_path.display()))?;
    }
    let mut db = AccountDb::open(target_root)?;
    if db.find_user(&plan.username).is_some() {
        return Err(format!(
            "config-users: user '{}' already exists in the target root",
            plan.username
        ));
    }
    if db.find_user("root").is_none() {
        return Err("config-users: target root has no root account".to_string());
    }
    let hash = hash_password(&plan.user_password)
        .map_err(|e| format!("config-users: hash user password: {e}"))?;
    db.add_user(&NewUser {
        name: plan.username.clone(),
        uid: None,
        gid: None,
        gecos: plan
            .user_full_name
            .clone()
            .unwrap_or_else(|| plan.username.clone()),
        home: format!("/home/{}", plan.username),
        shell: "/bin/dracsh".to_string(),
        system: false,
        hash: "!".to_string(),
    })?;
    db.set_password(&plan.username, &hash)?;
    // The home directory belongs to the new user. Only root can
    // chown it (the dracaccount write_one pattern): the unit
    // tests run as a non-root user on the VPS, and the real
    // installer always runs as root (apply_layout needs it for
    // mounts), so a non-root run logs the skip instead of
    // failing the install.
    let uid = db
        .find_user(&plan.username)
        .map(|u| u.uid)
        .ok_or("config-users: user vanished after add".to_string())?;
    let home = target_root.join("home").join(&plan.username);
    std::fs::create_dir_all(&home)
        .map_err(|e| format!("config-users: create {}: {e}", home.display()))?;
    if dracaccount::sys::euid() == 0 {
        dracaccount::sys::chown_path(&home, uid, uid)
            .map_err(|e| format!("config-users: chown {}: {e}", home.display()))?;
    } else {
        let _ = log.record(
            "config-users",
            true,
            &format!(
                "not running as root; /home/{} left owned by the installer (the live installer runs as root)",
                plan.username
            ),
        );
    }
    // Root password: set it when the plan carries one,
    // otherwise lock root (the first user administers via
    // dracdo).
    if plan.root_password_set {
        let root_pass = plan.root_password.as_ref().ok_or(
            "config-users: root_password_set but no root password in the plan".to_string(),
        )?;
        let root_hash = hash_password(root_pass)
            .map_err(|e| format!("config-users: hash root password: {e}"))?;
        db.set_password("root", &root_hash)?;
        let _ = log.record("config-users", true, "root password set");
    } else {
        db.lock_account("root")?;
        let _ = log.record(
            "config-users",
            true,
            "root account locked (dracdo for admin)",
        );
    }
    db.save()?;
    let _ = log.record(
        "config-users",
        true,
        &format!(
            "user '{}' (uid {uid}) created with home /home/{}",
            plan.username, plan.username
        ),
    );
    Ok(())
}

/// Install the system into a target root prepared by
/// [`crate::apply::apply_layout`]: packages for the edition,
/// then the base configuration. The install log is refreshed
/// into `<target>/var/log/dracinstall.log` at the end (the
/// copy `apply_layout` made predates this step).
///
/// On failure the error names the step; packages already
/// installed stay installed — re-running the install from the
/// same plan is the recovery (the M7 power-cut scenario).
pub fn install_system(
    plan: &InstallPlan,
    layout: &AppliedLayout,
    cfg: &InstallConfig,
    log: &InstallLog,
) -> Result<InstalledSystem, String> {
    let fail = |step: &str, detail: &str| -> String {
        let _ = log.record(step, false, detail);
        format!("{step}: {detail}")
    };
    if let Err(errs) = validate(plan) {
        return Err(fail(
            "validate",
            &format!("plan is invalid: {}", errs.join("; ")),
        ));
    }
    let _ = log.record("validate", true, "plan valid");
    let target_root = &layout.target_root;
    if layout.dry_run {
        return Err(fail(
            "install",
            "cannot install into a dry-run layout (no target tree was mounted)",
        ));
    }
    if !target_root.is_dir() {
        return Err(fail(
            "install",
            &format!("target root {} is not a directory", target_root.display()),
        ));
    }
    // Dry-run: compute and report everything (groups, cmdline,
    // fstab) without running dracpkg or writing any file.
    if cfg.dry_run {
        let groups = planned_groups(plan);
        let cmdline = build_kernel_cmdline(plan, layout).map_err(|e| fail("config-cmdline", &e))?;
        let entries = fstab_entries_for(layout).map_err(|e| fail("config-fstab", &e))?;
        let fstab_text = generate_fstab(&entries).map_err(|e| fail("config-fstab", &e))?;
        let _ = log.record(
            "dry-run",
            true,
            &format!(
                "would install groups {}; cmdline: {cmdline}",
                groups.join(", ")
            ),
        );
        let _ = log.record("dry-run", true, &format!("fstab would be:\n{fstab_text}"));
        let _ = log.record("dry-run", true, "no packages installed, no files written");
        return Ok(InstalledSystem {
            groups,
            cmdline,
            target_root: target_root.clone(),
        });
    }
    let groups = install_packages(plan, target_root, cfg, log)?;
    let cmdline = write_base_config(plan, layout, cfg, log)?;
    // Refresh the install log inside the target root — same
    // durable copy as apply (fsync file + directory), so a
    // power cut between here and the bootloader still leaves
    // the full log behind.
    let target_log = target_root.join("var/log/dracinstall.log");
    match crate::log::copy_to_target(log.path(), &target_log) {
        Ok(_) => {
            let _ = log.record(
                "log-copy",
                true,
                &format!("install log copied to {}", target_log.display()),
            );
        }
        Err(e) => {
            let _ = log.record(
                "log-copy",
                false,
                &format!("could not copy log to {}: {e}", target_log.display()),
            );
        }
    }
    Ok(InstalledSystem {
        groups,
        cmdline,
        target_root: target_root.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::AppliedPartition;
    use crate::plan::Edition;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    // The install tests share one process (fd table + forked
    // dracpkg children) and contend on the account-db lock and
    // the fake-dracpkg scripts when run in parallel (~1 in 8
    // runs fails with EWOULDBLOCK on .pwd.lock or ETXTBSY on
    // the fake script, although every test uses its own scratch
    // dir). Serialize them; the other suites stay parallel.
    // The cross-test mechanism is not yet root-caused (see
    // STATUS.md Phase 9 M3 verify run 2 triage); the TEMP-DIAG
    // dump_holders helper stays until it is.
    static INSTALL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn install_guard() -> std::sync::MutexGuard<'static, ()> {
        INSTALL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn scratch() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("p9m3-install-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A fake `blkid` for the install tests: appends one cache
    /// line per device arg to `$BLKID_FILE`, UUID looked up from
    /// the `blkid-map` file next to the script (lines `device
    /// uuid`). The test layouts all use `/dev/vda3` with root
    /// UUID `ROOT-UUID`, so the map has exactly that line.
    /// Returns the tool dir to pass as `InstallConfig::tool_dir`.
    fn fake_tools_with_blkid(dir: &Path) -> PathBuf {
        let tools = dir.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(
            tools.join("blkid"),
            "#!/bin/sh\ndir=$(dirname \"$0\")\nfor dev in \"$@\"; do uuid=$(grep \"^$dev \" \"$dir/blkid-map\" 2>/dev/null | cut -d' ' -f2); if [ -n \"$uuid\" ]; then printf '<device DEVNO=\"0x0803\" TIME=\"1700000000.000000\" UUID=\"%s\" TYPE=\"ext4\">%s</device>\\n' \"$uuid\" \"$dev\" >> \"$BLKID_FILE\"; fi; done\nexit 0\n",
        )
        .unwrap();
        std::fs::write(tools.join("blkid-map"), "/dev/vda3 ROOT-UUID\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(tools.join("blkid"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        tools
    }

    // TEMP-DIAG (remove after the flake is root-caused): scan
    // /proc for any process holding `path` open, and print
    // pid + cmdline. Used to identify who holds the account-db
    // lock / the fake script when a parallel test fails.
    fn dump_holders(path: &std::path::Path) {
        let target = match std::fs::canonicalize(path) {
            Ok(p) => p,
            Err(_) => path.to_path_buf(),
        };
        eprintln!("DIAG holders of {}:", target.display());
        let Ok(procs) = std::fs::read_dir("/proc") else {
            return;
        };
        for entry in procs.flatten() {
            let name = entry.file_name();
            let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
                continue;
            };
            let fds = match std::fs::read_dir(format!("/proc/{pid}/fd")) {
                Ok(d) => d,
                Err(_) => continue,
            };
            for fd in fds.flatten() {
                let Ok(link) = std::fs::read_link(fd.path()) else {
                    continue;
                };
                if link == target {
                    let cmd = std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                        .unwrap_or_default()
                        .replace('\0', " ");
                    let ppid = std::fs::read_to_string(format!("/proc/{pid}/status"))
                        .unwrap_or_default()
                        .lines()
                        .find(|l| l.starts_with("PPid:"))
                        .unwrap_or("")
                        .to_string();
                    eprintln!(
                        "DIAG   pid {pid} {ppid} fd {} cmd: {cmd}",
                        fd.file_name().to_string_lossy()
                    );
                }
            }
        }
        eprintln!("DIAG end holders");
    }

    fn good_plan() -> InstallPlan {
        let mut p = InstallPlan::guided("vda", 8 * 1024 * 1024 * 1024, true);
        p.user_password = "correct-horse".to_string();
        p
    }

    /// Phase 14 M1: the Desktop edition installs Core, then the
    /// TUI group, then the GUI group — in that order. Core and
    /// TUI keep their Phase 9 group lists.
    #[test]
    fn planned_groups_covers_all_editions() {
        let mut core = good_plan();
        core.edition = Edition::Core;
        assert_eq!(planned_groups(&core), vec!["drac-core"]);
        let mut tui = good_plan();
        tui.edition = Edition::Tui;
        assert_eq!(planned_groups(&tui), vec!["drac-core", "drac-tui"]);
        let mut desktop = good_plan();
        desktop.edition = Edition::Desktop;
        assert_eq!(
            planned_groups(&desktop),
            vec!["drac-core", "drac-tui", "drac-gui"]
        );
    }

    fn applied_part(
        mountpoint: Option<&str>,
        fs: Filesystem,
        encrypted: bool,
        uuid: Option<&str>,
        luks_uuid: Option<&str>,
    ) -> AppliedPartition {
        AppliedPartition {
            spec: crate::plan::PartitionSpec {
                mountpoint: mountpoint.map(|m| m.to_string()),
                fs,
                size_mib: None,
                encrypted,
                label: None,
            },
            device: "/dev/vda3".to_string(),
            raw_device: "/dev/vda3".to_string(),
            uuid: uuid.map(|u| u.to_string()),
            luks_uuid: luks_uuid.map(|u| u.to_string()),
            part_uuid: None,
            first_lba: 2048,
            last_lba: 4096,
        }
    }

    fn layout_for(parts: Vec<AppliedPartition>, target: PathBuf) -> AppliedLayout {
        AppliedLayout {
            disk: "vda".to_string(),
            table_kind: crate::apply::TableKind::Gpt,
            sector_size: 512,
            total_sectors: 16_777_216,
            target_root: target,
            dry_run: false,
            partitions: parts,
        }
    }

    #[test]
    fn cmdline_plain_root_uses_fs_uuid() {
        let plan = good_plan();
        let layout = layout_for(
            vec![
                applied_part(
                    Some("/boot/efi"),
                    Filesystem::Fat32,
                    false,
                    Some("ABCD-1234"),
                    None,
                ),
                applied_part(None, Filesystem::Swap, false, Some("SWAP-UUID"), None),
                applied_part(Some("/"), Filesystem::Ext4, false, Some("ROOT-UUID"), None),
            ],
            PathBuf::from("/mnt/x"),
        );
        assert_eq!(
            build_kernel_cmdline(&plan, &layout).unwrap(),
            "root=UUID=ROOT-UUID ro"
        );
    }

    #[test]
    fn cmdline_plain_root_falls_back_to_device_without_uuid() {
        let plan = good_plan();
        let layout = layout_for(
            vec![applied_part(
                Some("/"),
                Filesystem::Btrfs,
                false,
                None,
                None,
            )],
            PathBuf::from("/mnt/x"),
        );
        assert_eq!(
            build_kernel_cmdline(&plan, &layout).unwrap(),
            "root=/dev/vda3 ro"
        );
    }

    #[test]
    fn cmdline_encrypted_root_names_mapper_and_luks_uuid() {
        let plan = good_plan();
        let layout = layout_for(
            vec![
                applied_part(
                    Some("/boot/efi"),
                    Filesystem::Fat32,
                    false,
                    Some("ABCD-1234"),
                    None,
                ),
                applied_part(
                    Some("/boot"),
                    Filesystem::Ext4,
                    false,
                    Some("BOOT-UUID"),
                    None,
                ),
                applied_part(None, Filesystem::Swap, false, Some("SWAP-UUID"), None),
                applied_part(
                    Some("/"),
                    Filesystem::Btrfs,
                    true,
                    Some("FS-UUID"),
                    Some("LUKS-UUID"),
                ),
            ],
            PathBuf::from("/mnt/x"),
        );
        assert_eq!(
            build_kernel_cmdline(&plan, &layout).unwrap(),
            "root=/dev/mapper/dracos-root dracos.root=UUID=LUKS-UUID ro"
        );
    }

    #[test]
    fn cmdline_encrypted_root_without_luks_uuid_is_an_error() {
        let plan = good_plan();
        let layout = layout_for(
            vec![applied_part(
                Some("/"),
                Filesystem::Ext4,
                true,
                Some("FS-UUID"),
                None,
            )],
            PathBuf::from("/mnt/x"),
        );
        assert!(build_kernel_cmdline(&plan, &layout).is_err());
    }

    #[test]
    fn fstab_entries_use_mapper_for_encrypted_root() {
        let layout = layout_for(
            vec![
                applied_part(
                    Some("/boot/efi"),
                    Filesystem::Fat32,
                    false,
                    Some("ABCD-1234"),
                    None,
                ),
                applied_part(
                    Some("/"),
                    Filesystem::Btrfs,
                    true,
                    Some("FS-UUID"),
                    Some("LUKS-UUID"),
                ),
                applied_part(None, Filesystem::Swap, false, Some("SWAP-UUID"), None),
            ],
            PathBuf::from("/mnt/x"),
        );
        let entries = fstab_entries_for(&layout).unwrap();
        let text = generate_fstab(&entries).unwrap();
        assert!(text.contains("UUID=FS-UUID\t/\tbtrfs\tdefaults,compress=zstd\t1\t1"));
        assert!(text.contains("UUID=SWAP-UUID\tnone\tswap\tsw\t0\t0"));
    }

    #[test]
    fn install_dry_run_writes_nothing_but_reports_the_plan() {
        let _install_guard = install_guard();
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let plan = good_plan();
        let layout = layout_for(
            vec![
                applied_part(
                    Some("/boot/efi"),
                    Filesystem::Fat32,
                    false,
                    Some("ABCD-1234"),
                    None,
                ),
                applied_part(None, Filesystem::Swap, false, Some("SWAP-UUID"), None),
                applied_part(Some("/"), Filesystem::Ext4, false, Some("ROOT-UUID"), None),
            ],
            target.clone(),
        );
        // A fake dracpkg that must never run: dry-run must not
        // invoke it (exit 99 proves a call happened).
        let fake = dir.join("fake-dracpkg");
        std::fs::write(&fake, "#!/bin/sh\nexit 99\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let cfg = InstallConfig {
            repo: "file:///nonexistent".to_string(),
            pubkey: None,
            dracpkg_bin: fake,
            channel: "stable".to_string(),
            arch: "x86_64".to_string(),
            tool_dir: None,
            progress: None,
            dry_run: true,
        };
        let installed = install_system(&plan, &layout, &cfg, &log).unwrap();
        assert_eq!(
            installed.groups,
            vec![CORE_GROUP.to_string(), TUI_GROUP.to_string()]
        );
        assert_eq!(installed.cmdline, "root=UUID=ROOT-UUID ro");
        assert!(!target.join("etc/hostname").exists());
        assert!(!target.join("etc/fstab").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_with_fake_dracpkg_writes_config_and_users() {
        let _install_guard = install_guard();
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let plan = good_plan();
        let layout = layout_for(
            vec![
                applied_part(
                    Some("/boot/efi"),
                    Filesystem::Fat32,
                    false,
                    Some("ABCD-1234"),
                    None,
                ),
                applied_part(None, Filesystem::Swap, false, Some("SWAP-UUID"), None),
                applied_part(Some("/"), Filesystem::Ext4, false, Some("ROOT-UUID"), None),
            ],
            target.clone(),
        );
        // A recording fake dracpkg: logs its argv, exits 0. The
        // installer must call update, then group install for
        // drac-core and drac-tui (TUI edition), each with --root
        // and the state dir under the target.
        let calls = dir.join("dracpkg-calls.log");
        let fake = dir.join("fake-dracpkg");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\necho \"$@\" >> {}\nexit 0\n", calls.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let tools = fake_tools_with_blkid(&dir);
        let cfg = InstallConfig {
            repo: "file:///repo".to_string(),
            pubkey: None,
            dracpkg_bin: fake.clone(),
            channel: "stable".to_string(),
            arch: "x86_64".to_string(),
            tool_dir: Some(tools),
            progress: None,
            dry_run: false,
        };
        let installed = match install_system(&plan, &layout, &cfg, &log) {
            Ok(i) => i,
            Err(e) => {
                dump_holders(&fake);
                panic!("install_system failed: {e}");
            }
        };
        assert_eq!(
            installed.groups,
            vec![CORE_GROUP.to_string(), TUI_GROUP.to_string()]
        );
        assert_eq!(installed.cmdline, "root=UUID=ROOT-UUID ro");
        let calls_text = std::fs::read_to_string(&calls).unwrap();
        assert!(
            calls_text.contains("update --repo file:///repo"),
            "{calls_text}"
        );
        assert!(
            calls_text.contains(&format!(
                "group install drac-core --root {}",
                target.display()
            )),
            "{calls_text}"
        );
        assert!(
            calls_text.contains(&format!(
                "group install drac-tui --root {}",
                target.display()
            )),
            "{calls_text}"
        );
        assert!(
            calls_text.contains(&format!(
                "--state-dir {}",
                target.join("var/lib/dracpkg").display()
            )),
            "{calls_text}"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("etc/hostname")).unwrap(),
            "dracos\n"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("etc/timezone")).unwrap(),
            "UTC\n"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("etc/locale.conf")).unwrap(),
            "LANG=en_GB.UTF-8\n"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("etc/vconsole.conf")).unwrap(),
            "KEYMAP=us\n"
        );
        let fstab = std::fs::read_to_string(target.join("etc/fstab")).unwrap();
        assert!(fstab.contains("UUID=ROOT-UUID\t/\text4\tdefaults\t1\t1"));
        assert_eq!(
            std::fs::read_to_string(target.join("etc/dracos/cmdline")).unwrap(),
            "root=UUID=ROOT-UUID ro\n"
        );
        // The blkid cache (M5 verify runs 11–12): the installer
        // probes the layout devices as root and leaves a
        // world-readable cache so the installed user can resolve
        // the root UUID without opening the 0660 block device.
        // It lives at /etc/blkid.tab (persistent), NOT /run — run
        // 12 proved dracinit's tmpfs over /run at every boot hides
        // anything the installer leaves there — and /etc/blkid.conf
        // points blkid at it.
        let cache = std::fs::read_to_string(target.join("etc/blkid.tab")).unwrap();
        assert!(cache.contains("UUID=\"ROOT-UUID\""), "{cache}");
        assert!(cache.contains(">/dev/vda3</device>"), "{cache}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(target.join("etc/blkid.tab"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o644
            );
            assert_eq!(
                std::fs::metadata(target.join("etc/blkid.conf"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o644
            );
        }
        assert_eq!(
            std::fs::read_to_string(target.join("etc/blkid.conf")).unwrap(),
            "CACHE_FILE=/etc/blkid.tab\n"
        );
        // The first user exists and the password verifies; root
        // is locked (root_password_set is false by default).
        let db = match AccountDb::open(&target) {
            Ok(d) => d,
            Err(e) => {
                dump_holders(&target.join("etc/.pwd.lock"));
                panic!("AccountDb::open failed: {e}");
            }
        };
        let user = db.find_user("drac").expect("drac user");
        assert_eq!(user.home, "/home/drac");
        assert_eq!(user.shell, "/bin/dracsh");
        let shadow = db.find_shadow("drac").unwrap();
        assert!(dracaccount::verify_password("correct-horse", &shadow.hash).unwrap());
        assert!(dracaccount::is_locked(
            &db.find_shadow("root").unwrap().hash
        ));
        assert!(target.join("home/drac").is_dir());
        assert!(target.join("var/log/dracinstall.log").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_links_init_and_sh_when_binaries_present() {
        // Phase 9 M5 verify run 7: the installed root could not
        // exec /sbin/init (no C runtime) and the rescue shell
        // then died at once because /bin/sh did not exist in the
        // installed /bin (only dracsh). The installer links both
        // names when the binaries are present, and leaves a
        // pre-existing link alone.
        let _install_guard = install_guard();
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("sbin")).unwrap();
        std::fs::create_dir_all(target.join("bin")).unwrap();
        std::fs::write(target.join("sbin/dracinit"), b"fake dracinit").unwrap();
        std::fs::write(target.join("bin/dracsh"), b"fake dracsh").unwrap();
        let plan = good_plan();
        let layout = layout_for(
            vec![applied_part(
                Some("/"),
                Filesystem::Ext4,
                false,
                Some("ROOT-UUID"),
                None,
            )],
            target.clone(),
        );
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let fake = dir.join("fake-dracpkg");
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let tools = fake_tools_with_blkid(&dir);
        let cfg = InstallConfig {
            repo: "file:///repo".to_string(),
            pubkey: None,
            dracpkg_bin: fake.clone(),
            channel: "stable".to_string(),
            arch: "x86_64".to_string(),
            tool_dir: Some(tools),
            progress: None,
            dry_run: false,
        };
        install_system(&plan, &layout, &cfg, &log).expect("install_system failed");
        assert_eq!(
            std::fs::read_link(target.join("sbin/init")).unwrap(),
            std::path::PathBuf::from("dracinit")
        );
        assert_eq!(
            std::fs::read_link(target.join("bin/sh")).unwrap(),
            std::path::PathBuf::from("dracsh")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_with_root_password_sets_it() {
        let _install_guard = install_guard();
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let mut plan = good_plan();
        plan.root_password_set = true;
        plan.root_password = Some("root-secret-1".to_string());
        let layout = layout_for(
            vec![applied_part(
                Some("/"),
                Filesystem::Ext4,
                false,
                Some("ROOT-UUID"),
                None,
            )],
            target.clone(),
        );
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        // Non-dry-run with a no-op fake dracpkg (exits 0) so the
        // config steps actually run.
        let fake = dir.join("fake-dracpkg");
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let tools = fake_tools_with_blkid(&dir);
        let cfg = InstallConfig {
            repo: "file:///repo".to_string(),
            pubkey: None,
            dracpkg_bin: fake.clone(),
            channel: "stable".to_string(),
            arch: "x86_64".to_string(),
            tool_dir: Some(tools),
            progress: None,
            dry_run: false,
        };
        if let Err(e) = install_system(&plan, &layout, &cfg, &log) {
            dump_holders(&fake);
            panic!("install_system failed: {e}");
        }
        let db = match AccountDb::open(&target) {
            Ok(d) => d,
            Err(e) => {
                dump_holders(&target.join("etc/.pwd.lock"));
                panic!("AccountDb::open failed: {e}");
            }
        };
        let root = db.find_shadow("root").unwrap();
        assert!(!dracaccount::is_locked(&root.hash));
        assert!(dracaccount::verify_password("root-secret-1", &root.hash).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_refuses_existing_user_and_hand_edited_fstab() {
        let _install_guard = install_guard();
        let dir = scratch();
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("etc")).unwrap();
        // Pre-existing user drac in the target root.
        std::fs::write(
            target.join("etc/passwd"),
            "root:x:0:0:root:/root:/bin/dracsh\ndrac:x:1000:1000:drac:/home/drac:/bin/dracsh\n",
        )
        .unwrap();
        let plan = good_plan();
        let layout = layout_for(
            vec![applied_part(
                Some("/"),
                Filesystem::Ext4,
                false,
                Some("ROOT-UUID"),
                None,
            )],
            target.clone(),
        );
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        // Non-dry-run with a no-op fake dracpkg (exits 0) so the
        // config steps actually run and can fail.
        let fake = dir.join("fake-dracpkg");
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let tools = fake_tools_with_blkid(&dir);
        let cfg = InstallConfig {
            repo: "file:///repo".to_string(),
            pubkey: None,
            dracpkg_bin: fake,
            channel: "stable".to_string(),
            arch: "x86_64".to_string(),
            tool_dir: Some(tools),
            progress: None,
            dry_run: false,
        };
        let err = install_system(&plan, &layout, &cfg, &log).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        // Hand-edited fstab is refused too.
        std::fs::write(
            target.join("etc/passwd"),
            "root:x:0:0:root:/root:/bin/dracsh\n",
        )
        .unwrap();
        std::fs::write(
            target.join("etc/fstab"),
            "# hand-edited\n/dev/vda1 / ext4 defaults 0 1\n",
        )
        .unwrap();
        let err = install_system(&plan, &layout, &cfg, &log).unwrap_err();
        assert!(err.contains("not generated by dracinstall"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_refuses_dry_run_layout() {
        let _install_guard = install_guard();
        let dir = scratch();
        let plan = good_plan();
        let mut layout = layout_for(
            vec![applied_part(
                Some("/"),
                Filesystem::Ext4,
                false,
                Some("ROOT-UUID"),
                None,
            )],
            dir.join("target"),
        );
        layout.dry_run = true;
        let log = InstallLog::open_path(&dir.join("install.log")).unwrap();
        let cfg = InstallConfig::live("file:///nonexistent".to_string());
        let err = install_system(&plan, &layout, &cfg, &log).unwrap_err();
        assert!(err.contains("dry-run"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
