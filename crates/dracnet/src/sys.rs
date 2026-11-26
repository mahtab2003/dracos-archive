//! Raw libc FFI for the syscalls dracnet needs.
//!
//! dracOS Core uses **no external crates**: `NETLINK_ROUTE` sockets are
//! declared here, so the whole network manager builds offline.
//! Signatures are the x86_64 Linux / glibc ones; other arches are wired
//! in Phase 10.

#![allow(non_camel_case_types)]

use std::ffi::{c_int, c_uint, c_void};
use std::io;

pub type socklen_t = c_uint;

/// `AF_NETLINK`.
pub const AF_NETLINK: c_int = 16;
/// `SOCK_RAW` — the standard socket type for `NETLINK_ROUTE`.
pub const SOCK_RAW: c_int = 3;
/// `NETLINK_ROUTE` — the kernel's routing / link / address channel.
pub const NETLINK_ROUTE: c_int = 0;

/// `AF_UNSPEC` — dump all families.
pub const AF_UNSPEC: u8 = 0;
/// `AF_INET` — IPv4.
pub const AF_INET: u8 = 2;
/// `AF_INET6` — IPv6.
pub const AF_INET6: u8 = 10;

/// Netlink message types (`linux/netlink.h`, `linux/rtnetlink.h`).
pub const NLMSG_NOOP: u16 = 1;
pub const NLMSG_ERROR: u16 = 2;
pub const NLMSG_DONE: u16 = 3;
pub const NLMSG_OVERRUN: u16 = 4;
pub const RTM_NEWLINK: u16 = 16;
pub const RTM_DELLINK: u16 = 17;
pub const RTM_GETLINK: u16 = 18;
pub const RTM_SETLINK: u16 = 19;
pub const RTM_NEWADDR: u16 = 20;
pub const RTM_DELADDR: u16 = 21;
pub const RTM_GETADDR: u16 = 22;
pub const RTM_NEWROUTE: u16 = 24;
pub const RTM_DELROUTE: u16 = 25;
pub const RTM_GETROUTE: u16 = 26;

/// Netlink message flags.
pub const NLM_F_REQUEST: u16 = 1;
pub const NLM_F_MULTI: u16 = 2;
pub const NLM_F_ACK: u16 = 4;
pub const NLM_F_ROOT: u16 = 0x100;
pub const NLM_F_MATCH: u16 = 0x200;
/// `NLM_F_DUMP` = `NLM_F_ROOT | NLM_F_MATCH` — dump a whole table.
pub const NLM_F_DUMP: u16 = NLM_F_ROOT | NLM_F_MATCH;
pub const NLM_F_REPLACE: u16 = 0x100;
pub const NLM_F_EXCL: u16 = 0x200;
pub const NLM_F_CREATE: u16 = 0x400;
pub const NLM_F_APPEND: u16 = 0x800;

/// `struct nlmsghdr` size (16 bytes).
pub const NLMSG_HDRLEN: usize = 16;

/// Interface flags (`linux/if.h`).
pub const IFF_UP: u32 = 0x1;
pub const IFF_BROADCAST: u32 = 0x2;
pub const IFF_LOOPBACK: u32 = 0x8;
pub const IFF_RUNNING: u32 = 0x40;
pub const IFF_MULTICAST: u32 = 0x1000;

/// `struct ifinfomsg` attributes (`linux/rtnetlink.h`).
pub const IFLA_UNSPEC: u16 = 0;
pub const IFLA_ADDRESS: u16 = 1;
pub const IFLA_IFNAME: u16 = 3;
pub const IFLA_MTU: u16 = 4;
pub const IFLA_OPERSTATE: u16 = 16;
pub const IFLA_LINKINFO: u16 = 18;
/// `IFLA_LINKINFO` nested attributes.
pub const IFLA_INFO_KIND: u16 = 1;
pub const IFLA_INFO_DATA: u16 = 2;

/// `struct ifaddrmsg` attributes.
pub const IFA_UNSPEC: u16 = 0;
pub const IFA_ADDRESS: u16 = 1;
pub const IFA_LOCAL: u16 = 2;
pub const IFA_LABEL: u16 = 3;

/// `struct rtmsg` attributes.
pub const RTA_UNSPEC: u16 = 0;
pub const RTA_DST: u16 = 1;
pub const RTA_SRC: u16 = 2;
pub const RTA_IIF: u16 = 3;
pub const RTA_OIF: u16 = 4;
pub const RTA_GATEWAY: u16 = 5;
pub const RTA_PRIORITY: u16 = 6;
pub const RTA_METRICS: u16 = 8;
pub const RTA_TABLE: u16 = 9;

/// Route types / scopes / tables / protocols.
pub const RTN_UNSPEC: u8 = 0;
pub const RTN_UNICAST: u8 = 1;
pub const RT_SCOPE_UNIVERSE: u8 = 0;
pub const RT_SCOPE_LINK: u8 = 253;
pub const RT_TABLE_MAIN: u8 = 254;
/// Route origin protocols (`rtm_protocol`). `RTPROT_KERNEL` (2) is
/// what the kernel itself uses for connected routes — a userspace
/// route must not claim it (see `route_add`).
pub const RTPROT_UNSPEC: u8 = 0;
pub const RTPROT_KERNEL: u8 = 2;
pub const RTPROT_BOOT: u8 = 3;
pub const RTPROT_STATIC: u8 = 4;

