//! Early-boot root switch (Phase 9 M3, design decision 8).
//!
//! When the kernel command line names a root device (`root=`,
//! optionally with a LUKS volume in `dracos.root=` /
//! `cryptdevice=`), PID 1 unlocks the volume (prompting on the
//! console, 3 attempts), mounts the root at `/newroot`, moves
//! `/dev` into it, chroots, and execs `/sbin/init` there —
//! which is dracinit again, this time with
//! `DRACOS_ROOT_MOUNTED=1` set so it does not loop. When no
//! `root=` is given, the initramfs itself is the root and this
//! module does nothing (every QEMU boot so far).
//!
//! Exception (Phase 10 M4): a DIRECT disk boot — the kernel
//! mounts the installed root itself (`root=/dev/mmcblk0p2`,
//! no initramfs, as on the Pi images) and execs the installed
//! dracinit straight from it. There is then nothing to switch
//! to: dracinit IS the installed init, and the switch would
//! mount the same device a second time and chroot onto the
//! same filesystem — pointless, and it needs `blkid`, which
//! the Core rootfs does not ship. `already_on_installed_root`
//! detects that case from `/proc/mounts` and the caller skips
//! the switch (boot r4, 2026-11-30: without the skip dracinit
//! fell to the rescue shell with "run /usr/bin/blkid: No such
//! file or directory").
//!
//! The passphrase is read with terminal echo off (the
//! `draclogin` pattern), passed to `cryptsetup` on stdin, and
//! the buffer is zeroed after use. It is never logged.
//!
//! Known limitation (debt): the old initramfs root stays
//! mounted after the chroot — a real `switch_root` would pivot
//! and unmount it. The initramfs is ~35 MB, so this is
//! acceptable for Phase 9; a pivot_root implementation is
//! Phase 10+ polish. The initramfs must also *contain*
//! `cryptsetup` + `blkid` (the M5 live-media rootfs builder
//! adds them); without them an encrypted root fails closed
//! with a clear error and the rescue shell.
//!
//! The spawns below (`Command::output`, `Command::spawn`) open
//! `/dev/null` in the child before `execve` — so they fail ENOENT
//! when `/dev/null` does not exist, even though the binary does
//! (found 2026-11-28: the initramfs ships no `/dev/null` and the
//! kernel does not auto-mount devtmpfs for an initramfs boot).
//! dracinit creates the essential static nodes itself at startup
//! (`dracinit::devnodes`, before the first spawn here), so this
//! module never has to defend against a missing `/dev/null`.

use std::io::Write;
use std::os::raw::c_ulong;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::cmdline::BootOptions;
use crate::sys;

/// Marker env var set across the exec into the new root, so the
/// second dracinit does not try to switch roots again.
pub const ROOT_MOUNTED_ENV: &str = "DRACOS_ROOT_MOUNTED";

/// Default mapper name for an unlocked root volume (the same
/// name the installer uses — see `dracinstall::apply`).
pub const DEFAULT_MAPPER_NAME: &str = "dracos-root";

/// Maximum unlock attempts before the rescue shell.
pub const MAX_UNLOCK_ATTEMPTS: u32 = 3;

/// How long to wait for a device node to appear under devtmpfs.
pub const DEVICE_WAIT_SECS: u64 = 10;

/// Paths the early-boot step needs. All are injectable so host
/// tests can point at fakes.
#[derive(Debug, Clone)]
pub struct EarlyConfig {
    /// Console to prompt on (`/dev/console` on the live system).
    pub console: PathBuf,
    /// `cryptsetup` binary (in the initramfs).
    pub cryptsetup: PathBuf,
    /// `blkid` binary (in the initramfs).
    pub blkid: PathBuf,
    /// Where the new root is mounted (`/newroot`).
    pub new_root: PathBuf,
    /// Init to exec inside the new root (`/sbin/init`).
    pub init: PathBuf,
    /// Unlock attempts (default [`MAX_UNLOCK_ATTEMPTS`]).
    pub max_attempts: u32,
}

