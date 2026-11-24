//! Raw libc FFI for the entry points drac-coreutils needs.
//!
//! Same rule as dracinit/dracsh: no external crates, glibc wrapper
//! signatures (not raw syscall numbers). Signatures are the x86_64
//! Linux / glibc ones; other arches are wired in Phase 10.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_long, c_void};

pub const AT_FDCWD: c_int = -100;
pub const AT_SYMLINK_NOFOLLOW: c_int = 0x100;

/// Linux `struct utsname` (six 65-byte fields).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Utsname {
    pub sysname: [c_char; 65],
    pub nodename: [c_char; 65],
    pub release: [c_char; 65],
    pub version: [c_char; 65],
    pub machine: [c_char; 65],
    pub domainname: [c_char; 65],
}

impl Default for Utsname {
    fn default() -> Self {
        Utsname {
            sysname: [0; 65],
            nodename: [0; 65],
            release: [0; 65],
            version: [0; 65],
            machine: [0; 65],
            domainname: [0; 65],
        }
    }
}

/// Linux `struct statvfs` (x86_64 layout: all fields `unsigned long`).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Statvfs {
    pub f_bsize: u64,
    pub f_frsize: u64,
    pub f_blocks: u64,
    pub f_bfree: u64,
    pub f_bavail: u64,
    pub f_files: u64,
    pub f_ffree: u64,
    pub f_favail: u64,
    pub f_fsid: u64,
    pub f_flag: u64,
    pub f_namemax: u64,
}

/// `CLOCK_REALTIME` for `clock_settime`.
pub const CLOCK_REALTIME: c_int = 0;

/// Linux `struct timespec`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

/// glibc `struct tm` (x86_64 layout, incl. the glibc extensions).
#[repr(C)]
pub struct Tm {
    pub tm_sec: c_int,
    pub tm_min: c_int,
    pub tm_hour: c_int,
    pub tm_mday: c_int,
    pub tm_mon: c_int,
    pub tm_year: c_int,
    pub tm_wday: c_int,
    pub tm_yday: c_int,
    pub tm_isdst: c_int,
    pub tm_gmtoff: c_long,
    pub tm_zone: *const c_char,
}

impl Default for Tm {
    fn default() -> Self {
        Tm {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 0,
            tm_mon: 0,
            tm_year: 0,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: 0,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        }
    }
}

extern "C" {
    fn utimensat(
        dirfd: c_int,
        pathname: *const c_char,
        times: *const Timespec,
        flags: c_int,
    ) -> c_int;
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    fn mktime(tm: *mut Tm) -> i64;
    fn timegm(tm: *mut Tm) -> i64;
    fn strftime(s: *mut c_char, max: usize, format: *const c_char, tm: *const Tm) -> usize;
    fn signal(signum: c_int, handler: usize) -> usize;
    fn uname(buf: *mut Utsname) -> c_int;
    fn statvfs(path: *const c_char, buf: *mut Statvfs) -> c_int;
    fn gethostname(name: *mut c_char, len: usize) -> c_int;
    fn sethostname(name: *const c_char, len: usize) -> c_int;
    fn getuid() -> u32;
    fn geteuid() -> u32;
    fn getgid() -> u32;
    fn getegid() -> u32;
    fn getgroups(size: c_int, list: *mut u32) -> c_int;
    fn sync();
    fn syncfs(fd: c_int) -> c_int;
    fn ttyname(fd: c_int) -> *mut c_char;
    fn isatty(fd: c_int) -> c_int;
    fn clock_settime(clk: c_int, ts: *const Timespec) -> c_int;
    fn umask(mask: u32) -> u32;
    fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    fn tzset();
}

pub const SIGINT: c_int = 2;
pub const SIG_IGN: usize = 1;

/// Ignore SIGINT in this process (for `tee -i`).
pub fn ignore_sigint() {
    unsafe {
        signal(SIGINT, SIG_IGN);
    }
}

/// UTC offset (seconds east of UTC) in effect at `secs`, from glibc's
/// `localtime_r` (`tm_gmtoff`, which honours `TZ`).
pub fn local_gmtoff(secs: i64) -> i64 {
    let mut tm = Tm::default();
    let r = unsafe { localtime_r(&secs, &mut tm as *mut Tm) };
    if r.is_null() {
        0
    } else {
        tm.tm_gmtoff as i64
    }
}

/// Set atime+mtime on `path` (both from `times`); follows symlinks
/// unless `no_follow` is set. Returns the raw libc result (0 ok).
pub fn utimens(path: &str, times: &[Timespec; 2], no_follow: bool) -> c_int {
    let cpath = std::ffi::CString::new(path).unwrap_or_default();
    let flags = if no_follow { AT_SYMLINK_NOFOLLOW } else { 0 };
    unsafe { utimensat(AT_FDCWD, cpath.as_ptr(), times.as_ptr(), flags) }
}

