//! WireGuard VPN client — `/etc/dracnet/vpn/*.conf` (Phase 5, M6).
//!
//! One file per tunnel, `key = value` lines, `#` full-line comments,
//! blank lines ignored — the same strict parser discipline as
//! [`crate::profile`]: an unknown key, a duplicate key, a malformed
//! value, or a combination the applier cannot honour is an error,
//! never silently ignored.
//!
//! ```text
//! # /etc/dracnet/vpn/office.conf
//! interface = wg0
//! private-key = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
//! address = 10.99.0.2/24
//! peer-public-key = BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=
//! endpoint = vpn.example.com:51820
//! allowed-ips = 10.99.0.0/24, 192.168.10.0/24
//! persistent-keepalive = 25
//! dns = 10.99.0.1
//! ```
//!
//! Keys are WireGuard's base64 form: 44 characters decoding to
//! exactly 32 bytes. The private key is never printed by any CLI
//! output (`vpn show` omits it; `vpn genconf` writes the `wg
//! setconf` file, which is the one place the key must appear).
//!
//! `up` mirrors the sequence the M4 QEMU scenario proved against
//! the real kernel WireGuard: create the interface (netlink
//! `RTM_NEWLINK` with `IFLA_INFO_KIND=wireguard`), `wg setconf`
//! with the rendered config, assign the tunnel address, add one
//! route per allowed-ips entry via the interface, bring the link
//! up. `down` deletes the interface, which also drops its routes.
//! The `wg` binary comes from M3; its path is overridable with
//! `$DRACNET_WG_BIN` for tests. All of `up`/`down` need
//! `CAP_NET_ADMIN` (root in the guest).

use crate::parse_cidr;
use crate::profile::valid_ifname;
use crate::Netlink;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Default VPN profile directory in the guest image.
pub const VPN_DIR: &str = "/etc/dracnet/vpn";

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Decode standard base64 (with padding) into bytes. No external
/// crates: the alphabet is 64 entries and the input is at most a
/// 44-character key, so a small table-driven decoder is enough.
fn decode_base64(text: &str) -> io::Result<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err(err("base64 length is not a multiple of 4"));
    }
    let mut vals = Vec::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                // Padding is only legal as the last one or two
                // characters.
                if i < bytes.len() - 2 {
                    return Err(err("misplaced '=' in base64 key"));
                }
                64
            }
            _ => return Err(err(format!("invalid base64 character '{b}'"))),
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for quad in vals.chunks_exact(4) {
        if quad[2] == 64 && quad[3] == 64 {
            // `xx==`: one output byte.
            out.push((quad[0] << 2) | (quad[1] >> 4));
        } else if quad[3] == 64 {
            // `xxx=`: two output bytes.
            out.push((quad[0] << 2) | (quad[1] >> 4));
            out.push(((quad[1] & 0x0f) << 4) | (quad[2] >> 2));
        } else {
            out.push((quad[0] << 2) | (quad[1] >> 4));
            out.push(((quad[1] & 0x0f) << 4) | (quad[2] >> 2));
            out.push(((quad[2] & 0x03) << 6) | quad[3]);
        }
    }
    Ok(out)
}

/// Validate a WireGuard key: 44 base64 characters decoding to
/// exactly 32 bytes.
pub fn valid_wg_key(text: &str) -> bool {
    text.len() == 44
        && text.ends_with('=')
        && decode_base64(text).map(|b| b.len() == 32).unwrap_or(false)
}

/// One parsed VPN profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnProfile {
    pub name: String,
    pub interface: String,
    /// 44-char base64 private key. Never logged.
    pub private_key: String,
    pub address: (IpAddr, u8),
    pub peer_public_key: String,
    pub endpoint: String,
    pub endpoint_port: u16,
    pub allowed_ips: Vec<(IpAddr, u8)>,
    /// Seconds between keepalives, 0 = off. `None` = not set.
    pub persistent_keepalive: Option<u16>,
    /// DNS servers, in order. At most 3.
    pub dns: Vec<IpAddr>,
}

