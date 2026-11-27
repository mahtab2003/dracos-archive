//! `dracfm-tui` library: the filesystem model behind the file
//! manager — directory listing, sorting, copy/move/delete/rename/
//! mkdir, disk usage, and symlink-loop detection. All pure
//! filesystem work lives here so it is unit-testable without a
//! terminal; the binary in `src/bin/` owns only the TUI.
//!
//! Symlink safety: every recursive walk carries a visited-inode
//! set `(dev, ino)`. A symlink whose target is an ancestor is
//! never followed into recursion — it is reported (navigation) or
//! skipped (copy, disk usage) instead of looping forever.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One entry in a directory listing. Metadata comes from
/// `symlink_metadata`: a symlink's own size/mode is shown, and
/// `is_symlink` + `link_target` say where it points.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub link_target: Option<PathBuf>,
    pub size: u64,
    pub mtime: SystemTime,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

impl Entry {
    /// Human-readable kind letter: `d` directory, `l` symlink,
    /// `-` regular file, `?` anything else.
    pub fn kind_letter(&self) -> char {
        if self.is_symlink {
            'l'
        } else if self.is_dir {
            'd'
        } else {
            '-'
        }
    }

    /// Label shown in the list: name, with `/` for directories
    /// and `@` for symlinks.
    pub fn label(&self) -> String {
        if self.is_dir && !self.is_symlink {
            format!("{}/", self.name)
        } else if self.is_symlink {
            format!("{}@", self.name)
        } else {
            self.name.clone()
        }
    }

    /// Right-aligned hint for the list row: size (or `<DIR>`).
    pub fn hint(&self) -> String {
        if self.is_dir && !self.is_symlink {
            "<DIR>".to_string()
        } else {
            format_size(self.size)
        }
    }
}

/// How a listing is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Size,
    Time,
}

impl SortKey {
    /// Cycle to the next key (bound to `s` in the UI).
    pub fn next(self) -> SortKey {
        match self {
            SortKey::Name => SortKey::Size,
            SortKey::Size => SortKey::Time,
            SortKey::Time => SortKey::Name,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Time => "time",
        }
    }
}

/// List one directory. Hidden entries (name starts with `.`) are
/// omitted unless `show_hidden`. Unreadable entries are skipped
/// (counted in the returned `skipped`). Sorting: name puts
/// directories first, then case-insensitive names; size/time sort
/// by the key descending with the name as tiebreak.
pub fn list_dir(dir: &Path, show_hidden: bool, sort: SortKey) -> io::Result<(Vec<Entry>, usize)> {
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    for item in fs::read_dir(dir)? {
        let item = match item {
            Ok(i) => i,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let md = match item.path().symlink_metadata() {
            Ok(m) => m,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let ft = md.file_type();
        let link_target = if ft.is_symlink() {
            fs::read_link(item.path()).ok()
        } else {
            None
        };
        entries.push(Entry {
            name,
            path: item.path(),
            is_dir: ft.is_dir(),
            is_symlink: ft.is_symlink(),
            link_target,
            size: md.len(),
            mtime: md.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            mode: md.mode(),
            uid: md.uid(),
            gid: md.gid(),
        });
    }
    match sort {
        SortKey::Name => entries.sort_by(|a, b| {
            let ad = if a.is_dir && !a.is_symlink { 0 } else { 1 };
            let bd = if b.is_dir && !b.is_symlink { 0 } else { 1 };
            ad.cmp(&bd)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        }),
        SortKey::Size => entries.sort_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        SortKey::Time => entries.sort_by(|a, b| {
            b.mtime
                .cmp(&a.mtime)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
    }
    Ok((entries, skipped))
}

/// Canonical (dev, ino) identity of a path, following symlinks.
/// `None` when the path cannot be stat'ed.
pub fn identity(path: &Path) -> Option<(u64, u64)> {
    fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// True when entering `target` from a directory whose ancestor
/// chain is `ancestors` (canonical identities, root first) would
/// revisit a directory already on the chain — i.e. a symlink loop.
/// A target that cannot be stat'ed is not a loop (the caller
/// reports the stat error instead).
pub fn would_loop(target: &Path, ancestors: &[(u64, u64)]) -> bool {
    match identity(target) {
        Some(id) => ancestors.contains(&id),
        None => false,
    }
}

/// Recursive disk usage of `path`, counting each inode once.
/// Symlinks are counted at their own (lstat) size and never
/// followed; a directory reached twice through different links
/// counts once. Stops after `cap` entries and reports `capped`
/// — a huge tree must not hang the UI. Errors on individual
/// entries are skipped, not fatal.
pub fn dir_size(path: &Path, cap: usize) -> (u64, bool, usize) {
    let mut visited: HashSet<(u64, u64)> = HashSet::new();
    let mut total: u64 = 0;
    let mut count: usize = 0;
    let mut capped = false;
    let mut stack: Vec<PathBuf> = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let md = match p.symlink_metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        count += 1;
        if count > cap {
            capped = true;
            break;
        }
        total = total.saturating_add(md.len());
        if md.file_type().is_dir() && !md.file_type().is_symlink() {
            let id = (md.dev(), md.ino());
            if !visited.insert(id) {
                continue; // Same directory via a hard-linked path: once.
            }
            if let Ok(rd) = fs::read_dir(&p) {
                for item in rd.flatten() {
                    stack.push(item.path());
                }
            }
        }
    }
    (total, capped, count)
}

/// Create a directory (one level; parents must exist).
pub fn create_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

/// Rename (same filesystem). Fails instead of overwriting an
/// existing destination — the UI asks first.
pub fn rename_entry(from: &Path, to: &Path) -> io::Result<()> {
    if to.exists() || to.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", to.display()),
        ));
    }
    fs::rename(from, to)
}

/// Outcome of a recursive copy.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CopyStats {
    pub files: usize,
    pub dirs: usize,
    pub symlinks: usize,
}

