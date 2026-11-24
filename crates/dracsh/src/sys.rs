//! Raw libc FFI for the syscalls dracsh needs.
//!
//! dracOS Core uses **no external crates**: every libc entry point used
//! by the shell is declared here, so the shell builds offline and the
//! exact ABI surface is visible in one file. Signatures are the x86_64
//! Linux / glibc ones; other arches are wired in Phase 10.
//!
//! NOTE (learned in Phase 2, dracinit `sys.rs`): glibc wrappers do NOT
//! always match the raw syscall signature — e.g. glibc's `reboot` takes
//! one argument, not the raw four. Every declaration below was checked
//! against the glibc wrapper form, not the raw syscall.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::io;

pub type pid_t = c_int;
pub type mode_t = c_uint;

pub const WNOHANG: c_int = 1;
pub const WUNTRACED: c_int = 2;
pub const SIGINT: c_int = 2;
pub const SIGQUIT: c_int = 3;
pub const SIGKILL: c_int = 9;
pub const SIGTERM: c_int = 15;
pub const SIGCHLD: c_int = 17;
pub const SIGCONT: c_int = 18;
pub const SIGSTOP: c_int = 19;
pub const SIGTSTP: c_int = 20;
pub const SIGTTIN: c_int = 21;
pub const SIGTTOU: c_int = 22;
pub const SIGPIPE: c_int = 13;
pub const SIG_DFL: usize = 0;
pub const SIG_IGN: usize = 1;
pub const X_OK: c_int = 1;
pub const F_OK: c_int = 0;
pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const O_CREAT: c_int = 0o100;
pub const O_TRUNC: c_int = 0o1000;
pub const O_APPEND: c_int = 0o2000;

pub const EINTR: i32 = 4;
pub const ECHILD: i32 = 10;
pub const ENOENT: i32 = 2;
pub const EACCES: i32 = 13;

/// Terminal flags for raw mode (Linux x86_64 termios).
pub const ICANON: u32 = 0x0002;
pub const ECHO: u32 = 0x0008;
pub const ISIG: u32 = 0x0001;
pub const TCSANOW: i32 = 0;

/// Linux x86_64 `struct termios` (60 bytes): 4 flag words, line
/// discipline byte, 32 control chars, input/output speeds.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Termios {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: u8,
    pub c_cc: [u8; 32],
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

extern "C" {
    fn fork() -> pid_t;
    fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char)
        -> c_int;
    fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t;
    fn pipe(fds: *mut c_int) -> c_int;
    fn dup(fd: c_int) -> c_int;
    fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn chdir(path: *const c_char) -> c_int;
    fn getpid() -> pid_t;
    fn getppid() -> pid_t;
    fn geteuid() -> c_uint;
    fn getuid() -> c_uint;
    fn kill(pid: pid_t, sig: c_int) -> c_int;
    fn signal(signum: c_int, handler: usize) -> usize;
    fn setpgid(pid: pid_t, pgid: pid_t) -> c_int;
    fn getpgrp() -> pid_t;
    fn tcsetpgrp(fd: c_int, pgrp: pid_t) -> c_int;
    fn tcgetpgrp(fd: c_int) -> pid_t;
    fn isatty(fd: c_int) -> c_int;
    fn access(path: *const c_char, mode: c_int) -> c_int;
    fn getcwd(buf: *mut c_char, size: usize) -> *mut c_char;
    fn umask(mask: mode_t) -> mode_t;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn _exit(status: c_int) -> !;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, action: c_int, termios: *const Termios) -> c_int;
}

/// Last errno as an `io::Error`.
pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

pub fn do_fork() -> io::Result<pid_t> {
    let r = unsafe { fork() };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r)
    }
}

/// Replace the current process image with an explicit environment.
/// Only returns on error.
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

/// What `waitpid` reported for one child.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WaitResult {
    Exited(i32),
    Signaled(i32),
    Stopped(i32),
}

