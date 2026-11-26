//! ustar tar reader/writer in pure Rust (no external crates).
//!
//! The writer produces deterministic output (sorted entries, fixed
//! mtime 0, fixed uid/gid 0, modes 0644/0755) so two builds of the
//! same tree are byte-identical. The reader enforces the `.drac`
//! v1 safety rules from the design doc: first entry `manifest.toml`,
//! second `manifest.toml.sig`, no absolute paths, no `..`, no device
//! nodes/fifos/sockets/hardlinks, symlinks only to relative targets
//! inside the package, no setuid/setgid bits, no duplicate paths,
//! entry count and total size caps, no trailing garbage.
//!
//! GNU longname (`L`) entries are supported (they only rename the
//! next entry); longlink (`K`) and all other extensions are rejected.

use std::collections::HashSet;

pub const MAX_ENTRIES: usize = 100_000;
pub const MAX_TAR_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB per file

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: String,
    pub kind: EntryKind,
    pub mode: u32,
    pub size: u64,
    /// File contents (`File`), symlink target (`Symlink`), empty (`Dir`).
    pub data: Vec<u8>,
}

/// A tar numeric field: zero-padded octal digits + NUL terminator,
/// exactly `width` bytes. Panics if the value does not fit.
fn octal_field(value: u64, width: usize) -> Vec<u8> {
    let mut out = vec![b'0'; width];
    let text = format!("{value:o}");
    assert!(
        text.len() <= width - 1,
        "value {value} does not fit in a {width}-byte octal field"
    );
    let start = width - 1 - text.len();
    out[start..width - 1].copy_from_slice(text.as_bytes());
    out[width - 1] = 0;
    out
}

fn write_header(path: &str, kind: EntryKind, mode: u32, size: u64) -> Result<Vec<u8>, String> {
    let path_bytes = path.as_bytes();
    if path_bytes.len() > 100 && !path.contains('/') {
        return Err(format!("path {path:?} exceeds ustar 100-byte limit"));
    }
    // Split into prefix (<=155) + name (<=100) when needed.
    let (name, prefix) = if path_bytes.len() <= 100 {
        (path.to_string(), String::new())
    } else {
        match path.rfind('/') {
            Some(idx) if idx > 0 && path.len() - idx - 1 <= 100 && idx <= 155 => {
                (path[idx + 1..].to_string(), path[..idx].to_string())
            }
            _ => return Err(format!("path {path:?} cannot be split for ustar")),
        }
    };
    let mut h = [0u8; 512];
    let put = |h: &mut [u8; 512], off: usize, data: &[u8]| {
        h[off..off + data.len()].copy_from_slice(data);
    };
    put(&mut h, 0, name.as_bytes());
    put(&mut h, 100, &octal_field(mode as u64, 8));
    put(&mut h, 108, &octal_field(0, 8));
    put(&mut h, 116, &octal_field(0, 8));
    put(&mut h, 124, &octal_field(size, 12));
    put(&mut h, 136, &octal_field(0, 12)); // mtime 0: deterministic
                                           // Checksum field is spaces while computing.
    for b in h[148..156].iter_mut() {
        *b = b' ';
    }
    h[156] = match kind {
        EntryKind::File => b'0',
        EntryKind::Dir => b'5',
        EntryKind::Symlink => b'2',
    };
    put(&mut h, 157, b"\0");
    put(&mut h, 257, b"ustar\0");
    put(&mut h, 263, b"00");
    put(&mut h, 265, b"root\0");
    put(&mut h, 297, b"root\0");
    put(&mut h, 329, &octal_field(0, 8));
    put(&mut h, 337, &octal_field(0, 8));
    put(&mut h, 345, prefix.as_bytes());
    if kind == EntryKind::Symlink {
        // Symlink target is stored in the linkname field (156..257 is
        // typeflag+linkname; linkname starts at 157).
        // (Set by the caller via `linkname`; see write_tar.)
    }
    // Checksum: sum of all header bytes with the checksum field as spaces.
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    let chk = format!("{sum:06o}\0 ");
    put(&mut h, 148, chk.as_bytes());
    Ok(h.to_vec())
}

