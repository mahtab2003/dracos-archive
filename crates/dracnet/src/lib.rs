//! dracnet — dracOS network manager (Phase 5, M2).
//!
//! Netlink link/address/route management over `NETLINK_ROUTE`, with no
//! external crates: sockets and message framing go through the FFI in
//! [`sys`] and the pure builders/parsers in [`netlink`].
//!
//! Read operations (`list_links`, `list_addrs`, `list_routes`) need no
//! privileges. Mutating operations (`link_set_up`, `addr_add`,
//! `addr_del`, `route_add`, `route_del`) need `CAP_NET_ADMIN` — in the
//! guest that means root; on the host they fail with `EPERM` for an
//! unprivileged caller, which is the correct behaviour, not a bug.
//!
//! DHCPv4 ([`dhcp`]) and DNS ([`dns`]) are packet layers plus their
//! UDP exchanges (M4): the DHCP DISCOVER→OFFER→REQUEST→ACK client
//! and the stub resolver with reply-id checks. Profiles
//! ([`profile`]), `dracwall` ([`wall`]) and `dractime` ([`time`])
//! are implemented in this milestone; their live application (DHCP
//! lease, `nft` apply, clock set) is exercised in M4. Wi-Fi
//! ([`wifi`], M5) renders `wpa_supplicant.conf` and drives the
//! daemon over its control interface; the radio itself is exercised
//! in the M5 QEMU scenario. VPN ([`vpn`], M6) parses WireGuard
//! profiles, renders `wg setconf` configs and brings tunnels up
//! over netlink + the `wg` binary; captive-portal detection
//! ([`portal`], M6) probes a plain-HTTP URL and classifies the
//! answer as online, portal, or offline. Offline mode
//! ([`offline`], M6b) tears every non-loopback interface down
//! (tunnels deleted, Wi-Fi disconnected) while the firewall stays
//! up, and restores the network by re-applying the profiles.

pub mod crypto;
pub mod dhcp;
pub mod dns;
pub mod netlink;
pub mod offline;
pub mod portal;
pub mod profile;
pub mod sys;
pub mod time;
pub mod tui;
pub mod vpn;
pub mod wall;
pub mod wifi;

use std::ffi::c_int;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// One network interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub index: i32,
    pub name: String,
    pub flags: u32,
    pub mtu: Option<u32>,
    pub hwaddr: Vec<u8>,
    pub operstate: Option<u8>,
}

impl Link {
    pub fn is_up(&self) -> bool {
        self.flags & sys::IFF_UP != 0
    }
    pub fn is_loopback(&self) -> bool {
        self.flags & sys::IFF_LOOPBACK != 0
    }
    pub fn is_running(&self) -> bool {
        self.flags & sys::IFF_RUNNING != 0
    }
    /// Short flag string, e.g. `UP,BROADCAST,RUNNING,MULTICAST`.
    pub fn flag_string(&self) -> String {
        let mut parts = Vec::new();
        if self.flags & sys::IFF_UP != 0 {
            parts.push("UP");
        }
        if self.flags & sys::IFF_BROADCAST != 0 {
            parts.push("BROADCAST");
        }
        if self.flags & sys::IFF_LOOPBACK != 0 {
            parts.push("LOOPBACK");
        }
        if self.flags & sys::IFF_RUNNING != 0 {
            parts.push("RUNNING");
        }
        if self.flags & sys::IFF_MULTICAST != 0 {
            parts.push("MULTICAST");
        }
        parts.join(",")
    }
}

/// One address assigned to an interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addr {
    pub family: u8,
    pub prefixlen: u8,
    pub index: u32,
    pub address: IpAddr,
    pub label: Option<String>,
}

