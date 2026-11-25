//! `dractime` — SNTP client (Phase 5, M2).
//!
//! A minimal SNTP client over UDP, no external crates: it builds the
//! 48-byte NTP request, parses the server's reply, and reports the
//! clock offset and round-trip delay. Setting the system clock
//! (`set_system_time`, via `settimeofday`) needs `CAP_SYS_TIME` —
//! root in the guest — so `query` (read-only) and `set` are separate
//! operations; the host smoke test uses `query` only, and M4
//! exercises `set` in QEMU as root.
//!
//! Timestamps are NTP fixed-point (seconds since 1900-01-01,
//! 32-bit seconds + 32-bit fraction). The conversion to `f64` Unix
//! seconds is exact: a `u32` fraction over 2^32 is a binary fraction
//! with at most 32 significant bits, well inside `f64`'s 53-bit
//! mantissa.

use crate::sys;
use std::io;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Seconds between the NTP epoch (1900-01-01) and the Unix epoch.
pub const NTP_UNIX_OFFSET: u64 = 2_208_988_800;

/// NTP packet size.
pub const NTP_PACKET_LEN: usize = 48;

/// One completed SNTP exchange.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NtpSample {
    /// Clock offset: add this to the local clock to match the server.
    /// `((t2 - t1) + (t3 - t4)) / 2`, in seconds.
    pub offset_secs: f64,
    /// Round-trip delay `(t4 - t1) - (t3 - t2)`, in seconds.
    pub delay_secs: f64,
    /// Server's transmit timestamp as Unix seconds.
    pub server_unix: f64,
    /// Server stratum (1 = reference clock, 16 = unsynchronised).
    pub stratum: u8,
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Current time as `f64` Unix seconds.
pub fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn unix_to_ntp(unix: f64) -> (u32, u32) {
    let ntp = unix + NTP_UNIX_OFFSET as f64;
    let secs = ntp.trunc() as u64 as u32;
    let frac = ((ntp.fract()) * 4294967296.0) as u64 as u32;
    (secs, frac)
}

fn ntp_to_unix(secs: u32, frac: u32) -> f64 {
    secs as f64 + (frac as f64 / 4294967296.0) - NTP_UNIX_OFFSET as f64
}

