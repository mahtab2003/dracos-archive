//! Seccomp default-deny filter for the sandboxed process.
//!
//! Built as classic BPF (`sock_filter` array) and installed with
//! `seccomp(2)` immediately before `execve` — every setup syscall
//! (unshare, mount, prctl) happens first, so the filter only governs
//! the sandboxed program.
//!
//! Structure:
//!   1. Load `arch` from `seccomp_data`; anything but the build
//!      target's arch is killed (the filter is arch-specific; a
//!      32-bit compat syscall must never slip past an x86_64
//!      filter, and vice versa — the i386 filter is a separate
//!      allowlist, translated from the x86_64 one by
//!      `build/phase10/gen-i386-allowlist.py`, Phase 10 M1, and
//!      the aarch64 one by `build/phase10/gen-aarch64-allowlist.py`,
//!      Phase 10 M2, from asm-generic/unistd.h, and the ARM EABI one
//!      by `build/phase10/gen-arm-allowlist.py`, Phase 10 M3, from
//!      arch/arm/tools/syscall.tbl).
//!   2. Load the syscall number; a linear `JEQ` scan over the
//!      allowlist; a match returns `SECCOMP_RET_ALLOW`.
//!   3. `clone(2)` is special-cased: it is allowed only when none of
//!      the namespace-creation bits is set in `args[0]` (checked with
//!      a BPF `AND` over the low 32 bits of `args[0]` at offset 16).
//!      `clone3`, `unshare`, `setns`, `bpf`, `ptrace`, `mount`,
//!      `init_module`, `keyctl`, `reboot`, `kexec_load`, `io_uring_*`,
//!      `open_tree`/`move_mount`/`fsopen` and friends are simply not
//!      in the allowlist, so they die with `SIGSYS`.
//!   4. Anything else returns `SECCOMP_RET_KILL_PROCESS`.
//!
//! The allowlist is deliberately the set a dynamically-linked glibc
//! binary needs for ordinary work (shell, coreutils, Python): file,
//! process, signal, timer, socket, epoll, inotify and futex calls.
//! Deliberately absent on top of the escape set above: `openat2`,
//! `sync`, `setuid`/`setgid` family, `capset`, `mknod`, `chroot`,
//! `pivot_root`, `swapon`, `acct`, `name_to_handle_at`,
//! `open_by_handle_at`, `process_vm_readv/writev`, `pidfd_getfd`,
//! `memfd_secret`, `userfaultfd`, `landlock_*`, `fanotify_*`,
//! `clock_settime`, `setgroups`. If a legitimate program needs one
//! of these, it dies loudly (SIGSYS) instead of silently escaping —
//! that is the v1 contract, recorded in the design doc.

#[cfg(target_arch = "aarch64")]
use crate::sys::AUDIT_ARCH_AARCH64;
#[cfg(target_arch = "arm")]
use crate::sys::AUDIT_ARCH_ARM;
#[cfg(target_arch = "x86")]
use crate::sys::AUDIT_ARCH_I386;
#[cfg(target_arch = "x86_64")]
use crate::sys::AUDIT_ARCH_X86_64;
use crate::sys::{SockFilter, CLONE_NEWNS_MASK, SECCOMP_RET_ALLOW, SECCOMP_RET_KILL_PROCESS};

/// The audit arch of this build's target: the filter only ever
/// allows syscalls of its own arch.
#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH_NATIVE: u32 = AUDIT_ARCH_X86_64;
#[cfg(target_arch = "x86")]
const AUDIT_ARCH_NATIVE: u32 = AUDIT_ARCH_I386;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH_NATIVE: u32 = AUDIT_ARCH_AARCH64;
#[cfg(target_arch = "arm")]
const AUDIT_ARCH_NATIVE: u32 = AUDIT_ARCH_ARM;

/// The `clone(2)` number on this arch (56 on x86_64, 120 on i386)
/// — the one syscall handled by the arg-checked block, never by
/// the plain allowlist scan.
#[cfg(target_arch = "x86_64")]
const CLONE_NR: u32 = 56;
#[cfg(target_arch = "x86")]
const CLONE_NR: u32 = 120;
#[cfg(target_arch = "aarch64")]
const CLONE_NR: u32 = 220;
#[cfg(target_arch = "arm")]
const CLONE_NR: u32 = 120;

// BPF instruction classes / operations (linux/filter.h).
const BPF_LD: u16 = 0x00;
const BPF_JMP: u16 = 0x05;
const BPF_RET: u16 = 0x06;
const BPF_ALU: u16 = 0x04;
const BPF_W: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_JEQ: u16 = 0x10;
const BPF_K: u16 = 0x00;
const BPF_AND: u16 = 0x50;
// NOTE: there is deliberately NO `BPF_A` constant here. A seccomp
// verdict is a constant action (ALLOW / KILL_PROCESS), so every RET
// must be `BPF_RET | BPF_K` (0x06: return the immediate `k`).
// `BPF_RET | BPF_A` (0x16) returns the accumulator instead — and at
// a RET the accumulator holds the syscall number just loaded, so
// the action becomes (nr & 0x7fff0000) == 0, i.e.
// SECCOMP_RET_KILL_THREAD, and every syscall dies with SIGSYS.
// That exact bug shipped in the first M6 cut (verify run 1: e2e
// 17/34, every sandboxed run rc 159; proven with a C probe that a
// 1-instruction RET|A filter kills getpid, while the identical
// program with RET|K works, and libseccomp's filter uses RET|K);
// `all_ret_instructions_return_the_immediate` pins the encoding.