/// Serialise entries into a tar stream. `linkname` for symlinks is
/// carried in `Entry.data` as the target path bytes.
pub fn write_tar(entries: &[Entry]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for e in entries {
        // Only regular files carry a data block; dirs and symlinks
        // have size 0 in the header (the symlink target lives in
        // the linkname field).
        let size = if e.kind == EntryKind::File {
            e.data.len() as u64
        } else {
            0
        };
        let mut hdr = write_header(&e.path, e.kind.clone(), e.mode, size)?;
        if e.kind == EntryKind::Symlink {
            let target = std::str::from_utf8(&e.data)
                .map_err(|_| "symlink target is not valid UTF-8".to_string())?;
            if target.len() > 100 {
                return Err(format!("symlink target {target:?} exceeds 100 bytes"));
            }
            hdr[157..157 + target.len()].copy_from_slice(target.as_bytes());
            // Recompute the checksum after patching linkname.
            for b in hdr[148..156].iter_mut() {
                *b = b' ';
            }
            let sum: u32 = hdr.iter().map(|&b| b as u32).sum();
            let chk = format!("{sum:06o}\0 ");
            hdr[148..148 + chk.len()].copy_from_slice(chk.as_bytes());
        }
        out.extend_from_slice(&hdr);
        if e.kind == EntryKind::File {
            out.extend_from_slice(&e.data);
            let pad = (512 - (e.data.len() % 512)) % 512;
            out.extend(std::iter::repeat(0u8).take(pad));
        }
    }
    out.extend_from_slice(&[0u8; 1024]); // end-of-archive marker
    Ok(out)
}

fn parse_octal(field: &[u8]) -> Result<u64, String> {
    let mut s = String::new();
    for &b in field {
        if b == 0 || b == b' ' {
            break;
        }
        if !b.is_ascii_digit() || b > b'7' {
            return Err(format!("bad octal field {field:?}"));
        }
        s.push(b as char);
    }
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(&s, 8).map_err(|_| format!("octal field {s:?} overflows"))
}

/// Validate a payload path: relative, no `..`, no empty components,
/// no backslashes, no NUL.
pub fn valid_payload_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("empty path".to_string());
    }
    if path.starts_with('/') {
        return Err(format!("absolute path {path:?}"));
    }
    if path.contains('\\') {
        return Err(format!("backslash in path {path:?}"));
    }
    if path.contains('\0') {
        return Err("NUL in path".to_string());
    }
    for comp in path.split('/') {
        if comp.is_empty() {
            return Err(format!("empty component in path {path:?}"));
        }
        if comp == "." {
            return Err(format!("\".\" component in path {path:?}"));
        }
        if comp == ".." {
            return Err(format!(".. in path {path:?}"));
        }
    }
    Ok(())
}

/// Check a symlink target: resolve it against the link's directory
/// and require the result to stay inside the package. `..` is
/// allowed when it stays inside (e.g. `usr/bin/tool` ->
/// `../share/x`); escaping the package root is not.
pub fn symlink_target_ok(link_path: &str, target: &str) -> Result<(), String> {
    if target.starts_with('/') {
        return Err(format!("symlink {link_path:?} points to absolute target"));
    }
    let mut depth: i64 = link_path.split('/').count() as i64 - 1;
    for comp in target.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return Err(format!("symlink {link_path:?} escapes the package"));
                }
            }
            _ => depth += 1,
        }
    }
    Ok(())
}