fn parse_endpoint(value: &str) -> io::Result<(String, u16)> {
    // Last ':' splits host from port; a bare hostname without a
    // port is an error (WireGuard needs the port).
    let (host, port) = value
        .rsplit_once(':')
        .ok_or_else(|| err(format!("endpoint '{value}' has no port (want host:port)")))?;
    if host.is_empty() {
        return Err(err("endpoint host is empty"));
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return Err(err(format!(
            "endpoint host '{host}' has invalid characters"
        )));
    }
    let port: u16 = port
        .parse()
        .map_err(|_| err(format!("endpoint port '{port}' is not 1-65535")))?;
    if port == 0 {
        return Err(err("endpoint port 0 is not usable"));
    }
    Ok((host.to_string(), port))
}

fn parse_allowed_ips(value: &str) -> io::Result<Vec<(IpAddr, u8)>> {
    let mut out = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(err("empty entry in allowed-ips list"));
        }
        let cidr =
            parse_cidr(part).map_err(|_| err(format!("invalid allowed-ips entry '{part}'")))?;
        if out.contains(&cidr) {
            return Err(err(format!("duplicate allowed-ips entry '{part}'")));
        }
        out.push(cidr);
    }
    if out.is_empty() {
        return Err(err("allowed-ips must name at least one network"));
    }
    Ok(out)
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

/// Parse VPN profile text. `name` is the profile name (file stem);
/// `source` names the file, for error messages.
pub fn parse_vpn_profile(text: &str, name: &str, source: &str) -> io::Result<VpnProfile> {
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
    let get = |key: &str| -> io::Result<&str> {
        seen.get(key)
            .map(|s| s.as_str())
            .ok_or_else(|| err(format!("{source}: missing required key '{key}'")))
    };
    let interface = get("interface")?;
    if !valid_ifname(interface) {
        return Err(err(format!("invalid interface name '{interface}'")));
    }
    let private_key = get("private-key")?;
    if !valid_wg_key(private_key) {
        return Err(err(
            "private-key is not a 44-char base64 WireGuard key (32 bytes)",
        ));
    }
    let address_raw = get("address")?;
    let address =
        parse_cidr(address_raw).map_err(|_| err(format!("invalid address '{address_raw}'")))?;
    let peer_public_key = get("peer-public-key")?;
    if !valid_wg_key(peer_public_key) {
        return Err(err(
            "peer-public-key is not a 44-char base64 WireGuard key (32 bytes)",
        ));
    }
    let (endpoint, endpoint_port) = parse_endpoint(get("endpoint")?)?;
    let allowed_ips = parse_allowed_ips(get("allowed-ips")?)?;
    let persistent_keepalive = match seen.get("persistent-keepalive") {
        Some(v) => {
            let n: u16 = v
                .parse()
                .map_err(|_| err(format!("persistent-keepalive '{v}' is not 0-65535")))?;
            Some(n)
        }
        None => None,
    };
    let dns = match seen.get("dns") {
        Some(v) => parse_dns(v)?,
        None => Vec::new(),
    };
    // Reject anything unrecognised: a typo'd key must fail loudly.
    for key in seen.keys() {
        match *key {
            "interface"
            | "private-key"
            | "address"
            | "peer-public-key"
            | "endpoint"
            | "allowed-ips"
            | "persistent-keepalive"
            | "dns" => {}
            other => {
                return Err(err(format!("{source}: unknown key '{other}'")));
            }
        }
    }
    Ok(VpnProfile {
        name: name.to_string(),
        interface: interface.to_string(),
        private_key: private_key.to_string(),
        address,
        peer_public_key: peer_public_key.to_string(),
        endpoint,
        endpoint_port,
        allowed_ips,
        persistent_keepalive,
        dns,
    })
}

/// Load one VPN profile from `path` (file stem = profile name).
pub fn load_vpn_profile(path: &Path) -> io::Result<VpnProfile> {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| err(format!("bad VPN profile path {}", path.display())))?
        .to_string();
    let text = fs::read_to_string(path)?;
    let source = path.display().to_string();
    parse_vpn_profile(&text, &name, &source)
}

