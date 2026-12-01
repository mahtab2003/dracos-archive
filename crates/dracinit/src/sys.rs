//! Raw libc FFI for the syscalls dracinit needs.
//!
//! dracOS Core uses **no external crates**: every libc entry point used by
//! PID 1 is declared here, so the whole init system builds offline and the
//! exact ABI surface is visible in one file. Signatures are the x86_64
//! Linux / glibc ones; other arches are wired in Phase 10.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uchar, c_uint, c_ulong, c_void};
use std::io;

pub type pid_t = c_int;
pub type uid_t = c_uint;
pub type gid_t = c_uint;
pub type mode_t = c_uint;
pub type dev_t = u64;

/// `S_IFCHR` — file-type bits for `mknod(2)` (char device).
pub const S_IFCHR: mode_t = 0o020_000;

pub const WNOHANG: c_int = 1;
pub const SIGTERM: c_int = 15;
pub const SIGINT: c_int = 2;
pub const SIGCHLD: c_int = 17;
pub const SIGKILL: c_int = 9;
pub const SIGHUP: c_int = 1;
pub const SIGPIPE: c_int = 13;
/// SIGUSR1: the suspend signal (Phase 11 M5 step 3). The power
/// manager sends it to PID 1 when a suspend is imminent; PID 1
/// locks the running session before the machine sleeps, so a
/// resumed machine wakes locked, never open.
pub const SIGUSR1: c_int = 10;
pub const SIG_DFL: usize = 0;
pub const SIG_IGN: usize = 1;

/// Linux `reboot(2)` command codes (passed to glibc's `reboot(3)`).
///
/// NOTE: glibc's `reboot` wrapper takes ONE argument — the command — and
/// supplies the `LINUX_REBOOT_MAGIC1`/`MAGIC2` values itself when it makes
/// the raw syscall. Declaring it with the raw 4-argument syscall signature
/// (`reboot(magic1, magic2, cmd, arg)`) is a real bug this code had: the
/// first magic (0xfee1dead) landed in the `howto` slot, the kernel saw an
/// unknown command and returned EINVAL, and every shutdown hung in
/// `shutdown()`'s "halting in a loop" branch (found by the M3 break-it
/// suite, 2026-11-24: `reboot(2) failed: Invalid argument (os error 22)`
/// in all six poweroff scenarios).
pub const RB_AUTOBOOT: c_int = 0x0123_4567;
pub const RB_POWER_OFF: c_int = 0x4321_fedc_u32 as c_int;
pub const RB_HALT_SYSTEM: c_int = 0xcdef_0123_u32 as c_int;

/// `mount(2)` flags.
pub const MS_RDONLY: c_ulong = 1;
pub const MS_NOSUID: c_ulong = 2;
pub const MS_NODEV: c_ulong = 4;
pub const MS_NOEXEC: c_ulong = 8;
pub const MS_MOVE: c_ulong = 8192;

pub const O_RDWR: c_int = 2;
pub const O_WRONLY: c_int = 1;
pub const O_CREAT: c_int = 0o100;
pub const O_APPEND: c_int = 0o2000;
pub const O_NOCTTY: c_int = 0o400;
pub const TIOCSCTTY: c_ulong = 0x540E;

/// `socket(2)` + interface-flags ioctls, for the loopback bring-up.
pub const AF_INET: c_int = 2;
pub const SOCK_DGRAM: c_int = 2;

/// Unix-domain sockets, for the PID 1 control channel (Phase 8 M7).
pub const AF_UNIX: c_int = 1;
pub const SOCK_STREAM: c_int = 1;
pub const SOL_SOCKET: c_int = 1;
/// `SO_PEERCRED` (17): the peer's credentials on a Unix socket.
pub const SO_PEERCRED: c_int = 17;
pub type socklen_t = c_uint;

/// Linux `struct ucred` (from `SO_PEERCRED`): pid, uid, gid.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Ucred {
    pub pid: pid_t,
    pub uid: c_uint,
    pub gid: c_uint,
}
pub const SIOCGIFFLAGS: c_ulong = 0x8913;
pub const SIOCSIFFLAGS: c_ulong = 0x8914;
pub const IFF_UP: u16 = 0x1;
pub const IFF_RUNNING: u16 = 0x40;
/// `termios` flag bits (Linux).
pub const ECHO: u32 = 0o10;
pub const ICANON: u32 = 0o2;
pub const TCSANOW: c_int = 0;

