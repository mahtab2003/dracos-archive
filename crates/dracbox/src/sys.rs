//! Raw libc FFI for the syscalls dracbox needs.
//!
//! dracOS Core uses **no external crates**: every libc entry point used
//! by the sandbox is declared here, so the exact ABI surface is visible
//! in one file. Signatures are the x86_64 Linux / glibc ones; other
//! arches are wired in Phase 10.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::io;

pub type pid_t = c_int;
pub type uid_t = c_uint;
pub type gid_t = c_uint;

/// `clone(2)` / `unshare(2)` namespace flags.
pub const CLONE_NEWNS: c_int = 0x0002_0000;
pub const CLONE_NEWUTS: c_int = 0x0400_0000;
pub const CLONE_NEWIPC: c_int = 0x0800_0000;
pub const CLONE_NEWUSER: c_int = 0x1000_0000;
pub const CLONE_NEWPID: c_int = 0x2000_0000;
pub const CLONE_NEWNET: c_int = 0x4000_0000;
pub const CLONE_NEWCGROUP: c_int = 0x0200_0000;

/// Namespace-creation bits: a sandboxed `clone(2)` may never set any
/// of these (enforced by the seccomp filter in `seccomp.rs`).
pub const CLONE_NEWNS_MASK: u32 = (CLONE_NEWNS
    | CLONE_NEWUTS
    | CLONE_NEWIPC
    | CLONE_NEWUSER
    | CLONE_NEWPID
    | CLONE_NEWNET
    | CLONE_NEWCGROUP) as u32;

/// `mount(2)` flags.
pub const MS_RDONLY: c_ulong = 1;
pub const MS_NOSUID: c_ulong = 2;
pub const MS_NODEV: c_ulong = 4;
pub const MS_NOEXEC: c_ulong = 8;
pub const MS_REMOUNT: c_ulong = 32;
pub const MS_BIND: c_ulong = 4096;
pub const MS_REC: c_ulong = 16384;
pub const MS_PRIVATE: c_ulong = 262144;

/// `prctl(2)` options.
pub const PR_SET_NO_NEW_PRIVS: c_int = 38;
pub const PR_SET_NAME: c_int = 15;

/// `setrlimit(2)` resources.
pub const RLIMIT_CPU: c_int = 0;
pub const RLIMIT_AS: c_int = 9;
pub const RLIMIT_NOFILE: c_int = 7;

/// `seccomp(2)` operations and filter return actions.
pub const SECCOMP_SET_MODE_FILTER: c_uint = 1;
pub const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
pub const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;

/// Raw syscall number for `seccomp(2)` on x86_64. The glibc
/// `seccomp` wrapper is absent from some libcs (this host's glibc
/// 2.39 has no `seccomp` symbol), so the filter is installed via
/// the raw `syscall(2)` — the same call the wrapper makes.
pub const SYS_SECCOMP: i64 = 317;

/// Linux audit architecture for x86_64 (`AUDIT_ARCH_X86_64`).
pub const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;

/// Signals.
pub const SIGSYS: c_int = 31;
pub const SIGKILL: c_int = 9;

/// `open(2)` flags used here.
pub const O_WRONLY: c_int = 1;
pub const O_RDONLY: c_int = 0;
pub const O_CREAT: c_int = 0o100;
pub const O_TRUNC: c_int = 0o1000;

/// Linux `struct sock_filter` (classic BPF, 8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SockFilter {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

/// Linux `struct sock_fprog` (16 bytes on x86_64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SockFprog {
    pub len: u16,
    pub filter: *const SockFilter,
}

/// Linux `struct rlimit` (x86_64: two u64).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Rlimit {
    pub rlim_cur: u64,
    pub rlim_max: u64,
}

