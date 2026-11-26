//! Netlink message building and parsing — pure byte work, no syscalls.
//!
//! Layouts (all little-endian on x86_64; the kernel speaks host byte
//! order for netlink):
//! - `struct nlmsghdr`: `len u32, type u16, flags u16, seq u32, pid u32`
//!   (16 bytes), followed by the message body and then `struct rtattr`
//!   attributes, each 4-byte aligned.
//! - `struct rtattr`: `len u16, type u16`, payload `len - 4` bytes.
//! - `struct ifinfomsg`: `family u8, pad u8, type u16, index i32,
//!   flags u32, change u32` (16 bytes).
//! - `struct ifaddrmsg`: `family u8, prefixlen u8, flags u8, scope u8,
//!   index u32` (8 bytes).
//! - `struct rtmsg`: `family u8, dst_len u8, src_len u8, tos u8,
//!   table u8, protocol u8, scope u8, type u8, flags u32` (12 bytes).
//!
//! Every parser here validates lengths before reading, so a malformed
//! kernel reply (or a fuzzed buffer) is an `Err`, never a panic or an
//! out-of-bounds read.

use crate::sys;
use std::io;

/// Round `n` up to a multiple of 4 (netlink alignment).
pub fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// One parsed netlink message header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsgHeader {
    pub len: u32,
    pub msg_type: u16,
    pub flags: u16,
    pub seq: u32,
    pub pid: u32,
}

/// One parsed `rtattr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    pub attr_type: u16,
    pub payload: Vec<u8>,
}

/// Build a netlink request: header + `body` (+ attributes appended by
/// the caller via [`push_attr`]).
/// Build a MUTATING netlink request (`RTM_NEWLINK` / `RTM_NEWADDR` /
/// `RTM_NEWROUTE` and their `DEL` forms). Always sets `NLM_F_REQUEST`
/// as well as `NLM_F_ACK`: a mutating request without `NLM_F_REQUEST`
/// is ACKed with error 0 by the kernel but silently NOT applied —
/// found 2026-11-26 by strace on the VPS host (kernel
/// 6.8.0-1057-oracle): `dracnet link set <veth> up` sent a
/// well-formed `RTM_NEWLINK` (right index, `IFF_UP` in flags and
/// change), the kernel replied `NLMSG_ERROR error=0`, and the link
/// stayed DOWN; `ip link set up` (which sets `NLM_F_REQUEST`)
/// brought the same link up. `extra_flags` carries the per-call
/// flags (`NLM_F_CREATE` / `NLM_F_REPLACE` where wanted).
pub fn build_mutation_request(msg_type: u16, extra_flags: u16, seq: u32, body: &[u8]) -> Vec<u8> {
    build_request(
        msg_type,
        sys::NLM_F_REQUEST | sys::NLM_F_ACK | extra_flags,
        seq,
        body,
    )
}

/// Build an `RTM_NEWLINK` request creating a WireGuard interface
/// named `name`: `IFLA_IFNAME` plus nested `IFLA_LINKINFO` with
/// `IFLA_INFO_KIND="wireguard"`. `NLM_F_CREATE | NLM_F_EXCL` so a
/// taken name fails instead of silently reusing the interface.
pub fn build_link_add_wireguard(name: &str, seq: u32) -> Vec<u8> {
    let info = IfInfoMsg {
        family: sys::AF_UNSPEC,
        if_type: 0,
        index: 0,
        flags: 0,
        change: 0,
    };
    let mut msg = build_mutation_request(
        sys::RTM_NEWLINK,
        sys::NLM_F_CREATE | sys::NLM_F_EXCL,
        seq,
        &info.to_bytes(),
    );
    let mut ifname = name.as_bytes().to_vec();
    ifname.push(0);
    push_attr(&mut msg, sys::IFLA_IFNAME, &ifname);
    let mut linkinfo = Vec::new();
    append_attr(&mut linkinfo, sys::IFLA_INFO_KIND, b"wireguard\0");
    push_attr(&mut msg, sys::IFLA_LINKINFO, &linkinfo);
    msg
}

