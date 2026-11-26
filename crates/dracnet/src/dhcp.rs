//! DHCPv4 packet layer (Phase 5, M2 — RFC 2131/2132) + UDP client
//! exchange (Phase 5, M4).
//!
//! Pure packet build/parse, no sockets, plus the exchange that drives
//! them over a real socket: broadcast DISCOVER on port 68, unicast or
//! broadcast replies on port 67, REQUEST then ACK, with retries. Every
//! parser here is length-checked against the input buffer — a malformed
//! or hostile packet returns `Err`, never panics (see
//! `tests/fuzz_parsers.rs`, which mutates valid seeds).
//!
//! Packet layout (fixed header, 236 bytes):
//! ```text
//!  op htype hlen hops | xid | secs flags | ciaddr yiaddr siaddr giaddr
//!  chaddr[16] | sname[64] | file[128] | options (magic cookie + TLVs)
//! ```
//! Options are TLV: code, length, value; code 0 = pad, 255 = end.
//! The magic cookie is `99, 130, 83, 99`.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::Duration;

/// DHCP server port (client sends here).
pub const DHCP_SERVER_PORT: u16 = 67;
/// DHCP client port (server replies here).
pub const DHCP_CLIENT_PORT: u16 = 68;

/// Fixed DHCP header size, before the options area.
pub const DHCP_FIXED_LEN: usize = 236;
/// The DHCP magic cookie that starts the options area.
pub const DHCP_MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];

/// DHCP message types (option 53).
pub const DHCPDISCOVER: u8 = 1;
pub const DHCPOFFER: u8 = 2;
pub const DHCPREQUEST: u8 = 3;
pub const DHCPDECLINE: u8 = 4;
pub const DHCPACK: u8 = 5;
pub const DHCPNAK: u8 = 6;

/// DHCP option codes (RFC 2132).
pub const OPT_SUBNET_MASK: u8 = 1;
pub const OPT_ROUTER: u8 = 3;
pub const OPT_DNS: u8 = 6;
pub const OPT_DOMAIN_NAME: u8 = 15;
pub const OPT_BROADCAST: u8 = 28;
pub const OPT_REQUESTED_IP: u8 = 50;
pub const OPT_LEASE_TIME: u8 = 51;
pub const OPT_MESSAGE_TYPE: u8 = 53;
pub const OPT_SERVER_ID: u8 = 54;
pub const OPT_PARAM_REQUEST_LIST: u8 = 55;
pub const OPT_MAX_MSG_SIZE: u8 = 57;
pub const OPT_CLIENT_ID: u8 = 61;

/// One DHCP message: the fixed header plus the parsed options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpMessage {
    /// `op`: 1 = BOOTREQUEST (client→server), 2 = BOOTREPLY.
    pub op: u8,
    /// Hardware type: 1 = Ethernet.
    pub htype: u8,
    /// Hardware address length: 6 for Ethernet.
    pub hlen: u8,
    /// Transaction id (client-chosen, matches request to reply).
    pub xid: u32,
    /// Flags: bit 0 = broadcast reply requested.
    pub flags: u16,
    /// Client IP (filled in on RENEWING/REBINDING).
    pub ciaddr: Ipv4Addr,
    /// "Your" IP — the address offered/assigned by the server.
    pub yiaddr: Ipv4Addr,
    /// Next server IP (boot server).
    pub siaddr: Ipv4Addr,
    /// Relay agent IP.
    pub giaddr: Ipv4Addr,
    /// Client hardware address (first `hlen` bytes are significant).
    pub chaddr: [u8; 16],
    /// Parsed options, in packet order: (code, value).
    pub options: Vec<(u8, Vec<u8>)>,
}

impl DhcpMessage {
    /// First option with this code, if any.
    pub fn option(&self, code: u8) -> Option<&[u8]> {
        self.options
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, v)| v.as_slice())
    }

    /// The DHCP message type (option 53), if present and well-formed.
    pub fn message_type(&self) -> Option<u8> {
        self.option(OPT_MESSAGE_TYPE)
            .filter(|v| v.len() == 1)
            .map(|v| v[0])
    }
}

