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

/// Like `run_c`, but with `input` written to the child's stdin.
fn run_c_stdin(cmd: &str, input: &str, cwd: &PathBuf) -> Output {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = Command::new(dracsh())
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to run dracsh");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().expect("failed to wait for dracsh")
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
    // `!` mid-command is the `test` builtin's own NOT operator, not
    // pipeline negation: `test ! -f missing` is true, `test ! -f
    // somefile` is false. Before the parser fix the `!` ended the
    // simple command and `-f` ran as a command name (negated 127,
    // so `test ! -f missing` passed vacuously). Found by the Phase 7
    // M6 QEMU boot test.
    let o = run_c("test ! -f missing && echo not-ok", &dir);
    assert_eq!(out(&o), "not-ok\n");
    let o = run_c("test ! -f somefile && echo wrong || echo right", &dir);
    assert_eq!(out(&o), "right\n");
    let o = run_c("test ! -f missing; echo $?", &dir);
    assert_eq!(out(&o), "0\n");
    let o = run_c("test ! -f somefile; echo $?", &dir);
    assert_eq!(out(&o), "1\n");
    // Pipeline negation itself is untouched.
    let o = run_c("! test -f somefile; echo $?", &dir);
    assert_eq!(out(&o), "1\n");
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

#[test]
fn control_flow_if_for_while_case() {
    let dir = tmpdir("flow");
    let o = run_c("if true; then echo yes; else echo no; fi", &dir);
    assert_eq!(out(&o), "yes\n");
    let o = run_c(
        "if false; then echo yes; elif true; then echo elif; else echo no; fi",
        &dir,
    );
    assert_eq!(out(&o), "elif\n");
    let o = run_c("if false; then echo yes; else echo no; fi", &dir);
    assert_eq!(out(&o), "no\n");
    let o = run_c(
        "x=2; if [ $x -eq 1 ]; then echo one; elif [ $x -eq 2 ]; then echo two; fi",
        &dir,
    );
    assert_eq!(out(&o), "two\n");

    let o = run_c("for i in a b c; do echo $i; done", &dir);
    assert_eq!(out(&o), "a\nb\nc\n");
    let o = run_c(
        "for i in 1 2 3 4 5; do if [ $i -eq 3 ]; then break; fi; echo $i; done; echo done",
        &dir,
    );
    assert_eq!(out(&o), "1\n2\ndone\n");
    let o = run_c(
        "for i in 1 2 3; do if [ $i -eq 2 ]; then continue; fi; echo $i; done",
        &dir,
    );
    assert_eq!(out(&o), "1\n3\n");
    let o = run_c(
        "for i in 1 2; do for j in a b; do echo $i$j; done; done",
        &dir,
    );
    assert_eq!(out(&o), "1a\n1b\n2a\n2b\n");
    // `break 2` leaves both loops.
    let o = run_c("for i in 1 2 3; do for j in a b; do if [ $j = b ]; then break 2; fi; echo $i$j; done; echo inner-done; done; echo outer-done", &dir);
    assert_eq!(out(&o), "1a\nouter-done\n");

    let o = run_c(
        "n=0; while [ $n -lt 3 ]; do n=$((n+1)); echo $n; done",
        &dir,
    );
    assert_eq!(out(&o), "1\n2\n3\n");
    let o = run_c(
        "n=0; until [ $n -ge 3 ]; do n=$((n+1)); done; echo $n",
        &dir,
    );
    assert_eq!(out(&o), "3\n");
    let o = run_c(
        "n=0; while true; do n=$((n+1)); if [ $n -ge 2 ]; then break; fi; done; echo $n",
        &dir,
    );
    assert_eq!(out(&o), "2\n");

    let o = run_c(
        "case abc in (a*) echo a-star;; b*) echo b-star;; *) echo other;; esac",
        &dir,
    );
    assert_eq!(out(&o), "a-star\n");
    let o = run_c("case x in y|z) echo yz;; *) echo other;; esac", &dir);
    assert_eq!(out(&o), "other\n");
    let o = run_c(
        "for w in one two; do case $w in one) echo 1;; two) echo 2;; esac; done",
        &dir,
    );
    assert_eq!(out(&o), "1\n2\n");
    // `break` outside a loop is an error, not a crash.
    let o = run_c("break; echo after", &dir);
    assert!(err(&o).contains("only meaningful"));
    assert_eq!(out(&o), "after\n");
}

#[test]
fn functions_and_return() {
    let dir = tmpdir("func");
    let o = run_c("greet() { echo \"hello $1\"; }; greet world", &dir);
    assert_eq!(out(&o), "hello world\n");
    let o = run_c(
        "function f { echo in-f; return 3; echo not-reached; }; f; echo rc=$?",
        &dir,
    );
    assert_eq!(out(&o), "in-f\nrc=3\n");
    let o = run_c(
        "add() { echo $(($1 + $2)); }; add 2 3; echo \"outer: $1\"",
        &dir,
    );
    assert_eq!(out(&o), "5\nouter: \n");
    // Functions beat builtins; `command` bypasses them.
    let o = run_c(
        "echo() { printf 'fake\\n'; }; echo hi; command echo hi",
        &dir,
    );
    assert_eq!(out(&o), "fake\nhi\n");
    let o = run_c(
        "g() { echo g; }; type g; unset -f g; type g; echo rc=$?",
        &dir,
    );
    assert!(out(&o).contains("g is a function"));
    assert!(err(&o).contains("not found"));
    // A function called from a loop: `break` inside the function is
    // an error in bash (it does not cross the function boundary), so
    // the loop runs to completion.
    let o = run_c(
        "stop() { break; }; for i in 1 2 3; do stop; echo $i; done; echo done",
        &dir,
    );
    assert_eq!(out(&o), "1\n2\n3\ndone\n");
    assert!(err(&o).contains("only meaningful in a `for', `while', or `until' loop"));
    // `return` outside a function is an error.
    let o = run_c("return 1; echo after", &dir);
    assert!(err(&o).contains("can only `return'"));
    assert_eq!(out(&o), "after\n");
}

#[test]
fn test2_conditional() {
    let dir = tmpdir("test2");
    let o = run_c(
        "x=hello.txt; [[ $x == *.txt ]] && echo match || echo nomatch",
        &dir,
    );
    assert_eq!(out(&o), "match\n");
    let o = run_c(
        "x=hello.md; [[ $x == *.txt ]] && echo match || echo nomatch",
        &dir,
    );
    assert_eq!(out(&o), "nomatch\n");
    let o = run_c("[[ \"a.c\" == a.c ]] && echo yes || echo no", &dir);
    assert_eq!(out(&o), "yes\n");
    let o = run_c("[[ hello == \"hello\" ]] && echo yes || echo no", &dir);
    assert_eq!(out(&o), "yes\n");
    let o = run_c(
        "v=v1.2.3; [[ $v =~ ^v[0-9]+\\.[0-9]+ ]] && echo ver || echo nover",
        &dir,
    );
    assert_eq!(out(&o), "ver\n");
    let o = run_c("[[ -d /tmp && -f /etc/passwd ]] && echo ok", &dir);
    assert_eq!(out(&o), "ok\n");
    let o = run_c("[[ 5 -gt 3 && ! 1 -eq 2 ]] && echo ok", &dir);
    assert_eq!(out(&o), "ok\n");
    let o = run_c(
        "[[ -v HOME && -o nounset ]] && echo both || echo notboth",
        &dir,
    );
    assert_eq!(out(&o), "notboth\n");
    let o = run_c("set -u; [[ -v HOME ]] && echo yes", &dir);
    assert_eq!(out(&o), "yes\n");
    let o = run_c("[[ ( 1 -eq 1 ) ]] && echo yes", &dir);
    assert_eq!(out(&o), "yes\n");
    let o = run_c("[[ a > b ]] && echo yes || echo no", &dir);
    assert_eq!(out(&o), "no\n");
}

#[test]
fn set_options_and_braces() {
    let dir = tmpdir("opts");
    // `set -e`: a failing command exits the script.
    let o = run_c("set -e; echo before; false; echo after", &dir);
    assert_eq!(out(&o), "before\n");
    // ...but not when the failure is tested.
    let o = run_c("set -e; false || echo caught; echo survived", &dir);
    assert_eq!(out(&o), "caught\nsurvived\n");
    let o = run_c("set -e; if false; then echo t; fi; echo survived", &dir);
    assert_eq!(out(&o), "survived\n");
    let o = run_c("set -e; while false; do echo x; done; echo survived", &dir);
    assert_eq!(out(&o), "survived\n");
    let o = run_c("set -e; x=$(false); echo after", &dir);
    assert_eq!(out(&o), "");
    // `set -u`: unset variables error, and a non-interactive shell
    // exits 127 (bash).
    let o = run_c("set -u; echo ${UNSET:-fallback}", &dir);
    assert_eq!(out(&o), "fallback\n");
    let o = run_c("set -u; echo $UNSET; echo after", &dir);
    assert!(err(&o).contains("unbound variable"));
    assert_eq!(out(&o), "");
    assert_eq!(o.status.code(), Some(127));
    // `$-` reports the tracked options, in bash's order.
    let o = run_c("set -e; echo \"opts=$-\"", &dir);
    assert_eq!(out(&o), "opts=ehBc\n");
    let o = run_c("set -eu; echo \"opts=$-\"", &dir);
    assert_eq!(out(&o), "opts=ehuBc\n");
    let o = run_c("set -o errexit; set -o | grep errexit", &dir);
    assert!(out(&o).contains("errexit"));
    assert!(out(&o).contains("on"));
    // `set -x` traces to stderr.
    let o = run_c("set -x; echo traced; set +x; echo plain", &dir);
    assert!(err(&o).contains("+ echo traced"));
    assert_eq!(out(&o), "traced\nplain\n");

    // Brace expansion.
    let o = run_c("echo {a,b,c}", &dir);
    assert_eq!(out(&o), "a b c\n");
    let o = run_c("echo {1..3}", &dir);
    assert_eq!(out(&o), "1 2 3\n");
    let o = run_c("echo f{1..2}.txt", &dir);
    assert_eq!(out(&o), "f1.txt f2.txt\n");
    let o = run_c("echo {a,b}{c,d}", &dir);
    assert_eq!(out(&o), "ac ad bc bd\n");
    let o = run_c("echo '{a,b}'", &dir);
    assert_eq!(out(&o), "{a,b}\n");
    // Brace expansion does NOT apply to assignments (bash): the value
    // stays literal. It does apply to command words (`echo x={a,b}`).
    let o = run_c("x={a,b}; echo $x", &dir);
    assert_eq!(out(&o), "{a,b}\n");
    let o = run_c("echo x={a,b}", &dir);
    assert_eq!(out(&o), "x=a x=b\n");
    // ...nor to `case` words or `[[ ]]` operands, and a brace-expanded
    // redirect target is an ambiguous redirect.
    let o = run_c("case b in {a,b}) echo match;; *) echo no;; esac", &dir);
    assert_eq!(out(&o), "no\n");
    let o = run_c("x=b; [[ $x == {a,b} ]] && echo match || echo no", &dir);
    assert_eq!(out(&o), "no\n");
    let o = run_c("echo hi > f{1,2}.txt; echo rc=$?", &dir);
    assert!(err(&o).contains("ambiguous redirect"));
    assert_eq!(out(&o), "rc=1\n");
    // Substring expansion.
    let o = run_c("s=hello; echo ${s:1:3} ${s: -2} ${s:0:-1}", &dir);
    assert_eq!(out(&o), "ell lo hell\n");
    let o = run_c("set -- one two three; echo ${@:2} ${@:2:1}", &dir);
    assert_eq!(out(&o), "two three two\n");
}

#[test]
fn command_hash_getopts() {
    let dir = tmpdir("misc2");
    let o = run_c(
        "command -v echo; command -v ls; command -v nosuchcmd999; echo rc=$?",
        &dir,
    );
    assert!(out(&o).contains("echo\n"));
    assert!(out(&o).contains("/ls\n"));
    assert!(err(&o).contains("not found"));
    let o = run_c("command -V echo", &dir);
    assert_eq!(out(&o), "echo is a shell builtin\n");
    let o = run_c("hash ls; hash; hash -t ls", &dir);
    assert!(out(&o).contains("/ls"));
    let o = run_c("hash nosuchcmd999; echo rc=$?", &dir);
    assert!(err(&o).contains("not found"));
    assert_eq!(out(&o), "rc=1\n");

    // getopts: clustered flags, an option with an argument, `--`.
    let script = dir.join("opts.sh");
    fs::write(
        &script,
        "while getopts \":ab:c\" opt; do case $opt in a) echo got-a;; b) echo \"got-b:$OPTARG\";; c) echo got-c;; :) echo \"missing:$OPTARG\";; \\?) echo \"bad:$OPTARG\";; esac; done\nshift $((OPTIND-1))\necho \"rest:$@\"\n",
    )
    .unwrap();
    let o = run_args(&["opts.sh", "-a", "-b", "val", "-c", "--", "x", "y"], &dir);
    assert!(o.status.success(), "stderr: {}", err(&o));
    assert_eq!(out(&o), "got-a\ngot-b:val\ngot-c\nrest:x y\n");
    let o = run_args(&["opts.sh", "-ac"], &dir);
    assert_eq!(out(&o), "got-a\ngot-c\nrest:\n");
    let o = run_args(&["opts.sh", "-z"], &dir);
    assert_eq!(out(&o), "bad:z\nrest:\n");
    let o = run_args(&["opts.sh", "-b"], &dir);
    assert_eq!(out(&o), "missing:b\nrest:\n");
}

#[test]
fn fatal_expansion_errors_and_function_break() {
    let dir = tmpdir("fatal");
    // Arithmetic division by zero aborts a non-interactive shell
    // (bash): `after` never runs, exit status 1, bash's message.
    let o = run_c("echo $((1/0)); echo after", &dir);
    assert_eq!(out(&o), "");
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("1/0: division by 0 (error token is \"0\")"));
    // ...but not inside a command substitution: the parent survives.
    let o = run_c(
        "x=$(echo $((1/0))); echo \"x=[$x] rc=$?\"; echo after",
        &dir,
    );
    assert_eq!(out(&o), "x=[] rc=1\nafter\n");
    // ...and not in a pipeline stage: the parent survives.
    let o = run_c("echo $((1/0)) | cat; echo after", &dir);
    assert_eq!(out(&o), "after\n");
    // `break` inside a function called from a loop is an error in
    // bash (it does not cross the function boundary); the loop runs
    // on and the shell exits 0.
    let o = run_c(
        "stop() { break; }; for i in 1 2 3; do stop; echo $i; done; echo done",
        &dir,
    );
    assert_eq!(out(&o), "1\n2\n3\ndone\n");
    assert!(o.status.success());
    assert!(err(&o).contains("only meaningful in a `for', `while', or `until' loop"));
    // `set -e` does not fire on a negated pipeline's status.
    let o = run_c("set -e; ! true; echo after", &dir);
    assert_eq!(out(&o), "after\n");
    assert!(o.status.success());
    // ...but a failing final member of an `&&` chain still fires it.
    let o = run_c("set -e; ! false && false; echo after", &dir);
    assert_eq!(out(&o), "");
    // `command -p` finds commands on the default PATH.
    let o = run_c(
        "PATH=/nonexistent command -p ls /dev/null; echo rc=$?",
        &dir,
    );
    assert_eq!(out(&o), "/dev/null\nrc=0\n");
    // `hash` prints hits right-aligned in width 4, as bash does.
    let o = run_c("hash ls; hash", &dir);
    assert_eq!(out(&o), "hits\tcommand\n   0\t/usr/bin/ls\n");
}

