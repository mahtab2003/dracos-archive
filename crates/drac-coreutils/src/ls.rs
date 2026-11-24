//! ls — list directory contents.
//!
//! Parity target: busybox 1.36.1 + GNU. Covered options: -a -A -l -1
//! -h -R -r -t -S -d -F -i -s. When stdout is a tty and neither -l nor -1
//! is given, entries are printed in columns (width from $COLUMNS,
//! default 80). Debt: -g/-o/-n, --color, --time-style.

use crate::sys;
use crate::{err, io_err, parse_args, EXIT_USAGE};
use std::collections::HashMap;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

struct Opts {
    all: bool,
    almost_all: bool,
    long: bool,
    one: bool,
    human: bool,
    recursive: bool,
    reverse: bool,
    by_time: bool,
    by_size: bool,
    dir_self: bool,
    classify: bool,
    inode: bool,
    /// `-s`: print each entry's allocated size in 1K blocks.
    blocks: bool,
}

struct Entry {
    path: PathBuf,
    name: String,
    meta: fs::Metadata,
}

fn perm_string(mode: u32, ft: fs::FileType) -> String {
    let type_c = if ft.is_dir() {
        'd'
    } else if ft.is_symlink() {
        'l'
    } else if ft.is_block_device() {
        'b'
    } else if ft.is_char_device() {
        'c'
    } else if ft.is_fifo() {
        'p'
    } else if ft.is_socket() {
        's'
    } else {
        '-'
    };
    let mut s = String::with_capacity(10);
    s.push(type_c);
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (i, (bit, ch)) in bits.iter().enumerate() {
        let mut c = if mode & bit != 0 { *ch } else { '-' };
        // setuid/setgid/sticky replace the x position.
        if i == 2 && mode & 0o4000 != 0 {
            c = if c == 'x' { 's' } else { 'S' };
        }
        if i == 5 && mode & 0o2000 != 0 {
            c = if c == 'x' { 's' } else { 'S' };
        }
        if i == 8 && mode & 0o1000 != 0 {
            c = if c == 'x' { 't' } else { 'T' };
        }
        s.push(c);
    }
    s
}

fn human_size(size: u64) -> String {
    let units = ["", "K", "M", "G", "T", "P"];
    let mut v = size as f64;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{size}")
    } else if v < 10.0 {
        format!("{v:.1}{}", units[u])
    } else {
        format!("{v:.0}{}", units[u])
    }
}

/// Allocated size in 1K blocks from `st_blocks` (512-byte units),
/// rounded up — what `ls -s` and `du` print.
pub fn blocks_1k(st_blocks: u64) -> u64 {
    st_blocks.div_ceil(2)
}

/// Owner/group name lookup from /etc/passwd and /etc/group (cached).
struct IdNames {
    users: HashMap<u32, String>,
    groups: HashMap<u32, String>,
}

impl IdNames {
    fn load() -> Self {
        let mut users = HashMap::new();
        if let Ok(passwd) = fs::read_to_string("/etc/passwd") {
            for line in passwd.lines() {
                let fields: Vec<&str> = line.split(':').collect();
                if fields.len() >= 3 {
                    if let Ok(uid) = fields[2].parse::<u32>() {
                        users.insert(uid, fields[0].to_string());
                    }
                }
            }
        }
        let mut groups = HashMap::new();
        if let Ok(group) = fs::read_to_string("/etc/group") {
            for line in group.lines() {
                let fields: Vec<&str> = line.split(':').collect();
                if fields.len() >= 3 {
                    if let Ok(gid) = fields[2].parse::<u32>() {
                        groups.insert(gid, fields[0].to_string());
                    }
                }
            }
        }
        IdNames { users, groups }
    }
    fn user(&self, uid: u32) -> String {
        self.users
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| uid.to_string())
    }
    fn group(&self, gid: u32) -> String {
        self.groups
            .get(&gid)
            .cloned()
            .unwrap_or_else(|| gid.to_string())
    }
}

/// GNU-style date: recent files show time, older than ~6 months (or in
/// the future) show the year.
fn date_string(mtime: SystemTime) -> String {
    let secs = mtime
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64;
    let six_months: i64 = 6 * 30 * 86400;
    if secs > now - six_months && secs <= now + 3600 {
        sys::format_time(secs, "%b %e %H:%M")
    } else {
        sys::format_time(secs, "%b %e  %Y")
    }
}

fn classify_suffix(e: &Entry) -> &'static str {
    let ft = e.meta.file_type();
    if ft.is_dir() {
        "/"
    } else if ft.is_symlink() {
        "@"
    } else if ft.is_fifo() {
        "|"
    } else if ft.is_socket() {
        "="
    } else if e.meta.mode() & 0o111 != 0 {
        "*"
    } else {
        ""
    }
}