/// A lease offered or acknowledged by a DHCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpLease {
    /// The assigned address.
    pub address: Ipv4Addr,
    /// Subnet mask (option 1), if the server sent one.
    pub subnet_mask: Option<Ipv4Addr>,
    /// Default router (option 3, first entry), if sent.
    pub router: Option<Ipv4Addr>,
    /// DNS servers (option 6), in server order.
    pub dns_servers: Vec<Ipv4Addr>,
    /// Lease time in seconds (option 51), if sent.
    pub lease_secs: Option<u32>,
    /// Server identifier (option 54), if sent.
    pub server_id: Option<Ipv4Addr>,
    /// Domain name (option 15), if sent and valid UTF-8.
    pub domain: Option<String>,
}

fn err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn read_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn read_ipv4(b: &[u8]) -> Ipv4Addr {
    Ipv4Addr::new(b[0], b[1], b[2], b[3])
}

/// Parse one DHCP message. Accepts both directions (op 1 or 2);
/// callers that need a reply check `op == 2` themselves.
pub fn parse_message(buf: &[u8]) -> io::Result<DhcpMessage> {
    if buf.len() < DHCP_FIXED_LEN + 4 {
        return Err(err("DHCP packet shorter than header + magic cookie"));
    }
    let op = buf[0];
    if op != 1 && op != 2 {
        return Err(err("DHCP op is neither BOOTREQUEST nor BOOTREPLY"));
    }
    let htype = buf[1];
    let hlen = buf[2];
    if hlen as usize > 16 {
        return Err(err("DHCP hlen larger than chaddr field"));
    }
    if htype == 1 && hlen != 6 {
        return Err(err("DHCP Ethernet hlen is not 6"));
    }
    if buf[236..240] != DHCP_MAGIC_COOKIE {
        return Err(err("DHCP magic cookie missing"));
    }
    let mut chaddr = [0u8; 16];
    chaddr.copy_from_slice(&buf[28..44]);
    let mut msg = DhcpMessage {
        op,
        htype,
        hlen,
        xid: read_u32(&buf[4..8]),
        flags: u16::from_be_bytes([buf[10], buf[11]]),
        ciaddr: read_ipv4(&buf[12..16]),
        yiaddr: read_ipv4(&buf[16..20]),
        siaddr: read_ipv4(&buf[20..24]),
        giaddr: read_ipv4(&buf[24..28]),
        chaddr,
        options: Vec::new(),
    };
    // Options area: TLVs from offset 240. Code 0 pads, 255 ends.
    let mut i = DHCP_FIXED_LEN + 4;
    while i < buf.len() {
        let code = buf[i];
        i += 1;
        if code == 0 {
            continue; // pad
        }
        if code == 255 {
            break; // end
        }
        if i >= buf.len() {
            return Err(err("DHCP option truncated (no length byte)"));
        }
        let len = buf[i] as usize;
        i += 1;
        if i + len > buf.len() {
            return Err(err("DHCP option value runs past the packet"));
        }
        msg.options.push((code, buf[i..i + len].to_vec()));
        i += len;
    }
    Ok(msg)
}

/// Build the fixed 236-byte header shared by all client messages.
/// `flags` bit 0 set requests a broadcast reply (used while the
/// client has no address yet).
fn build_header(xid: u32, chaddr: &[u8; 6], flags: u16) -> Vec<u8> {
    let mut pkt = vec![0u8; DHCP_FIXED_LEN];
    pkt[0] = 1; // BOOTREQUEST
    pkt[1] = 1; // Ethernet
    pkt[2] = 6; // hlen
    pkt[4..8].copy_from_slice(&xid.to_be_bytes());
    pkt[10..12].copy_from_slice(&flags.to_be_bytes());
    pkt[28..34].copy_from_slice(chaddr);
    pkt.extend_from_slice(&DHCP_MAGIC_COOKIE);
    pkt
}

