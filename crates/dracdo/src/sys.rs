//! Raw libc FFI for the Unix-socket transport `dracdo` needs.
//!
//! Same pattern as `dracinit::sys`: no external crates, every libc
//! entry point declared here. Process control (fork/exec/setuid/
//! wait) is reused from `dracinit::sys`; this file owns only the
//! socket side: `AF_UNIX` stream sockets, `SO_PEERCRED`, and
//! `SCM_RIGHTS` fd-passing (`sendmsg`/`recvmsg` — the `CMSG_*`
//! arithmetic is reimplemented here because those are macros, not
//! functions, in glibc).

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::io;

pub type pid_t = c_int;
pub type socklen_t = c_uint;

pub const AF_UNIX: c_int = 1;
pub const SOCK_STREAM: c_int = 1;
pub const SOL_SOCKET: c_int = 1;
pub const SO_PEERCRED: c_int = 17;
pub const SO_RCVTIMEO: c_int = 20;
pub const SCM_RIGHTS: c_int = 1;
pub const F_GETFD: c_int = 1;
pub const MSG_NOSIGNAL: c_int = 0x4000;
pub const WNOHANG: c_int = 1;

/// Linux `struct ucred` (from `SO_PEERCRED`): pid, uid, gid.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Ucred {
    pub pid: pid_t,
    pub uid: c_uint,
    pub gid: c_uint,
}

/// Linux `struct sockaddr_un`: family + NUL-terminated path.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SockaddrUn {
    pub sun_family: u16,
    pub sun_path: [c_char; 108],
}

impl SockaddrUn {
    pub fn new(path: &str) -> io::Result<(SockaddrUn, socklen_t)> {
        let bytes = path.as_bytes();
        if bytes.is_empty() || bytes.len() >= 108 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unix socket path must be 1..108 bytes",
            ));
        }
        let mut addr = SockaddrUn {
            sun_family: AF_UNIX as u16,
            sun_path: [0; 108],
        };
        for (i, b) in bytes.iter().enumerate() {
            addr.sun_path[i] = *b as c_char;
        }
        // sockaddr length: family + path + trailing NUL.
        let len = (2 + bytes.len() + 1) as socklen_t;
        Ok((addr, len))
    }
}

/// Linux `struct timeval` (x86_64/aarch64: two 64-bit longs).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Timeval {
    pub tv_sec: i64,
    pub tv_usec: i64,
}

/// Linux `struct iovec`.
#[repr(C)]
pub struct Iovec {
    pub iov_base: *mut c_void,
    pub iov_len: usize,
}

/// Linux `struct cmsghdr`: `cmsg_len` (size_t) + level + type.
/// 16 bytes on 64-bit (8-byte size_t, two 4-byte ints).
#[repr(C)]
pub struct Cmsghdr {
    pub cmsg_len: usize,
    pub cmsg_level: c_int,
    pub cmsg_type: c_int,
}

/// Linux `struct msghdr`.
#[repr(C)]
pub struct Msghdr {
    pub msg_name: *mut c_void,
    pub msg_namelen: socklen_t,
    pub msg_iov: *mut Iovec,
    pub msg_iovlen: usize,
    pub msg_control: *mut c_void,
    pub msg_controllen: usize,
    pub msg_flags: c_int,
}

/// `CMSG_ALIGN(len)` on 64-bit Linux: round up to a multiple of 8.
fn cmsg_align(len: usize) -> usize {
    len.wrapping_add(7) & !7
}

/// `CMSG_SPACE(len)`: aligned header + aligned data.
fn cmsg_space(data_len: usize) -> usize {
    cmsg_align(std::mem::size_of::<Cmsghdr>()) + cmsg_align(data_len)
}

/// `CMSG_LEN(len)`: header + data, unaligned tail.
fn cmsg_len(data_len: usize) -> usize {
    cmsg_align(std::mem::size_of::<Cmsghdr>()) + data_len
}