/// Build a client request (LI=0, VN=4, Mode=3) with `now` as the
/// transmit timestamp. Returns the packet and the transmit timestamp
/// as Unix seconds (needed to validate the server's echo).
pub fn build_request(now: f64) -> ([u8; NTP_PACKET_LEN], f64) {
    let mut pkt = [0u8; NTP_PACKET_LEN];
    pkt[0] = 0x23; // LI 0, VN 4, Mode 3 (client)
    let (secs, frac) = unix_to_ntp(now);
    pkt[40..44].copy_from_slice(&secs.to_be_bytes());
    pkt[44..48].copy_from_slice(&frac.to_be_bytes());
    (pkt, now)
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Parse a server reply. `t1` is when the request was sent and `t4`
/// when the reply arrived (both Unix seconds, local clock); `req_tx`
/// is the transmit timestamp the request carried — the server must
/// echo it in the originate field, or the reply is not ours.
pub fn parse_response(buf: &[u8], t1: f64, t4: f64, req_tx: f64) -> io::Result<NtpSample> {
    if buf.len() < NTP_PACKET_LEN {
        return Err(err(format!(
            "NTP reply too short: {} bytes (need 48)",
            buf.len()
        )));
    }
    let b0 = buf[0];
    let version = (b0 >> 3) & 0x7;
    let mode = b0 & 0x7;
    if version != 3 && version != 4 {
        return Err(err(format!("unsupported NTP version {version}")));
    }
    if mode != 4 {
        return Err(err(format!("NTP reply mode {mode} is not server mode (4)")));
    }
    let stratum = buf[1];
    if stratum == 0 {
        return Err(err("server sent stratum 0 (kiss-of-death)"));
    }
    if stratum > 15 {
        return Err(err(format!("invalid stratum {stratum}")));
    }
    let originate = ntp_to_unix(read_u32(buf, 24), read_u32(buf, 28));
    if (originate - req_tx).abs() > 1e-6 {
        return Err(err("originate timestamp does not match our request"));
    }
    // A zero NTP timestamp is the year 1900, not "no timestamp" —
    // check the raw fields, since converting 0 gives Unix
    // -2208988800, which a `== 0.0` test would never catch.
    let t2_raw = (read_u32(buf, 32), read_u32(buf, 36));
    let t3_raw = (read_u32(buf, 40), read_u32(buf, 44));
    if t2_raw == (0, 0) || t3_raw == (0, 0) {
        return Err(err("server sent a zero receive/transmit timestamp"));
    }
    let t2 = ntp_to_unix(t2_raw.0, t2_raw.1);
    let t3 = ntp_to_unix(t3_raw.0, t3_raw.1);
    let offset = ((t2 - t1) + (t3 - t4)) / 2.0;
    let delay = (t4 - t1) - (t3 - t2);
    Ok(NtpSample {
        offset_secs: offset,
        delay_secs: delay,
        server_unix: t3,
        stratum,
    })
}

/// Query one NTP server (`host` or `host:123`) with a per-attempt
/// timeout. Two attempts: a lost UDP packet is retried once, and a
/// second resolved address is tried if the first fails.
pub fn query(server: &str, timeout: Duration) -> io::Result<NtpSample> {
    let host = if server.contains(':') {
        server.to_string()
    } else {
        format!("{server}:123")
    };
    let addrs: Vec<_> = host
        .to_socket_addrs()
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot resolve {server}: {e}"),
            )
        })?
        .collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("cannot resolve {server}"),
        ));
    }
    let mut last_err: Option<io::Error> = None;
    for addr in &addrs {
        for _attempt in 0..2 {
            match query_one(*addr, timeout) {
                Ok(sample) => return Ok(sample),
                Err(e) => last_err = Some(e),
            }
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::Other, "no NTP server address")))
}

fn query_one(addr: std::net::SocketAddr, timeout: Duration) -> io::Result<NtpSample> {
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.connect(addr)?;
    sock.set_read_timeout(Some(timeout))?;
    sock.set_write_timeout(Some(timeout))?;
    let t1 = now_unix();
    let (pkt, req_tx) = build_request(t1);
    sock.send(&pkt)?;
    let mut buf = [0u8; 512];
    let n = sock.recv(&mut buf)?;
    let t4 = now_unix();
    parse_response(&buf[..n], t1, t4, req_tx)
}