/// One route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub family: u8,
    /// Destination network, or `None` for the default route.
    pub dst: Option<IpAddr>,
    pub dst_len: u8,
    pub gateway: Option<IpAddr>,
    pub oif: Option<u32>,
    pub metric: Option<u32>,
    pub table: u8,
    /// Origin protocol (`rtm_protocol`): `RTPROT_KERNEL` routes
    /// are owned by the kernel (connected, multicast, local) and
    /// must not be deleted by userspace — they go away on their own
    /// when the address or interface does.
    pub protocol: u8,
}

/// Parse `Link` from one `RTM_NEWLINK` body (ifinfomsg + attributes).
pub fn parse_link(body: &[u8]) -> io::Result<Link> {
    let info = netlink::IfInfoMsg::parse(body)?;
    let attrs = netlink::parse_attrs(&body[16..])?;
    let mut link = Link {
        index: info.index,
        name: String::new(),
        flags: info.flags,
        mtu: None,
        hwaddr: Vec::new(),
        operstate: None,
    };
    for attr in &attrs {
        match attr.attr_type {
            sys::IFLA_IFNAME => link.name = netlink::attr_string(attr)?,
            sys::IFLA_MTU => link.mtu = Some(netlink::attr_u32(attr)?),
            sys::IFLA_ADDRESS => link.hwaddr = attr.payload.clone(),
            sys::IFLA_OPERSTATE => {
                if !attr.payload.is_empty() {
                    link.operstate = Some(attr.payload[0]);
                }
            }
            _ => {}
        }
    }
    if link.name.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RTM_NEWLINK without IFLA_IFNAME",
        ));
    }
    Ok(link)
}

/// Parse `Addr` from one `RTM_NEWADDR` body (ifaddrmsg + attributes).
pub fn parse_addr(body: &[u8]) -> io::Result<Addr> {
    let info = netlink::IfAddrMsg::parse(body)?;
    let attrs = netlink::parse_attrs(&body[8..])?;
    let mut addr = Addr {
        family: info.family,
        prefixlen: info.prefixlen,
        index: info.index,
        address: unspecified_for(info.family)?,
        label: None,
    };
    // IFA_LOCAL (peer address on point-to-point links) wins over
    // IFA_ADDRESS when both are present, regardless of order; either
    // is the address the interface answers on.
    let mut local: Option<IpAddr> = None;
    for attr in &attrs {
        match attr.attr_type {
            sys::IFA_ADDRESS => {
                addr.address = parse_ip(info.family, &attr.payload)?;
            }
            sys::IFA_LOCAL => {
                local = Some(parse_ip(info.family, &attr.payload)?);
            }
            sys::IFA_LABEL => addr.label = Some(netlink::attr_string(attr)?),
            _ => {}
        }
    }
    if let Some(l) = local {
        addr.address = l;
    }
    Ok(addr)
}

/// Parse `Route` from one `RTM_NEWROUTE` body (rtmsg + attributes).
pub fn parse_route(body: &[u8]) -> io::Result<Route> {
    let info = netlink::RtMsg::parse(body)?;
    let attrs = netlink::parse_attrs(&body[12..])?;
    let mut route = Route {
        family: info.family,
        dst: None,
        dst_len: info.dst_len,
        gateway: None,
        oif: None,
        metric: None,
        table: info.table,
        protocol: info.protocol,
    };
    for attr in &attrs {
        match attr.attr_type {
            sys::RTA_DST => route.dst = Some(parse_ip(info.family, &attr.payload)?),
            sys::RTA_GATEWAY => route.gateway = Some(parse_ip(info.family, &attr.payload)?),
            sys::RTA_OIF => route.oif = Some(netlink::attr_u32(attr)?),
            sys::RTA_PRIORITY => route.metric = Some(netlink::attr_u32(attr)?),
            _ => {}
        }
    }
    Ok(route)
}

fn unspecified_for(family: u8) -> io::Result<IpAddr> {
    match family {
        sys::AF_INET => Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        sys::AF_INET6 => Ok(IpAddr::V6(Ipv6Addr::UNSPECIFIED)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown address family in ifaddrmsg",
        )),
    }
}