/// x86_64 syscall numbers allowed inside the sandbox.
pub const ALLOWLIST_X86_64: &[u32] = &[
    0,  // read
    1,  // write
    2,  // open
    3,  // close
    4,  // stat
    5,  // fstat
    6,  // lstat
    7,  // poll
    8,  // lseek
    9,  // mmap
    10, // mprotect
    11, // munmap
    12, // brk
    13, // rt_sigaction
    14, // rt_sigprocmask
    15, // rt_sigreturn
    16, // ioctl
    17, // pread64
    18, // pwrite64
    19, // readv
    20, // writev
    21, // access
    22, // pipe
    23, // select
    24, // sched_yield
    25, // mremap
    26, // msync
    27, // mincore
    28, // madvise
    29, // shmget
    30, // shmat
    31, // shmctl
    32, // dup
    33, // dup2
    34, // pause
    35, // nanosleep
    36, // getitimer
    37, // alarm
    38, // setitimer
    39, // getpid
    40, // sendfile
    41, // socket
    42, // connect
    43, // accept
    44, // sendto
    45, // recvfrom
    46, // sendmsg
    47, // recvmsg
    48, // shutdown
    49, // bind
    50, // listen
    51, // getsockname
    52, // getpeername
    53, // socketpair
    54, // setsockopt
    55, // getsockopt
    // 56 clone — special-cased below, not in the plain list.
    57,  // fork
    58,  // vfork
    59,  // execve
    60,  // exit
    61,  // wait4
    62,  // kill
    63,  // uname
    64,  // semget
    65,  // semop
    66,  // semctl
    67,  // shmdt
    68,  // msgget
    69,  // msgsnd
    70,  // msgrcv
    71,  // msgctl
    72,  // fcntl
    73,  // flock
    74,  // fsync
    75,  // fdatasync
    76,  // truncate
    77,  // ftruncate
    78,  // getdents
    79,  // getcwd
    80,  // chdir
    81,  // fchdir
    82,  // rename
    83,  // mkdir
    84,  // rmdir
    85,  // creat
    86,  // link
    87,  // unlink
    88,  // symlink
    89,  // readlink
    90,  // chmod
    91,  // fchmod
    95,  // umask
    96,  // gettimeofday
    97,  // getrlimit
    98,  // getrusage
    99,  // sysinfo
    100, // times
    102, // getuid
    104, // getgid
    107, // geteuid
    108, // getegid
    109, // setpgid
    110, // getppid
    111, // getpgrp
    112, // setsid
    115, // getgroups
    118, // getresuid
    120, // getresgid
    121, // getpgid
    124, // getsid
    127, // rt_sigpending
    128, // rt_sigtimedwait
    129, // rt_sigqueueinfo
    130, // rt_sigsuspend
    131, // sigaltstack
    137, // statfs
    138, // fstatfs
    140, // getpriority
    141, // setpriority
    142, // sched_setparam
    143, // sched_getparam
    144, // sched_setscheduler
    145, // sched_getscheduler
    146, // sched_get_priority_max
    147, // sched_get_priority_min
    148, // sched_rr_get_interval
    149, // mlock
    150, // munlock
    151, // mlockall
    152, // munlockall
    157, // prctl
    158, // arch_prctl
    160, // setrlimit
    186, // gettid
    187, // readahead
    188, // setxattr
    189, // lsetxattr
    190, // fsetxattr
    191, // getxattr
    192, // lgetxattr
    193, // fgetxattr
    194, // listxattr
    195, // llistxattr
    196, // flistxattr
    197, // removexattr
    198, // lremovexattr
    199, // fremovexattr
    200, // tkill
    201, // time
    202, // futex
    203, // sched_setaffinity
    204, // sched_getaffinity
    205, // set_thread_area
    206, // io_setup
    207, // io_destroy
    208, // io_getevents
    209, // io_submit
    210, // io_cancel
    211, // get_thread_area
    213, // epoll_create
    217, // getdents64
    218, // set_tid_address
    219, // restart_syscall
    220, // semtimedop
    221, // fadvise64
    222, // timer_create
    223, // timer_settime
    224, // timer_gettime
    225, // timer_getoverrun
    226, // timer_delete
    228, // clock_gettime
    229, // clock_getres
    230, // clock_nanosleep
    231, // exit_group
    232, // epoll_wait
    233, // epoll_ctl
    234, // tgkill
    235, // utimes
    240, // mq_open
    241, // mq_unlink
    242, // mq_timedsend
    243, // mq_timedreceive
    244, // mq_notify
    245, // mq_getsetattr
    247, // waitid
    253, // inotify_init
    254, // inotify_add_watch
    255, // inotify_rm_watch
    257, // openat
    258, // mkdirat
    260, // fchownat
    261, // futimesat
    262, // newfstatat
    263, // unlinkat
    264, // renameat
    265, // linkat
    266, // symlinkat
    267, // readlinkat
    268, // fchmodat
    269, // faccessat
    270, // pselect6
    271, // ppoll
    273, // set_robust_list
    274, // get_robust_list
    275, // splice
    276, // tee
    277, // sync_file_range
    278, // vmsplice
    280, // utimensat
    281, // epoll_pwait
    282, // signalfd
    283, // timerfd_create
    284, // eventfd
    285, // fallocate
    286, // timerfd_settime
    287, // timerfd_gettime
    288, // accept4
    289, // signalfd4
    290, // eventfd2
    291, // epoll_create1
    292, // dup3
    293, // pipe2
    294, // inotify_init1
    295, // preadv
    296, // pwritev
    297, // rt_tgsigqueueinfo
    299, // recvmmsg
    302, // prlimit64
    306, // syncfs
    307, // sendmmsg
    309, // getcpu
    314, // sched_setattr
    315, // sched_getattr
    316, // renameat2
    318, // getrandom
    319, // memfd_create
    322, // execveat
    324, // membarrier
    325, // mlock2
    326, // copy_file_range
    327, // preadv2
    328, // pwritev2
    329, // pkey_mprotect
    330, // pkey_alloc
    331, // pkey_free
    332, // statx
    334, // rseq
    434, // pidfd_open
    436, // close_range
    439, // faccessat2
    441, // epoll_pwait2
];