#[test]
fn heredoc_basic_and_expansion() {
    let dir = tmpdir("heredoc");
    let o = run_c("cat <<EOF\nhello\nworld\nEOF", &dir);
    assert_eq!(out(&o), "hello\nworld\n");
    assert!(o.status.success());
    // Expansions are live in an unquoted heredoc.
    let o = run_c(
        "X=42; cat <<EOF\nval=$X arith=$((1+2)) cmd=$(echo sub)\nEOF",
        &dir,
    );
    assert_eq!(out(&o), "val=42 arith=3 cmd=sub\n");
    // A quoted delimiter makes the body literal.
    let o = run_c("X=42; cat <<'EOF'\nval=$X `echo tick`\nEOF", &dir);
    assert_eq!(out(&o), "val=$X `echo tick`\n");
    // `<<-` strips leading tabs from body and delimiter lines.
    let o = run_c("cat <<-EOF\n\t\tindented\n\t\tEOF\necho after", &dir);
    assert_eq!(out(&o), "indented\nafter\n");
    // Two heredocs on one line: the last redirect wins for stdin.
    let o = run_c("cat <<A <<B\nfirst-A\nA\nfirst-B\nB", &dir);
    assert_eq!(out(&o), "first-B\n");
    // A heredoc feeds a pipeline stage.
    let o = run_c("cat <<EOF | grep l\nhello\nworld\nEOF\necho done", &dir);
    assert_eq!(out(&o), "hello\nworld\ndone\n");
    // A heredoc plus an output redirect.
    let o = run_c("cat <<EOF > out.txt\nsaved\nEOF\ncat out.txt", &dir);
    assert_eq!(out(&o), "saved\n");
    // An unterminated heredoc warns (bash's text) and runs with the
    // partial body.
    let o = run_c("cat <<EOF\nnever closed", &dir);
    assert_eq!(out(&o), "never closed\n");
    assert!(o.status.success());
    assert!(err(&o)
        .contains("warning: here-document at line 1 delimited by end-of-file (wanted `EOF')"));
}

