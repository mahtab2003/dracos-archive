//! `trap`: signal and pseudo-signal traps.
//!
//! A trap is a command run when a signal arrives (or when the shell
//! exits, for EXIT, or when a command fails, for ERR). The C signal
//! handler does nothing but set a bit in a static bitmask — it never
//! runs shell code — and the shell drains pending traps between
//! commands (`Shell::check_traps`), so trap commands run in the
//! shell's normal context with `$?` preserved (as in bash: a trap
//! handler does not change the exit status of the interrupted
//! command). The EXIT trap runs once, at shell exit, with `$?` set
//! to the shell's exit status.

use crate::shell::Shell;
use crate::sys;
use std::sync::atomic::{AtomicU64, Ordering};

/// Key for the ERR trap in `Shell::traps` (a pseudo-signal: no real
/// signal number, fired by `run_list` when a command fails outside
/// a test context).
pub const ERR_TRAP_KEY: i32 = -1;

/// What a trap does for a signal.
#[derive(Debug, Clone, PartialEq)]
pub enum TrapAction {
    /// Run this command when the signal arrives.
    Command(String),
    /// Ignore the signal.
    Ignore,
}

/// Pending signals, one bit per signal number (bit `sig - 1`).
/// Written by the C handler, drained by `check_traps`.
static PENDING: AtomicU64 = AtomicU64::new(0);

/// The C signal handler installed for trapped signals: record the
/// signal number only. Async-signal-safe (a single atomic op).
pub extern "C" fn trap_handler(sig: i32) {
    if (1..=64).contains(&sig) {
        PENDING.fetch_or(1u64 << (sig - 1), Ordering::Relaxed);
    }
}

/// Take the lowest-numbered pending signal, if any.
pub fn take_pending() -> Option<i32> {
    let bits = PENDING.load(Ordering::Relaxed);
    if bits == 0 {
        return None;
    }
    let sig = bits.trailing_zeros() as i32 + 1;
    PENDING.fetch_and(!(1u64 << (sig - 1)), Ordering::Relaxed);
    Some(sig)
}

/// Display name for a signal number, as bash prints it (`SIGTERM`,
/// `EXIT`, `ERR`, `SIGRTMIN+3`).
pub fn signal_name_full(num: i32) -> Option<String> {
    if num == 0 {
        return Some("EXIT".to_string());
    }
    if num == ERR_TRAP_KEY {
        return Some("ERR".to_string());
    }
    if let Some(n) = crate::jobs::signal_name(num) {
        return Some(format!("SIG{n}"));
    }
    rt_signal_name(num).map(|n| format!("SIG{n}"))
}

/// Real-time signal name (`RTMIN`, `RTMIN+3`, `RTMAX-2`, `RTMAX`).
pub fn rt_signal_name(num: i32) -> Option<String> {
    match num {
        34 => Some("RTMIN".to_string()),
        35..=49 => Some(format!("RTMIN+{}", num - 34)),
        50..=63 => Some(format!("RTMAX-{}", 64 - num)),
        64 => Some("RTMAX".to_string()),
        _ => None,
    }
}

/// Parse a signal specification: a name with or without the `SIG`
/// prefix (`TERM`, `SIGTERM`), `EXIT` / `0`, `ERR`, a real-time name
/// (`RTMIN+3`), or a number 1–64 (32/33 are unused on Linux and are
/// rejected, as bash rejects them). `DEBUG` and `RETURN` are not
/// supported (see the M2 debt list).
pub fn signal_number_full(name: &str) -> Option<i32> {
    let upper = name.to_ascii_uppercase();
    let bare = upper.strip_prefix("SIG").unwrap_or(&upper);
    match bare {
        "EXIT" | "0" => return Some(0),
        "ERR" => return Some(ERR_TRAP_KEY),
        _ => {}
    }
    if let Some(n) = crate::jobs::signal_number(name) {
        return Some(n);
    }
    if let Ok(n) = bare.parse::<i32>() {
        if (34..=64).contains(&n) {
            return Some(n);
        }
        return None;
    }
    if bare == "RTMIN" {
        return Some(34);
    }
    if let Some(rest) = bare.strip_prefix("RTMIN+") {
        if let Ok(k) = rest.parse::<i32>() {
            if (1..=15).contains(&k) {
                return Some(34 + k);
            }
        }
        return None;
    }
    if bare == "RTMAX" {
        return Some(64);
    }
    if let Some(rest) = bare.strip_prefix("RTMAX-") {
        if let Ok(k) = rest.parse::<i32>() {
            if (1..=14).contains(&k) {
                return Some(64 - k);
            }
        }
        return None;
    }
    None
}