/// Render the `wg setconf` config for a profile. This is the one
/// place the private key is written out — the caller writes it to
/// a 0600 file and deletes it after `wg setconf` runs.
pub fn render_wg_conf(prof: &VpnProfile) -> String {
    let mut s = String::new();
    s.push_str("# generated by dracnet vpn — do not edit by hand\n");
    s.push_str("[Interface]\n");
    s.push_str(&format!("PrivateKey = {}\n", prof.private_key));
    s.push_str("\n[Peer]\n");
    s.push_str(&format!("PublicKey = {}\n", prof.peer_public_key));
    s.push_str(&format!(
        "Endpoint = {}:{}\n",
        prof.endpoint, prof.endpoint_port
    ));
    let allowed: Vec<String> = prof
        .allowed_ips
        .iter()
        .map(|(a, len)| format!("{a}/{len}"))
        .collect();
    s.push_str(&format!("AllowedIPs = {}\n", allowed.join(", ")));
    if let Some(ka) = prof.persistent_keepalive {
        s.push_str(&format!("PersistentKeepalive = {ka}\n"));
    }
    s
}

/// Format a CIDR pair the way the CLI prints it.
fn fmt_cidr(cidr: &(IpAddr, u8)) -> String {
    format!("{}/{}", cidr.0, cidr.1)
}

/// One-line summary of a profile with the private key omitted.
pub fn describe(prof: &VpnProfile) -> String {
    let allowed: Vec<String> = prof.allowed_ips.iter().map(fmt_cidr).collect();
    let mut s = format!(
        "vpn {}: interface {} address {} peer {} endpoint {}:{} allowed-ips {}",
        prof.name,
        prof.interface,
        fmt_cidr(&prof.address),
        prof.peer_public_key,
        prof.endpoint,
        prof.endpoint_port,
        allowed.join(", ")
    );
    if let Some(ka) = prof.persistent_keepalive {
        s.push_str(&format!(" keepalive {ka}s"));
    }
    if !prof.dns.is_empty() {
        let dns: Vec<String> = prof.dns.iter().map(|d| d.to_string()).collect();
        s.push_str(&format!(" dns {}", dns.join(", ")));
    }
    s
}

/// The `wg` binary to run: `$DRACNET_WG_BIN`, else `wg`.
pub fn wg_bin() -> String {
    std::env::var("DRACNET_WG_BIN").unwrap_or_else(|_| "wg".to_string())
}

/// Run `wg` with `args`; on failure return the daemon's stderr (or
/// a plain message when it is empty) as the error.
fn run_wg(args: &[&str]) -> io::Result<String> {
    let out = Command::new(wg_bin()).args(args).output().map_err(|e| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "cannot run '{}': {e} (is wireguard-tools installed?)",
                wg_bin()
            ),
        )
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = stderr.trim();
        return Err(io::Error::new(
            io::ErrorKind::Other,
            if detail.is_empty() {
                format!("wg {} failed (exit {})", args.join(" "), out.status)
            } else {
                format!("wg {} failed: {detail}", args.join(" "))
            },
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Write the rendered config to a 0600 temp file, run `wg setconf`
/// against it, then delete the file — the private key must not
/// linger on disk after the tunnel is up.
fn setconf(interface: &str, conf: &str) -> io::Result<()> {
    let mut path = std::env::temp_dir();
    path.push(format!("dracnet-wg-{interface}.conf"));
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)?;
        use std::io::Write;
        f.write_all(conf.as_bytes())?;
    }
    let result = run_wg(&["setconf", interface, &path.to_string_lossy()]);
    let _ = fs::remove_file(&path);
    result?;
    Ok(())
}

/// Bring a tunnel up. Creates the interface when missing, applies
/// the config, assigns the tunnel address, brings the link up, then
/// adds one route per allowed-ips entry via the interface. Returns
/// the human-readable steps taken (private key excluded).
/// Idempotent: re-running `up` on an existing interface re-applies
/// the config, address (replace) and routes instead of failing —
/// a partial bring-up can be repaired by running it again.
pub fn up(nl: &mut Netlink, prof: &VpnProfile) -> io::Result<Vec<String>> {
    let mut steps = Vec::new();
    let exists = nl
        .list_links()
        .map(|links| links.iter().any(|l| l.name == prof.interface))
        .unwrap_or(false);
    if !exists {
        nl.link_add_wireguard(&prof.interface)?;
        steps.push(format!("created interface {}", prof.interface));
    }
    setconf(&prof.interface, &render_wg_conf(prof))?;
    steps.push(format!("wg setconf {}", prof.interface));
    nl.addr_add(&prof.interface, prof.address.0, prof.address.1)?;
    steps.push(format!(
        "address {} on {}",
        fmt_cidr(&prof.address),
        prof.interface
    ));
    // The link must be UP before routes are added: the kernel
    // refuses a route via a down interface with ENETDOWN.
    nl.link_set_up(&prof.interface, true)?;
    steps.push(format!("link {} up", prof.interface));
    for cidr in &prof.allowed_ips {
        nl.route_add(Some(*cidr), None, Some(&prof.interface), None)?;
        steps.push(format!("route {} dev {}", fmt_cidr(cidr), prof.interface));
    }
    Ok(steps)
}

