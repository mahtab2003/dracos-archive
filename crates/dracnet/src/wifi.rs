//! Wi-Fi — wpa_supplicant backend (Phase 5, M5).
//!
//! Three pieces, all without a radio in QEMU (the design doc's M5
//! scope): (1) `WifiNetwork` profiles and rendering of
//! `wpa_supplicant.conf` — WPA2-PSK passphrases are never stored or
//! rendered; the 256-bit PSK is derived with PBKDF2-HMAC-SHA1
//! ([`crypto`]) and only the hex PSK reaches the config file.
//! (2) The wpa_supplicant control-interface client (`WpaCtrl`) over
//! a Unix datagram socket: `PING`, `STATUS`, `SCAN`/`SCAN_RESULTS`,
//! `LIST_NETWORKS`, `ADD_NETWORK`/`SET_NETWORK`/`ENABLE_NETWORK`
//! and friends. (3) `connect()` — the add/set/enable flow a profile
//! apply drives once a radio exists.
//!
//! What this milestone deliberately does NOT do: associate with a
//! real access point (no radio in QEMU — the live radio test is
//! owner-side debt, plan §12.5), WPA3-SAE / OWE (the internal-TLS
//! wpa_supplicant build cannot link them — Phase 5 debt, design
//! doc M3), or WEP profiles (rendering refuses them; WEP appears
//! only in scan-result classification).

use crate::crypto;
use crate::profile::Profile;
use std::collections::BTreeMap;
use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default wpa_supplicant control-interface directory in the guest.
pub const WPA_CTRL_DIR: &str = "/var/run/wpa_supplicant";

/// wpa_supplicant control replies fit in its 4096-byte reply buffer.
const CTRL_REPLY_MAX: usize = 4096;

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Wi-Fi security as seen in a scan or configured in a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiSecurity {
    Open,
    Wep,
    WpaPsk,
    Wpa2Psk,
    Wpa3Sae,
    Owe,
    Wpa2Eap,
}

impl WifiSecurity {
    /// Short label used in scan output.
    pub fn label(self) -> &'static str {
        match self {
            WifiSecurity::Open => "open",
            WifiSecurity::Wep => "wep",
            WifiSecurity::WpaPsk => "wpa-psk",
            WifiSecurity::Wpa2Psk => "wpa2-psk",
            WifiSecurity::Wpa3Sae => "wpa3-sae",
            WifiSecurity::Owe => "owe",
            WifiSecurity::Wpa2Eap => "wpa2-eap",
        }
    }
}

/// One Wi-Fi network to configure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    /// 1–32 bytes, no control characters.
    pub ssid: String,
    pub security: WifiSecurity,
    /// WPA2-PSK passphrase, 8–63 chars. Never logged, never rendered
    /// — the config carries the derived hex PSK instead.
    pub passphrase: Option<String>,
    /// EAP identity (WPA2-EAP only).
    pub identity: Option<String>,
    /// EAP password (WPA2-EAP only). Never logged.
    pub eap_password: Option<String>,
    /// EAP method: `TLS`, `PEAP` or `TTLS` (WPA2-EAP only).
    pub eap_method: Option<String>,
}

fn valid_ssid(ssid: &str) -> bool {
    !ssid.is_empty() && ssid.len() <= 32 && !ssid.chars().any(|c| c.is_control())
}

impl WifiNetwork {
    /// Open network (no authentication).
    pub fn open(ssid: &str) -> io::Result<Self> {
        if !valid_ssid(ssid) {
            return Err(err("ssid must be 1–32 printable chars"));
        }
        Ok(WifiNetwork {
            ssid: ssid.to_string(),
            security: WifiSecurity::Open,
            passphrase: None,
            identity: None,
            eap_password: None,
            eap_method: None,
        })
    }

    /// WPA2-Personal network. The passphrase is validated (8–63
    /// chars) but never stored in a rendered config.
    pub fn psk(ssid: &str, passphrase: &str) -> io::Result<Self> {
        if !valid_ssid(ssid) {
            return Err(err("ssid must be 1–32 printable chars"));
        }
        if passphrase.len() < 8 || passphrase.len() > 63 {
            return Err(err("wifi passphrase must be 8–63 characters"));
        }
        Ok(WifiNetwork {
            ssid: ssid.to_string(),
            security: WifiSecurity::Wpa2Psk,
            passphrase: Some(passphrase.to_string()),
            identity: None,
            eap_password: None,
            eap_method: None,
        })
    }

