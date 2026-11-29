//! Raw syscalls / libc wrappers for the account database.
//!
//! Same rule as the rest of the workspace: no external crates, glibc
//! wrappers written out by hand. Only what `dracaccount` needs lives
//! here: `crypt(3)`, file locking, fsync, `/dev/urandom`, termios for
//! password prompts, `mkdir`/`chown`.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::io::AsRawFd;
use std::path::Path;

pub type uid_t = c_uint;
pub type gid_t = c_uint;
pub type mode_t = c_uint;
pub type pid_t = c_int;

pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const O_CREAT: c_int = 0o100;
pub const O_EXCL: c_int = 0o200;
pub const O_TRUNC: c_int = 0o1000;
// `O_DIRECTORY` / `O_NOFOLLOW` are NOT the asm-generic values on
// every arch. AArch64 (and 32-bit ARM) use the ARM flag values —
// kernel `arch/arm64/include/uapi/asm/fcntl.h` ("Using our own
// definitions for AArch32 (compat) support") and glibc
// `sysdeps/unix/sysv/linux/aarch64/bits/fcntl.h` agree:
// O_DIRECTORY is 040000, O_NOFOLLOW is 0100000, O_DIRECT is
// 0200000. The asm-generic values (O_DIRECTORY 00200000,
// O_NOFOLLOW 00400000) are what x86/x86_64 use. Getting this
// wrong is silent and serious: on aarch64 the asm-generic
// O_DIRECTORY (0x10000) is read by the kernel as O_DIRECT and
// `open()` on a directory fails EINVAL (broke the Phase 10 M2
// sysroot verify's drackey smoke), and the asm-generic
// O_NOFOLLOW (0x20000) is read as O_LARGEFILE, so the symlink
// guard on the account-database write silently stops working.
// QEMU user-mode (qemu-aarch64-static) translates guest flags
// with the same ARM table, which is why the failure only shows
// on the aarch64 build, never on x86_64/i686.
#[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
pub const O_NOFOLLOW: c_int = 0o100000;
#[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
pub const O_DIRECTORY: c_int = 0o40000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
pub const O_NOFOLLOW: c_int = 0o400000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
pub const O_DIRECTORY: c_int = 0o200000;
pub const O_CLOEXEC: c_int = 0o2000000;

pub const LOCK_EX: c_int = 2;
pub const LOCK_NB: c_int = 4;
pub const LOCK_UN: c_int = 8;

/// `termios` flag bits (Linux).
pub const ECHO: u32 = 0o10;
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
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn flock(fd: c_int, operation: c_int) -> c_int;
    fn fsync(fd: c_int) -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn mkdir(path: *const c_char, mode: mode_t) -> c_int;
    fn fchmod(fd: c_int, mode: mode_t) -> c_int;
    fn chown(path: *const c_char, owner: uid_t, group: gid_t) -> c_int;
    fn geteuid() -> uid_t;
    fn getuid() -> uid_t;
    fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, action: c_int, termios: *const Termios) -> c_int;
}

#[link(name = "crypt")]
extern "C" {
    /// glibc `crypt(3)` — hashes `key` with `salt` (the full shadow hash
    /// is passed as the salt; the returned string embeds the algorithm,
    /// salt and hash for comparison).
    fn crypt(key: *const c_char, salt: *const c_char) -> *mut c_char;
}

/// `crypt(3)` — returns the full hash string, or an error if crypt fails
/// (e.g. unsupported hash format).
///
/// glibc `crypt(3)` is NOT thread-safe: it returns a pointer to a
/// static buffer. All calls are serialised on [`CRYPT_LOCK`] and the
/// result is copied to a Rust `String` while the lock is held, so
/// parallel callers (e.g. the test harness) can never see another
/// thread's hash.
pub fn crypt_password(password: &str, salt: &str) -> io::Result<String> {
    use std::ffi::{CStr, CString};
    use std::sync::Mutex;
    static CRYPT_LOCK: Mutex<()> = Mutex::new(());
    let _guard = CRYPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let key = CString::new(password)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in password"))?;
    let s = CString::new(salt)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in salt"))?;
    let out = unsafe { crypt(key.as_ptr(), s.as_ptr()) };
    if out.is_null() {
        return Err(io::Error::new(io::ErrorKind::Other, "crypt(3) failed"));
    }
    let text = unsafe { CStr::from_ptr(out) }
        .to_string_lossy()
        .into_owned();
    Ok(text)
}

