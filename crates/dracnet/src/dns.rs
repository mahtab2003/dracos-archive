//! DNS packet layer (Phase 5, M2 — RFC 1035) + UDP stub resolver
//! (Phase 5, M4).
//!
//! Pure packet build/parse for the stub resolver: `build_query`
//! encodes one question (A or AAAA), `parse_response` decodes the
//! answers, and `resolve` drives the UDP exchange (port 53, retries,
//! timeouts, reply-id check). Name decoding handles compression
//! pointers with a bounded jump count, so a hostile response cannot
//! loop or run the parser out of bounds (see `tests/fuzz_parsers.rs`).
//!
//! Header layout (12 bytes):
//! ```text
//!  id | flags | qdcount ancount nscount arcount
//! ```

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::Duration;

/// DNS server port.
pub const DNS_PORT: u16 = 53;

/// Query type: IPv4 address.
pub const QTYPE_A: u16 = 1;
/// Query type: IPv6 address.
pub const QTYPE_AAAA: u16 = 28;

/// Query class: Internet.
pub const QCLASS_IN: u16 = 1;

/// Maximum hops while following compression pointers (a pointer
/// cycle in a hostile packet must terminate).
const MAX_NAME_JUMPS: usize = 128;

/// One answer record from a DNS response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsAnswer {
    /// Owner name, as decoded (e.g. `example.com`).
    pub name: String,
    /// Record type (1 = A, 28 = AAAA).
    pub qtype: u16,
    /// Time to live, seconds.
    pub ttl: u32,
    /// The address (A or AAAA only; other types are skipped).
    pub addr: IpAddr,
}