/// Syscalls that must never be allowed (defense-in-depth list, also
/// asserted by the unit tests — if one of these ever appears in
/// [`ALLOWLIST`], the test fails loudly).
pub const DENYLIST_X86_64: &[u32] = &[
    56,  // clone — allowed only via the arg-checked path, never plain
    101, // ptrace
    133, // mknod
    155, // pivot_root
    161, // chroot
    165, // mount
    166, // umount2
    167, // swapon
    168, // swapoff
    169, // reboot
    172, // iopl
    173, // ioperm
    175, // init_module
    176, // delete_module
    246, // kexec_load
    248, // add_key
    249, // request_key
    250, // keyctl
    272, // unshare
    298, // perf_event_open
    308, // setns
    310, // process_vm_readv
    311, // process_vm_writev
    313, // finit_module
    317, // seccomp
    320, // kexec_file_load
    321, // bpf
    323, // userfaultfd
    424, // pidfd_send_signal
    425, // io_uring_setup
    426, // io_uring_enter
    427, // io_uring_register
    428, // open_tree
    429, // move_mount
    430, // fsopen
    431, // fsconfig
    432, // fsmount
    433, // fspick
    435, // clone3
    437, // openat2
    438, // pidfd_getfd
    442, // mount_setattr
    444, // landlock_create_ruleset
    445, // landlock_add_rule
    446, // landlock_restrict_self
    447, // memfd_secret
];
/// i386 syscall numbers allowed inside the sandbox.
/// Generated by build/phase10/gen-i386-allowlist.py from the
/// x86_64 ALLOWLIST + asm/unistd_32.h — do not hand-edit.
pub const ALLOWLIST_I386: &[u32] = &[
    0,   // restart_syscall
    1,   // exit
    2,   // fork
    3,   // read
    4,   // write
    5,   // open
    6,   // close
    8,   // creat
    9,   // link
    10,  // unlink
    11,  // execve
    12,  // chdir
    13,  // time
    15,  // chmod
    19,  // lseek
    20,  // getpid
    27,  // alarm
    29,  // pause
    33,  // access
    37,  // kill
    38,  // rename
    39,  // mkdir
    40,  // rmdir
    41,  // dup
    42,  // pipe
    43,  // times
    45,  // brk
    54,  // ioctl
    57,  // setpgid
    60,  // umask
    63,  // dup2
    64,  // getppid
    65,  // getpgrp
    66,  // setsid
    75,  // setrlimit
    77,  // getrusage
    78,  // gettimeofday
    82,  // select
    83,  // symlink
    85,  // readlink
    91,  // munmap
    94,  // fchmod
    96,  // getpriority
    97,  // setpriority
    102, // socketcall
    104, // setitimer
    105, // getitimer
    114, // wait4
    116, // sysinfo
    117, // semop
    118, // fsync
    122, // uname
    125, // mprotect
    132, // getpgid
    133, // fchdir
    143, // flock
    144, // msync
    145, // readv
    146, // writev
    147, // getsid
    148, // fdatasync
    150, // mlock
    151, // munlock
    152, // mlockall
    153, // munlockall
    154, // sched_setparam
    155, // sched_getparam
    156, // sched_setscheduler
    157, // sched_getscheduler
    158, // sched_yield
    159, // sched_get_priority_max
    160, // sched_get_priority_min
    161, // sched_rr_get_interval
    162, // nanosleep
    163, // mremap
    168, // poll
    172, // prctl
    173, // rt_sigreturn
    174, // rt_sigaction
    175, // rt_sigprocmask
    176, // rt_sigpending
    177, // rt_sigtimedwait
    178, // rt_sigqueueinfo
    179, // rt_sigsuspend
    180, // pread64
    181, // pwrite64
    183, // getcwd
    186, // sigaltstack
    190, // vfork
    191, // getrlimit
    192, // mmap
    193, // truncate
    194, // ftruncate
    195, // stat
    196, // lstat
    197, // fstat
    199, // getuid
    200, // getgid
    201, // geteuid
    202, // getegid
    205, // getgroups
    209, // getresuid
    211, // getresgid
    218, // mincore
    219, // madvise
    220, // getdents
    220, // getdents64
    221, // fcntl
    224, // gettid
    225, // readahead
    226, // setxattr
    227, // lsetxattr
    228, // fsetxattr
    229, // getxattr
    230, // lgetxattr
    231, // fgetxattr
    232, // listxattr
    233, // llistxattr
    234, // flistxattr
    235, // removexattr
    236, // lremovexattr
    237, // fremovexattr
    238, // tkill
    239, // sendfile
    240, // futex
    241, // sched_setaffinity
    242, // sched_getaffinity
    243, // set_thread_area
    244, // get_thread_area
    245, // io_setup
    246, // io_destroy
    247, // io_getevents
    248, // io_submit
    249, // io_cancel
    252, // exit_group
    254, // epoll_create
    255, // epoll_ctl
    256, // epoll_wait
    258, // set_tid_address
    259, // timer_create
    260, // timer_settime
    261, // timer_gettime
    262, // timer_getoverrun
    263, // timer_delete
    265, // clock_gettime
    266, // clock_getres
    267, // clock_nanosleep
    268, // statfs
    269, // fstatfs
    270, // tgkill
    271, // utimes
    272, // fadvise64
    277, // mq_open
    278, // mq_unlink
    279, // mq_timedsend
    280, // mq_timedreceive
    281, // mq_notify
    282, // mq_getsetattr
    284, // waitid
    291, // inotify_init
    292, // inotify_add_watch
    293, // inotify_rm_watch
    295, // openat
    296, // mkdirat
    298, // fchownat
    299, // futimesat
    300, // newfstatat
    301, // unlinkat
    302, // renameat
    303, // linkat
    304, // symlinkat
    305, // readlinkat
    306, // fchmodat
    307, // faccessat
    308, // pselect6
    309, // ppoll
    311, // set_robust_list
    312, // get_robust_list
    313, // splice
    314, // sync_file_range
    315, // tee
    316, // vmsplice
    318, // getcpu
    319, // epoll_pwait
    320, // utimensat
    321, // signalfd
    322, // timerfd_create
    323, // eventfd
    324, // fallocate
    325, // timerfd_settime
    326, // timerfd_gettime
    327, // signalfd4
    328, // eventfd2
    329, // epoll_create1
    330, // dup3
    331, // pipe2
    332, // inotify_init1
    333, // preadv
    334, // pwritev
    335, // rt_tgsigqueueinfo
    337, // recvmmsg
    340, // prlimit64
    344, // syncfs
    345, // sendmmsg
    351, // sched_setattr
    352, // sched_getattr
    353, // renameat2
    355, // getrandom
    356, // memfd_create
    358, // execveat
    359, // socket
    360, // socketpair
    361, // bind
    362, // connect
    363, // listen
    364, // accept
    364, // accept4
    365, // getsockopt
    366, // setsockopt
    367, // getsockname
    368, // getpeername
    369, // sendto
    370, // sendmsg
    371, // recvfrom
    372, // recvmsg
    373, // shutdown
    375, // membarrier
    376, // mlock2
    377, // copy_file_range
    378, // preadv2
    379, // pwritev2
    380, // pkey_mprotect
    381, // pkey_alloc
    382, // pkey_free
    383, // statx
    386, // rseq
    393, // semget
    394, // semctl
    395, // shmget
    396, // shmctl
    397, // shmat
    398, // shmdt
    399, // msgget
    400, // msgsnd
    401, // msgrcv
    402, // msgctl
    403, // clock_gettime64 (time64 twin of clock_gettime)
    403, // clock_gettime64 (time64 twin of gettimeofday)
    406, // clock_getres_time64 (time64 twin of clock_getres)
    407, // clock_nanosleep_time64 (time64 twin of clock_nanosleep)
    407, // clock_nanosleep_time64 (time64 twin of nanosleep)
    408, // timer_gettime64 (time64 twin of timer_gettime)
    409, // timer_settime64 (time64 twin of timer_settime)
    410, // timerfd_gettime64 (time64 twin of timerfd_gettime)
    411, // timerfd_settime64 (time64 twin of timerfd_settime)
    412, // utimensat_time64 (time64 twin of futimesat)
    412, // utimensat_time64 (time64 twin of utimensat)
    413, // pselect6_time64 (time64 twin of pselect6)
    414, // ppoll_time64 (time64 twin of ppoll)
    417, // recvmmsg_time64 (time64 twin of recvmmsg)
    418, // mq_timedsend_time64 (time64 twin of mq_timedsend)
    419, // mq_timedreceive_time64 (time64 twin of mq_timedreceive)
    420, // semtimedop
    420, // semtimedop_time64 (time64 twin of semtimedop)
    421, // rt_sigtimedwait_time64 (time64 twin of rt_sigtimedwait)
    422, // futex_time64 (time64 twin of futex)
    423, // sched_rr_get_interval_time64 (time64 twin of sched_rr_get_interval)
    434, // pidfd_open
    436, // close_range
    439, // faccessat2
    441, // epoll_pwait2
];

