# Phase 3 — Core Tools & Shell Report

Date: 2026-11-25 · Kernel 6.18.65-dracos · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §5 Areas C/D, §10 Phase 3, §11 (testing & break-it).

Phase 3 replaces the busybox interim shell+tools (Phase 1/2) with our own
Rust shell and core tools, linked against the Phase 1 sysroot glibc 2.44
(the Phase 2 test rootfs used host glibc 2.35 — that debt closes here),
plus bash 5.3 built from source as the compatibility shell. Design:
`docs/PHASE3-DESIGN.md`.

## 1. M1 — dracsh core — DONE 2026-11-24

New crate `crates/dracsh` (lib + `dracsh` binary, no external crates; all
syscalls via own FFI in `src/sys.rs`, same rule as dracinit — glibc
wrapper signatures checked, not raw syscalls).

Lexer (quotes, `$VAR`/`${...}`/`$(...)`/backquote/`$((...))`,
io-numbers, `!` negation only before whitespace, `#` comments only at
word boundary), parser (lists, `&&`/`||`, pipelines, `!`, subshell `( )`,
group `{ }`, redirects `> >> < >& <&` + io-numbers), expansion
(variables, `${...}` forms `:- - := = :? ? :+ + # ## % %% ${#N}`,
tilde, field splitting on IFS, glob `*?[]` sorted, command substitution
with trailing-newline strip), arithmetic `$((...))` (+ - \* / % ( )
unary, comparisons, `&& ||`, bitwise, ternary; `/0` errors), executor
(fork/exec with PATH search, expansion in parent before fork, builtins
in-process for lone commands / in child for pipelines, `WUNTRACED`
waits so Ctrl-Z stops a job instead of hanging the shell, background jobs
in own process group with SIGINT/SIGQUIT ignored, `tcsetpgrp` foreground
control, `jobs`/`fg`/`bg`/`wait`/`kill %n`), builtins (cd/pwd/echo/printf/
exit/export/unset/set/readonly/shift/umask/test/[/type/env/read/eval/
source/./jobs/fg/bg/wait/kill/exec/true/false/:), `-c` + script +
piped-stdin + interactive REPL (PS1/PS2 escapes, PS2 continuation on
unterminated quote/subst, login-shell profiles).

Tests on VPS: **20/20 lib unit + 13/13 integration tests**
(`tests/shell_tests.rs`). REPL smoke-tested via pty (`script`): prompt,
variables, `sleep & fg` → `after-fg`. Release binary 915 KB.

Bugs found by the tests, all fixed this run, verified against host
bash: `$((...))` left a stray `)` (arithmetic closes with `))`, lexer
consumed one); `${FOO%l*}` shortest-suffix is `hel` (test had `he` —
that's the `%%` form); `${UNSET-def}` yields `def` (test had `""`);
unquoted `$@` field-splits each positional (bash-confirmed); `umask
022` prints nothing (must query with bare `umask`); `[n] pid` goes to
stderr like bash.

M1 debt (landed in M2/M3 unless noted): no control flow/functions/
`[[ ]]`/heredoc/herestring/brace expansion/aliases/history/line
editing/`trap`/`set -e/-u/-x`; no `pipefail`; `${VAR:offset}` not
implemented; `env` builtin is no-args only; `${VAR:?word}` aborts the
command instead of exiting a non-interactive shell; no `**` glob or
`**` arithmetic.

## 2. M2a — control flow, functions, `[[ ]]`, brace expansion, `set` — DONE 2026-11-25

Control flow (`if/elif/else`, `for` incl. glob/positionals,
`while`/`until`, `case` with multi-pattern/glob arms), shell functions
(positional/`$0` save-restore, `return`, definition redirects,
pipeline/`source` behaviour), `[[ ]]` (`test2.rs`: `==`/`!=` glob
patterns, `=~` via a new backtracking regex engine `regex.rs` with a
step budget, `-v`/`-o`/`-nt`/`-ot`, `&&`/`||`/`!`/groups), brace
expansion (`brace.rs`: `{a,b}`, `{1..5}` incl. zero-pad, nested,
quoted-literal), `${VAR:offset[:length]}` substring expansion,
`set -e/-u/-x` + `set -o`/`set +o` (only `errexit`/`nounset`/`xtrace`
tracked), `break`/`continue` with levels, `getopts`, `command`
(`-v`/`-V`/`-p`), `hash`.

Cross-check `build/phase3/cross-check-m2a.sh` runs each case under host
bash and the release dracsh and compares stdout/stderr (shell-name
prefix stripped)/exit code. **First run 2026-11-24 19:07 UTC: 72/81
passed, 9 failed — all 9 fixed this run, verified against host bash
probes:** (1) `break`/`continue` inside a function no longer cross the
function boundary (bash errors; `loop_depth` reset in `call_function`);
(2) `set -e` no longer fires on a negated pipeline (`last_negated`
flag); (3) `set -u` exits **127** (was 1), interactive shells only fail
the command; (4) arithmetic errors are fatal in non-interactive shells
(exit 1, shell aborts; still non-fatal inside `$(...)` and pipeline
stages, as in bash) — also makes `${VAR:?word}` fatal non-interactively,
closing part of the M1 debt; (5) `$-` now reports `h`/`B`/`c` in bash's
order (`ehBc` under `set -e`; new `Shell.opt_command` set for `-c`);
(6) `set -o` lines use bash's `{name:<15}\t{on/off}` format; (7)
`command -p` execs the resolved path directly (new
`PreparedCommand::Simple.exec_path` + `exec_external_at`, so no second
`$PATH` lookup) and its default PATH is glibc's `confstr(_CS_PATH)`
`/bin:/usr/bin` (verified: host bash's `command -p` does NOT search
`/usr/local/bin` or `/usr/sbin`); (8) `hash` prints hits `%4d`; (9)
division/modulo by zero reports bash's message (`{expr}: division by 0
(error token is "{token}")`, token spans tracked in `arith.rs`). Also
new: an assignment-only command takes the last command substitution's
status (`x=$(false)` → `$?` = 1, POSIX). Two pre-existing tests were
corrected to bash behaviour (the M2a author's `functions_and_return`
asserted `break` in a function breaks the loop; `nounset_errors`
asserted `$-` = `u`).

Final verification on VPS: whole workspace 37/37 dracsh lib unit +
19/19 integration tests pass, 0 warnings, `cargo fmt --check` clean;
**cross-check 88/88 passed, 0 failed** (8 new cases added for the
fixes); local↔VPS synced trees verified identical by rsync dry-run;
binary 1,150,616 bytes. Logs on VPS `build/phase3/m2a-{build3,test5,
crosscheck3}.log`. Commit d78803f.

## 3. M2b — trap, alias, history, heredoc, select — DONE 2026-11-25

`trap` (EXIT/ERR + signals 1–64, `-l`/`-p`/list, ignore/reset, `$?`
preserved, once-only EXIT trap, runs in subshells), `alias`/`unalias`
(parse-time expansion, whole list parsed before execution so same-line
def+use does not expand but newline-separated does —
`Parser::next_list`, alias table refreshed after each list;
trailing-space rule; cycle guard), history + line editing (REPL raw-mode
editor: Ctrl-A/E/U/K/W/L, arrows, Home/End, history recall;
`history -c/-d/-a/-w/-r`, `$HISTFILE`/`~/.dracsh_history`,
HISTSIZE/HISTFILESIZE), heredoc `<<`/`<<-`/herestring `<<<` (quoted vs
unquoted delimiter, tab stripping, multiple heredocs, unterminated
warning, fd redirects; bodies served from anonymous read+write temp
files), `select` (menu + PS3 to stderr, empty line re-displays, invalid
choice runs body with empty name, EOF → 1).

**Correction found this run: the previous run's "41/41, M2b DONE" claim
in the design doc was false — its verify log
(`build/phase3/m2b-verify.log`, 2026-11-24 20:40 UTC) actually showed
31 passed / 10 failed, with FAIL blocks missing from the log (the
`tee -a` process-substitution logging lost lines), the m2a regression
never ran (`cross-check-m2a.sh: Permission denied`), and 3 cross-check
cases were swallowed by broken heredoc terminators. This run fixed the
harness and the code and re-verified from scratch.** Harness fixes: 4
broken heredoc terminators in `cross-check-m2b.sh`
(`herestring-expansion`, `alias-in-compound`, `trap-multi`,
`heredoc-fd3` each ended `EOF` instead of `CASE`, swallowing the next
case); bash side now runs with `-O expand_aliases` (non-interactive
bash does not expand aliases without it — verified: `type x` on an
alias reports "not found" otherwise, so every alias case was spuriously
failing); `run-m2b-verify.sh` rewritten to plain redirection to a fresh
log (no `tee -a`); both cross-check scripts `chmod +x`. Real dracsh
bugs fixed this run, all verified against host bash probes: (1) `select`
re-printed the menu after every body run — bash prints it once at the
start and again only after an empty line (after the body: prompt only);
(2) `select` on EOF printed no newline — bash prints `\n` to stdout on
EOF; (3) unterminated heredoc body lost its trailing newline (`cat
<<EOF` + `hello` at EOF fed cat `hello`, bash feeds `hello\n` — lexer
now appends `\n` when an unterminated body does not end with one); (4)
the unterminated-heredoc warning used `'EOF'` — bash uses backtick-quote
`` `EOF' `` (fixed in `parser.rs` + `exec.rs`).

Final verification on VPS (log `build/phase3/m2b-verify.log`,
2026-11-24 21:01–21:04 UTC): `cargo build --release --workspace` 0
warnings, `cargo fmt --check` clean, full workspace tests all ok
(dracsh lib 53/53 + integration 25/25), M2a cross-check regression
88/88, **M2b cross-check 45/45** (all 45 cases run), REPL pty smoke
5/5 (`build/phase3/pty-smoke.py`). Release binary 1,333,824 bytes.
Commit 567330f.

## 4. M3a — drac-coreutils file/text/path/misc applets — DONE 2026-11-25

Applets (24): cat, ls, cp, mv, rm, mkdir, rmdir, touch, ln, head, tail,
wc, sort, uniq, cut, tr, grep, basename, dirname, env, printenv, sleep,
yes, seq, tee. New crate `crates/drac-coreutils` (lib + multicall bin,
no external crates; `grep` reuses the dracsh regex engine; FFI in
`src/sys.rs`: `utimensat`, `localtime_r`/`strftime`, `signal`).

Verification on VPS: **14/14 lib unit + 15/15 integration tests**, 0
warnings, `cargo fmt --check` clean; parity
`build/phase3/cross-check-m3a.sh` vs busybox 1.36.1: **115/115 cases
pass** (stdout/stderr/exit code + resulting file tree; `wc` and `ls -l`
columns compared whitespace-normalised); M2a regression 88/88, M2b
45/45. Release binary 1,057,608 bytes. Commit 6c018ff.

Bugs found by the parity run, all fixed and re-verified: (1) `ls`
`/etc/passwd`+`/etc/group` parsing read field 4 instead of field 3
(group names came out numeric); (2) `ls -l` printed a "total" line for
file operands and never humanised the total with `-h`; (3) `ls -R`
omitted the `dir:` header for a single directory; (4) `grep` exited 1
on file errors (GNU: 2, error beats a match); (5) `sleep` exited 2 on
a bad interval (GNU/busybox: 1); (6) `seq` printed `1` for `seq 0.5 0.5
1.5` (GNU: `1.0`, max decimal places of the operands); (7) `sort -k`
rejected per-key `2n`/`2,3n` option letters (now `n`/`f`/`r` per key).
Also fixed en route: `cat` line loop hung on empty input; `tr -s`
squeezed on the wrong set and deleted bytes wrongly broke a squeeze
run. Busybox-build limits (not our bugs): this busybox's `cat` is
`[-nbvteA]` only, `cut` has no `--complement`, `seq` has no `-f` —
GNU behaviour, covered by the Rust integration tests. GNU-vs-busybox
diffs where drac-coreutils follows GNU: `wc` column width, `ls -l`
padding (parity normalises whitespace), old-file `ls -l` year `"%b %e
%Y"` (GNU, two spaces) vs busybox `"%b %e %Y"`; `grep` binary-file line.

## 5. M3b — drac-coreutils system applets — DONE 2026-11-25

System applets (17 new): uname, hostname, id, date, chmod, df, du, free,
ps, sync, clear, tty, sha256sum, md5sum, mktemp, readlink, realpath +
`grep -w`/`-o`, `ls -s`, `basename -z`. New `src/system.rs` (2,589
lines) + `src/hash.rs` (pure-Rust SHA-256/MD5, streaming).

Verification on VPS: **19/19 lib unit + 28/28 integration tests**, 0
warnings, `cargo fmt --check` clean; parity
`build/phase3/cross-check-m3b.sh` vs busybox 1.36.1 (GNU where busybox
lacks the option or disagrees): **126/126 cases pass** (df/free tolerant
±1–2% — live values; ps cases normalise the PID); regressions M3a
115/115, M2a 88/88, M2b 45/45. Release binary 1,289,328 bytes. Commit
75916f9.

**Correction: the design doc's earlier "M3b DONE, commit pending" claim
was written before verification — the first verify run found 3 lib test
failures (SHA-256 H[3] typo `0xa54f_ff53` → `0xa54f_f53a`; MD5 test
vector 31 hex digits, implementation correct; `human_size` unit off by
one) and the integration suite had never run (5 failures, all diagnosed
and fixed — see `docs/PHASE3-DESIGN.md` for the full list of 12
implementation bugs + test/harness fixes, incl. `chmod -R` silent skip,
`df` relative-operand, `du -m` rounding, `ps` headers, `sum -c`
warning, `io_err` " (os error N)" suffix, `hostname -d` empty-domain
newline, `ls -s` symlink suffix).** Logs on VPS
`build/phase3/m3b-verify8.log`, `m3b-parity5.log`.

## 6. M4a — sysroot link — DONE 2026-11-25

Whole workspace built against sysroot glibc 2.44 via linker wrapper
`build/phase3/x86_64-dracos-gcc` (gcc-12 `--sysroot` +
`-L$SYSROOT/usr/lib64 -L$SYSROOT/lib64`, separate `target-sysroot/`
dir so the host-linked `target/` cache is untouched) + script
`build/phase3/build-sysroot.sh` (`libxcrypt`/`build`/`verify`/`all`).

**Finding (real bug in the naive approach): plain `gcc-12 --sysroot`
resolves `-lc` to the HOST glibc 2.35** — gcc's multilib dirs are not
sysroot-prefixed and `$SYSROOT/usr/lib64` is not in its search list
(proven with `-Wl,-t`: host `/lib/x86_64-linux-gnu/libc.so.6` + host
`libc_nonshared.a`); the wrapper's `-L` flags are load-bearing.
**Correction to Phase 1:** the M2c glibc hello test therefore linked
host libc 2.35, not the sysroot — it proved the sysroot loader + libc
work at runtime (binary ran under the 2.44 loader via `--library-path`),
not link-time sysroot use; M4a is the first true sysroot link.
**libxcrypt 4.5.2** (latest stable, SHA256 `71513a31…aec071` verified
against the published `.sha256sum` — note the file also lists the
`.asc`, so only the tarball line is checked; first verify run failed on
that, fixed) built from source into the sysroot (`libcrypt.so.1` +
`crypt.h` in `$SYSROOT/usr/{lib,include}`) because glibc ≥ 2.34 no
longer ships libcrypt and draclogin needs `crypt(3)`; cross-configure
(`--host` ≠ `--build`) so configure never runs a sysroot-linked test
program. First libxcrypt link failed with `undefined reference to
__isoc23_strtoul` — glibc 2.44 headers redirect `strtoul` to it
(GLIBC_2.38), host 2.35 lacks it; the `-L` fix resolved it.

Verification on VPS (log `build/phase3/m4a-verify3.log`): cargo build
exit 0 in 2m 06s, all 8 binaries (dracsh 1,306,912 B; drac-coreutils
1,233,384 B; dracinit 692,456 B; dracgetty 480,048 B; draclogin 568,840
B; dracdev 524,168 B; draclog 472,856 B; dracbuild 447,808 B); NEEDED
correct (drac-coreutils +libm; dracinit/dracgetty/draclogin +libcrypt
— **dracinit and dracgetty also link libcrypt, so the M4b rootfs must
ship libcrypt.so.1 for them too**); max GLIBC required ≤ 2.44, and
drac-coreutils requires GLIBC_2.39 — sysroot link proven (host 2.35
cannot provide it); host loader refuses drac-coreutils
(`GLIBC_2.39 not found`); dracsh under the sysroot loader prints
`SYSROOT-DRACSH-OK`, arith=42; smoke corpus 9/9 (for/if/functions/
`[[ ]]` glob/heredoc/cmdsubst/pipe); drac-coreutils applets under the
loader all correct (printenv/ls/sort/sha256sum/md5sum/grep/uname/seq/wc/
date); draclogin's libcrypt resolves to the sysroot path. Script bugs
fixed en route: missing `pipefail` swallowed the first checksum failure
(EXIT=0 on a failed step); the first negative control used dracsh,
which only requires GLIBC_2.34 and legitimately runs under the host
loader. Commit f877dba.

## 7. M4b — Core rootfs rebuild + QEMU integration — DONE 2026-11-25

Scripts `build/phase3/`: `build-rootfs-m4b.sh` (staging copy of the
Phase 1 rootfs + sysroot binaries + units + test accounts; busybox
retained for unimplemented applets), `test-m4b-boot.py` (main + parity
scenarios, reuses the Phase 2 driver), `parity-m4b.sh` (48-case corpus,
runs under dracsh in the guest and busybox sh on the host),
`breakit-m4b.py` (job-control break-it).

**Verification on VPS: main 21/21, parity 62/62 (48/48 cases),
break-it 14/14; host regressions M2a 88/88, M2b 45/45, M3b 126/126, pty
smoke 7/7, workspace tests all pass (dracsh 54/54 lib + 25/25
integration, dracdev 11/11 lib + 3/3 live under sudo), `cargo fmt
--check` clean, 0 warnings.** Release binaries (sysroot): dracsh
1,307,576 B, drac-coreutils 1,233,376 B, dracdev 528,528 B. Commit
9eb0826.

Bugs fixed this run: (1) dracsh dropped pasted lines — `KeyParser` now
persists across `read_line` calls (was per-call, so the driver's `echo
$0` never ran); (2) dracdev nodes were 0660 root-only — well-known
devices (null/zero/full/random/urandom/tty/ptmx) now 0666, mode set
explicitly after mknod (mknod is umask-masked: 0666 → 0644 under 022),
stale modes re-chmodded (`ModeFixed`); (3) dracsh EXIT trap now fires
in `( )` subshells and `{ }` pipeline groups, and an inherited EXIT
trap no longer double-fires (cleared at fork); (4) rootfs `/tmp` now
1777 (was 2775, locked out non-root drac); (5) sysroot runtime libs in
`/lib64` (glibc's default search dirs are `/lib64` + `/usr/lib64` only
— `/lib` is not searched). Harness fixes: full-line shell-marker
expect, SIGTERM check on the stopping line, kernel printk lines
filtered from parity capture, corpus `umask 022` + `ls -1` + suppressed
redirect-error text. Open investigations (cosmetic): getty-tty1 first
attempt can fail ENOENT before coldplug finishes (dracinit restarts in
1 s, login succeeds); dracinit's SIGTERM log line sometimes truncates
to `SIG` on serial (stopping line intact, poweroff clean). New debt:
dracsh redirect-error message lacks bash's filename/line number;
`/dev/pts` not mounted in the guest; `ps` follows GNU tty names
(`pts/0`) vs busybox raw `major,minor`. Logs on VPS
`build/phase3/m4b-{verify2,rebuild3}.log`,
`logs/m4b-{main-run3,parity-run4,breakit-run}.log`.

## 8. M4c — bash 5.3 built from source — DONE 2026-11-25

Pins (both verified SHA256-identical from two mirrors, ftp.gnu.org +
ftpmirror.gnu.org): **bash 5.3** (latest stable, 2025-07-16; SHA256
`0d5cd869…50f31ba`) + **ncurses 6.6** (latest stable; SHA256
`355b4cbb…49ff11`) — ncurses is a build dependency, not a user-facing
choice: bash's bundled readline needs a termcap library and the sysroot
has none (glibc ships no termcap; the host ncurses is host-linked and
must not leak into the sysroot build). ncurses is installed into the
sysroot only (headers + shared libs); the guest terminfo database comes
from the host's architecture-independent terminfo files (228K, copied by
`build-rootfs-m4c.sh`, not built).

Scripts `build/phase3/`: `build-bash.sh` (`ncurses`/`bash`/`verify`/
`all`), `bash-corpus-m4c.sh` (19-case feature corpus, run under host
bash 5.1, staged bash 5.3 under the sysroot loader, and guest bash 5.3,
diffed byte-for-byte), `build-rootfs-m4c.sh` (M4b rootfs + `/bin/bash` +
libncursesw + terminfo db + `/bin/bash` in `/etc/shells` + corpus),
`test-m4c-boot.py` (main + bash-corpus + breakit scenarios, reuses the
M4b driver).

### 8a. The host-libtinfo incident — first build was wrong, rebuilt

The first bash build linked the **host libtinfo 6.3** and was caught by
verification, not shipped. Root cause, in two parts:

1. **ncurses 6.6 merges the terminfo code into libncursesw** (tgetent,
   tgetflag, tgetnum, tgetstr, tgoto, tputs are all exported from
   `libncursesw.so.6.6`, verified with `nm -D`) and installs **no**
   separate libtinfo/libtermcap. Bash's configure searches `-ltermcap`
   first and found one.
2. **gcc-12's own multilib dir is not sysroot-prefixed** (same class of
   bug as the M4a `-lc` finding): a `-l` absent from the sysroot
   silently resolves to a host lib — proven with a trivial
   `-ltermcap` link, which resolved to
   `/usr/lib/gcc/x86_64-linux-gnu/12/../../../x86_64-linux-gnu/
   libtermcap.so`. The staged bash resolved `libtinfo.so.6 =>
   /lib/x86_64-linux-gnu/libtinfo.so.6` (host). It ran under the sysroot
   loader on the host only because the host lib happened to be there; in
   the guest it would have failed outright.

Fix: `bash_cv_termcap_lib=libncursesw` in the configure environment
(skips configure's search; `TERMCAP_LIB` becomes `-lncursesw`,
resolved via the wrapper's `-L` into the sysroot — verified in the
configure output: "using libncursesw"). Rebuilt bash: NEEDED
`libncursesw.so.6` + `libc.so.6`, max GLIBC_2.38 (≤ 2.44, and > host
2.35 — the version-number proof applies too). **General guard added to
`build-bash.sh` verify: every `--list` resolved path must start with
`$SYSROOT`** — a bare `--list` exit 0 is not proof, because the
loader's compiled-in default dirs are absolute (`/lib64`, `/usr/lib64`)
and can still resolve a host lib on the build host. This guard applies
to any later package built the same way.

Verification on VPS (log `build/phase3/m4c-verify.log.verify`):
**linkage correct, all resolved libs under the sysroot, `--version`
`GNU bash, version 5.3.0(1)-release`, corpus identical between sysroot
bash 5.3 and host bash 5.1 (45 lines)**. Bash 5.3 upstream patch level:
base 5.3, official bash53-xxx patches NOT applied — recorded as debt
(§12).

### 8b. The missing `/dev/fd` — a real Core gap found by the guest corpus

The first guest corpus run failed 3 of 19 cases: process substitution
and `mapfile < <(...)` failed with `/dev/fd/63: No such file or
directory`, because the guest has no `/dev/fd` (bash needs it; a static
symlink in the rootfs image would be hidden by the devtmpfs mount over
`/dev`). **Fix in dracdev (not a corpus edit — hiding it would have
been a completeness violation):** after coldplug, dracdev now creates
the standard `/dev` symlinks — `fd → /proc/self/fd`, `stdin →
/proc/self/fd/0`, `stdout → /proc/self/fd/1`, `stderr →
/proc/self/fd/2` (`create_standard_links` in `crates/dracdev/src/
lib.rs`; existing correct symlink left alone, any other entry removed
without following it and replaced, a directory at the path is an error
— directories are never removed; warns if `/proc/self/fd` is not
reachable, i.e. `/proc` not mounted). Unit tests: links created +
idempotent (4/4), stale entries replaced (regular file, wrong-target
symlink), directory left untouched and counted as an error. Live test
extended (`coldplug_creates_real_nodes` now asserts all 4 links).
One pre-existing unit test needed its assertion updating
(`coldplug_skips_malformed_entries_without_mknod` asserted the dev dir
stayed empty after coldplug — now it holds exactly the 4 links, and
the test asserts that list).

The third failure was harness noise, not bash: a dracinit log line
(`restarting getty-tty1.service`, the M4b open investigation (a)) landed
mid-corpus. The M4c driver now filters timestamped `[LEVEL] dracinit:`
lines from the corpus comparison, same class as the printk filter in
M4b — bash output never matches that form.

### 8c. Final verification on VPS (image `initramfs-m4c-6.18.65-dracos.cpio.gz`, 13.7 MB, 571 entries)

| Check | Result |
|---|---|
| M4c main (boot, `bash --version` 5.3, `$BASH_VERSION`, `/bin/bash` regular file, `/etc/shells`, libncursesw in `/lib64`, terminfo linux+xterm, interactive `bash -ic` with TERM=linux, herestring, `/dev/fd` + `/dev/stdin` symlinks, clean poweroff) | **21/21 PASS** |
| M4c bash-corpus (19 cases vs host bash 5.1: arrays, assoc arrays, `=~`, brace expansion, process substitution, pipefail, string ops, arithmetic, mapfile, `printf %q`, shopt/extglob, function-local, `$'...'`, `-v`, case, until, select, heredoc, subshell scope) | **33/33 PASS, 0 case mismatches** |
| M4c break-it (missing script rc 127, unterminated quote → `unexpected EOF` rc 2, unknown TERM, TERM unset, self-`kill -9` rc 137, exit-code propagation 42, stdin script, malformed `${...}` → `bad substitution` rc 2; shell alive after every case, clean poweroff) | **18/18 PASS** |
| M4b main regression on the M4c image | 21/21 PASS |
| M4b parity regression on the M4c image (48 cases) | 62/62 PASS |
| Host cross-check regressions: M2a / M2b / M3a / M3b | 88/88, 45/45, 115/115, 126/126 PASS |
| pty smoke (REPL line editor + history + pasted lines) | 7/7 PASS |
| Workspace tests (host-linked) | all pass (dracsh 54/54 lib + 25/25 integration; dracdev 13/13 lib + 3/3 live under sudo; drac-coreutils 16+28; **166 passed, 3 ignored** (live tests, run separately) across the workspace) |
| `cargo fmt --check` clean, 0 warnings | PASS |

Notes: the first pty-smoke run in the regression batch failed 3/7 —
harness error, not a regression: it was run from `build/phase3/`, so
its default `./target/release/dracsh` did not exist
(`FileNotFoundError` on exec). Re-run from `~/dracos` with the explicit
path: 7/7. A transient `Terminated` notice appeared once between the
M2a and M2b runs in the same batch and did not reproduce on re-run
(M2a 88/88 again); no effect on any result. dracdev release binary grew
524,168 → 533,360 B (sysroot). Rootfs chroot check: all 8 binaries
resolve with no `--library-path`; chroot `bash -c` prints `bash
5.3.0(1)-release`.

## 9. Functional tests (gate) — ALL PASS

Host workspace tests: **all pass, 0 warnings, `cargo fmt --check`
clean** (VPS, 2026-11-25 ~03:00 UTC; counts in §8c). QEMU integration
on the M4c image: **main 21/21 + bash-corpus 33/33 + M4b main 21/21 +
M4b parity 62/62 = 137/137 checks**, every scenario ending in a clean
poweroff (QEMU exit 0). Cross-check parity vs host bash / busybox /
GNU: M2a 88/88, M2b 45/45, M3a 115/115, M3b 126/126, bash corpus
19/19 cases identical across bash 5.1 (host), bash 5.3 under the
sysroot loader, and bash 5.3 in the guest.

Performance-budget check (plan §5Q, Core idle ≤ 80 MB RAM; cold boot
≤ 15 s): Phase 1 baseline was 19 MB used at the shell; **no formal
re-measurement was taken this phase** — re-measure with an in-guest
`free` check and a boot timer in Phase 4.

## 10. Break-it pass (gate) — ALL PASS

- dracsh job control (M4b `breakit-m4b.py`): killed pipeline member
  (SIGKILL the `sleep`, shell stays responsive, `jobs` completes) +
  stopped foreground job resumed with `fg` — **14/14**.
- dracsh error paths (parity corpus `shell-*` cases, 48-case suite):
  unterminated quote, bad redirect, `cd` to missing dir, `read` on
  EOF, malformed `${...}` — all produce a diagnostic + non-zero exit
  with the shell alive; **62/62** on the M4c image.
- bash (M4c `breakit` scenario): missing script, unterminated quote,
  unknown/unset TERM, self-kill, exit-code propagation, stdin script,
  malformed `${...}` — **18/18**, shell alive after every case.
- In every failure case the guest degrades as designed — no hang, no
  crash of PID 1, no shell where none should exist, clean poweroff
  afterwards, 0 QEMU processes left.
- **Not covered (recorded debt):** no fork-bomb / process-count guard
  exists yet (`ulimit -u` is a per-shell setting, not a system guard) —
  a `while true; do sleep 0 & done` loop would exhaust PIDs in the
  guest. Land the guard with the Phase 5/6 resource limits.

## 11. Cybersecurity review (gate)

- **bash 5.3 (new attack surface):** `/bin/bash` mode 0755, not setuid,
  runs as the invoking user; no network listeners; reads `~/.bashrc`
  for interactive shells and `$BASH_ENV` for non-interactive ones —
  neither file exists in the test image and neither variable is set
  there, so startup is deterministic. History (`~/.bash_history`) is
  written for interactive shells only. Web check 2026-11-25 found **no
  CVE filed against bash 5.3 itself**; the nearby CVEs concern other
  products' misuse of bash — virtualenv's `activate` script putting
  untrusted text into `PS1` (CVE-2026-113723/113725) and BeyondTrust's
  `thin-scc-wrapper` feeding untrusted input into bash arithmetic
  (CVE-2026-1731). The lesson is recorded, not the risk: never feed
  untrusted strings into bash arithmetic or `PS1` in dracOS's own
  scripts. Upstream bash53-xxx patches not applied (debt, §12).
- **ncurses 6.6 / libncursesw:** library only, no setuid, no network;
  terminfo files are data (compiled entries, 42 files, 228K). The
  first-build host-linkage incident (§8a) is a build-hygiene finding,
  fixed with the sysroot-path assertion guard — no host binary or
  library ships in the image (verified: every NEEDED resolves under
  the sysroot; chroot check with no `--library-path`).
- **dracdev standard links:** fixed names only (no user input);
  existing entries are removed without following symlinks; directories
  are never removed; a wrong-target symlink is replaced, not followed.
  The links point at `/proc/self/fd*` (per-process), so no
  cross-process fd leakage is introduced.
- **Credentials (test image only, documented):** root password `dracos`
  (SHA-512 `crypt`, generated at image build) + passwordless `drac` —
  test image only; real password policy is Phase 7 (PAM). Verified:
  `/etc/shadow` mode 0600, `/etc/passwd` 0644 in the staging rootfs;
  no password string appears in any serial log; the password is not in
  the git tree (only in the rootfs build scripts as the test-image
  default, labelled as such).
- **Login:** `crypt(3)` verify with constant-time compare; locked
  accounts refused; unknown user prompted once (no user enumeration by
  flow); 3 attempts + 5 s delay (Phase 2, re-verified by the M4b
  regression on the M4c image).
- **Device manager:** `DEVNAME` validated (no absolute paths, no `..`,
  no empty components); `mknod` 0660/0666 by name, parents created,
  symlinks never followed, stale nodes replaced; malformed uevents are
  warnings, never a daemon crash (M2 unit + live tests, re-run this
  phase: 13/13 lib + 3/3 live).
- **PID 1 / supervision:** refuses to run as non-PID-1 (exit 2);
  restart rate limit (5 in 60 s) prevents respawn loops; unit parser
  rejects unknown sections and logs unknown keys; dependency cycles and
  missing `Requires` are fatal → rescue shell, never a half-booted
  system (Phase 2, unchanged).
- **Isolation:** QEMU tests use `-net none` (default e1000 NIC is not
  attached); no `-drive`, `-virtfs`, `-9p`, or host-device passthrough;
  no network services exist yet in Core.
- **Secrets scan:** no passwords/API keys in the git tree; only
  `.keys/dracos-repo-signing.key` (Phase 0, 600, gitignored) as before.
- **Carried debt (not gate-blockers for Phase 3):** KEXEC=y in the dev
  kernel config, unsigned kernel modules, audit subsystem disabled
  (Phase 1 debt, unchanged); services run as root in Core (`dracdev`
  needs `mknod` privilege; `User=` support exists in the unit format
  but no service drops privileges yet — Phase 7 hardening); no socket
  activation / timers yet (Phase 5/6); bash53-xxx upstream patches not
  applied; no fork-bomb guard (§10).
- No telemetry, no licensing/activation anywhere in the build.

## 12. Completeness debt (new in Phase 3)

- dracsh: no `pipefail`; arithmetic has no `**`, `++`/`--`, assignment
  operators, comma operator; arithmetic *syntax*-error messages don't
  match bash's (only the div-by-zero message does); interactive `$-`
  letters (`i`/`m`/`s`/`H`) not tracked; `export FOO=$(false)` does not
  report the substitution's status; no `**` glob, no extended globs;
  DEBUG/RETURN traps unsupported; `history -n` treated as `-r`; PS1
  with ANSI escapes mispositions the editor cursor (no `\[ \]`
  handling); heredoc inside an alias value is edge-untested;
  redirect-error message lacks bash's filename/line number.
- drac-coreutils: `hostname -i`/`-I` not implemented; `date -d` accepts
  only `@N` and `YYYY-MM-DD[ HH:MM[:SS]]` (no `tomorrow`, no month
  names); `ps -o` field set is busybox's exact list (no `pcpu`); `ps`
  etime format for >1 day is `Nd` (busybox); `du` hard links counted
  once for totals; `free -t` prints only total/used/free on the Total
  row; `date -I` uses the local GMT offset via `tm_gmtoff`; `sum -c`
  prints GNU's `FAILED open or read` for missing files where busybox
  prints `FAILED` + a stderr `can't open` line; `ps` comm prints the
  full name where busybox truncates kernel-thread names to 15 chars
  (GNU behaviour); `chmod` usage errors other than invalid mode still
  exit 2 (project convention) where GNU/busybox exit 1; Rust binaries
  panic on EPIPE when stdout closes early (e.g. `drac-coreutils --list
  | head -5` prints a `failed printing to stdout: Broken pipe` panic
  after the wanted output — standard Rust `print!` behaviour, GNU
  tools exit silently; observed 2026-11-25, fix by ignoring SIGPIPE /
  handling EPIPE in the multicall entry).
- Integration: `/dev/pts` not mounted in the guest (pty support
  pending, Phase 5+); getty-tty1 first attempt can fail ENOENT before
  coldplug finishes (dracinit restarts in 1 s, login succeeds — proper
  fix is a coldplug-oneshot split or a getty open-retry, deferred);
  dracinit's SIGTERM log line sometimes truncates to `SIG` on serial
  (stopping line intact, poweroff clean); bash 5.3 base release, no
  upstream patches applied; no fork-bomb guard.
- Licence: plan recommends GPL-3.0 for dracOS's own code; owner
  decision still open (workspace Cargo.toml declares GPL-3.0-or-later
  provisionally).

## 13. Disk / environment at phase end

- VPS disk: **5.0 GB free (89% used)** — kernel tree 1.9 GB kept
  (later out-of-tree module builds); M4b/M4c initramfs images kept on
  the VPS as test evidence (11.3 MB + 13.7 MB). Disk remains the binding
  constraint; the Phase 0 cleanup question (nxtsOS/VPN/Android SDK) is
  still owner-gated and untouched.
- WireGuard verified untouched this run: wg0 UP 10.8.0.1/24, wg1 UP
  10.66.0.1/24, UDP 51820/51821 listening (`ip link` + `ss`; the
  `wg-quick@wg0` systemd unit shows inactive — wg0 was brought up
  outside systemd, only wg-quick@wg1 is a service; the interfaces
  themselves are UP with the right addresses, which is the check that
  matters).
- Build screen sessions from this phase (`dracos-ncurses`,
  `dracos-bash`, `dracos-bash2`) were quit after their builds finished;
  no long builds are running at phase end.

## 14. Gate verdict

Build ✓ (workspace release + sysroot build, 0 warnings; rootfs-m4c
packs cleanly) · Functional tests ✓ (host all pass, QEMU 137/137,
parity 88+45+115+126+19 cases) · Break-it ✓ (M4b 14/14, parity
adversarial cases, M4c 18/18) · Security review ✓ (findings as debt
above) · Report ✓ · Commit ✓ (see git log).

**Phase 3: DONE** — Core tools & shell: `dracsh` (POSIX-mode + modern
interactive features) is the default shell, `drac-coreutils` (42
applets) replaces busybox for everything it implements, bash 5.3 is
available as `/bin/bash`, all linked against sysroot glibc 2.44, and the
Core rootfs boots multi-user in QEMU with the full parity suite passing.
Next: Phase 4 — Storage complete (filesystems, `dracdisk`, encryption,
snapshots/rollback, quotas, zram) via watchdog.