/// Bring a tunnel down by deleting its interface (its routes go
/// with it). Errors when the interface does not exist.
pub fn down(nl: &mut Netlink, interface: &str) -> io::Result<()> {
    nl.link_del(interface)
}

/// Names of the live WireGuard interfaces (`wg show interfaces`).
/// An absent `wg` binary is not an error here — without the
/// tooling no tunnel could have been brought up by dracnet, so the
/// answer is simply "none".
pub fn list_interfaces() -> io::Result<Vec<String>> {
    match run_wg(&["show", "interfaces"]) {
        Ok(out) => Ok(out.split_whitespace().map(|s| s.to_string()).collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// `wg show` output: for one interface, or all interfaces when
/// `interface` is `None`.
pub fn status(interface: Option<&str>) -> io::Result<String> {
    match interface {
        Some(iface) => run_wg(&["show", iface]),
        None => run_wg(&["show"]),
    }
}

/// VPN profile directory: `$DRACNET_VPN_DIR`, else `/etc/dracnet/vpn`.
pub fn vpn_dir() -> PathBuf {
    std::env::var("DRACNET_VPN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(VPN_DIR))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 32 zero bytes, base64 — a valid-format key, never used for
    // real traffic.
    const ZERO_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    // 32 bytes of 0x01.
    const ONES_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

    fn sample() -> &'static str {
        "interface = wg0\n\
         private-key = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n\
         address = 10.99.0.2/24\n\
         peer-public-key = AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=\n\
         endpoint = vpn.example.com:51820\n\
         allowed-ips = 10.99.0.0/24, 192.168.10.0/24\n\
         persistent-keepalive = 25\n\
         dns = 10.99.0.1\n"
    }

    #[test]
    fn valid_keys() {
        assert!(valid_wg_key(ZERO_KEY));
        assert!(valid_wg_key(ONES_KEY));
        assert!(!valid_wg_key("short"));
        assert!(!valid_wg_key("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")); // 43, no pad
        assert!(!valid_wg_key(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="
        )); // 44 chars but decodes to 31 bytes
        assert!(!valid_wg_key(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA*="
        )); // bad char
        assert!(!valid_wg_key(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= "
        )); // trailing space
    }

    #[test]
    fn base64_decode_vectors() {
        // "Hello, world!" is SGVsbG8sIHdvcmxkIQ== ; the 32-byte zero
        // and ones keys above are the key-shape vectors.
        assert_eq!(
            decode_base64("SGVsbG8sIHdvcmxkIQ==").unwrap(),
            b"Hello, world!"
        );
        assert_eq!(decode_base64(ZERO_KEY).unwrap(), vec![0u8; 32]);
        assert_eq!(decode_base64(ONES_KEY).unwrap(), vec![1u8; 32]);
        assert!(decode_base64("aGVsbG8").is_err());
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello"); // valid: 8 chars, one pad
        assert!(decode_base64("a=VsbG8s").is_err()); // misplaced pad
    }

    #[test]
    fn parse_sample() {
        let p = parse_vpn_profile(sample(), "office", "office.conf").unwrap();
        assert_eq!(p.name, "office");
        assert_eq!(p.interface, "wg0");
        assert_eq!(p.address, (IpAddr::from([10, 99, 0, 2]), 24));
        assert_eq!(p.endpoint, "vpn.example.com");
        assert_eq!(p.endpoint_port, 51820);
        assert_eq!(p.allowed_ips.len(), 2);
        assert_eq!(p.persistent_keepalive, Some(25));
        assert_eq!(p.dns.len(), 1);
    }

    #[test]
    fn parse_rejects() {
        // Missing required key.
        let missing = sample().replace("endpoint = vpn.example.com:51820\n", "");
        assert!(parse_vpn_profile(&missing, "office", "x").is_err());
        // Bad private key.
        let badkey = sample().replace(ZERO_KEY, "not-a-key");
        assert!(parse_vpn_profile(&badkey, "office", "x").is_err());
        // Endpoint without a port.
        let noport = sample().replace("vpn.example.com:51820", "vpn.example.com");
        assert!(parse_vpn_profile(&noport, "office", "x").is_err());
        // Endpoint port out of range.
        let badport = sample().replace(":51820", ":70000");
        assert!(parse_vpn_profile(&badport, "office", "x").is_err());
        // Duplicate key.
        let dup = format!("{}dns = 1.1.1.1\n", sample());
        assert!(parse_vpn_profile(&dup, "office", "x").is_err());
        // Unknown key.
        let unk = format!("{}surprise = yes\n", sample());
        assert!(parse_vpn_profile(&unk, "office", "x").is_err());
        // Allowed-ips with a bad CIDR.
        let badcidr = sample().replace("10.99.0.0/24", "10.99.0.0/33");
        assert!(parse_vpn_profile(&badcidr, "office", "x").is_err());
        // Interface name too long.
        let badif = sample().replace("wg0", "this-name-is-far-too-long");
        assert!(parse_vpn_profile(&badif, "office", "x").is_err());
        // Empty allowed-ips.
        let empty = sample().replace(
            "allowed-ips = 10.99.0.0/24, 192.168.10.0/24",
            "allowed-ips = ",
        );
        assert!(parse_vpn_profile(&empty, "office", "x").is_err());
    }

    #[test]
    fn render_setconf_shape() {
        let p = parse_vpn_profile(sample(), "office", "office.conf").unwrap();
        let conf = render_wg_conf(&p);
        assert!(conf.contains("[Interface]\n"));
        assert!(conf.contains(&format!("PrivateKey = {ZERO_KEY}\n")));
        assert!(conf.contains("[Peer]\n"));
        assert!(conf.contains(&format!("PublicKey = {ONES_KEY}\n")));
        assert!(conf.contains("Endpoint = vpn.example.com:51820\n"));
        assert!(conf.contains("AllowedIPs = 10.99.0.0/24, 192.168.10.0/24\n"));
        assert!(conf.contains("PersistentKeepalive = 25\n"));
        // No Address line: `wg setconf` does not take one — the
        // address is assigned by dracnet over netlink.
        assert!(!conf.contains("Address"));
    }

    #[test]
    fn describe_hides_private_key() {
        let p = parse_vpn_profile(sample(), "office", "office.conf").unwrap();
        let d = describe(&p);
        assert!(!d.contains(ZERO_KEY));
        assert!(d.contains("wg0"));
        assert!(d.contains("10.99.0.2/24"));
        assert!(d.contains("vpn.example.com:51820"));
    }

    #[test]
    fn render_without_keepalive() {
        let text = sample().replace("persistent-keepalive = 25\n", "");
        let p = parse_vpn_profile(&text, "office", "office.conf").unwrap();
        assert_eq!(p.persistent_keepalive, None);
        assert!(!render_wg_conf(&p).contains("PersistentKeepalive"));
    }

    /// `list_interfaces` through `$DRACNET_WG_BIN` fakes. One test
    /// only: the env var is process-global and the tests run in
    /// parallel, so no other test may touch it while this one runs.
    #[test]
    fn list_interfaces_via_fake_wg() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("dracnet-wg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("wg");
        std::fs::write(&fake, "#!/bin/sh\necho 'wg0 dractest0'\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("DRACNET_WG_BIN", &fake);
        let listed = list_interfaces().unwrap();
        assert_eq!(listed, vec!["wg0".to_string(), "dractest0".to_string()]);
        // A wg binary that prints nothing: no interfaces.
        std::env::set_var("DRACNET_WG_BIN", "/bin/true");
        assert!(list_interfaces().unwrap().is_empty());
        // A missing wg binary is not an error — no tooling, no tunnels.
        std::env::set_var("DRACNET_WG_BIN", "/nonexistent-wg-binary");
        assert!(list_interfaces().unwrap().is_empty());
        std::env::remove_var("DRACNET_WG_BIN");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
