//! Network profiles — `/etc/dracnet/*.conf` (Phase 5, M2).
//!
//! One file per interface, `key = value` lines, `#` full-line comments,
//! blank lines ignored. The parser is deliberately strict: an unknown
//! key, a duplicate key, a value that does not fit the key, or a
//! combination the applier cannot honour is an error, never silently
//! ignored — a profile that says one thing and does another is worse
//! than no profile at all.
//!
//! ```text
//! # /etc/dracnet/eth0.conf — wired, DHCP
//! interface = eth0
//! mode = dhcp
//! dns = 10.0.2.3
//!
//! # /etc/dracnet/wlan0.conf — static, Wi-Fi (M5 drives the radio)
//! interface = wlan0
//! mode = static
//! address = 192.168.1.20/24
//! gateway = 192.168.1.1
//! dns = 192.168.1.1, 1.1.1.1
//! wifi-ssid = home-net
//! wifi-psk = correct-horse-battery
//! ```
//!
//! `mode = off` brings the interface down and applies nothing else.
//! `wifi-psk` is never logged. DHCP profiles must not carry `address`
//! or `gateway` — the lease supplies them, and a stray static value
//! would be silently wrong. `apply()` runs the DHCP exchange for
//! `mode = dhcp` (M4) and installs the leased address, the router as
//! default route, and the lease DNS servers (falling back to the
//! profile's `dns` list when the lease names none).

use crate::parse_cidr;
use crate::Netlink;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

/// Default profile directory in the guest image.
pub const PROFILE_DIR: &str = "/etc/dracnet";

/// How the interface gets its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dhcp,
    Static,
    Off,
}

/// One parsed profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub interface: String,
    pub mode: Mode,
    /// Required for `Static`, forbidden for `Dhcp`/`Off`.
    pub address: Option<(IpAddr, u8)>,
    /// Optional for `Static`, forbidden for `Dhcp`/`Off`.
    pub gateway: Option<IpAddr>,
    /// DNS servers, in order. At most 3.
    pub dns: Vec<IpAddr>,
    /// Wi-Fi network name (M5). 1–32 chars.
    pub wifi_ssid: Option<String>,
    /// Wi-Fi pre-shared key (M5). 8–63 chars. Never logged.
    pub wifi_psk: Option<String>,
    /// MTU override. 68–65535.
    pub mtu: Option<u32>,
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Validate an interface name: 1–15 chars, `[A-Za-z0-9_.-]`, not
/// `.` or `..` (the kernel's `IFNAMSIZ` limit is 16 including NUL).
pub fn valid_ifname(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

/// Validate a profile NAME (the file stem under `/etc/dracnet` or
/// `/etc/dracnet/vpn`): a plain stem — `[A-Za-z0-9_.-]`, not `.` or
/// `..`, no `/`, no NUL. Without this, `dracnet profile show
/// ../../../etc/dracnet/eth0` read an arbitrary `.conf` file, and
/// `dracnet vpn genconf` with the same trick printed a private key
/// (found by the M7 gate, 2026-11-26 — the CLI took the name
/// straight into `dir.join(format!("{name}.conf"))`).
pub fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\0')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

/// Resolve `dir/<name>.conf`, rejecting names that would escape
/// `dir`. Every CLI profile lookup (network and VPN) goes through
/// here — never `dir.join(format!("{name}.conf"))` directly.
pub fn profile_path(dir: &Path, name: &str) -> io::Result<PathBuf> {
    if !valid_profile_name(name) {
        return Err(err(format!("invalid profile name '{name}'")));
    }
    Ok(dir.join(format!("{name}.conf")))
}

fn parse_mode(value: &str) -> io::Result<Mode> {
    match value {
        "dhcp" => Ok(Mode::Dhcp),
        "static" => Ok(Mode::Static),
        "off" => Ok(Mode::Off),
        _ => Err(err(format!(
            "unknown mode '{value}' (want dhcp|static|off)"
        ))),
    }
}

fn parse_dns(value: &str) -> io::Result<Vec<IpAddr>> {
    let mut out = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(err("empty entry in dns list"));
        }
        let ip: IpAddr = part
            .parse()
            .map_err(|_| err(format!("invalid DNS server '{part}'")))?;
        if out.contains(&ip) {
            return Err(err(format!("duplicate DNS server '{part}'")));
        }
        out.push(ip);
    }
    if out.len() > 3 {
        return Err(err("at most 3 DNS servers"));
    }
    Ok(out)
}