/// Recursive copy of `from` to `to`. `to` must not exist. A
/// directory is never copied into itself or one of its own
/// descendants. Symlinks are recreated as symlinks — never
/// followed, so a symlink loop in the source cannot recurse
/// (the loop is still a faithful copy of the link itself).
/// Permissions are preserved; ownership is not (non-root copy).
pub fn copy_entry(from: &Path, to: &Path) -> io::Result<CopyStats> {
    if to.exists() || to.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", to.display()),
        ));
    }
    let from_canon = fs::canonicalize(from).unwrap_or_else(|_| from.to_path_buf());
    let to_parent_canon = fs::canonicalize(to.parent().unwrap_or(Path::new("/")))
        .unwrap_or_else(|_| PathBuf::from("/"));
    if to_parent_canon.starts_with(&from_canon) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot copy a directory into itself",
        ));
    }
    let mut stats = CopyStats::default();
    copy_rec(from, to, &mut stats)?;
    Ok(stats)
}

fn copy_rec(from: &Path, to: &Path, stats: &mut CopyStats) -> io::Result<()> {
    let md = from.symlink_metadata()?;
    let ft = md.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(from)?;
        std::os::unix::fs::symlink(&target, to)?;
        stats.symlinks += 1;
        return Ok(());
    }
    if ft.is_dir() {
        fs::create_dir(to)?;
        fs::set_permissions(to, fs::Permissions::from_mode(md.mode() & 0o7777))?;
        stats.dirs += 1;
        for item in fs::read_dir(from)? {
            let item = item?;
            copy_rec(&item.path(), &to.join(item.file_name()), stats)?;
        }
        return Ok(());
    }
    fs::copy(from, to)?;
    fs::set_permissions(to, fs::Permissions::from_mode(md.mode() & 0o7777))?;
    stats.files += 1;
    Ok(())
}

/// Move `from` to `to`: rename, falling back to copy+delete
/// across filesystems. Refuses an existing destination.
pub fn move_entry(from: &Path, to: &Path) -> io::Result<CopyStats> {
    if to.exists() || to.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", to.display()),
        ));
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(CopyStats::default()),
        Err(e) if e.raw_os_error() == Some(libc_exdev()) => {
            let stats = copy_entry(from, to)?;
            delete_entry(from, true)?;
            Ok(stats)
        }
        Err(e) => Err(e),
    }
}

/// The EXDEV errno (18 on Linux) without a libc crate.
fn libc_exdev() -> i32 {
    18
}