/// Blocking `waitpid` for one pid, reporting stopped children too
/// (`WUNTRACED`) — a Ctrl-Z'd foreground job must stop the shell's wait
/// instead of hanging it. Returns `Ok(None)` only on ECHILD.
pub fn wait_for_trace(pid: pid_t) -> io::Result<Option<WaitResult>> {
    let mut status: c_int = 0;
    loop {
        let r = unsafe { waitpid(pid, &mut status, WUNTRACED) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            if e.raw_os_error() == Some(ECHILD) {
                return Ok(None);
            }
            return Err(e);
        }
        return Ok(Some(decode_status(status)));
    }
}

/// Blocking `waitpid` for one pid, reporting only exit/signal (no
/// `WUNTRACED` — used by the `wait` builtin, which waits for
/// termination, not stops). Returns `Ok(None)` only on ECHILD.
pub fn wait_for(pid: pid_t) -> io::Result<Option<WaitResult>> {
    let mut status: c_int = 0;
    loop {
        let r = unsafe { waitpid(pid, &mut status, 0) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            if e.raw_os_error() == Some(ECHILD) {
                return Ok(None);
            }
            return Err(e);
        }
        return Ok(Some(decode_status(status)));
    }
}

/// Non-blocking reap of any child. `Ok(None)` when none has exited.
pub fn reap_one() -> io::Result<Option<(pid_t, c_int)>> {
    let mut status: c_int = 0;
    let r = unsafe { waitpid(-1, &mut status, WNOHANG) };
    if r == 0 {
        Ok(None)
    } else if r < 0 {
        let e = last_error();
        if e.raw_os_error() == Some(ECHILD) {
            Ok(None)
        } else {
            Err(e)
        }
    } else {
        Ok(Some((r, status)))
    }
}

fn decode_status(status: c_int) -> WaitResult {
    if (status & 0xff) == 0x7f {
        WaitResult::Stopped((status >> 8) & 0xff)
    } else if (status & 0x7f) == 0 {
        WaitResult::Exited((status >> 8) & 0xff)
    } else {
        WaitResult::Signaled(status & 0x7f)
    }
}

/// Exit status a shell reports for a `WaitResult` (128+signal, as bash).
pub fn wait_status(w: WaitResult) -> i32 {
    match w {
        WaitResult::Exited(code) => code,
        WaitResult::Signaled(sig) => 128 + sig,
        WaitResult::Stopped(sig) => 128 + sig,
    }
}

/// Decode a raw status word the way `reap_one` returns it.
pub fn decode_raw(status: c_int) -> WaitResult {
    decode_status(status)
}

pub fn do_pipe() -> io::Result<(c_int, c_int)> {
    let mut fds = [0 as c_int; 2];
    let r = unsafe { pipe(fds.as_mut_ptr()) };
    if r == 0 {
        Ok((fds[0], fds[1]))
    } else {
        Err(last_error())
    }
}

pub fn do_dup(fd: c_int) -> io::Result<c_int> {
    let r = unsafe { dup(fd) };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r)
    }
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

pub fn do_getpid() -> pid_t {
    unsafe { getpid() }
}

pub fn do_getppid() -> pid_t {
    unsafe { getppid() }
}

pub fn do_geteuid() -> c_uint {
    unsafe { geteuid() }
}

pub fn do_getuid() -> c_uint {
    unsafe { getuid() }
}

