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
  - **M2a — DONE 2026-11-25:** control flow, functions, `[[ ]]`
    (incl. a backtracking regex engine for `=~`), brace expansion,
    `${VAR:offset[:length]}`, `set -e/-u/-x`, `break`/`continue`,
    `getopts`, `command` (`-v`/`-V`/`-p`), `hash`. Verified on the VPS
    against host bash: `build/phase3/cross-check-m2a.sh`, **88/88
    cases pass** (stdout/stderr/exit code), plus 37/37 lib unit +
    19/19 integration tests, 0 warnings, fmt clean. Bash-compat
    fixes landed in M2a: `break`/`continue` do not cross function
    boundaries; `set -e` ignores negated pipelines; `set -u` exits
    127 (non-interactive only); arithmetic errors are fatal in
    non-interactive shells (not inside `$(...)` or pipeline stages);
    `$-` reports `h`/`B`/`c` in bash order; `command -p` uses the
    POSIX default path `/bin:/usr/bin`; assignment-only commands take
    the last command substitution's status.
  - **M2b — DONE 2026-11-25:** `trap` (EXIT/ERR + signals 1–64,
    `-l`/`-p`/list, ignore/reset, `$?` preserved, once-only EXIT trap,
    runs in subshells), `alias`/`unalias` (parse-time expansion, whole
    list parsed before execution so same-line def+use does not expand
    but newline-separated does — `Parser::next_list`, alias table
    refreshed after each list; trailing-space rule; cycle guard),
    history + line editing (REPL raw-mode editor: Ctrl-A/E/U/K/W/L,
    arrows, Home/End, history recall; `history -c/-d/-a/-w/-r`,
    `$HISTFILE`/`~/.dracsh_history`, HISTSIZE/HISTFILESIZE),
    heredoc `<<`/`<<-`/herestring `<<<` (quoted vs unquoted delimiter,
    tab stripping, multiple heredocs, unterminated warning, fd
    redirects; bodies served from anonymous read+write temp files),
    `select` (menu + PS3 to stderr, empty line re-displays, invalid
    choice runs body with empty name, EOF → 1). Verified on the VPS
    against host bash: `build/phase3/cross-check-m2b.sh`, **45/45
    cases pass** (stdout/stderr/exit code), plus 53/53 lib unit +
    25/25 integration tests, 0 warnings, fmt clean; M2a regression
    88/88; REPL pty smoke 5/5. Bash-compat fixes landed in M2b:
    heredoc temp files must be opened read+write
    (`File::create` is write-only, so a dup'd stdin failed reads with
    EBADF); `trap -l` prints a tab after each entry except the 5th on
    a line; a signal-killed shell has no exit code (check the signal);
    `history -a` appends nothing after `-w` (all entries already
    saved); the trailing-space alias case expands to `echo echo HI`
    (prints `echo HI`); `select` prints its menu once at the start
    and again only after an empty line (not after the body), and
    prints a newline to stdout on EOF; an unterminated heredoc body
    keeps its trailing newline; the unterminated-heredoc warning
    uses bash's backtick-quote form (`` `EOF' ``). **Correction
    (2026-11-25): an earlier draft of this section claimed 41/41 —
    false. The 2026-11-24 20:40 UTC verify run actually scored 31/41
    with a broken harness (4 heredoc terminators written `EOF`
    instead of `CASE`, swallowing neighbouring cases; bash run
    without `-O expand_aliases`, so alias cases failed spuriously;
    m2a regression never ran — permission denied; the `tee -a`
    log lost FAIL blocks). All fixed and re-verified this run; see
    STATUS.md for the full account.**