/// `struct nlmsgerr` — the payload of an `NLMSG_ERROR` message — is
/// `i32 error` followed by the original `nlmsghdr`.
pub const NLMSGERR_LEN: usize = 4;

/// Linux `struct sockaddr_nl`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SockaddrNl {
    pub nl_family: u16,
    pub nl_pad: u16,
    pub nl_pid: u32,
    pub nl_groups: u32,
}

/// `SOL_SOCKET` — setsockopt level for socket options.
pub const SOL_SOCKET: c_int = 1;
/// `SO_BINDTODEVICE` — bind a socket to one interface (by name).
/// A DHCP client needs this: with no address and no route on the
/// interface yet, the kernel has no broadcast route for
/// 255.255.255.255 and the DISCOVER send fails ENETUNREACH.
/// Binding the socket to the interface lets the send go out that
/// device without a route lookup. Older kernels require
/// `CAP_NET_RAW` (root in the guest) for this setsockopt; newer
/// kernels (this VPS's 6.8.0-1057-oracle included, verified
/// 2026-11-26 with a raw setsockopt probe as uid 1001) permit an
/// unprivileged bind to an existing device — so callers must not
/// assume EPERM for non-root.
pub const SO_BINDTODEVICE: c_int = 25;

extern "C" {
    fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
    fn bind(sockfd: c_int, addr: *const SockaddrNl, addrlen: socklen_t) -> c_int;
    fn setsockopt(
        sockfd: c_int,
        level: c_int,
        optname: c_int,
        optval: *const c_void,
        optlen: socklen_t,
    ) -> c_int;
    fn send(sockfd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
    fn recv(sockfd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
    fn close(fd: c_int) -> c_int;
    fn settimeofday(tv: *const Timeval, tz: *const c_void) -> c_int;
    fn geteuid() -> c_uint;
}

/// True when the effective user id is 0 (root in the guest).
pub fn is_root() -> bool {
    unsafe { geteuid() == 0 }
}

/// Linux `struct timeval` (x86_64: two 64-bit longs).
#[repr(C)]
pub struct Timeval {
    pub tv_sec: i64,
    pub tv_usec: i64,
}

/// Set the system clock (via `settimeofday`). Needs `CAP_SYS_TIME`.
pub fn set_time(secs: i64) -> io::Result<()> {
    let tv = Timeval {
        tv_sec: secs,
        tv_usec: 0,
    };
    let r = unsafe { settimeofday(&tv, std::ptr::null()) };
    if r < 0 {
        return Err(last_error());
    }
    Ok(())
}

/// Bind a socket to one interface by name (`SO_BINDTODEVICE`).
/// The name is passed NUL-terminated, as the kernel expects.
/// On older kernels this needs `CAP_NET_RAW`; on newer kernels an
/// unprivileged bind to an existing device succeeds — a missing
/// device fails with ENODEV either way.
pub fn bind_to_device(fd: c_int, iface: &str) -> io::Result<()> {
    let name = std::ffi::CString::new(iface).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "interface name has a NUL byte")
    })?;
    let r = unsafe {
        setsockopt(
            fd,
            SOL_SOCKET,
            SO_BINDTODEVICE,
            name.as_ptr() as *const c_void,
            (name.as_bytes().len() + 1) as socklen_t,
        )
    };
    if r < 0 {
        return Err(last_error());
    }
    Ok(())
}

/// Last errno as an `io::Error`.
pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// Open a `NETLINK_ROUTE` socket, bound with `nl_pid = 0` (the kernel
/// assigns the pid). The socket is used for both requests and replies;
/// the kernel addresses replies to the sender's pid.
pub fn open_route_socket() -> io::Result<c_int> {
    let fd = unsafe { socket(AF_NETLINK, SOCK_RAW, NETLINK_ROUTE) };
    if fd < 0 {
        return Err(last_error());
    }
    let addr = SockaddrNl {
        nl_family: AF_NETLINK as u16,
        nl_pad: 0,
        nl_pid: 0,
        nl_groups: 0,
    };
    let r = unsafe { bind(fd, &addr, std::mem::size_of::<SockaddrNl>() as socklen_t) };
    if r < 0 {
        let e = last_error();
        unsafe { close(fd) };
        return Err(e);
    }
    Ok(fd)
}

/// One `send(2)` of the whole buffer. Retries on `EINTR`; a short write
/// is an error (netlink datagrams are atomic).
pub fn send_all(fd: c_int, buf: &[u8]) -> io::Result<()> {
    loop {
        let r = unsafe { send(fd, buf.as_ptr() as *const c_void, buf.len(), 0) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(4) {
                continue; // EINTR — retry
            }
            return Err(e);
        }
        if r as usize != buf.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short netlink send",
            ));
        }
        return Ok(());
    }
}

/// One `recv(2)` into `buf`. Retries on `EINTR`.
pub fn recv_one(fd: c_int, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        let r = unsafe { recv(fd, buf.as_mut_ptr() as *mut c_void, buf.len(), 0) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(4) {
                continue; // EINTR — retry
            }
            return Err(e);
        }
        return Ok(r as usize);
    }
}

pub fn do_close(fd: c_int) {
    unsafe {
        close(fd);
    }
}