fn err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn read_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn read_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Encode `name` as DNS labels (`7example3com0`). A single trailing
/// dot is allowed and stripped. Rejects empty names, labels over 63
/// bytes, names over 253 bytes, and non-ASCII characters.
pub fn encode_name(name: &str) -> io::Result<Vec<u8>> {
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() {
        return Err(err("DNS name is empty"));
    }
    if name.len() > 253 {
        return Err(err("DNS name longer than 253 bytes"));
    }
    if !name.is_ascii() {
        return Err(err("DNS name is not ASCII"));
    }
    let mut out = Vec::new();
    for label in name.split('.') {
        if label.is_empty() {
            return Err(err("DNS name has an empty label"));
        }
        if label.len() > 63 {
            return Err(err("DNS label longer than 63 bytes"));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    Ok(out)
}

/// Build a standard query (RD set) for `name`/`qtype` with
/// transaction id `id`. One question, no additional records.
pub fn build_query(id: u16, name: &str, qtype: u16) -> io::Result<Vec<u8>> {
    let mut pkt = Vec::with_capacity(12 + 256);
    pkt.extend_from_slice(&id.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // RD set
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    pkt.extend_from_slice(&encode_name(name)?);
    pkt.extend_from_slice(&qtype.to_be_bytes());
    pkt.extend_from_slice(&QCLASS_IN.to_be_bytes());
    Ok(pkt)
}

/// Decode a (possibly compressed) name starting at `pos`.
/// Returns the name and the position just past the encoded form
/// (past the pointer, not past the pointed-to labels).
fn decode_name(buf: &[u8], mut pos: usize) -> io::Result<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut next = pos; // position after this name's encoding
    let mut jumps = 0usize;
    loop {
        if pos >= buf.len() {
            return Err(err("DNS name runs past the packet"));
        }
        let len = buf[pos];
        if len == 0 {
            if jumps == 0 {
                next = pos + 1;
            }
            break;
        }
        if len & 0xC0 == 0xC0 {
            // Compression pointer: 14-bit offset into the packet.
            if pos + 1 >= buf.len() {
                return Err(err("DNS compression pointer truncated"));
            }
            let target = (((len & 0x3F) as usize) << 8) | buf[pos + 1] as usize;
            if target >= buf.len() {
                return Err(err("DNS compression pointer out of bounds"));
            }
            if jumps == 0 {
                next = pos + 2;
            }
            jumps += 1;
            if jumps > MAX_NAME_JUMPS {
                return Err(err("DNS compression pointer loop"));
            }
            pos = target;
            continue;
        }
        if len & 0xC0 != 0 {
            return Err(err("DNS label has reserved length bits set"));
        }
        let len = len as usize;
        if pos + 1 + len > buf.len() {
            return Err(err("DNS label runs past the packet"));
        }
        let label = std::str::from_utf8(&buf[pos + 1..pos + 1 + len])
            .map_err(|_| err("DNS label is not valid UTF-8"))?;
        labels.push(label.to_string());
        pos += 1 + len;
        if jumps == 0 {
            next = pos;
        }
    }
    Ok((labels.join("."), next))
}

/// Skip one question (name + qtype + qclass) starting at `pos`.
fn skip_question(buf: &[u8], pos: usize) -> io::Result<usize> {
    let (_, next) = decode_name(buf, pos)?;
    if next + 4 > buf.len() {
        return Err(err("DNS question runs past the packet"));
    }
    Ok(next + 4)
}

/// Parse a DNS response. Returns the A/AAAA answers (other record
/// types are skipped). Errors on: a packet that is not a response
/// (QR clear), a non-zero RCODE, truncation, bad compression, or a
/// record whose RDATA runs past the packet.
pub fn parse_response(buf: &[u8]) -> io::Result<Vec<DnsAnswer>> {
    if buf.len() < 12 {
        return Err(err("DNS packet shorter than the header"));
    }
    let flags = read_u16(&buf[2..4]);
    if flags & 0x8000 == 0 {
        return Err(err("DNS packet is a query, not a response"));
    }
    let rcode = flags & 0x000F;
    if rcode != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("DNS server returned error rcode {rcode}"),
        ));
    }
    let qdcount = read_u16(&buf[4..6]) as usize;
    let ancount = read_u16(&buf[6..8]) as usize;
    let mut pos = 12;
    for _ in 0..qdcount {
        pos = skip_question(buf, pos)?;
    }
    let mut answers = Vec::new();
    for _ in 0..ancount {
        let (name, next) = decode_name(buf, pos)?;
        pos = next;
        if pos + 10 > buf.len() {
            return Err(err("DNS answer header runs past the packet"));
        }
        let qtype = read_u16(&buf[pos..pos + 2]);
        let rdlen = read_u16(&buf[pos + 8..pos + 10]) as usize;
        let ttl = read_u32(&buf[pos + 4..pos + 8]);
        pos += 10;
        if pos + rdlen > buf.len() {
            return Err(err("DNS answer RDATA runs past the packet"));
        }
        let rdata = &buf[pos..pos + rdlen];
        match qtype {
            QTYPE_A if rdlen == 4 => answers.push(DnsAnswer {
                name,
                qtype,
                ttl,
                addr: IpAddr::V4(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3])),
            }),
            QTYPE_AAAA if rdlen == 16 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(rdata);
                answers.push(DnsAnswer {
                    name,
                    qtype,
                    ttl,
                    addr: IpAddr::V6(Ipv6Addr::from(b)),
                });
            }
            _ => {} // other types (or wrong-length A/AAAA) are skipped
        }
        pos += rdlen;
    }
    Ok(answers)
}

/// Resolve `name` (A records) against `server` (`host` or
/// `host:port`, default port 53). Tries each resolved server address
/// in turn, two attempts each, 3 s per attempt. The reply id must
/// match the query id — a stray or spoofed reply for another query
/// is an error, not an answer.
pub fn resolve(server: &str, name: &str) -> io::Result<Vec<DnsAnswer>> {
    resolve_timeout(server, name, Duration::from_secs(3))
}

