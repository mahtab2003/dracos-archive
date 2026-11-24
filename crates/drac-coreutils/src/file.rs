//! File applets: cat, cp, mv, rm, mkdir, rmdir, touch, ln.
//!
//! Parity target: busybox 1.36.1 applets (+ GNU where they differ).
//! Covered options are listed in `docs/PHASE3-DESIGN.md` (M3a).

use crate::sys::{self, Timespec};
use crate::{err, io_err, parse_args, read_file, read_stdin, EXIT_USAGE};
use std::fs;
use std::io::{self, BufRead, BufWriter, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- cat ---

fn cat_show_nonprinting(out: &mut impl Write, data: &[u8], show_tabs: bool) -> io::Result<()> {
    for &b in data {
        match b {
            b'\t' if show_tabs => out.write_all(b"^I")?,
            b'\t' => out.write_all(b"\t")?,
            0x20..=0x7e => out.write_all(&[b])?,
            b'\n' => out.write_all(b"\n")?,
            0x80..=0xff => {
                // M- notation, as GNU cat -v.
                let _ = out.write_all(b"M-");
                let c = b & 0x7f;
                if (0x20..=0x7e).contains(&c) {
                    out.write_all(&[c])?;
                } else if c == b'\n' {
                    out.write_all(b"\n")?;
                } else {
                    out.write_all(&[b'^', c ^ 0x40])?;
                }
            }
            _ => out.write_all(&[b'^', b ^ 0x40])?,
        }
    }
    Ok(())
}

pub fn cat(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("number", 'n'),
            ("number-nonblank", 'b'),
            ("show-ends", 'E'),
            ("show-tabs", 'T'),
            ("squeeze-blank", 's'),
            ("show-nonprinting", 'v'),
            ("show-all", 'A'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("cat", &e);
            return EXIT_USAGE;
        }
    };
    let number_all = args.has('n');
    let number_nonblank = args.has('b');
    let show_ends = args.has('E') || args.has('A');
    let show_tabs = args.has('T') || args.has('A');
    let show_nonprinting = args.has('v') || args.has('A');
    let squeeze = args.has('s');

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut lineno: u64 = 0;
    let mut rc = 0;
    let mut prev_blank = false;

    let files: Vec<String> = if args.args.is_empty() {
        vec!["-".to_string()]
    } else {
        args.args.clone()
    };
    for name in &files {
        let data: Vec<u8> = if name == "-" {
            match read_stdin() {
                Ok(d) => d,
                Err(e) => return io_err("cat", "standard input", &e),
            }
        } else {
            match read_file(name) {
                Ok(d) => d,
                Err(e) => {
                    rc = io_err("cat", name, &e);
                    continue;
                }
            }
        };
        // Split into lines, keeping the trailing newline.
        let mut pos = 0;
        while pos < data.len() {
            let end = match data[pos..].iter().position(|&b| b == b'\n') {
                Some(off) => pos + off + 1,
                None => data.len(),
            };
            let line = &data[pos..end];
            pos = end;
            let is_blank = line == b"\n";
            if squeeze && is_blank && prev_blank {
                continue;
            }
            prev_blank = is_blank;
            let numbered = number_all || (number_nonblank && !is_blank);
            if numbered {
                lineno += 1;
                if write!(out, "{lineno:>6}\t").is_err() {
                    return 1;
                }
            }
            let body: &[u8] = if line.ends_with(b"\n") {
                &line[..line.len() - 1]
            } else {
                line
            };
            let r = if show_nonprinting {
                cat_show_nonprinting(&mut out, body, show_tabs)
            } else if show_tabs {
                // Tabs only: expand ^I without touching other bytes.
                let mut res = Ok(());
                for &b in body {
                    if b == b'\t' {
                        res = out.write_all(b"^I");
                    } else {
                        res = out.write_all(&[b]);
                    }
                    if res.is_err() {
                        break;
                    }
                }
                res
            } else {
                out.write_all(body)
            };
            if r.is_err() {
                return 1;
            }
            if show_ends && line.ends_with(b"\n") {
                if out.write_all(b"$\n").is_err() {
                    return 1;
                }
            } else if line.ends_with(b"\n") {
                if out.write_all(b"\n").is_err() {
                    return 1;
                }
            }
        }
    }
    match out.flush() {
        Ok(()) => rc,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(e) => io_err("cat", "standard output", &e),
    }
}