/// Set the system clock to `unix_secs` (via `settimeofday`).
/// Needs `CAP_SYS_TIME` — root in the guest. Fails with `EPERM`
/// for an unprivileged caller, which is correct behaviour, not a bug.
pub fn set_system_time(unix_secs: f64) -> io::Result<()> {
    sys::set_time(unix_secs.trunc() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a canned server reply for known t1..t4. The server is
    /// 0.5 s ahead of the client; the network delay is 0.1 s.
    fn canned_reply() -> ([u8; NTP_PACKET_LEN], f64, f64, f64, f64) {
        let t1 = 1_700_000_000.0;
        let t4 = t1 + 0.1;
        let t2 = t1 + 0.5 + 0.05; // server receives 50 ms in, 0.5 s ahead
        let t3 = t2 + 0.001; // server answers 1 ms later
        let mut pkt = [0u8; NTP_PACKET_LEN];
        pkt[0] = 0x24; // LI 0, VN 4, Mode 4 (server)
        pkt[1] = 2; // stratum 2
        let (s, f) = unix_to_ntp(t1);
        pkt[24..28].copy_from_slice(&s.to_be_bytes());
        pkt[28..32].copy_from_slice(&f.to_be_bytes());
        let (s, f) = unix_to_ntp(t2);
        pkt[32..36].copy_from_slice(&s.to_be_bytes());
        pkt[36..40].copy_from_slice(&f.to_be_bytes());
        let (s, f) = unix_to_ntp(t3);
        pkt[40..44].copy_from_slice(&s.to_be_bytes());
        pkt[44..48].copy_from_slice(&f.to_be_bytes());
        (pkt, t1, t4, t1, t3)
    }

    #[test]
    fn request_shape() {
        let (pkt, tx) = build_request(1_700_000_000.5);
        assert_eq!(pkt[0], 0x23);
        assert_eq!(pkt.len(), 48);
        // Transmit timestamp round-trips through NTP fixed-point.
        let back = ntp_to_unix(read_u32(&pkt, 40), read_u32(&pkt, 44));
        assert!((back - 1_700_000_000.5).abs() < 1e-6);
        assert!((tx - 1_700_000_000.5).abs() < 1e-9);
    }

    #[test]
    fn parse_canned_offset_and_delay() {
        let (pkt, t1, t4, req_tx, t3) = canned_reply();
        let s = parse_response(&pkt, t1, t4, req_tx).unwrap();
        // offset = ((t2-t1)+(t3-t4))/2 = (0.55 + 0.451)/2 = 0.5005
        assert!(
            (s.offset_secs - 0.5005).abs() < 1e-6,
            "offset {}",
            s.offset_secs
        );
        // delay = (t4-t1)-(t3-t2) = 0.1 - 0.001 = 0.099
        assert!(
            (s.delay_secs - 0.099).abs() < 1e-6,
            "delay {}",
            s.delay_secs
        );
        assert!((s.server_unix - t3).abs() < 1e-6);
        assert_eq!(s.stratum, 2);
    }

    #[test]
    fn parse_rejects_bad_packets() {
        let (pkt, t1, t4, req_tx, _) = canned_reply();
        // Too short.
        assert!(parse_response(&pkt[..20], t1, t4, req_tx).is_err());
        // Client mode, not server.
        let mut bad = pkt;
        bad[0] = 0x23;
        assert!(parse_response(&bad, t1, t4, req_tx).is_err());
        // Version 2.
        let mut bad = pkt;
        bad[0] = 0x14;
        assert!(parse_response(&bad, t1, t4, req_tx).is_err());
        // Stratum 0 (kiss-of-death).
        let mut bad = pkt;
        bad[1] = 0;
        assert!(parse_response(&bad, t1, t4, req_tx).is_err());
        // Stratum 16 (unsynchronised).
        let mut bad = pkt;
        bad[1] = 16;
        assert!(parse_response(&bad, t1, t4, req_tx).is_err());
        // Originate mismatch.
        assert!(parse_response(&pkt, t1, t4, req_tx + 60.0).is_err());
        // Zero transmit timestamp.
        let mut bad = pkt;
        bad[40..48].copy_from_slice(&[0u8; 8]);
        assert!(parse_response(&bad, t1, t4, req_tx).is_err());
    }

    #[test]
    fn ntp_epoch_round_trip() {
        // 1970-01-01 00:00:00 UTC is NTP second 2_208_988_800.
        let (s, f) = unix_to_ntp(0.0);
        assert_eq!(s, 2_208_988_800);
        assert_eq!(f, 0);
        assert!((ntp_to_unix(s, f)).abs() < 1e-9);
    }

    /// Live test: query a real NTP server from the host. The host
    /// clock need not be accurate — only that a well-formed reply
    /// arrives with a sane offset (< 1 day) and delay (< 5 s).
    /// Skipped by failure, not by assumption: if the network blocks
    /// UDP/123 the test fails and the run must say so.
    #[test]
    fn live_query_pool() {
        let s = query("pool.ntp.org", Duration::from_secs(5)).unwrap();
        assert!(s.offset_secs.abs() < 86400.0, "offset {}", s.offset_secs);
        assert!(
            s.delay_secs >= 0.0 && s.delay_secs < 5.0,
            "delay {}",
            s.delay_secs
        );
        assert!((1..=15).contains(&s.stratum));
    }
}