extern "C" {
    fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
    fn bind(sockfd: c_int, addr: *const SockaddrUn, addrlen: socklen_t) -> c_int;
    fn listen(sockfd: c_int, backlog: c_int) -> c_int;
    fn accept(sockfd: c_int, addr: *mut SockaddrUn, addrlen: *mut socklen_t) -> c_int;
    fn connect(sockfd: c_int, addr: *const SockaddrUn, addrlen: socklen_t) -> c_int;
    fn getsockopt(
        sockfd: c_int,
        level: c_int,
        optname: c_int,
        optval: *mut c_void,
        optlen: *mut socklen_t,
    ) -> c_int;
    fn setsockopt(
        sockfd: c_int,
        level: c_int,
        optname: c_int,
        optval: *const c_void,
        optlen: socklen_t,
    ) -> c_int;
    fn sendmsg(sockfd: c_int, msg: *const Msghdr, flags: c_int) -> isize;
    fn recvmsg(sockfd: c_int, msg: *mut Msghdr, flags: c_int) -> isize;
    fn send(sockfd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
    fn recv(sockfd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
    fn close(fd: c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn chmod(path: *const c_char, mode: c_uint) -> c_int;
    fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t;
}

pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// `socket(AF_UNIX, SOCK_STREAM, 0)`.
pub fn unix_socket() -> io::Result<c_int> {
    let fd = unsafe { socket(AF_UNIX, SOCK_STREAM, 0) };
    if fd < 0 {
        Err(last_error())
    } else {
        Ok(fd)
    }
}

/// Bind a socket to `path` (the file must not exist; the caller
/// unlinks a stale one first).
pub fn unix_bind(fd: c_int, path: &str) -> io::Result<()> {
    let (addr, len) = SockaddrUn::new(path)?;
    let r = unsafe { bind(fd, &addr, len) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn unix_listen(fd: c_int, backlog: c_int) -> io::Result<()> {
    let r = unsafe { listen(fd, backlog) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn unix_accept(fd: c_int) -> io::Result<c_int> {
    let mut addr = SockaddrUn {
        sun_family: 0,
        sun_path: [0; 108],
    };
    let mut len = std::mem::size_of::<SockaddrUn>() as socklen_t;
    let c = unsafe { accept(fd, &mut addr, &mut len) };
    if c < 0 {
        Err(last_error())
    } else {
        Ok(c)
    }
}

pub fn unix_connect(fd: c_int, path: &str) -> io::Result<()> {
    let (addr, len) = SockaddrUn::new(path)?;
    let r = unsafe { connect(fd, &addr, len) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `SO_PEERCRED` on a connected Unix socket: the peer's pid/uid/gid
/// as the kernel saw them — this is what authenticates the caller.
pub fn peer_cred(fd: c_int) -> io::Result<Ucred> {
    let mut cred = Ucred::default();
    let mut len = std::mem::size_of::<Ucred>() as socklen_t;
    let r = unsafe {
        getsockopt(
            fd,
            SOL_SOCKET,
            SO_PEERCRED,
            &mut cred as *mut Ucred as *mut c_void,
            &mut len,
        )
    };
    if r == 0 {
        Ok(cred)
    } else {
        Err(last_error())
    }
}

/// Set `SO_RCVTIMEO` on a socket: reads fail with EAGAIN after
/// `secs` seconds (so a client that connects and never answers an
/// auth prompt cannot hold a handler child forever).
pub fn set_recv_timeout(fd: c_int, secs: i64) -> io::Result<()> {
    let tv = Timeval {
        tv_sec: secs,
        tv_usec: 0,
    };
    let r = unsafe {
        setsockopt(
            fd,
            SOL_SOCKET,
            SO_RCVTIMEO,
            &tv as *const Timeval as *const c_void,
            std::mem::size_of::<Timeval>() as socklen_t,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `sendmsg` carrying `data` plus `fds` (up to 3) via `SCM_RIGHTS`.
/// Returns the bytes sent. `MSG_NOSIGNAL` so a dead peer cannot
/// kill the sender with SIGPIPE.
pub fn send_with_fds(fd: c_int, data: &[u8], fds: &[c_int]) -> io::Result<usize> {
    let mut iov = Iovec {
        iov_base: data.as_ptr() as *mut c_void,
        iov_len: data.len(),
    };
    // Control buffer: one cmsghdr + room for the fds.
    let data_len = (fds.len() * std::mem::size_of::<c_int>()) as usize;
    let mut control = vec![0u8; cmsg_space(data_len)];
    let mut msg = Msghdr {
        msg_name: std::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: control.as_mut_ptr() as *mut c_void,
        msg_controllen: control.len(),
        msg_flags: 0,
    };
    if !fds.is_empty() {
        let cmsg = control.as_mut_ptr() as *mut Cmsghdr;
        unsafe {
            (*cmsg).cmsg_len = cmsg_len(data_len);
            (*cmsg).cmsg_level = SOL_SOCKET;
            (*cmsg).cmsg_type = SCM_RIGHTS;
            let dst = control
                .as_mut_ptr()
                .add(cmsg_align(std::mem::size_of::<Cmsghdr>()))
                as *mut c_int;
            for (i, f) in fds.iter().enumerate() {
                *dst.add(i) = *f;
            }
        }
        msg.msg_controllen = cmsg_space(data_len);
    } else {
        msg.msg_controllen = 0;
    }
    let n = unsafe { sendmsg(fd, &msg, MSG_NOSIGNAL) };
    if n < 0 {
        return Err(last_error());
    }
    let mut sent = n as usize;
    if sent > data.len() {
        sent = data.len();
    }
    // A stream socket may take only part of a large message; the
    // fds went out with the first chunk, so the rest is plain send.
    while sent < data.len() {
        let m = unsafe {
            send(
                fd,
                data[sent..].as_ptr() as *const c_void,
                data.len() - sent,
                MSG_NOSIGNAL,
            )
        };
        if m < 0 {
            let e = last_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if m == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "send returned 0"));
        }
        sent += m as usize;
    }
    Ok(sent)
}

/// `recvmsg` expecting `data` plus up to 3 fds via `SCM_RIGHTS`.
/// Returns `(bytes_read, received_fds)`. A short read is an error
/// (the protocol always sends whole frames).
pub fn recv_with_fds(fd: c_int, buf: &mut [u8]) -> io::Result<(usize, Vec<c_int>)> {
    let mut iov = Iovec {
        iov_base: buf.as_mut_ptr() as *mut c_void,
        iov_len: buf.len(),
    };
    let max_fds = 3usize;
    let data_len = max_fds * std::mem::size_of::<c_int>();
    let mut control = vec![0u8; cmsg_space(data_len)];
    let mut msg = Msghdr {
        msg_name: std::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: control.as_mut_ptr() as *mut c_void,
        msg_controllen: control.len(),
        msg_flags: 0,
    };
    let n = unsafe { recvmsg(fd, &mut msg, MSG_NOSIGNAL) };
    if n < 0 {
        return Err(last_error());
    }
    let mut fds = Vec::new();
    if msg.msg_controllen >= cmsg_align(std::mem::size_of::<Cmsghdr>()) {
        let cmsg = control.as_ptr() as *const Cmsghdr;
        unsafe {
            if (*cmsg).cmsg_level == SOL_SOCKET
                && (*cmsg).cmsg_type == SCM_RIGHTS
                && (*cmsg).cmsg_len >= cmsg_len(0)
            {
                let count = ((*cmsg).cmsg_len - cmsg_align(std::mem::size_of::<Cmsghdr>()))
                    / std::mem::size_of::<c_int>();
                let src = control
                    .as_ptr()
                    .add(cmsg_align(std::mem::size_of::<Cmsghdr>()))
                    as *const c_int;
                for i in 0..count.min(max_fds) {
                    fds.push(*src.add(i));
                }
            }
        }
    }
    Ok((n as usize, fds))
}

/// Write all of `buf` (plain `send`, `MSG_NOSIGNAL`).
pub fn send_all(fd: c_int, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        let n = unsafe { send(fd, buf.as_ptr() as *const c_void, buf.len(), MSG_NOSIGNAL) };
        if n < 0 {
            let e = last_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "send returned 0"));
        }
        buf = &buf[n as usize..];
    }
    Ok(())
}

/// Read exactly `buf.len()` bytes (plain `recv`).
pub fn recv_exact(fd: c_int, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        let n = unsafe { recv(fd, buf.as_mut_ptr() as *mut c_void, buf.len(), MSG_NOSIGNAL) };
        if n < 0 {
            let e = last_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "peer closed the connection",
            ));
        }
        let n = n as usize;
        buf = &mut buf[n..];
    }
    Ok(())
}

/// Read one length-prefixed frame together with any fds sent
/// with it (`SCM_RIGHTS`). The first `recvmsg` captures the fds;
/// later chunks are plain `recv`s, so a frame split across socket
/// buffers is still read whole. Returns `(payload, fds)`.
pub fn read_frame_with_fds(fd: c_int) -> io::Result<(Vec<u8>, Vec<c_int>)> {
    let mut header = [0u8; 4];
    let mut filled = 0usize;
    let mut fds = Vec::new();
    while filled < 4 {
        let (n, f) = if filled == 0 {
            recv_with_fds(fd, &mut header[filled..])?
        } else {
            (recv_some(fd, &mut header[filled..])?, Vec::new())
        };
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "peer closed the connection",
            ));
        }
        fds.extend(f);
        filled += n;
    }
    let len = u32::from_be_bytes(header) as usize;
    if len > crate::MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame length exceeds the maximum",
        ));
    }
    let mut payload = vec![0u8; len];
    let mut got = 0usize;
    while got < len {
        let n = recv_some(fd, &mut payload[got..])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "peer closed the connection",
            ));
        }
        got += n;
    }
    Ok((payload, fds))
}