/// Parse profile text. `source` names the file, for error messages.
pub fn parse_profile(text: &str, source: &str) -> io::Result<Profile> {
    let mut seen: BTreeMap<&str, String> = BTreeMap::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| err(format!("{source}:{}: line has no '=': {line}", lineno + 1)))?;
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() {
            return Err(err(format!("{source}:{}: empty key", lineno + 1)));
        }
        if value.is_empty() {
            return Err(err(format!(
                "{source}:{}: empty value for '{key}'",
                lineno + 1
            )));
        }
        if seen.insert(key, value.to_string()).is_some() {
            return Err(err(format!(
                "{source}:{}: duplicate key '{key}'",
                lineno + 1
            )));
        }
    }
    let get = |k: &str| seen.get(k).map(|s| s.as_str());
    let interface = get("interface")
        .ok_or_else(|| err(format!("{source}: missing required key 'interface'")))?;
    if !valid_ifname(interface) {
        return Err(err(format!(
            "{source}: invalid interface name '{interface}'"
        )));
    }
    let mode = match get("mode") {
        Some(v) => parse_mode(v).map_err(|e| err(format!("{source}: {e}")))?,
        None => Mode::Dhcp,
    };
    let mut prof = Profile {
        interface: interface.to_string(),
        mode,
        address: None,
        gateway: None,
        dns: Vec::new(),
        wifi_ssid: None,
        wifi_psk: None,
        mtu: None,
    };
    for (key, value) in &seen {
        match *key {
            "interface" | "mode" => {}
            "address" => {
                let cidr = parse_cidr(value)
                    .map_err(|e| err(format!("{source}: invalid address '{value}': {e}")))?;
                prof.address = Some(cidr);
            }
            "gateway" => {
                let gw: IpAddr = value
                    .parse()
                    .map_err(|_| err(format!("{source}: invalid gateway '{value}'")))?;
                prof.gateway = Some(gw);
            }
            "dns" => {
                prof.dns = parse_dns(value).map_err(|e| err(format!("{source}: {e}")))?;
            }
            "wifi-ssid" => {
                if value.len() > 32 || value.chars().any(|c| c.is_control()) {
                    return Err(err(format!(
                        "{source}: wifi-ssid must be 1–32 printable chars"
                    )));
                }
                prof.wifi_ssid = Some(value.to_string());
            }
            "wifi-psk" => {
                if value.len() < 8 || value.len() > 63 {
                    return Err(err(format!("{source}: wifi-psk must be 8–63 characters")));
                }
                prof.wifi_psk = Some(value.to_string());
            }
            "mtu" => {
                let mtu: u32 = value
                    .parse()
                    .map_err(|_| err(format!("{source}: invalid mtu '{value}'")))?;
                if !(68..=65535).contains(&mtu) {
                    return Err(err(format!("{source}: mtu {mtu} out of range 68–65535")));
                }
                prof.mtu = Some(mtu);
            }
            other => {
                return Err(err(format!("{source}: unknown key '{other}'")));
            }
        }
    }
    // Cross-field rules: a combination the applier cannot honour is an
    // error now, not a silent surprise at apply time.
    match prof.mode {
        Mode::Static => {
            if prof.address.is_none() {
                return Err(err(format!("{source}: mode=static requires 'address'")));
            }
        }
        Mode::Dhcp | Mode::Off => {
            if prof.address.is_some() || prof.gateway.is_some() {
                return Err(err(format!(
                    "{source}: address/gateway are only valid with mode=static"
                )));
            }
        }
    }
    if let (Some((addr, _)), Some(gw)) = (prof.address, prof.gateway) {
        if std::mem::discriminant(&addr) != std::mem::discriminant(&gw) {
            return Err(err(format!(
                "{source}: address and gateway must be the same family"
            )));
        }
    }
    Ok(prof)
}