impl Shell {
    /// Install a trap for a signal: store the action and arm the C
    /// handler (or ignore the signal). EXIT and ERR are stored only
    /// — there is no signal to arm for them. SIGKILL/SIGSTOP cannot
    /// be caught; the `trap` builtin filters them out before this.
    pub fn set_trap(&mut self, sig: i32, action: TrapAction) {
        if sig != 0 && sig != ERR_TRAP_KEY {
            match &action {
                TrapAction::Command(_) => sys::install_handler(sig, trap_handler),
                TrapAction::Ignore => sys::ignore_signal(sig),
            }
        }
        self.traps.insert(sig, action);
    }

    /// Remove a trap and restore the shell's default disposition for
    /// the signal (the interactive shell ignores the job-control
    /// signals; everything else goes back to `SIG_DFL`).
    pub fn clear_trap(&mut self, sig: i32) {
        self.traps.remove(&sig);
        if sig == 0 || sig == ERR_TRAP_KEY {
            return;
        }
        if self.interactive && matches!(sig, 2 | 3 | 20 | 21 | 22) {
            sys::ignore_signal(sig);
        } else {
            sys::default_signal(sig);
        }
    }

    /// The ERR trap command, if one is set.
    pub fn err_trap_command(&self) -> Option<String> {
        match self.traps.get(&ERR_TRAP_KEY) {
            Some(TrapAction::Command(cmd)) => Some(cmd.clone()),
            _ => None,
        }
    }

    /// Run the commands for any signals that arrived since the last
    /// check. `$?` is the interrupted command's status inside the
    /// trap, and is restored afterwards (bash behaviour). Bounded so
    /// a trap that re-signals itself cannot loop forever.
    pub fn check_traps(&mut self) {
        for _ in 0..16 {
            let Some(sig) = take_pending() else {
                break;
            };
            let Some(action) = self.traps.get(&sig).cloned() else {
                continue;
            };
            let TrapAction::Command(cmd) = action else {
                continue; // Ignore: nothing to run.
            };
            let saved = self.last_status;
            let _ = self.run_text(&cmd);
            self.last_status = saved;
        }
    }

    /// Run the EXIT trap once, before the shell exits. `$?` inside
    /// the trap is the shell's exit status (`exit_requested` when the
    /// shell exits via `exit`, else the last command's status); the
    /// trap's own status never changes the exit code (bash).
    pub fn run_exit_trap(&mut self) {
        if self.exit_trap_run {
            return;
        }
        self.exit_trap_run = true;
        let Some(action) = self.traps.get(&0).cloned() else {
            return;
        };
        let TrapAction::Command(cmd) = action else {
            return;
        };
        let saved = self.last_status;
        if let Some(code) = self.exit_requested {
            self.last_status = code;
        }
        let _ = self.run_text(&cmd);
        self.last_status = saved;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_names_round_trip() {
        assert_eq!(signal_number_full("TERM"), Some(15));
        assert_eq!(signal_number_full("SIGTERM"), Some(15));
        assert_eq!(signal_number_full("15"), Some(15));
        assert_eq!(signal_number_full("EXIT"), Some(0));
        assert_eq!(signal_number_full("0"), Some(0));
        assert_eq!(signal_number_full("ERR"), Some(ERR_TRAP_KEY));
        assert_eq!(signal_number_full("RTMIN"), Some(34));
        assert_eq!(signal_number_full("SIGRTMIN+3"), Some(37));
        assert_eq!(signal_number_full("RTMAX"), Some(64));
        assert_eq!(signal_number_full("RTMAX-14"), Some(50));
        assert_eq!(signal_number_full("BOGUS"), None);
        assert_eq!(signal_number_full("99"), None);
        assert_eq!(signal_number_full("32"), None);
        assert_eq!(signal_name_full(15).as_deref(), Some("SIGTERM"));
        assert_eq!(signal_name_full(0).as_deref(), Some("EXIT"));
        assert_eq!(signal_name_full(37).as_deref(), Some("SIGRTMIN+3"));
        assert_eq!(signal_name_full(64).as_deref(), Some("SIGRTMAX"));
    }

    #[test]
    fn pending_bitmask_drains_in_order() {
        // No handler is installed here; drive the bitmask directly.
        trap_handler(15);
        trap_handler(2);
        assert_eq!(take_pending(), Some(2));
        assert_eq!(take_pending(), Some(15));
        assert_eq!(take_pending(), None);
    }
}