// ------------------------------------------------------- copy helpers ---

/// Copy one regular file, preserving mode when `preserve` is set.
fn copy_file(src: &Path, dst: &Path, preserve: bool) -> io::Result<()> {
    let mut in_f = fs::File::open(src)?;
    let src_meta = in_f.metadata()?;
    let mut out_f = fs::File::create(dst)?;
    io::copy(&mut in_f, &mut out_f)?;
    if preserve {
        fs::set_permissions(dst, src_meta.permissions())?;
        let times = [
            Timespec {
                tv_sec: src_meta.atime(),
                tv_nsec: src_meta.atime_nsec(),
            },
            Timespec {
                tv_sec: src_meta.mtime(),
                tv_nsec: src_meta.mtime_nsec(),
            },
        ];
        sys::utimens(dst.to_string_lossy().as_ref(), &times, false);
    }
    Ok(())
}

/// Recursively copy `src` to `dst`. With `preserve_links`, symlinks are
/// recreated as symlinks; otherwise they are followed.
fn copy_recursive(src: &Path, dst: &Path, preserve: bool, preserve_links: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    let ft = meta.file_type();
    if ft.is_symlink() && preserve_links {
        if fs::symlink_metadata(dst).is_ok() {
            fs::remove_file(dst)?;
        }
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)?;
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        if preserve {
            fs::set_permissions(dst, meta.permissions())?;
        }
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let name = entry.file_name();
            copy_recursive(&entry.path(), &dst.join(name), preserve, preserve_links)?;
        }
        if preserve {
            let times = [
                Timespec {
                    tv_sec: meta.atime(),
                    tv_nsec: meta.atime_nsec(),
                },
                Timespec {
                    tv_sec: meta.mtime(),
                    tv_nsec: meta.mtime_nsec(),
                },
            ];
            sys::utimens(dst.to_string_lossy().as_ref(), &times, false);
        }
        return Ok(());
    }
    // Regular file (or a symlink followed to its target).
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    copy_file(src, dst, preserve)
}

fn confirm(prompt: &str) -> bool {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let mut line = String::new();
    match io::stdin().lock().read_line(&mut line) {
        Ok(_) => matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
        Err(_) => false,
    }
}

// ----------------------------------------------------------------- cp ---

pub fn cp(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("recursive", 'r'),
            ("recursive", 'R'),
            ("archive", 'a'),
            ("force", 'f'),
            ("interactive", 'i'),
            ("no-clobber", 'n'),
            ("preserve", 'p'),
            ("verbose", 'v'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("cp", &e);
            return EXIT_USAGE;
        }
    };
    let recursive = args.has('r') || args.has('R') || args.has('a');
    let archive = args.has('a');
    let preserve = args.has('p') || archive;
    let force = args.has('f');
    let interactive = args.has('i');
    let no_clobber = args.has('n');
    let verbose = args.has('v');

    if args.args.len() < 2 {
        err("cp", "missing file operand");
        return EXIT_USAGE;
    }
    let (srcs, dst) = args.args.split_at(args.args.len() - 1);
    let dst = &dst[0];
    let dst_path = Path::new(dst);
    let dst_is_dir = dst_path.is_dir();
    if srcs.len() > 1 && !dst_is_dir {
        err("cp", &format!("target '{dst}' is not a directory"));
        return EXIT_USAGE;
    }
    let mut rc = 0;
    for src in srcs {
        let src_path = Path::new(src);
        let meta = match fs::symlink_metadata(src_path) {
            Ok(m) => m,
            Err(e) => {
                rc = io_err("cp", src, &e);
                continue;
            }
        };
        if meta.is_dir() && !recursive {
            err(
                "cp",
                &format!("-r not specified; omitting directory '{src}'"),
            );
            rc = 1;
            continue;
        }
        let target: PathBuf = if dst_is_dir {
            let name = src_path
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_default();
            dst_path.join(name)
        } else {
            dst_path.to_path_buf()
        };
        if target.exists() || fs::symlink_metadata(&target).is_ok() {
            if no_clobber {
                continue;
            }
            if interactive && !confirm(&format!("cp: overwrite '{}'? ", target.display())) {
                continue;
            }
            if force && target.is_dir() && !meta.is_dir() {
                // GNU cp -f: remove a blocking directory is an error;
                // removing a non-dir dest is handled by copy_file's create.
            }
        }
        let res = if meta.is_dir() {
            copy_recursive(src_path, &target, preserve, archive)
        } else if meta.file_type().is_symlink() && archive {
            copy_recursive(src_path, &target, preserve, true)
        } else {
            copy_file(src_path, &target, preserve)
        };
        match res {
            Ok(()) => {
                if verbose {
                    println!("'{}' -> '{}'", src, target.display());
                }
            }
            Err(e) => rc = io_err("cp", src, &e),
        }
    }
    rc
}