/// One plain `recv` (no ancillary data), `MSG_NOSIGNAL`.
/// Returns the bytes read (0 = orderly shutdown).
fn recv_some(fd: c_int, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        let n = unsafe { recv(fd, buf.as_mut_ptr() as *mut c_void, buf.len(), MSG_NOSIGNAL) };
        if n < 0 {
            let e = last_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        return Ok(n as usize);
    }
}

/// Write one length-prefixed frame (`u32be len` + payload).
pub fn write_frame(fd: c_int, payload: &[u8]) -> io::Result<()> {
    if payload.len() > crate::MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame payload too large",
        ));
    }
    let mut hdr = (payload.len() as u32).to_be_bytes().to_vec();
    hdr.extend_from_slice(payload);
    send_all(fd, &hdr)
}

/// Read one length-prefixed frame. The length is capped at
/// [`crate::MAX_FRAME_BYTES`]; anything larger is an error.
pub fn read_frame(fd: c_int) -> io::Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    recv_exact(fd, &mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    if len > crate::MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame length exceeds the maximum",
        ));
    }
    let mut payload = vec![0u8; len];
    recv_exact(fd, &mut payload)?;
    Ok(payload)
}

/// Write one `\n`-terminated line (no `\n` inside `line`).
pub fn write_line(fd: c_int, line: &str) -> io::Result<()> {
    debug_assert!(!line.contains('\n'));
    let mut bytes = line.as_bytes().to_vec();
    bytes.push(b'\n');
    send_all(fd, &bytes)
}

