//! Live dracdev tests — ignored by default: they `mknod` real device
//! nodes, so they need `CAP_MKNOD` (run under `sudo` on the VPS).
//!
//!   sudo -n env HOME=/home/ubuntu CARGO_HOME=/home/ubuntu/.cargo \
//!     CARGO_TARGET_DIR=/tmp/dracdev-target \
//!     /home/ubuntu/.cargo/bin/cargo test -p dracdev --test live \
//!     -- --ignored --test-threads=1
//!
//! The uevent-listener test injects a synthetic uevent by sending a
//! netlink datagram to dracdev's own pid: dracdev binds its uevent socket
//! with `nl_pid = 0`, so the kernel assigns its process pid, and netlink
//! unicast delivers a userspace datagram to that pid.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> String {
    env!("CARGO_BIN_EXE_dracdev").to_string()
}

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("dracdev-live-{name}"));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

/// One fake sysfs device: `<sys>/dev/<char|block>/MAJOR:MINOR/uevent`.
fn fake_device(sys: &Path, kind: &str, major: u32, minor: u32, devname: &str) {
    let dir = sys.join("dev").join(kind).join(format!("{major}:{minor}"));
    fs::create_dir_all(&dir).unwrap();
    let mut f = fs::File::create(dir.join("uevent")).unwrap();
    writeln!(f, "DEVNAME={devname}").unwrap();
    writeln!(f, "MAJOR={major}").unwrap();
    writeln!(f, "MINOR={minor}").unwrap();
}