pub fn do_kill(pid: pid_t, sig: c_int) -> io::Result<()> {
    let r = unsafe { kill(pid, sig) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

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

/// Reset a signal to its default disposition (children of the shell must
/// get default behaviour — die on SIGINT/SIGTERM — even though the
/// interactive shell itself ignores them).
pub fn default_signal(signum: c_int) {
    unsafe {
        signal(signum, SIG_DFL);
    }
}

pub fn do_setpgid(pid: pid_t, pgid: pid_t) -> io::Result<()> {
    let r = unsafe { setpgid(pid, pgid) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn do_getpgrp() -> pid_t {
    unsafe { getpgrp() }
}

pub fn do_tcsetpgrp(fd: c_int, pgrp: pid_t) -> io::Result<()> {
    let r = unsafe { tcsetpgrp(fd, pgrp) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn do_tcgetpgrp(fd: c_int) -> pid_t {
    unsafe { tcgetpgrp(fd) }
}

pub fn is_tty(fd: c_int) -> bool {
    (unsafe { isatty(fd) }) == 1
}

/// `access(path, X_OK)` — is this path executable?
pub fn is_executable(path: &str) -> bool {
    use std::ffi::CString;
    let Ok(p) = CString::new(path) else {
        return false;
    };
    (unsafe { access(p.as_ptr(), X_OK) }) == 0
}

pub fn path_exists(path: &str) -> bool {
    use std::ffi::CString;
    let Ok(p) = CString::new(path) else {
        return false;
    };
    (unsafe { access(p.as_ptr(), F_OK) }) == 0
}

pub fn do_getcwd() -> io::Result<String> {
    let mut buf = vec![0 as c_char; 4096];
    let r = unsafe { getcwd(buf.as_mut_ptr(), buf.len()) };
    if r.is_null() {
        return Err(last_error());
    }
    let s = unsafe { std::ffi::CStr::from_ptr(r) }
        .to_string_lossy()
        .into_owned();
    Ok(s)
}

pub fn do_umask(mask: mode_t) -> mode_t {
    unsafe { umask(mask) }
}

/// Open a file, returning the fd. `mode` is used when O_CREAT is set.
pub fn do_open(path: &str, flags: c_int, mode: mode_t) -> io::Result<c_int> {
    use std::ffi::CString;
    let p = CString::new(path)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in open path"))?;
    let r = unsafe { open(p.as_ptr(), flags, mode) };
    if r < 0 {
        Err(last_error())
    } else {
        Ok(r)
    }
}

pub fn do_exit(status: c_int) -> ! {
    unsafe { _exit(status) }
}

/// Write all bytes to `fd` via `write(2)` (async-signal-safe; usable in a
/// forked child before exec).
pub fn write_all(fd: c_int, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let r = unsafe { write(fd, bytes.as_ptr() as *const c_void, bytes.len()) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(e);
        }
        bytes = &bytes[r as usize..];
    }
    Ok(())
}

/// Read up to `buf.len()` bytes from `fd` (0 on EOF).
pub fn do_read(fd: c_int, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        let r = unsafe { read(fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(e);
        }
        return Ok(r as usize);
    }
}

/// Read the current terminal settings of fd 0.
pub fn get_termios() -> io::Result<Termios> {
    let mut t = Termios {
        c_iflag: 0,
        c_oflag: 0,
        c_cflag: 0,
        c_lflag: 0,
        c_line: 0,
        c_cc: [0; 32],
        c_ispeed: 0,
        c_ospeed: 0,
    };
    let r = unsafe { tcgetattr(0, &mut t) };
    if r == 0 {
        Ok(t)
    } else {
        Err(last_error())
    }
}

/// Apply terminal settings to fd 0.
pub fn set_termios(t: &Termios) -> io::Result<()> {
    let r = unsafe { tcsetattr(0, TCSANOW, t) };
    if r == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Switch fd 0 to raw mode (no canonical buffering, no echo, no
/// signal generation — the editor handles Ctrl-C/Ctrl-D itself) and
/// return the previous settings for restoring.
pub fn enable_raw_mode() -> io::Result<Termios> {
    let saved = get_termios()?;
    let mut raw = saved;
    raw.c_lflag &= !(ICANON | ECHO | ISIG);
    raw.c_cc[6] = 1; // VMIN: return after 1 byte
    raw.c_cc[5] = 0; // VTIME: no timeout
    set_termios(&raw)?;
    Ok(saved)
}

/// Restore terminal settings saved by `enable_raw_mode`.
pub fn restore_termios(t: &Termios) {
    let _ = set_termios(t);
}