extern "C" {
    fn unshare(flags: c_int) -> c_int;
    fn mount(
        source: *const c_char,
        target: *const c_char,
        fstype: *const c_char,
        flags: c_ulong,
        data: *const c_void,
    ) -> c_int;
    fn symlink(target: *const c_char, linkpath: *const c_char) -> c_int;
    fn umount2(target: *const c_char, flags: c_int) -> c_int;
    fn prctl(option: c_int, arg2: c_ulong, arg3: c_ulong, arg4: c_ulong, arg5: c_ulong) -> c_int;
    fn setrlimit(resource: c_int, rlim: *const Rlimit) -> c_int;
    fn syscall(num: i64, ...) -> i64;
    fn fork() -> pid_t;
    fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char)
        -> c_int;
    fn execvp(file: *const c_char, argv: *const *const c_char) -> c_int;
    fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t;
    fn getpid() -> pid_t;
    fn getuid() -> uid_t;
    fn getgid() -> gid_t;
    fn sethostname(name: *const c_char, len: usize) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn pipe(fds: *mut c_int) -> c_int;
    fn _exit(status: c_int) -> !;
}

/// Last errno as an `io::Error`.
pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

fn cstring(s: &str) -> io::Result<std::ffi::CString> {
    std::ffi::CString::new(s)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in string"))
}