fn rdev_of(path: &Path) -> (u32, u32) {
    let md = fs::symlink_metadata(path).unwrap();
    let dev = md.rdev();
    // Inverse of glibc makedev (same formula as dracdev::split_dev).
    let major = (((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0xfff)) as u32;
    let minor = (((dev >> 12) & 0xffff_ff00) | (dev & 0xff)) as u32;
    (major, minor)
}

#[test]
#[ignore]
fn coldplug_creates_real_nodes() {
    let base = tmp("coldplug");
    let sys = base.join("sys");
    let dev = base.join("dev");
    fs::create_dir_all(sys.join("dev/char")).unwrap();
    fs::create_dir_all(sys.join("dev/block")).unwrap();
    fs::create_dir_all(&dev).unwrap();
    fake_device(&sys, "char", 1, 3, "null");
    fake_device(&sys, "char", 1, 5, "zero");
    fake_device(&sys, "char", 4, 64, "ttyS0");
    fake_device(&sys, "char", 116, 33, "snd/controlC0");
    fake_device(&sys, "block", 8, 0, "sda");
    fake_device(&sys, "block", 254, 0, "vda");

    let log = base.join("dracdev.log");
    let out = Command::new(bin())
        .args([
            "--sys-root",
            sys.to_str().unwrap(),
            "--dev-root",
            dev.to_str().unwrap(),
            "--log-path",
            log.to_str().unwrap(),
            "--coldplug-only",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "dracdev coldplug failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Char nodes with the right dev_t.
    for (name, major, minor) in [
        ("null", 1, 3),
        ("zero", 1, 5),
        ("ttyS0", 4, 64),
        ("snd/controlC0", 116, 33),
    ] {
        let p = dev.join(name);
        assert!(
            fs::symlink_metadata(&p)
                .unwrap()
                .file_type()
                .is_char_device(),
            "/dev/{name} is not a char device"
        );
        assert_eq!(rdev_of(&p), (major, minor), "/dev/{name} wrong dev_t");
    }
    // Block nodes with the right dev_t.
    for (name, major, minor) in [("sda", 8, 0), ("vda", 254, 0)] {
        let p = dev.join(name);
        assert!(
            fs::symlink_metadata(&p)
                .unwrap()
                .file_type()
                .is_block_device(),
            "/dev/{name} is not a block device"
        );
        assert_eq!(rdev_of(&p), (major, minor), "/dev/{name} wrong dev_t");
    }
    // Nested parent directory was created for snd/controlC0.
    assert!(dev.join("snd").is_dir());

    // Standard /dev symlinks are created by coldplug too (M4c: bash
    // process substitution needs /dev/fd).
    for (name, target) in [
        ("fd", "/proc/self/fd"),
        ("stdin", "/proc/self/fd/0"),
        ("stdout", "/proc/self/fd/1"),
        ("stderr", "/proc/self/fd/2"),
    ] {
        let p = dev.join(name);
        assert!(
            fs::symlink_metadata(&p).unwrap().file_type().is_symlink(),
            "/dev/{name} is not a symlink"
        );
        assert_eq!(
            fs::read_link(&p).unwrap().to_str().unwrap(),
            target,
            "/dev/{name} wrong target"
        );
    }

    // Second run is idempotent: nodes already present, exit 0.
    let out2 = Command::new(bin())
        .args([
            "--sys-root",
            sys.to_str().unwrap(),
            "--dev-root",
            dev.to_str().unwrap(),
            "--log-path",
            log.to_str().unwrap(),
            "--coldplug-only",
        ])
        .output()
        .unwrap();
    assert!(out2.status.success());
    assert_eq!(rdev_of(&dev.join("null")), (1, 3));

    // A stale node (wrong dev_t) is replaced by coldplug.
    fs::remove_file(dev.join("zero")).unwrap();
    let path = std::ffi::CString::new(dev.join("zero").to_str().unwrap()).unwrap();
    // mknod char 1:9 (wrong: zero is 1:5).
    assert_eq!(libc_mknod(path.as_ptr(), 0o020660, 0x109), 0);
    assert_eq!(rdev_of(&dev.join("zero")), (1, 9));
    let out3 = Command::new(bin())
        .args([
            "--sys-root",
            sys.to_str().unwrap(),
            "--dev-root",
            dev.to_str().unwrap(),
            "--log-path",
            log.to_str().unwrap(),
            "--coldplug-only",
        ])
        .output()
        .unwrap();
    assert!(out3.status.success());
    assert_eq!(
        rdev_of(&dev.join("zero")),
        (1, 5),
        "stale node not replaced"
    );

    let log_text = fs::read_to_string(&log).unwrap();
    assert!(log_text.contains("coldplug done"));
    let _ = fs::remove_dir_all(&base);
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn run_coldplug(sys: &Path, dev: &Path, log: &Path) {
    let out = Command::new(bin())
        .args([
            "--sys-root",
            sys.to_str().unwrap(),
            "--dev-root",
            dev.to_str().unwrap(),
            "--log-path",
            log.to_str().unwrap(),
            "--coldplug-only",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "dracdev coldplug failed");
}

/// World-accessible devices get 0666, everything else 0660, and a
/// node whose mode was changed out from under dracdev is re-chmodded
/// on the next coldplug (ModeFixed). Regression: the M4b parity run
/// found /dev/null 0660 root-only, so a non-root login shell could not
/// use `>/dev/null` or open /dev/urandom at all.
#[test]
#[ignore]
fn coldplug_node_modes() {
    let base = tmp("modes");
    let sys = base.join("sys");
    let dev = base.join("dev");
    fs::create_dir_all(sys.join("dev/char")).unwrap();
    fs::create_dir_all(sys.join("dev/block")).unwrap();
    fs::create_dir_all(&dev).unwrap();
    fake_device(&sys, "char", 1, 3, "null");
    fake_device(&sys, "char", 1, 9, "urandom");
    fake_device(&sys, "char", 4, 64, "ttyS0");
    fake_device(&sys, "block", 8, 0, "sda");
    let log = base.join("dracdev.log");

    run_coldplug(&sys, &dev, &log);
    assert_eq!(mode_of(&dev.join("null")), 0o666, "/dev/null mode");
    assert_eq!(mode_of(&dev.join("urandom")), 0o666, "/dev/urandom mode");
    assert_eq!(mode_of(&dev.join("ttyS0")), 0o660, "/dev/ttyS0 mode");
    assert_eq!(mode_of(&dev.join("sda")), 0o660, "/dev/sda mode");

    // Break the mode of a world-accessible node; the next coldplug
    // fixes it in place without recreating the node.
    fs::set_permissions(dev.join("null"), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(mode_of(&dev.join("null")), 0o600);
    run_coldplug(&sys, &dev, &log);
    assert_eq!(rdev_of(&dev.join("null")), (1, 3), "node recreated?!");
    assert_eq!(mode_of(&dev.join("null")), 0o666, "mode not fixed");
    assert!(
        fs::read_to_string(&log).unwrap().contains("modes fixed"),
        "coldplug summary should count the mode fix"
    );
    let _ = fs::remove_dir_all(&base);
}

extern "C" {
    fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
    fn sendto(
        sockfd: c_int,
        buf: *const c_void,
        len: usize,
        flags: c_int,
        dest_addr: *const SockAddrNl,
        addrlen: c_uint,
    ) -> isize;
    fn close(fd: c_int) -> c_int;
    fn mknod(path: *const c_char, mode: c_uint, dev: u64) -> c_int;
}

#[repr(C)]
struct SockAddrNl {
    nl_family: u16,
    nl_pad: u16,
    nl_pid: u32,
    nl_groups: u32,
}

fn libc_mknod(path: *const c_char, mode: c_uint, dev: u64) -> c_int {
    unsafe { mknod(path, mode, dev) }
}

/// Send one synthetic uevent datagram to the netlink socket bound to
/// `dest_pid`.
fn send_uevent(dest_pid: u32, fields: &[&str]) -> isize {
    let mut data = Vec::new();
    for f in fields {
        data.extend_from_slice(f.as_bytes());
        data.push(0);
    }
    unsafe {
        let fd = socket(16, 2, 15); // AF_NETLINK, SOCK_DGRAM, KOBJECT_UEVENT
        assert!(fd >= 0, "test sender socket failed");
        let addr = SockAddrNl {
            nl_family: 16,
            nl_pad: 0,
            nl_pid: dest_pid,
            nl_groups: 0,
        };
        let r = sendto(
            fd,
            data.as_ptr() as *const c_void,
            data.len(),
            0,
            &addr,
            std::mem::size_of::<SockAddrNl>() as c_uint,
        );
        close(fd);
        r
    }
}

fn wait_for<F: Fn() -> bool>(desc: &str, timeout: Duration, f: F) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {desc}");
}

fn spawn_daemon(base: &Path) -> (Child, PathBuf, PathBuf) {
    let sys = base.join("sys");
    let dev = base.join("dev");
    fs::create_dir_all(sys.join("dev/char")).unwrap();
    fs::create_dir_all(sys.join("dev/block")).unwrap();
    fs::create_dir_all(&dev).unwrap();
    fake_device(&sys, "char", 1, 3, "null");
    let log = base.join("dracdev.log");
    let child = Command::new(bin())
        .args([
            "--sys-root",
            sys.to_str().unwrap(),
            "--dev-root",
            dev.to_str().unwrap(),
            "--log-path",
            log.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    (child, sys, dev)
}

#[test]
#[ignore]
fn uevent_listener_add_remove() {
    let base = tmp("uevent");
    let (mut child, _sys, dev) = spawn_daemon(&base);
    let pid = child.id();
    // Coldplug must have run first: /dev/null exists.
    wait_for("/dev/null from coldplug", Duration::from_secs(5), || {
        dev.join("null").exists()
    });

    // Inject an add event for a new tty.
    let sent = send_uevent(
        pid,
        &[
            "add@/devices/virtual/tty/ttyTEST9",
            "ACTION=add",
            "DEVPATH=/devices/virtual/tty/ttyTEST9",
            "SUBSYSTEM=tty",
            "DEVNAME=ttyTEST9",
            "MAJOR=4",
            "MINOR=99",
        ],
    );
    assert!(sent > 0, "failed to send synthetic add uevent");
    wait_for("/dev/ttyTEST9 from uevent", Duration::from_secs(5), || {
        dev.join("ttyTEST9").exists()
    });
    assert!(fs::symlink_metadata(dev.join("ttyTEST9"))
        .unwrap()
        .file_type()
        .is_char_device());
    assert_eq!(rdev_of(&dev.join("ttyTEST9")), (4, 99));

    // Inject a change event: logged only, node untouched.
    let sent = send_uevent(
        pid,
        &[
            "change@/devices/virtual/tty/ttyTEST9",
            "ACTION=change",
            "DEVPATH=/devices/virtual/tty/ttyTEST9",
            "SUBSYSTEM=tty",
            "DEVNAME=ttyTEST9",
            "MAJOR=4",
            "MINOR=99",
        ],
    );
    assert!(sent > 0);
    std::thread::sleep(Duration::from_millis(300));
    assert!(dev.join("ttyTEST9").exists(), "change removed the node?!");

    // Inject a remove event: node goes away.
    let sent = send_uevent(
        pid,
        &[
            "remove@/devices/virtual/tty/ttyTEST9",
            "ACTION=remove",
            "DEVPATH=/devices/virtual/tty/ttyTEST9",
            "SUBSYSTEM=tty",
            "DEVNAME=ttyTEST9",
            "MAJOR=4",
            "MINOR=99",
        ],
    );
    assert!(sent > 0);
    wait_for("/dev/ttyTEST9 removal", Duration::from_secs(5), || {
        !dev.join("ttyTEST9").exists()
    });

    // SIGTERM: clean exit 0.
    assert_eq!(libc::kill_process(pid as i32, 15), 0);
    let status = child.wait().unwrap();
    assert!(status.success(), "dracdev did not exit cleanly on SIGTERM");
    let log_text = fs::read_to_string(base.join("dracdev.log")).unwrap();
    assert!(log_text.contains("listening for kernel uevents"));
    assert!(log_text.contains("uevent add: created /dev/ttyTEST9"));
    assert!(log_text.contains("uevent remove: removed /dev/ttyTEST9"));
    let _ = fs::remove_dir_all(&base);
}

// Minimal `kill` binding for the SIGTERM check (no libc crate allowed).
mod libc {
    use std::ffi::c_int;
    extern "C" {
        fn kill(pid: c_int, sig: c_int) -> c_int;
    }
    pub fn kill_process(pid: c_int, sig: c_int) -> c_int {
        unsafe { kill(pid, sig) }
    }
}
