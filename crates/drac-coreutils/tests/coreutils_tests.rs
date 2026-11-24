//! Integration tests for drac-coreutils: run the built multicall binary
//! with the applet name as the first argument and assert stdout/stderr/
//! exit code, plus real file operations in a scratch directory.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_drac-coreutils"))
}

fn run_in(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run drac-coreutils")
}

fn run(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("run drac-coreutils")
}

fn run_stdin(args: &[&str], input: &[u8]) -> Output {
    use std::io::Write;
    let mut child = Command::new(bin())
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn drac-coreutils");
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().expect("wait")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("drac-coreutils-test-{name}"));
    let _ = fs::remove_dir_all(&dir);
    if dir.exists() {
        // A previous run may have left restrictive modes (e.g. the
        // chmod test's `-R 600` on its own scratch dir); without +x
        // the tree cannot be unlinked, so restore traversal first.
        fix_perms(&dir);
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Recursively restore traversal permissions so a leftover scratch
/// tree (possibly chmod'ed restrictive by an earlier test) can be
/// removed: 755 on every directory before descending into it.
fn fix_perms(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).is_err() {
        return;
    }
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            fix_perms(&e.path());
        }
    }
}

#[test]
fn cat_numbers_and_squeezes() {
    let o = run_stdin(&["cat", "-n"], b"a\n\n\nb\n");
    assert!(o.status.success());
    assert_eq!(out(&o), "     1\ta\n     2\t\n     3\t\n     4\tb\n");
    let o = run_stdin(&["cat", "-s"], b"a\n\n\nb\n");
    assert_eq!(out(&o), "a\n\nb\n");
    let o = run_stdin(&["cat", "-E"], b"a\n");
    assert_eq!(out(&o), "a$\n");
    let o = run_stdin(&["cat", "-T"], b"a\tb\n");
    assert_eq!(out(&o), "a^Ib\n");
}

#[test]
fn head_tail_wc() {
    let input = b"1\n2\n3\n4\n5\n";
    assert_eq!(out(&run_stdin(&["head", "-n", "2"], input)), "1\n2\n");
    assert_eq!(out(&run_stdin(&["tail", "-n", "2"], input)), "4\n5\n");
    assert_eq!(out(&run_stdin(&["head", "-n", "-2"], input)), "1\n2\n3\n");
    assert_eq!(out(&run_stdin(&["tail", "-n", "+3"], input)), "3\n4\n5\n");
    assert_eq!(out(&run_stdin(&["wc", "-l"], input)), "      5\n");
    let o = run_stdin(&["wc"], input);
    assert_eq!(out(&o), "      5      5     10\n");
}

#[test]
fn sort_numeric_unique_and_keys() {
    let o = run_stdin(&["sort", "-n"], b"10\n2\n1\n");
    assert_eq!(out(&o), "1\n2\n10\n");
    let o = run_stdin(&["sort", "-u"], b"b\na\nb\n");
    assert_eq!(out(&o), "a\nb\n");
    let o = run_stdin(&["sort", "-t", ":", "-k", "2n"], b"a:10\nb:2\n");
    assert_eq!(out(&o), "b:2\na:10\n");
    let o = run_stdin(&["sort", "-c"], b"b\na\n");
    assert!(!o.status.success());
}

#[test]
fn uniq_counts_and_filters() {
    let o = run_stdin(&["uniq", "-c"], b"a\na\nb\n");
    assert_eq!(out(&o), "      2 a\n      1 b\n");
    let o = run_stdin(&["uniq", "-d"], b"a\na\nb\n");
    assert_eq!(out(&o), "a\n");
    let o = run_stdin(&["uniq", "-u"], b"a\na\nb\n");
    assert_eq!(out(&o), "b\n");
}

#[test]
fn cut_fields_and_chars() {
    let o = run_stdin(&["cut", "-d", ":", "-f", "2"], b"a:b:c\n");
    assert_eq!(out(&o), "b\n");
    let o = run_stdin(&["cut", "-d", ":", "-f", "1,3"], b"a:b:c\n");
    assert_eq!(out(&o), "a:c\n");
    let o = run_stdin(&["cut", "-c", "2-3"], b"abcd\n");
    assert_eq!(out(&o), "bc\n");
    let o = run_stdin(&["cut", "-d", ":", "-f", "2", "-s"], b"nodelim\n");
    assert_eq!(out(&o), "");
    // --complement is GNU-only (this busybox build has no such option).
    let o = run_stdin(&["cut", "-d", ":", "-f", "2", "--complement"], b"a:b:c\n");
    assert_eq!(out(&o), "a:c\n");
}