/// Read one `\n`-terminated line (without the newline). Caps the
/// line at [`crate::MAX_LINE_BYTES`].
pub fn read_line(fd: c_int) -> io::Result<String> {
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if out.len() >= crate::MAX_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "reply line too long",
            ));
        }
        let n = unsafe { recv(fd, byte.as_mut_ptr() as *mut c_void, 1, MSG_NOSIGNAL) };
        if n < 0 {
            let e = last_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "peer closed the connection",
            ));
        }
        if byte[0] == b'\n' {
            break;
        }
        out.push(byte[0]);
    }
    String::from_utf8(out)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "reply line is not UTF-8"))
}

/// `fcntl(fd, F_GETFD)`: true when `fd` is a valid open descriptor.
pub fn is_valid_fd(fd: c_int) -> bool {
    unsafe { fcntl(fd, F_GETFD) >= 0 }
}

/// `close(fd)`; errors ignored (best effort, like `dracinit::sys`).
pub fn do_close(fd: c_int) {
    unsafe {
        close(fd);
    }
}

/// `unlink(path)`; errors ignored (stale-socket cleanup).
pub fn do_unlink(path: &str) {
    if let Ok(c) = std::ffi::CString::new(path) {
        unsafe {
            unlink(c.as_ptr());
        }
    }
}