/// i386 numbers for the never-allow set (defense-in-depth).
pub const DENYLIST_I386: &[u32] = &[
    14,  // mknod
    21,  // mount
    26,  // ptrace
    52,  // umount2
    61,  // chroot
    87,  // swapon
    88,  // reboot
    101, // ioperm
    110, // iopl
    115, // swapoff
    120, // clone
    128, // init_module
    129, // delete_module
    217, // pivot_root
    283, // kexec_load
    286, // add_key
    287, // request_key
    288, // keyctl
    310, // unshare
    336, // perf_event_open
    346, // setns
    347, // process_vm_readv
    348, // process_vm_writev
    350, // finit_module
    354, // seccomp
    357, // bpf
    374, // userfaultfd
    424, // pidfd_send_signal
    425, // io_uring_setup
    426, // io_uring_enter
    427, // io_uring_register
    428, // open_tree
    429, // move_mount
    430, // fsopen
    431, // fsconfig
    432, // fsmount
    433, // fspick
    435, // clone3
    437, // openat2
    438, // pidfd_getfd
    442, // mount_setattr
    444, // landlock_create_ruleset
    445, // landlock_add_rule
    446, // landlock_restrict_self
    447, // memfd_secret
];

/// aarch64 syscall numbers allowed inside the sandbox.
/// Generated by build/phase10/gen-aarch64-allowlist.py from the
/// x86_64 ALLOWLIST + asm-generic/unistd.h — do not hand-edit.
pub const ALLOWLIST_AARCH64: &[u32] = &[
    0,   // io_setup
    1,   // io_destroy
    2,   // io_submit
    3,   // io_cancel
    4,   // io_getevents
    5,   // setxattr
    6,   // lsetxattr
    7,   // fsetxattr
    8,   // getxattr
    9,   // lgetxattr
    10,  // fgetxattr
    11,  // listxattr
    12,  // llistxattr
    13,  // flistxattr
    14,  // removexattr
    15,  // lremovexattr
    16,  // fremovexattr
    17,  // getcwd
    19,  // eventfd
    19,  // eventfd2
    20,  // epoll_create
    20,  // epoll_create1
    21,  // epoll_ctl
    22,  // epoll_pwait
    22,  // epoll_wait
    23,  // dup
    24,  // dup2
    24,  // dup3
    25,  // fcntl
    26,  // inotify_init
    26,  // inotify_init1
    27,  // inotify_add_watch
    28,  // inotify_rm_watch
    29,  // ioctl
    32,  // flock
    34,  // mkdir
    34,  // mkdirat
    35,  // rmdir
    35,  // unlink
    35,  // unlinkat
    36,  // symlink
    36,  // symlinkat
    37,  // link
    37,  // linkat
    38,  // rename
    38,  // renameat
    43,  // statfs
    44,  // fstatfs
    45,  // truncate
    46,  // ftruncate
    47,  // fallocate
    48,  // access
    48,  // faccessat
    49,  // chdir
    50,  // fchdir
    52,  // fchmod
    53,  // chmod
    53,  // fchmodat
    54,  // fchownat
    56,  // creat
    56,  // open
    56,  // openat
    57,  // close
    59,  // pipe
    59,  // pipe2
    61,  // getdents
    61,  // getdents64
    62,  // lseek
    63,  // read
    64,  // write
    65,  // readv
    66,  // writev
    67,  // pread64
    68,  // pwrite64
    69,  // preadv
    70,  // pwritev
    71,  // sendfile
    72,  // pselect6
    72,  // select
    73,  // poll
    73,  // ppoll
    74,  // signalfd
    74,  // signalfd4
    75,  // vmsplice
    76,  // splice
    77,  // tee
    78,  // readlink
    78,  // readlinkat
    79,  // lstat
    79,  // newfstatat
    79,  // stat
    80,  // fstat
    82,  // fsync
    83,  // fdatasync
    84,  // sync_file_range
    85,  // timerfd_create
    86,  // timerfd_settime
    87,  // timerfd_gettime
    88,  // futimesat
    88,  // utimensat
    88,  // utimes
    93,  // exit
    94,  // exit_group
    95,  // waitid
    96,  // set_tid_address
    98,  // futex
    99,  // set_robust_list
    100, // get_robust_list
    101, // nanosleep
    102, // getitimer
    103, // setitimer
    107, // timer_create
    108, // timer_gettime
    109, // timer_getoverrun
    110, // timer_settime
    111, // timer_delete
    113, // clock_gettime
    114, // clock_getres
    115, // clock_nanosleep
    118, // sched_setparam
    119, // sched_setscheduler
    120, // sched_getscheduler
    121, // sched_getparam
    122, // sched_setaffinity
    123, // sched_getaffinity
    124, // sched_yield
    125, // sched_get_priority_max
    126, // sched_get_priority_min
    127, // sched_rr_get_interval
    128, // restart_syscall
    129, // kill
    130, // tkill
    131, // tgkill
    132, // sigaltstack
    133, // rt_sigsuspend
    134, // rt_sigaction
    135, // rt_sigprocmask
    136, // rt_sigpending
    137, // rt_sigtimedwait
    138, // rt_sigqueueinfo
    139, // rt_sigreturn
    140, // setpriority
    141, // getpriority
    148, // getresuid
    150, // getresgid
    153, // times
    154, // setpgid
    155, // getpgid
    155, // getpgrp
    156, // getsid
    157, // setsid
    158, // getgroups
    160, // uname
    163, // getrlimit
    164, // setrlimit
    165, // getrusage
    166, // umask
    167, // prctl
    168, // getcpu
    169, // gettimeofday
    172, // getpid
    173, // getppid
    174, // getuid
    175, // geteuid
    176, // getgid
    177, // getegid
    178, // gettid
    179, // sysinfo
    180, // mq_open
    181, // mq_unlink
    182, // mq_timedsend
    183, // mq_timedreceive
    184, // mq_notify
    185, // mq_getsetattr
    186, // msgget
    187, // msgctl
    188, // msgrcv
    189, // msgsnd
    190, // semget
    191, // semctl
    192, // semtimedop
    193, // semop
    194, // shmget
    195, // shmctl
    196, // shmat
    197, // shmdt
    198, // socket
    199, // socketpair
    200, // bind
    201, // listen
    202, // accept
    203, // connect
    204, // getsockname
    205, // getpeername
    206, // sendto
    207, // recvfrom
    208, // setsockopt
    209, // getsockopt
    210, // shutdown
    211, // sendmsg
    212, // recvmsg
    213, // readahead
    214, // brk
    215, // munmap
    216, // mremap
    221, // execve
    222, // mmap
    223, // fadvise64
    226, // mprotect
    227, // msync
    228, // mlock
    229, // munlock
    230, // mlockall
    231, // munlockall
    232, // mincore
    233, // madvise
    240, // rt_tgsigqueueinfo
    242, // accept4
    243, // recvmmsg
    260, // wait4
    261, // prlimit64
    267, // syncfs
    269, // sendmmsg
    274, // sched_setattr
    275, // sched_getattr
    276, // renameat2
    278, // getrandom
    279, // memfd_create
    281, // execveat
    283, // membarrier
    284, // mlock2
    285, // copy_file_range
    286, // preadv2
    287, // pwritev2
    291, // statx
    293, // rseq
    434, // pidfd_open
    436, // close_range
    439, // faccessat2
    441, // epoll_pwait2
];

