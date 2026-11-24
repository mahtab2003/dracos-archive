//! dracsh integration tests: run the built binary with `-c` and
//! assert stdout/stderr/exit code.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn dracsh() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_dracsh"))
}

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dracsh-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_c(cmd: &str, cwd: &PathBuf) -> Output {
    Command::new(dracsh())
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("failed to run dracsh")
}

fn run_args(args: &[&str], cwd: &PathBuf) -> Output {
    Command::new(dracsh())
        .args(args)
        .current_dir(cwd)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("failed to run dracsh")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn echo_and_status() {
    let dir = tmpdir("echo");
    let o = run_c("echo hello", &dir);
    assert!(o.status.success());
    assert_eq!(out(&o), "hello\n");

    let o = run_c("false; echo $?", &dir);
    assert_eq!(out(&o), "1\n");
    let o = run_c("true && echo yes || echo no", &dir);
    assert_eq!(out(&o), "yes\n");
    let o = run_c("false && echo yes || echo no", &dir);
    assert_eq!(out(&o), "no\n");
    let o = run_c("! false; echo $?", &dir);
    assert_eq!(out(&o), "0\n");
}

#[test]
fn pipelines_and_redirects() {
    let dir = tmpdir("pipe");
    let o = run_c("echo hi | cat", &dir);
    assert_eq!(out(&o), "hi\n");
    let o = run_c("echo one | cat | cat", &dir);
    assert_eq!(out(&o), "one\n");

    let o = run_c("echo x > f.txt; cat f.txt", &dir);
    assert_eq!(out(&o), "x\n");
    let o = run_c("echo a >> f.txt; echo b >> f.txt; cat f.txt", &dir);
    assert_eq!(out(&o), "x\na\nb\n");
    let o = run_c("echo err 2>e.txt; cat e.txt; echo ok", &dir);
    assert_eq!(out(&o), "err\nok\n");

    // stderr redirect of a failing command.
    let o = run_c("nosuchcmd123 2>err2.txt; echo rc=$?; cat err2.txt", &dir);
    assert!(o.status.success());
    assert!(out(&o).starts_with("rc=127\n"));
    assert!(out(&o).contains("command not found"));
}

#[test]
fn variables_quoting_and_expansion() {
    let dir = tmpdir("vars");
    let o = run_c("FOO=bar; echo $FOO", &dir);
    assert_eq!(out(&o), "bar\n");
    let o = run_c("FOO='a b'; echo \"$FOO\"; echo $FOO", &dir);
    assert_eq!(out(&o), "a b\na b\n");
    let o = run_c("echo \"a b\" 'c d'", &dir);
    assert_eq!(out(&o), "a b c d\n");
    let o = run_c(
        "FOO=hello; echo ${FOO#h*}; echo ${FOO%l*}; echo ${#FOO}",
        &dir,
    );
    assert_eq!(out(&o), "ello\nhel\n5\n");
    let o = run_c("echo ${UNSET:-def}; echo ${UNSET-def}", &dir);
    assert_eq!(out(&o), "def\ndef\n");
    // Set-but-empty: `-` (no colon) keeps the empty value.
    let o = run_c("EMPTY=; echo \"[${EMPTY-def}]\"", &dir);
    assert_eq!(out(&o), "[]\n");
    let o = run_c("echo $((2+3*4)); echo $((10/3)); echo $((1<<4))", &dir);
    assert_eq!(out(&o), "14\n3\n16\n");
    let o = run_c("echo $(echo inner); echo `echo back`", &dir);
    assert_eq!(out(&o), "inner\nback\n");
    let o = run_c("echo ~", &dir);
    assert_eq!(out(&o).trim(), std::env::var("HOME").unwrap());
}

#[test]
fn globbing() {
    let dir = tmpdir("glob");
    fs::write(dir.join("a1.txt"), b"x").unwrap();
    fs::write(dir.join("a2.txt"), b"x").unwrap();
    fs::write(dir.join("b.md"), b"x").unwrap();
    let o = run_c("echo *.txt", &dir);
    assert_eq!(out(&o), "a1.txt a2.txt\n");
    let o = run_c("echo [ab]*.txt", &dir);
    assert_eq!(out(&o), "a1.txt a2.txt\n");
    let o = run_c("echo *.zzz", &dir);
    assert_eq!(out(&o), "*.zzz\n"); // no match: left literal
}

#[test]
fn subshell_group_and_assignments() {
    let dir = tmpdir("sub");
    let o = run_c("(echo sub); echo outer", &dir);
    assert_eq!(out(&o), "sub\nouter\n");
    let o = run_c("{ echo grp; }", &dir);
    assert_eq!(out(&o), "grp\n");
    let o = run_c("X=outer; (X=inner; echo $X); echo $X", &dir);
    assert_eq!(out(&o), "inner\nouter\n");
    let o = run_c("X=outer; { X=inner; echo $X; }; echo $X", &dir);
    assert_eq!(out(&o), "inner\ninner\n");
    // Assignment scoped to one command.
    let o = run_c("FOO=bar env | grep FOO", &dir);
    assert!(out(&o).contains("FOO=bar"));
    let o = run_c("FOO=bar env | grep FOO; echo \"after:$FOO\"", &dir);
    assert!(out(&o).contains("after:"));
}

#[test]
fn test_builtin_and_brackets() {
    let dir = tmpdir("test");
    fs::write(dir.join("somefile"), b"x").unwrap();
    let o = run_c("test -f somefile && echo yes", &dir);
    assert_eq!(out(&o), "yes\n");
    let o = run_c(
        "[ -d . ] && echo yes; [ 1 -gt 2 ] && echo no || echo gt-ok",
        &dir,
    );
    assert_eq!(out(&o), "yes\ngt-ok\n");
    let o = run_c("test 'a' = 'a' && echo eq", &dir);
    assert_eq!(out(&o), "eq\n");
    let o = run_c("test 3 -gt 2 -a 2 -gt 1 && echo and-ok", &dir);
    assert_eq!(out(&o), "and-ok\n");
}

#[test]
fn cd_pwd_export_env() {
    let dir = tmpdir("cd");
    let o = run_c("cd /tmp && pwd", &dir);
    assert_eq!(out(&o), "/tmp\n");
    let o = run_c("export MYVAR=hello; env | grep MYVAR", &dir);
    assert!(out(&o).contains("MYVAR=hello"));
    let o = run_c("MYVAR=hello; env | grep MYVAR; echo done", &dir);
    // Not exported: must not appear in env output.
    assert!(!out(&o).contains("MYVAR=hello"));
    assert!(out(&o).contains("done"));
}

#[test]
fn background_jobs_and_wait() {
    let dir = tmpdir("jobs");
    let o = run_c("sleep 0.2 & echo bg; wait; echo done", &dir);
    assert!(out(&o).contains("bg\n"));
    assert!(out(&o).contains("done\n"));
    // Like bash, the "[n] pid" announcement goes to stderr.
    assert!(err(&o).contains("[1]"));
    let o = run_c("sleep 0.3 & jobs; wait", &dir);
    assert!(out(&o).contains("Running"));
}

#[test]
fn read_and_group_pipeline() {
    let dir = tmpdir("read");
    let o = run_c("echo abc | { read V; echo got:$V; }", &dir);
    assert_eq!(out(&o), "got:abc\n");
}

#[test]
fn printf_umask_type() {
    let dir = tmpdir("misc");
    let o = run_c("printf '%s=%d\\n' x 42", &dir);
    assert_eq!(out(&o), "x=42\n");
    let o = run_c("umask 022; umask", &dir);
    assert_eq!(out(&o), "0022\n");
    let o = run_c("type cd; type ls; type nosuchthing123", &dir);
    assert!(out(&o).contains("cd is a shell builtin"));
    assert!(out(&o).contains("ls is /"));
    assert!(!o.status.success());
}

#[test]
fn script_args_and_positionals() {
    let dir = tmpdir("script");
    let script = dir.join("s.sh");
    fs::write(
        &script,
        "echo \"n=$# zero=$0 one=$1 two=$2\"\nshift\necho \"after shift: $1\"\n",
    )
    .unwrap();
    let o = run_args(&["s.sh", "a", "b c"], &dir);
    assert!(o.status.success(), "stderr: {}", err(&o));
    assert_eq!(out(&o), "n=2 zero=s.sh one=a two=b c\nafter shift: b c\n");
}

#[test]
fn unknown_command_and_syntax_error() {
    let dir = tmpdir("errs");
    let o = run_c("nosuchcmd123", &dir);
    assert_eq!(o.status.code(), Some(127));
    assert!(err(&o).contains("command not found"));
    let o = run_c("echo |", &dir);
    assert!(!o.status.success());
    let o = run_c("exit 3", &dir);
    assert_eq!(o.status.code(), Some(3));
}

#[test]
fn eval_and_source() {
    let dir = tmpdir("eval");
    let script = dir.join("defs.sh");
    fs::write(&script, "SOURCED=yes\n").unwrap();
    let o = run_c(
        "eval 'EVALED=ok'; echo $EVALED; source defs.sh; echo $SOURCED",
        &dir,
    );
    assert_eq!(out(&o), "ok\nyes\n");
}
