#!/usr/bin/env python3
"""dracOS Phase 10 M2 — translate the dracbox x86_64 seccomp allow/deny
lists to aarch64 syscall numbers.

Reads the x86_64 lists from crates/dracbox/src/seccomp.rs (the number
is ignored; the NAME in the trailing comment is the key) and looks each
name up in the aarch64 generic-ABI kernel header
(include/uapi/asm-generic/unistd.h, copied from the VPS kernel tree
build/phase10/src/linux-6.18.65). Prints Rust const arrays for the
aarch64 target.

The generic ABI differs from x86_64 in three ways, all handled here:
  1. The legacy *at-less calls do not exist (open, stat, chmod,
     link, unlink, mkdir, rename, ...): glibc uses the *at variants.
  2. Several calls exist only under their `__NR3264_*` number
     (fcntl 25, statfs 43, fstat 80, mmap 222, ...): those ARE the
     native aarch64 numbers (`__SC_COMP_3264` entries in the
     header), not compat aliases — the lookup falls through to
     them. `stat`/`lstat` have NO number at all (`__NR3264_stat`
     is not defined): glibc routes them through newfstatat (79).
  3. glibc uses the modern variants (dup3, pipe2, ppoll, pselect6,
     epoll_create1, epoll_pwait, eventfd2, signalfd4, inotify_init1,
     utimensat, getdents64) and routes fork/vfork/time/alarm/pause
     through clone(2), clock_gettime, setitimer and ppoll/
     rt_sigsuspend — all already in the list.

Name renames below are the cases where the x86_64 name does not
exist on aarch64 at all. Anything not in the map must exist verbatim
in the header (directly or in the `__NR3264_` namespace), or the
script fails loudly — a silent wrong number would be a sandbox hole
(too permissive) or a dead sandbox (too strict).

There is no socketcall multiplexor on aarch64: the individual socket
syscalls (socket, bind, connect, ...) exist with their own numbers
and are translated directly, exactly as on x86_64.

Usage: gen-aarch64-allowlist.py [seccomp.rs] [unistd.h]
"""
import re
import sys

# x86_64 name -> aarch64 name (None = drop: no aarch64 equivalent).
RENAME = {
    # Legacy *at-less calls: glibc on aarch64 uses the *at variants.
    "open": "openat",
    "creat": "openat",
    "stat": "fstatat",       # no stat(2) on the generic ABI
    "lstat": "fstatat",       # glibc routes both through newfstatat
    "newfstatat": "fstatat",  # __NR3264_fstatat = 79
    "access": "faccessat",
    "chmod": "fchmodat",
    "link": "linkat",
    "unlink": "unlinkat",
    "symlink": "symlinkat",
    "readlink": "readlinkat",
    "mkdir": "mkdirat",
    "rename": "renameat",
    "rmdir": "unlinkat",
    # glibc readdir() uses getdents64.
    "getdents": "getdents64",
    # Modern variants: glibc uses these on aarch64.
    "dup2": "dup3",
    "pipe": "pipe2",
    "poll": "ppoll",
    "select": "pselect6",
    "epoll_create": "epoll_create1",
    "epoll_wait": "epoll_pwait",
    "eventfd": "eventfd2",
    "signalfd": "signalfd4",
    "inotify_init": "inotify_init1",
    "futimesat": "utimensat",
    "utimes": "utimensat",
    "getpgrp": "getpgid",
    # No aarch64 equivalent: glibc routes these through clone(2)
    # (fork/vfork), clock_gettime (time), setitimer (alarm) or
    # ppoll/rt_sigsuspend (pause) — all already in the list.
    "fork": None,
    "vfork": None,
    "time": None,
    "alarm": None,
    "pause": None,
    # x86-only.
    "arch_prctl": None,
    "set_thread_area": None,
    "get_thread_area": None,
    "pkey_mprotect": None,
    "pkey_alloc": None,
    "pkey_free": None,
    # Denylist renames/drops.
    "mknod": "mknodat",
    "ioperm": None,  # no ioperm/iopl on aarch64 — nothing to deny
    "iopl": None,
}