/// Load one profile file.
pub fn load_profile(path: &Path) -> io::Result<Profile> {
    let text = fs::read_to_string(path)?;
    let source = path.display().to_string();
    parse_profile(&text, &source)
}

/// Load every `*.conf` in `dir`, sorted by file name. Each entry
/// carries its own parse result: one bad file must not hide the rest
/// of the directory (a `list` still shows the good profiles and
/// names the bad ones). A directory that does not exist is an empty
/// profile set, not an error — a fresh Core image ships without
/// profiles.
pub fn load_dir(dir: &Path) -> io::Result<Vec<(String, io::Result<Profile>)>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "conf") {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push((name, load_profile(&path)));
    }
    Ok(out)
}

/// Render `/etc/resolv.conf` contents for the profile's DNS servers.
pub fn render_resolv_conf(dns: &[IpAddr]) -> String {
    let mut out = String::from("# generated by dracnet — do not edit\n");
    for server in dns {
        out.push_str(&format!("nameserver {server}\n"));
    }
    out
}

/// What `apply()` did, as human-readable lines (no secrets: the PSK
/// is never included).
#[derive(Debug, Default)]
pub struct Applied {
    pub actions: Vec<String>,
    /// resolv.conf contents to write, if the profile names DNS servers.
    pub resolv_conf: Option<String>,
}

/// Prefix length for a DHCP subnet mask: the number of set bits.
/// A non-contiguous mask has no true prefix length; `count_ones`
/// is the closest usable value and the kernel accepts any 0–32.
fn mask_to_prefix(mask: Ipv4Addr) -> u8 {
    u32::from(mask).count_ones() as u8
}

