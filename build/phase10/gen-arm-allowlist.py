#!/usr/bin/env python3
"""dracOS Phase 10 M3 — translate the dracbox x86_64 seccomp allow/deny
lists to ARM EABI (armv7) syscall numbers.

Reads the x86_64 lists from crates/dracbox/src/seccomp.rs (the number
is ignored; the NAME in the trailing comment is the key) and looks each
name up in the ARM EABI syscall table (arch/arm/tools/syscall.tbl,
copied from the VPS kernel tree build/phase10/src/linux-6.18.65 —
only abi `common`/`eabi` count; `oabi` entries are the old ABI and
do not exist on EABI). Prints Rust const arrays for the armv7 target.

Name renames below are the cases where glibc on ARM EABI uses the
*64 / *32 / mmap2 / *at / _time64 variant of the call, or where the
x86_64 name does not exist on ARM EABI at all. Anything not in the
map must exist verbatim in the table, or the script fails loudly — a
silent wrong number would be a sandbox hole (too permissive) or a
dead sandbox (too strict).

Two ARM EABI facts shape the map (both mirror the i386 port, M1):
  1. The legacy *at-less calls exist on ARM, but glibc routes
     stat/fstat/lstat through the *64 variants and open/creat
     through openat; the *64 renames below are the ones whose
     target is NOT already a separate entry in the x86_64 list
     (stat64, fstat64, ...). Where both variants are separate
     entries (open/openat, poll/ppoll, ...), verbatim translation
     covers both numbers and no rename is needed.
  2. glibc 2.44 on 32-bit targets calls the _time64 syscalls, not
     the plain ones — PROVEN 2026-11-29 by strace against the i686
     sysroot glibc (clock_getres_time64 and clock_nanosleep_time64
     issued; clock_gettime/gettimeofday go through the vDSO and
     never reach the filter). TIME64_DUAL therefore allows BOTH
     the plain number and its _time64 twin for every affected
     name: the plain one is what Rust std calls directly (libc
     crate numbers), the twin is what glibc calls. Allowing the
     twin widens nothing beyond the x86_64 allowlist — same
     operation, 64-bit time argument (the i386 port's socketcall
     reasoning). The same dual rule was back-ported to
     gen-i386-allowlist.py in this commit: the M1 filter had the
     same latent gap (it allowed clock_gettime 265 but glibc
     calls clock_gettime64 403; the M1 smoke passed only because
     dracsh -c never calls a time64 syscall).

The socket family needs NO extra entry (contrast i386): ARM EABI
has no socketcall/ipc multiplexor at all (both are oabi-only), so
the individual socket syscalls (281+) translate directly, exactly
as on x86_64 — and SysV IPC's semop (298) is its own syscall, not
the ipc multiplexor, so no rename there either.

One ARM-only extra: __ARM_NR_set_tls (0x0f0005). ARM EABI TLS
setup uses this private syscall number (there is no set_thread_area
on ARM — 254/255 are reserved, unimplemented); glibc's loader
calls it at startup, before main, so a filtered child dies SIGSYS
without it. It is the ARM analogue of i386's set_thread_area (252),
which the x86_64 list carries verbatim.

One more dual: lseek. glibc on 32-bit ARM implements lseek() via
_llseek (140), while a raw SYS_lseek call uses 19 — DUAL allows
both, the same operation through either entry point (proven
2026-11-30: the loader _llseeks at startup; without 140 every
dynamic armv7 child died SIGSYS before main).

Usage: gen-arm-allowlist.py [seccomp.rs] [syscall.tbl]
"""
import re
import sys

# x86_64 name -> ARM EABI name (None = drop: no ARM EABI equivalent).
RENAME = {
    "mmap": "mmap2",          # glibc mmap() on ARM calls mmap2
    "stat": "stat64",
    "fstat": "fstat64",
    "lstat": "lstat64",
    "newfstatat": "fstatat64",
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
    "fadvise64": "arm_fadvise64_64",  # ARM name for fadvise64_64
    # glibc sync_file_range() on ARM calls the arm_sync_file_range
    # entry point (sys_sync_file_range2).
    "sync_file_range": "arm_sync_file_range",
    # glibc accept() on ARM calls accept4 with flags 0.
    "accept": "accept4",
    # glibc 2.34+ semtimedop() on 32-bit (64-bit time_t) uses
    # semtimedop_time64, not semtimedop.
    "semtimedop": "semtimedop_time64",
    # No ARM EABI number: select is oabi-only (pselect6 is the
    # EABI call); time/alarm are oabi-only (glibc routes through
    # clock_gettime/setitimer); arch_prctl is x86-only;
    # set/get_thread_area are reserved numbers, unimplemented
    # (ARM TLS uses __ARM_NR_set_tls, see EXTRA_ARM); iopl/ioperm
    # are x86-only; memfd_secret is 447-reserved, unimplemented.
    "select": "pselect6",
    "time": None,
    "alarm": None,
    "arch_prctl": None,
    "set_thread_area": None,
    "get_thread_area": None,
    "iopl": None,
    "ioperm": None,
    "memfd_secret": None,
}

