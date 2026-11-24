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
    fs::create_dir_all(&dir).unwrap();
    dir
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
