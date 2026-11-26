//! Account applets (Phase 7 M1): `useradd`, `usermod`, `userdel`,
//! `groupadd`, `groupmod`, `groupdel`, `passwd`, `shred`.
//!
//! Thin wrappers over `dracaccount::AccountDb`. Mutations require
//! root (effective uid 0), except `passwd` changing one's own password
//! and `shred` on one's own files. The database root is `/` unless
//! `DRAC_ACCOUNT_ROOT` is set (tests use a scratch root — never the
//! live `/etc` on a test host).
//!
//! Parity target: shadow-utils (useradd/usermod/userdel, groupadd/
//! groupmod/groupdel, passwd) and GNU coreutils `shred`, for the
//! documented flags only. Exit codes: 0 ok, 1 failure, 2 usage.
//!
//! Every successful mutation is written to the audit log
//! (Phase 7 M5) — `account.useradd` / `usermod` / `userdel` /
//! `groupadd` / `groupmod` / `groupdel` / `passwd` — best-effort:
//! a broken audit log is reported on stderr and never changes the
//! applet's exit status. Reads (`passwd -S`) are not audited.

use crate::{err, parse_args, EXIT_USAGE};
use dracaccount::sys;
use dracaccount::{AccountDb, NewGroup, NewUser};
use std::fs;
use std::io::{Read, Seek, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn db_root() -> PathBuf {
    std::env::var("DRAC_ACCOUNT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"))
}

/// Map a path stored in the account database (e.g. a home directory)
/// onto the real filesystem: under a fake `DRAC_ACCOUNT_ROOT` the
/// stored absolute path is resolved inside the root, so tests never
/// touch the live filesystem. With the default root `/` this is the
/// identity.
fn fs_path(root: &Path, stored: &Path) -> PathBuf {
    if root == Path::new("/") {
        stored.to_path_buf()
    } else {
        root.join(stored.strip_prefix("/").unwrap_or(stored))
    }
}

fn require_root(prog: &str) -> Result<(), i32> {
    if sys::euid() != 0 {
        err(prog, "must be run as root");
        return Err(1);
    }
    Ok(())
}

fn open_db(prog: &str) -> Result<AccountDb, i32> {
    match AccountDb::open(&db_root()) {
        Ok(db) => Ok(db),
        Err(e) => {
            err(prog, &e);
            Err(1)
        }
    }
}

fn save_db(prog: &str, db: &AccountDb) -> Result<(), i32> {
    match db.save() {
        Ok(()) => Ok(()),
        Err(e) => {
            err(prog, &e);
            Err(1)
        }
    }
}

/// Write one audit event for a successful account mutation,
/// best-effort: a broken audit log is reported on stderr and never
/// changes the applet's exit status. The actor is the invoking user
/// (`name(uid)` from the account database under `DRAC_ACCOUNT_ROOT`
/// when set). Never called for reads.
fn audit_account(event: &str, subject: &str, detail: &str) {
    let actor = draclog::audit::current_actor();
    if let Err(e) = draclog::audit::record(&actor, event, subject, "ok", detail) {
        eprintln!("audit: warning: audit log failed: {e}");
    }
}

/// Resolve a `-g` argument: a group name, or a numeric gid.
fn resolve_gid(db: &AccountDb, arg: &str) -> Result<u32, String> {
    if let Ok(gid) = arg.parse::<u32>() {
        if db.group.iter().any(|g| g.gid == gid) {
            Ok(gid)
        } else {
            Err(format!("no group with gid {gid}"))
        }
    } else {
        db.find_group(arg)
            .map(|g| g.gid)
            .ok_or_else(|| format!("no such group '{arg}'"))
    }
}

fn parse_uid(arg: &str) -> Result<u32, String> {
    arg.parse::<u32>()
        .map_err(|_| format!("invalid uid '{arg}'"))
}