fn parse_ip(family: u8, payload: &[u8]) -> io::Result<IpAddr> {
    match family {
        sys::AF_INET => {
            if payload.len() < 4 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPv4 attribute shorter than 4 bytes",
                ));
            }
            Ok(IpAddr::V4(Ipv4Addr::new(
                payload[0], payload[1], payload[2], payload[3],
            )))
        }
        sys::AF_INET6 => {
            if payload.len() < 16 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPv6 attribute shorter than 16 bytes",
                ));
            }
            let mut b = [0u8; 16];
            b.copy_from_slice(&payload[..16]);
            Ok(IpAddr::V6(Ipv6Addr::from(b)))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown address family in attribute",
        )),
    }
}

/// Parse `addr/prefix` CIDR notation (`192.168.1.10/24`,
/// `fd00::1/64`). The prefix must fit the family (≤32 / ≤128).
pub fn parse_cidr(text: &str) -> io::Result<(IpAddr, u8)> {
    let (addr_text, prefix_text) = text.split_once('/').ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "address must be in addr/prefix form",
        )
    })?;
    let addr: IpAddr = addr_text
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid IP address"))?;
    let prefix: u8 = prefix_text
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid prefix length"))?;
    let max = match addr {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    if prefix > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "prefix length exceeds address size",
        ));
    }
    Ok((addr, prefix))
}

fn ip_bytes(addr: &IpAddr) -> Vec<u8> {
    match addr {
        IpAddr::V4(v4) => v4.octets().to_vec(),
        IpAddr::V6(v6) => v6.octets().to_vec(),
    }
}

fn family_of(addr: &IpAddr) -> u8 {
    match addr {
        IpAddr::V4(_) => sys::AF_INET,
        IpAddr::V6(_) => sys::AF_INET6,
    }
}

/// A `NETLINK_ROUTE` connection. One socket, one sequence counter; a
/// single `Netlink` is used for one request at a time.
pub struct Netlink {
    fd: c_int,
    seq: u32,
}

impl Netlink {
    pub fn open() -> io::Result<Self> {
        Ok(Netlink {
            fd: sys::open_route_socket()?,
            seq: 0,
        })
    }

    fn next_seq(&mut self) -> u32 {
        self.seq = self.seq.wrapping_add(1);
        if self.seq == 0 {
            self.seq = 1;
        }
        self.seq
    }