/// `resolve` with an explicit per-attempt timeout (tests use a short
/// one so a dead server fails fast).
pub fn resolve_timeout(server: &str, name: &str, timeout: Duration) -> io::Result<Vec<DnsAnswer>> {
    let host = if server.contains(':') {
        server.to_string()
    } else {
        format!("{server}:{DNS_PORT}")
    };
    let addrs: Vec<SocketAddr> = host
        .to_socket_addrs()
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot resolve DNS server {server}: {e}"),
            )
        })?
        .collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("cannot resolve DNS server {server}"),
        ));
    }
    let mut last_err: Option<io::Error> = None;
    for addr in &addrs {
        for _ in 0..2 {
            match resolve_one(*addr, name, timeout) {
                Ok(answers) => return Ok(answers),
                Err(e) => last_err = Some(e),
            }
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::Other, "no DNS server address")))
}

fn resolve_one(addr: SocketAddr, name: &str, timeout: Duration) -> io::Result<Vec<DnsAnswer>> {
    let id = crate::dhcp::random_xid() as u16;
    let query = build_query(id, name, QTYPE_A)?;
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.connect(addr)?;
    sock.set_read_timeout(Some(timeout))?;
    sock.set_write_timeout(Some(timeout))?;
    sock.send(&query)?;
    let mut buf = [0u8; 2048];
    let n = sock.recv(&mut buf)?;
    if n < 2 || buf[0..2] != id.to_be_bytes() {
        return Err(err("DNS reply id does not match the query"));
    }
    parse_response(&buf[..n])
}

/// First `nameserver` entry in /etc/resolv.conf, if any. Used by
/// the `dracnet dns` CLI when no server is given on the command line.
///
/// Bug fixed 2026-11-26: the original loop used `?` on
/// `strip_prefix("nameserver")`, so the FIRST non-nameserver line
/// (the `# generated by dracnet` comment that `render_resolv_conf`
/// writes at the top) aborted the whole scan with `None` — the
/// guest's bare `dracnet dns example.com` then failed with "no DNS
/// server" even though /etc/resolv.conf held `nameserver 10.0.2.3`.
/// Non-nameserver lines and unparsable addresses are now skipped.
pub fn first_nameserver() -> Option<IpAddr> {
    let text = std::fs::read_to_string("/etc/resolv.conf").ok()?;
    first_nameserver_in(&text)
}