// ----------------------------------------------------------------- mv ---

fn move_one(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc_exdev()) => {
            // Cross-device: copy then remove.
            let meta = fs::symlink_metadata(src)?;
            if meta.is_dir() {
                copy_recursive(src, dst, false, true)?;
                fs::remove_dir_all(src)?;
            } else if meta.file_type().is_symlink() {
                let target = fs::read_link(src)?;
                std::os::unix::fs::symlink(target, dst)?;
                fs::remove_file(src)?;
            } else {
                copy_file(src, dst, false)?;
                fs::remove_file(src)?;
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// `EXDEV` (18) without pulling in libc: rename(2) reports it.
fn libc_exdev() -> i32 {
    18
}

pub fn mv(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("force", 'f'),
            ("interactive", 'i'),
            ("no-clobber", 'n'),
            ("verbose", 'v'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("mv", &e);
            return EXIT_USAGE;
        }
    };
    let interactive = args.has('i');
    let no_clobber = args.has('n');
    let verbose = args.has('v');
    if args.args.len() < 2 {
        err("mv", "missing file operand");
        return EXIT_USAGE;
    }
    let (srcs, dst) = args.args.split_at(args.args.len() - 1);
    let dst = &dst[0];
    let dst_path = Path::new(dst);
    let dst_is_dir = dst_path.is_dir();
    if srcs.len() > 1 && !dst_is_dir {
        err("mv", &format!("target '{dst}' is not a directory"));
        return EXIT_USAGE;
    }
    let mut rc = 0;
    for src in srcs {
        let src_path = Path::new(src);
        if fs::symlink_metadata(src_path).is_err() {
            rc = io_err("mv", src, &io::Error::from_raw_os_error(libc_enoent()));
            continue;
        }
        let target: PathBuf = if dst_is_dir {
            let name = src_path
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_default();
            dst_path.join(name)
        } else {
            dst_path.to_path_buf()
        };
        if src_path == target {
            continue;
        }
        if target.exists() || fs::symlink_metadata(&target).is_ok() {
            if no_clobber {
                continue;
            }
            if interactive && !confirm(&format!("mv: overwrite '{}'? ", target.display())) {
                continue;
            }
        }
        match move_one(src_path, &target) {
            Ok(()) => {
                if verbose {
                    println!("renamed '{}' -> '{}'", src, target.display());
                }
            }
            Err(e) => rc = io_err("mv", src, &e),
        }
    }
    rc
}

fn libc_enoent() -> i32 {
    2
}

// ----------------------------------------------------------------- rm ---

fn remove_one(path: &Path, recursive: bool, force: bool, verbose: bool, prog: &str) -> i32 {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            if force && e.kind() == io::ErrorKind::NotFound {
                return 0;
            }
            return io_err(prog, &path.to_string_lossy(), &e);
        }
    };
    let disp = path.to_string_lossy().into_owned();
    if disp == "/" {
        err(prog, "it is dangerous to operate recursively on '/'");
        return 1;
    }
    if meta.is_dir() && !meta.file_type().is_symlink() {
        if !recursive {
            err(prog, &format!("cannot remove '{disp}': Is a directory"));
            return 1;
        }
        match fs::remove_dir_all(path) {
            Ok(()) => {
                if verbose {
                    println!("removed directory '{disp}'");
                }
                0
            }
            Err(e) => io_err(prog, &disp, &e),
        }
    } else {
        match fs::remove_file(path) {
            Ok(()) => {
                if verbose {
                    println!("removed '{disp}'");
                }
                0
            }
            Err(e) => io_err(prog, &disp, &e),
        }
    }
}