    /// WPA2-Enterprise network (EAP-TLS/PEAP/TTLS — the methods the
    /// internal-TLS wpa_supplicant build supports).
    pub fn eap(ssid: &str, method: &str, identity: &str, password: &str) -> io::Result<Self> {
        if !valid_ssid(ssid) {
            return Err(err("ssid must be 1–32 printable chars"));
        }
        match method {
            "TLS" | "PEAP" | "TTLS" => {}
            _ => return Err(err("eap method must be TLS, PEAP or TTLS")),
        }
        if identity.is_empty() || identity.chars().any(|c| c.is_control()) {
            return Err(err("eap identity must be non-empty printable text"));
        }
        if password.is_empty() {
            return Err(err("eap password must be non-empty"));
        }
        Ok(WifiNetwork {
            ssid: ssid.to_string(),
            security: WifiSecurity::Wpa2Eap,
            passphrase: None,
            identity: Some(identity.to_string()),
            eap_password: Some(password.to_string()),
            eap_method: Some(method.to_string()),
        })
    }

    /// The 256-bit PSK as 64 hex chars, derived from the passphrase
    /// and SSID (PBKDF2-HMAC-SHA1, 4096 iterations). WPA2-PSK only.
    pub fn psk_hex(&self) -> io::Result<String> {
        let pass = self
            .passphrase
            .as_ref()
            .ok_or_else(|| err("psk_hex needs a passphrase (network is not WPA2-PSK)"))?;
        Ok(crypto::to_hex(&crypto::pbkdf2_hmac_sha1(
            pass.as_bytes(),
            self.ssid.as_bytes(),
            4096,
            32,
        )))
    }
}

/// Build a `WifiNetwork` from a dracnet profile. `None` when the
/// profile names no Wi-Fi network. Profiles carry only SSID + PSK,
/// so the result is always `Open` or `Wpa2Psk`.
pub fn from_profile(prof: &Profile) -> Option<io::Result<WifiNetwork>> {
    let ssid = prof.wifi_ssid.as_ref()?;
    Some(match &prof.wifi_psk {
        Some(pass) => WifiNetwork::psk(ssid, pass),
        None => WifiNetwork::open(ssid),
    })
}

/// Quote a string for a wpa_supplicant.conf value: `"` and `\` are
/// backslash-escaped; control characters are rejected (a newline
/// in an SSID would break the config file's line structure).
pub fn quote_config_string(value: &str) -> io::Result<String> {
    if value.chars().any(|c| c.is_control()) {
        return Err(err("config string contains a control character"));
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Ok(out)
}

/// Render one `network={...}` block. The PSK is the derived hex
/// value — the passphrase never appears. WEP / WPA-PSK / WPA3-SAE /
/// OWE cannot be rendered from a profile (no WEP key field, and
/// SAE/OWE need a crypto backend this build does not have); that is
/// an error, not a silent downgrade.
pub fn render_network_block(net: &WifiNetwork) -> io::Result<String> {
    let mut out = String::from("network={\n");
    out.push_str(&format!("\tssid={}\n", quote_config_string(&net.ssid)?));
    match net.security {
        WifiSecurity::Open => {
            out.push_str("\tkey_mgmt=NONE\n");
        }
        WifiSecurity::Wpa2Psk => {
            out.push_str("\tkey_mgmt=WPA-PSK\n");
            out.push_str(&format!("\tpsk={}\n", net.psk_hex()?));
        }
        WifiSecurity::Wpa2Eap => {
            out.push_str("\tkey_mgmt=WPA-EAP\n");
            let method = net.eap_method.as_deref().unwrap_or("PEAP");
            out.push_str(&format!("\teap={method}\n"));
            if let Some(id) = &net.identity {
                out.push_str(&format!("\tidentity={}\n", quote_config_string(id)?));
            }
            if let Some(pw) = &net.eap_password {
                out.push_str(&format!("\tpassword={}\n", quote_config_string(pw)?));
            }
        }
        other => {
            return Err(err(format!(
                "cannot render a {} network from a profile",
                other.label()
            )));
        }
    }
    out.push_str("}\n");
    Ok(out)
}

/// Render a whole `wpa_supplicant.conf` for `networks`.
/// `ctrl_interface` is the directory wpa_supplicant creates its
/// per-interface control sockets in.
pub fn render_wpa_supplicant_conf(
    networks: &[WifiNetwork],
    ctrl_interface: &str,
) -> io::Result<String> {
    if networks.is_empty() {
        return Err(err("no Wi-Fi networks to render"));
    }
    let mut out = String::from("# generated by dracnet — do not edit\n");
    out.push_str(&format!("ctrl_interface={ctrl_interface}\n"));
    out.push_str("update_config=1\n");
    for net in networks {
        out.push('\n');
        out.push_str(&render_network_block(net)?);
    }
    Ok(out)
}

/// One access point from `SCAN_RESULTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub bssid: [u8; 6],
    pub freq_mhz: u32,
    /// Received signal strength, dBm (negative).
    pub signal_dbm: i32,
    /// Raw bracket groups, e.g. `WPA2-PSK-CCMP`, `ESS`.
    pub flags: Vec<String>,
    pub ssid: String,
}