#[test]
fn tr_translate_delete_squeeze() {
    let o = run_stdin(&["tr", "a-z", "A-Z"], b"hello\n");
    assert_eq!(out(&o), "HELLO\n");
    let o = run_stdin(&["tr", "-d", "0-9"], b"a1b2\n");
    assert_eq!(out(&o), "ab\n");
    let o = run_stdin(&["tr", "-s", " "], b"a  b   c\n");
    assert_eq!(out(&o), "a b c\n");
    let o = run_stdin(&["tr", "-c", "-d", "a-z\\n"], b"ab1!\n");
    assert_eq!(out(&o), "ab\n");
}

#[test]
fn grep_modes() {
    let input = b"foo bar\nFOO baz\nqux\n";
    let o = run_stdin(&["grep", "foo"], input);
    assert_eq!(out(&o), "foo bar\n");
    let o = run_stdin(&["grep", "-i", "foo"], input);
    assert_eq!(out(&o), "foo bar\nFOO baz\n");
    let o = run_stdin(&["grep", "-v", "foo"], input);
    assert_eq!(out(&o), "FOO baz\nqux\n");
    let o = run_stdin(&["grep", "-c", "foo"], input);
    assert_eq!(out(&o), "1\n");
    let o = run_stdin(&["grep", "-n", "qux"], input);
    assert_eq!(out(&o), "3:qux\n");
    let o = run_stdin(&["grep", "-F", "o b"], input);
    assert_eq!(out(&o), "foo bar\n");
    let o = run_stdin(&["grep", "-x", "qux"], input);
    assert_eq!(out(&o), "qux\n");
    let o = run_stdin(&["grep", "zzz"], input);
    assert!(!o.status.success());
    assert_eq!(o.status.code(), Some(1));
    let o = run_stdin(&["grep", "-q", "foo"], input);
    assert!(o.status.success());
    assert_eq!(out(&o), "");
}

#[test]
fn basename_dirname() {
    assert_eq!(out(&run(&["basename", "/a/b/c.txt"])), "c.txt\n");
    assert_eq!(out(&run(&["basename", "/a/b/c.txt", ".txt"])), "c\n");
    assert_eq!(out(&run(&["basename", "-a", "/a/x", "/b/y"])), "x\ny\n");
    assert_eq!(out(&run(&["dirname", "/a/b/c"])), "/a/b\n");
    assert_eq!(out(&run(&["dirname", "foo"])), ".\n");
    assert_eq!(out(&run(&["dirname", "/"])), "/\n");
}

#[test]
fn seq_forms() {
    assert_eq!(out(&run(&["seq", "3"])), "1\n2\n3\n");
    assert_eq!(out(&run(&["seq", "2", "2", "6"])), "2\n4\n6\n");
    assert_eq!(out(&run(&["seq", "-s", ",", "3"])), "1,2,3\n");
    assert_eq!(out(&run(&["seq", "-w", "8", "10"])), "08\n09\n10\n");
    assert_eq!(out(&run(&["seq", "0.5", "0.5", "1.5"])), "0.5\n1.0\n1.5\n");
    // -f is GNU-only (this busybox build has no such option).
    assert_eq!(out(&run(&["seq", "-f", "%.2f", "1", "2"])), "1.00\n2.00\n");
}

#[test]
fn env_printenv_sleep_yes() {
    let o = run(&["printenv", "PATH"]);
    assert!(o.status.success());
    assert!(!out(&o).is_empty());
    let o = run(&["printenv", "DRAC_NO_SUCH_VAR_XYZ"]);
    assert_eq!(o.status.code(), Some(1));
    let o = run(&["env", "FOO=bar42", "printenv", "FOO"]);
    assert_eq!(out(&o), "bar42\n");
    let o = run(&["sleep", "0"]);
    assert!(o.status.success());
    // `yes` is covered by yes_stops_on_broken_pipe (it runs forever).
}