impl EarlyConfig {
    pub fn live() -> Self {
        EarlyConfig {
            console: PathBuf::from("/dev/console"),
            cryptsetup: PathBuf::from("/usr/sbin/cryptsetup"),
            blkid: PathBuf::from("/usr/bin/blkid"),
            new_root: PathBuf::from("/newroot"),
            init: PathBuf::from("/sbin/init"),
            max_attempts: MAX_UNLOCK_ATTEMPTS,
        }
    }
}

/// A parsed `dracos.root=` / `cryptdevice=` spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptDevice {
    /// LUKS UUID (`UUID=...`), when the spec names one.
    pub uuid: Option<String>,
    /// Device path (`/dev/...`), when the spec names one.
    pub device: Option<String>,
    /// Mapper name to open the volume as.
    pub name: String,
}

/// Parse a `dracos.root=` / `cryptdevice=` spec. Accepted
/// forms: `UUID=<uuid>`, `UUID=<uuid>:<name>`, `/dev/<dev>`,
/// `/dev/<dev>:<name>` (the Arch `cryptdevice=` form). The
/// name defaults to `dracos-root`. Anything else is refused —
/// a wrong unlock target must fail closed, never guessed.
pub fn parse_cryptdevice(spec: &str) -> Result<CryptDevice, String> {
    let (target, name) = match spec.split_once(':') {
        Some((t, n)) if !n.is_empty() => (t, n.to_string()),
        Some((_, "")) => {
            return Err(format!(
                "cryptdevice spec '{spec}' has an empty mapper name"
            ))
        }
        None => (spec, DEFAULT_MAPPER_NAME.to_string()),
        Some(_) => unreachable!(),
    };
    if target.is_empty() {
        return Err(format!("cryptdevice spec '{spec}' has an empty device"));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(format!("cryptdevice spec '{spec}' has a bad mapper name"));
    }
    if let Some(uuid) = target.strip_prefix("UUID=") {
        if uuid.is_empty() {
            return Err(format!("cryptdevice spec '{spec}' has an empty UUID"));
        }
        Ok(CryptDevice {
            uuid: Some(uuid.to_string()),
            device: None,
            name,
        })
    } else if let Some(dev) = target.strip_prefix("/dev/") {
        if dev.is_empty() {
            return Err(format!(
                "cryptdevice spec '{spec}' has an empty device path"
            ));
        }
        Ok(CryptDevice {
            uuid: None,
            device: Some(target.to_string()),
            name,
        })
    } else {
        Err(format!(
            "cryptdevice spec '{spec}' must be UUID=<uuid> or /dev/<device> (optionally :<name>)"
        ))
    }
}