/// aarch64 numbers for the never-allow set (defense-in-depth).
pub const DENYLIST_AARCH64: &[u32] = &[
    33,  // mknod
    39,  // umount2
    40,  // mount
    41,  // pivot_root
    51,  // chroot
    97,  // unshare
    104, // kexec_load
    105, // init_module
    106, // delete_module
    117, // ptrace
    142, // reboot
    217, // add_key
    218, // request_key
    219, // keyctl
    220, // clone
    224, // swapon
    225, // swapoff
    241, // perf_event_open
    268, // setns
    270, // process_vm_readv
    271, // process_vm_writev
    273, // finit_module
    277, // seccomp
    280, // bpf
    282, // userfaultfd
    294, // kexec_file_load
    424, // pidfd_send_signal
    425, // io_uring_setup
    426, // io_uring_enter
    427, // io_uring_register
    428, // open_tree
    429, // move_mount
    430, // fsopen
    431, // fsconfig
    432, // fsmount
    433, // fspick
    435, // clone3
    437, // openat2
    438, // pidfd_getfd
    442, // mount_setattr
    444, // landlock_create_ruleset
    445, // landlock_add_rule
    446, // landlock_restrict_self
    447, // memfd_secret
];

// aarch64 clone (arg-checked block, never plain): 220
// allow 240 syscalls, deny 44
// overlap check: none