#[test]
fn herestring() {
    let dir = tmpdir("herestring");
    let o = run_c("cat <<< \"hello world\"", &dir);
    assert_eq!(out(&o), "hello world\n");
    let o = run_c("read -r line <<< \"abc\"; echo \"line=[$line]\"", &dir);
    assert_eq!(out(&o), "line=[abc]\n");
    let o = run_c("X=hi; cat <<< $X", &dir);
    assert_eq!(out(&o), "hi\n");
}

#[test]
fn alias_builtin_and_expansion() {
    let dir = tmpdir("alias");
    // Aliases defined by one command expand in the next (commands
    // are parsed one at a time, as in bash).
    let o = run_c("alias ll=\"echo hi\"\nll", &dir);
    assert_eq!(out(&o), "hi\n");
    // Same-line definition does NOT expand (bash parses the line
    // before the alias exists).
    let o = run_c("alias ll=\"echo hi\"; ll", &dir);
    assert!(!o.status.success());
    assert!(err(&o).contains("command not found"));
    // Listing, -p, single-name print, type.
    let o = run_c("alias x=\"echo X\"\nalias y=\"ls -l\"\nalias\ntype x", &dir);
    assert_eq!(
        out(&o),
        "alias x='echo X'\nalias y='ls -l'\nx is aliased to `echo X'\n"
    );
    // unalias, then the name is gone.
    let o = run_c("alias a=\"echo A\"\nunalias a\na", &dir);
    assert!(!o.status.success());
    let o = run_c(
        "alias a=\"echo A\"\nalias b=\"echo B\"\nunalias -a\nalias",
        &dir,
    );
    assert_eq!(out(&o), "");
    // Trailing space: the following word expands too.
    let o = run_c("alias e=\"echo \"\nalias hi=\"echo HI\"\ne hi", &dir);
    assert_eq!(out(&o), "echo HI\n");
    // A cycle stops instead of looping.
    let o = run_c("alias a=\"b\"\nalias b=\"a\"\na", &dir);
    assert!(!o.status.success());
}