/// Resolve a `root=` value to a device path. `UUID=<uuid>` is
/// resolved with `blkid -t UUID=<uuid> -o device`; a `/dev/`
/// path is used as-is (after waiting briefly for devtmpfs).
/// Anything else is refused.
pub fn resolve_root_device(root: &str, cfg: &EarlyConfig) -> Result<PathBuf, String> {
    if let Some(uuid) = root.strip_prefix("UUID=") {
        if uuid.is_empty() {
            return Err("root=UUID= has an empty UUID".to_string());
        }
        let out = Command::new(&cfg.blkid)
            .args(["-t", &format!("UUID={uuid}"), "-o", "device"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("run {}: {e}", cfg.blkid.display()))?;
        if !out.status.success() {
            return Err(format!("blkid found no device with UUID={uuid}"));
        }
        let dev = String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if dev.is_empty() {
            return Err(format!("blkid found no device with UUID={uuid}"));
        }
        Ok(PathBuf::from(dev))
    } else if root.starts_with("/dev/") {
        let path = PathBuf::from(root);
        wait_for_device(&path)?;
        Ok(path)
    } else {
        Err(format!("root={root} must be UUID=<uuid> or /dev/<device>"))
    }
}

/// Wait for a device node to appear (devtmpfs populates it
/// asynchronously after the kernel finds the disk).
fn wait_for_device(path: &Path) -> Result<(), String> {
    for _ in 0..(DEVICE_WAIT_SECS * 10) {
        if path.exists() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(format!(
        "device {} never appeared (waited {DEVICE_WAIT_SECS}s)",
        path.display()
    ))
}

/// Filesystem type of `device`, via `blkid -s TYPE -o value`.
fn blkid_type(device: &Path, cfg: &EarlyConfig) -> Result<String, String> {
    let out = Command::new(&cfg.blkid)
        .args(["-s", "TYPE", "-o", "value", &device.display().to_string()])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("run {}: {e}", cfg.blkid.display()))?;
    if !out.status.success() {
        return Err(format!("blkid could not read {}", device.display()));
    }
    let fstype = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if fstype.is_empty() {
        return Err(format!("blkid found no filesystem on {}", device.display()));
    }
    Ok(fstype)
}

/// Source device of the `/` mount in `/proc/mounts` text, if any.
/// `/proc/mounts` lines are `source mountpoint fstype options …`.
fn root_mount_source_from(mounts: &str) -> Option<String> {
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let source = fields.next()?;
        if fields.next() == Some("/") {
            return Some(source.to_string());
        }
    }
    None
}

/// Source device of the live `/` mount, if `/proc/mounts` is readable.
pub fn root_mount_source() -> Option<String> {
    std::fs::read_to_string("/proc/mounts")
        .ok()
        .and_then(|m| root_mount_source_from(&m))
}

/// True when two paths name the same block device (same rdev).
/// Follows symlinks, so `/dev/disk/by-uuid/…` matches its target.
fn same_block_device(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.rdev() != 0 && ma.rdev() == mb.rdev(),
        _ => false,
    }
}

/// True when `root` (a `/dev/…` path) and the `/` mount in
/// `mounts` text name the same device: the literal path, the
/// kernel's `/dev/root` alias for the device it mounted as
/// root, or a different path to the same device (rdev match).
fn installed_root_already_mounted(root: &str, mounts: &str) -> bool {
    if !root.starts_with("/dev/") {
        // UUID= (and anything else) cannot be direct-mounted by
        // the kernel, so this is an initramfs boot: switch as usual.
        return false;
    }
    let source = match root_mount_source_from(mounts) {
        Some(s) => s,
        None => return false,
    };
    if source == root || source == "/dev/root" {
        return true;
    }
    same_block_device(Path::new(&source), Path::new(root))
}

/// True when the kernel already mounted the installed root as
/// `/` — a direct disk boot (the Pi image's
/// `root=/dev/mmcblk0p2`, no initramfs). dracinit IS the
/// installed init in that case, so the caller must skip the
/// root switch. An initramfs boot has `/` from `rootfs`,
/// which is not a device, so the switch still runs there;
/// an unreadable `/proc/mounts` fails closed (no skip).
pub fn already_on_installed_root(root: &str) -> bool {
    match std::fs::read_to_string("/proc/mounts") {
        Ok(mounts) => installed_root_already_mounted(root, &mounts),
        Err(_) => false,
    }
}

