//! Kernel command line parsing (`/proc/cmdline`).
//!
//! Recognised keys (see `docs/PHASE2-DESIGN.md`, Phase 9 M3):
//! - `dracos.target=<name>` — boot target (default `multi-user.target`)
//! - `dracos.rescue=1`, `single`, `1` — rescue mode
//! - `dracos.log=<level>` — console log level (default INFO)
//! - `root=<device>` — root filesystem device (`/dev/vda2`,
//!   `UUID=<uuid>`, `/dev/mapper/dracos-root`). When present,
//!   PID 1 mounts it at `/newroot` and switches into it
//!   (Phase 9 M3); when absent, the initramfs itself is the root.
//!   Exception (Phase 10 M4): when the kernel already mounted
//!   that device as `/` itself — a direct disk boot with no
//!   initramfs — dracinit is the installed init already and
//!   the switch is skipped (`early::already_on_installed_root`).
//!   (all QEMU boots so far).
//! - `dracos.root=<spec>` / `cryptdevice=<spec>` — LUKS root to
//!   unlock before mounting (`UUID=<uuid>` or `/dev/<dev>`,
//!   optionally `:<mapper-name>`; default name `dracos-root`).
//! - `ro` / `rw` — mount the root read-only / read-write.

use draclog::Level;

/// Parsed boot options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOptions {
    pub target: String,
    pub rescue: bool,
    pub log_level: Level,
    /// Root device from `root=`, if the kernel command line
    /// names one.
    pub root: Option<String>,
    /// LUKS device to unlock, from `dracos.root=` or
    /// `cryptdevice=`, if the command line names one.
    pub crypt_root: Option<String>,
    /// True when the command line says `ro` (default false:
    /// the root is mounted read-write).
    pub read_only: bool,
}

impl Default for BootOptions {
    fn default() -> Self {
        BootOptions {
            target: "multi-user.target".to_string(),
            rescue: false,
            log_level: Level::Info,
            root: None,
            crypt_root: None,
            read_only: false,
        }
    }
}

/// Parse a `/proc/cmdline`-style string (space-separated tokens).
/// Unknown tokens are ignored (the kernel consumes most of them).
pub fn parse_cmdline(text: &str) -> BootOptions {
    let mut opts = BootOptions::default();
    for token in text.split_whitespace() {
        match token {
            "single" | "1" | "s" => opts.rescue = true,
            "ro" => opts.read_only = true,
            "rw" => opts.read_only = false,
            _ => {
                if let Some((key, value)) = token.split_once('=') {
                    match key {
                        "dracos.target" => opts.target = value.to_string(),
                        "dracos.rescue" => opts.rescue = value != "0",
                        "dracos.log" => {
                            if let Ok(level) = Level::parse(value) {
                                opts.log_level = level;
                            }
                        }
                        "root" => opts.root = Some(value.to_string()),
                        "dracos.root" | "cryptdevice" => opts.crypt_root = Some(value.to_string()),
                        _ => {}
                    }
                }
            }
        }
    }
    opts
}

/// Read `/proc/cmdline`. On error (e.g. host test without /proc mounted)
/// returns the default options.
pub fn read_cmdline() -> BootOptions {
    match std::fs::read_to_string("/proc/cmdline") {
        Ok(text) => parse_cmdline(&text),
        Err(_) => BootOptions::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_for_empty() {
        let o = parse_cmdline("");
        assert_eq!(o, BootOptions::default());
    }

    #[test]
    fn target_and_rescue() {
        let o = parse_cmdline("root=/dev/vda1 ro dracos.target=rescue.target dracos.log=debug");
        assert_eq!(o.target, "rescue.target");
        assert_eq!(o.log_level, Level::Debug);
        assert!(!o.rescue);
        let o2 = parse_cmdline("single quiet");
        assert!(o2.rescue);
        let o3 = parse_cmdline("dracos.rescue=0");
        assert!(!o3.rescue);
        let o4 = parse_cmdline("dracos.rescue=1");
        assert!(o4.rescue);
    }

    #[test]
    fn root_and_crypt_root() {
        let o = parse_cmdline("root=UUID=1111-2222 ro dracos.root=UUID=abcd-efgh");
        assert_eq!(o.root.as_deref(), Some("UUID=1111-2222"));
        assert_eq!(o.crypt_root.as_deref(), Some("UUID=abcd-efgh"));
        assert!(o.read_only);
        let o2 = parse_cmdline("root=/dev/mapper/dracos-root cryptdevice=UUID=abcd:dracos-root rw");
        assert_eq!(o2.root.as_deref(), Some("/dev/mapper/dracos-root"));
        assert_eq!(o2.crypt_root.as_deref(), Some("UUID=abcd:dracos-root"));
        assert!(!o2.read_only);
        // Later tokens win; unknown root forms are kept verbatim
        // (early.rs validates them).
        let o3 = parse_cmdline("root=/dev/vda1 root=/dev/vda2");
        assert_eq!(o3.root.as_deref(), Some("/dev/vda2"));
        let o4 = parse_cmdline("");
        assert_eq!(o4.root, None);
        assert_eq!(o4.crypt_root, None);
        assert!(!o4.read_only);
    }

    #[test]
    fn unknown_keys_ignored() {
        let o = parse_cmdline("console=ttyS0,115200 foo=bar dracos.log=bogus");
        assert_eq!(o.target, "multi-user.target");
        assert_eq!(o.log_level, Level::Info);
    }
}