pub fn build_request(msg_type: u16, flags: u16, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(sys::NLMSG_HDRLEN + body.len());
    msg.extend_from_slice(&(sys::NLMSG_HDRLEN as u32 + body.len() as u32).to_le_bytes());
    msg.extend_from_slice(&msg_type.to_le_bytes());
    msg.extend_from_slice(&flags.to_le_bytes());
    msg.extend_from_slice(&seq.to_le_bytes());
    msg.extend_from_slice(&0u32.to_le_bytes()); // pid: 0 = kernel
    msg.extend_from_slice(body);
    msg
}

/// Append one `rtattr` (`type`, `payload`) to a bare attribute stream
/// (no header length fixup — use [`push_attr`] for full messages built
/// by [`build_request`]). Payloads are padded to 4 bytes; the attribute
/// length records the unpadded size.
pub fn append_attr(buf: &mut Vec<u8>, attr_type: u16, payload: &[u8]) {
    let len = 4 + payload.len();
    buf.extend_from_slice(&(len as u16).to_le_bytes());
    buf.extend_from_slice(&attr_type.to_le_bytes());
    buf.extend_from_slice(payload);
    let pad = align4(len) - len;
    buf.extend(std::iter::repeat_n(0u8, pad));
}

/// Append one `rtattr` (`type`, `payload`) to a message built by
/// [`build_request`], fixing up the header length. Payloads are padded
/// to 4 bytes; the attribute length records the unpadded size.
pub fn push_attr(msg: &mut Vec<u8>, attr_type: u16, payload: &[u8]) {
    append_attr(msg, attr_type, payload);
    let total = msg.len() as u32;
    msg[0..4].copy_from_slice(&total.to_le_bytes());
}

/// Parse the header at the start of `buf`. The caller must have already
/// checked that `buf` holds at least one full message.
pub fn parse_header(buf: &[u8]) -> io::Result<MsgHeader> {
    if buf.len() < sys::NLMSG_HDRLEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "netlink message shorter than nlmsghdr",
        ));
    }
    let len = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    if len < sys::NLMSG_HDRLEN as u32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "netlink message length below nlmsghdr size",
        ));
    }
    if len as usize > buf.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "netlink message length exceeds buffer",
        ));
    }
    Ok(MsgHeader {
        len,
        msg_type: u16::from_le_bytes(buf[4..6].try_into().unwrap()),
        flags: u16::from_le_bytes(buf[6..8].try_into().unwrap()),
        seq: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
        pid: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
    })
}

/// Iterate the messages in one `recv` buffer. Stops (with `Ok`) at the
/// end of the buffer; a truncated message is an `Err`.
pub fn parse_messages(buf: &[u8]) -> io::Result<Vec<(MsgHeader, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < buf.len() {
        let remaining = &buf[off..];
        if remaining.len() < sys::NLMSG_HDRLEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing bytes shorter than nlmsghdr",
            ));
        }
        let hdr = parse_header(remaining)?;
        let body = remaining[sys::NLMSG_HDRLEN..hdr.len as usize].to_vec();
        out.push((hdr, body));
        off += align4(hdr.len as usize);
    }
    Ok(out)
}

/// Parse the attribute stream that follows a fixed-size body. Stops at
/// the end of `buf`; a truncated or under-long attribute is an `Err`.
/// Unknown attribute types are kept — the caller decides what to use.
pub fn parse_attrs(buf: &[u8]) -> io::Result<Vec<Attr>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < buf.len() {
        let remaining = &buf[off..];
        if remaining.len() < 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing bytes shorter than rtattr header",
            ));
        }
        let len = u16::from_le_bytes(remaining[0..2].try_into().unwrap()) as usize;
        let attr_type = u16::from_le_bytes(remaining[2..4].try_into().unwrap());
        if len < 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "rtattr length below header size",
            ));
        }
        if len > remaining.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "rtattr length exceeds buffer",
            ));
        }
        out.push(Attr {
            attr_type,
            payload: remaining[4..len].to_vec(),
        });
        off += align4(len);
    }
    Ok(out)
}

/// Decode an `NLMSG_ERROR` body: `i32 error` (0 = ACK) followed by the
/// original header. Returns `Ok(())` for an ACK, `Err` carrying the
/// negated errno otherwise.
pub fn parse_error(body: &[u8]) -> io::Result<()> {
    if body.len() < sys::NLMSGERR_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "NLMSG_ERROR body shorter than nlmsgerr",
        ));
    }
    let err = i32::from_le_bytes(body[0..4].try_into().unwrap());
    if err == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(-err))
    }
}