fn push_option(pkt: &mut Vec<u8>, code: u8, value: &[u8]) {
    pkt.push(code);
    pkt.push(value.len() as u8);
    pkt.extend_from_slice(value);
}

/// Parameter request list sent with every client message: subnet
/// mask, router, DNS, domain, broadcast, lease time.
const PARAM_REQUEST_LIST: [u8; 6] = [
    OPT_SUBNET_MASK,
    OPT_ROUTER,
    OPT_DNS,
    OPT_DOMAIN_NAME,
    OPT_BROADCAST,
    OPT_LEASE_TIME,
];

/// Build a DHCPDISCOVER for `chaddr` with transaction id `xid`.
/// Requests a broadcast reply (the client has no address yet).
pub fn build_discover(xid: u32, chaddr: &[u8; 6]) -> Vec<u8> {
    let mut pkt = build_header(xid, chaddr, 0x8000);
    push_option(&mut pkt, OPT_MESSAGE_TYPE, &[DHCPDISCOVER]);
    push_option(&mut pkt, OPT_PARAM_REQUEST_LIST, &PARAM_REQUEST_LIST);
    push_option(&mut pkt, OPT_MAX_MSG_SIZE, &576u16.to_be_bytes());
    let mut client_id = vec![1u8]; // htype Ethernet
    client_id.extend_from_slice(chaddr);
    push_option(&mut pkt, OPT_CLIENT_ID, &client_id);
    pkt.push(255); // end
    pkt
}

/// Build a DHCPREQUEST for `requested` from server `server_id`.
/// Broadcast flag set (the client still has no usable address).
pub fn build_request(
    xid: u32,
    chaddr: &[u8; 6],
    server_id: Ipv4Addr,
    requested: Ipv4Addr,
) -> Vec<u8> {
    let mut pkt = build_header(xid, chaddr, 0x8000);
    push_option(&mut pkt, OPT_MESSAGE_TYPE, &[DHCPREQUEST]);
    push_option(&mut pkt, OPT_REQUESTED_IP, &requested.octets());
    push_option(&mut pkt, OPT_SERVER_ID, &server_id.octets());
    push_option(&mut pkt, OPT_PARAM_REQUEST_LIST, &PARAM_REQUEST_LIST);
    push_option(&mut pkt, OPT_MAX_MSG_SIZE, &576u16.to_be_bytes());
    let mut client_id = vec![1u8];
    client_id.extend_from_slice(chaddr);
    push_option(&mut pkt, OPT_CLIENT_ID, &client_id);
    pkt.push(255);
    pkt
}

/// Parse a server reply into a lease. `want_type` is `DHCPOFFER`
/// (2) for an offer or `DHCPACK` (5) for an acknowledgement; the
/// packet must be a BOOTREPLY with a matching `xid` and that type.
/// A DHCPNAK is always an error.
pub fn parse_lease(buf: &[u8], xid: u32, want_type: u8) -> io::Result<DhcpLease> {
    let msg = parse_message(buf)?;
    if msg.op != 2 {
        return Err(err("DHCP reply is not a BOOTREPLY"));
    }
    if msg.xid != xid {
        return Err(err("DHCP reply xid does not match the request"));
    }
    match msg.message_type() {
        Some(DHCPNAK) => return Err(err("DHCP server refused (NAK)")),
        Some(t) if t == want_type => {}
        Some(t) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected DHCP message type {t}"),
            ))
        }
        None => return Err(err("DHCP reply has no message-type option")),
    }
    let opt_ipv4 = |code: u8| -> Option<Ipv4Addr> {
        msg.option(code)
            .filter(|v| v.len() == 4)
            .map(|v| read_ipv4(v))
    };
    let mut dns_servers = Vec::new();
    if let Some(v) = msg.option(OPT_DNS) {
        for chunk in v.chunks_exact(4) {
            dns_servers.push(read_ipv4(chunk));
        }
    }
    let lease_secs = msg
        .option(OPT_LEASE_TIME)
        .filter(|v| v.len() == 4)
        .map(|v| read_u32(v));
    let domain = msg
        .option(OPT_DOMAIN_NAME)
        .and_then(|v| std::str::from_utf8(v).ok())
        .map(|s| s.to_string());
    Ok(DhcpLease {
        address: msg.yiaddr,
        subnet_mask: opt_ipv4(OPT_SUBNET_MASK),
        router: opt_ipv4(OPT_ROUTER),
        dns_servers,
        lease_secs,
        server_id: opt_ipv4(OPT_SERVER_ID),
        domain,
    })
}

