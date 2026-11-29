//! Raw libc FFI for the syscalls dracdev needs.
//!
//! dracOS Core uses **no external crates**: netlink sockets, `poll(2)` and
//! `mknod(2)` are declared here, so the whole device manager builds
//! offline. Types that are `unsigned long` in C (`nfds_t`, `dev_t` fields)
//! are declared as `c_ulong` — u64 on LP64, u32 on ILP32 — never as a
//! fixed-width `u64`: on 32-bit ARM a u64 `poll` argument shifts the
//! AAPCS register allocation (the callee reads a garbage `nfds` from r1
//! and a 1 ms timeout from r2), and the kernel then writes `revents` past
//! the one `pollfd` supplied, clobbering the stack — observed 2026-11-29
//! as dracdev dying with SIGSEGV ~2 s after "listening for kernel
//! uevents" in the armv7 QEMU guest (boot run 1: 51/55) and reproduced
//! under qemu-arm-static on the VPS host (exit 139, SIGSEGV right after
//! `poll(..., nfds=4, timeout=1) = 2`).

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::io;

pub type mode_t = c_uint;
pub type dev_t = u64;
pub type socklen_t = c_uint;

/// `AF_NETLINK`.
pub const AF_NETLINK: c_int = 16;
/// `SOCK_DGRAM`.
pub const SOCK_DGRAM: c_int = 2;
/// `NETLINK_KOBJECT_UEVENT` — the kernel's device-event channel.
pub const NETLINK_KOBJECT_UEVENT: c_int = 15;
/// Uevent multicast group (bit 0): the kernel broadcasts all uevents here.
pub const UEVENT_GROUP: c_uint = 1;

/// `POLLIN` for `poll(2)`.
pub const POLLIN: i16 = 0x1;

/// `S_IFCHR` / `S_IFBLK` — file-type bits for `mknod(2)`.
pub const S_IFCHR: mode_t = 0o020_000;
pub const S_IFBLK: mode_t = 0o060_000;
/// Default permission bits for created device nodes.
pub const NODE_MODE: mode_t = 0o660;

/// Linux `struct sockaddr_nl`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SockaddrNl {
    pub nl_family: u16,
    pub nl_pad: u16,
    pub nl_pid: u32,
    pub nl_groups: u32,
}

/// Linux `struct pollfd`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PollFd {
    pub fd: c_int,
    pub events: i16,
    pub revents: i16,
}

extern "C" {
    fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
    fn bind(sockfd: c_int, addr: *const SockaddrNl, addrlen: socklen_t) -> c_int;
    fn recvfrom(
        sockfd: c_int,
        buf: *mut c_void,
        len: usize,
        flags: c_int,
        src_addr: *mut SockaddrNl,
        addrlen: *mut socklen_t,
    ) -> isize;
    fn sendto(
        sockfd: c_int,
        buf: *const c_void,
        len: usize,
        flags: c_int,
        dest_addr: *const SockaddrNl,
        addrlen: socklen_t,
    ) -> isize;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn mknod(path: *const c_char, mode: mode_t, dev: dev_t) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn signal(signum: c_int, handler: usize) -> usize;
}

/// Last errno as an `io::Error`.
pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// Open a `NETLINK_KOBJECT_UEVENT` datagram socket and bind it to the
/// uevent multicast group. With `nl_pid = 0` the kernel assigns the
/// process's pid, so the socket is also reachable by unicast to that pid
/// (used by the host tests to inject synthetic uevents).
pub fn open_uevent_socket() -> io::Result<c_int> {
    let fd = unsafe { socket(AF_NETLINK, SOCK_DGRAM, NETLINK_KOBJECT_UEVENT) };
    if fd < 0 {
        return Err(last_error());
    }
    let addr = SockaddrNl {
        nl_family: AF_NETLINK as u16,
        nl_pad: 0,
        nl_pid: 0,
        nl_groups: UEVENT_GROUP,
    };
    let r = unsafe { bind(fd, &addr, std::mem::size_of::<SockaddrNl>() as socklen_t) };
    if r < 0 {
        let e = last_error();
        unsafe { close(fd) };
        return Err(e);
    }
    Ok(fd)
}

/// `poll(2)` on one fd for readability. Returns `Ok(true)` when data is
/// ready, `Ok(false)` on timeout. Retries on `EINTR`.
pub fn poll_readable(fd: c_int, timeout_ms: c_int) -> io::Result<bool> {
    let mut pfd = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    loop {
        let r = unsafe { poll(&mut pfd, 1, timeout_ms) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(4) {
                continue; // EINTR — retry
            }
            return Err(e);
        }
        return Ok(r > 0 && (pfd.revents & POLLIN) != 0);
    }
}

/// One `recvfrom(2)` into `buf`. Returns the number of bytes received.
/// Retries on `EINTR`.
pub fn recv_uevent(fd: c_int, buf: &mut [u8]) -> io::Result<usize> {
    let mut addr = SockaddrNl::default();
    let mut addrlen = std::mem::size_of::<SockaddrNl>() as socklen_t;
    loop {
        let r = unsafe {
            recvfrom(
                fd,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                0,
                &mut addr,
                &mut addrlen,
            )
        };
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

/// Send one datagram to the netlink socket bound to `dest_pid`.
/// (Test helper: lets the host tests inject a synthetic uevent into a
/// running dracdev.)
pub fn send_uevent(fd: c_int, dest_pid: u32, data: &[u8]) -> io::Result<usize> {
    let addr = SockaddrNl {
        nl_family: AF_NETLINK as u16,
        nl_pad: 0,
        nl_pid: dest_pid,
        nl_groups: 0,
    };
    let r = unsafe {
        sendto(
            fd,
            data.as_ptr() as *const c_void,
            data.len(),
            0,
            &addr,
            std::mem::size_of::<SockaddrNl>() as socklen_t,
        )
    };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r as usize)
    }
}

/// Open a plain `NETLINK_KOBJECT_UEVENT` socket without binding it (the
/// caller binds, or uses it only to send).
pub fn open_raw_uevent_socket() -> io::Result<c_int> {
    let fd = unsafe { socket(AF_NETLINK, SOCK_DGRAM, NETLINK_KOBJECT_UEVENT) };
    if fd < 0 {
        Err(last_error())
    } else {
        Ok(fd)
    }
}

/// `mknod(path, mode, dev)` — create a device node.
pub fn do_mknod(path: &str, mode: mode_t, dev: dev_t) -> io::Result<()> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in mknod path"))?;
    let r = unsafe { mknod(p.as_ptr(), mode, dev) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `unlink(path)`.
pub fn do_unlink(path: &str) -> io::Result<()> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in unlink path"))?;
    let r = unsafe { unlink(p.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn do_close(fd: c_int) {
    unsafe {
        close(fd);
    }
}

/// Install a signal handler given as a plain function pointer (cast to
/// `usize` for the `signal(2)` call). The handler must only touch
/// async-signal-safe state (e.g. an `AtomicBool`).
pub fn install_handler(signum: c_int, handler: extern "C" fn(c_int)) {
    unsafe {
        signal(signum, handler as usize);
    }
}
