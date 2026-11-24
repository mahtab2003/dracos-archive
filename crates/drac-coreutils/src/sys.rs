//! Raw libc FFI for the entry points drac-coreutils needs.
//!
//! Same rule as dracinit/dracsh: no external crates, glibc wrapper
//! signatures (not raw syscall numbers). Signatures are the x86_64
//! Linux / glibc ones; other arches are wired in Phase 10.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_long, c_void};

pub const AT_FDCWD: c_int = -100;
pub const AT_SYMLINK_NOFOLLOW: c_int = 0x100;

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
    fn strftime(s: *mut c_char, max: usize, format: *const c_char, tm: *const Tm) -> usize;
    fn signal(signum: c_int, handler: usize) -> usize;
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

/// Null pointer helper for FFI signatures that take `void *`.
#[allow(dead_code)]
pub fn null_mut() -> *mut c_void {
    std::ptr::null_mut()
}