/// Linux `struct termios` (x86_64 layout).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Termios {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: c_uchar,
    pub c_cc: [c_uchar; 32],
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        fstype: *const c_char,
        flags: c_ulong,
        data: *const c_void,
    ) -> c_int;
    fn reboot(howto: c_int) -> c_int;
    fn fork() -> pid_t;
    fn execv(path: *const c_char, argv: *const *const c_char) -> c_int;
    fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char)
        -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn _exit(status: c_int) -> !;
    fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t;
    fn setsid() -> pid_t;
    fn getpid() -> pid_t;
    fn geteuid() -> uid_t;
    fn kill(pid: pid_t, sig: c_int) -> c_int;
    fn signal(signum: c_int, handler: usize) -> usize;
    fn sync();
    fn chdir(path: *const c_char) -> c_int;
    fn setuid(uid: uid_t) -> c_int;
    fn setgid(gid: gid_t) -> c_int;
    fn setgroups(size: c_int, list: *const gid_t) -> c_int;
    fn initgroups(user: *const c_char, group: gid_t) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
    fn getsockopt(
        sockfd: c_int,
        level: c_int,
        optname: c_int,
        optval: *mut c_void,
        optlen: *mut socklen_t,
    ) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, action: c_int, termios: *const Termios) -> c_int;
    fn chroot(path: *const c_char) -> c_int;
    fn chown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int;
    fn mknod(path: *const c_char, mode: mode_t, dev: dev_t) -> c_int;
    fn sethostname(name: *const c_char, len: usize) -> c_int;
}