pub fn rm(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("recursive", 'r'),
            ("recursive", 'R'),
            ("force", 'f'),
            ("interactive", 'i'),
            ("verbose", 'v'),
            ("dir", 'd'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("rm", &e);
            return EXIT_USAGE;
        }
    };
    let recursive = args.has('r') || args.has('R');
    let force = args.has('f');
    let interactive = args.has('i');
    let verbose = args.has('v');
    let dir_only = args.has('d');
    if args.args.is_empty() {
        err("rm", "missing operand");
        return EXIT_USAGE;
    }
    let mut rc = 0;
    for name in &args.args {
        if name == "." || name == ".." {
            err(
                "rm",
                &format!("refusing to remove '.' or '..' directory: skipping '{name}'"),
            );
            rc = 1;
            continue;
        }
        if interactive && !confirm(&format!("rm: remove '{name}'? ")) {
            continue;
        }
        if dir_only {
            match fs::remove_dir(name) {
                Ok(()) => {
                    if verbose {
                        println!("removed directory '{name}'");
                    }
                }
                Err(e) => rc = io_err("rm", name, &e),
            }
            continue;
        }
        let r = remove_one(Path::new(name), recursive, force, verbose, "rm");
        if r != 0 {
            rc = r;
        }
    }
    rc
}

// -------------------------------------------------------------- mkdir ---

pub fn mkdir(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "m",
        &[("parents", 'p'), ("verbose", 'v'), ("mode", 'm')],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("mkdir", &e);
            return EXIT_USAGE;
        }
    };
    let parents = args.has('p');
    let verbose = args.has('v');
    let mode: u32 = match args.val('m') {
        Some(s) => match u32::from_str_radix(s, 8) {
            Ok(m) => m,
            Err(_) => {
                err("mkdir", &format!("invalid mode '{s}'"));
                return EXIT_USAGE;
            }
        },
        None => 0o777,
    };
    if args.args.is_empty() {
        err("mkdir", "missing operand");
        return EXIT_USAGE;
    }
    let mut rc = 0;
    for name in &args.args {
        let path = Path::new(name);
        let res = if parents {
            fs::create_dir_all(path)
        } else {
            fs::create_dir(path)
        };
        match res {
            Ok(()) => {
                if !parents || !path.exists() {
                    // create_dir_all succeeds on existing dirs; only
                    // report when we actually created something.
                }
                if verbose {
                    println!("mkdir: created directory '{name}'");
                }
                if args.val('m').is_some() {
                    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
                }
            }
            Err(e) => rc = io_err("mkdir", name, &e),
        }
    }
    rc
}

// -------------------------------------------------------------- rmdir ---

pub fn rmdir(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("parents", 'p'),
            ("verbose", 'v'),
            ("ignore-fail-on-non-empty", 'i'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("rmdir", &e);
            return EXIT_USAGE;
        }
    };
    let parents = args.has('p');
    let verbose = args.has('v');
    let ignore_nonempty = args.has('i');
    if args.args.is_empty() {
        err("rmdir", "missing operand");
        return EXIT_USAGE;
    }
    let mut rc = 0;
    for name in &args.args {
        let mut path = PathBuf::from(name);
        loop {
            match fs::remove_dir(&path) {
                Ok(()) => {
                    if verbose {
                        println!("rmdir: removing directory, '{}'", path.display());
                    }
                }
                Err(e) => {
                    let nonempty = e.raw_os_error() == Some(39); // ENOTEMPTY
                    if ignore_nonempty && nonempty {
                        break;
                    }
                    rc = io_err("rmdir", &path.to_string_lossy(), &e);
                    break;
                }
            }
            if !parents {
                break;
            }
            match path.parent() {
                Some(p) if !p.as_os_str().is_empty() => path = p.to_path_buf(),
                _ => break,
            }
        }
    }
    rc
}

// -------------------------------------------------------------- touch ---

