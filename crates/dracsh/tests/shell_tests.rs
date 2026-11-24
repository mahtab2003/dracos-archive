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