/// `struct ifinfomsg` (16 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IfInfoMsg {
    pub family: u8,
    pub if_type: u16,
    pub index: i32,
    pub flags: u32,
    pub change: u32,
}

impl IfInfoMsg {
    pub fn parse(body: &[u8]) -> io::Result<Self> {
        if body.len() < 16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ifinfomsg shorter than 16 bytes",
            ));
        }
        Ok(IfInfoMsg {
            family: body[0],
            if_type: u16::from_le_bytes(body[2..4].try_into().unwrap()),
            index: i32::from_le_bytes(body[4..8].try_into().unwrap()),
            flags: u32::from_le_bytes(body[8..12].try_into().unwrap()),
            change: u32::from_le_bytes(body[12..16].try_into().unwrap()),
        })
    }

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = self.family;
        b[2..4].copy_from_slice(&self.if_type.to_le_bytes());
        b[4..8].copy_from_slice(&self.index.to_le_bytes());
        b[8..12].copy_from_slice(&self.flags.to_le_bytes());
        b[12..16].copy_from_slice(&self.change.to_le_bytes());
        b
    }
}

/// `struct ifaddrmsg` (8 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IfAddrMsg {
    pub family: u8,
    pub prefixlen: u8,
    pub flags: u8,
    pub scope: u8,
    pub index: u32,
}

impl IfAddrMsg {
    pub fn parse(body: &[u8]) -> io::Result<Self> {
        if body.len() < 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ifaddrmsg shorter than 8 bytes",
            ));
        }
        Ok(IfAddrMsg {
            family: body[0],
            prefixlen: body[1],
            flags: body[2],
            scope: body[3],
            index: u32::from_le_bytes(body[4..8].try_into().unwrap()),
        })
    }

    pub fn to_bytes(&self) -> [u8; 8] {
        let mut b = [0u8; 8];
        b[0] = self.family;
        b[1] = self.prefixlen;
        b[2] = self.flags;
        b[3] = self.scope;
        b[4..8].copy_from_slice(&self.index.to_le_bytes());
        b
    }
}

/// `struct rtmsg` (12 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtMsg {
    pub family: u8,
    pub dst_len: u8,
    pub src_len: u8,
    pub tos: u8,
    pub table: u8,
    pub protocol: u8,
    pub scope: u8,
    pub route_type: u8,
    pub flags: u32,
}

impl RtMsg {
    pub fn parse(body: &[u8]) -> io::Result<Self> {
        if body.len() < 12 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "rtmsg shorter than 12 bytes",
            ));
        }
        Ok(RtMsg {
            family: body[0],
            dst_len: body[1],
            src_len: body[2],
            tos: body[3],
            table: body[4],
            protocol: body[5],
            scope: body[6],
            route_type: body[7],
            flags: u32::from_le_bytes(body[8..12].try_into().unwrap()),
        })
    }

    pub fn to_bytes(&self) -> [u8; 12] {
        let mut b = [0u8; 12];
        b[0] = self.family;
        b[1] = self.dst_len;
        b[2] = self.src_len;
        b[3] = self.tos;
        b[4] = self.table;
        b[5] = self.protocol;
        b[6] = self.scope;
        b[7] = self.route_type;
        b[8..12].copy_from_slice(&self.flags.to_le_bytes());
        b
    }
}

/// Read a `u32` attribute payload.
pub fn attr_u32(attr: &Attr) -> io::Result<u32> {
    if attr.payload.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "attribute payload shorter than u32",
        ));
    }
    Ok(u32::from_le_bytes(attr.payload[0..4].try_into().unwrap()))
}