/// Days from civil (Howard Hinnant's algorithm) → days since 1970-01-01.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_date_to_epoch(s: &str) -> Option<i64> {
    if let Some(epoch) = s.strip_prefix('@') {
        return epoch.parse::<i64>().ok();
    }
    // "YYYY-MM-DD[ HH:MM[:SS]]" or "YYYY-MM-DDTHH:MM:SS".
    let (date, time) = match s.split_once([' ', 'T']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let dp: Vec<i64> = date
        .split('-')
        .map(|p| p.parse::<i64>().ok())
        .collect::<Option<_>>()?;
    if dp.len() != 3 {
        return None;
    }
    let (mut hh, mut mm, mut ss) = (0i64, 0i64, 0i64);
    if let Some(t) = time {
        let tp: Vec<i64> = t
            .split(':')
            .map(|p| p.parse::<i64>().ok())
            .collect::<Option<_>>()?;
        if tp.len() > 3 {
            return None;
        }
        hh = tp[0];
        if tp.len() > 1 {
            mm = tp[1];
        }
        if tp.len() > 2 {
            ss = tp[2];
        }
    }
    let days = days_from_civil(dp[0], dp[1], dp[2]);
    let utc = days * 86400 + hh * 3600 + mm * 60 + ss;
    // Interpret as local time: subtract the UTC offset at that moment
    // (two passes converge across a DST boundary).
    let off1 = sys::local_gmtoff(utc);
    let off2 = sys::local_gmtoff(utc - off1);
    Some(utc - off2)
}

/// Parse GNU `touch -t [[CC]YY]MMDDhhmm[.ss]`.
fn parse_touch_time(s: &str) -> Option<i64> {
    let (main, frac) = match s.split_once('.') {
        Some((m, f)) => (m, f.parse::<i64>().ok()?),
        None => (s, 0),
    };
    let digits: Vec<u8> = main.bytes().collect();
    if !digits.iter().all(|b| b.is_ascii_digit()) || !(8..=12).contains(&digits.len()) {
        return None;
    }
    let num = |a: usize, b: usize| -> Option<i64> {
        std::str::from_utf8(&digits[a..b]).ok()?.parse::<i64>().ok()
    };
    let (year, rest) = match digits.len() {
        12 => (num(0, 4)?, 4),
        10 => {
            let yy = num(0, 2)?;
            (if yy < 69 { 2000 + yy } else { 1900 + yy }, 2)
        }
        8 => (chrono_year_now(), 0),
        _ => return None,
    };
    let month = num(rest, rest + 2)?;
    let day = num(rest + 2, rest + 4)?;
    let hour = num(rest + 4, rest + 6)?;
    let min = num(rest + 6, rest + 8)?;
    let days = days_from_civil(year, month, day);
    let utc = days * 86400 + hour * 3600 + min * 60 + frac;
    let off1 = sys::local_gmtoff(utc);
    let off2 = sys::local_gmtoff(utc - off1);
    Some(utc - off2)
}

fn chrono_year_now() -> i64 {
    let now = sys::now_timespec().tv_sec;
    // Approximate current year from the epoch (UTC); good enough for
    // the 8-digit -t form, which defaults the year to "this year".
    let days = now.div_euclid(86400);
    // Inverse of days_from_civil for the year only.
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    era * 400 + yoe
}

pub fn touch(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "d:t:r:",
        &[
            ("no-create", 'c'),
            ("access", 'a'),
            ("modification", 'm'),
            ("date", 'd'),
            ("time", 't'),
            ("reference", 'r'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("touch", &e);
            return EXIT_USAGE;
        }
    };
    let no_create = args.has('c');
    let set_atime = args.has('a') || !args.has('m');
    let set_mtime = args.has('m') || !args.has('a');
    if args.args.is_empty() {
        err("touch", "missing file operand");
        return EXIT_USAGE;
    }
    // Resolve the target timestamp.
    let mut target: Option<(i64, i64)> = None; // (secs, nsecs)
    if let Some(d) = args.val('d') {
        match parse_date_to_epoch(d) {
            Some(e) => target = Some((e, 0)),
            None => {
                err("touch", &format!("invalid date format '{d}'"));
                return EXIT_USAGE;
            }
        }
    } else if let Some(t) = args.val('t') {
        match parse_touch_time(t) {
            Some(e) => target = Some((e, 0)),
            None => {
                err("touch", &format!("invalid date format '{t}'"));
                return EXIT_USAGE;
            }
        }
    } else if let Some(r) = args.val('r') {
        match fs::metadata(r) {
            Ok(m) => target = Some((m.mtime(), m.mtime_nsec())),
            Err(e) => return io_err("touch", r, &e),
        }
    }
    let now = sys::now_timespec();
    let mut rc = 0;
    for name in &args.args {
        let path = Path::new(name);
        let meta = fs::symlink_metadata(path);
        match meta {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if no_create {
                    continue;
                }
                match fs::File::create(path) {
                    Ok(_) => {}
                    Err(e) => {
                        rc = io_err("touch", name, &e);
                        continue;
                    }
                }
            }
            Err(e) => {
                rc = io_err("touch", name, &e);
                continue;
            }
            Ok(_) => {}
        }
        let (atime, mtime) = match target {
            Some((s, n)) => (
                Timespec {
                    tv_sec: s,
                    tv_nsec: n,
                },
                Timespec {
                    tv_sec: s,
                    tv_nsec: n,
                },
            ),
            None => (now, now),
        };
        let cur = fs::symlink_metadata(path).unwrap();
        let atime = if set_atime {
            atime
        } else {
            Timespec {
                tv_sec: cur.atime(),
                tv_nsec: cur.atime_nsec(),
            }
        };
        let mtime = if set_mtime {
            mtime
        } else {
            Timespec {
                tv_sec: cur.mtime(),
                tv_nsec: cur.mtime_nsec(),
            }
        };
        let r = sys::utimens(name, &[atime, mtime], false);
        if r != 0 {
            rc = io_err("touch", name, &io::Error::from_raw_os_error(-r));
        }
    }
    rc
}