/// Open with explicit flags/mode (for temp files created with
/// O_EXCL|O_NOFOLLOW so a symlink can never redirect the write).
pub fn open_raw(path: *const c_char, flags: c_int, mode: mode_t) -> c_int {
    unsafe { open(path, flags, mode) }
}

/// Close an fd opened by [`open_raw`].
pub fn close_raw(fd: c_int) {
    unsafe { close(fd) };
}

/// Open `path` (creating it 0600 if absent) and take an exclusive
/// non-blocking `flock`. Returns the fd; the lock is held until the fd
/// is closed. `Err` with `WouldBlock` when another process holds it.
pub fn open_locked(path: &Path) -> io::Result<c_int> {
    use std::ffi::CString;
    let c = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let fd = unsafe { open(c.as_ptr(), O_RDWR | O_CREAT | O_CLOEXEC, 0o600) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { flock(fd, LOCK_EX | LOCK_NB) } != 0 {
        let e = io::Error::last_os_error();
        unsafe { close(fd) };
        return Err(e);
    }
    Ok(fd)
}

/// Release a lock taken by [`open_locked`] (close drops the flock).
pub fn close_locked(fd: c_int) {
    unsafe { close(fd) };
}

/// `fsync` an open fd.
pub fn fsync_fd(fd: c_int) -> io::Result<()> {
    if unsafe { fsync(fd) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `fsync` a directory (so a rename inside it is durable).
pub fn fsync_dir(path: &Path) -> io::Result<()> {
    use std::ffi::CString;
    let c = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let fd = unsafe { open(c.as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let r = fsync_fd(fd);
    unsafe { close(fd) };
    r
}

/// Write all bytes to an fd.
pub fn write_all_fd(fd: c_int, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let n = unsafe { write(fd, bytes.as_ptr() as *const c_void, bytes.len()) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "write returned 0"));
        }
        bytes = &bytes[n as usize..];
    }
    Ok(())
}

/// Read exactly `n` random bytes from `/dev/urandom`.
pub fn random_bytes(n: usize) -> io::Result<Vec<u8>> {
    let mut f = File::open("/dev/urandom")?;
    let mut buf = vec![0u8; n];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// Effective uid of this process.
pub fn euid() -> u32 {
    unsafe { geteuid() }
}

/// Real uid of this process.
pub fn ruid() -> u32 {
    unsafe { getuid() }
}

/// `mkdir(path, mode)`; `Ok` when created, `Err` otherwise (including
/// EEXIST — the caller decides whether that is fine).
pub fn mkdir_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::ffi::CString;
    let c = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    if unsafe { mkdir(c.as_ptr(), mode) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `fchmod(fd, mode)` — force exact permissions (open's mode is
/// masked by the umask; account files must be exactly 0644/0600).
pub fn fchmod_fd(fd: c_int, mode: u32) -> io::Result<()> {
    if unsafe { fchmod(fd, mode) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `chown(path, uid, gid)`.
pub fn chown_path(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    use std::ffi::CString;
    let c = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    if unsafe { chown(c.as_ptr(), uid, gid) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Read one line from the controlling terminal with echo disabled.
/// Returns `None` when there is no tty or the read fails. The caller
/// must zeroize the returned string when done.
pub fn read_password_tty(prompt: &str) -> Option<String> {
    use std::io::Write;
    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    let fd = tty.as_raw_fd();
    let mut old = Termios::default();
    if unsafe { tcgetattr(fd, &mut old) } != 0 {
        return None;
    }
    let mut noecho = old;
    noecho.c_lflag &= !ECHO;
    // Keep canonical mode so line editing still works; disable echo only.
    if unsafe { tcsetattr(fd, TCSANOW, &noecho) } != 0 {
        return None;
    }
    let _ = tty.write_all(prompt.as_bytes());
    let _ = tty.flush();
    let mut line = String::new();
    let got = {
        let mut reader = io::BufReader::new(&mut tty);
        io::BufRead::read_line(&mut reader, &mut line).ok()
    };
    unsafe { tcsetattr(fd, TCSANOW, &old) };
    let _ = tty.write_all(b"\n");
    let _ = tty.flush();
    match got {
        Some(_) => {
            let line = line.trim_end_matches(['\n', '\r']).to_string();
            Some(line)
        }
        None => None,
    }
}

/// Overwrite a string's bytes in place (volatile, so the compiler may
/// not elide it), then clear it. Call on every password buffer once
/// its hash has been computed.
pub fn zeroize_string(s: &mut String) {
    unsafe {
        let p = s.as_mut_ptr();
        for i in 0..s.len() {
            std::ptr::write_volatile(p.add(i), 0);
        }
    }
    s.clear();
}
