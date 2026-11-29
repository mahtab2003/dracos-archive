//! Low-level terminal syscalls for `dractui`: termios, window size,
//! `poll`-based reads. Same shape as `dracsh::sys` / `dracnet::sys` —
//! direct `extern "C"` declarations, no external crates.
//!
//! All functions here are Linux x86_64/aarch64 `struct` layouts as
//! used by glibc. The terminal is always fd 0 (stdin) for input and
//! fd 1 (stdout) for output.

use std::io;
use std::os::raw::{c_int, c_short, c_ulong, c_void};

pub type Pid = i32;

/// Linux x86_64/aarch64 `struct termios` (60 bytes on x86_64, 60 on
/// aarch64 too: 4 flag words, line byte, 32 control chars, speeds).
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

/// Linux `struct winsize` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Winsize {
    pub ws_row: u16,
    pub ws_col: u16,
    pub ws_xpixel: u16,
    pub ws_ypixel: u16,
}

/// Linux `struct pollfd` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PollFd {
    pub fd: c_int,
    pub events: c_short,
    pub revents: c_short,
}

pub const ICANON: u32 = 0x0002;
pub const ECHO: u32 = 0x0008;
pub const ISIG: u32 = 0x0001;
pub const ICRNL: u32 = 0x0100;
pub const IXON: u32 = 0x0400;
pub const OPOST: u32 = 0x0001;
pub const TCSANOW: c_int = 0;
pub const TIOCGWINSZ: c_int = 0x5413;
pub const POLLIN: c_short = 0x0001;
pub const EINTR: i32 = 4;

extern "C" {
    fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, action: c_int, termios: *const Termios) -> c_int;
    fn isatty(fd: c_int) -> c_int;
    fn ioctl(fd: c_int, request: c_int, ...) -> c_int;
    // `nfds_t` is `unsigned long`: c_ulong (u64 on LP64, u32 on ILP32).
    // A fixed u64 here shifts the AAPCS register allocation on 32-bit
    // ARM and hands the kernel a garbage nfds — the same bug that
    // segfaulted dracdev on armv7 (see dracdev/src/sys.rs).
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
}

/// Last errno as an `io::Error`.
pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// True when `fd` is a terminal.
pub fn is_tty(fd: c_int) -> bool {
    unsafe { isatty(fd) == 1 }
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

/// Switch fd 0 to raw mode: no canonical buffering, no echo, no
/// signal generation (the app handles Ctrl-C/Ctrl-Z itself), no
/// CR translation, no output post-processing. Returns the previous
/// settings for restoring.
pub fn enable_raw_mode() -> io::Result<Termios> {
    let saved = get_termios()?;
    let mut raw = saved;
    raw.c_iflag &= !(ICRNL | IXON);
    raw.c_oflag &= !OPOST;
    raw.c_lflag &= !(ICANON | ECHO | ISIG);
    raw.c_cc[6] = 1; // VMIN: return after 1 byte
    raw.c_cc[5] = 0; // VTIME: no timeout
    set_termios(&raw)?;
    Ok(saved)
}

/// Restore terminal settings saved by `enable_raw_mode`. Best-effort:
/// never fails the caller.
pub fn restore_termios(t: &Termios) {
    let _ = set_termios(t);
}

/// Query the terminal size of fd 1 (stdout). Returns (cols, rows).
/// A 0x0 result (a pty that never had a size set) falls back to 80x24.
pub fn terminal_size() -> io::Result<(u16, u16)> {
    let mut ws = Winsize::default();
    let r = unsafe { ioctl(1, TIOCGWINSZ, &mut ws as *mut Winsize) };
    if r != 0 {
        return Err(last_error());
    }
    if ws.ws_col == 0 || ws.ws_row == 0 {
        return Ok((80, 24));
    }
    Ok((ws.ws_col, ws.ws_row))
}

/// Wait up to `timeout_ms` for input on fd 0, then read up to
/// `buf.len()` bytes. Returns the number of bytes read: 0 means the
/// timeout expired with nothing to read. EINTR retries.
pub fn read_timeout(buf: &mut [u8], timeout_ms: c_int) -> io::Result<usize> {
    let mut pfd = PollFd {
        fd: 0,
        events: POLLIN,
        revents: 0,
    };
    loop {
        let r = unsafe { poll(&mut pfd, 1, timeout_ms) };
        if r < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(e);
        }
        if r == 0 {
            return Ok(0);
        }
        break;
    }
    loop {
        let n = unsafe { read(0, buf.as_mut_ptr() as *mut c_void, buf.len()) };
        if n < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(e);
        }
        return Ok(n as usize);
    }
}

/// Write all of `buf` to fd 1, retrying on EINTR and short writes.
pub fn write_all_stdout(buf: &[u8]) -> io::Result<()> {
    let mut off = 0;
    while off < buf.len() {
        let n = unsafe { write(1, buf[off..].as_ptr() as *const c_void, buf.len() - off) };
        if n < 0 {
            let e = last_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(e);
        }
        off += n as usize;
    }
    Ok(())
}