    /// Send one request and collect the reply bodies. Handles multipart
    /// dumps (`NLMSG_DONE` ends them), ACKs, and `NLMSG_ERROR` replies.
    /// Replies with a mismatched sequence number are ignored (a stale
    /// kernel reply can arrive on a fresh socket). A dump request
    /// (`NLM_F_DUMP`) keeps reading until `NLMSG_DONE`; a single
    /// request returns after its first reply message (data or ACK).
    fn request(&mut self, msg_type: u16, flags: u16, body: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        let is_dump = flags & sys::NLM_F_DUMP != 0;
        let seq = self.next_seq();
        let msg = netlink::build_request(msg_type, flags | sys::NLM_F_REQUEST, seq, body);
        sys::send_all(self.fd, &msg)?;
        let mut out = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            let n = sys::recv_one(self.fd, &mut buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "netlink socket closed",
                ));
            }
            for (hdr, body) in netlink::parse_messages(&buf[..n])? {
                if hdr.seq != seq {
                    continue;
                }
                match hdr.msg_type {
                    sys::NLMSG_DONE => return Ok(out),
                    sys::NLMSG_ERROR => {
                        netlink::parse_error(&body)?;
                        return Ok(out); // ACK with no further data
                    }
                    sys::NLMSG_OVERRUN => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "netlink overrun — reply truncated",
                        ));
                    }
                    _ => out.push(body),
                }
            }
            if !is_dump && !out.is_empty() {
                return Ok(out);
            }
        }
    }

    /// Dump all links (`RTM_GETLINK`, `NLM_F_DUMP`).
    pub fn list_links(&mut self) -> io::Result<Vec<Link>> {
        let body = netlink::IfInfoMsg {
            family: sys::AF_UNSPEC,
            if_type: 0,
            index: 0,
            flags: 0,
            change: 0,
        }
        .to_bytes();
        let bodies = self.request(sys::RTM_GETLINK, sys::NLM_F_DUMP, &body)?;
        let mut links = Vec::new();
        for b in &bodies {
            links.push(parse_link(b)?);
        }
        Ok(links)
    }

    /// Dump addresses for one family (`AF_UNSPEC` = both).
    pub fn list_addrs(&mut self, family: u8) -> io::Result<Vec<Addr>> {
        let body = netlink::IfAddrMsg {
            family,
            prefixlen: 0,
            flags: 0,
            scope: 0,
            index: 0,
        }
        .to_bytes();
        let bodies = self.request(sys::RTM_GETADDR, sys::NLM_F_DUMP, &body)?;
        let mut addrs = Vec::new();
        for b in &bodies {
            addrs.push(parse_addr(b)?);
        }
        Ok(addrs)
    }

    /// Dump routes for one family (`AF_UNSPEC` = both).
    pub fn list_routes(&mut self, family: u8) -> io::Result<Vec<Route>> {
        let body = netlink::RtMsg {
            family,
            dst_len: 0,
            src_len: 0,
            tos: 0,
            table: sys::RT_TABLE_MAIN,
            protocol: 0,
            scope: 0,
            route_type: 0,
            flags: 0,
        }
        .to_bytes();
        let bodies = self.request(sys::RTM_GETROUTE, sys::NLM_F_DUMP, &body)?;
        let mut routes = Vec::new();
        for b in &bodies {
            routes.push(parse_route(b)?);
        }
        Ok(routes)
    }

    /// Look up a link index by name (used by the mutating operations).
    pub fn link_index(&mut self, name: &str) -> io::Result<i32> {
        for link in self.list_links()? {
            if link.name == name {
                return Ok(link.index);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface named {name}"),
        ))
    }

    /// Set an interface up or down (`RTM_NEWLINK`, `IFF_UP` in
    /// `flags`/`change`). Needs `CAP_NET_ADMIN`.
    pub fn link_set_up(&mut self, name: &str, up: bool) -> io::Result<()> {
        let index = self.link_index(name)?;
        let flags: u32 = if up { sys::IFF_UP } else { 0 };
        let info = netlink::IfInfoMsg {
            family: sys::AF_UNSPEC,
            if_type: 0,
            index,
            flags,
            change: sys::IFF_UP,
        };
        let msg =
            netlink::build_mutation_request(sys::RTM_NEWLINK, 0, self.next_seq(), &info.to_bytes());
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Create a WireGuard interface (`RTM_NEWLINK` with
    /// `IFLA_INFO_KIND=wireguard`). Needs `CAP_NET_ADMIN`. Fails
    /// with `EEXIST` when the name is already taken.
    pub fn link_add_wireguard(&mut self, name: &str) -> io::Result<()> {
        let msg = netlink::build_link_add_wireguard(name, self.next_seq());
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Delete an interface (`RTM_DELLINK`). Its addresses and routes
    /// go with it. Needs `CAP_NET_ADMIN`.
    pub fn link_del(&mut self, name: &str) -> io::Result<()> {
        let index = self.link_index(name)?;
        let info = netlink::IfInfoMsg {
            family: sys::AF_UNSPEC,
            if_type: 0,
            index,
            flags: 0,
            change: 0,
        };
        let msg =
            netlink::build_mutation_request(sys::RTM_DELLINK, 0, self.next_seq(), &info.to_bytes());
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Set an interface's MTU (`RTM_NEWLINK` with `IFLA_MTU`). Needs
    /// `CAP_NET_ADMIN`. The kernel rejects values outside the
    /// device's range (e.g. below 68 for Ethernet) with `EINVAL`.
    pub fn link_set_mtu(&mut self, name: &str, mtu: u32) -> io::Result<()> {
        let index = self.link_index(name)?;
        let info = netlink::IfInfoMsg {
            family: sys::AF_UNSPEC,
            if_type: 0,
            index,
            flags: 0,
            change: 0,
        };
        let mut msg =
            netlink::build_mutation_request(sys::RTM_NEWLINK, 0, self.next_seq(), &info.to_bytes());
        netlink::push_attr(&mut msg, sys::IFLA_MTU, &mtu.to_le_bytes());
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Add an address to an interface (`RTM_NEWADDR`). Needs
    /// `CAP_NET_ADMIN`. `NLE_EXCL` is not set: re-adding an existing
    /// address is an error the caller sees (`EEXIST`).
    pub fn addr_add(&mut self, name: &str, addr: IpAddr, prefixlen: u8) -> io::Result<()> {
        let index = self.link_index(name)?;
        let family = family_of(&addr);
        let info = netlink::IfAddrMsg {
            family,
            prefixlen,
            flags: 0,
            scope: 0,
            index: index as u32,
        };
        let mut msg = netlink::build_mutation_request(
            sys::RTM_NEWADDR,
            sys::NLM_F_CREATE | sys::NLM_F_REPLACE,
            self.next_seq(),
            &info.to_bytes(),
        );
        netlink::push_attr(&mut msg, sys::IFA_ADDRESS, &ip_bytes(&addr));
        netlink::push_attr(&mut msg, sys::IFA_LOCAL, &ip_bytes(&addr));
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Delete an address from an interface (`RTM_DELADDR`). Needs
    /// `CAP_NET_ADMIN`.
    pub fn addr_del(&mut self, name: &str, addr: IpAddr, prefixlen: u8) -> io::Result<()> {
        let index = self.link_index(name)?;
        let family = family_of(&addr);
        let info = netlink::IfAddrMsg {
            family,
            prefixlen,
            flags: 0,
            scope: 0,
            index: index as u32,
        };
        let mut msg =
            netlink::build_mutation_request(sys::RTM_DELADDR, 0, self.next_seq(), &info.to_bytes());
        netlink::push_attr(&mut msg, sys::IFA_ADDRESS, &ip_bytes(&addr));
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Add a route (`RTM_NEWROUTE`). `dst` `None` = default route.
    /// Needs `CAP_NET_ADMIN`.
    pub fn route_add(
        &mut self,
        dst: Option<(IpAddr, u8)>,
        gateway: Option<IpAddr>,
        oif: Option<&str>,
        metric: Option<u32>,
    ) -> io::Result<()> {
        let family = dst
            .as_ref()
            .map(|(a, _)| family_of(a))
            .or_else(|| gateway.as_ref().map(family_of))
            .unwrap_or(sys::AF_INET);
        let (dst_len, dst_bytes) = match &dst {
            Some((a, len)) => (*len, Some(ip_bytes(a))),
            None => (0, None),
        };
        let oif_index = match oif {
            Some(name) => Some(self.link_index(name)? as u32),
            None => None,
        };
        let info = netlink::RtMsg {
            family,
            dst_len,
            src_len: 0,
            tos: 0,
            table: sys::RT_TABLE_MAIN,
            // RTPROT_STATIC, like `ip route add`: the route is ours,
            // not the kernel's. (M2 sent 2 here with a "RTPROT_BOOT"
            // comment — 2 is RTPROT_KERNEL, which made our routes
            // show as "proto kernel" and mislabelled their origin.)
            protocol: sys::RTPROT_STATIC,
            scope: sys::RT_SCOPE_UNIVERSE,
            route_type: sys::RTN_UNICAST,
            flags: 0,
        };
        let mut msg = netlink::build_mutation_request(
            sys::RTM_NEWROUTE,
            sys::NLM_F_CREATE | sys::NLM_F_REPLACE,
            self.next_seq(),
            &info.to_bytes(),
        );
        if let Some(b) = dst_bytes {
            netlink::push_attr(&mut msg, sys::RTA_DST, &b);
        }
        if let Some(gw) = gateway {
            netlink::push_attr(&mut msg, sys::RTA_GATEWAY, &ip_bytes(&gw));
        }
        if let Some(idx) = oif_index {
            netlink::push_attr(&mut msg, sys::RTA_OIF, &idx.to_le_bytes());
        }
        if let Some(m) = metric {
            netlink::push_attr(&mut msg, sys::RTA_PRIORITY, &m.to_le_bytes());
        }
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Delete a route (`RTM_DELROUTE`). Needs `CAP_NET_ADMIN`.
    ///
    /// `protocol` and `route_type` are sent as UNSPEC (0), exactly
    /// like `ip route del`: the kernel only matches a delete
    /// request whose protocol is the wildcard — verified 2026-11-26
    /// on the VPS host (kernel 6.8.0-1057-oracle), where `ip route
    /// del ... proto static` and `... proto kernel` both failed
    /// with ESRCH on routes that plain `ip route del` (protocol 0)
    /// deleted, and `dracnet route del` failed the same way until
    /// this fix. A nonzero protocol never matches, not even the
    /// route's own — so a delete must not name one.
    pub fn route_del(
        &mut self,
        dst: Option<(IpAddr, u8)>,
        gateway: Option<IpAddr>,
        oif: Option<&str>,
    ) -> io::Result<()> {
        let family = dst
            .as_ref()
            .map(|(a, _)| family_of(a))
            .or_else(|| gateway.as_ref().map(family_of))
            .unwrap_or(sys::AF_INET);
        let (dst_len, dst_bytes) = match &dst {
            Some((a, len)) => (*len, Some(ip_bytes(a))),
            None => (0, None),
        };
        let oif_index = match oif {
            Some(name) => Some(self.link_index(name)? as u32),
            None => None,
        };
        let info = netlink::RtMsg {
            family,
            dst_len,
            src_len: 0,
            tos: 0,
            table: sys::RT_TABLE_MAIN,
            protocol: sys::RTPROT_UNSPEC,
            scope: sys::RT_SCOPE_UNIVERSE,
            route_type: sys::RTN_UNSPEC,
            flags: 0,
        };
        let mut msg = netlink::build_mutation_request(
            sys::RTM_DELROUTE,
            0,
            self.next_seq(),
            &info.to_bytes(),
        );
        if let Some(b) = dst_bytes {
            netlink::push_attr(&mut msg, sys::RTA_DST, &b);
        }
        if let Some(gw) = gateway {
            netlink::push_attr(&mut msg, sys::RTA_GATEWAY, &ip_bytes(&gw));
        }
        if let Some(idx) = oif_index {
            netlink::push_attr(&mut msg, sys::RTA_OIF, &idx.to_le_bytes());
        }
        sys::send_all(self.fd, &msg)?;
        self.await_ack(self.seq)?;
        Ok(())
    }

    /// Wait for the ACK (or error) to a request sent with `seq`.
    fn await_ack(&mut self, seq: u32) -> io::Result<()> {
        let mut buf = vec![0u8; 65536];
        loop {
            let n = sys::recv_one(self.fd, &mut buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "netlink socket closed",
                ));
            }
            for (hdr, body) in netlink::parse_messages(&buf[..n])? {
                if hdr.seq != seq {
                    continue;
                }
                match hdr.msg_type {
                    sys::NLMSG_ERROR => return netlink::parse_error(&body),
                    sys::NLMSG_DONE => return Ok(()),
                    _ => return Ok(()), // a data reply to a mutating request
                }
            }
        }
    }
}

impl Drop for Netlink {
    fn drop(&mut self) {
        sys::do_close(self.fd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canned_link_body() -> Vec<u8> {
        let info = netlink::IfInfoMsg {
            family: 0,
            if_type: 1,
            index: 2,
            flags: sys::IFF_UP | sys::IFF_BROADCAST | sys::IFF_RUNNING | sys::IFF_MULTICAST,
            change: 0,
        };
        let mut body = info.to_bytes().to_vec();
        let mut msg = Vec::new();
        netlink::append_attr(&mut msg, sys::IFLA_IFNAME, b"eth0\0");
        netlink::append_attr(&mut msg, sys::IFLA_MTU, &1500u32.to_le_bytes());
        netlink::append_attr(
            &mut msg,
            sys::IFLA_ADDRESS,
            &[0x52, 0x54, 0x00, 0x12, 0x34, 0x56],
        );
        netlink::append_attr(&mut msg, sys::IFLA_OPERSTATE, &[6u8]); // IF_OPER_UP
        body.extend_from_slice(&msg);
        body
    }

    #[test]
    fn parse_link_canned() {
        let link = parse_link(&canned_link_body()).unwrap();
        assert_eq!(link.index, 2);
        assert_eq!(link.name, "eth0");
        assert!(link.is_up());
        assert!(link.is_running());
        assert!(!link.is_loopback());
        assert_eq!(link.mtu, Some(1500));
        assert_eq!(link.hwaddr, vec![0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        assert_eq!(link.operstate, Some(6));
        assert_eq!(link.flag_string(), "UP,BROADCAST,RUNNING,MULTICAST");
    }

    #[test]
    fn parse_link_requires_name() {
        let info = netlink::IfInfoMsg {
            family: 0,
            if_type: 1,
            index: 1,
            flags: sys::IFF_UP | sys::IFF_LOOPBACK,
            change: 0,
        };
        assert!(parse_link(&info.to_bytes()).is_err());
        assert!(parse_link(&[0u8; 8]).is_err());
    }

    #[test]
    fn parse_addr_canned_v4() {
        let info = netlink::IfAddrMsg {
            family: sys::AF_INET,
            prefixlen: 24,
            flags: 0,
            scope: 0,
            index: 2,
        };
        let mut body = info.to_bytes().to_vec();
        let mut attrs = Vec::new();
        netlink::append_attr(&mut attrs, sys::IFA_ADDRESS, &[10, 0, 2, 15]);
        netlink::append_attr(&mut attrs, sys::IFA_LABEL, b"eth0\0");
        body.extend_from_slice(&attrs);
        let addr = parse_addr(&body).unwrap();
        assert_eq!(addr.family, sys::AF_INET);
        assert_eq!(addr.prefixlen, 24);
        assert_eq!(addr.index, 2);
        assert_eq!(addr.address, IpAddr::V4(Ipv4Addr::new(10, 0, 2, 15)));
        assert_eq!(addr.label.as_deref(), Some("eth0"));
    }

    #[test]
    fn parse_addr_canned_v6() {
        let info = netlink::IfAddrMsg {
            family: sys::AF_INET6,
            prefixlen: 64,
            flags: 0,
            scope: 0,
            index: 2,
        };
        let mut body = info.to_bytes().to_vec();
        let mut attrs = Vec::new();
        let v6 = Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1);
        netlink::append_attr(&mut attrs, sys::IFA_ADDRESS, &v6.octets());
        body.extend_from_slice(&attrs);
        let addr = parse_addr(&body).unwrap();
        assert_eq!(addr.address, IpAddr::V6(v6));
        assert_eq!(addr.prefixlen, 64);
    }

    #[test]
    fn parse_addr_rejects_short_ip() {
        let info = netlink::IfAddrMsg {
            family: sys::AF_INET,
            prefixlen: 24,
            flags: 0,
            scope: 0,
            index: 2,
        };
        let mut body = info.to_bytes().to_vec();
        let mut attrs = Vec::new();
        netlink::append_attr(&mut attrs, sys::IFA_ADDRESS, &[10, 0]);
        body.extend_from_slice(&attrs);
        assert!(parse_addr(&body).is_err());
    }

    #[test]
    fn parse_route_canned_default() {
        let info = netlink::RtMsg {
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
        let mut body = info.to_bytes().to_vec();
        let mut attrs = Vec::new();
        netlink::append_attr(&mut attrs, sys::RTA_GATEWAY, &[10, 0, 2, 2]);
        netlink::append_attr(&mut attrs, sys::RTA_OIF, &2u32.to_le_bytes());
        netlink::append_attr(&mut attrs, sys::RTA_PRIORITY, &100u32.to_le_bytes());
        body.extend_from_slice(&attrs);
        let route = parse_route(&body).unwrap();
        assert_eq!(route.dst, None);
        assert_eq!(route.dst_len, 0);
        assert_eq!(route.gateway, Some(IpAddr::V4(Ipv4Addr::new(10, 0, 2, 2))));
        assert_eq!(route.oif, Some(2));
        assert_eq!(route.metric, Some(100));
        assert_eq!(route.table, sys::RT_TABLE_MAIN);
        assert_eq!(route.protocol, 2);
    }

    #[test]
    fn parse_route_canned_subnet() {
        let info = netlink::RtMsg {
            family: sys::AF_INET,
            dst_len: 24,
            src_len: 0,
            tos: 0,
            table: sys::RT_TABLE_MAIN,
            protocol: 2,
            scope: sys::RT_SCOPE_UNIVERSE,
            route_type: sys::RTN_UNICAST,
            flags: 0,
        };
        let mut body = info.to_bytes().to_vec();
        let mut attrs = Vec::new();
        netlink::append_attr(&mut attrs, sys::RTA_DST, &[192, 168, 1, 0]);
        netlink::append_attr(&mut attrs, sys::RTA_OIF, &3u32.to_le_bytes());
        body.extend_from_slice(&attrs);
        let route = parse_route(&body).unwrap();
        assert_eq!(route.dst, Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 0))));
        assert_eq!(route.dst_len, 24);
        assert_eq!(route.gateway, None);
    }

    #[test]
    fn parse_cidr_valid_and_invalid() {
        assert_eq!(
            parse_cidr("192.168.1.10/24").unwrap(),
            (IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 24)
        );
        assert_eq!(
            parse_cidr("fd00::1/64").unwrap(),
            (IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1)), 64)
        );
        assert!(parse_cidr("192.168.1.10").is_err());
        assert!(parse_cidr("192.168.1.10/33").is_err());
        assert!(parse_cidr("fd00::1/129").is_err());
        assert!(parse_cidr("not-an-ip/24").is_err());
        assert!(parse_cidr("10.0.0.1/abc").is_err());
    }

    #[test]
    fn link_flag_string_loopback() {
        let lo = Link {
            index: 1,
            name: "lo".into(),
            flags: sys::IFF_UP | sys::IFF_LOOPBACK | sys::IFF_RUNNING,
            mtu: Some(65536),
            hwaddr: vec![],
            operstate: Some(0),
        };
        assert!(lo.is_loopback());
        assert_eq!(lo.flag_string(), "UP,LOOPBACK,RUNNING");
    }

    /// Live read-only test: dumps the host's links. Needs no privileges
    /// (dumps are unprivileged); `lo` must always be present.
    #[test]
    fn live_dump_links_has_loopback() {
        let mut nl = Netlink::open().unwrap();
        let links = nl.list_links().unwrap();
        assert!(!links.is_empty());
        let lo = links.iter().find(|l| l.name == "lo").expect("lo missing");
        assert!(lo.is_loopback());
        assert!(lo.is_up());
    }

    /// Live read-only test: the host always has at least the loopback
    /// address (127.0.0.1/8) and a default route is expected on a
    /// networked host — but the route check is presence-only for the
    /// address list, since a host may legitimately have no default.
    #[test]
    fn live_dump_addrs_has_loopback() {
        let mut nl = Netlink::open().unwrap();
        let addrs = nl.list_addrs(sys::AF_UNSPEC).unwrap();
        assert!(addrs
            .iter()
            .any(|a| a.address == IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    }
}