#[test]
fn trap_builtin() {
    let dir = tmpdir("trap");
    // A signal trap runs between commands; $? is preserved.
    let o = run_c(
        "trap 'echo \"in-trap dollar-q=$?\"' TERM; false; kill -TERM $$; echo \"after=$?\"",
        &dir,
    );
    assert_eq!(out(&o), "in-trap dollar-q=0\nafter=0\n");
    // The EXIT trap runs at shell exit with $? = the exit status.
    let o = run_c(
        "trap 'echo exiting-$?' EXIT; echo body; false; echo after-false",
        &dir,
    );
    assert_eq!(out(&o), "body\nafter-false\nexiting-0\n");
    let o = run_c("trap 'echo exiting-$?' EXIT; exit 3", &dir);
    assert_eq!(out(&o), "exiting-3\n");
    assert_eq!(o.status.code(), Some(3));
    // An ignored trap: the signal has no effect.
    let o = run_c("trap \"\" TERM; kill -TERM $$; echo survived=$?", &dir);
    assert_eq!(out(&o), "survived=0\n");
    // Resetting a trap restores the default: the signal kills us.
    let o = run_c(
        "trap 'echo trapped' TERM; trap - TERM; kill -TERM $$; echo survived",
        &dir,
    );
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(o.status.signal(), Some(15));
    }
    // ERR fires on a failing command (outside a test context).
    let o = run_c("trap 'echo err-trap' ERR; false; echo after=$?", &dir);
    assert_eq!(out(&o), "err-trap\nafter=1\n");
    // Listing and -p.
    let o = run_c("trap 'echo hi' USR1; trap -p USR1; trap -p TERM", &dir);
    assert_eq!(out(&o), "trap -- 'echo hi' SIGUSR1\n");
    let o = run_c("trap 'echo bye' EXIT; trap 'echo hi' TERM; trap", &dir);
    assert_eq!(
        out(&o),
        "trap -- 'echo bye' EXIT\ntrap -- 'echo hi' SIGTERM\nbye\n"
    );
    // Invalid signal specification.
    let o = run_c("trap 'echo x' BOGUS", &dir);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("invalid signal specification"));
    // A trap in a command substitution runs in the subshell.
    let o = run_c(
        "x=$(trap 'echo sub-trap' EXIT; echo in-sub); echo \"x=[$x] after=$?\"",
        &dir,
    );
    assert_eq!(out(&o), "x=[in-sub\nsub-trap] after=0\n");
    // A trap set inside a ( ) subshell runs when the subshell exits.
    let o = run_c("( trap 'echo trap-ran' EXIT; echo in-subshell )", &dir);
    assert_eq!(out(&o), "in-subshell\ntrap-ran\n");
    // A trap set in the parent does NOT fire in a subshell: it runs
    // once, at the parent shell's exit.
    let o = run_c(
        "trap 'echo parent-trap' EXIT; ( echo in-sub ); echo after-sub",
        &dir,
    );
    assert_eq!(out(&o), "in-sub\nafter-sub\nparent-trap\n");
    // A { } group run as a pipeline stage is a subshell too: a trap
    // set inside it fires when the stage exits.
    let o = run_c(
        "{ trap 'echo group-trap' EXIT; echo in-group; } | cat",
        &dir,
    );
    assert_eq!(out(&o), "in-group\ngroup-trap\n");
    // trap -l lists the signals (spot-check the first line).
    let o = run_c("trap -l", &dir);
    assert!(out(&o).starts_with(" 1) SIGHUP\t 2) SIGINT\t 3) SIGQUIT\t 4) SIGILL\t 5) SIGTRAP\n"));
}

