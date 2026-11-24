//! Job control for dracsh: background and stopped jobs.
//!
//! A job is a pipeline (one or more pids sharing a process group).
//! The interactive shell reaps children before each prompt and prints
//! a notification when a background job finishes, like bash.

use crate::shell::Shell;
use crate::sys;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JobState {
    Running,
    Stopped,
    /// Finished with this exit status (kept until notified).
    Done(i32),
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: usize,
    pub pgid: i32,
    pub pids: Vec<i32>,
    pub cmd: String,
    pub state: JobState,
    pub background: bool,
    pub notified: bool,
}

impl Shell {
    /// Add a job and return its id.
    pub fn add_job(&mut self, pgid: i32, pids: Vec<i32>, cmd: String, background: bool) -> usize {
        let id = self.next_job_id;
        self.next_job_id += 1;
        self.jobs.push(Job {
            id,
            pgid,
            pids,
            cmd,
            state: JobState::Running,
            background,
            notified: false,
        });
        id
    }

    /// Resolve a job spec: `%n`, `%name-prefix`, `%%`/`%+` (current),
    /// `%-` (previous), or a bare pid. Returns the job id.
    pub fn find_job(&self, spec: &str) -> Option<usize> {
        let spec = spec.strip_prefix('%').unwrap_or(spec);
        match spec {
            "" | "+" => self.jobs.iter().last().map(|j| j.id),
            "-" => {
                let mut live: Vec<&Job> = self.jobs.iter().collect();
                live.pop();
                live.pop().map(|j| j.id)
            }
            _ => {
                if let Ok(n) = spec.parse::<usize>() {
                    return self.jobs.iter().find(|j| j.id == n).map(|j| j.id);
                }
                self.jobs
                    .iter()
                    .rfind(|j| j.cmd.starts_with(spec))
                    .map(|j| j.id)
            }
        }
    }

    pub fn job_by_id(&self, id: usize) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn job_by_id_mut(&mut self, id: usize) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|j| j.id == id)
    }

    /// Reap any exited children and update job states. Returns the
    /// notifications to print for newly finished background jobs.
    pub fn reap_jobs(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        loop {
            let reaped = match sys::reap_one() {
                Ok(r) => r,
                Err(_) => None,
            };
            let Some((pid, raw)) = reaped else {
                break;
            };
            let result = sys::decode_raw(raw);
            let status = sys::wait_status(result);
            for job in self.jobs.iter_mut() {
                if job.pids.contains(&pid) {
                    job.pids.retain(|p| *p != pid);
                    if job.pids.is_empty() {
                        job.state = JobState::Done(status);
                    }
                }
            }
        }
        // Collect notifications for finished background jobs.
        let mut done_ids = Vec::new();
        for job in self.jobs.iter_mut() {
            if job.background && matches!(job.state, JobState::Done(_)) && !job.notified {
                job.notified = true;
                let JobState::Done(status) = job.state else {
                    continue;
                };
                let how = if status == 0 {
                    "Done".to_string()
                } else {
                    format!("Exit {status}")
                };
                notes.push(format!("[{}]+  {how}                  {}", job.id, job.cmd));
                done_ids.push(job.id);
            }
        }
        // Forget notified jobs, like bash does after printing.
        self.jobs.retain(|j| !done_ids.contains(&j.id));
        notes
    }

    /// The most recent job (for `%+` / bare `fg`).
    pub fn current_job_id(&self) -> Option<usize> {
        self.jobs.iter().last().map(|j| j.id)
    }
}

/// Signal name table for `kill` (name without the `SIG` prefix).
pub const SIGNAL_NAMES: &[(&str, i32)] = &[
    ("HUP", 1),
    ("INT", 2),
    ("QUIT", 3),
    ("ILL", 4),
    ("TRAP", 5),
    ("ABRT", 6),
    ("BUS", 7),
    ("FPE", 8),
    ("KILL", 9),
    ("USR1", 10),
    ("SEGV", 11),
    ("USR2", 12),
    ("PIPE", 13),
    ("ALRM", 14),
    ("TERM", 15),
    ("STKFLT", 16),
    ("CHLD", 17),
    ("CONT", 18),
    ("STOP", 19),
    ("TSTP", 20),
    ("TTIN", 21),
    ("TTOU", 22),
    ("URG", 23),
    ("XCPU", 24),
    ("XFSZ", 25),
    ("VTALRM", 26),
    ("PROF", 27),
    ("WINCH", 28),
    ("IO", 29),
    ("PWR", 30),
    ("SYS", 31),
];

pub fn signal_number(name: &str) -> Option<i32> {
    let upper = name.to_ascii_uppercase();
    let bare = upper.strip_prefix("SIG").unwrap_or(&upper);
    if let Ok(n) = bare.parse::<i32>() {
        if (1..=31).contains(&n) {
            return Some(n);
        }
        return None;
    }
    SIGNAL_NAMES
        .iter()
        .find(|(n, _)| *n == bare)
        .map(|(_, v)| *v)
}

pub fn signal_name(num: i32) -> Option<&'static str> {
    SIGNAL_NAMES
        .iter()
        .find(|(_, v)| *v == num)
        .map(|(n, _)| *n)
}