/// `unshare(2)` with the given clone flags.
pub fn do_unshare(flags: c_int) -> io::Result<()> {
    let r = unsafe { unshare(flags) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `mount(source, target, fstype, flags, data)`.
pub fn do_mount(
    source: Option<&str>,
    target: &str,
    fstype: Option<&str>,
    flags: c_ulong,
    data: Option<&str>,
) -> io::Result<()> {
    let s = match source {
        Some(v) => Some(cstring(v)?),
        None => None,
    };
    let t = cstring(target)?;
    let f = match fstype {
        Some(v) => Some(cstring(v)?),
        None => None,
    };
    let d = match data {
        Some(v) => Some(cstring(v)?),
        None => None,
    };
    let r = unsafe {
        mount(
            s.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            t.as_ptr(),
            f.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            flags,
            d.as_ref()
                .map_or(std::ptr::null(), |c| c.as_ptr() as *const c_void),
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Make every mount under `/` private, recursively, so mounts made
/// inside the sandbox never propagate to the host.
pub fn make_root_private() -> io::Result<()> {
    do_mount(None, "/", None, MS_REC | MS_PRIVATE, None)
}

/// Unmount `target` (`umount2(2)`, no flags).
pub fn do_umount2(target: &str) -> io::Result<()> {
    let t = cstring(target)?;
    let r = unsafe { umount2(t.as_ptr(), 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Create a symlink (best-effort callers ignore EEXIST).
pub fn do_symlink(target: &str, linkpath: &str) -> io::Result<()> {
    let t = cstring(target)?;
    let l = cstring(linkpath)?;
    let r = unsafe { symlink(t.as_ptr(), l.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `prctl(PR_SET_NO_NEW_PRIVS, 1)`.
pub fn set_no_new_privs() -> io::Result<()> {
    let r = unsafe { prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `prctl(PR_SET_NAME, name)` — names the sandboxed init for `ps`.
pub fn set_process_name(name: &str) -> io::Result<()> {
    let n = cstring(name)?;
    let r = unsafe { prctl(PR_SET_NAME, n.as_ptr() as c_ulong, 0, 0, 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// `setrlimit(resource, cur)` with max == cur.
pub fn set_rlimit(resource: c_int, cur: u64) -> io::Result<()> {
    let lim = Rlimit {
        rlim_cur: cur,
        rlim_max: cur,
    };
    let r = unsafe { setrlimit(resource, &lim) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Install a seccomp filter (`SECCOMP_SET_MODE_FILTER`, no flags)
/// via the raw `syscall(2)` (see `SYS_SECCOMP`). The filter must be
/// the last setup step, immediately before exec: every setup
/// syscall (mount, unshare, prctl) happens first.
pub fn install_seccomp_filter(prog: &[SockFilter]) -> io::Result<()> {
    let fprog = SockFprog {
        len: prog.len() as u16,
        filter: prog.as_ptr(),
    };
    let r = unsafe {
        syscall(
            SYS_SECCOMP,
            SECCOMP_SET_MODE_FILTER as i64,
            0i64,
            &fprog as *const SockFprog as i64,
        )
    };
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

/// Replace the current process image, searching PATH like a shell.
/// Only returns on error.
pub fn do_execvp(file: &str, argv: &[String]) -> io::Result<()> {
    let cfile = cstring(file)?;
    let cargs: Vec<std::ffi::CString> =
        argv.iter().map(|a| cstring(a)).collect::<Result<_, _>>()?;
    let mut ptrs: Vec<*const c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    let r = unsafe { execvp(cfile.as_ptr(), ptrs.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Replace the current process image with an explicit environment.
/// Only returns on error.
pub fn do_execve(path: &str, argv: &[String], env: &[String]) -> io::Result<()> {
    let cpath = cstring(path)?;
    let cargs: Vec<std::ffi::CString> =
        argv.iter().map(|a| cstring(a)).collect::<Result<_, _>>()?;
    let cenv: Vec<std::ffi::CString> = env.iter().map(|e| cstring(e)).collect::<Result<_, _>>()?;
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

/// Blocking `waitpid` for one specific pid; returns the raw status.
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

pub fn do_getpid() -> pid_t {
    unsafe { getpid() }
}

pub fn do_getuid() -> uid_t {
    unsafe { getuid() }
}

pub fn do_getgid() -> gid_t {
    unsafe { getgid() }
}

/// `sethostname(2)` for the new UTS namespace.
pub fn do_sethostname(name: &str) -> io::Result<()> {
    let r = unsafe { sethostname(name.as_ptr() as *const c_char, name.len()) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Write `bytes` to `path`, truncating. Used for the
/// `/proc/self/{uid_map,gid_map,setgroups}` writes (a plain
/// `std::fs::write` would do, but this keeps the whole setup path on
/// raw syscalls with exact errno reporting).
pub fn write_file(path: &str, bytes: &[u8]) -> io::Result<()> {
    let p = cstring(path)?;
    let fd = unsafe { open(p.as_ptr(), O_WRONLY | O_TRUNC) };
    if fd < 0 {
        return Err(last_error());
    }
    let mut rest = bytes;
    while !rest.is_empty() {
        let r = unsafe { write(fd, rest.as_ptr() as *const c_void, rest.len()) };
        if r < 0 {
            let e = last_error();
            unsafe { close(fd) };
            if e.raw_os_error() == Some(4) {
                continue; // EINTR — retry
            }
            return Err(e);
        }
        rest = &rest[r as usize..];
    }
    unsafe { close(fd) };
    Ok(())
}

pub fn do_exit(status: c_int) -> ! {
    unsafe { _exit(status) }
}

pub fn do_close(fd: c_int) {
    unsafe {
        close(fd);
    }
}

/// Create an anonymous pipe; returns (read_end, write_end).
pub fn do_pipe() -> io::Result<(c_int, c_int)> {
    let mut fds = [0 as c_int; 2];
    let r = unsafe { pipe(fds.as_mut_ptr()) };
    if r == 0 {
        Ok((fds[0], fds[1]))
    } else {
        Err(last_error())
    }
}

/// Write exactly one byte to a pipe.
pub fn write_one(fd: c_int, b: u8) -> io::Result<()> {
    let r = unsafe { write(fd, &b as *const u8 as *const c_void, 1) };
    if r == 1 {
        Ok(())
    } else if r < 0 {
        Err(last_error())
    } else {
        Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short write on pipe",
        ))
    }
}

/// Read exactly one byte; `Ok(None)` on EOF (the other end closed).
pub fn read_one(fd: c_int) -> io::Result<Option<u8>> {
    let mut b = [0u8; 1];
    loop {
        let r = unsafe { read(fd, b.as_mut_ptr() as *mut c_void, 1) };
        if r == 1 {
            return Ok(Some(b[0]));
        } else if r == 0 {
            return Ok(None);
        }
        let e = last_error();
        if e.raw_os_error() == Some(4) {
            continue; // EINTR — retry
        }
        return Err(e);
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