/// How the DHCP exchange runs. Production defaults: bind 0.0.0.0:68,
/// bind the socket to the interface (see below), broadcast
/// DISCOVER/REQUEST to 255.255.255.255:67, 3 attempts per stage,
/// 5 s per receive. Tests override `server`/`bind` to point at
/// a loopback fake server and shorten the timeout.
///
/// `bind_device` is load-bearing, not cosmetic: with no address and
/// no route on the interface yet, the kernel has no broadcast route
/// for 255.255.255.255 and the DISCOVER send fails ENETUNREACH
/// (found 2026-11-26 in the first M4 QEMU run). Binding the socket
/// to the interface with `SO_BINDTODEVICE` lets the broadcast go out
/// that device without a route lookup — what every DHCP client does.
/// Tests leave it unset (loopback needs no device binding).
#[derive(Debug, Clone)]
pub struct DhcpConfig {
    /// Where DISCOVER/REQUEST go (production: 255.255.255.255:67).
    pub server: SocketAddrV4,
    /// Local bind (production: 0.0.0.0:68 — the DHCP client port).
    pub bind: SocketAddrV4,
    /// Interface to bind the socket to (`SO_BINDTODEVICE`), if any.
    pub bind_device: Option<String>,
    /// Set SO_BROADCAST on the socket (needed for the production
    /// broadcast destination; off for loopback test servers).
    pub broadcast: bool,
    /// Sends per stage before giving up.
    pub attempts: u32,
    /// Receive timeout per attempt.
    pub timeout: Duration,
}

impl Default for DhcpConfig {
    fn default() -> Self {
        DhcpConfig {
            server: SocketAddrV4::new(Ipv4Addr::BROADCAST, DHCP_SERVER_PORT),
            bind: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, DHCP_CLIENT_PORT),
            bind_device: None,
            broadcast: true,
            attempts: 3,
            timeout: Duration::from_secs(5),
        }
    }
}