#[test]
fn select_builtin() {
    let dir = tmpdir("select");
    let o = run_c_stdin(
        "select x in a b c; do echo \"picked=[$x] reply=[$REPLY]\"; break; done; echo \"rc=$?\"",
        "2\n",
        &dir,
    );
    assert_eq!(out(&o), "picked=[b] reply=[2]\nrc=0\n");
    assert_eq!(err(&o), "1) a\n2) b\n3) c\n#? ");
    // An empty line re-displays the menu without running the body.
    let o = run_c_stdin(
        "select x in a b c; do echo \"picked=[$x]\"; break; done",
        "\n2\n",
        &dir,
    );
    assert_eq!(out(&o), "picked=[b]\n");
    assert_eq!(err(&o), "1) a\n2) b\n3) c\n#? 1) a\n2) b\n3) c\n#? ");
    // An out-of-range or non-numeric choice runs the body with an
    // empty name.
    let o = run_c_stdin(
        "select x in a b; do echo \"picked=[$x] reply=[$REPLY]\"; break; done",
        "9\n",
        &dir,
    );
    assert_eq!(out(&o), "picked=[] reply=[9]\n");
    let o = run_c_stdin(
        "select x in a b; do echo \"picked=[$x] reply=[$REPLY]\"; break; done",
        "abc\n",
        &dir,
    );
    assert_eq!(out(&o), "picked=[] reply=[abc]\n");
    // No `in` list: iterate over $@.
    let o = run_c_stdin(
        "set -- p q; select x; do echo \"picked=[$x]\"; break; done",
        "1\n",
        &dir,
    );
    assert_eq!(out(&o), "picked=[p]\n");
    // EOF ends the loop with status 1, printing a newline to stdout.
    let o = run_c_stdin(
        "select x in a b; do echo picked; done; echo \"rc=$?\"",
        "",
        &dir,
    );
    assert_eq!(out(&o), "\nrc=1\n");
    // After the body runs, bash prints just the prompt again — the
    // menu is NOT re-displayed (only an empty line re-displays it).
    let o = run_c_stdin("select x in a; do true; done; echo \"rc=$?\"", "1\n", &dir);
    assert_eq!(out(&o), "\nrc=1\n");
    assert_eq!(err(&o), "1) a\n#? #? ");
    // A custom PS3 prompt.
    let o = run_c_stdin(
        "PS3=\"pick> \"; select x in a b; do echo \"picked=[$x]\"; break; done",
        "1\n",
        &dir,
    );
    assert_eq!(out(&o), "picked=[a]\n");
    assert_eq!(err(&o), "1) a\n2) b\npick> ");
    // break after a failing body command: status is the break's (0).
    let o = run_c_stdin(
        "select x in a b; do false; break; done; echo \"rc=$?\"",
        "1\n",
        &dir,
    );
    assert_eq!(out(&o), "rc=0\n");
}

