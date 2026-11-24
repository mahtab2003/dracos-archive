# Phase 3 — Core Tools & Shell — Design

Date: 2026-11-24 · Plan refs: §10 Phase 3, §5 Area C/D, §11.
Phase 2 DONE (dracinit/draclog/dracdev boot multi-user in QEMU, 62/62).
This phase replaces busybox (the Phase 1/2 interim shell+tools) with our
own Rust shell and core tools, linked against the Phase 1 sysroot glibc
2.44 (Phase 2 test rootfs used host glibc 2.35 — that debt closes here).

## Milestones

- **M1 — dracsh core (this run):** lexer/parser/executor, pipelines,
  redirections, `&&`/`||`/`;`/`&`, subshell `( )` + group `{ }`,
  variables + `${...}` forms, `$(...)`/backquote command substitution,
  `$((...))` arithmetic, tilde + glob expansion, field splitting, job
  control (bg/fg/wait/jobs, SIGTSTP-aware waits), builtins (cd/pwd/echo/
  printf/exit/export/unset/set/readonly/shift/umask/test/[/type/env/read/
  eval/source/./jobs/fg/bg/wait/kill/exec/true/false/:), `-c` + script +
  interactive REPL (PS1, login-shell profiles). No external crates;
  all syscalls via own FFI (`src/sys.rs`, same rule as dracinit).
- **M2 — dracsh control flow + line editing:** `if/for/while/until/case`,
  shell functions, `trap`, `alias`, history + line editing, `[[ ]]`,
  heredoc `<<` / herestring `<<<`, brace expansion, `set -e/-u/-x`,
  `break/continue`, `getopts`, `command`, `hash`, `select`.
- **M3 — drac-coreutils:** multicall binary (`drac-coreutils`, argv[0]
  dispatch) — cat, ls, cp, mv, rm, mkdir, rmdir, touch, ln, sleep, uname,
  id, hostname, date, env, printenv, dirname, basename, head, tail, wc,
  sort, uniq, cut, tr, grep, chmod, df, du, free, ps, sync, clear, tty,
  sha256sum, md5sum, mktemp, readlink, realpath, yes, seq, tee.
  Parity vs busybox 1.36.1 applets (the Phase 1/2 reference) + GNU
  behaviour where they differ; each tool gets a parity sheet.
- **M4 — parity suite + QEMU integration + sysroot link:** dracsh +
  drac-coreutils built against sysroot glibc 2.44 (gcc-12 `--sysroot`,
  rustc link via a sysroot wrapper), Core rootfs rebuilt with dracsh as
  the login shell and drac-coreutils replacing busybox applets; parity
  suite (shell script corpus + per-tool output diffs vs busybox/GNU)
  passes in QEMU; bash built from source (pinned) as `/bin/bash`
  (the plan's "bash package" — dracpkg itself is Phase 6); Phase 3 gate.

## dracsh grammar (M1 subset)

```
list      := and_or ((';' | '&' | '\n') and_or)* [terminator]
and_or    := pipeline (('&&' | '||') pipeline)*
pipeline  := ['!'] command ('|' command)*
command   := simple | '(' list ')' | '{' list '}'   [redirects]
simple    := (NAME=word | word | redirect)+
redirect  := [n] ('<' | '>' | '>>' | '>&' | '<&') word
```

Words: single/double quotes, `\` escapes, `$NAME`, `${...}` (incl.
`:-`/`-`/`:=`/`=`/`?`/`:?`/`+`/`:+`/`#`/`%`/`##`/`%%`/`${#NAME}`),
`$?` `$$` `$!` `$#` `$@` `$*` `$0`–`$9`, `$(...)`, `` `...` ``,
`$((...))`, `~`/`~user`, glob `*?[]`, field splitting on IFS.
`!` is negation only when followed by whitespace. `#` starts a comment
only at a word boundary. `2>file` io-numbers are handled in the lexer.

## Job control (M1)

Interactive shell: own process group per pipeline, `tcsetpgrp` to the
foreground job, SIGINT/SIGQUIT/SIGTSTP ignored by the shell and reset to
default in children, SIGCHLD flag + explicit reaping before each prompt,
`waitpid` with `WUNTRACED` so Ctrl-Z stops a job instead of hanging the
shell. Background jobs get stdin from `/dev/null` when stdin is a tty.
`jobs`/`fg`/`bg`/`wait`/`kill %n` operate on the job table.

## Known M1 limits (debt, land in M2 unless noted)

- No control flow (`if/for/while/case`), no shell functions, no `[[ ]]`,
  no heredoc/herestring, no brace expansion, no aliases, no history /
  line editing (plain `read_line` REPL), no `trap`, no `set -e/-u/-x`
  (rejected with a clear error, not silently ignored), no `pipefail`,
  no `command`/`hash`/`getopts`/`select` builtins.
- `${VAR:offset[:length]}` substring expansion not implemented.
- `env` builtin is no-args only; with args it falls through to the
  external `/usr/bin/env`.
- `${VAR:?word}` failure aborts the current command (status 1) instead
  of exiting a non-interactive shell (POSIX would exit).
- Arithmetic: `+ - * / % ( )` unary `- + ! ~`, comparisons, `&& ||`,
  bitwise `& | ^ << >>`, ternary `?:`. No `**`, no `++`/`--`, no
  assignment operators, no comma operator.
- Glob: `* ? [..]` with ranges/`!` negation; no `**` recursion, no
  extended globs (`?(...)` etc.).

## Testing (per phase gate, §11)

- Host unit tests per module (lexer/parser/glob/arith/expansion).
- Host integration tests (`tests/shell_tests.rs`): run the built binary
  with `-c` and assert stdout/stderr/exit code, incl. pipelines,
  redirects, jobs, quoting, glob, command substitution, arithmetic.
- M4: QEMU parity suite — dracsh as login shell in the Core rootfs,
  script corpus vs busybox `sh` output, per-tool diffs vs busybox/GNU.
- Break-it (M4): unterminated quote/subst, fork bomb guard (none yet —
  record), redirect to unwritable path, killed pipeline member, stopped
  job + `fg`, `cd` to missing dir, `read` on EOF, malformed `${...}`.