#[test]
fn yes_stops_on_broken_pipe() {
    use std::io::Read;
    let mut child = Command::new(bin())
        .args(["yes"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut buf = [0u8; 100];
    child.stdout.take().unwrap().read_exact(&mut buf).unwrap();
    drop(child.stdout.take());
    let status = child.wait().unwrap();
    assert!(status.success());
}

#[test]
fn file_ops_roundtrip() {
    let dir = scratch("files");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"hello\n").unwrap();
    let o = run(&["cp", a.to_str().unwrap(), b.to_str().unwrap()]);
    assert!(
        o.status.success(),
        "cp: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(fs::read_to_string(&b).unwrap(), "hello\n");
    let o = run(&[
        "mv",
        b.to_str().unwrap(),
        dir.join("c.txt").to_str().unwrap(),
    ]);
    assert!(o.status.success());
    assert!(!b.exists());
    let o = run(&["ln", "-s", "c.txt", dir.join("link").to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(
        fs::read_link(dir.join("link")).unwrap().to_str().unwrap(),
        "c.txt"
    );
    let o = run(&["rm", dir.join("c.txt").to_str().unwrap()]);
    assert!(o.status.success());
    assert!(!dir.join("c.txt").exists());
    let sub = dir.join("sub").join("deep");
    let o = run(&["mkdir", "-p", sub.to_str().unwrap()]);
    assert!(o.status.success());
    assert!(sub.is_dir());
    let o = run(&["rmdir", sub.to_str().unwrap()]);
    assert!(o.status.success());
    assert!(!sub.exists());
    // rmdir -p with a relative operand: removes the chain, stops at
    // the operand's top component (like GNU — it does not climb into
    // the parent of the operand).
    let o = run_in(&dir, &["mkdir", "-p", "tree/a/b"]);
    assert!(o.status.success());
    let o = run_in(&dir, &["rmdir", "-p", "tree/a/b"]);
    assert!(
        o.status.success(),
        "rmdir -p: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!dir.join("tree").exists());
    let t = dir.join("t.txt");
    let o = run(&["touch", t.to_str().unwrap()]);
    assert!(o.status.success());
    assert!(t.exists());
    let o = run(&["touch", "-d", "@0", t.to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(t.metadata().unwrap().mtime(), 0);
}

#[test]
fn ls_lists_and_longs() {
    let dir = scratch("ls");
    fs::write(dir.join("b.txt"), b"x").unwrap();
    fs::write(dir.join("a.txt"), b"yy").unwrap();
    fs::create_dir(dir.join("sub")).unwrap();
    let o = run(&["ls", dir.to_str().unwrap()]);
    assert_eq!(out(&o), "a.txt\nb.txt\nsub\n");
    let o = run(&["ls", "-l", dir.join("a.txt").to_str().unwrap()]);
    assert!(o.status.success());
    assert!(out(&o).contains("a.txt"));
    assert!(out(&o).contains(" 2 "));
    // -S on files only (a directory's size is filesystem-dependent).
    let dir2 = scratch("ls-sort");
    fs::write(dir2.join("b.txt"), b"x").unwrap();
    fs::write(dir2.join("a.txt"), b"yy").unwrap();
    let o = run(&["ls", "-S", dir2.to_str().unwrap()]);
    assert_eq!(out(&o), "a.txt\nb.txt\n");
}

#[test]
fn tee_writes_file_and_stdout() {
    let dir = scratch("tee");
    let f = dir.join("out.txt");
    let o = run_stdin(&["tee", f.to_str().unwrap()], b"data\n");
    assert_eq!(out(&o), "data\n");
    assert_eq!(fs::read_to_string(&f).unwrap(), "data\n");
}

#[test]
fn unknown_applet_fails() {
    let o = run(&["nosuchapplet"]);
    assert_eq!(o.status.code(), Some(2));
}

// ---------------------------------------------------------- Phase 3 M3b ---

fn run_env(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(bin());
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("run drac-coreutils")
}

#[test]
fn uname_fields() {
    let o = run(&["uname", "-s"]);
    assert_eq!(out(&o), "Linux\n");
    let o = run(&["uname", "-o"]);
    assert_eq!(out(&o), "GNU/Linux\n");
    let o = run(&["uname", "-p"]);
    assert_eq!(out(&o), "unknown\n");
    let o = run(&["uname", "-a"]);
    assert!(out(&o).starts_with("Linux "));
    assert!(out(&o).ends_with("GNU/Linux\n"));
}

#[test]
fn hostname_prints() {
    let o = run(&["hostname"]);
    let full = out(&o);
    assert!(!full.trim().is_empty());
    let short = full.trim().split('.').next().unwrap();
    let o = run(&["hostname", "-s"]);
    assert_eq!(out(&o).trim(), short);
}

#[test]
fn id_basics() {
    let o = run(&["id", "-u"]);
    assert!(o.status.success());
    assert!(out(&o).trim().parse::<u32>().is_ok());
    let o = run(&["id"]);
    assert!(out(&o).starts_with("uid="));
    assert!(out(&o).contains(" gid="));
    let o = run(&["id", "nosuchuser123"]);
    assert_eq!(o.status.code(), Some(1));
    let o = run(&["id", "-n"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn date_formats_and_parse() {
    let o = run_env(&["date", "-d", "@0", "+%Y"], &[("TZ", "UTC")]);
    assert_eq!(out(&o), "1970\n");
    let o = run_env(
        &["date", "-d", "2026-01-02 03:04:05", "+%s"],
        &[("TZ", "UTC")],
    );
    assert_eq!(out(&o), "1767323045\n");
    let o = run_env(&["date", "-d", "2026-01-02", "+%Y-%m-%d"], &[("TZ", "UTC")]);
    assert_eq!(out(&o), "2026-01-02\n");
    let o = run_env(&["date", "-R", "-d", "@0"], &[("TZ", "UTC")]);
    assert_eq!(out(&o), "Thu, 01 Jan 1970 00:00:00 +0000\n");
    let o = run(&["date", "-d", "tomorrow"]);
    assert_eq!(o.status.code(), Some(1));
    let o = run(&["date", "-d", "2026-13-01"]);
    assert_eq!(o.status.code(), Some(1));
    let o = run_env(&["date", "+%Y"], &[("TZ", "UTC")]);
    assert_eq!(out(&o).trim().len(), 4);
}

#[test]
fn chmod_octal_symbolic_reference() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("chmod");
    let f = dir.join("f.txt");
    fs::write(&f, b"x").unwrap();
    let name = f.to_str().unwrap();
    let o = run(&["chmod", "644", name]);
    assert!(o.status.success());
    assert_eq!(
        fs::metadata(&f).unwrap().permissions().mode() & 0o7777,
        0o644
    );
    let o = run(&["chmod", "u+x,g-w", name]);
    assert!(o.status.success());
    assert_eq!(
        fs::metadata(&f).unwrap().permissions().mode() & 0o7777,
        0o744
    );
    let o = run(&["chmod", "a-x", name]);
    assert!(o.status.success());
    assert_eq!(
        fs::metadata(&f).unwrap().permissions().mode() & 0o7777,
        0o644
    );
    let o = run(&["chmod", "=r", name]);
    assert!(o.status.success());
    assert_eq!(
        fs::metadata(&f).unwrap().permissions().mode() & 0o7777,
        0o444
    );
    // --reference copies the mode.
    let g = dir.join("g.txt");
    fs::write(&g, b"y").unwrap();
    let o = run(&["chmod", "--reference", name, g.to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(
        fs::metadata(&g).unwrap().permissions().mode() & 0o7777,
        0o444
    );
    // -v reports the new mode even when unchanged.
    let o = run(&["chmod", "-v", "444", name]);
    assert!(out(&o).contains("changed to 0444 (r--r--r--)"));
    // Invalid mode fails before touching anything (GNU/busybox rc 1).
    let o = run(&["chmod", "u+z", name]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        fs::metadata(&f).unwrap().permissions().mode() & 0o7777,
        0o444
    );
    // Recursive: GNU/busybox chmod the directory itself first, so a
    // mode without +x stops the descent — the run reports the
    // children it cannot reach, exits 1, and leaves them untouched.
    let sub = dir.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("h.txt"), b"z").unwrap();
    // Creation modes depend on the ambient umask; record them so the
    // "untouched" assertions below hold under any umask.
    let sub_mode_before = fs::metadata(&sub).unwrap().permissions().mode() & 0o7777;
    let h_mode_before = fs::metadata(sub.join("h.txt"))
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    let o = run(&["chmod", "-R", "600", dir.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    // `-R 600` also chmods the scratch dir itself (no +x), so restore
    // traversal before stat'ing inside it.
    let o = run(&["chmod", "755", dir.to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(
        fs::metadata(sub.join("h.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        h_mode_before
    );
    assert_eq!(
        fs::metadata(&sub).unwrap().permissions().mode() & 0o7777,
        sub_mode_before
    );
    // A mode that keeps +x recurses fully.
    let o = run(&["chmod", "-R", "755", dir.to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(
        fs::metadata(sub.join("h.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o755
    );
    assert_eq!(
        fs::metadata(&sub).unwrap().permissions().mode() & 0o7777,
        0o755
    );
    let o = run(&["chmod", "644", dir.join("nope").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn df_du_free_smoke() {
    let o = run(&["df", "/"]);
    assert!(o.status.success());
    assert!(out(&o).contains("Mounted on"));
    assert!(out(&o).contains(" /"));
    let o = run(&["df", "-h", "/"]);
    assert!(out(&o).contains("Size"));
    let o = run(&["df", "-T", "/"]);
    assert!(out(&o).contains("Type"));
    let o = run(&["df", "-i", "/"]);
    assert!(out(&o).contains("Inodes"));
    let o = run(&["df", "/no-such-path-xyz"]);
    assert_eq!(o.status.code(), Some(1));

    let dir = scratch("du");
    fs::write(dir.join("a.txt"), b"hello\n").unwrap();
    let o = run(&["du", "-b", dir.join("a.txt").to_str().unwrap()]);
    assert_eq!(out(&o), format!("6\t{}\n", dir.join("a.txt").display()));
    let o = run(&["du", "-s", "--apparent-size", dir.to_str().unwrap()]);
    // `du -s` reports 1024-byte units: the dir's own apparent size
    // (its st_size, filesystem-dependent) plus the 6-byte file.
    let dir_bytes = fs::metadata(&dir).unwrap().len() + 6;
    let expect_units = dir_bytes.div_ceil(1024);
    assert_eq!(out(&o), format!("{}\t{}\n", expect_units, dir.display()));
    let o = run(&["du", "-h", dir.join("a.txt").to_str().unwrap()]);
    assert_eq!(out(&o), format!("4.0K\t{}\n", dir.join("a.txt").display()));

    let o = run(&["free"]);
    assert!(o.status.success());
    assert!(out(&o).contains("total"));
    assert!(out(&o).contains("Mem:"));
    assert!(out(&o).contains("Swap:"));
    let o = run(&["free", "-m"]);
    assert!(out(&o).contains("Mem:"));
}

#[test]
fn ps_lists_processes() {
    let o = run(&["ps"]);
    assert!(o.status.success());
    let text = out(&o);
    assert!(text.lines().next().unwrap().contains("COMMAND"));
    assert!(text.lines().count() >= 2);
    let o = run(&["ps", "-o", "pid,comm"]);
    assert!(o.status.success());
    assert!(out(&o).starts_with("PID   COMMAND\n"));
    let o = run(&["ps", "-o", "pid,pcpu"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn sync_clear_tty() {
    let o = run(&["sync"]);
    assert!(o.status.success());
    let dir = scratch("sync");
    let f = dir.join("f.txt");
    fs::write(&f, b"x").unwrap();
    let o = run(&["sync", f.to_str().unwrap()]);
    assert!(o.status.success());
    let o = run(&["sync", dir.join("nope").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let o = run(&["clear"]);
    assert_eq!(o.stdout, b"\x1b[H\x1b[J");
    // stdin is a pipe in tests: not a tty.
    let o = run_stdin(&["tty"], b"");
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(out(&o), "not a tty\n");
    let o = run_stdin(&["tty", "-s"], b"");
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).is_empty());
}

#[test]
fn mktemp_creates() {
    let dir = scratch("mktemp");
    let tmpl = dir.join("t-XXXXXX");
    let o = run(&["mktemp", tmpl.to_str().unwrap()]);
    assert!(o.status.success());
    let created = out(&o).trim().to_string();
    assert!(created.starts_with(dir.join("t-").to_str().unwrap()));
    assert!(fs::metadata(&created).is_ok());
    // -u prints without creating.
    let o = run(&["mktemp", "-u", tmpl.to_str().unwrap()]);
    let named = out(&o).trim().to_string();
    assert!(fs::metadata(&named).is_err());
    // -d makes a directory.
    let o = run(&["mktemp", "-d", dir.join("d-XXXXXX").to_str().unwrap()]);
    assert!(fs::metadata(out(&o).trim()).unwrap().is_dir());
    // No X's: EINVAL.
    let o = run(&["mktemp", dir.join("nox").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn readlink_realpath() {
    let dir = scratch("links");
    let target = dir.join("target.txt");
    fs::write(&target, b"x").unwrap();
    let link = dir.join("link.txt");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let o = run(&["readlink", link.to_str().unwrap()]);
    assert_eq!(out(&o), format!("{}\n", target.display()));
    let o = run(&["readlink", "-f", link.to_str().unwrap()]);
    assert_eq!(out(&o), format!("{}\n", target.display()));
    // Plain readlink on a non-link: silent rc 1.
    let o = run(&["readlink", target.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).is_empty());
    // realpath resolves .. and symlinks (the middle component must
    // exist — GNU and busybox both fail without it).
    fs::create_dir(dir.join("sub")).unwrap();
    let o = run(&["realpath", dir.join("sub/../link.txt").to_str().unwrap()]);
    assert_eq!(out(&o), format!("{}\n", target.display()));
    // Missing middle component fails (busybox -f semantics).
    let o = run(&["realpath", dir.join("no-dir/file").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    // -m allows missing components.
    let o = run(&["realpath", "-m", dir.join("no-dir/file").to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(out(&o), format!("{}/no-dir/file\n", dir.display()));
    // --relative-to.
    let o = run(&[
        "realpath",
        "--relative-to",
        dir.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    assert_eq!(out(&o), "target.txt\n");
}

#[test]
fn sums_and_check() {
    let o = run_stdin(&["sha256sum"], b"abc");
    assert_eq!(
        out(&o),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  -\n"
    );
    let o = run_stdin(&["md5sum"], b"abc");
    assert_eq!(out(&o), "900150983cd24fb0d6963f7d28e17f72  -\n");
    let dir = scratch("sums");
    let f = dir.join("f.txt");
    fs::write(&f, b"abc").unwrap();
    let o = run(&["sha256sum", f.to_str().unwrap()]);
    assert!(
        out(&o).starts_with("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  ")
    );
    // -c round-trip.
    let sums = dir.join("sums.txt");
    fs::write(&sums, out(&run(&["sha256sum", f.to_str().unwrap()]))).unwrap();
    let o = run(&["sha256sum", "-c", sums.to_str().unwrap()]);
    assert!(o.status.success());
    assert!(out(&o).contains(": OK"));
    // Tamper: check fails.
    fs::write(&f, b"abd").unwrap();
    let o = run(&["sha256sum", "-c", sums.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains(": FAILED"));
}

#[test]
fn grep_word_and_only_matching() {
    let o = run_stdin(&["grep", "-w", "foo"], b"foo bar foobar\n");
    assert_eq!(out(&o), "foo bar foobar\n");
    let o = run_stdin(&["grep", "-w", "bar"], b"foo bar foobar\n");
    assert_eq!(out(&o), "foo bar foobar\n");
    let o = run_stdin(&["grep", "-w", "foobar"], b"foo bar foobar\n");
    assert_eq!(out(&o), "foo bar foobar\n");
    let o = run_stdin(&["grep", "-w", "fo"], b"foo bar foobar\n");
    assert_eq!(out(&o), "");
    assert_eq!(o.status.code(), Some(1));
    let o = run_stdin(&["grep", "-o", "[0-9]*"], b"a1 b22 c333\n");
    assert_eq!(out(&o), "1\n22\n333\n");
    let o = run_stdin(&["grep", "-o", "-w", "foo"], b"foo foobar foo\n");
    assert_eq!(out(&o), "foo\nfoo\n");
    let o = run_stdin(&["grep", "-o", "-F", "bar"], b"bar bar\n");
    assert_eq!(out(&o), "bar\nbar\n");
}

#[test]
fn ls_blocks_and_basename_zero() {
    let dir = scratch("ls-s");
    fs::write(dir.join("a.txt"), b"hello\n").unwrap();
    let o = run(&["ls", "-s", dir.to_str().unwrap()]);
    assert!(out(&o).starts_with("total "));
    assert!(out(&o).contains("a.txt"));
    // Blocks column: 6-byte file on a 4K-block fs is 4 (1K) blocks.
    let line = out(&o)
        .lines()
        .find(|l| l.contains("a.txt"))
        .unwrap()
        .to_string();
    assert_eq!(line.trim_start().split_whitespace().next().unwrap(), "4");
    let o = run(&["ls", "-ls", dir.to_str().unwrap()]);
    assert!(out(&o).contains("a.txt"));
    let o = run(&["basename", "-z", "/a/b/c"]);
    assert_eq!(o.stdout, b"c\0");
}