/// One random transaction id, from /dev/urandom when available
/// (time + pid mix as fallback — good enough for a client xid, and
/// never a secret).
pub fn random_xid() -> u32 {
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let mut b = [0u8; 4];
        if f.read_exact(&mut b).is_ok() {
            return u32::from_ne_bytes(b);
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    (nanos ^ (pid << 32) ^ (nanos >> 32)) as u32
}

/// Is `buf` a DHCPNAK? Checked on the parsed message, so a NAK
/// fails the exchange at once instead of burning all retries.
fn is_nak(buf: &[u8]) -> bool {
    parse_message(buf)
        .map(|m| m.message_type() == Some(DHCPNAK))
        .unwrap_or(false)
}

/// One stage of the exchange: send `pkt`, wait for a reply that
/// parses as a lease of `want_type` under `xid`, retrying up to
/// `cfg.attempts` times. A NAK aborts immediately; a timeout or a
/// packet that is not the expected reply is retried (a stray packet
/// from another client is not fatal).
fn exchange_stage(
    sock: &UdpSocket,
    cfg: &DhcpConfig,
    pkt: &[u8],
    xid: u32,
    want_type: u8,
) -> io::Result<DhcpLease> {
    let server = SocketAddr::V4(cfg.server);
    let mut buf = [0u8; 1024];
    let mut last_err: Option<io::Error> = None;
    for _ in 0..cfg.attempts.max(1) {
        sock.send_to(pkt, server)?;
        match sock.recv(&mut buf) {
            Ok(n) => {
                if is_nak(&buf[..n]) {
                    return Err(err("DHCP server refused (NAK)"));
                }
                match parse_lease(&buf[..n], xid, want_type) {
                    Ok(lease) => return Ok(lease),
                    Err(e) => last_err = Some(e),
                }
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "no DHCP reply received")))
}

/// Run the full exchange for `chaddr` and return the lease:
/// DISCOVER → OFFER, REQUEST → ACK, both under one transaction id.
/// The socket is bound per `cfg` (production: 0.0.0.0:68, broadcast
/// to 255.255.255.255:67). The caller applies the lease (address,
/// route, DNS) — see `profile::apply`.
pub fn exchange(chaddr: &[u8; 6], cfg: &DhcpConfig) -> io::Result<DhcpLease> {
    let sock = UdpSocket::bind(SocketAddr::V4(cfg.bind))?;
    sock.set_broadcast(cfg.broadcast)?;
    if let Some(dev) = &cfg.bind_device {
        use std::os::fd::AsRawFd;
        crate::sys::bind_to_device(sock.as_raw_fd(), dev)?;
    }
    sock.set_read_timeout(Some(cfg.timeout))?;
    sock.set_write_timeout(Some(cfg.timeout))?;
    let xid = random_xid();
    let offer = exchange_stage(&sock, cfg, &build_discover(xid, chaddr), xid, DHCPOFFER)?;
    let server_id = offer.server_id.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "DHCPOFFER has no server identifier",
        )
    })?;
    let req = build_request(xid, chaddr, server_id, offer.address);
    exchange_stage(&sock, cfg, &req, xid, DHCPACK)
}