/// Read one passphrase from the console with terminal echo off
/// (the `draclogin` pattern). When the console is not a tty
/// (host tests pass a file) the termios calls fail and the read
/// proceeds with echo on — the caller logs that the console
/// was not a tty. Returns `None` on EOF/error.
///
/// The prompt is written through a separate append-mode handle
/// so it cannot overwrite the input (a regular file used as a
/// test console would lose its passphrase otherwise; on the
/// real `/dev/console` — a character device — the distinction
/// does not matter).
pub fn read_passphrase(console: &Path) -> Option<String> {
    let file = std::fs::File::open(console).ok()?;
    let fd = file.as_raw_fd();
    let mut saved = sys::tcget(fd).ok();
    if let Some(ref mut t) = saved {
        t.c_lflag &= !sys::ECHO;
        let _ = sys::tcset(fd, t);
    }
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .append(true)
        .open(console)
        .ok()?;
    let _ = writer.write_all(b"dracOS unlock passphrase: ");
    let _ = writer.flush();
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    use std::io::BufRead;
    let result = reader.read_line(&mut line).ok().map(|_| line);
    if let Some(t) = saved {
        let _ = sys::tcset(fd, &t);
    }
    let _ = writer.write_all(b"\n");
    let _ = writer.flush();
    result.map(|s| s.trim_end_matches(['\r', '\n']).to_string())
}

/// Open a LUKS volume with `cryptsetup`, feeding the
/// passphrase on stdin (`--key-file -`). The passphrase buffer
/// is zeroed before returning. Returns the mapper path.
fn cryptsetup_open(
    cfg: &EarlyConfig,
    device: &Path,
    name: &str,
    passphrase: &str,
) -> Result<PathBuf, String> {
    let mut child = Command::new(&cfg.cryptsetup)
        .args([
            "open",
            &device.display().to_string(),
            name,
            "--type",
            "luks2",
            "--key-file",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("run {}: {e}", cfg.cryptsetup.display()))?;
    // Write the passphrase, then zero the buffer: the secret
    // must not linger in this process's memory.
    let mut pass_bytes = passphrase.as_bytes().to_vec();
    let mut write_err: Option<String> = None;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(&pass_bytes).and_then(|_| stdin.flush()) {
            write_err = Some(format!("write passphrase to cryptsetup: {e}"));
        }
    }
    pass_bytes.iter_mut().for_each(|b| *b = 0);
    drop(pass_bytes);
    if let Some(e) = write_err {
        let _ = child.kill();
        return Err(e);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("wait for cryptsetup: {e}"))?;
    if out.status.success() {
        Ok(PathBuf::from(format!("/dev/mapper/{name}")))
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "cryptsetup open failed for {}: {}",
            device.display(),
            err.trim()
        ))
    }
}

/// Unlock the LUKS root named by the boot options: resolve the
/// device, prompt on the console (up to `max_attempts` times),
/// open it. Returns the mapper device path.
pub fn unlock_root(opts: &BootOptions, cfg: &EarlyConfig) -> Result<PathBuf, String> {
    let spec = opts
        .crypt_root
        .as_deref()
        .ok_or("no LUKS root named on the kernel command line".to_string())?;
    let crypt = parse_cryptdevice(spec)?;
    let device = match (&crypt.uuid, &crypt.device) {
        (Some(uuid), _) => resolve_root_device(&format!("UUID={uuid}"), cfg)?,
        (None, Some(dev)) => {
            let path = PathBuf::from(dev);
            wait_for_device(&path)?;
            path
        }
        (None, None) => return Err("cryptdevice spec names no device".to_string()),
    };
    for attempt in 1..=cfg.max_attempts {
        let Some(pass) = read_passphrase(&cfg.console) else {
            return Err("could not read the unlock passphrase from the console".to_string());
        };
        if pass.is_empty() {
            return Err("empty unlock passphrase".to_string());
        }
        match cryptsetup_open(cfg, &device, &crypt.name, &pass) {
            Ok(mapper) => return Ok(mapper),
            Err(e) => {
                if attempt == cfg.max_attempts {
                    return Err(format!("unlock failed after {attempt} attempt(s): {e}"));
                }
                // Tell the operator, then try again. The error
                // itself is not printed: cryptsetup's stderr may
                // echo the device, not the secret, but the
                // retry message stays minimal on purpose.
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .write(true)
                    .append(true)
                    .open(&cfg.console)
                {
                    let _ = f.write_all(
                        format!(
                            "wrong passphrase (attempt {attempt} of {})\n",
                            cfg.max_attempts
                        )
                        .as_bytes(),
                    );
                    let _ = f.flush();
                }
            }
        }
    }
    Err("unlock failed".to_string())
}