/// Pure scan of resolv.conf text (unit-tested; see below).
pub fn first_nameserver_in(text: &str) -> Option<IpAddr> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("nameserver") {
            continue;
        }
        if let Some(addr) = parts.next().and_then(|a| a.parse().ok()) {
            return Some(addr);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_encodes_example_com() {
        let pkt = build_query(0x1234, "example.com", QTYPE_A).unwrap();
        // Header: id, RD, QDCOUNT=1, rest 0.
        assert_eq!(
            &pkt[..12],
            &[0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]
        );
        // Question: 7example 3com 0, qtype A, qclass IN.
        assert_eq!(&pkt[12..], b"\x07example\x03com\x00\x00\x01\x00\x01");
    }

    #[test]
    fn encode_name_rules() {
        assert_eq!(encode_name("a.b").unwrap(), vec![1, b'a', 1, b'b', 0]);
        // Trailing dot is stripped.
        assert_eq!(encode_name("a.b.").unwrap(), encode_name("a.b").unwrap());
        // Empty name, empty label, over-long label, non-ASCII.
        assert!(encode_name("").is_err());
        assert!(encode_name("a..b").is_err());
        assert!(encode_name(&"x".repeat(64)).is_err());
        assert!(encode_name("münchen.de").is_err());
        assert!(encode_name(&format!("{}.com", "x".repeat(250))).is_err());
        // A 63-byte label is fine.
        assert!(encode_name(&format!("{}.com", "x".repeat(63))).is_ok());
    }

    #[test]
    fn build_query_rejects_bad_names() {
        assert!(build_query(1, "", QTYPE_A).is_err());
        assert!(build_query(1, "a..b", QTYPE_A).is_err());
    }

    /// Hand-built response for `example.com` A → 93.184.216.34,
    /// TTL 300, answer name as a compression pointer to the question.
    fn canned_response() -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&0x1234u16.to_be_bytes()); // id
        pkt.extend_from_slice(&0x8180u16.to_be_bytes()); // QR + RD + RA, RCODE 0
        pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
        pkt.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&encode_name("example.com").unwrap());
        pkt.extend_from_slice(&QTYPE_A.to_be_bytes());
        pkt.extend_from_slice(&QCLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&[0xC0, 0x0C]); // name = pointer to offset 12
        pkt.extend_from_slice(&QTYPE_A.to_be_bytes());
        pkt.extend_from_slice(&QCLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&300u32.to_be_bytes()); // TTL
        pkt.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH
        pkt.extend_from_slice(&[93, 184, 216, 34]);
        pkt
    }

    #[test]
    fn response_with_compression_parses() {
        let answers = parse_response(&canned_response()).unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].name, "example.com");
        assert_eq!(answers[0].qtype, QTYPE_A);
        assert_eq!(answers[0].ttl, 300);
        assert_eq!(answers[0].addr, IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)));
    }

    #[test]
    fn response_aaaa_and_skipped_types() {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&0x1234u16.to_be_bytes());
        pkt.extend_from_slice(&0x8180u16.to_be_bytes());
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&3u16.to_be_bytes()); // 3 answers
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&encode_name("example.com").unwrap());
        pkt.extend_from_slice(&QTYPE_AAAA.to_be_bytes());
        pkt.extend_from_slice(&QCLASS_IN.to_be_bytes());
        // Answer 1: CNAME (skipped).
        pkt.extend_from_slice(&[0xC0, 0x0C]);
        pkt.extend_from_slice(&5u16.to_be_bytes()); // CNAME
        pkt.extend_from_slice(&QCLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&60u32.to_be_bytes());
        pkt.extend_from_slice(&2u16.to_be_bytes());
        pkt.extend_from_slice(&[0xC0, 0x0C]);
        // Answer 2: AAAA.
        let v6 = Ipv6Addr::new(0x2606, 0x2800, 0x220, 0x1, 0x248, 0x1893, 0x25c8, 0x1946);
        pkt.extend_from_slice(&[0xC0, 0x0C]);
        pkt.extend_from_slice(&QTYPE_AAAA.to_be_bytes());
        pkt.extend_from_slice(&QCLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&300u32.to_be_bytes());
        pkt.extend_from_slice(&16u16.to_be_bytes());
        pkt.extend_from_slice(&v6.octets());
        // Answer 3: A with wrong RDLENGTH (skipped, not an error).
        pkt.extend_from_slice(&[0xC0, 0x0C]);
        pkt.extend_from_slice(&QTYPE_A.to_be_bytes());
        pkt.extend_from_slice(&QCLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&300u32.to_be_bytes());
        pkt.extend_from_slice(&3u16.to_be_bytes());
        pkt.extend_from_slice(&[1, 2, 3]);
        let answers = parse_response(&pkt).unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].qtype, QTYPE_AAAA);
        assert_eq!(answers[0].addr, IpAddr::V6(v6));
    }

    #[test]
    fn response_rejects_malformed_packets() {
        // Too short for a header.
        assert!(parse_response(&[0u8; 5]).is_err());
        // QR clear — a query, not a response.
        let q = build_query(1, "example.com", QTYPE_A).unwrap();
        assert!(parse_response(&q).is_err());
        // RCODE != 0 (NXDOMAIN = 3).
        let mut r = canned_response();
        r[3] = 0x83;
        assert!(parse_response(&r).is_err());
        // Truncated answer RDATA.
        let mut r = canned_response();
        r.truncate(r.len() - 2);
        assert!(parse_response(&r).is_err());
        // Compression pointer out of bounds.
        let mut r = canned_response();
        let ptr = r.len() - 6; // the 0xC0 byte of the answer name
        r[ptr + 1] = 0xFF;
        assert!(parse_response(&r).is_err());
        // Compression pointer loop (points at itself).
        let mut r = canned_response();
        let ptr = r.len() - 6;
        r[ptr] = 0xC0;
        r[ptr + 1] = (ptr & 0xFF) as u8;
        assert!(parse_response(&r).is_err());
        // Question truncated mid-name.
        let mut r = canned_response();
        r.truncate(16);
        assert!(parse_response(&r).is_err());
    }

    #[test]
    fn decode_name_uncompressed_and_pointer() {
        let buf = build_query(1, "www.example.com", QTYPE_A).unwrap();
        let (name, next) = decode_name(&buf, 12).unwrap();
        assert_eq!(name, "www.example.com");
        assert_eq!(next, 12 + 17); // 3www 7example 3com 0 = 17 bytes
    }

    /// A fake DNS server on loopback: answers queries with the
    /// canned response, echoing the client's id — or with a wrong
    /// id when `wrong_id` is set. Answers twice: the client retries
    /// once, and the second attempt must see the same fault, not a
    /// timeout that would mask it.
    fn run_fake_server(wrong_id: bool) -> (SocketAddr, std::thread::JoinHandle<()>) {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let addr = sock.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            for _ in 0..2 {
                let (n, peer) = match sock.recv_from(&mut buf) {
                    Ok(r) => r,
                    Err(_) => return,
                };
                let mut reply = canned_response();
                let id = if n >= 2 {
                    u16::from_be_bytes([buf[0], buf[1]])
                } else {
                    0x1234
                };
                let reply_id = if wrong_id { id.wrapping_add(1) } else { id };
                reply[0..2].copy_from_slice(&reply_id.to_be_bytes());
                if sock.send_to(&reply, peer).is_err() {
                    return;
                }
            }
        });
        (addr, handle)
    }

    #[test]
    fn resolve_against_fake_server() {
        let (server, handle) = run_fake_server(false);
        let answers =
            resolve_timeout(&server.to_string(), "example.com", Duration::from_secs(2)).unwrap();
        handle.join().unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].addr, IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)));
    }

    #[test]
    fn resolve_rejects_wrong_id() {
        let (server, handle) = run_fake_server(true);
        let err = resolve_timeout(&server.to_string(), "example.com", Duration::from_secs(2))
            .unwrap_err();
        handle.join().unwrap();
        assert!(err.to_string().contains("id does not match"));
    }

    #[test]
    fn resolve_times_out_without_server() {
        let err =
            resolve_timeout("127.0.0.1:1", "example.com", Duration::from_millis(100)).unwrap_err();
        // Two attempts x two addresses... one address here: the
        // error is a timeout either way; just require an error.
        let _ = err;
    }

    #[test]
    fn first_nameserver_skips_comments_and_blank_lines() {
        // The exact text render_resolv_conf writes: a comment line
        // first, then the nameserver. The old `?`-on-strip_prefix
        // implementation returned None on the comment line.
        let text = "# generated by dracnet — do not edit\nnameserver 10.0.2.3\n";
        assert_eq!(
            first_nameserver_in(text),
            Some(IpAddr::V4(Ipv4Addr::new(10, 0, 2, 3)))
        );
        // Blank lines, leading whitespace, a second nameserver
        // (first wins), and an unparsable nameserver line (skipped).
        let text = "\n  nameserver not-an-address\nnameserver 1.1.1.1\nnameserver 8.8.8.8\n";
        assert_eq!(
            first_nameserver_in(text),
            Some(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)))
        );
        assert_eq!(first_nameserver_in("# only a comment\n"), None);
        assert_eq!(first_nameserver_in(""), None);
    }
}