// ------------------------------------------------------------------ ln ---

pub fn ln(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("symbolic", 's'),
            ("force", 'f'),
            ("no-dereference", 'n'),
            ("verbose", 'v'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("ln", &e);
            return EXIT_USAGE;
        }
    };
    let symbolic = args.has('s');
    let force = args.has('f');
    let no_deref = args.has('n');
    let verbose = args.has('v');
    if args.args.len() < 2 {
        err("ln", "missing file operand");
        return EXIT_USAGE;
    }
    let (targets, link) = args.args.split_at(args.args.len() - 1);
    let link = &link[0];
    let link_path = Path::new(link);
    let link_is_dir = link_path.is_dir();
    if targets.len() > 1 && !link_is_dir {
        err("ln", &format!("target '{link}' is not a directory"));
        return EXIT_USAGE;
    }
    let mut rc = 0;
    for target in targets {
        let dest: PathBuf = if link_is_dir {
            let name = Path::new(target)
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_default();
            link_path.join(name)
        } else {
            link_path.to_path_buf()
        };
        // Decide whether the destination already blocks us.
        let exists = if no_deref {
            fs::symlink_metadata(&dest).is_ok()
        } else {
            dest.exists() || fs::symlink_metadata(&dest).is_ok()
        };
        if exists {
            if force {
                let _ = if dest.is_dir() && !dest.is_symlink() {
                    fs::remove_dir(&dest)
                } else {
                    fs::remove_file(&dest)
                };
            } else {
                err(
                    "ln",
                    &format!(
                        "failed to create symbolic link '{}': File exists",
                        dest.display()
                    ),
                );
                rc = 1;
                continue;
            }
        }
        let res = if symbolic {
            std::os::unix::fs::symlink(target, &dest)
        } else {
            fs::hard_link(target, &dest)
        };
        match res {
            Ok(()) => {
                if verbose {
                    println!("'{}' -> '{}'", dest.display(), target);
                }
            }
            Err(e) => rc = io_err("ln", &dest.to_string_lossy(), &e),
        }
    }
    rc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_from_civil_matches_epoch() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1970, 1, 2), 1);
        assert_eq!(days_from_civil(2026, 11, 25), 20782);
    }

    #[test]
    fn parse_date_epoch_and_iso() {
        assert_eq!(parse_date_to_epoch("@0"), Some(0));
        assert_eq!(parse_date_to_epoch("1970-01-01"), Some(0));
        assert_eq!(parse_date_to_epoch("1970-01-02 00:00:00"), Some(86400));
    }

    #[test]
    fn parse_touch_time_forms() {
        // 8-digit form defaults the year; just check it parses.
        assert!(parse_touch_time("11251200").is_some());
        assert!(parse_touch_time("202611251200").is_some());
        assert!(parse_touch_time("2611251200.30").is_some());
        assert!(parse_touch_time("not-a-time").is_none());
    }
}