/// Switch into the installed root and exec its init. On success
/// this function never returns (the `execve` replaces PID 1);
/// `Ok(())` is unreachable in practice and only exists so the
/// caller can distinguish a failed exec from a successful one.
/// On failure returns `Err` and the caller drops to the rescue
/// shell — a system that cannot mount its root must never
/// continue booting from the wrong root.
pub fn setup_root(opts: &BootOptions, cfg: &EarlyConfig) -> Result<(), String> {
    let root = opts
        .root
        .as_deref()
        .ok_or("no root= on the kernel command line".to_string())?;
    // Encrypted root: unlock first; the mapper device is then
    // the root (root= names it, per the installer's cmdline).
    if opts.crypt_root.is_some() {
        let mapper = unlock_root(opts, cfg)?;
        let mapper_str = mapper.display().to_string();
        if root != mapper_str && !root.starts_with("UUID=") {
            return Err(format!(
                "root={root} does not name the unlocked volume {mapper_str}"
            ));
        }
    }
    let device = resolve_root_device(root, cfg)?;
    let fstype = blkid_type(&device, cfg)?;
    std::fs::create_dir_all(&cfg.new_root)
        .map_err(|e| format!("create {}: {e}", cfg.new_root.display()))?;
    // c_ulong, not u64: on i686 c_ulong is u32 and do_mount takes
    // c_ulong, so a hardcoded u64 fails to compile there (M1).
    let mut flags: c_ulong = 0;
    if opts.read_only {
        flags |= sys::MS_RDONLY;
    }
    sys::do_mount(
        &device.display().to_string(),
        &cfg.new_root.display().to_string(),
        &fstype,
        flags,
    )
    .map_err(|e| {
        format!(
            "mount {} on {}: {e}",
            device.display(),
            cfg.new_root.display()
        )
    })?;
    // The new init needs a console: move the initramfs /dev
    // (devtmpfs, with console/null/pts) into the new root.
    let new_dev = cfg.new_root.join("dev");
    std::fs::create_dir_all(&new_dev).map_err(|e| format!("create {}: {e}", new_dev.display()))?;
    sys::do_mount_move("/dev", &new_dev.display().to_string())
        .map_err(|e| format!("move /dev to {}: {e}", new_dev.display()))?;
    sys::do_chroot(&cfg.new_root.display().to_string())
        .map_err(|e| format!("chroot {}: {e}", cfg.new_root.display()))?;
    sys::do_chdir("/").map_err(|e| format!("chdir / after chroot: {e}"))?;
    let mut env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    env.push(format!("{ROOT_MOUNTED_ENV}=1"));
    sys::do_execve(
        &cfg.init.display().to_string(),
        &["dracinit".to_string()],
        &env,
    )
    .map_err(|e| format!("exec {}: {e}", cfg.init.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cfg() -> EarlyConfig {
        EarlyConfig {
            console: PathBuf::from("/dev/null"),
            cryptsetup: PathBuf::from("/bin/false"),
            blkid: PathBuf::from("/bin/false"),
            new_root: PathBuf::from("/tmp/p9m3-newroot"),
            init: PathBuf::from("/sbin/init"),
            max_attempts: 3,
        }
    }

    #[test]
    fn cryptdevice_forms() {
        assert_eq!(
            parse_cryptdevice("UUID=abcd-1234").unwrap(),
            CryptDevice {
                uuid: Some("abcd-1234".to_string()),
                device: None,
                name: "dracos-root".to_string(),
            }
        );
        assert_eq!(
            parse_cryptdevice("UUID=abcd-1234:cryptroot").unwrap(),
            CryptDevice {
                uuid: Some("abcd-1234".to_string()),
                device: None,
                name: "cryptroot".to_string(),
            }
        );
        assert_eq!(
            parse_cryptdevice("/dev/vda3").unwrap(),
            CryptDevice {
                uuid: None,
                device: Some("/dev/vda3".to_string()),
                name: "dracos-root".to_string(),
            }
        );
        assert_eq!(
            parse_cryptdevice("/dev/nvme0n1p2:root").unwrap().name,
            "root"
        );
    }

    #[test]
    fn cryptdevice_rejects_bad_specs() {
        assert!(parse_cryptdevice("").is_err());
        assert!(parse_cryptdevice("UUID=").is_err());
        assert!(parse_cryptdevice("UUID=abcd:").is_err());
        assert!(parse_cryptdevice("vda3").is_err()); // no /dev/ prefix
        assert!(parse_cryptdevice("/dev/").is_err());
        assert!(parse_cryptdevice("UUID=abcd:../evil").is_err());
        assert!(parse_cryptdevice("UUID=abcd:a/b").is_err());
    }

    #[test]
    fn resolve_root_rejects_bare_names() {
        let cfg = test_cfg();
        assert!(resolve_root_device("vda2", &cfg).is_err());
        assert!(resolve_root_device("UUID=", &cfg).is_err());
    }

    #[test]
    fn resolve_root_uuid_uses_blkid_output() {
        // A fake blkid that prints the device for the requested
        // UUID: proves the -t UUID=… -o device invocation.
        let dir = std::env::temp_dir().join(format!("p9m3-blkid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("blkid");
        std::fs::write(
            &fake,
            "#!/bin/sh\nif [ \"$1\" = \"-t\" ] && [ \"$2\" = \"UUID=abcd-1234\" ]; then echo /dev/vda3; exit 0; fi\necho \"unexpected args: $@\" >&2\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut cfg = test_cfg();
        cfg.blkid = fake;
        assert_eq!(
            resolve_root_device("UUID=abcd-1234", &cfg).unwrap(),
            PathBuf::from("/dev/vda3")
        );
        assert!(resolve_root_device("UUID=other-uuid", &cfg).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unlock_with_fake_cryptsetup_and_console() {
        // End-to-end of the unlock path with fakes: the console
        // is a file holding the passphrase, cryptsetup is a
        // script that checks the stdin passphrase and creates
        // the mapper node marker. The LUKS device is a plain
        // file (no wait needed — resolve only waits for /dev/
        // paths; a UUID path goes through the fake blkid).
        let dir = std::env::temp_dir().join(format!("p9m3-unlock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let console = dir.join("console");
        std::fs::write(&console, "correct-horse\n").unwrap();
        let fake_crypt = dir.join("cryptsetup");
        std::fs::write(
            &fake_crypt,
            "#!/bin/sh\nread -r pass || true\nif [ \"$pass\" = \"correct-horse\" ] && [ \"$1\" = \"open\" ] && [ \"$3\" = \"dracos-root\" ]; then exit 0; fi\nexit 1\n",
        )
        .unwrap();
        let fake_blkid = dir.join("blkid");
        std::fs::write(
            &fake_blkid,
            "#!/bin/sh\nif [ \"$1\" = \"-t\" ]; then echo /dev/vda3; exit 0; fi\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [&fake_crypt, &fake_blkid] {
                std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let mut cfg = test_cfg();
        cfg.console = console;
        cfg.cryptsetup = fake_crypt;
        cfg.blkid = fake_blkid;
        let mut opts = BootOptions::default();
        opts.crypt_root = Some("UUID=abcd-1234".to_string());
        let mapper = unlock_root(&opts, &cfg).unwrap();
        assert_eq!(mapper, PathBuf::from("/dev/mapper/dracos-root"));
        // A wrong passphrase fails after the attempts are spent
        // (max_attempts 1 here so the test stays fast — the
        // console file only holds one line; a second read hits
        // EOF and errors out).
        let console2 = dir.join("console2");
        std::fs::write(&console2, "wrong-pass\n").unwrap();
        cfg.console = console2;
        cfg.max_attempts = 1;
        let err = unlock_root(&opts, &cfg).unwrap_err();
        assert!(err.contains("unlock failed after 1 attempt"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_passphrase_from_a_file() {
        let dir = std::env::temp_dir().join(format!("p9m3-pass-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let console = dir.join("console");
        std::fs::write(&console, "s3cret-phrase\n").unwrap();
        assert_eq!(read_passphrase(&console).as_deref(), Some("s3cret-phrase"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setup_root_without_root_is_an_error() {
        let cfg = test_cfg();
        let opts = BootOptions::default();
        assert!(setup_root(&opts, &cfg).is_err());
    }

    #[test]
    fn root_mount_source_parses_proc_mounts() {
        // Direct disk boot: / is the device the kernel mounted.
        let mounts = "/dev/root / ext4 rw,relatime 0 0\n\
                      proc /proc proc rw 0 0\n";
        assert_eq!(root_mount_source_from(mounts).as_deref(), Some("/dev/root"));
        let mounts2 = "/dev/mmcblk0p2 / ext4 rw,relatime 0 0\nproc /proc proc rw 0 0\n";
        assert_eq!(
            root_mount_source_from(mounts2).as_deref(),
            Some("/dev/mmcblk0p2")
        );
        // Initramfs boot: / is rootfs, not a device.
        let mounts3 = "rootfs / rootfs rw 0 0\nproc /proc proc rw 0 0\n";
        assert_eq!(root_mount_source_from(mounts3).as_deref(), Some("rootfs"));
        assert_eq!(root_mount_source_from("proc /proc proc rw 0 0\n"), None);
        assert_eq!(root_mount_source_from(""), None);
    }

    #[test]
    fn already_on_root_direct_disk_boot() {
        // Pi image: kernel mounted /dev/mmcblk0p2 itself, so the
        // switch must be skipped — both the literal source and
        // the kernel's /dev/root alias for it.
        let mounts = "/dev/mmcblk0p2 / ext4 rw,relatime 0 0\nproc /proc proc rw 0 0\n";
        assert!(installed_root_already_mounted("/dev/mmcblk0p2", mounts));
        let mounts_alias = "/dev/root / ext4 rw,relatime 0 0\n";
        assert!(installed_root_already_mounted(
            "/dev/mmcblk0p2",
            mounts_alias
        ));
        // Same device through a different path (rdev match):
        // /dev/null is a device node, so it stands in for a
        // disk device without needing one on the host.
        let mounts_rdev = "/dev/null / ext4 rw 0 0\n";
        assert!(installed_root_already_mounted("/dev/null", mounts_rdev));
        assert!(!installed_root_already_mounted("/dev/zero", mounts_rdev));
    }

    #[test]
    fn already_on_root_initramfs_boot_switches() {
        // Initramfs boot: / is rootfs, not a device — the switch
        // must still run, even with a root= device on the cmdline.
        let mounts = "rootfs / rootfs rw 0 0\nproc /proc proc rw 0 0\n";
        assert!(!installed_root_already_mounted("/dev/vda2", mounts));
        // A different device mounted as / is not the root= device.
        let mounts_other = "/dev/sda1 / ext4 rw 0 0\n";
        assert!(!installed_root_already_mounted("/dev/sda2", mounts_other));
        // UUID= roots can never be direct-mounted by the kernel.
        let mounts_dev = "/dev/root / ext4 rw 0 0\n";
        assert!(!installed_root_already_mounted(
            "UUID=abcd-1234",
            mounts_dev
        ));
        // No / entry at all fails closed (no skip).
        assert!(!installed_root_already_mounted(
            "/dev/vda2",
            "proc /proc proc rw 0 0\n"
        ));
    }
}