/// ARM EABI syscall numbers allowed inside the sandbox.
/// Generated by build/phase10/gen-arm-allowlist.py from the
/// x86_64 ALLOWLIST + arch/arm/tools/syscall.tbl (6.18.65) — do not hand-edit.
pub const ALLOWLIST_ARM: &[u32] = &[
    0,      // restart_syscall
    1,      // exit
    2,      // fork
    3,      // read
    4,      // write
    5,      // open
    6,      // close
    8,      // creat
    9,      // link
    10,     // unlink
    11,     // execve
    12,     // chdir
    15,     // chmod
    19,     // lseek
    20,     // getpid
    29,     // pause
    33,     // access
    37,     // kill
    38,     // rename
    39,     // mkdir
    40,     // rmdir
    41,     // dup
    42,     // pipe
    43,     // times
    45,     // brk
    54,     // ioctl
    57,     // setpgid
    60,     // umask
    63,     // dup2
    64,     // getppid
    65,     // getpgrp
    66,     // setsid
    75,     // setrlimit
    77,     // getrusage
    78,     // gettimeofday
    83,     // symlink
    85,     // readlink
    91,     // munmap
    94,     // fchmod
    96,     // getpriority
    97,     // setpriority
    104,    // setitimer
    105,    // getitimer
    114,    // wait4
    116,    // sysinfo
    118,    // fsync
    122,    // uname
    125,    // mprotect
    132,    // getpgid
    133,    // fchdir
    140,    // _llseek (twin of lseek)
    143,    // flock
    144,    // msync
    145,    // readv
    146,    // writev
    147,    // getsid
    148,    // fdatasync
    150,    // mlock
    151,    // munlock
    152,    // mlockall
    153,    // munlockall
    154,    // sched_setparam
    155,    // sched_getparam
    156,    // sched_setscheduler
    157,    // sched_getscheduler
    158,    // sched_yield
    159,    // sched_get_priority_max
    160,    // sched_get_priority_min
    161,    // sched_rr_get_interval
    162,    // nanosleep
    163,    // mremap
    168,    // poll
    172,    // prctl
    173,    // rt_sigreturn
    174,    // rt_sigaction
    175,    // rt_sigprocmask
    176,    // rt_sigpending
    177,    // rt_sigtimedwait
    178,    // rt_sigqueueinfo
    179,    // rt_sigsuspend
    180,    // pread64
    181,    // pwrite64
    183,    // getcwd
    186,    // sigaltstack
    190,    // vfork
    191,    // getrlimit
    192,    // mmap
    193,    // truncate
    194,    // ftruncate
    195,    // stat
    196,    // lstat
    197,    // fstat
    199,    // getuid
    200,    // getgid
    201,    // geteuid
    202,    // getegid
    205,    // getgroups
    209,    // getresuid
    211,    // getresgid
    217,    // getdents
    217,    // getdents64
    219,    // mincore
    220,    // madvise
    221,    // fcntl
    224,    // gettid
    225,    // readahead
    226,    // setxattr
    227,    // lsetxattr
    228,    // fsetxattr
    229,    // getxattr
    230,    // lgetxattr
    231,    // fgetxattr
    232,    // listxattr
    233,    // llistxattr
    234,    // flistxattr
    235,    // removexattr
    236,    // lremovexattr
    237,    // fremovexattr
    238,    // tkill
    239,    // sendfile
    240,    // futex
    241,    // sched_setaffinity
    242,    // sched_getaffinity
    243,    // io_setup
    244,    // io_destroy
    245,    // io_getevents
    246,    // io_submit
    247,    // io_cancel
    248,    // exit_group
    250,    // epoll_create
    251,    // epoll_ctl
    252,    // epoll_wait
    256,    // set_tid_address
    257,    // timer_create
    258,    // timer_settime
    259,    // timer_gettime
    260,    // timer_getoverrun
    261,    // timer_delete
    263,    // clock_gettime
    264,    // clock_getres
    265,    // clock_nanosleep
    266,    // statfs
    267,    // fstatfs
    268,    // tgkill
    269,    // utimes
    270,    // fadvise64
    274,    // mq_open
    275,    // mq_unlink
    276,    // mq_timedsend
    277,    // mq_timedreceive
    278,    // mq_notify
    279,    // mq_getsetattr
    280,    // waitid
    281,    // socket
    282,    // bind
    283,    // connect
    284,    // listen
    286,    // getsockname
    287,    // getpeername
    288,    // socketpair
    290,    // sendto
    292,    // recvfrom
    293,    // shutdown
    294,    // setsockopt
    295,    // getsockopt
    296,    // sendmsg
    297,    // recvmsg
    298,    // semop
    299,    // semget
    300,    // semctl
    301,    // msgsnd
    302,    // msgrcv
    303,    // msgget
    304,    // msgctl
    305,    // shmat
    306,    // shmdt
    307,    // shmget
    308,    // shmctl
    316,    // inotify_init
    317,    // inotify_add_watch
    318,    // inotify_rm_watch
    322,    // openat
    323,    // mkdirat
    325,    // fchownat
    326,    // futimesat
    327,    // newfstatat
    328,    // unlinkat
    329,    // renameat
    330,    // linkat
    331,    // symlinkat
    332,    // readlinkat
    333,    // fchmodat
    334,    // faccessat
    335,    // pselect6
    335,    // select
    336,    // ppoll
    338,    // set_robust_list
    339,    // get_robust_list
    340,    // splice
    341,    // sync_file_range
    342,    // tee
    343,    // vmsplice
    345,    // getcpu
    346,    // epoll_pwait
    348,    // utimensat
    349,    // signalfd
    350,    // timerfd_create
    351,    // eventfd
    352,    // fallocate
    353,    // timerfd_settime
    354,    // timerfd_gettime
    355,    // signalfd4
    356,    // eventfd2
    357,    // epoll_create1
    358,    // dup3
    359,    // pipe2
    360,    // inotify_init1
    361,    // preadv
    362,    // pwritev
    363,    // rt_tgsigqueueinfo
    365,    // recvmmsg
    366,    // accept
    366,    // accept4
    369,    // prlimit64
    373,    // syncfs
    374,    // sendmmsg
    380,    // sched_setattr
    381,    // sched_getattr
    382,    // renameat2
    384,    // getrandom
    385,    // memfd_create
    387,    // execveat
    389,    // membarrier
    390,    // mlock2
    391,    // copy_file_range
    392,    // preadv2
    393,    // pwritev2
    394,    // pkey_mprotect
    395,    // pkey_alloc
    396,    // pkey_free
    397,    // statx
    398,    // rseq
    403,    // clock_gettime64 (time64 twin of clock_gettime)
    403,    // clock_gettime64 (time64 twin of gettimeofday)
    406,    // clock_getres_time64 (time64 twin of clock_getres)
    407,    // clock_nanosleep_time64 (time64 twin of clock_nanosleep)
    407,    // clock_nanosleep_time64 (time64 twin of nanosleep)
    408,    // timer_gettime64 (time64 twin of timer_gettime)
    409,    // timer_settime64 (time64 twin of timer_settime)
    410,    // timerfd_gettime64 (time64 twin of timerfd_gettime)
    411,    // timerfd_settime64 (time64 twin of timerfd_settime)
    412,    // utimensat_time64 (time64 twin of futimesat)
    412,    // utimensat_time64 (time64 twin of utimensat)
    413,    // pselect6_time64 (time64 twin of pselect6)
    414,    // ppoll_time64 (time64 twin of ppoll)
    417,    // recvmmsg_time64 (time64 twin of recvmmsg)
    418,    // mq_timedsend_time64 (time64 twin of mq_timedsend)
    419,    // mq_timedreceive_time64 (time64 twin of mq_timedreceive)
    420,    // semtimedop
    420,    // semtimedop_time64 (time64 twin of semtimedop)
    421,    // rt_sigtimedwait_time64 (time64 twin of rt_sigtimedwait)
    422,    // futex_time64 (time64 twin of futex)
    423,    // sched_rr_get_interval_time64 (time64 twin of sched_rr_get_interval)
    434,    // pidfd_open
    436,    // close_range
    439,    // faccessat2
    441,    // epoll_pwait2
    983045, // set_tls
];