/// Copy `/etc/skel` (or `$ROOT/etc/skel`) into a new home, then
/// chown everything to `uid:gid`. Regular files and directories only;
/// symlinks are recreated.
fn copy_skel(root: &Path, home: &Path, uid: u32, gid: u32) -> Result<(), String> {
    let skel = root.join("etc/skel");
    if !skel.is_dir() {
        return Ok(());
    }
    fn walk(src: &Path, dst: &Path, uid: u32, gid: u32) -> Result<(), String> {
        for entry in fs::read_dir(src).map_err(|e| format!("cannot read {src:?}: {e}"))? {
            let entry = entry.map_err(|e| format!("cannot read {src:?}: {e}"))?;
            let name = entry.file_name();
            let from = entry.path();
            let to = dst.join(&name);
            let meta =
                fs::symlink_metadata(&from).map_err(|e| format!("cannot stat {from:?}: {e}"))?;
            if meta.file_type().is_symlink() {
                let target =
                    fs::read_link(&from).map_err(|e| format!("cannot read link {from:?}: {e}"))?;
                let _ = fs::remove_file(&to);
                std::os::unix::fs::symlink(&target, &to)
                    .map_err(|e| format!("cannot link {to:?}: {e}"))?;
            } else if meta.is_dir() {
                fs::create_dir_all(&to).map_err(|e| format!("cannot create {to:?}: {e}"))?;
                fs::set_permissions(&to, fs::Permissions::from_mode(meta.permissions().mode()))
                    .map_err(|e| format!("cannot chmod {to:?}: {e}"))?;
                walk(&from, &to, uid, gid)?;
            } else if meta.is_file() {
                fs::copy(&from, &to).map_err(|e| format!("cannot copy {from:?}: {e}"))?;
                fs::set_permissions(&to, fs::Permissions::from_mode(meta.permissions().mode()))
                    .map_err(|e| format!("cannot chmod {to:?}: {e}"))?;
            }
            sys::chown_path(&to, uid, gid).map_err(|e| format!("cannot chown {to:?}: {e}"))?;
        }
        Ok(())
    }
    walk(&skel, home, uid, gid)
}

fn make_home(root: &Path, home: &Path, uid: u32, gid: u32) -> Result<(), String> {
    if home.exists() {
        return Err(format!("home directory {} already exists", home.display()));
    }
    fs::create_dir_all(home).map_err(|e| format!("cannot create {}: {e}", home.display()))?;
    fs::set_permissions(home, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("cannot chmod {}: {e}", home.display()))?;
    sys::chown_path(home, uid, gid).map_err(|e| format!("cannot chown {}: {e}", home.display()))?;
    copy_skel(root, home, uid, gid)
}