/// Last errno as an `io::Error`.
pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// `mount(source, target, fstype, flags)`. Returns `Ok(())` or the errno.
pub fn do_mount(source: &str, target: &str, fstype: &str, flags: c_ulong) -> io::Result<()> {
    use std::ffi::CString;
    let s = CString::new(source)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in mount source"))?;
    let t = CString::new(target)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in mount target"))?;
    let f = CString::new(fstype)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in mount fstype"))?;
    let r = unsafe { mount(s.as_ptr(), t.as_ptr(), f.as_ptr(), flags, std::ptr::null()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// glibc `makedev`: pack `(major, minor)` into a `dev_t`.
/// Encoding (see `sys/sysmacros.h`, same as `dracdev::makedev`):
/// major bits 0–11 go to bits 8–19, major bits 12+ go to bits 32+,
/// minor bits 0–7 go to bits 0–7, minor bits 8+ go to bits 12+.
pub fn makedev(major: u32, minor: u32) -> dev_t {
    let major = major as u64;
    let minor = minor as u64;
    ((major & 0xffff_f000) << 32)
        | ((major & 0xfff) << 8)
        | ((minor & 0xffff_ff00) << 12)
        | (minor & 0xff)
}

/// Inverse of [`makedev`] — used by tests to verify the encoding.
pub fn split_dev(dev: dev_t) -> (u32, u32) {
    let major = (((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0xfff)) as u32;
    let minor = (((dev >> 12) & 0xffff_ff00) | (dev & 0xff)) as u32;
    (major, minor)
}

/// `mknod(2)` — create a device node. Returns `Ok(())` or the errno.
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

/// `reboot(2)` via glibc's one-argument wrapper — does not return on success.
/// (glibc supplies the reboot magic numbers itself; see the note on the
/// `RB_*` constants above.)
pub fn do_reboot(cmd: c_int) -> io::Result<()> {
    let r = unsafe { reboot(cmd) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `sethostname(2)` — set the kernel hostname from `name` (no NUL
/// terminator is passed; the length is the byte length of `name`).
/// Returns `Ok(())` or the errno.
pub fn do_sethostname(name: &str) -> io::Result<()> {
    use std::ffi::CString;
    let n = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in hostname"))?;
    let r = unsafe { sethostname(n.as_ptr(), name.len()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn do_fork() -> io::Result<pid_t> {
    let r = unsafe { fork() };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r)
    }
}

/// Replace the current process image. Only returns on error.
pub fn do_execv(path: &str, argv: &[String]) -> io::Result<()> {
    use std::ffi::CString;
    let cpath = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in exec path"))?;
    let cargs: Vec<CString> = argv
        .iter()
        .map(|a| CString::new(a.as_str()))
        .collect::<Result<_, _>>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in exec arg"))?;
    let mut ptrs: Vec<*const c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    let r = unsafe { execv(cpath.as_ptr(), ptrs.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Replace the current process image with an explicit environment.
/// `env` is a list of `KEY=VALUE` strings. Only returns on error.
pub fn do_execve(path: &str, argv: &[String], env: &[String]) -> io::Result<()> {
    use std::ffi::CString;
    let cpath = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in exec path"))?;
    let cargs: Vec<CString> = argv
        .iter()
        .map(|a| CString::new(a.as_str()))
        .collect::<Result<_, _>>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in exec arg"))?;
    let cenv: Vec<CString> = env
        .iter()
        .map(|e| CString::new(e.as_str()))
        .collect::<Result<_, _>>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in env entry"))?;
    let mut aptr: Vec<*const c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
    aptr.push(std::ptr::null());
    let mut eptr: Vec<*const c_char> = cenv.iter().map(|c| c.as_ptr()).collect();
    eptr.push(std::ptr::null());
    let r = unsafe { execve(cpath.as_ptr(), aptr.as_ptr(), eptr.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Write all bytes to `fd` via `write(2)` (async-signal-safe; usable in a
/// forked child before exec).
pub fn write_all(fd: c_int, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let r = unsafe { write(fd, bytes.as_ptr() as *const c_void, bytes.len()) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(4) {
                continue; // EINTR
            }
            return Err(e);
        }
        bytes = &bytes[r as usize..];
    }
    Ok(())
}

pub fn do_exit(status: c_int) -> ! {
    unsafe { _exit(status) }
}

/// `waitpid(-1, WNOHANG)` — returns `Ok(None)` when no child has exited,
/// `Ok(Some((pid, status)))` when one has.
pub fn reap_one() -> io::Result<Option<(pid_t, c_int)>> {
    let mut status: c_int = 0;
    let r = unsafe { waitpid(-1, &mut status, WNOHANG) };
    if r == 0 {
        Ok(None)
    } else if r < 0 {
        let e = last_error();
        // ECHILD (10) just means there are no children left to reap.
        if e.raw_os_error() == Some(10) {
            Ok(None)
        } else {
            Err(e)
        }
    } else {
        Ok(Some((r, status)))
    }
}

/// Blocking `waitpid` for one specific pid.
pub fn wait_for(pid: pid_t) -> io::Result<c_int> {
    let mut status: c_int = 0;
    loop {
        let r = unsafe { waitpid(pid, &mut status, 0) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(4) {
                continue; // EINTR — retry
            }
            return Err(e);
        }
        return Ok(status);
    }
}

pub fn do_setsid() -> io::Result<pid_t> {
    let r = unsafe { setsid() };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r)
    }
}

pub fn do_getpid() -> pid_t {
    unsafe { getpid() }
}

/// The effective uid of this process.
pub fn do_geteuid() -> uid_t {
    unsafe { geteuid() }
}

pub fn do_kill(pid: pid_t, sig: c_int) -> io::Result<()> {
    let r = unsafe { kill(pid, sig) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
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

pub fn ignore_signal(signum: c_int) {
    unsafe {
        signal(signum, SIG_IGN);
    }
}

/// Reset a signal to its default disposition. PID 1's children need this:
/// dracinit catches SIGTERM/SIGINT and ignores SIGHUP/SIGPIPE, but a
/// service (or the rescue shell) must get default behaviour — die on
/// SIGTERM — or `stop_all`'s SIGTERM and `killall` from a shell are no-ops
/// (the inherited handler only sets a flag the child never checks).
pub fn default_signal(signum: c_int) {
    unsafe {
        signal(signum, SIG_DFL);
    }
}

pub fn do_sync() {
    unsafe { sync() }
}

pub fn do_chdir(path: &str) -> io::Result<()> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in chdir path"))?;
    let r = unsafe { chdir(p.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `chroot(path)` — change the root directory (Phase 9 M3:
/// the early-boot root switch). The caller must `chdir("/")`
/// afterwards and exec the new init; the old root stays mounted
/// (see `early.rs` — recorded as debt, the initramfs is ~35 MB).
pub fn do_chroot(path: &str) -> io::Result<()> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in chroot path"))?;
    let r = unsafe { chroot(p.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `mount(source, target, NULL, MS_MOVE, NULL)` — move a mount
/// (Phase 9 M3: move the initramfs `/dev` into the new root
/// before the chroot, so the new init keeps its console).
pub fn do_mount_move(source: &str, target: &str) -> io::Result<()> {
    do_mount(source, target, "", MS_MOVE)
}

pub fn do_setuid(uid: uid_t) -> io::Result<()> {
    let r = unsafe { setuid(uid) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn do_setgid(gid: gid_t) -> io::Result<()> {
    let r = unsafe { setgid(gid) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `chown(path, owner, group)` — change a path's owner and group.
/// Used by the session handoff (Phase 11 M4 step 3) for the handoff
/// directory and the per-user runtime directory.
pub fn do_chown(path: &str, owner: uid_t, group: gid_t) -> io::Result<()> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in chown path"))?;
    let r = unsafe { chown(p.as_ptr(), owner, group) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn do_initgroups(user: &str, gid: gid_t) -> io::Result<()> {
    use std::ffi::CString;
    let u = CString::new(user)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in username"))?;
    let r = unsafe { initgroups(u.as_ptr(), gid) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Set the supplementary group list directly (used when /etc/group is
/// parsed by dracOS itself and `initgroups` is not wanted).
pub fn do_setgroups_list(groups: &[gid_t]) -> io::Result<()> {
    let r = unsafe { setgroups(groups.len() as c_int, groups.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Open a path read/write (no controlling tty). Returns the fd.
pub fn open_rw(path: &str) -> io::Result<c_int> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let r = unsafe { open(p.as_ptr(), O_RDWR | O_NOCTTY) };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r)
    }
}

/// Open a path for append-only writing (created if missing, mode 0644).
pub fn open_append(path: &str) -> io::Result<c_int> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let r = unsafe { open(p.as_ptr(), O_WRONLY | O_CREAT | O_APPEND | O_NOCTTY, 0o644) };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r)
    }
}

/// Open `/dev/null` read/write.
pub fn open_devnull() -> io::Result<c_int> {
    open_rw("/dev/null")
}

pub fn do_dup2(oldfd: c_int, newfd: c_int) -> io::Result<()> {
    let r = unsafe { dup2(oldfd, newfd) };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(())
    }
}

pub fn do_close(fd: c_int) {
    unsafe {
        close(fd);
    }
}

/// Make `fd` the controlling terminal of this session (`TIOCSCTTY`).
pub fn make_controlling_tty(fd: c_int) -> io::Result<()> {
    let r = unsafe { ioctl(fd, TIOCSCTTY, 0 as c_int) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn tcget(fd: c_int) -> io::Result<Termios> {
    let mut t = Termios::default();
    let r = unsafe { tcgetattr(fd, &mut t) };
    if r == 0 {
        Ok(t)
    } else {
        Err(last_error())
    }
}

pub fn tcset(fd: c_int, t: &Termios) -> io::Result<()> {
    let r = unsafe { tcsetattr(fd, TCSANOW, t) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Wait-status helpers (the `WIF*` macros, written out).
pub fn exited(status: c_int) -> bool {
    (status & 0x7f) == 0
}
pub fn exit_code(status: c_int) -> c_int {
    (status >> 8) & 0xff
}
pub fn signaled(status: c_int) -> bool {
    let sig = status & 0x7f;
    sig != 0 && sig != 0x7f
}
pub fn term_signal(status: c_int) -> c_int {
    status & 0x7f
}

/// Build a `struct ifreq` buffer for `name` with `flags` in the
/// `ifr_flags` slot (offset 16, `u16`, native-endian). The kernel's
/// `struct ifreq` is 40 bytes on x86_64; only the name and the flags
/// union member are used by the `SIOCGIFFLAGS`/`SIOCSIFFLAGS` ioctls.
pub fn loopback_ifreq(name: &str, flags: u16) -> [u8; 40] {
    let mut req = [0u8; 40];
    let bytes = name.as_bytes();
    let n = bytes.len().min(15);
    req[..n].copy_from_slice(&bytes[..n]);
    req[16..18].copy_from_slice(&flags.to_ne_bytes());
    req
}

/// Read the `ifr_flags` slot out of an ifreq buffer.
pub fn ifreq_flags(req: &[u8; 40]) -> u16 {
    u16::from_ne_bytes([req[16], req[17]])
}

/// `SO_PEERCRED` on a connected Unix socket: the peer's pid/uid/gid
/// as the kernel saw them. The control channel authenticates on
/// this, not on the socket mode (0600 root-only is the outer
/// layer; a leaked fd or a loosened mode must not grant access).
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

/// Bring up the loopback interface (`lo`, `IFF_UP | IFF_RUNNING`).
///
/// The kernel leaves `lo` DOWN on a fresh boot and nothing else in
/// Core brings it up, so 127.0.0.1 traffic never flows: a TCP connect
/// to loopback sends SYNs into a down device and the connect times
/// out with ETIMEDOUT (Phase 5 M4 wall scenario — the guest
/// `dbclient` to 127.0.0.1 hung for the full TCP timeout while host
/// SSH via eth0 worked at once). Idempotent: if the flags are
/// already set, the write-back is a no-op.
pub fn bring_up_loopback() -> io::Result<()> {
    let fd = unsafe { socket(AF_INET, SOCK_DGRAM, 0) };
    if fd < 0 {
        return Err(last_error());
    }
    let mut req = loopback_ifreq("lo", 0);
    let rc = unsafe { ioctl(fd, SIOCGIFFLAGS, req.as_mut_ptr()) };
    if rc != 0 {
        let e = last_error();
        unsafe { close(fd) };
        return Err(e);
    }
    let flags = ifreq_flags(&req) | IFF_UP | IFF_RUNNING;
    req = loopback_ifreq("lo", flags);
    let rc = unsafe { ioctl(fd, SIOCSIFFLAGS, req.as_mut_ptr()) };
    unsafe { close(fd) };
    if rc != 0 {
        return Err(last_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ifreq_layout_name_and_flags() {
        let req = loopback_ifreq("lo", 0x1);
        assert_eq!(&req[..2], b"lo");
        assert_eq!(req[2], 0);
        assert_eq!(ifreq_flags(&req), 0x1);
        // A longer name is truncated to IFNAMSIZ-1, never overruns.
        let req = loopback_ifreq("eth0123456789abcdef", 0);
        assert_eq!(&req[..15], b"eth0123456789ab");
        assert_eq!(req[15], 0);
        assert_eq!(ifreq_flags(&req), 0);
    }

    /// Live: bring up loopback on the host. Needs CAP_NET_ADMIN, so
    /// run under sudo (`sudo -n cargo test -p dracinit -- --ignored`).
    /// Idempotent on a host where `lo` is already up.
    #[test]
    #[ignore]
    fn bring_up_loopback_live() {
        bring_up_loopback().expect("bring_up_loopback failed");
        // Second call proves idempotence.
        bring_up_loopback().expect("bring_up_loopback failed twice");
    }

    /// `SO_PEERCRED` on a connected Unix socket reports the peer's
    /// real uid — the credential the control channel authenticates
    /// on. Both ends are this process, so both report our uid.
    #[test]
    fn peer_cred_reports_our_uid() {
        use std::os::unix::io::AsRawFd;
        use std::os::unix::net::UnixListener;
        let dir = std::env::temp_dir().join(format!("dracinit-peer-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let client = std::os::unix::net::UnixStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        let cred = peer_cred(server.as_raw_fd()).unwrap();
        assert_eq!(cred.uid, unsafe { libc_getuid() });
        let cred = peer_cred(client.as_raw_fd()).unwrap();
        assert_eq!(cred.uid, unsafe { libc_getuid() });
        assert_eq!(cred.pid as u32, std::process::id());
        drop((listener, client, server));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    extern "C" {
        fn getuid() -> c_uint;
    }

    fn libc_getuid() -> c_uint {
        unsafe { getuid() }
    }
}