impl ScanResult {
    /// Security class from the flags groups.
    pub fn security(&self) -> WifiSecurity {
        let has = |want: &str| self.flags.iter().any(|f| f.contains(want));
        if has("SAE") {
            WifiSecurity::Wpa3Sae
        } else if has("OWE") {
            WifiSecurity::Owe
        } else if has("WPA2-PSK") {
            WifiSecurity::Wpa2Psk
        } else if has("WPA-PSK") {
            WifiSecurity::WpaPsk
        } else if has("WPA2-EAP") || has("WPA-EAP") {
            WifiSecurity::Wpa2Eap
        } else if has("WEP") {
            WifiSecurity::Wep
        } else {
            WifiSecurity::Open
        }
    }

    pub fn bssid_string(&self) -> String {
        self.bssid
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

fn parse_bssid(text: &str) -> io::Result<[u8; 6]> {
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() != 6 {
        return Err(err(format!("bad BSSID '{text}'")));
    }
    let mut out = [0u8; 6];
    for (i, p) in parts.iter().enumerate() {
        if p.len() != 2 {
            return Err(err(format!("bad BSSID '{text}'")));
        }
        out[i] = u8::from_str_radix(p, 16).map_err(|_| err(format!("bad BSSID '{text}'")))?;
    }
    Ok(out)
}

fn parse_flags(text: &str) -> io::Result<Vec<String>> {
    let mut flags = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if !rest.starts_with('[') {
            return Err(err(format!("bad scan flags '{text}'")));
        }
        let end = rest
            .find(']')
            .ok_or_else(|| err(format!("bad scan flags '{text}'")))?;
        flags.push(rest[1..end].to_string());
        rest = &rest[end + 1..];
    }
    Ok(flags)
}

/// Parse `SCAN_RESULTS` output: the header line
/// `bssid / frequency / signal level / flags / ssid`, then one
/// tab-separated row per access point. A malformed row is an error —
/// a scan that silently drops an AP is worse than a failed scan.
pub fn parse_scan_results(text: &str) -> io::Result<Vec<ScanResult>> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or_else(|| err("empty SCAN_RESULTS reply"))?;
    if header != "bssid / frequency / signal level / flags / ssid" {
        return Err(err(format!("unexpected SCAN_RESULTS header: {header}")));
    }
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.splitn(5, '\t');
        let bssid = fields.next().unwrap_or("");
        let freq = fields.next().unwrap_or("");
        let signal = fields.next().unwrap_or("");
        let flags = fields.next().unwrap_or("");
        let ssid = match fields.next() {
            Some(s) => s,
            None => return Err(err(format!("scan row has fewer than 5 fields: {line}"))),
        };
        out.push(ScanResult {
            bssid: parse_bssid(bssid)?,
            freq_mhz: freq
                .parse()
                .map_err(|_| err(format!("bad frequency '{freq}'")))?,
            signal_dbm: signal
                .parse()
                .map_err(|_| err(format!("bad signal level '{signal}'")))?,
            flags: parse_flags(flags)?,
            ssid: ssid.to_string(),
        });
    }
    Ok(out)
}

/// One configured network from `LIST_NETWORKS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredNetwork {
    pub id: u32,
    pub ssid: String,
    /// `any` when no BSSID is pinned, else the BSSID string.
    pub bssid: String,
    pub flags: String,
}

/// Parse `LIST_NETWORKS` output: header
/// `network id / ssid / bssid / flags`, then one tab-separated row
/// per network. The SSID is unquoted when wpa_supplicant quoted it.
pub fn parse_list_networks(text: &str) -> io::Result<Vec<ConfiguredNetwork>> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or_else(|| err("empty LIST_NETWORKS reply"))?;
    if header != "network id / ssid / bssid / flags" {
        return Err(err(format!("unexpected LIST_NETWORKS header: {header}")));
    }
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 4 {
            return Err(err(format!(
                "network row has {} fields, want 4: {line}",
                fields.len()
            )));
        }
        let id: u32 = fields[0]
            .parse()
            .map_err(|_| err(format!("bad network id '{}'", fields[0])))?;
        let mut ssid = fields[1].to_string();
        if ssid.len() >= 2 && ssid.starts_with('"') && ssid.ends_with('"') {
            ssid = ssid[1..ssid.len() - 1].to_string();
        }
        out.push(ConfiguredNetwork {
            id,
            ssid,
            bssid: fields[2].to_string(),
            flags: fields[3].to_string(),
        });
    }
    Ok(out)
}

/// `STATUS` reply: ordered `key=value` lines.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub fields: Vec<(String, String)>,
}