/// Read a NUL-terminated string attribute payload.
pub fn attr_string(attr: &Attr) -> io::Result<String> {
    let end = attr
        .payload
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(attr.payload.len());
    String::from_utf8(attr.payload[..end].to_vec())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "attribute is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align4_rounds_up() {
        assert_eq!(align4(0), 0);
        assert_eq!(align4(1), 4);
        assert_eq!(align4(4), 4);
        assert_eq!(align4(5), 8);
        assert_eq!(align4(16), 16);
        assert_eq!(align4(17), 20);
    }

    #[test]
    fn build_link_add_wireguard_shape() {
        let msg = build_link_add_wireguard("wg0", 9);
        let hdr = parse_header(&msg).unwrap();
        assert_eq!(hdr.msg_type, sys::RTM_NEWLINK);
        assert_ne!(hdr.flags & sys::NLM_F_REQUEST, 0);
        assert_ne!(hdr.flags & sys::NLM_F_ACK, 0);
        assert_ne!(hdr.flags & sys::NLM_F_CREATE, 0);
        assert_ne!(hdr.flags & sys::NLM_F_EXCL, 0);
        assert_eq!(hdr.seq, 9);
        let attrs = parse_attrs(&msg[sys::NLMSG_HDRLEN + 16..]).unwrap();
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0].attr_type, sys::IFLA_IFNAME);
        assert_eq!(attrs[0].payload, b"wg0\0");
        assert_eq!(attrs[1].attr_type, sys::IFLA_LINKINFO);
        let nested = parse_attrs(&attrs[1].payload).unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].attr_type, sys::IFLA_INFO_KIND);
        assert_eq!(nested[0].payload, b"wireguard\0");
    }

    #[test]
    fn build_mutation_request_always_sets_request_and_ack() {
        // Regression (found 2026-11-26, strace on the VPS host): a
        // mutating request without NLM_F_REQUEST is ACKed error 0
        // but silently not applied by the kernel. Every mutation
        // must therefore carry NLM_F_REQUEST | NLM_F_ACK, with the
        // caller's extra flags preserved.
        for extra in [0u16, sys::NLM_F_CREATE | sys::NLM_F_REPLACE] {
            let msg = build_mutation_request(sys::RTM_NEWLINK, extra, 7, &[0u8; 16]);
            let hdr = parse_header(&msg).unwrap();
            assert_ne!(hdr.flags & sys::NLM_F_REQUEST, 0);
            assert_ne!(hdr.flags & sys::NLM_F_ACK, 0);
            assert_eq!(hdr.flags & extra, extra);
            assert_eq!(hdr.msg_type, sys::RTM_NEWLINK);
            assert_eq!(hdr.seq, 7);
        }
    }

    #[test]
    fn build_request_header_fields() {
        let msg = build_request(
            sys::RTM_GETLINK,
            sys::NLM_F_REQUEST | sys::NLM_F_DUMP,
            42,
            &[],
        );
        assert_eq!(msg.len(), sys::NLMSG_HDRLEN);
        let hdr = parse_header(&msg).unwrap();
        assert_eq!(hdr.len as usize, sys::NLMSG_HDRLEN);
        assert_eq!(hdr.msg_type, sys::RTM_GETLINK);
        assert_eq!(hdr.flags, sys::NLM_F_REQUEST | sys::NLM_F_DUMP);
        assert_eq!(hdr.seq, 42);
        assert_eq!(hdr.pid, 0);
    }

    #[test]
    fn append_attr_keeps_first_attr_type() {
        // Regression: push_attr rewrites bytes [0..4] (the message
        // header length), so using it on a bare attribute stream
        // corrupts the first attribute's type field. append_attr must
        // not touch the stream's first 4 bytes.
        let mut buf = Vec::new();
        append_attr(&mut buf, sys::IFLA_IFNAME, b"eth0\0");
        append_attr(&mut buf, sys::IFLA_MTU, &1500u32.to_le_bytes());
        let attrs = parse_attrs(&buf).unwrap();
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0].attr_type, sys::IFLA_IFNAME);
        assert_eq!(attr_string(&attrs[0]).unwrap(), "eth0");
        assert_eq!(attr_u32(&attrs[1]).unwrap(), 1500);
    }

    #[test]
    fn push_attr_round_trip() {
        let mut msg = build_request(sys::RTM_NEWLINK, sys::NLM_F_REQUEST, 1, &[0u8; 16]);
        push_attr(&mut msg, sys::IFLA_IFNAME, b"eth0\0");
        push_attr(&mut msg, sys::IFLA_MTU, &1500u32.to_le_bytes());
        let hdr = parse_header(&msg).unwrap();
        assert_eq!(hdr.len as usize, msg.len());
        let attrs = parse_attrs(&msg[sys::NLMSG_HDRLEN + 16..]).unwrap();
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0].attr_type, sys::IFLA_IFNAME);
        assert_eq!(attr_string(&attrs[0]).unwrap(), "eth0");
        assert_eq!(attrs[1].attr_type, sys::IFLA_MTU);
        assert_eq!(attr_u32(&attrs[1]).unwrap(), 1500);
    }

    #[test]
    fn parse_messages_multipart() {
        let m1 = build_request(sys::RTM_NEWLINK, sys::NLM_F_MULTI, 7, &[1, 2, 3, 4]);
        let m2 = build_request(sys::NLMSG_DONE, sys::NLM_F_MULTI, 7, &[]);
        let mut buf = m1.clone();
        buf.extend_from_slice(&m2);
        let msgs = parse_messages(&buf).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].0.msg_type, sys::RTM_NEWLINK);
        assert_eq!(msgs[0].1, vec![1, 2, 3, 4]);
        assert_eq!(msgs[1].0.msg_type, sys::NLMSG_DONE);
    }

    #[test]
    fn parse_header_rejects_truncated() {
        assert!(parse_header(&[0u8; 8]).is_err());
        let mut bad = build_request(sys::RTM_GETLINK, 0, 1, &[]);
        bad[0] = 4; // length below header size
        assert!(parse_header(&bad).is_err());
        let mut bad2 = build_request(sys::RTM_GETLINK, 0, 1, &[]);
        bad2[0] = 200; // length beyond buffer
        assert!(parse_header(&bad2).is_err());
    }

    #[test]
    fn parse_attrs_rejects_bad_lengths() {
        // length 2 < header size
        assert!(parse_attrs(&[2, 0, 0, 0]).is_err());
        // length 12 but only 8 bytes present
        assert!(parse_attrs(&[12, 0, 0, 0, 1, 2, 3, 4]).is_err());
        // trailing 2 bytes
        assert!(parse_attrs(&[8, 0, 3, 0, b'e', b't', b'h', 0, 9, 9]).is_err());
    }

    #[test]
    fn parse_error_ack_and_errno() {
        assert!(parse_error(&0i32.to_le_bytes()).is_ok());
        let e = parse_error(&(-17i32).to_le_bytes()).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(17)); // EEXIST
        assert!(parse_error(&[1, 2]).is_err());
    }

    #[test]
    fn ifinfomsg_round_trip() {
        let m = IfInfoMsg {
            family: 0,
            if_type: 1,
            index: 2,
            flags: sys::IFF_UP | sys::IFF_RUNNING,
            change: 0,
        };
        assert_eq!(IfInfoMsg::parse(&m.to_bytes()).unwrap(), m);
        assert!(IfInfoMsg::parse(&[0u8; 8]).is_err());
    }

    #[test]
    fn ifaddrmsg_round_trip() {
        let m = IfAddrMsg {
            family: sys::AF_INET,
            prefixlen: 24,
            flags: 0,
            scope: 0,
            index: 3,
        };
        assert_eq!(IfAddrMsg::parse(&m.to_bytes()).unwrap(), m);
        assert!(IfAddrMsg::parse(&[0u8; 4]).is_err());
    }

    #[test]
    fn rtmsg_round_trip() {
        let m = RtMsg {
            family: sys::AF_INET,
            dst_len: 0,
            src_len: 0,
            tos: 0,
            table: sys::RT_TABLE_MAIN,
            protocol: 2,
            scope: sys::RT_SCOPE_UNIVERSE,
            route_type: sys::RTN_UNICAST,
            flags: 0,
        };
        assert_eq!(RtMsg::parse(&m.to_bytes()).unwrap(), m);
        assert!(RtMsg::parse(&[0u8; 8]).is_err());
    }

    #[test]
    fn attr_string_stops_at_nul() {
        let a = Attr {
            attr_type: 3,
            payload: b"lo\0junk".to_vec(),
        };
        assert_eq!(attr_string(&a).unwrap(), "lo");
        let bad = Attr {
            attr_type: 3,
            payload: vec![0xff, 0xfe],
        };
        assert!(attr_string(&bad).is_err());
        let short = Attr {
            attr_type: 4,
            payload: vec![1, 2],
        };
        assert!(attr_u32(&short).is_err());
    }
}