# x86_64 name -> ARM EABI _time64 twin, allowed ALONGSIDE the plain
# number (see module docstring: glibc calls the twin, Rust std calls
# the plain number). Keyed on the x86_64 name; the twin is looked up
# in the table and must exist, or the script fails loudly.
TIME64_DUAL = {
    "clock_gettime": "clock_gettime64",
    "clock_settime": "clock_settime64",
    "clock_getres": "clock_getres_time64",
    "clock_nanosleep": "clock_nanosleep_time64",
    "nanosleep": "clock_nanosleep_time64",  # glibc nanosleep() routes here
    "gettimeofday": "clock_gettime64",  # glibc gettimeofday() w/o vDSO
    "timer_gettime": "timer_gettime64",
    "timer_settime": "timer_settime64",
    "timerfd_gettime": "timerfd_gettime64",
    "timerfd_settime": "timerfd_settime64",
    "utimensat": "utimensat_time64",
    "futimesat": "utimensat_time64",
    "pselect6": "pselect6_time64",
    "ppoll": "ppoll_time64",
    "io_pgetevents": "io_pgetevents_time64",
    "recvmmsg": "recvmmsg_time64",
    "mq_timedsend": "mq_timedsend_time64",
    "mq_timedreceive": "mq_timedreceive_time64",
    "semtimedop": "semtimedop_time64",
    "rt_sigtimedwait": "rt_sigtimedwait_time64",
    "futex": "futex_time64",
    "sched_rr_get_interval": "sched_rr_get_interval_time64",
}

EXTRA_ARM = [
    # __ARM_NR_set_tls (0x0f0005): ARM EABI TLS setup (see header).
    (0x0F0005, "set_tls"),
]

# x86_64 name -> ARM EABI twin, allowed ALONGSIDE the plain number
# (same operation, different entry point — cf. TIME64_DUAL above).
# glibc on 32-bit ARM implements lseek()/lseek64() via _llseek (140):
# PROVEN 2026-11-30 by qemu -strace of the armv7 sysroot dracsh — the
# loader _llseeks inside a shared library at startup, so a filtered
# dynamic child died SIGSYS before main (boot run 3: 53/55, both
# dracbox checks; static busybox was fine, RC=0). A raw SYS_lseek
# call uses 19, so both numbers stay allowed.
DUAL = {
    "lseek": "_llseek",
}


def parse_table(path):
    """syscall.tbl -> {name: number} for abi common/eabi only."""
    table = {}
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split()
            if len(parts) < 3:
                continue
            num, abi, name = parts[0], parts[1], parts[2]
            if abi not in ("common", "eabi"):
                continue
            table[name] = int(num)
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
        # The _time64 twin, where glibc calls it instead of the plain
        # number (TIME64_DUAL is keyed on the x86_64 name).
        twin = TIME64_DUAL.get(name.split()[0])
        if twin is not None:
            if twin not in table:
                raise SystemExit(f"{label}: no ARM number for time64 twin {twin} (of {name})")
            out.append((table[twin], f"{twin} (time64 twin of {name.split()[0]})"))
        # The DUAL twin, where glibc calls a different entry point for
        # the same operation (DUAL is keyed on the x86_64 name).
        dual = DUAL.get(name.split()[0])
        if dual is not None:
            if dual not in table:
                raise SystemExit(f"{label}: no ARM number for twin {dual} (of {name})")
            out.append((table[dual], f"{dual} (twin of {name.split()[0]})"))
    if missing:
        raise SystemExit(f"{label}: no ARM EABI number for: {', '.join(missing)}")
    for name in dropped:
        print(f"# dropped (no ARM EABI equivalent): {name}", file=sys.stderr)
    return out


def main():
    seccomp = sys.argv[1] if len(sys.argv) > 1 else "crates/dracbox/src/seccomp.rs"
    table_path = sys.argv[2] if len(sys.argv) > 2 else "build/phase10/syscall-arm.tbl"
    table = parse_table(table_path)
    with open(seccomp) as f:
        src = f.read()
    allow = translate(parse_list(src, "ALLOWLIST_X86_64"), table, "ALLOWLIST")
    deny = translate(parse_list(src, "DENYLIST_X86_64"), table, "DENYLIST")
    allow += EXTRA_ARM
    allow = sorted(set(allow))
    deny = sorted(set(deny))
    # The clone special case: clone is in DENYLIST (x86_64 56) and is
    # handled by the arg-checked block, never the plain scan. On ARM
    # it is 120; keep it out of the plain allowlist either way.
    clone_nr = table["clone"]
    assert clone_nr not in [n for n, _ in allow], "clone in plain allowlist"
    print("/// ARM EABI syscall numbers allowed inside the sandbox.")
    print("/// Generated by build/phase10/gen-arm-allowlist.py from the")
    print("/// x86_64 ALLOWLIST + arch/arm/tools/syscall.tbl (6.18.65) — do not hand-edit.")
    print("pub const ALLOWLIST_ARM: &[u32] = &[")
    width = len(str(max(n for n, _ in allow)))
    for nr, name in allow:
        # rustfmt aligns trailing comments: comma stays glued to the
        # number, the padding goes after it.
        print(f"    {nr},{' ' * (width - len(str(nr)) + 1)}// {name}")
    print("];")
    print()
    print("/// ARM EABI numbers for the never-allow set (defense-in-depth).")
    print("pub const DENYLIST_ARM: &[u32] = &[")
    width = len(str(max(n for n, _ in deny)))
    for nr, name in deny:
        print(f"    {nr},{' ' * (width - len(str(nr)) + 1)}// {name}")
    print("];")
    print()
    print(f"// ARM clone (arg-checked block, never plain): {clone_nr}")
    print(f"// allow {len(allow)} syscalls, deny {len(deny)}")
    print(f"// overlap check: {sorted(set(n for n, _ in allow) & set(n for n, _ in deny)) or 'none'}")


if __name__ == "__main__":
    main()