- **M3 — drac-coreutils:** multicall binary (`drac-coreutils`, argv[0]
  dispatch) — cat, ls, cp, mv, rm, mkdir, rmdir, touch, ln, sleep, uname,
  id, hostname, date, env, printenv, dirname, basename, head, tail, wc,
  sort, uniq, cut, tr, grep, chmod, df, du, free, ps, sync, clear, tty,
  sha256sum, md5sum, mktemp, readlink, realpath, yes, seq, tee.
  Parity vs busybox 1.36.1 applets (the Phase 1/2 reference) + GNU
  behaviour where they differ; each tool gets a parity sheet.
  - **M3a — DONE 2026-11-25:** file + text + path + misc applets —
    cat, ls, cp, mv, rm, mkdir, rmdir, touch, ln, head, tail, wc, sort,
    uniq, cut, tr, grep, basename, dirname, env, printenv, sleep, yes,
    seq, tee (24 applets). New crate `crates/drac-coreutils` (lib +
    multicall bin, no external crates; `grep` reuses the dracsh regex
    engine; FFI in `src/sys.rs`: `utimensat`, `localtime_r`/`strftime`,
    `signal`). Verified on the VPS: **14/14 lib unit + 15/15
    integration tests, 0 warnings, `cargo fmt --check` clean**; parity
    `build/phase3/cross-check-m3a.sh` vs busybox 1.36.1: **115/115
    cases pass** (stdout/stderr/exit code + resulting file tree; `wc`
    and `ls -l` columns compared whitespace-normalised — see below).
    M2a regression 88/88, M2b 45/45 after the change. Release binary
    1,057,608 bytes.
    Bugs found by the parity run (all fixed, re-verified): (1) `ls`
    `/etc/passwd`+`/etc/group` parsing used `Iterator::nth(1)` after
    two `next()` calls, reading field 4 instead of field 3 — group
    names came out numeric; (2) `ls -l` printed a "total" line for
    file operands (GNU/busybox print none) and never humanised the
    total with `-h`; (3) `ls -R` omitted the `dir:` header for a
    single directory operand; (4) `grep` exited 1 on file errors
    (GNU: 2, and an error beats a match in another file); (5) `sleep`
    exited 2 on a bad interval (GNU/busybox: 1); (6) `seq` printed
    `1` for `seq 0.5 0.5 1.5` — GNU prints `1.0` (max decimal places
    of the operands); (7) `sort -k` rejected the `2n`/`2,3n` per-key
    option letters — now parsed (`n`/`f`/`r` per key). Also fixed en
    route: `cat` line loop hung on empty input / trailing newline
    (rewritten with `position`); `tr -s` squeezed on the wrong set
    (GNU squeezes the output set, SET2 when present) and deleted
    bytes wrongly broke a squeeze run.
    Busybox-build limits found (not drac-coreutils bugs — the VPS
    busybox is a minimal build): `cat` accepts only `[-nbvteA]` (no
    `-E`/`-T`/`-s` alone), `cut` has no `--complement`, `seq` has no
    `-f`. Those options are GNU behaviour and are covered by the Rust
    integration tests instead of the parity script. GNU-vs-busybox
    diffs where drac-coreutils follows GNU: `wc` column width (GNU
    `%7d`; busybox pads wider and prints single-column counts
    unpadded — parity script normalises whitespace); `ls -l` column
    padding (busybox fixed-width, GNU minimal — normalised); old-file
    `ls -l` year is `"%b %e  %Y"` (GNU, two spaces) vs busybox
    `"%b %e %Y"`; `grep` on a binary file prints GNU's `Binary file
    … matches` line.
  - **M3b — DONE 2026-11-25:** system
    applets — uname, hostname, id, date, chmod, df, du, free, ps, sync,
    clear, tty, sha256sum, md5sum, mktemp, readlink, realpath (17 new
    applets) + `grep -w`/`-o` (new `Regex::find_iter` in dracsh), `ls -s`
    (blocks column + total), `basename -z` (NUL terminator). New module
    `crates/drac-coreutils/src/system.rs` + `src/hash.rs` (pure-Rust
    SHA-256/MD5, streaming). New FFI in `sys.rs`: `uname`, `statvfs`,
    `gethostname`/`sethostname`, `getuid`/`geteuid`/`getgid`/`getegid`/
    `getgroups`, `sync`/`syncfs`, `ttyname`/`isatty`, `mktime`/`timegm`,
    `clock_settime`, `umask`, `setenv`/`tzset`. Verified on the VPS:
    **19/19 lib unit + 28/28 integration tests, 0 warnings, `cargo
    fmt --check` clean; parity `build/phase3/cross-check-m3b.sh` vs
    busybox 1.36.1 (GNU where busybox lacks the option or disagrees):
    126/126 cases pass** (stdout/stderr/exit code + resulting file
    tree; df/free tolerant ±1–2% — live values; ps cases normalise
    the PID); M3a regression 115/115, M2a 88/88, M2b 45/45. Release
    binary 1,289,328 bytes.
    Bugs found by verification (all fixed, re-verified — an earlier
    draft of this section claimed M3b DONE before verification ran:
    3 lib tests were failing and the integration suite had never
    run): (1) SHA-256 initial state H[3] was `0xa54f_ff53`,
    correct `0xa54f_f53a` (one transposed hex digit — the
    empty-input hash was wrong); (2) the MD5 test vector for the
    62-char input was 31 hex digits (a dropped digit) — the
    implementation was correct (GNU md5sum + Python hashlib agree:
    `d174ab98d277d9f5a5611c2c9f419d9f`); (3) `human_size` indexed
    the unit one too high (`4.0M` for 4096); (4) `ps` printed
    ARGS/COMM headers where busybox prints COMMAND, TT for tty,
    ELAPSED for etime, NI for nice; (5) `chmod -R` silently
    skipped children it could not stat after chmoding the parent
    dir to a no-+x mode (now reports them, rc 1, as GNU/busybox
    do); (6) `df` on a relative file operand printed the operand
    instead of the device/mount (now canonicalises first); (7)
    `du -m` rounded to nearest instead of up (0M for a small dir;
    now ceiling); (8) `ls -s` showed the ` -> target` suffix,
    which is long-format only; (9) `hostname -d` printed a bare
    newline for an empty domain (busybox/GNU print nothing);
    (10) `sha256sum`/`md5sum -c` printed no summary warning (now
    busybox's `WARNING: N of M computed checksums did NOT match`
    on stderr, open failures counted); (11) all `io_err`
    diagnostics carried Rust's ` (os error N)` suffix, which
    busybox/GNU never print (new `os_error_text` helper, also
    used for sethostname/settime errors); (12) `chmod` returned 2
    on an invalid mode (GNU/busybox: 1). Test bugs fixed too:
    `date -d` expectation was midnight not 03:04:05; the `du -s
    --apparent-size` expectation assumed byte units (du reports
    1K units); the `realpath sub/../link.txt` case needed `sub`
    to exist; the chmod test stat'ed through its own mode-600
    scratch dir (and `scratch()` now restores traversal before
    removing a leftover tree). Harness fixes: the parity script's
    `run_one` restores directory traversal before rm/diff
    (mode-600 trees cascaded into 67 failures in the first run);
    ps cases now match only the header + sleep line (the old
    pattern matched the pipeline's own processes); readlink/
    realpath cases normalise the a/b workdir prefix; GNU-only
    options (`--reference`, `--apparent-size`, `realpath -m`,
    `--relative-to`) and GNU-agreeing grep cases (`-o -w`, `-o
    -F`) compare against the GNU tool.
    Busybox-vs-GNU calls, all verified against the live busybox on
    the VPS: `df`/`du`/`free` human sizes are one-decimal (`4.0K`,
    `95.7M`); `free` buff/cache = Buffers + Cached + SReclaimable;
    `df -m`/`-B` round block counts to nearest; `ps -o vsz` prints
    plain KiB below 10240 KiB, human above (`164m`, verified live
    for PID 1); `readlink
    -f`/`realpath` need every component but the last to exist (busybox
    has no `readlink -m`); `chmod -v` prints `mode of 'x' changed to
    0600 (rw-------)` even when unchanged; `date -s` as non-root
    prints the error but still prints the date and exits 0; `tty`
    prints `not a tty` to stdout, rc 1; `clear` prints `\x1b[H\x1b[J`
    even with TERM unset; `id` for a named user lists the primary
    group first (for self, kernel `getgroups()` order); `id` rejects
    numeric operands (`id: unknown user 0`); `basename -z` is GNU-only
    (busybox rejects it — covered by the Rust integration test, not
    the parity script). Debt: `hostname -i`/`-I` not implemented;
    `date -d` accepts only `@N` and `YYYY-MM-DD[ HH:MM[:SS]]` (no
    `tomorrow`, no month names); `ps -o` field set is busybox's exact
    list (no `pcpu`); `ps` etime format for >1 day is `Nd` (busybox);
    `du` hard links are counted once for totals; `free -t` prints
    only total/used/free on the Total row; `date -I` uses the local
    GMT offset via `tm_gmtoff`. New debt: `sum -c` prints GNU's
    `FAILED open or read` for missing files where busybox prints
    `FAILED` + a stderr `can't open` line (the warning count
    follows busybox); `ps` comm prints the full name where busybox
    truncates kernel-thread names to 15 chars (GNU behaviour);
    `chmod` usage errors other than invalid mode still exit 2
    (project convention) where GNU/busybox exit 1.
- **M4 — parity suite + QEMU integration + sysroot link:** dracsh +
  drac-coreutils built against sysroot glibc 2.44 (gcc-12 `--sysroot`,
  rustc link via a sysroot wrapper), Core rootfs rebuilt with dracsh as
  the login shell and drac-coreutils replacing busybox applets; parity
  suite (shell script corpus + per-tool output diffs vs busybox/GNU)
  passes in QEMU; bash built from source (pinned) as `/bin/bash`
  (the plan's "bash package" — dracpkg itself is Phase 6); Phase 3 gate.
  - **M4a — DONE 2026-11-25:** sysroot link. Wrapper
    `build/phase3/x86_64-dracos-gcc` + script `build/phase3/build-sysroot.sh`
    (`libxcrypt`/`build`/`verify`/`all`); sysroot builds in a separate
    `target-sysroot/` dir. **Key finding: plain `gcc-12 --sysroot`
    links the HOST glibc 2.35** (multilib dirs are not sysroot-prefixed;
    `$SYSROOT/usr/lib64` is not searched) — the wrapper's `-L` flags are
    load-bearing, and the Phase 1 M2c hello test had silently linked host
    libc (runtime proof only). libxcrypt **4.5.2** (SHA256 `71513a31…aec071`)
    built into the sysroot for `crypt(3)` (glibc ≥ 2.34 ships no libcrypt).
    Verified: cargo exit 0 (2m 06s), 8 binaries; max GLIBC ≤ 2.44,
    drac-coreutils requires GLIBC_2.39 (sysroot link proven); host loader
    refuses it; dracsh smoke corpus 9/9 + coreutils applets all correct
    under the sysroot loader; draclogin's libcrypt resolves to the sysroot.
    Note: dracinit and dracgetty also link libcrypt — the M4b rootfs must
    ship `libcrypt.so.1` in `/lib` for them too.
  - **M4b — DONE 2026-11-25 (verified this run, commit pending).**
    Core rootfs rebuild (dracsh as login shell, drac-coreutils
    replacing busybox applets, sysroot glibc 2.44 + libcrypt +
    libgcc_s libs) + QEMU integration + parity suite in QEMU.
    Scripts `build/phase3/`: `build-rootfs-m4b.sh` (staging copy of
    the Phase 1 rootfs + sysroot binaries + units + test accounts;
    busybox retained for unimplemented applets), `test-m4b-boot.py`
    (main + parity scenarios, reuses the Phase 2 driver),
    `parity-m4b.sh` (48-case corpus, runs under dracsh in the guest
    and busybox sh on the host), `breakit-m4b.py` (job-control
    break-it). **Verified on the VPS against the 02:14 UTC image:
    main 21/21, parity 62/62 (48/48 cases), break-it 14/14.**
    Host regressions this run: workspace tests all pass (dracsh lib
    54/54 + integration 25/25, dracdev lib 11/11 + live 3/3),
    M2a 88/88, M2b 45/45, M3b parity 126/126, pty smoke 7/7, fmt
    clean, 0 warnings. Release binaries (sysroot): dracsh
    1,307,576 B, drac-coreutils 1,233,376 B, dracdev 528,528 B.
    Bugs found and fixed in M4b (all verified against host bash /
    busybox / GNU where applicable):
    (1) **dracsh dropped pasted lines** — `read_line` created a fresh
    `KeyParser` per call, so keys decoded from a chunk holding several
    lines were discarded with the first Enter (the QEMU driver's
    `echo $0` never ran); the parser is now owned by the REPL session
    and persists across calls (`dracsh.rs`, `lineedit.rs`).
    (2) **dracdev nodes were 0660 root-only** — every `>/dev/null`
    as the non-root test user failed EACCES (8 parity cases), and
    `/dev/urandom` was unreadable so `mktemp` failed; well-known
    devices (`null`/`zero`/`full`/`random`/`urandom`/`tty`/`ptmx`)
    are now 0666 (kernel/udev defaults), everything else stays
    0660, and `create_node` re-chmods a node whose mode drifted
    (`ModeFixed`). Subtlety: `mknod` masks the mode with the process
    umask (0666 → 0644 under 022), so the mode is now set explicitly
    with chmod after mknod — caught by the new live test, not the
    guest run.
    (3) **dracsh EXIT trap did not fire in `( )` subshells or `{ }`
    pipeline groups** (only `$(...)` did) — `exec_prepared` exited
    without `run_exit_trap()`; and an EXIT trap inherited from the
    parent would have double-fired, so forked children now clear
    the inherited EXIT trap (`clear_trap(0)` in `spawn`,
    `spawn_simple`, `run_capture`, `run_background`) and run the
    trap on exit — matching bash (parent trap fires once, at the
    parent's exit; a trap set inside the subshell fires at the
    subshell's exit). Regression tests added to `shell_tests.rs`.
    (4) **Rootfs `/tmp` was 2775** (inherited from the build host),
    locking out the non-root user — dracsh heredocs live in
    `/tmp/dracsh-heredoc-*` and the parity corpus works in
    `/tmp/parity`; `build-rootfs-m4b.sh` now sets 1777.
    (5) **Sysroot loader search dirs** — the first M4b boot failed
    with `libcrypt.so.1: cannot open shared object file` even though
    the lib was present in `/lib`: the sysroot glibc's compiled-in
    default search dirs are `/lib64` + `/usr/lib64` only, so all
    runtime libs now go to `/lib64` (the Phase 2 image worked with
    `/lib` only because the Debian host loader also searches it).
    Harness fixes (not code): the shell-marker expect now matches a
    full output line (the echoed input contains the marker too); the
    SIGTERM check uses the `stopping dracdev.service (SIGTERM)` line;
    the parity driver drops kernel printk lines from the serial
    capture; the parity corpus sets `umask 022` (host 002 vs guest
    022), uses `ls -1` (guest stdout is a tty, host stdout a pipe),
    and suppresses the redirect-error message text (busybox words it
    differently from bash/dracsh — outcome only is compared).
    Open investigations (cosmetic, not blocking): (a) the first
    `getty-tty1` attempt can fail `cannot open /dev/tty1` (ENOENT)
    because dracdev's coldplug has not finished when getty starts
    (dracdev is `Type=simple`, so "started" means forked, not
    "coldplug done"); dracinit restarts it in 1 s and login succeeds
    — proper fix is a coldplug-oneshot split or a getty open-retry,
    deferred. (b) dracinit's `SIGTERM received — shutting down (power
    off)` log line is sometimes truncated to `SIG` on the serial
    console; the stopping line that follows is intact and the
    poweroff is clean — the reliable evidence, now what the harness
    checks. New debt: dracsh's redirect-error message lacks the
    filename/line number bash prints (`bash: line N: FILE:
    strerror` vs `dracsh: strerror (os error N)`); `/dev/pts` is not
    mounted in the guest (pty support pending, Phase 5+); `ps`
    follows GNU for tty names (`pts/0`) where busybox prints the raw
    `major,minor` (`136,0`) — the parity case normalises the column.
  - **M4c next:** bash built from source (pinned) as `/bin/bash`.
  - **M4c — DONE 2026-11-25:** bash **5.3** + ncurses **6.6** (both
    SHA256-verified from two mirrors), sysroot-linked, `/bin/bash` in
    the Core rootfs with terminfo db; QEMU main 21/21, bash corpus
    33/33 (19/19 cases identical host/sysroot/guest), break-it 18/18;
    M4b regressions 21/21 + 62/62 on the M4c image. **Two real bugs
    found and fixed:** (1) the first bash build silently linked the
    HOST libtinfo 6.3 (ncurses 6.6 has no separate libtinfo; gcc's
    multilib dir is not sysroot-prefixed) — rebuilt with
    `bash_cv_termcap_lib=libncursesw`, and the verify step now asserts
    every resolved lib path is under the sysroot; (2) the guest had no
    `/dev/fd`, so bash process substitution failed — dracdev now
    creates the standard `/dev` symlinks after coldplug
    (`fd`/`stdin`/`stdout`/`stderr` → `/proc/self/fd*`). Harness fix:
    the M4c driver filters dracinit log lines from the corpus
    comparison (a getty-tty1 restart line landed mid-corpus).
    **Phase 3 DONE — see `docs/PHASE3-REPORT.md`.**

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

- No `trap`, no aliases, no history / line editing (plain `read_line`
  REPL), no heredoc/herestring, no `select` — **all DONE in M2b,
  2026-11-25** (see above). Remaining M2b debt, carried forward:
  DEBUG/RETURN traps unsupported; `history -n` treated as `-r`;
  PS1 with ANSI escapes mispositions the editor cursor (no `\[ \]`
  handling); a heredoc inside an alias value is handled by splicing
  its bodies into the parser table (implemented, edge untested in
  the cross-check).
- No `pipefail`.
- `${VAR:?word}` failure now aborts a non-interactive shell (bash
  behaviour, fixed in M2a); in an interactive shell it only fails the
  command.
- Arithmetic: `+ - * / % ( )` unary `- + ! ~`, comparisons, `&& ||`,
  bitwise `& | ^ << >>`, ternary `?:`. No `**`, no `++`/`--`, no
  assignment operators, no comma operator. Division-by-zero messages
  match bash; other arithmetic *syntax*-error messages do not yet.
- Interactive `$-` letters (`i`/`m`/`s`/`H`) are not tracked.
- `export FOO=$(false)` does not report the substitution's status
  (assignment-only commands do).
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
