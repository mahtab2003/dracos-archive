#!/usr/bin/env python3
"""dracOS Phase 10 M1 — translate the dracbox x86_64 seccomp allow/deny
lists to i386 syscall numbers.

Reads the x86_64 lists from crates/dracbox/src/seccomp.rs (the number
is ignored; the NAME in the trailing comment is the key) and looks each
name up in the i386 kernel header (asm/unistd_32.h, copied from the
VPS cross headers). Prints Rust const arrays for the i386 target.

Name renames below are the cases where glibc on i386 uses the *64 /
*32 / mmap2 variant of the call, or where the x86_64 name does not
exist on i386 at all. Anything not in the map must exist verbatim in
the header, or the script fails loudly — a silent wrong number would
be a sandbox hole (too permissive) or a dead sandbox (too strict).

The socket family needs one extra entry: i386 has both the socketcall
multiplexor (102) and the individual socket syscalls (359-373). glibc
2.44 on i386 uses the individual ones; socketcall is added as well
because it is semantically identical to them (same operations, same
args) — allowing it widens nothing beyond the x86_64 allowlist.

Usage: gen-i386-allowlist.py [seccomp.rs] [unistd_32.h]
"""
import re
import sys

# x86_64 name -> i386 name (None = drop: no i386 equivalent).
RENAME = {
    "mmap": "mmap2",          # glibc mmap() on i386 calls mmap2
    "newfstatat": "fstatat64",
    "fadvise64": "fadvise64_64",
    "stat": "stat64",
    "fstat": "fstat64",
    "lstat": "lstat64",
    "statfs": "statfs64",
    "fstatfs": "fstatfs64",
    "getdents": "getdents64",  # glibc readdir() uses getdents64
    "fcntl": "fcntl64",        # glibc fcntl() uses fcntl64
    "truncate": "truncate64",
    "ftruncate": "ftruncate64",
    "getrlimit": "ugetrlimit",  # glibc getrlimit() uses ugetrlimit
    "getuid": "getuid32",
    "getgid": "getgid32",
    "geteuid": "geteuid32",
    "getegid": "getegid32",
    "getgroups": "getgroups32",
    "getresuid": "getresuid32",
    "getresgid": "getresgid32",
    "sendfile": "sendfile64",  # glibc sendfile() uses sendfile64
    "arch_prctl": None,        # x86_64-only; no i386 equivalent
    # SysV IPC on i386 goes through the ipc(2) multiplexor (117):
    # there is no plain semop syscall. Allowing ipc adds only semop
    # + semtimedop beyond the IPC calls already allowed individually
    # (semget/semctl/shm*/msg* have their own numbers, 393-402).
    "semop": "ipc",
    # glibc 2.34+ semtimedop() on i386 (64-bit time_t) uses
    # semtimedop_time64, not the ipc multiplexor.
    "semtimedop": "semtimedop_time64",
    # glibc accept() on i386 calls accept4 with flags 0; there is
    # no plain accept syscall (accept4 is 364).
    "accept": "accept4",
    # kexec_file_load does not exist on i386 (only kexec_load, 283,
    # which the denylist already carries) — nothing to deny.
    "kexec_file_load": None,
}

EXTRA_I386 = [
    (102, "socketcall"),  # multiplexor for the socket family (see header)
]


def parse_header(path):
    table = {}
    with open(path) as f:
        for line in f:
            m = re.match(r"#define __NR_(\w+)\s+(\d+)", line)
            if m:
                table[m.group(1)] = int(m.group(2))
    return table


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


def translate(entries, table, label):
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
        if base not in table:
            missing.append(name)
            continue
        out.append((table[base], name))
    if missing:
        raise SystemExit(f"{label}: no i386 number for: {', '.join(missing)}")
    for name in dropped:
        print(f"# dropped (no i386 equivalent): {name}", file=sys.stderr)
    return out


def main():
    seccomp = sys.argv[1] if len(sys.argv) > 1 else "crates/dracbox/src/seccomp.rs"
    header = sys.argv[2] if len(sys.argv) > 2 else "/tmp/unistd_32.h"
    table = parse_header(header)
    with open(seccomp) as f:
        src = f.read()
    allow = translate(parse_list(src, "ALLOWLIST_X86_64"), table, "ALLOWLIST")
    deny = translate(parse_list(src, "DENYLIST_X86_64"), table, "DENYLIST")
    allow += EXTRA_I386
    allow = sorted(set(allow))
    deny = sorted(set(deny))
    # The clone special case: clone is in DENYLIST (x86_64 56) and is
    # handled by the arg-checked block, never the plain scan. On i386
    # it is 120; keep it out of the plain allowlist either way.
    clone_nr = table["clone"]
    assert clone_nr not in [n for n, _ in allow], "clone in plain allowlist"
    print("/// i386 syscall numbers allowed inside the sandbox.")
    print("/// Generated by build/phase10/gen-i386-allowlist.py from the")
    print("/// x86_64 ALLOWLIST + asm/unistd_32.h — do not hand-edit.")
    print("pub const ALLOWLIST_I386: &[u32] = &[")
    width = len(str(max(n for n, _ in allow)))
    for nr, name in allow:
        # rustfmt aligns trailing comments: comma stays glued to the
        # number, the padding goes after it.
        print(f"    {nr},{' ' * (width - len(str(nr)) + 1)}// {name}")
    print("];")
    print()
    print("/// i386 numbers for the never-allow set (defense-in-depth).")
    print("pub const DENYLIST_I386: &[u32] = &[")
    width = len(str(max(n for n, _ in deny)))
    for nr, name in deny:
        print(f"    {nr},{' ' * (width - len(str(nr)) + 1)}// {name}")
    print("];")
    print()
    print(f"// i386 clone (arg-checked block, never plain): {clone_nr}")
    print(f"// allow {len(allow)} syscalls, deny {len(deny)}")
    print(f"// overlap check: {sorted(set(n for n, _ in allow) & set(n for n, _ in deny)) or 'none'}")


if __name__ == "__main__":
    main()