impl Status {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// `wpa_state`, e.g. `COMPLETED`, `SCANNING`, `DISCONNECTED`.
    pub fn wpa_state(&self) -> Option<&str> {
        self.get("wpa_state")
    }

    pub fn ssid(&self) -> Option<&str> {
        self.get("ssid")
    }
}

/// Parse a `STATUS` reply. Every non-empty line must be
/// `key=value`; anything else is a protocol error.
pub fn parse_status(text: &str) -> io::Result<Status> {
    let mut fields = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| err(format!("STATUS line has no '=': {line}")))?;
        fields.push((k.to_string(), v.to_string()));
    }
    if fields.is_empty() {
        return Err(err("empty STATUS reply"));
    }
    Ok(Status { fields })
}

/// A wpa_supplicant control-interface client.
///
/// The control interface is a Unix datagram socket at
/// `<ctrl_dir>/<iface>`; the client binds its own socket (so the
/// daemon can reply) and talks request/reply. `WpaCtrl::open`
/// takes the directory from `DRACNET_WPA_CTRL_DIR` when set, so
/// host tests can point it at a fake daemon without touching
/// `/var/run`.
pub struct WpaCtrl {
    sock: UnixDatagram,
    client_path: PathBuf,
}

impl WpaCtrl {
    /// Control directory: `$DRACNET_WPA_CTRL_DIR` when set, else
    /// `/var/run/wpa_supplicant`.
    pub fn ctrl_dir() -> PathBuf {
        std::env::var("DRACNET_WPA_CTRL_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(WPA_CTRL_DIR))
    }

    /// Open the control socket for `iface` in `dir`. The client
    /// socket is bound under the system temp dir with the process
    /// id and a per-process counter in its name (parallel tests
    /// open several), and removed on drop.
    pub fn open(dir: &Path, iface: &str) -> io::Result<Self> {
        if iface.is_empty() || iface.contains('/') || iface.contains('\0') {
            return Err(err("invalid interface name for control socket"));
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        static CLIENT_SEQ: AtomicU64 = AtomicU64::new(0);
        let server_path = dir.join(iface);
        let client_path = std::env::temp_dir().join(format!(
            "dracnet-wpa-ctrl-{}-{}",
            std::process::id(),
            CLIENT_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&client_path);
        let sock = UnixDatagram::bind(&client_path)?;
        sock.connect(&server_path)?;
        Ok(WpaCtrl { sock, client_path })
    }

    /// Send one command and return the daemon's reply (trailing
    /// newline stripped). A reply of `FAIL` is an error; a reply
    /// that never arrives within `timeout` is a timeout error.
    /// `timeout` is per command, not per retry — the client does
    /// not retry, so a slow daemon surfaces instead of being
    /// masked by a second identical command.
    pub fn command(&self, cmd: &str, timeout: Duration) -> io::Result<String> {
        if cmd.is_empty() || cmd.contains('\n') {
            return Err(err("control command must be one non-empty line"));
        }
        self.sock.set_read_timeout(Some(timeout))?;
        self.sock.send(cmd.as_bytes())?;
        let mut buf = vec![0u8; CTRL_REPLY_MAX];
        let n = match self.sock.recv(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("wpa_supplicant did not answer '{cmd}' within {timeout:?}"),
                ));
            }
            Err(e) => return Err(e),
        };
        let reply = String::from_utf8_lossy(&buf[..n]).into_owned();
        let reply = reply.trim_end_matches(['\n', '\r']).to_string();
        if reply == "FAIL" {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("wpa_supplicant rejected '{cmd}'"),
            ));
        }
        Ok(reply)
    }

    /// `PING` → `PONG`. True when the daemon answers.
    pub fn ping(&self) -> io::Result<bool> {
        Ok(self.command("PING", Duration::from_secs(2))? == "PONG")
    }

    /// `STATUS` as ordered key/value fields.
    pub fn status(&self) -> io::Result<Status> {
        let reply = self.command("STATUS", Duration::from_secs(5))?;
        parse_status(&reply)
    }

    /// Ask the daemon to scan (`SCAN`). The results are read with
    /// `scan_results()` — a scan takes seconds on real hardware,
    /// so this call returns as soon as the daemon accepts the
    /// request.
    pub fn scan(&self) -> io::Result<()> {
        let reply = self.command("SCAN", Duration::from_secs(5))?;
        if reply == "OK" {
            Ok(())
        } else {
            Err(err(format!("SCAN returned unexpected reply: {reply}")))
        }
    }

    /// `SCAN_RESULTS` — the access points from the last scan.
    pub fn scan_results(&self) -> io::Result<Vec<ScanResult>> {
        let reply = self.command("SCAN_RESULTS", Duration::from_secs(5))?;
        parse_scan_results(&reply)
    }

    /// `LIST_NETWORKS` — the networks configured in the daemon.
    pub fn list_networks(&self) -> io::Result<Vec<ConfiguredNetwork>> {
        let reply = self.command("LIST_NETWORKS", Duration::from_secs(5))?;
        parse_list_networks(&reply)
    }

    /// `ADD_NETWORK` — returns the new network id.
    pub fn add_network(&self) -> io::Result<u32> {
        let reply = self.command("ADD_NETWORK", Duration::from_secs(5))?;
        reply
            .trim()
            .parse()
            .map_err(|_| err(format!("ADD_NETWORK returned non-numeric id: {reply}")))
    }

    fn expect_ok(&self, cmd: &str) -> io::Result<()> {
        let reply = self.command(cmd, Duration::from_secs(5))?;
        if reply == "OK" {
            Ok(())
        } else {
            Err(err(format!("'{cmd}' returned unexpected reply: {reply}")))
        }
    }

    /// `SET_NETWORK <id> <key> <value>`. The value is passed
    /// verbatim, so quoted config strings must already carry
    /// their quotes (see `quote_config_string`).
    pub fn set_network(&self, id: u32, key: &str, value: &str) -> io::Result<()> {
        self.expect_ok(&format!("SET_NETWORK {id} {key} {value}"))
    }

    /// `ENABLE_NETWORK <id>` — also selects the network.
    pub fn enable_network(&self, id: u32) -> io::Result<()> {
        self.expect_ok(&format!("ENABLE_NETWORK {id}"))
    }

    pub fn disable_network(&self, id: u32) -> io::Result<()> {
        self.expect_ok(&format!("DISABLE_NETWORK {id}"))
    }

    pub fn remove_network(&self, id: u32) -> io::Result<()> {
        self.expect_ok(&format!("REMOVE_NETWORK {id}"))
    }

    pub fn disconnect(&self) -> io::Result<()> {
        self.expect_ok("DISCONNECT")
    }

    pub fn reassociate(&self) -> io::Result<()> {
        self.expect_ok("REASSOCIATE")
    }

    /// `SAVE_CONFIG` — writes the daemon's in-memory networks back
    /// to its config file.
    pub fn save_config(&self) -> io::Result<()> {
        self.expect_ok("SAVE_CONFIG")
    }

    /// `RECONFIGURE` — reloads the config file.
    pub fn reconfigure(&self) -> io::Result<()> {
        self.expect_ok("RECONFIGURE")
    }
}