/// Format a unix timestamp with a `strftime` format string, in local
/// time (glibc honours `TZ`, as GNU `ls`/`date` do).
pub fn format_time(secs: i64, fmt: &str) -> String {
    let mut tm = Tm::default();
    let r = unsafe { localtime_r(&secs, &mut tm as *mut Tm) };
    if r.is_null() {
        return String::new();
    }
    let cfmt = std::ffi::CString::new(fmt).unwrap_or_default();
    let mut buf = vec![0u8; 128];
    let n = unsafe {
        strftime(
            buf.as_mut_ptr() as *mut c_char,
            buf.len(),
            cfmt.as_ptr(),
            &tm as *const Tm,
        )
    };
    if n == 0 {
        return String::new();
    }
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// Current time as a `Timespec` (from `std`, no FFI needed).
pub fn now_timespec() -> Timespec {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Timespec {
        tv_sec: d.as_secs() as i64,
        tv_nsec: d.subsec_nanos() as i64,
    }
}

/// Read a NUL-terminated field out of a `utsname` struct.
pub fn uts_field(f: &[c_char; 65]) -> String {
    let bytes: Vec<u8> = f
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `uname(2)` — kernel name, hostname, release, version, machine.
pub fn uname_info() -> Option<Utsname> {
    let mut u = Utsname::default();
    let r = unsafe { uname(&mut u as *mut Utsname) };
    if r == 0 {
        Some(u)
    } else {
        None
    }
}

/// `statvfs(2)` for `path`.
pub fn statvfs_of(path: &str) -> Option<Statvfs> {
    let cpath = std::ffi::CString::new(path).ok()?;
    let mut v = Statvfs::default();
    let r = unsafe { statvfs(cpath.as_ptr(), &mut v as *mut Statvfs) };
    if r == 0 {
        Some(v)
    } else {
        None
    }
}

/// `gethostname(2)`.
pub fn hostname() -> Option<String> {
    let mut buf = vec![0u8; 256];
    let r = unsafe { gethostname(buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if r != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

/// `sethostname(2)`; returns the raw libc result (0 ok, -1 + errno).
pub fn set_hostname(name: &str) -> c_int {
    let cname = std::ffi::CString::new(name).unwrap_or_default();
    unsafe { sethostname(cname.as_ptr(), cname.as_bytes().len()) }
}

/// (uid, euid, gid, egid).
pub fn uids() -> (u32, u32, u32, u32) {
    unsafe { (getuid(), geteuid(), getgid(), getegid()) }
}

/// Supplementary group IDs from `getgroups(2)` (kernel order).
pub fn supplementary_groups() -> Vec<u32> {
    let n = unsafe { getgroups(0, std::ptr::null_mut()) };
    if n <= 0 {
        return Vec::new();
    }
    let mut list = vec![0u32; n as usize];
    let m = unsafe { getgroups(n, list.as_mut_ptr()) };
    if m < 0 {
        return Vec::new();
    }
    list.truncate(m as usize);
    list
}

/// `sync(2)` — flush all filesystems.
pub fn sync_all() {
    unsafe { sync() }
}

/// `syncfs(2)` on an open fd; returns the raw libc result.
pub fn syncfs_fd(fd: c_int) -> c_int {
    unsafe { syncfs(fd) }
}

/// `ttyname(3)` for an fd (copied out of glibc's static buffer).
pub fn tty_name(fd: c_int) -> Option<String> {
    let p = unsafe { ttyname(fd) };
    if p.is_null() {
        return None;
    }
    let s = unsafe { std::ffi::CStr::from_ptr(p) };
    Some(s.to_string_lossy().into_owned())
}

/// `isatty(3)`.
pub fn is_tty(fd: c_int) -> bool {
    unsafe { isatty(fd) == 1 }
}

/// `mktime(3)` on a broken-down time in local time. `tm` is
/// normalised in place; returns -1 on failure. Set `tm_isdst = -1`
/// before calling so glibc decides DST.
pub fn mktime_local(tm: &mut Tm) -> i64 {
    unsafe { mktime(tm as *mut Tm) }
}

/// `timegm(3)` — like `mktime` but in UTC.
pub fn mktime_utc(tm: &mut Tm) -> i64 {
    unsafe { timegm(tm as *mut Tm) }
}

/// `clock_settime(CLOCK_REALTIME, …)`; raw libc result.
pub fn set_realtime(ts: &Timespec) -> c_int {
    unsafe { clock_settime(CLOCK_REALTIME, ts as *const Timespec) }
}

/// Read the current umask without changing it (set + restore).
pub fn current_umask() -> u32 {
    let old = unsafe { umask(0) };
    unsafe { umask(old) };
    old
}

/// Point the process at UTC (`TZ=UTC0`) for `localtime_r`/`strftime`
/// (used by `date -u`, so `%Z` prints `UTC` like GNU/busybox).
pub fn set_utc_tz() {
    let name = std::ffi::CString::new("TZ").unwrap_or_default();
    let value = std::ffi::CString::new("UTC0").unwrap_or_default();
    unsafe {
        setenv(name.as_ptr(), value.as_ptr(), 1);
        tzset();
    }
}

/// Null pointer helper for FFI signatures that take `void *`.
#[allow(dead_code)]
pub fn null_mut() -> *mut c_void {
    std::ptr::null_mut()
}