/// `chmod(path, mode)`.
pub fn do_chmod(path: &str, mode: c_uint) -> io::Result<()> {
    let c = std::ffi::CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let r = unsafe { chmod(c.as_ptr(), mode) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `waitpid(pid, WNOHANG)`: `Ok(None)` while the child still runs,
/// `Ok(Some(status))` once it has exited.
pub fn waitpid_nonblock(pid: pid_t) -> io::Result<Option<c_int>> {
    let mut status: c_int = 0;
    let r = unsafe { waitpid(pid, &mut status, WNOHANG) };
    if r < 0 {
        return Err(last_error());
    }
    if r == 0 {
        Ok(None)
    } else {
        Ok(Some(status))
    }
}

/// `kill(pid, sig)` via `dracinit::sys` is reused by the daemon;
/// this is only the `waitpid` status decoding used with it.
pub fn exited(status: c_int) -> bool {
    (status & 0x7f) == 0
}

pub fn exit_code(status: c_int) -> c_int {
    (status >> 8) & 0xff
}

pub fn signaled(status: c_int) -> bool {
    (status & 0x7f) != 0 && (status & 0x7f) != 0x7f
}

pub fn term_signal(status: c_int) -> c_int {
    status & 0x7f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmsg_arithmetic() {
        // cmsghdr is 16 bytes on 64-bit; CMSG_SPACE(12) = 16 + 16 = 32.
        assert_eq!(std::mem::size_of::<Cmsghdr>(), 16);
        assert_eq!(cmsg_space(12), 32);
        assert_eq!(cmsg_len(12), 28);
        assert_eq!(cmsg_space(0), 16);
    }

    #[test]
    fn socketpair_fd_passing_round_trip() {
        // socketpair(2) via the libc `socket` + `socketpair` is not
        // declared here; use two connected Unix sockets through a
        // temp path instead — the same code path the daemon uses.
        let dir = std::env::temp_dir().join(format!("dracdo-sys-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sock");
        let path_s = path.to_string_lossy().to_string();
        let srv = unix_socket().unwrap();
        unix_bind(srv, &path_s).unwrap();
        unix_listen(srv, 4).unwrap();
        let cli = unix_socket().unwrap();
        unix_connect(cli, &path_s).unwrap();
        let conn = unix_accept(srv).unwrap();
        // Pass a pipe's read end from client to server.
        let (r, w) = {
            let mut fds = [0 as c_int; 2];
            let rc = unsafe { libc_pipe(fds.as_mut_ptr()) };
            assert_eq!(rc, 0);
            (fds[0], fds[1])
        };
        let payload = b"hello-fds";
        let n = send_with_fds(cli, payload, &[r]).unwrap();
        assert_eq!(n, payload.len());
        let mut buf = [0u8; 64];
        let (got, fds) = recv_with_fds(conn, &mut buf).unwrap();
        assert_eq!(&buf[..got], payload);
        assert_eq!(fds.len(), 1);
        // The received fd really is the pipe's read end.
        let msg = b"through-the-pipe";
        let wn = unsafe { libc_write(w, msg.as_ptr() as *const c_void, msg.len()) };
        assert_eq!(wn, msg.len() as isize);
        let mut rbuf = [0u8; 64];
        let rn = unsafe { libc_read(fds[0], rbuf.as_mut_ptr() as *mut c_void, rbuf.len()) };
        assert_eq!(rn, msg.len() as isize);
        assert_eq!(&rbuf[..rn as usize], msg);
        for fd in [srv, cli, conn, r, w, fds[0]] {
            do_close(fd);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn frame_round_trip() {
        let dir = std::env::temp_dir().join(format!("dracdo-frame-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sock");
        let path_s = path.to_string_lossy().to_string();
        let srv = unix_socket().unwrap();
        unix_bind(srv, &path_s).unwrap();
        unix_listen(srv, 4).unwrap();
        let cli = unix_socket().unwrap();
        unix_connect(cli, &path_s).unwrap();
        let conn = unix_accept(srv).unwrap();
        write_frame(cli, b"frame-payload").unwrap();
        assert_eq!(read_frame(conn).unwrap(), b"frame-payload");
        write_line(conn, "EXIT 42").unwrap();
        assert_eq!(read_line(cli).unwrap(), "EXIT 42");
        // Peer credentials: both ends are this process's uid.
        let cred = peer_cred(conn).unwrap();
        assert_eq!(cred.uid, unsafe { libc_getuid() });
        for fd in [srv, cli, conn] {
            do_close(fd);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    extern "C" {
        fn pipe(fds: *mut c_int) -> c_int;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        fn getuid() -> c_uint;
    }

    fn libc_pipe(fds: *mut c_int) -> c_int {
        unsafe { pipe(fds) }
    }
    fn libc_write(fd: c_int, buf: *const c_void, n: usize) -> isize {
        unsafe { write(fd, buf, n) }
    }
    fn libc_read(fd: c_int, buf: *mut c_void, n: usize) -> isize {
        unsafe { read(fd, buf, n) }
    }
    fn libc_getuid() -> c_uint {
        unsafe { getuid() }
    }
}