fn display_name(e: &Entry, opts: &Opts) -> String {
    let mut name = e.name.clone();
    if opts.classify {
        name.push_str(classify_suffix(e));
    }
    if e.meta.file_type().is_symlink() && opts.long {
        // The ` -> target` suffix is long-format only (GNU/busybox);
        // plain `ls`/`ls -s` print just the name.
        if let Ok(target) = fs::read_link(&e.path) {
            name.push_str(&format!(" -> {}", target.display()));
        }
    }
    name
}

fn print_long(
    out: &mut impl Write,
    entries: &[Entry],
    opts: &Opts,
    ids: &IdNames,
    show_total: bool,
) -> io::Result<()> {
    // Column widths.
    let mut w_links = 1;
    let mut w_user = 1;
    let mut w_group = 1;
    let mut w_size = 1;
    let mut w_blocks = 1;
    for e in entries {
        w_links = w_links.max(e.meta.nlink().to_string().len());
        w_user = w_user.max(ids.user(e.meta.uid()).len());
        w_group = w_group.max(ids.group(e.meta.gid()).len());
        let size = if opts.human {
            human_size(e.meta.len())
        } else {
            e.meta.len().to_string()
        };
        w_size = w_size.max(size.len());
        w_blocks = w_blocks.max(blocks_1k(e.meta.blocks()).to_string().len());
    }
    let total_blocks: u64 = entries.iter().map(|e| e.meta.blocks()).sum();
    if show_total {
        // GNU/busybox print the total in 1K blocks; with -h it is
        // humanised ("12K").
        if opts.human {
            writeln!(out, "total {}", human_size(total_blocks * 512))?;
        } else {
            writeln!(out, "total {}", total_blocks / 2)?;
        }
    }
    for e in entries {
        let size = if opts.human {
            human_size(e.meta.len())
        } else {
            e.meta.len().to_string()
        };
        let mut line = String::new();
        if opts.inode {
            line.push_str(&format!("{:>7} ", e.meta.ino()));
        }
        if opts.blocks {
            line.push_str(&format!(
                "{:>w_blocks$} ",
                blocks_1k(e.meta.blocks()),
                w_blocks = w_blocks
            ));
        }
        let mtime_sys = if e.meta.mtime() >= 0 {
            SystemTime::UNIX_EPOCH + Duration::from_secs(e.meta.mtime() as u64)
        } else {
            SystemTime::UNIX_EPOCH
        };
        line.push_str(&format!(
            "{} {:>w_links$} {:<w_user$} {:<w_group$} {:>w_size$} {} {}",
            perm_string(e.meta.mode(), e.meta.file_type()),
            e.meta.nlink(),
            ids.user(e.meta.uid()),
            ids.group(e.meta.gid()),
            size,
            date_string(mtime_sys),
            display_name(e, opts),
            w_links = w_links,
            w_user = w_user,
            w_group = w_group,
            w_size = w_size,
        ));
        writeln!(out, "{line}")?;
    }
    Ok(())
}

fn print_names(
    out: &mut impl Write,
    entries: &[Entry],
    opts: &Opts,
    show_total: bool,
) -> io::Result<()> {
    if show_total && opts.blocks {
        let total_blocks: u64 = entries.iter().map(|e| e.meta.blocks()).sum();
        if opts.human {
            writeln!(out, "total {}", human_size(total_blocks * 512))?;
        } else {
            writeln!(out, "total {}", total_blocks / 2)?;
        }
    }
    let w_blocks = entries
        .iter()
        .map(|e| blocks_1k(e.meta.blocks()).to_string().len())
        .max()
        .unwrap_or(1);
    let names: Vec<String> = entries
        .iter()
        .map(|e| {
            let mut n = String::new();
            if opts.inode {
                n.push_str(&format!("{:>7} ", e.meta.ino()));
            }
            if opts.blocks {
                n.push_str(&format!(
                    "{:>w_blocks$} ",
                    blocks_1k(e.meta.blocks()),
                    w_blocks = w_blocks
                ));
            }
            n.push_str(&display_name(e, opts));
            n
        })
        .collect();
    let stdout_tty = io::stdout().is_terminal();
    if !opts.one && stdout_tty {
        let width: usize = std::env::var("COLUMNS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(80);
        let max_len = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
        let col_w = max_len + 2;
        let cols = if col_w > 0 { (width / col_w).max(1) } else { 1 };
        for chunk in names.chunks(cols) {
            let mut line = String::new();
            for (i, n) in chunk.iter().enumerate() {
                if i + 1 == chunk.len() {
                    line.push_str(n);
                } else {
                    line.push_str(&format!("{n:<col_w$}", col_w = col_w));
                }
            }
            writeln!(out, "{line}")?;
        }
        return Ok(());
    }
    for n in &names {
        writeln!(out, "{n}")?;
    }
    Ok(())
}

fn sort_entries(entries: &mut [Entry], opts: &Opts) {
    entries.sort_by(|a, b| {
        let ord = if opts.by_time {
            b.meta
                .mtime()
                .cmp(&a.meta.mtime())
                .then_with(|| a.name.cmp(&b.name))
        } else if opts.by_size {
            b.meta
                .len()
                .cmp(&a.meta.len())
                .then_with(|| a.name.cmp(&b.name))
        } else {
            a.name.cmp(&b.name)
        };
        if opts.reverse {
            ord.reverse()
        } else {
            ord
        }
    });
}

fn read_entries(dir: &Path, opts: &Opts) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let rd = fs::read_dir(dir)?;
    for e in rd {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && !opts.all && !opts.almost_all {
            continue;
        }
        if opts.almost_all && (name == "." || name == "..") {
            continue;
        }
        let meta = fs::symlink_metadata(e.path())?;
        entries.push(Entry {
            path: e.path(),
            name,
            meta,
        });
    }
    if opts.all {
        for dot in [".", ".."] {
            if let Ok(meta) = fs::symlink_metadata(dir.join(dot)) {
                entries.push(Entry {
                    path: dir.join(dot),
                    name: dot.to_string(),
                    meta,
                });
            }
        }
    }
    Ok(entries)
}