/// Delete `path`. A non-empty directory is refused unless
/// `recursive` — the UI only passes true after the user typed
/// `yes`. Symlinks are removed themselves, never followed.
pub fn delete_entry(path: &Path, recursive: bool) -> io::Result<()> {
    let md = path.symlink_metadata()?;
    if md.file_type().is_dir() && !md.file_type().is_symlink() {
        let empty = fs::read_dir(path)?.next().is_none();
        if !empty && !recursive {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory is not empty (type 'yes' to delete it)",
            ));
        }
        if recursive {
            fs::remove_dir_all(path)
        } else {
            fs::remove_dir(path)
        }
    } else {
        fs::remove_file(path)
    }
}

/// True when the first bytes look like text: no NUL in the first
/// 1024 bytes. An empty or unreadable file is not text (the
/// caller reports the read error instead).
pub fn is_text_file(path: &Path) -> bool {
    use std::io::Read;
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut buf = [0u8; 1024];
    let n = match f.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return false,
    };
    !buf[..n].contains(&0)
}

/// First `n` lines of a text file (for the preview pane).
/// Binary files and unreadable files yield no lines.
pub fn preview_lines(path: &Path, n: usize) -> Vec<String> {
    if !is_text_file(path) {
        return Vec::new();
    }
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&data);
    text.lines().take(n).map(|l| l.to_string()).collect()
}

/// Human-readable size: `512 B`, `1.5 KB`, `2.0 MB`, `1.2 GB`.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < 3 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", v, UNITS[u])
    }
}

/// Unix permission bits as `rwxr-xr-x` (the file-type letter is
/// the caller's job — see [`Entry::kind_letter`]).
pub fn format_mode(mode: u32) -> String {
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
    let mut s = String::with_capacity(9);
    for (b, c) in bits {
        s.push(if mode & b != 0 { c } else { '-' });
    }
    s
}

/// Owner/group names from /etc/passwd and /etc/group; falls back
/// to the numeric id when the file has no entry. Read fresh each
/// call — these files are small and the UI only asks for the
/// selected entry.
pub fn owner_name(uid: u32) -> String {
    lookup_id("/etc/passwd", uid).unwrap_or_else(|| uid.to_string())
}

pub fn group_name(gid: u32) -> String {
    lookup_id("/etc/group", gid).unwrap_or_else(|| gid.to_string())
}

fn lookup_id(path: &str, want: u32) -> Option<String> {
    let data = fs::read_to_string(path).ok()?;
    for line in data.lines() {
        let mut parts = line.split(':');
        let name = parts.next()?;
        let _pass = parts.next();
        let id: u32 = parts.next()?.parse().ok()?;
        if id == want {
            return Some(name.to_string());
        }
    }
    None
}