/// ARM EABI numbers for the never-allow set (defense-in-depth).
pub const DENYLIST_ARM: &[u32] = &[
    14,  // mknod
    21,  // mount
    26,  // ptrace
    52,  // umount2
    61,  // chroot
    87,  // swapon
    88,  // reboot
    115, // swapoff
    120, // clone
    128, // init_module
    129, // delete_module
    218, // pivot_root
    309, // add_key
    310, // request_key
    311, // keyctl
    337, // unshare
    347, // kexec_load
    364, // perf_event_open
    375, // setns
    376, // process_vm_readv
    377, // process_vm_writev
    379, // finit_module
    383, // seccomp
    386, // bpf
    388, // userfaultfd
    401, // kexec_file_load
    424, // pidfd_send_signal
    425, // io_uring_setup
    426, // io_uring_enter
    427, // io_uring_register
    428, // open_tree
    429, // move_mount
    430, // fsopen
    431, // fsconfig
    432, // fsmount
    433, // fspick
    435, // clone3
    437, // openat2
    438, // pidfd_getfd
    442, // mount_setattr
    444, // landlock_create_ruleset
    445, // landlock_add_rule
    446, // landlock_restrict_self
];

// ARM clone (arg-checked block, never plain): 120
// allow 268 syscalls, deny 43
// overlap check: none

/// The allowlist for this build's target arch.
#[cfg(target_arch = "x86_64")]
pub const ALLOWLIST: &[u32] = ALLOWLIST_X86_64;
#[cfg(target_arch = "x86")]
pub const ALLOWLIST: &[u32] = ALLOWLIST_I386;
#[cfg(target_arch = "aarch64")]
pub const ALLOWLIST: &[u32] = ALLOWLIST_AARCH64;
#[cfg(target_arch = "arm")]
pub const ALLOWLIST: &[u32] = ALLOWLIST_ARM;

/// The never-allow set for this build's target arch.
#[cfg(target_arch = "x86_64")]
pub const DENYLIST: &[u32] = DENYLIST_X86_64;
#[cfg(target_arch = "x86")]
pub const DENYLIST: &[u32] = DENYLIST_I386;
#[cfg(target_arch = "aarch64")]
pub const DENYLIST: &[u32] = DENYLIST_AARCH64;
#[cfg(target_arch = "arm")]
pub const DENYLIST: &[u32] = DENYLIST_ARM;