pub fn ls(argv: &[String]) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("all", 'a'),
            ("almost-all", 'A'),
            ("long", 'l'),
            ("human-readable", 'h'),
            ("recursive", 'R'),
            ("reverse", 'r'),
            ("sort=time", 't'),
            ("sort=size", 'S'),
            ("directory", 'd'),
            ("classify", 'F'),
            ("inode", 'i'),
            ("size", 's'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("ls", &e);
            return EXIT_USAGE;
        }
    };
    let opts = Opts {
        all: args.has('a'),
        almost_all: args.has('A'),
        long: args.has('l'),
        one: args.has('1'),
        human: args.has('h'),
        recursive: args.has('R'),
        reverse: args.has('r'),
        by_time: args.has('t'),
        by_size: args.has('S'),
        dir_self: args.has('d'),
        classify: args.has('F'),
        inode: args.has('i'),
        blocks: args.has('s'),
    };
    // `-1` is a flag, not in the long map; parse_args accepts any
    // alphanumeric flag, so it is already in `flags`.
    let opts = Opts {
        one: opts.one || args.has('1'),
        ..opts
    };

    let mut paths: Vec<String> = args.args.clone();
    if paths.is_empty() {
        paths.push(".".to_string());
    }
    let ids = IdNames::load();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut rc = 0;
    let multi = paths.len() > 1;

    // Split into file operands and directory operands.
    let mut files: Vec<Entry> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for p in &paths {
        let path = Path::new(p);
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.is_dir() && !opts.dir_self {
                    dirs.push(path.to_path_buf());
                } else {
                    files.push(Entry {
                        path: path.to_path_buf(),
                        name: p.clone(),
                        meta,
                    });
                }
            }
            Err(e) => {
                rc = io_err("ls", p, &e);
            }
        }
    }
    sort_entries(&mut files, &opts);
    if !files.is_empty() {
        let r = if opts.long {
            // GNU/busybox print no "total" line for file operands.
            print_long(&mut out, &files, &opts, &ids, false)
        } else {
            print_names(&mut out, &files, &opts, false)
        };
        if r.is_err() {
            return 1;
        }
    }
    // Recursive walk: a stack of (dir, show header). Initial dirs are
    // pushed in reverse so they print in argument order; subdirs are
    // pushed in reverse too, giving GNU's depth-first -R order.
    let mut queue: Vec<(PathBuf, bool)> = dirs
        .iter()
        .rev()
        .map(|d| {
            (
                d.clone(),
                // GNU/busybox always print the "dir:" header with -R,
                // and with several operands or preceding file operands.
                multi || !files.is_empty() || opts.recursive,
            )
        })
        .collect();
    let mut first_dir = files.is_empty();
    while let Some((dir, show_header)) = queue.pop() {
        // Breadth-first order: use a Vec as a stack but push in reverse
        // so output order stays alphabetical.
        let mut entries = match read_entries(&dir, &opts) {
            Ok(e) => e,
            Err(e) => {
                rc = io_err("ls", &dir.to_string_lossy(), &e);
                continue;
            }
        };
        sort_entries(&mut entries, &opts);
        if show_header {
            if !first_dir {
                let _ = writeln!(out);
            }
            let _ = writeln!(out, "{}:", dir.display());
        }
        first_dir = false;
        let r = if opts.long {
            print_long(&mut out, &entries, &opts, &ids, true)
        } else {
            print_names(&mut out, &entries, &opts, true)
        };
        if r.is_err() {
            return 1;
        }
        if opts.recursive {
            let mut subdirs: Vec<PathBuf> = entries
                .iter()
                .filter(|e| e.meta.is_dir() && e.name != "." && e.name != "..")
                .map(|e| e.path.clone())
                .collect();
            subdirs.reverse();
            for s in subdirs {
                queue.push((s, true));
            }
        }
    }
    match out.flush() {
        Ok(()) => rc,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(e) => io_err("ls", "standard output", &e),
    }
}