/// Tear an interface's network state down completely: flush every
/// address, delete every route via the interface, bring the link
/// down. Loopback is refused — deleting 127.0.0.1 would break the
/// local system. A route or address that is already gone is not an
/// error (the goal state is "gone"). Returns the actions taken, in
/// the order they happened.
///
/// This is what makes `apply()` a real profile *switch*: an
/// interface's old addresses and routes are removed before the new
/// profile is applied, so a static→DHCP (or static→static) change
/// never leaves stale state behind.
pub fn teardown(nl: &mut Netlink, interface: &str) -> io::Result<Vec<String>> {
    let mut actions = Vec::new();
    let index = nl.link_index(interface)?;
    let link = nl
        .list_links()?
        .into_iter()
        .find(|l| l.name == interface)
        .ok_or_else(|| err(format!("no such interface '{interface}'")))?;
    if link.is_loopback() {
        return Err(err("refusing to tear down the loopback interface"));
    }
    // Addresses first: the kernel removes the connected routes for
    // them, so the route pass below only sees the routes we added
    // (default, static, VPN allowed-ips).
    for addr in nl.list_addrs(crate::sys::AF_UNSPEC)? {
        if addr.index == index as u32 {
            match nl.addr_del(interface, addr.address, addr.prefixlen) {
                Ok(()) => actions.push(format!(
                    "addr del {}/{} dev {interface}",
                    addr.address, addr.prefixlen
                )),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    for route in nl.list_routes(crate::sys::AF_UNSPEC)? {
        // Kernel-owned routes (connected, multicast ff00::/8,
        // local) are not deleted by userspace: the kernel removes
        // them when the address or interface goes away, and a
        // delete request for one fails with ESRCH. Only routes
        // userspace added (static, DHCP, VPN) are deleted here.
        if route.protocol == crate::sys::RTPROT_KERNEL {
            continue;
        }
        if route.oif == Some(index as u32) {
            let dst = route
                .dst
                .map(|d| format!("{d}/{}", route.dst_len))
                .unwrap_or_else(|| "default".to_string());
            let gw = route
                .gateway
                .map(|g| format!(" via {g}"))
                .unwrap_or_default();
            match nl.route_del(
                route.dst.map(|d| (d, route.dst_len)),
                route.gateway,
                Some(interface),
            ) {
                Ok(()) => actions.push(format!("route del {dst}{gw} dev {interface}")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    nl.link_set_up(interface, false)?;
    actions.push(format!("link {interface} down"));
    Ok(actions)
}

/// Apply a profile through netlink. Needs `CAP_NET_ADMIN` (root in
/// the guest). For `Dhcp` the exchange runs here (M4): DISCOVER →
/// OFFER → REQUEST → ACK, then the leased address, the router as
/// default route, and the lease DNS servers (falling back to the
/// profile's `dns` list when the lease names none) are installed.
///
/// Every apply starts with [`teardown`]: the interface's old
/// addresses and routes are removed first, so applying a different
/// profile to an already-configured interface is a switch, not a
/// layering. `mode = off` is teardown alone.
pub fn apply(nl: &mut Netlink, prof: &Profile) -> io::Result<Applied> {
    let mut applied = Applied::default();
    applied.actions.append(&mut teardown(nl, &prof.interface)?);
    match prof.mode {
        Mode::Off => {
            return Ok(applied);
        }
        _ => {
            nl.link_set_up(&prof.interface, true)?;
            applied.actions.push(format!("link {} up", prof.interface));
        }
    }
    if let Some(mtu) = prof.mtu {
        nl.link_set_mtu(&prof.interface, mtu)?;
        applied
            .actions
            .push(format!("link {} mtu {mtu}", prof.interface));
    }
    if prof.mode == Mode::Dhcp {
        let lease = crate::dhcp::obtain(nl, &prof.interface)?;
        let prefix = lease.subnet_mask.map(mask_to_prefix).unwrap_or(24);
        nl.addr_add(&prof.interface, IpAddr::V4(lease.address), prefix)?;
        applied.actions.push(format!(
            "dhcp {} {}/{}",
            prof.interface, lease.address, prefix
        ));
        if let Some(gw) = lease.router {
            nl.route_add(None, Some(IpAddr::V4(gw)), Some(&prof.interface), None)?;
            applied
                .actions
                .push(format!("default via {gw} dev {}", prof.interface));
        }
        let dns: Vec<IpAddr> = if lease.dns_servers.is_empty() {
            prof.dns.clone()
        } else {
            lease.dns_servers.iter().map(|v| IpAddr::V4(*v)).collect()
        };
        if !dns.is_empty() {
            applied.resolv_conf = Some(render_resolv_conf(&dns));
            applied.actions.push(format!(
                "dns: {}",
                dns.iter()
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(secs) = lease.lease_secs {
            applied.actions.push(format!("lease {secs}s"));
        }
    } else {
        if let Some((addr, prefix)) = prof.address {
            nl.addr_add(&prof.interface, addr, prefix)?;
            applied.actions.push(format!(
                "addr add {}/{} dev {}",
                addr, prefix, prof.interface
            ));
        }
        if let Some(gw) = prof.gateway {
            nl.route_add(None, Some(gw), Some(&prof.interface), None)?;
            applied
                .actions
                .push(format!("default via {gw} dev {}", prof.interface));
        }
        if !prof.dns.is_empty() {
            applied.resolv_conf = Some(render_resolv_conf(&prof.dns));
            applied.actions.push(format!(
                "dns: {}",
                prof.dns
                    .iter()
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if prof.wifi_ssid.is_some() {
        applied.actions.push(format!(
            "wifi ssid '{}' (radio driven by wpa_supplicant, M5)",
            prof.wifi_ssid.as_deref().unwrap_or_default()
        ));
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DHCP: &str = "# comment\ninterface = eth0\nmode = dhcp\ndns = 10.0.2.3\n";
    const STATIC: &str = "interface = wlan0\nmode = static\naddress = 192.168.1.20/24\ngateway = 192.168.1.1\ndns = 192.168.1.1, 1.1.1.1\nwifi-ssid = home-net\nwifi-psk = correct-horse-battery\nmtu = 1400\n";

    #[test]
    fn profile_path_rejects_traversal() {
        // M7 gate finding: an unvalidated name escaped the profile
        // directory — `../../../etc/dracnet/eth0` read the real
        // eth0.conf, and the same trick on `vpn genconf` printed a
        // private key. Every traversal spelling must fail here, so
        // no CLI lookup can ever leave its directory.
        let dir = Path::new("/etc/dracnet");
        assert_eq!(
            profile_path(dir, "eth0").unwrap(),
            PathBuf::from("/etc/dracnet/eth0.conf")
        );
        assert!(profile_path(dir, "eth0.100").is_ok());
        for bad in [
            "",
            ".",
            "..",
            "../eth0",
            "../../etc/dracnet/eth0",
            "../../../etc/dracnet/eth0",
            "vpn/test",
            "eth0;id",
            "eth0 id",
            "eth0\0x",
        ] {
            assert!(
                profile_path(dir, bad).is_err(),
                "profile_path accepted {bad:?}"
            );
            assert!(
                !valid_profile_name(bad),
                "valid_profile_name accepted {bad:?}"
            );
        }
        assert!(valid_profile_name("eth0"));
        assert!(valid_profile_name("wg-test_1"));
    }

    #[test]
    fn parse_dhcp() {
        let p = parse_profile(DHCP, "eth0.conf").unwrap();
        assert_eq!(p.interface, "eth0");
        assert_eq!(p.mode, Mode::Dhcp);
        assert_eq!(p.address, None);
        assert_eq!(p.dns, vec!["10.0.2.3".parse::<IpAddr>().unwrap()]);
    }

    #[test]
    fn parse_static_wifi() {
        let p = parse_profile(STATIC, "wlan0.conf").unwrap();
        assert_eq!(p.mode, Mode::Static);
        assert_eq!(p.address, Some(("192.168.1.20".parse().unwrap(), 24)));
        assert_eq!(p.gateway, Some("192.168.1.1".parse().unwrap()));
        assert_eq!(p.dns.len(), 2);
        assert_eq!(p.wifi_ssid.as_deref(), Some("home-net"));
        assert_eq!(p.wifi_psk.as_deref(), Some("correct-horse-battery"));
        assert_eq!(p.mtu, Some(1400));
    }

    #[test]
    fn mode_defaults_to_dhcp() {
        let p = parse_profile("interface = eth0\n", "x").unwrap();
        assert_eq!(p.mode, Mode::Dhcp);
    }

    #[test]
    fn mode_off() {
        let p = parse_profile("interface = eth0\nmode = off\n", "x").unwrap();
        assert_eq!(p.mode, Mode::Off);
    }

    #[test]
    fn reject_unknown_key() {
        assert!(parse_profile("interface = eth0\nfoo = bar\n", "x").is_err());
    }

    #[test]
    fn reject_duplicate_key() {
        assert!(parse_profile("interface = eth0\ninterface = eth1\n", "x").is_err());
    }

    #[test]
    fn reject_no_equals() {
        assert!(parse_profile("interface eth0\n", "x").is_err());
    }

    #[test]
    fn reject_empty_value() {
        assert!(parse_profile("interface =\n", "x").is_err());
    }

    #[test]
    fn reject_missing_interface() {
        assert!(parse_profile("mode = dhcp\n", "x").is_err());
    }

    #[test]
    fn reject_bad_ifname() {
        for bad in ["", "a/b", "way-too-long-interface-name", ".", ".."] {
            let text = format!("interface = {bad}\n");
            assert!(parse_profile(&text, "x").is_err(), "ifname {bad:?}");
        }
    }

    #[test]
    fn reject_static_without_address() {
        assert!(parse_profile("interface = eth0\nmode = static\n", "x").is_err());
    }

    #[test]
    fn reject_dhcp_with_address() {
        assert!(parse_profile(
            "interface = eth0\nmode = dhcp\naddress = 10.0.0.5/24\n",
            "x"
        )
        .is_err());
    }

    #[test]
    fn reject_off_with_gateway() {
        assert!(parse_profile("interface = eth0\nmode = off\ngateway = 10.0.0.1\n", "x").is_err());
    }

    #[test]
    fn reject_bad_cidr_and_prefix() {
        assert!(parse_profile(
            "interface = eth0\nmode = static\naddress = 10.0.0.5/33\n",
            "x"
        )
        .is_err());
        assert!(parse_profile(
            "interface = eth0\nmode = static\naddress = not-an-ip/24\n",
            "x"
        )
        .is_err());
    }

    #[test]
    fn reject_family_mismatch() {
        assert!(parse_profile(
            "interface = eth0\nmode = static\naddress = 10.0.0.5/24\ngateway = fd00::1\n",
            "x"
        )
        .is_err());
    }

    #[test]
    fn reject_bad_dns() {
        assert!(parse_profile("interface = eth0\ndns = 10.0.2.3, nope\n", "x").is_err());
        assert!(parse_profile("interface = eth0\ndns = 1.1.1.1, 1.1.1.1\n", "x").is_err());
        assert!(parse_profile(
            "interface = eth0\ndns = 1.1.1.1, 8.8.8.8, 9.9.9.9, 4.4.4.4\n",
            "x"
        )
        .is_err());
    }

    #[test]
    fn reject_short_psk_and_long_ssid() {
        assert!(parse_profile("interface = wlan0\nwifi-psk = short\n", "x").is_err());
        let long = "s".repeat(33);
        assert!(parse_profile(&format!("interface = wlan0\nwifi-ssid = {long}\n"), "x").is_err());
    }

    #[test]
    fn reject_bad_mtu() {
        assert!(parse_profile("interface = eth0\nmtu = 67\n", "x").is_err());
        assert!(parse_profile("interface = eth0\nmtu = 70000\n", "x").is_err());
        assert!(parse_profile("interface = eth0\nmtu = big\n", "x").is_err());
    }

    #[test]
    fn resolv_conf_render() {
        let dns: Vec<IpAddr> = vec!["10.0.2.3".parse().unwrap(), "1.1.1.1".parse().unwrap()];
        let text = render_resolv_conf(&dns);
        assert!(text.contains("nameserver 10.0.2.3\n"));
        assert!(text.contains("nameserver 1.1.1.1\n"));
        assert!(!text.contains("correct-horse"));
    }

    /// Mutating a valid profile must never panic the parser — it
    /// returns `Ok` or `Err`, nothing else.
    #[test]
    fn mutated_profiles_never_panic() {
        let mut seed: u32 = 0x9e3779b9;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for _ in 0..2000 {
            let mut bytes = STATIC.as_bytes().to_vec();
            let n = 1 + (next() % 3) as usize;
            for _ in 0..n {
                let i = (next() as usize) % bytes.len();
                bytes[i] = (next() % 256) as u8;
            }
            if let Ok(text) = std::str::from_utf8(&bytes) {
                let _ = parse_profile(text, "mutated");
            }
        }
    }

    #[test]
    fn load_dir_missing_is_empty() {
        let out = load_dir(Path::new("/nonexistent-dracnet-dir")).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn load_dir_reports_bad_file_without_hiding_good_ones() {
        let dir = std::env::temp_dir().join(format!("dracnet-profile-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("good.conf"), DHCP).unwrap();
        std::fs::write(
            dir.join("bad.conf"),
            "interface = eth0\nmode = dhcp\naddress = 1.2.3.4/24\n",
        )
        .unwrap();
        let out = load_dir(&dir).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, "bad");
        assert!(out[0].1.is_err());
        assert_eq!(out[1].0, "good");
        assert!(out[1].1.is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
