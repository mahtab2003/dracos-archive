//! Kernel command line parsing (`/proc/cmdline`).
//!
//! Recognised keys (see `docs/PHASE2-DESIGN.md`):
//! - `dracos.target=<name>` — boot target (default `multi-user.target`)
//! - `dracos.rescue=1`, `single`, `1` — rescue mode
//! - `dracos.log=<level>` — console log level (default INFO)

use draclog::Level;

/// Parsed boot options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootOptions {
    pub target: String,
    pub rescue: bool,
    pub log_level: Level,
}

impl Default for BootOptions {
    fn default() -> Self {
        BootOptions {
            target: "multi-user.target".to_string(),
            rescue: false,
            log_level: Level::Info,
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
    fn unknown_keys_ignored() {
        let o = parse_cmdline("console=ttyS0,115200 foo=bar dracos.log=bogus");
        assert_eq!(o.target, "multi-user.target");
        assert_eq!(o.log_level, Level::Info);
    }
}