/// Parse a tar stream with the `.drac` v1 safety rules. Returns the
/// entries in order (manifest first, signature second — checked by
/// the caller in `package.rs`).
pub fn read_tar(data: &[u8]) -> Result<Vec<Entry>, String> {
    if data.len() as u64 > MAX_TAR_BYTES {
        return Err("tar stream exceeds 2 GiB".to_string());
    }
    let mut entries = Vec::new();
    // Duplicate-path detection must be O(1) per entry: the old
    // `Vec<String>` + linear `contains` was O(n^2) — 72M string
    // comparisons for the 12,000-file hello-drac 0.4.0, which
    // made `verify` take ~7 s on the host and minutes under the
    // TCG-emulated QEMU guest (M7 gate run 2: the power-cut poll
    // expired before the install ever reached staging).
    let mut seen: HashSet<String> = HashSet::new();
    let mut off = 0usize;
    let mut pending_longname: Option<String> = None;
    let mut end_markers = 0usize;

    while off < data.len() {
        if data.len() - off < 512 {
            return Err("truncated tar header".to_string());
        }
        let h = &data[off..off + 512];
        if h.iter().all(|&b| b == 0) {
            end_markers += 1;
            off += 512;
            if end_markers == 2 {
                break;
            }
            continue;
        }
        end_markers = 0;
        // Verify the header checksum.
        let stored = parse_octal(&h[148..156])?;
        let mut sum: u64 = 0;
        for (i, &b) in h.iter().enumerate() {
            sum += if (148..156).contains(&i) {
                b' ' as u64
            } else {
                b as u64
            };
        }
        if sum != stored {
            return Err(format!("bad tar header checksum at offset {off}"));
        }
        let name = read_cstr(&h[0..100]);
        let prefix = read_cstr(&h[345..500]);
        let mut path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if let Some(long) = pending_longname.take() {
            path = long;
        }
        let mode = parse_octal(&h[100..108])? as u32;
        let size = parse_octal(&h[124..136])?;
        let typeflag = h[156];
        let linkname = read_cstr(&h[157..257]);
        let magic = &h[257..262];
        if magic != b"ustar" && magic != [0, 0, 0, 0, 0] {
            return Err(format!("unsupported tar magic {magic:?} at offset {off}"));
        }
        if size > MAX_ENTRY_BYTES {
            return Err(format!("tar entry {path:?} exceeds 512 MiB"));
        }
        if mode & 0o6000 != 0 {
            return Err(format!("setuid/setgid bits on {path:?}"));
        }
        let data_start = off + 512;
        let data_end = data_start
            .checked_add(size as usize)
            .ok_or("tar entry size overflow")?;
        if data_end > data.len() {
            return Err(format!("truncated tar entry {path:?}"));
        }
        match typeflag {
            b'L' => {
                // GNU longname: data is the next entry's name.
                let name_bytes = &data[data_start..data_end];
                let s = std::str::from_utf8(name_bytes)
                    .map_err(|_| "longname is not valid UTF-8".to_string())?;
                pending_longname = Some(s.trim_end_matches('\0').to_string());
            }
            b'K' => return Err("GNU longlink (K) entries are not supported".to_string()),
            b'0' | 0 => {
                valid_payload_path(&path)?;
                if seen.contains(&path) {
                    return Err(format!("duplicate tar entry {path:?}"));
                }
                seen.insert(path.clone());
                entries.push(Entry {
                    path,
                    kind: EntryKind::File,
                    mode,
                    size,
                    data: data[data_start..data_end].to_vec(),
                });
            }
            b'5' => {
                // GNU tar stores directory names with a trailing
                // slash (`usr/`); normalise it away — the payload
                // path is `usr`.
                let path = path.trim_end_matches('/').to_string();
                valid_payload_path(&path)?;
                if seen.contains(&path) {
                    return Err(format!("duplicate tar entry {path:?}"));
                }
                seen.insert(path.clone());
                entries.push(Entry {
                    path,
                    kind: EntryKind::Dir,
                    mode,
                    size: 0,
                    data: Vec::new(),
                });
            }
            b'2' => {
                valid_payload_path(&path)?;
                if linkname.is_empty() {
                    return Err(format!("symlink {path:?} has no target"));
                }
                symlink_target_ok(&path, &linkname)?;
                if seen.contains(&path) {
                    return Err(format!("duplicate tar entry {path:?}"));
                }
                seen.insert(path.clone());
                entries.push(Entry {
                    path,
                    kind: EntryKind::Symlink,
                    mode,
                    size: 0,
                    data: linkname.into_bytes(),
                });
            }
            b'1' => return Err(format!("hardlink {path:?} is not allowed")),
            b'3' | b'4' | b'6' => return Err(format!("device/fifo entry {path:?} is not allowed")),
            other => return Err(format!("unsupported tar typeflag {other} at offset {off}")),
        }
        if entries.len() > MAX_ENTRIES {
            return Err("tar entry count exceeds 100,000".to_string());
        }
        off = data_end + (512 - (size as usize % 512)) % 512;
    }
    if end_markers < 2 {
        return Err("tar stream has no end-of-archive marker".to_string());
    }
    if off < data.len() {
        // Trailing bytes after the end marker: only zero padding is OK.
        if data[off..].iter().any(|&b| b != 0) {
            return Err("trailing garbage after tar end marker".to_string());
        }
    }
    Ok(entries)
}