def parse_header(path):
    table = {}
    table3264 = {}
    with open(path) as f:
        for line in f:
            m = re.match(r"#define __NR_(\w+)\s+(\d+)", line)
            if m:
                table[m.group(1)] = int(m.group(2))
            m = re.match(r"#define __NR3264_(\w+)\s+(\d+)", line)
            if m:
                table3264[m.group(1)] = int(m.group(2))
    return table, table3264


def lookup(name, table, table3264):
    if name in table:
        return table[name]
    if name in table3264:
        return table3264[name]
    return None


def parse_list(src, name):
    m = re.search(
        r"pub const " + name + r": &\[[^\]]*\] = &\[([^\]]*)\];", src, re.S
    )
    if not m:
        raise SystemExit(f"{name} not found in seccomp.rs")
    entries = []
    for line in m.group(1).splitlines():
        line = line.strip()
        if not line or line.startswith("//"):
            continue
        num = re.match(r"(\d+),", line)
        comment = re.search(r"//\s*(.+?)\s*(?:—|$)", line)
        if not num:
            continue
        entries.append((int(num.group(1)), comment.group(1).strip() if comment else ""))
    return entries


def translate(entries, table, table3264, label):
    out = []
    missing = []
    dropped = []
    for _old_nr, name in entries:
        base = name.split()[0]  # "clone — allowed only ..." -> "clone"
        if base in RENAME:
            target = RENAME[base]
            if target is None:
                dropped.append(name)
                continue
            base = target
        nr = lookup(base, table, table3264)
        if nr is None:
            missing.append(name)
            continue
        out.append((nr, name))
    if missing:
        raise SystemExit(f"{label}: no aarch64 number for: {', '.join(missing)}")
    for name in dropped:
        print(f"# dropped (no aarch64 equivalent): {name}", file=sys.stderr)
    return out


def main():
    seccomp = sys.argv[1] if len(sys.argv) > 1 else "crates/dracbox/src/seccomp.rs"
    header = sys.argv[2] if len(sys.argv) > 2 else "/tmp/unistd_aarch64.h"
    table, table3264 = parse_header(header)
    with open(seccomp) as f:
        src = f.read()
    allow = translate(parse_list(src, "ALLOWLIST_X86_64"), table, table3264, "ALLOWLIST")
    deny = translate(parse_list(src, "DENYLIST_X86_64"), table, table3264, "DENYLIST")
    allow = sorted(set(allow))
    deny = sorted(set(deny))
    # The clone special case: clone is in DENYLIST (x86_64 56) and is
    # handled by the arg-checked block, never the plain scan. On
    # aarch64 it is 220; keep it out of the plain allowlist either way.
    clone_nr = lookup("clone", table, table3264)
    assert clone_nr not in [n for n, _ in allow], "clone in plain allowlist"
    print("/// aarch64 syscall numbers allowed inside the sandbox.")
    print("/// Generated by build/phase10/gen-aarch64-allowlist.py from the")
    print("/// x86_64 ALLOWLIST + asm-generic/unistd.h — do not hand-edit.")
    print("pub const ALLOWLIST_AARCH64: &[u32] = &[")
    width = len(str(max(n for n, _ in allow)))
    for nr, name in allow:
        # rustfmt aligns trailing comments: comma stays glued to the
        # number, the padding goes after it.
        print(f"    {nr},{' ' * (width - len(str(nr)) + 1)}// {name}")
    print("];")
    print()
    print("/// aarch64 numbers for the never-allow set (defense-in-depth).")
    print("pub const DENYLIST_AARCH64: &[u32] = &[")
    width = len(str(max(n for n, _ in deny)))
    for nr, name in deny:
        print(f"    {nr},{' ' * (width - len(str(nr)) + 1)}// {name}")
    print("];")
    print()
    print(f"// aarch64 clone (arg-checked block, never plain): {clone_nr}")
    print(f"// allow {len(allow)} syscalls, deny {len(deny)}")
    print(f"// overlap check: {sorted(set(n for n, _ in allow) & set(n for n, _ in deny)) or 'none'}")


if __name__ == "__main__":
    main()