/// Full client: look the interface's MAC up over netlink and run the
/// exchange with production defaults. The link must already be up
/// (the caller brings it up first — `profile::apply` does this).
pub fn obtain(nl: &mut crate::Netlink, iface: &str) -> io::Result<DhcpLease> {
    let links = nl.list_links()?;
    let link = links.iter().find(|l| l.name == iface).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface named {iface}"),
        )
    })?;
    if link.hwaddr.len() != 6 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("interface {iface} has no 6-byte hardware address"),
        ));
    }
    let mut chaddr = [0u8; 6];
    chaddr.copy_from_slice(&link.hwaddr);
    let mut cfg = DhcpConfig::default();
    // Bind the socket to the interface: without it the broadcast
    // DISCOVER fails ENETUNREACH (no route yet — see DhcpConfig).
    cfg.bind_device = Some(iface.to_string());
    exchange(&chaddr, &cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XID: u32 = 0x1234_5678;
    const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

    #[test]
    fn discover_round_trips() {
        let pkt = build_discover(XID, &MAC);
        let msg = parse_message(&pkt).unwrap();
        assert_eq!(msg.op, 1);
        assert_eq!(msg.htype, 1);
        assert_eq!(msg.hlen, 6);
        assert_eq!(msg.xid, XID);
        assert_eq!(msg.flags, 0x8000);
        assert_eq!(&msg.chaddr[..6], &MAC);
        assert_eq!(msg.message_type(), Some(DHCPDISCOVER));
        assert_eq!(
            msg.option(OPT_PARAM_REQUEST_LIST).unwrap(),
            &PARAM_REQUEST_LIST
        );
        assert_eq!(
            msg.option(OPT_CLIENT_ID).unwrap(),
            &[1, 0x52, 0x54, 0x00, 0x12, 0x34, 0x56]
        );
        assert_eq!(msg.option(OPT_MAX_MSG_SIZE).unwrap(), &576u16.to_be_bytes());
    }

    #[test]
    fn request_round_trips() {
        let server = Ipv4Addr::new(10, 0, 2, 2);
        let wanted = Ipv4Addr::new(10, 0, 2, 15);
        let pkt = build_request(XID, &MAC, server, wanted);
        let msg = parse_message(&pkt).unwrap();
        assert_eq!(msg.message_type(), Some(DHCPREQUEST));
        assert_eq!(msg.option(OPT_REQUESTED_IP).unwrap(), &wanted.octets());
        assert_eq!(msg.option(OPT_SERVER_ID).unwrap(), &server.octets());
    }

    /// Hand-built OFFER, as a server (QEMU user-net style) would send:
    /// yiaddr 10.0.2.15, mask /24, router + server 10.0.2.2, DNS
    /// 10.0.2.3, lease 86400 s, domain "dracos".
    fn canned_offer(xid: u32) -> Vec<u8> {
        canned_reply(xid, DHCPOFFER)
    }

    /// Hand-built server reply of `msg_type` for `xid`.
    fn canned_reply(xid: u32, msg_type: u8) -> Vec<u8> {
        let mut pkt = vec![0u8; DHCP_FIXED_LEN];
        pkt[0] = 2; // BOOTREPLY
        pkt[1] = 1;
        pkt[2] = 6;
        pkt[4..8].copy_from_slice(&xid.to_be_bytes());
        pkt[16..20].copy_from_slice(&[10, 0, 2, 15]); // yiaddr
        pkt[20..24].copy_from_slice(&[10, 0, 2, 2]); // siaddr
        pkt[28..34].copy_from_slice(&MAC);
        pkt.extend_from_slice(&DHCP_MAGIC_COOKIE);
        push_option(&mut pkt, OPT_MESSAGE_TYPE, &[msg_type]);
        push_option(&mut pkt, OPT_SERVER_ID, &[10, 0, 2, 2]);
        push_option(&mut pkt, OPT_LEASE_TIME, &86400u32.to_be_bytes());
        push_option(&mut pkt, OPT_SUBNET_MASK, &[255, 255, 255, 0]);
        push_option(&mut pkt, OPT_ROUTER, &[10, 0, 2, 2]);
        push_option(&mut pkt, OPT_DNS, &[10, 0, 2, 3]);
        push_option(&mut pkt, OPT_DOMAIN_NAME, b"dracos");
        pkt.push(255);
        pkt
    }

    #[test]
    fn offer_parses_to_lease() {
        let lease = parse_lease(&canned_offer(XID), XID, DHCPOFFER).unwrap();
        assert_eq!(lease.address, Ipv4Addr::new(10, 0, 2, 15));
        assert_eq!(lease.subnet_mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(lease.router, Some(Ipv4Addr::new(10, 0, 2, 2)));
        assert_eq!(lease.dns_servers, vec![Ipv4Addr::new(10, 0, 2, 3)]);
        assert_eq!(lease.lease_secs, Some(86400));
        assert_eq!(lease.server_id, Some(Ipv4Addr::new(10, 0, 2, 2)));
        assert_eq!(lease.domain.as_deref(), Some("dracos"));
    }

    #[test]
    fn lease_rejects_wrong_type_xid_and_nak() {
        // Wrong xid.
        assert!(parse_lease(&canned_offer(XID), 0xdead_beef, DHCPOFFER).is_err());
        // Asked for ACK, got OFFER.
        assert!(parse_lease(&canned_offer(XID), XID, DHCPACK).is_err());
        // A client REQUEST is not a reply.
        let req = build_request(
            XID,
            &MAC,
            Ipv4Addr::new(10, 0, 2, 2),
            Ipv4Addr::new(10, 0, 2, 15),
        );
        assert!(parse_lease(&req, XID, DHCPOFFER).is_err());
        // NAK is always an error.
        let mut nak = canned_offer(XID);
        // option 53 is the first option after the cookie (offset 240).
        nak[242] = DHCPNAK;
        assert!(parse_lease(&nak, XID, DHCPACK).is_err());
    }

    #[test]
    fn parse_rejects_malformed_packets() {
        // Empty / too short.
        assert!(parse_message(&[]).is_err());
        assert!(parse_message(&vec![0u8; 100]).is_err());
        // Bad op.
        let mut bad = build_discover(XID, &MAC);
        bad[0] = 9;
        assert!(parse_message(&bad).is_err());
        // Bad magic cookie.
        let mut bad = build_discover(XID, &MAC);
        bad[236] = 0;
        assert!(parse_message(&bad).is_err());
        // hlen larger than the chaddr field.
        let mut bad = build_discover(XID, &MAC);
        bad[2] = 17;
        assert!(parse_message(&bad).is_err());
        // Ethernet with hlen != 6.
        let mut bad = build_discover(XID, &MAC);
        bad[2] = 5;
        assert!(parse_message(&bad).is_err());
        // Option value runs past the packet.
        let mut bad = build_discover(XID, &MAC);
        bad.pop(); // drop the END marker so the option is reached
        bad.push(99); // unknown option code
        bad.push(200); // length 200, no value bytes
        assert!(parse_message(&bad).is_err());
        // Option with no length byte at all.
        let mut bad = build_discover(XID, &MAC);
        bad.pop(); // drop the END marker
        bad.push(99);
        assert!(parse_message(&bad).is_err());
    }

    #[test]
    fn parse_tolerates_pads_and_unknown_options() {
        let mut pkt = build_discover(XID, &MAC);
        pkt.pop(); // END
        pkt.push(0); // pad
        pkt.push(0); // pad
        push_option(&mut pkt, 200, &[1, 2, 3]); // unknown option
        pkt.push(255);
        let msg = parse_message(&pkt).unwrap();
        assert_eq!(msg.message_type(), Some(DHCPDISCOVER));
        assert_eq!(msg.option(200).unwrap(), &[1, 2, 3]);
    }

    #[test]
    fn lease_keeps_only_whole_dns_addresses() {
        // DNS option with one whole address + a trailing partial
        // address: only the whole address is kept (chunks_exact).
        let mut pkt = vec![0u8; DHCP_FIXED_LEN];
        pkt[0] = 2;
        pkt[1] = 1;
        pkt[2] = 6;
        pkt[4..8].copy_from_slice(&XID.to_be_bytes());
        pkt[16..20].copy_from_slice(&[10, 0, 2, 15]);
        pkt[28..34].copy_from_slice(&MAC);
        pkt.extend_from_slice(&DHCP_MAGIC_COOKIE);
        push_option(&mut pkt, OPT_MESSAGE_TYPE, &[DHCPOFFER]);
        push_option(&mut pkt, OPT_DNS, &[8, 8, 8, 8, 1, 1, 1]);
        pkt.push(255);
        let lease = parse_lease(&pkt, XID, DHCPOFFER).unwrap();
        assert_eq!(lease.dns_servers, vec![Ipv4Addr::new(8, 8, 8, 8)]);
    }

    /// A fake DHCP server on loopback: answers DISCOVER with OFFER
    /// and REQUEST with ACK, echoing the client's xid. Runs on its
    /// own thread; the exchange under test points at it via
    /// DhcpConfig (loopback bind, no broadcast).
    fn run_fake_server(
        nak_on_request: bool,
    ) -> (std::net::SocketAddrV4, std::thread::JoinHandle<()>) {
        use std::net::UdpSocket;
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let addr = match sock.local_addr().unwrap() {
            std::net::SocketAddr::V4(a) => a,
            _ => unreachable!(),
        };
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            // DISCOVER -> OFFER (echo the client's xid).
            let (n, peer) = match sock.recv_from(&mut buf) {
                Ok(r) => r,
                Err(_) => return,
            };
            let xid = parse_message(&buf[..n]).map(|m| m.xid).unwrap_or(XID);
            let offer = canned_reply(xid, DHCPOFFER);
            if sock.send_to(&offer, peer).is_err() {
                return;
            }
            // REQUEST -> ACK (or NAK).
            let (n, peer) = match sock.recv_from(&mut buf) {
                Ok(r) => r,
                Err(_) => return,
            };
            let xid = parse_message(&buf[..n]).map(|m| m.xid).unwrap_or(XID);
            let reply = canned_reply(xid, if nak_on_request { DHCPNAK } else { DHCPACK });
            let _ = sock.send_to(&reply, peer);
        });
        (addr, handle)
    }

    fn loopback_cfg(server: std::net::SocketAddrV4) -> DhcpConfig {
        DhcpConfig {
            server,
            bind: SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 1), 0),
            bind_device: None,
            broadcast: false,
            attempts: 3,
            timeout: Duration::from_secs(2),
        }
    }

    #[test]
    fn exchange_against_fake_server() {
        let (server, handle) = run_fake_server(false);
        let lease = exchange(&MAC, &loopback_cfg(server)).unwrap();
        handle.join().unwrap();
        assert_eq!(lease.address, Ipv4Addr::new(10, 0, 2, 15));
        assert_eq!(lease.subnet_mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(lease.router, Some(Ipv4Addr::new(10, 0, 2, 2)));
        assert_eq!(lease.dns_servers, vec![Ipv4Addr::new(10, 0, 2, 3)]);
        assert_eq!(lease.lease_secs, Some(86400));
        assert_eq!(lease.server_id, Some(Ipv4Addr::new(10, 0, 2, 2)));
        assert_eq!(lease.domain.as_deref(), Some("dracos"));
    }

    #[test]
    fn exchange_nak_is_error() {
        let (server, handle) = run_fake_server(true);
        let err = exchange(&MAC, &loopback_cfg(server)).unwrap_err();
        handle.join().unwrap();
        assert!(err.to_string().contains("NAK"));
    }

    #[test]
    fn exchange_times_out_without_server() {
        // Nothing listens on this loopback port: the client must give
        // up after its attempts, not hang.
        let cfg = DhcpConfig {
            server: SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 1), 1),
            bind: SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 1), 0),
            bind_device: None,
            broadcast: false,
            attempts: 2,
            timeout: Duration::from_millis(100),
        };
        assert!(exchange(&MAC, &cfg).is_err());
    }

    /// `SO_BINDTODEVICE` binds a socket to one interface. The old
    /// assumption was "root succeeds, unprivileged fails EPERM" —
    /// WRONG on this host: the VPS kernel 6.8.0-1057-oracle permits
    /// an unprivileged bind to an existing device (verified
    /// 2026-11-26 with a raw setsockopt probe as uid 1001; the
    /// same probe on a missing device returns ENODEV). So the
    /// test asserts what holds on every kernel: bind to an
    /// existing device succeeds, or fails only with EPERM — and
    /// bind to a nonexistent device fails with ENODEV, proving
    /// the setsockopt actually ran and the kernel parsed the
    /// name (not a silent no-op).
    #[test]
    fn bind_to_device_root_or_eperm() {
        use std::os::fd::AsRawFd;
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        match crate::sys::bind_to_device(sock.as_raw_fd(), "lo") {
            Ok(()) => {}
            Err(e) => assert_eq!(e.raw_os_error(), Some(1)), // EPERM
        }
        let bad = crate::sys::bind_to_device(sock.as_raw_fd(), "dracos-no-such-iface");
        let e = bad.unwrap_err();
        assert_eq!(e.raw_os_error(), Some(19)); // ENODEV
    }

    /// The full exchange with the socket bound to `lo` — the
    /// production path (`obtain` binds the real interface). Kept
    /// root-gated (unprivileged runs skip it) as the conservative
    /// choice: older kernels still EPERM the bind, and the QEMU
    /// integration covers the bound path as root in the guest.
    /// (On this host's kernel 6.8 the bind itself would also work
    /// unprivileged — see `bind_to_device_root_or_eperm`.)
    #[test]
    fn exchange_bound_to_device() {
        if !crate::sys::is_root() {
            return;
        }
        let (server, handle) = run_fake_server(false);
        let mut cfg = loopback_cfg(server);
        cfg.bind_device = Some("lo".to_string());
        let lease = exchange(&MAC, &cfg).unwrap();
        handle.join().unwrap();
        assert_eq!(lease.address, Ipv4Addr::new(10, 0, 2, 15));
    }
}