impl Drop for WpaCtrl {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.client_path);
    }
}

/// Connect to `net` on the interface behind `ctrl`: reuse the
/// network already configured for this SSID when one exists (the
/// daemon loads its config file at startup, so re-adding would
/// duplicate the entry on every connect), otherwise add a network;
/// then set its SSID/key management/credentials from the profile
/// and enable it. Returns the network id. Association itself happens
/// in the daemon; the caller checks `status()` for
/// `wpa_state=COMPLETED`.
pub fn connect(ctrl: &WpaCtrl, net: &WifiNetwork) -> io::Result<u32> {
    let (id, added) = match ctrl
        .list_networks()?
        .into_iter()
        .find(|n| n.ssid == net.ssid)
    {
        Some(existing) => (existing.id, false),
        None => (ctrl.add_network()?, true),
    };
    ctrl.set_network(id, "ssid", &quote_config_string(&net.ssid)?)?;
    match net.security {
        WifiSecurity::Open => {
            ctrl.set_network(id, "key_mgmt", "NONE")?;
        }
        WifiSecurity::Wpa2Psk => {
            ctrl.set_network(id, "key_mgmt", "WPA-PSK")?;
            ctrl.set_network(id, "psk", &net.psk_hex()?)?;
        }
        WifiSecurity::Wpa2Eap => {
            ctrl.set_network(id, "key_mgmt", "WPA-EAP")?;
            let method = net.eap_method.as_deref().unwrap_or("PEAP");
            ctrl.set_network(id, "eap", method)?;
            if let Some(idn) = &net.identity {
                ctrl.set_network(id, "identity", &quote_config_string(idn)?)?;
            }
            if let Some(pw) = &net.eap_password {
                ctrl.set_network(id, "password", &quote_config_string(pw)?)?;
            }
        }
        other => {
            // Only remove a network this call added; a reused one
            // belongs to the daemon's config, not to us.
            if added {
                let _ = ctrl.remove_network(id);
            }
            return Err(err(format!(
                "cannot connect to a {} network from a profile",
                other.label()
            )));
        }
    }
    ctrl.enable_network(id)?;
    Ok(id)
}