fn stmt(code: u16, k: u32) -> SockFilter {
    SockFilter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

fn jump(code: u16, k: u32, jt: u8, jf: u8) -> SockFilter {
    SockFilter { code, jt, jf, k }
}

/// Build the default-deny seccomp filter program.
///
/// Layout: arch check, syscall-number load, one `JEQ`+`ALLOW` pair
/// per allowlisted number, the arg-checked `clone` block, then a
/// final `KILL_PROCESS` return.
pub fn build_filter() -> Vec<SockFilter> {
    let mut prog: Vec<SockFilter> = Vec::new();
    // Load arch (offset 4 in seccomp_data).
    prog.push(stmt(BPF_LD | BPF_W | BPF_ABS, 4));
    // If arch == the native arch, skip the KILL; else fall through to it.
    prog.push(jump(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH_NATIVE, 1, 0));
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
    // Load syscall number (offset 0).
    prog.push(stmt(BPF_LD | BPF_W | BPF_ABS, 0));
    // Plain allowlist: JEQ nr, skip 0 on match (fall to ALLOW),
    // skip 1 on mismatch (next check).
    for &nr in ALLOWLIST {
        prog.push(jump(BPF_JMP | BPF_JEQ | BPF_K, nr, 0, 1));
        prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    }
    // clone: JEQ CLONE_NR, skip 0 on match (fall into the arg check),
    // skip 5 on mismatch (past the whole block: LD, AND, JEQ, KILL,
    // ALLOW).
    prog.push(jump(BPF_JMP | BPF_JEQ | BPF_K, CLONE_NR, 0, 5));
    // Load low 32 bits of args[0] (offset 16 in seccomp_data).
    prog.push(stmt(BPF_LD | BPF_W | BPF_ABS, 16));
    // Mask off everything but the namespace-creation bits.
    prog.push(stmt(BPF_ALU | BPF_AND | BPF_K, CLONE_NEWNS_MASK));
    // If masked flags == 0, skip the KILL (land on ALLOW); else KILL.
    prog.push(jump(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, 0));
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    // Default deny.
    prog.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
    prog
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_starts_with_arch_check() {
        let prog = build_filter();
        // LD arch.
        assert_eq!(prog[0].code, BPF_LD | BPF_W | BPF_ABS);
        assert_eq!(prog[0].k, 4);
        // JEQ AUDIT_ARCH_NATIVE, skip 1 on match (past the KILL).
        assert_eq!(prog[1].code, BPF_JMP | BPF_JEQ | BPF_K);
        assert_eq!(prog[1].k, AUDIT_ARCH_NATIVE);
        assert_eq!(prog[1].jt, 1);
        assert_eq!(prog[1].jf, 0);
        // KILL for a wrong arch.
        assert_eq!(prog[2].code, BPF_RET | BPF_K);
        assert_eq!(prog[2].k, SECCOMP_RET_KILL_PROCESS);
        // LD syscall number.
        assert_eq!(prog[3].code, BPF_LD | BPF_W | BPF_ABS);
        assert_eq!(prog[3].k, 0);
    }

    #[test]
    fn filter_ends_with_default_deny() {
        let prog = build_filter();
        let last = prog.last().unwrap();
        assert_eq!(last.code, BPF_RET | BPF_K);
        assert_eq!(last.k, SECCOMP_RET_KILL_PROCESS);
    }

    #[test]
    fn all_ret_instructions_return_the_immediate() {
        // Regression test for the first M6 cut: every RET used
        // `BPF_RET | BPF_A`, which returns the accumulator (the
        // syscall number just loaded) as the action — (nr &
        // 0x7fff0000) == 0, i.e. SECCOMP_RET_KILL_THREAD — so every
        // sandboxed program died with SIGSYS (verify run 1: e2e
        // 17/34). Verdicts are constants, so every RET must be
        // `BPF_RET | BPF_K` (0x06: return the immediate `k`).
        let prog = build_filter();
        let mut rets = 0;
        for f in &prog {
            if f.code & 0x07 == BPF_RET {
                rets += 1;
                assert_eq!(
                    f.code,
                    BPF_RET | BPF_K,
                    "RET must return the immediate action, not the accumulator"
                );
                assert!(
                    f.k == SECCOMP_RET_ALLOW || f.k == SECCOMP_RET_KILL_PROCESS,
                    "RET returns a seccomp action, got {:#x}",
                    f.k
                );
            }
        }
        assert!(rets > 0, "filter has no RET instruction");
    }

    #[test]
    fn allowlist_has_no_denied_syscall() {
        for &nr in DENYLIST {
            // clone is the one deliberate exception: it is handled
            // by the arg-checked block, never by the plain scan.
            if nr == CLONE_NR {
                continue;
            }
            assert!(
                !ALLOWLIST.contains(&nr),
                "syscall {nr} is on both lists — the filter would allow it"
            );
        }
    }

    #[test]
    fn allowlist_covers_the_basics() {
        // A shell + coreutils must be able to run: without these the
        // sandbox is unusable, so they are pinned here. Numbers are
        // per-arch (x86_64 / i386 / aarch64 / arm).
        #[cfg(target_arch = "x86_64")]
        let basics: &[u32] = &[
            0, 1, 2, 3, 5, 8, 9, 10, 11, 12, 13, 14, 15, 17, 19, 21, 39, 57, 59, 60, 61, 62, 72,
            78, 79, 80, 87, 89, 102, 107, 202, 218, 228, 231, 257, 262, 318, 334,
        ];
        #[cfg(target_arch = "x86")]
        let basics: &[u32] = &[
            3, 4, 5, 6, 195, 19, 192, 125, 91, 45, 174, 175, 173, 180, 145, 33, 20, 2, 11, 1, 114,
            37, 221, 220, 183, 12, 10, 85, 199, 240, 258, 265, 252, 295, 300, 355, 383,
        ];
        #[cfg(target_arch = "aarch64")]
        let basics: &[u32] = &[
            63, 64, 56, 57, 79, 62, 222, 226, 215, 214, 134, 135, 139, 67, 65, 48, 172, 221, 93,
            260, 129, 25, 61, 17, 49, 35, 78, 174, 175, 98, 113, 94, 278, 293,
        ];
        // ARM EABI (Phase 10 M3): the x86_64 basics translated by
        // gen-arm-allowlist.py, plus set_tls (983045 — the loader
        // calls it at startup; without it no filtered child runs)
        // and _llseek (140 — glibc's loader seeks inside shared
        // libraries at startup; boot run 3 died SIGSYS without it).
        // NOTE: 383 is seccomp on ARM (denied) — not statx as on
        // i386 — so it is deliberately absent here.
        #[cfg(target_arch = "arm")]
        let basics: &[u32] = &[
            1, 2, 3, 4, 5, 6, 10, 11, 12, 19, 20, 33, 37, 45, 85, 91, 114, 125, 140, 145, 173, 174,
            175, 180, 183, 192, 197, 199, 201, 217, 221, 240, 248, 256, 263, 322, 327, 384, 398,
            983045,
        ];
        for &nr in basics {
            assert!(
                ALLOWLIST.contains(&nr),
                "syscall {nr} missing from allowlist"
            );
        }
    }

    #[test]
    fn arm_allowlist_includes_llseek() {
        // Regression: boot run 3 (53/55) — glibc's loader _llseeks
        // (140) inside shared libraries at startup, so a filtered
        // dynamic armv7 child dies SIGSYS before main. This test is
        // NOT cfg-gated: ALLOWLIST_ARM is a plain const on every
        // target, so the host suite pins it too.
        assert!(
            ALLOWLIST_ARM.contains(&140),
            "_llseek (140) missing from ARM allowlist"
        );
    }

    #[test]
    fn clone_block_checks_namespace_bits() {
        let prog = build_filter();
        // The clone dispatch is the JEQ CLONE_NR just before the final
        // KILL; find it by scanning for k == CLONE_NR with JEQ code.
        let pos = prog
            .iter()
            .position(|f| f.code == (BPF_JMP | BPF_JEQ | BPF_K) && f.k == CLONE_NR)
            .expect("clone dispatch missing");
        // Skip 5 on mismatch: LD, AND, JEQ, KILL, ALLOW.
        assert_eq!(prog[pos].jf, 5);
        // LD args[0] at offset 16.
        assert_eq!(prog[pos + 1].code, BPF_LD | BPF_W | BPF_ABS);
        assert_eq!(prog[pos + 1].k, 16);
        // AND with the namespace mask.
        assert_eq!(prog[pos + 2].code, BPF_ALU | BPF_AND | BPF_K);
        assert_eq!(prog[pos + 2].k, CLONE_NEWNS_MASK);
        // JEQ 0: skip 1 (past KILL) on match, fall to KILL otherwise.
        assert_eq!(prog[pos + 3].code, BPF_JMP | BPF_JEQ | BPF_K);
        assert_eq!(prog[pos + 3].k, 0);
        assert_eq!(prog[pos + 3].jt, 1);
        assert_eq!(prog[pos + 3].jf, 0);
        assert_eq!(prog[pos + 4].k, SECCOMP_RET_KILL_PROCESS);
        assert_eq!(prog[pos + 5].k, SECCOMP_RET_ALLOW);
    }
}