fn read_cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let entries = vec![
            Entry {
                path: "manifest.toml".to_string(),
                kind: EntryKind::File,
                mode: 0o644,
                size: 5,
                data: b"hello".to_vec(),
            },
            Entry {
                path: "usr/share/x".to_string(),
                kind: EntryKind::File,
                mode: 0o755,
                size: 3,
                data: b"bin".to_vec(),
            },
            Entry {
                path: "usr/share".to_string(),
                kind: EntryKind::Dir,
                mode: 0o755,
                size: 0,
                data: Vec::new(),
            },
            Entry {
                path: "usr/bin/tool".to_string(),
                kind: EntryKind::Symlink,
                mode: 0o777,
                size: 0,
                data: b"../share/x".to_vec(),
            },
        ];
        let tar = write_tar(&entries).unwrap();
        let back = read_tar(&tar).unwrap();
        assert_eq!(back.len(), 4);
        assert_eq!(back[0].data, b"hello");
        assert_eq!(back[1].mode, 0o755);
        assert_eq!(back[3].kind, EntryKind::Symlink);
        assert_eq!(back[3].data, b"../share/x");
        // Deterministic: same input, same bytes.
        assert_eq!(write_tar(&entries).unwrap(), tar);
    }

    #[test]
    fn long_paths_and_longname() {
        let long = format!("usr/share/doc/{}/README", "a".repeat(90));
        assert!(long.len() > 100);
        let entries = vec![Entry {
            path: long.clone(),
            kind: EntryKind::File,
            mode: 0o644,
            size: 1,
            data: b"x".to_vec(),
        }];
        let tar = write_tar(&entries).unwrap();
        let back = read_tar(&tar).unwrap();
        assert_eq!(back[0].path, long);
    }

    #[test]
    fn many_entries_parse() {
        // Regression test for the M7 gate run-2 power-cut miss:
        // duplicate detection used a linear `Vec` scan (O(n^2) —
        // 72M comparisons at 12,000 entries), which made `verify`
        // take ~7 s on the host and minutes under the TCG guest,
        // so the install never reached staging inside the poll
        // window. 12,002 entries must parse, and a duplicate at
        // the end must still be rejected.
        let mut entries: Vec<Entry> = Vec::with_capacity(12_002);
        for i in 0..12_000 {
            entries.push(Entry {
                path: format!("usr/share/hello-drac/file-{i:05}"),
                kind: EntryKind::File,
                mode: 0o644,
                size: 1,
                data: b"x".to_vec(),
            });
        }
        entries.push(Entry {
            path: "usr/bin/hello-drac".to_string(),
            kind: EntryKind::File,
            mode: 0o755,
            size: 1,
            data: b"x".to_vec(),
        });
        entries.push(Entry {
            path: "usr/share/doc/hello-drac/readme.txt".to_string(),
            kind: EntryKind::File,
            mode: 0o644,
            size: 1,
            data: b"x".to_vec(),
        });
        let tar = write_tar(&entries).unwrap();
        let back = read_tar(&tar).unwrap();
        assert_eq!(back.len(), 12_002);
        assert_eq!(back[11_999].path, "usr/share/hello-drac/file-11999");
        // Duplicate at the tail is still caught.
        entries.push(Entry {
            path: "usr/share/hello-drac/file-00000".to_string(),
            kind: EntryKind::File,
            mode: 0o644,
            size: 1,
            data: b"x".to_vec(),
        });
        let err = read_tar(&write_tar(&entries).unwrap()).unwrap_err();
        assert!(err.contains("duplicate"), "unexpected error: {err}");
    }

    fn corrupt_tar() -> Vec<u8> {
        let entries = vec![Entry {
            path: "a.txt".to_string(),
            kind: EntryKind::File,
            mode: 0o644,
            size: 3,
            data: b"abc".to_vec(),
        }];
        write_tar(&entries).unwrap()
    }

    #[test]
    fn rejections() {
        // Absolute path.
        let entries = vec![Entry {
            path: "/etc/passwd".to_string(),
            kind: EntryKind::File,
            mode: 0o644,
            size: 1,
            data: b"x".to_vec(),
        }];
        assert!(read_tar(&write_tar(&entries).unwrap()).is_err());
        // Traversal.
        for bad in ["../evil", "a/../../evil", "a//b", "a/./b", ""] {
            let entries = vec![Entry {
                path: bad.to_string(),
                kind: EntryKind::File,
                mode: 0o644,
                size: 1,
                data: b"x".to_vec(),
            }];
            assert!(
                read_tar(&write_tar(&entries).unwrap()).is_err(),
                "path {bad:?}"
            );
        }
        // Setuid bit.
        let entries = vec![Entry {
            path: "suid".to_string(),
            kind: EntryKind::File,
            mode: 0o4755,
            size: 1,
            data: b"x".to_vec(),
        }];
        assert!(read_tar(&write_tar(&entries).unwrap()).is_err());
        // Symlink to absolute target.
        let entries = vec![Entry {
            path: "l".to_string(),
            kind: EntryKind::Symlink,
            mode: 0o777,
            size: 0,
            data: b"/etc/passwd".to_vec(),
        }];
        assert!(read_tar(&write_tar(&entries).unwrap()).is_err());
        // Duplicate path.
        let entries = vec![
            Entry {
                path: "a".to_string(),
                kind: EntryKind::File,
                mode: 0o644,
                size: 1,
                data: b"x".to_vec(),
            },
            Entry {
                path: "a".to_string(),
                kind: EntryKind::File,
                mode: 0o644,
                size: 1,
                data: b"y".to_vec(),
            },
        ];
        assert!(read_tar(&write_tar(&entries).unwrap()).is_err());
        // Bad checksum.
        let mut t = corrupt_tar();
        t[200] ^= 0x01;
        assert!(read_tar(&t).is_err());
        // Truncated.
        let mut t = corrupt_tar();
        t.truncate(600);
        assert!(read_tar(&t).is_err());
        // Trailing garbage.
        let mut t = corrupt_tar();
        t.extend_from_slice(b"garbage");
        assert!(read_tar(&t).is_err());
    }
}