/// Parse a `STATUS` reply into a map, for callers that only need
/// lookups (tests, CLI display).
pub fn status_map(text: &str) -> io::Result<BTreeMap<String, String>> {
    let status = parse_status(text)?;
    Ok(status.fields.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::parse_profile;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const STATUS_CANNED: &str = "bssid=02:00:00:00:01:02\n\
        ssid=home-net\n\
        id=0\n\
        mode=station\n\
        key_mgmt=WPA2-PSK\n\
        wpa_state=COMPLETED\n\
        ip_address=192.168.1.20\n";

    const SCAN_CANNED: &str = "bssid / frequency / signal level / flags / ssid\n\
        02:00:00:00:01:02\t2412\t-42\t[WPA2-PSK-CCMP][ESS]\thome-net\n\
        02:00:00:00:01:03\t2437\t-67\t[ESS]\topen-cafe\n\
        02:00:00:00:01:04\t5180\t-71\t[WEP][ESS]\told-router\n";

    const NETWORKS_CANNED: &str = "network id / ssid / bssid / flags\n\
        0\thome-net\tany\t[CURRENT]\n\
        1\t\"quoted ssid\"\tany\t[DISABLED]\n";

    #[test]
    fn render_open_and_psk() {
        let open = WifiNetwork::open("cafe").unwrap();
        let block = render_network_block(&open).unwrap();
        assert!(block.contains("ssid=\"cafe\""));
        assert!(block.contains("key_mgmt=NONE"));
        assert!(!block.contains("psk="));

        let net = WifiNetwork::psk("home-net", "correct-horse-battery").unwrap();
        let block = render_network_block(&net).unwrap();
        assert!(block.contains("ssid=\"home-net\""));
        assert!(block.contains("key_mgmt=WPA-PSK"));
        assert!(
            block.contains("psk=dd9dae4ab2520f4dd4e58a8f26e9e0b252a42167c9699b44d44383d447c30810")
        );
        // The passphrase itself must never appear in a rendered config.
        assert!(!block.contains("correct-horse"));
    }

    #[test]
    fn render_eap() {
        let net = WifiNetwork::eap("corp", "PEAP", "mahtab", "s3cret").unwrap();
        let block = render_network_block(&net).unwrap();
        assert!(block.contains("key_mgmt=WPA-EAP"));
        assert!(block.contains("eap=PEAP"));
        assert!(block.contains("identity=\"mahtab\""));
        assert!(block.contains("password=\"s3cret\""));
    }

    #[test]
    fn render_rejects_unrenderable_security() {
        let mut net = WifiNetwork::open("x").unwrap();
        net.security = WifiSecurity::Wpa3Sae;
        assert!(render_network_block(&net).is_err());
        net.security = WifiSecurity::Wep;
        assert!(render_network_block(&net).is_err());
    }

    #[test]
    fn render_rejects_bad_ssid_and_passphrase() {
        assert!(WifiNetwork::open("").is_err());
        assert!(WifiNetwork::open(&"s".repeat(33)).is_err());
        assert!(WifiNetwork::open("bad\nssid").is_err());
        assert!(WifiNetwork::psk("home", "short").is_err());
        assert!(WifiNetwork::psk("home", &"p".repeat(64)).is_err());
        assert!(WifiNetwork::eap("corp", "MD5", "u", "p").is_err());
        assert!(WifiNetwork::eap("corp", "PEAP", "", "p").is_err());
    }

    #[test]
    fn quote_escapes_quotes_and_backslashes() {
        assert_eq!(quote_config_string("plain").unwrap(), "\"plain\"");
        assert_eq!(
            quote_config_string("say \"hi\" \\ bye").unwrap(),
            "\"say \\\"hi\\\" \\\\ bye\""
        );
        assert!(quote_config_string("bad\nline").is_err());
    }

    #[test]
    fn render_full_conf() {
        let nets = vec![
            WifiNetwork::open("cafe").unwrap(),
            WifiNetwork::psk("home-net", "correct-horse-battery").unwrap(),
        ];
        let conf = render_wpa_supplicant_conf(&nets, "/var/run/wpa_supplicant").unwrap();
        assert!(conf.contains("ctrl_interface=/var/run/wpa_supplicant"));
        assert!(conf.contains("update_config=1"));
        assert_eq!(conf.matches("network={").count(), 2);
        assert!(render_wpa_supplicant_conf(&[], "/var/run/wpa_supplicant").is_err());
    }

    #[test]
    fn from_profile_open_and_psk() {
        let p = parse_profile(
            "interface = wlan0\nwifi-ssid = home-net\nwifi-psk = correct-horse-battery\n",
            "w",
        )
        .unwrap();
        let net = from_profile(&p).unwrap().unwrap();
        assert_eq!(net.security, WifiSecurity::Wpa2Psk);
        assert_eq!(net.ssid, "home-net");
        let p2 = parse_profile("interface = wlan0\nwifi-ssid = cafe\n", "w").unwrap();
        let net2 = from_profile(&p2).unwrap().unwrap();
        assert_eq!(net2.security, WifiSecurity::Open);
        let p3 = parse_profile("interface = eth0\n", "w").unwrap();
        assert!(from_profile(&p3).is_none());
    }

    #[test]
    fn parse_status_canned() {
        let st = parse_status(STATUS_CANNED).unwrap();
        assert_eq!(st.wpa_state(), Some("COMPLETED"));
        assert_eq!(st.ssid(), Some("home-net"));
        assert_eq!(st.get("ip_address"), Some("192.168.1.20"));
        assert_eq!(st.get("missing"), None);
        assert!(parse_status("no-equals-here\n").is_err());
        assert!(parse_status("").is_err());
    }

    #[test]
    fn parse_scan_results_canned() {
        let aps = parse_scan_results(SCAN_CANNED).unwrap();
        assert_eq!(aps.len(), 3);
        assert_eq!(aps[0].ssid, "home-net");
        assert_eq!(aps[0].freq_mhz, 2412);
        assert_eq!(aps[0].signal_dbm, -42);
        assert_eq!(aps[0].security(), WifiSecurity::Wpa2Psk);
        assert_eq!(aps[0].bssid_string(), "02:00:00:00:01:02");
        assert_eq!(aps[1].security(), WifiSecurity::Open);
        assert_eq!(aps[2].security(), WifiSecurity::Wep);
        assert_eq!(aps[2].freq_mhz, 5180);
        // Malformed rows are errors, not silent drops.
        assert!(parse_scan_results("bad header\n").is_err());
        assert!(parse_scan_results("").is_err());
        assert!(parse_scan_results(
            "bssid / frequency / signal level / flags / ssid\nnot-a-bssid\t2412\t-42\t[ESS]\tx\n"
        )
        .is_err());
        assert!(parse_scan_results(
            "bssid / frequency / signal level / flags / ssid\n02:00:00:00:01:02\tnotafreq\t-42\t[ESS]\tx\n"
        )
        .is_err());
        assert!(parse_scan_results(
            "bssid / frequency / signal level / flags / ssid\n02:00:00:00:01:02\t2412\t-42\tno-brackets\tx\n"
        )
        .is_err());
        assert!(parse_scan_results(
            "bssid / frequency / signal level / flags / ssid\n02:00:00:00:01:02\t2412\t-42\n"
        )
        .is_err());
    }

    #[test]
    fn scan_security_flags() {
        let mk = |flags: &str| ScanResult {
            bssid: [0; 6],
            freq_mhz: 2412,
            signal_dbm: -50,
            flags: parse_flags(flags).unwrap(),
            ssid: "x".into(),
        };
        assert_eq!(mk("[WPA2-PSK-CCMP][ESS]").security(), WifiSecurity::Wpa2Psk);
        assert_eq!(mk("[WPA-PSK-TKIP][ESS]").security(), WifiSecurity::WpaPsk);
        assert_eq!(mk("[WPA2-EAP-CCMP][ESS]").security(), WifiSecurity::Wpa2Eap);
        assert_eq!(mk("[SAE][ESS]").security(), WifiSecurity::Wpa3Sae);
        assert_eq!(mk("[OWE][ESS]").security(), WifiSecurity::Owe);
        assert_eq!(mk("[ESS]").security(), WifiSecurity::Open);
    }

    #[test]
    fn parse_list_networks_canned() {
        let nets = parse_list_networks(NETWORKS_CANNED).unwrap();
        assert_eq!(nets.len(), 2);
        assert_eq!(nets[0].id, 0);
        assert_eq!(nets[0].ssid, "home-net");
        assert_eq!(nets[0].flags, "[CURRENT]");
        assert_eq!(nets[1].id, 1);
        assert_eq!(nets[1].ssid, "quoted ssid");
        assert!(parse_list_networks("bad header\n").is_err());
        assert!(parse_list_networks("network id / ssid / bssid / flags\n0\tonly-two\n").is_err());
    }

    /// A fake wpa_supplicant control interface: a Unix datagram
    /// socket answering canned replies, so the client is tested
    /// over the real socket path with no radio and no daemon.
    fn run_fake_server(dir: &Path, stop: Arc<AtomicBool>) -> std::io::Result<()> {
        let sock = UnixDatagram::bind(dir.join("wlan0"))?;
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let mut buf = [0u8; 4096];
        while !stop.load(Ordering::Relaxed) {
            let (n, peer) = match sock.recv_from(&mut buf) {
                Ok(v) => v,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            };
            let cmd = String::from_utf8_lossy(&buf[..n]).into_owned();
            let reply: String = if cmd == "PING" {
                "PONG\n".into()
            } else if cmd == "STATUS" {
                STATUS_CANNED.to_string()
            } else if cmd == "SCAN" {
                "OK\n".into()
            } else if cmd == "SCAN_RESULTS" {
                SCAN_CANNED.to_string()
            } else if cmd == "LIST_NETWORKS" {
                NETWORKS_CANNED.to_string()
            } else if cmd == "ADD_NETWORK" {
                // Deliberately unlike any id in NETWORKS_CANNED, so a
                // test can tell reuse (id 0) from add (id 7).
                "7\n".into()
            } else if cmd.starts_with("SET_NETWORK")
                || cmd.starts_with("ENABLE_NETWORK")
                || cmd.starts_with("DISABLE_NETWORK")
                || cmd.starts_with("REMOVE_NETWORK")
                || cmd == "DISCONNECT"
                || cmd == "REASSOCIATE"
                || cmd == "SAVE_CONFIG"
                || cmd == "RECONFIGURE"
            {
                "OK\n".into()
            } else {
                "FAIL\n".into()
            };
            let _ = match peer.as_pathname() {
                // The client always binds a filesystem path, so a
                // reply address exists; an unnamed peer cannot be
                // answered and is ignored, not a test failure.
                Some(path) => sock.send_to(reply.as_bytes(), path),
                None => continue,
            };
        }
        Ok(())
    }

    #[test]
    fn control_interface_round_trip_against_fake_daemon() {
        let dir = std::env::temp_dir().join(format!("dracnet-wifi-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let dir2 = dir.clone();
        let server = std::thread::spawn(move || run_fake_server(&dir2, stop2));
        // Give the fake daemon a moment to bind.
        std::thread::sleep(Duration::from_millis(100));

        let run = || -> io::Result<()> {
            let ctrl = WpaCtrl::open(&dir, "wlan0")?;
            assert!(ctrl.ping()?);
            let st = ctrl.status()?;
            assert_eq!(st.wpa_state(), Some("COMPLETED"));
            assert_eq!(st.ssid(), Some("home-net"));
            ctrl.scan()?;
            let aps = ctrl.scan_results()?;
            assert_eq!(aps.len(), 3);
            assert_eq!(aps[0].ssid, "home-net");
            let nets = ctrl.list_networks()?;
            assert_eq!(nets.len(), 2);
            let net = WifiNetwork::psk("home-net", "correct-horse-battery").unwrap();
            let id = connect(&ctrl, &net)?;
            assert_eq!(id, 0);
            ctrl.disconnect()?;
            ctrl.reassociate()?;
            assert!(ctrl
                .command("BOGUS_COMMAND_XYZ", Duration::from_secs(2))
                .is_err());
            Ok(())
        };
        let result = run();
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();
        std::fs::remove_dir_all(&dir).unwrap();
        result.unwrap();
    }

    /// `connect` adds a network only when no configured network has
    /// the SSID: a fresh SSID gets the ADD_NETWORK id (7 in the fake
    /// daemon), and a second connect to the same SSID reuses it
    /// instead of duplicating the entry.
    #[test]
    fn connect_adds_only_when_ssid_absent() {
        let dir = std::env::temp_dir().join(format!("dracnet-wifi-add-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let dir2 = dir.clone();
        let server = std::thread::spawn(move || run_fake_server(&dir2, stop2));
        std::thread::sleep(Duration::from_millis(100));

        let run = || -> io::Result<()> {
            let ctrl = WpaCtrl::open(&dir, "wlan0")?;
            // SSID not in LIST_NETWORKS: added, id 7 from the fake.
            let fresh = WifiNetwork::psk("new-net", "correct-horse-battery").unwrap();
            assert_eq!(connect(&ctrl, &fresh)?, 7);
            // SSID already configured at id 0: reused, not re-added.
            let known = WifiNetwork::psk("home-net", "correct-horse-battery").unwrap();
            assert_eq!(connect(&ctrl, &known)?, 0);
            Ok(())
        };
        let result = run();
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();
        std::fs::remove_dir_all(&dir).unwrap();
        result.unwrap();
    }

    #[test]
    fn control_interface_timeout_when_nobody_listens() {
        // A socket path with no daemon behind it: the client must
        // time out, not hang forever. (Unix datagram send to a
        // bound-but-unlistened path succeeds; the reply never comes.)
        let dir = std::env::temp_dir().join(format!("dracnet-wifi-timeout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Bind a dead socket so the path exists but never answers.
        let _dead = UnixDatagram::bind(dir.join("wlan0")).unwrap();
        let ctrl = WpaCtrl::open(&dir, "wlan0").unwrap();
        let err = ctrl
            .command("PING", Duration::from_millis(300))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