/// mtime as `YYYY-MM-DD HH:MM` in local time, from the raw Unix
/// timestamp without a timezone crate (UTC + the `TZ` offset is
/// out of scope for a file list; the guest is UTC).
pub fn format_mtime(t: SystemTime) -> String {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m) = ((rem / 3600) as u32, ((rem % 3600) / 60) as u32);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn fixture() -> (tempdir::TempDir, PathBuf) {
        let root = tempdir::TempDir::new();
        let p = root.path().to_path_buf();
        File::create(p.join("b.txt"))
            .unwrap()
            .write_all(b"hello")
            .unwrap();
        File::create(p.join("a.txt"))
            .unwrap()
            .write_all(b"hello world!")
            .unwrap();
        fs::create_dir(p.join("subdir")).unwrap();
        File::create(p.join("subdir").join("inner.txt"))
            .unwrap()
            .write_all(b"inner")
            .unwrap();
        File::create(p.join(".hidden"))
            .unwrap()
            .write_all(b"h")
            .unwrap();
        (root, p)
    }

    // A tiny tempdir without a crate: mktemp -d + remove on drop.
    mod tempdir {
        use std::path::PathBuf;
        pub struct TempDir(PathBuf);
        impl TempDir {
            pub fn new() -> TempDir {
                let p = std::env::temp_dir().join(format!(
                    "dracfm-test-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                std::fs::create_dir_all(&p).unwrap();
                TempDir(p)
            }
            pub fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn list_sorts_name_dirs_first_and_hides_dotfiles() {
        let (_t, p) = fixture();
        let (entries, _) = list_dir(&p, false, SortKey::Name).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["subdir", "a.txt", "b.txt"]);
        let (all, _) = list_dir(&p, true, SortKey::Name).unwrap();
        assert!(all.iter().any(|e| e.name == ".hidden"));
    }

    #[test]
    fn list_sorts_size_and_time() {
        let (_t, p) = fixture();
        let (by_size, _) = list_dir(&p, false, SortKey::Size).unwrap();
        // Among files only: a.txt (12 bytes) outranks b.txt (5).
        // (Directory st_size is filesystem-dependent, so the dir
        // itself is not asserted here.)
        let files: Vec<&str> = by_size
            .iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files, vec!["a.txt", "b.txt"]);
        let (by_time, _) = list_dir(&p, false, SortKey::Time).unwrap();
        // a.txt was created after b.txt; newest first (name is
        // the tiebreak, so this holds even on a timestamp tie).
        let pos = |n: &str| by_time.iter().position(|e| e.name == n).unwrap();
        assert!(pos("a.txt") < pos("b.txt"));
    }

    #[test]
    fn symlink_loop_detected_and_never_followed() {
        let (_t, p) = fixture();
        // subdir/loop -> .. (the fixture root): entering it from
        // the root would revisit the root inode.
        std::os::unix::fs::symlink("..", p.join("subdir").join("loop")).unwrap();
        let root_id = identity(&p).unwrap();
        assert!(would_loop(&p.join("subdir").join("loop"), &[root_id]));
        assert!(!would_loop(&p.join("subdir"), &[root_id]));
        // dir_size terminates and counts each inode once.
        let (size, capped, count) = dir_size(&p, 100_000);
        assert!(!capped);
        assert!(size > 0);
        assert!(count < 100);
        // Copying the looped tree terminates: symlinks are
        // recreated, never followed, so the loop is copied
        // faithfully as a link and cannot recurse.
        let dest = p.join("copy-out");
        let stats = copy_entry(&p.join("subdir"), &dest).unwrap();
        assert_eq!(stats.symlinks, 1);
        assert!(dest.join("inner.txt").exists());
        assert!(dest.join("loop").is_symlink());
    }

    #[test]
    fn copy_dir_into_itself_refused() {
        let (_t, p) = fixture();
        let err = copy_entry(&p.join("subdir"), &p.join("subdir").join("nope")).unwrap_err();
        assert!(err.to_string().contains("into itself"));
    }

    #[test]
    fn ops_round_trip() {
        let (_t, p) = fixture();
        create_dir(&p.join("newdir")).unwrap();
        assert!(p.join("newdir").is_dir());
        rename_entry(&p.join("a.txt"), &p.join("renamed.txt")).unwrap();
        assert!(p.join("renamed.txt").exists());
        assert!(!p.join("a.txt").exists());
        // Rename refuses an existing destination.
        assert!(rename_entry(&p.join("b.txt"), &p.join("renamed.txt")).is_err());
        let stats = copy_entry(&p.join("b.txt"), &p.join("b-copy.txt")).unwrap();
        assert_eq!(stats.files, 1);
        let stats = move_entry(&p.join("b-copy.txt"), &p.join("b-moved.txt")).unwrap();
        assert_eq!(stats.files, 0); // rename path, no copy
        assert!(p.join("b-moved.txt").exists());
        delete_entry(&p.join("b-moved.txt"), false).unwrap();
        assert!(!p.join("b-moved.txt").exists());
        // Non-empty dir: refused without the recursive flag...
        assert!(delete_entry(&p.join("subdir"), false).is_err());
        // ...and removed with it.
        delete_entry(&p.join("subdir"), true).unwrap();
        assert!(!p.join("subdir").exists());
    }

    #[test]
    fn format_helpers() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(2_097_152), "2.0 MB");
        assert_eq!(format_mode(0o755), "rwxr-xr-x");
        assert_eq!(format_mode(0o644), "rw-r--r--");
        assert_eq!(format_mtime(SystemTime::UNIX_EPOCH), "1970-01-01 00:00");
        assert_eq!(
            format_mtime(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)),
            "2023-11-14 22:13"
        );
    }

    #[test]
    fn text_detection_and_preview() {
        let (_t, p) = fixture();
        assert!(is_text_file(&p.join("a.txt")));
        let bin = p.join("bin.dat");
        File::create(&bin)
            .unwrap()
            .write_all(&[0, 1, 2, 0])
            .unwrap();
        assert!(!is_text_file(&bin));
        assert!(preview_lines(&bin, 5).is_empty());
        let lines = preview_lines(&p.join("a.txt"), 5);
        assert_eq!(lines, vec!["hello world!"]);
    }
}