#[test]
fn history_builtin() {
    let dir = tmpdir("history");
    let histfile = dir.join("hist");
    fs::write(&histfile, "echo one\necho two\necho three\n").unwrap();
    let hf = histfile.to_string_lossy();
    // -r reads a file into the list; bare `history` prints it numbered.
    let o = run_c(&format!("HISTFILE={hf}; history -r; history"), &dir);
    assert_eq!(
        out(&o),
        "    1  echo one\n    2  echo two\n    3  echo three\n"
    );
    // -d deletes an entry by number.
    let o = run_c(
        &format!("HISTFILE={hf}; history -r; history -d 2; history"),
        &dir,
    );
    assert_eq!(out(&o), "    1  echo one\n    2  echo three\n");
    // -c clears the list.
    let o = run_c(
        &format!("HISTFILE={hf}; history -r; history -c; history"),
        &dir,
    );
    assert_eq!(out(&o), "");
    // -w writes the list to a file; -a appends new entries.
    let out2 = dir.join("hist2");
    let o2 = out2.to_string_lossy();
    let o = run_c(
        &format!("HISTFILE={hf}; history -r; history -w {o2}; history -d 1; history -a {o2}"),
        &dir,
    );
    assert!(o.status.success());
    let written = fs::read_to_string(&out2).unwrap();
    assert_eq!(written, "echo one\necho two\necho three\n");
}