/// `useradd [-m] [-r] [-u UID] [-g GROUP] [-G GROUPS] [-d HOME] [-s SHELL] [-c GECOS] NAME`
pub fn useradd(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: useradd [-m] [-r] [-u UID] [-g GROUP] [-G GROUPS] [-d HOME] [-s SHELL] [-c GECOS] NAME";
    let args = match parse_args(
        argv,
        "u:g:G:d:s:c:",
        &[
            ("create-home", 'm'),
            ("system", 'r'),
            ("uid", 'u'),
            ("gid", 'g'),
            ("groups", 'G'),
            ("home-dir", 'd'),
            ("shell", 's'),
            ("comment", 'c'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("useradd", &e);
            return EXIT_USAGE;
        }
    };
    if args.args.len() != 1 {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    if let Err(rc) = require_root("useradd") {
        return rc;
    }
    let name = args.args[0].clone();
    let root = db_root();
    let mut db = match open_db("useradd") {
        Ok(db) => db,
        Err(rc) => return rc,
    };
    let gid = match args.val('g') {
        Some(g) => match resolve_gid(&db, g) {
            Ok(gid) => Some(gid),
            Err(e) => {
                err("useradd", &e);
                return 1;
            }
        },
        None => None,
    };
    let uid = match args.val('u') {
        Some(u) => match parse_uid(u) {
            Ok(uid) => Some(uid),
            Err(e) => {
                err("useradd", &e);
                return EXIT_USAGE;
            }
        },
        None => None,
    };
    let spec = NewUser {
        name: name.clone(),
        uid,
        gid,
        gecos: args.val('c').unwrap_or("").to_string(),
        home: args
            .val('d')
            .map(str::to_string)
            .unwrap_or_else(|| format!("/home/{name}")),
        shell: args.val('s').unwrap_or("/bin/dracsh").to_string(),
        system: args.has('r'),
        hash: "!".to_string(),
    };
    if let Err(e) = db.add_user(&spec) {
        err("useradd", &e);
        return 1;
    }
    if let Err(e) = save_db("useradd", &db) {
        return e;
    }
    // Supplementary groups (-G) after the user exists.
    if let Some(groups) = args.val('G') {
        for g in groups.split(',').filter(|s| !s.is_empty()) {
            if let Err(e) = db.add_to_group(&name, g) {
                err("useradd", &e);
                return 1;
            }
        }
        if let Err(rc) = save_db("useradd", &db) {
            return rc;
        }
    }
    if args.has('m') {
        let entry = db.find_user(&name).unwrap().clone();
        let home = fs_path(&root, Path::new(&entry.home));
        if let Err(e) = make_home(&root, &home, entry.uid, entry.gid) {
            err("useradd", &e);
            return 1;
        }
    }
    let detail = db
        .find_user(&name)
        .map(|e| format!("uid={}", e.uid))
        .unwrap_or_default();
    audit_account("account.useradd", &name, &detail);
    0
}

/// `usermod [-l NEWNAME] [-u UID] [-g GROUP] [-G GROUPS] [-a] [-d HOME [-m]] [-s SHELL] [-c GECOS] [-L|-U] NAME`
pub fn usermod(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: usermod [-l NEWNAME] [-u UID] [-g GROUP] [-G GROUPS] [-a] [-d HOME [-m]] [-s SHELL] [-c GECOS] [-L|-U] NAME";
    let args = match parse_args(
        argv,
        "l:u:g:G:d:s:c:",
        &[
            ("login", 'l'),
            ("uid", 'u'),
            ("gid", 'g'),
            ("groups", 'G'),
            ("append", 'a'),
            ("home", 'd'),
            ("move-home", 'm'),
            ("shell", 's'),
            ("comment", 'c'),
            ("lock", 'L'),
            ("unlock", 'U'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("usermod", &e);
            return EXIT_USAGE;
        }
    };
    if args.args.len() != 1 {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    if args.has('L') && args.has('U') {
        err("usermod", "cannot combine -L and -U");
        return EXIT_USAGE;
    }
    if let Err(rc) = require_root("usermod") {
        return rc;
    }
    let name = args.args[0].clone();
    let mut db = match open_db("usermod") {
        Ok(db) => db,
        Err(rc) => return rc,
    };
    let Some(entry) = db.find_user(&name).cloned() else {
        err("usermod", &format!("no such user '{name}'"));
        return 1;
    };
    let mut move_home: Option<(PathBuf, PathBuf)> = None;
    if let Some(new_name) = args.val('l') {
        if let Err(e) = db.rename_user(&name, new_name) {
            err("usermod", &e);
            return 1;
        }
    }
    let cur = new_name_or(&args, &name);
    if let Some(u) = args.val('u') {
        let uid = match parse_uid(u) {
            Ok(uid) => uid,
            Err(e) => {
                err("usermod", &e);
                return EXIT_USAGE;
            }
        };
        if db.passwd.iter().any(|e| e.uid == uid && e.name != cur) {
            err("usermod", &format!("uid {uid} is already in use"));
            return 1;
        }
        db.find_user_mut(&cur).unwrap().uid = uid;
    }
    if let Some(g) = args.val('g') {
        match resolve_gid(&db, g) {
            Ok(gid) => db.find_user_mut(&cur).unwrap().gid = gid,
            Err(e) => {
                err("usermod", &e);
                return 1;
            }
        }
    }
    if let Some(groups) = args.val('G') {
        let list: Vec<&str> = groups.split(',').filter(|s| !s.is_empty()).collect();
        for g in &list {
            if db.find_group(g).is_none() {
                err("usermod", &format!("no such group '{g}'"));
                return 1;
            }
        }
        if !args.has('a') {
            // Replace supplementary memberships.
            for grp in db.group.iter_mut() {
                grp.members.retain(|m| m != &cur);
            }
        }
        for g in &list {
            if let Err(e) = db.add_to_group(&cur, g) {
                err("usermod", &e);
                return 1;
            }
        }
    }
    if let Some(home) = args.val('d') {
        if !home.starts_with('/') {
            err(
                "usermod",
                &format!("home '{home}' must be an absolute path"),
            );
            return EXIT_USAGE;
        }
        let old_home = PathBuf::from(&entry.home);
        if args.has('m') && old_home != PathBuf::from(home) {
            move_home = Some((old_home, PathBuf::from(home)));
        }
        db.find_user_mut(&cur).unwrap().home = home.to_string();
    }
    if let Some(shell) = args.val('s') {
        if !shell.starts_with('/') {
            err(
                "usermod",
                &format!("shell '{shell}' must be an absolute path"),
            );
            return EXIT_USAGE;
        }
        db.find_user_mut(&cur).unwrap().shell = shell.to_string();
    }
    if let Some(gecos) = args.val('c') {
        db.find_user_mut(&cur).unwrap().gecos = gecos.to_string();
    }
    if args.has('L') {
        if let Err(e) = db.lock_account(&cur) {
            err("usermod", &e);
            return 1;
        }
    }
    if args.has('U') {
        if let Err(e) = db.unlock_account(&cur) {
            err("usermod", &e);
            return 1;
        }
    }
    if let Err(rc) = save_db("usermod", &db) {
        return rc;
    }
    if let Some((old, new)) = move_home {
        let root = db_root();
        let old_fs = fs_path(&root, &old);
        let new_fs = fs_path(&root, &new);
        if old_fs.exists() {
            if let Err(e) = fs::rename(&old_fs, &new_fs) {
                err(
                    "usermod",
                    &format!("cannot move {} to {}: {e}", old.display(), new.display()),
                );
                return 1;
            }
        }
    }
    audit_account("account.usermod", &new_name_or(&args, &name), "");
    0
}

fn new_name_or(args: &crate::ParsedArgs, old: &str) -> String {
    args.val('l').unwrap_or(old).to_string()
}

/// `userdel [-r] NAME`
pub fn userdel(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: userdel [-r] NAME";
    let args = match parse_args(argv, "", &[("remove", 'r')]) {
        Ok(a) => a,
        Err(e) => {
            err("userdel", &e);
            return EXIT_USAGE;
        }
    };
    if args.args.len() != 1 {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    if let Err(rc) = require_root("userdel") {
        return rc;
    }
    let name = args.args[0].clone();
    let mut db = match open_db("userdel") {
        Ok(db) => db,
        Err(rc) => return rc,
    };
    let removed = match db.remove_user(&name) {
        Ok(r) => r,
        Err(e) => {
            err("userdel", &e);
            return 1;
        }
    };
    if let Err(rc) = save_db("userdel", &db) {
        return rc;
    }
    if args.has('r') {
        let home = removed.home;
        // Safety: only remove homes under /home (never /, /root, or
        // a system path the user pointed elsewhere).
        if home == Path::new("/") || !home.starts_with("/home/") {
            err(
                "userdel",
                &format!("refusing to remove home {}", home.display()),
            );
            return 1;
        }
        let fs_home = fs_path(&db_root(), &home);
        if fs_home.exists() {
            if let Err(e) = fs::remove_dir_all(&fs_home) {
                err("userdel", &format!("cannot remove {}: {e}", home.display()));
                return 1;
            }
        }
    }
    audit_account(
        "account.userdel",
        &name,
        if args.has('r') { "home removed" } else { "" },
    );
    0
}

/// `groupadd [-g GID] [-r] NAME`
pub fn groupadd(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: groupadd [-g GID] [-r] NAME";
    let args = match parse_args(argv, "g:", &[("gid", 'g'), ("system", 'r')]) {
        Ok(a) => a,
        Err(e) => {
            err("groupadd", &e);
            return EXIT_USAGE;
        }
    };
    if args.args.len() != 1 {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    if let Err(rc) = require_root("groupadd") {
        return rc;
    }
    let gid = match args.val('g') {
        Some(g) => match parse_uid(g) {
            Ok(gid) => Some(gid),
            Err(e) => {
                err("groupadd", &e);
                return EXIT_USAGE;
            }
        },
        None => None,
    };
    let mut db = match open_db("groupadd") {
        Ok(db) => db,
        Err(rc) => return rc,
    };
    if let Err(e) = db.add_group(&NewGroup {
        name: args.args[0].clone(),
        gid,
        system: args.has('r'),
    }) {
        err("groupadd", &e);
        return 1;
    }
    match save_db("groupadd", &db) {
        Ok(()) => {
            audit_account("account.groupadd", &args.args[0], "");
            0
        }
        Err(rc) => rc,
    }
}

/// `groupmod [-n NEWNAME] [-g GID] NAME`
pub fn groupmod(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: groupmod [-n NEWNAME] [-g GID] NAME";
    let args = match parse_args(argv, "n:g:", &[("new-name", 'n'), ("gid", 'g')]) {
        Ok(a) => a,
        Err(e) => {
            err("groupmod", &e);
            return EXIT_USAGE;
        }
    };
    if args.args.len() != 1 {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    if let Err(rc) = require_root("groupmod") {
        return rc;
    }
    let name = args.args[0].clone();
    let mut db = match open_db("groupmod") {
        Ok(db) => db,
        Err(rc) => return rc,
    };
    if let Some(new_name) = args.val('n') {
        if let Err(e) = db.rename_group(&name, new_name) {
            err("groupmod", &e);
            return 1;
        }
    }
    let cur = args.val('n').unwrap_or(&name).to_string();
    if let Some(g) = args.val('g') {
        let gid = match parse_uid(g) {
            Ok(gid) => gid,
            Err(e) => {
                err("groupmod", &e);
                return EXIT_USAGE;
            }
        };
        if db.group.iter().any(|x| x.gid == gid && x.name != cur) {
            err("groupmod", &format!("gid {gid} is already in use"));
            return 1;
        }
        // Primary-group users keep working: their passwd gid moves too.
        let old_gid = db.find_group(&cur).unwrap().gid;
        for e in db.passwd.iter_mut() {
            if e.gid == old_gid {
                e.gid = gid;
            }
        }
        db.find_group_mut(&cur).unwrap().gid = gid;
    }
    match save_db("groupmod", &db) {
        Ok(()) => {
            let subject = args.val('n').unwrap_or(&name).to_string();
            audit_account("account.groupmod", &subject, "");
            0
        }
        Err(rc) => rc,
    }
}

/// `groupdel NAME`
pub fn groupdel(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: groupdel NAME";
    let args = match parse_args(argv, "", &[]) {
        Ok(a) => a,
        Err(e) => {
            err("groupdel", &e);
            return EXIT_USAGE;
        }
    };
    if args.args.len() != 1 {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    if let Err(rc) = require_root("groupdel") {
        return rc;
    }
    let mut db = match open_db("groupdel") {
        Ok(db) => db,
        Err(rc) => return rc,
    };
    if let Err(e) = db.remove_group(&args.args[0]) {
        err("groupdel", &e);
        return 1;
    }
    match save_db("groupdel", &db) {
        Ok(()) => {
            audit_account("account.groupdel", &args.args[0], "");
            0
        }
        Err(rc) => rc,
    }
}

/// `passwd [-l|-u|-d|-S] [NAME]`
pub fn passwd(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: passwd [-l|-u|-d|-S] [NAME]";
    let args = match parse_args(
        argv,
        "",
        &[
            ("lock", 'l'),
            ("unlock", 'u'),
            ("delete", 'd'),
            ("status", 'S'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("passwd", &e);
            return EXIT_USAGE;
        }
    };
    let modes =
        args.has('l') as u8 + args.has('u') as u8 + args.has('d') as u8 + args.has('S') as u8;
    if modes > 1 {
        err("passwd", "only one of -l, -u, -d, -S may be given");
        return EXIT_USAGE;
    }
    if args.args.len() > 1 {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    let mut db = match open_db("passwd") {
        Ok(db) => db,
        Err(rc) => return rc,
    };
    // Subject: named user, or the current user.
    let target: String = match args.args.first() {
        Some(n) => n.clone(),
        None => {
            let uid = sys::ruid();
            match db.passwd.iter().find(|e| e.uid == uid) {
                Some(e) => e.name.clone(),
                None => {
                    err("passwd", &format!("unknown uid {uid}"));
                    return 1;
                }
            }
        }
    };
    let Some(entry) = db.find_user(&target).cloned() else {
        err("passwd", &format!("no such user '{target}'"));
        return 1;
    };
    let is_root = sys::euid() == 0;
    let is_self = sys::ruid() == entry.uid;
    if args.has('S') {
        let s = db
            .find_shadow(&target)
            .cloned()
            .unwrap_or(dracaccount::ShadowEntry {
                name: target.clone(),
                hash: String::new(),
                lastchg: None,
                min: None,
                max: None,
                warn: None,
                inactive: None,
                expire: None,
                flag: String::new(),
            });
        let status = if s.hash.is_empty() {
            "NP"
        } else if dracaccount::is_locked(&s.hash) {
            "L"
        } else {
            "P"
        };
        let num = |v: Option<u64>| v.map(|x| x.to_string()).unwrap_or_default();
        println!(
            "{} {} {} {} {} {}",
            target,
            status,
            num(s.lastchg),
            num(s.min),
            num(s.max),
            num(s.warn)
        );
        return 0;
    }
    if args.has('l') || args.has('u') || args.has('d') {
        if !is_root {
            err("passwd", "only root may lock, unlock or delete a password");
            return 1;
        }
        let r = if args.has('l') {
            db.lock_account(&target)
        } else if args.has('u') {
            db.unlock_account(&target)
        } else {
            db.set_password(&target, "")
        };
        if let Err(e) = r {
            err("passwd", &e);
            return 1;
        }
        let detail = if args.has('l') {
            "lock"
        } else if args.has('u') {
            "unlock"
        } else {
            "delete"
        };
        return match save_db("passwd", &db) {
            Ok(()) => {
                audit_account("account.passwd", &target, detail);
                0
            }
            Err(rc) => rc,
        };
    }
    // Change the password through the dracpam `passwd` service
    // (Phase 7 M2): the auth facility proves the current password
    // for a non-root self-change, and the password facility checks
    // policy (minlen= from /etc/dracpam.conf) and writes the new
    // hash. dracpam opens the account database itself (and holds its
    // lock), so drop ours first.
    if !is_self && !is_root {
        err("passwd", "you may only change your own password");
        return 1;
    }
    let mut old: Option<String> = None;
    if !is_root {
        // Passwordless account: no current password to check.
        let passwordless = db
            .find_shadow(&target)
            .map(|s| s.hash.is_empty())
            .unwrap_or(false);
        if !passwordless {
            match sys::read_password_tty("Current password: ") {
                Some(p) => old = Some(p),
                None => {
                    err("passwd", "no controlling terminal");
                    return 1;
                }
            }
        }
    }
    drop(db);
    let Some(mut new1) = sys::read_password_tty("New password: ") else {
        if let Some(mut o) = old {
            sys::zeroize_string(&mut o);
        }
        err("passwd", "no controlling terminal");
        return 1;
    };
    let Some(mut new2) = sys::read_password_tty("Retype new password: ") else {
        sys::zeroize_string(&mut new1);
        if let Some(mut o) = old {
            sys::zeroize_string(&mut o);
        }
        err("passwd", "no controlling terminal");
        return 1;
    };
    if new1 != new2 {
        sys::zeroize_string(&mut new1);
        sys::zeroize_string(&mut new2);
        if let Some(mut o) = old {
            sys::zeroize_string(&mut o);
        }
        err("passwd", "passwords do not match");
        return 1;
    }
    let pam = match dracpam::Pam::open(&db_root()) {
        Ok(p) => p,
        Err(e) => {
            sys::zeroize_string(&mut new1);
            sys::zeroize_string(&mut new2);
            if let Some(mut o) = old {
                sys::zeroize_string(&mut o);
            }
            err("passwd", &e);
            return 1;
        }
    };
    let r = pam.change_password("passwd", &target, old.as_deref(), &new1);
    sys::zeroize_string(&mut new1);
    sys::zeroize_string(&mut new2);
    if let Some(mut o) = old {
        sys::zeroize_string(&mut o);
    }
    match r {
        Ok(()) => {
            audit_account("account.passwd", &target, "change");
            0
        }
        Err(e) => {
            err("passwd", &e);
            1
        }
    }
}

/// `shred [-n PASSES] [-z] [-u] [-v] FILE...` — secure erase: overwrite
/// a regular file with random bytes (`-n` passes, default 3), a final
/// zero pass with `-z`, then unlink with `-u` (renaming first so the
/// directory entry is gone even if the unlink is interrupted).
pub fn shred(argv: &[String]) -> i32 {
    const USAGE: &str = "Usage: shred [-n PASSES] [-z] [-u] [-v] FILE...";
    let args = match parse_args(
        argv,
        "n:",
        &[
            ("iterations", 'n'),
            ("zero", 'z'),
            ("remove", 'u'),
            ("verbose", 'v'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err("shred", &e);
            return EXIT_USAGE;
        }
    };
    if args.args.is_empty() {
        eprintln!("{USAGE}");
        return EXIT_USAGE;
    }
    let passes: usize = match args.val('n') {
        Some(n) => match n.parse::<usize>() {
            Ok(p) if p >= 1 => p,
            _ => {
                err("shred", &format!("invalid pass count '{n}'"));
                return EXIT_USAGE;
            }
        },
        None => 3,
    };
    let verbose = args.has('v');
    let mut rc = 0;
    for file in &args.args {
        if let Err(e) = shred_one(file, passes, args.has('z'), args.has('u'), verbose) {
            err("shred", &e);
            rc = 1;
        }
    }
    rc
}

fn shred_one(
    path: &str,
    passes: usize,
    zero: bool,
    remove: bool,
    verbose: bool,
) -> Result<(), String> {
    let p = Path::new(path);
    let meta = fs::symlink_metadata(p).map_err(|e| format!("{path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{path}: not a regular file"));
    }
    let size = meta.len();
    let mut f = fs::OpenOptions::new()
        .write(true)
        .open(p)
        .map_err(|e| format!("{path}: {e}"))?;
    let mut rng =
        fs::File::open("/dev/urandom").map_err(|e| format!("cannot open /dev/urandom: {e}"))?;
    let mut chunk = vec![0u8; 65536];
    for pass in 0..passes {
        let last = pass + 1 == passes;
        f.seek(std::io::SeekFrom::Start(0))
            .map_err(|e| format!("{path}: {e}"))?;
        let mut left = size;
        while left > 0 {
            let n = left.min(chunk.len() as u64) as usize;
            if last && zero {
                chunk[..n].fill(0);
            } else {
                rng.read_exact(&mut chunk[..n])
                    .map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
            }
            f.write_all(&chunk[..n])
                .map_err(|e| format!("{path}: {e}"))?;
            left -= n as u64;
        }
        f.sync_all().map_err(|e| format!("{path}: {e}"))?;
        if verbose {
            println!("shred: {path}: pass {}/{} complete", pass + 1, passes);
        }
    }
    drop(f);
    if remove {
        // Rename to a random name first, then unlink.
        let parent = p.parent().unwrap_or(Path::new("."));
        let random: String = {
            let mut bytes = [0u8; 8];
            let mut r = fs::File::open("/dev/urandom")
                .map_err(|e| format!("cannot open /dev/urandom: {e}"))?;
            r.read_exact(&mut bytes)
                .map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
            bytes.iter().map(|b| format!("{b:02x}")).collect()
        };
        let tmp = parent.join(format!(".shred-{random}"));
        fs::rename(p, &tmp).map_err(|e| format!("{path}: {e}"))?;
        fs::remove_file(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        if verbose {
            println!("shred: {path}: removed");
        }
    }
    Ok(())
}
