//! Unit files: the systemd-unit **subset** dracinit understands (plan §5C).
//!
//! Format (INI-style, one file per unit, `/etc/dracinit/services/`):
//!
//! ```ini
//! [Unit]
//! Description=Serial console getty
//! After=core.target
//! Wants=
//! Requires=core.target
//!
//! [Service]
//! Type=simple
//! ExecStart=/sbin/dracgetty ttyS0
//! Restart=always
//! RestartSec=1
//! StandardOutput=console
//!
//! [Install]
//! WantedBy=multi-user.target
//! ```
//!
//! Rules: unknown keys produce a warning (returned to the caller), unknown
//! sections and malformed lines are hard errors. `After` only orders units
//! that are both in the boot closure; `Requires` on a missing unit is fatal,
//! `Wants` on a missing unit is a warning. A dependency cycle is fatal.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Service start type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceType {
    /// Long-running: fork and continue; supervised afterwards.
    Simple,
    /// Run to completion before dependents start; exit status recorded.
    Oneshot,
}

/// Restart policy for `simple` services.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    No,
    OnFailure,
    Always,
}

/// Where a service's stdout/stderr goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Into the draclog ring file (default).
    Journal,
    /// To the console.
    Console,
    /// Discarded (`/dev/null`).
    Null,
}

/// One parsed unit file (`.service` or `.target`).
#[derive(Debug, Clone)]
pub struct Unit {
    /// File name, e.g. `dracdev.service` or `multi-user.target`.
    pub name: String,
    pub description: String,
    /// Units that must start before this one (ordering only).
    pub after: Vec<String>,
    /// Units pulled into the boot closure; failure to load is a warning.
    pub wants: Vec<String>,
    /// Units pulled in; failure to load is fatal.
    pub requires: Vec<String>,
    /// `None` for `.target` units.
    pub service: Option<Service>,
    /// `WantedBy` from `[Install]` (informational in Phase 2).
    pub wanted_by: Vec<String>,
}

/// The `[Service]` section of a `.service` unit.
#[derive(Debug, Clone)]
pub struct Service {
    pub kind: ServiceType,
    /// Command line, split into argv words (see [`split_words`]).
    pub exec_start: Vec<String>,
    pub exec_stop: Option<Vec<String>>,
    pub restart: RestartPolicy,
    pub restart_sec: u64,
    pub user: Option<String>,
    pub group: Option<String>,
    pub environment: Vec<(String, String)>,
    pub working_directory: Option<String>,
    pub output: Output,
    pub timeout_stop_sec: u64,
}

impl Default for Service {
    fn default() -> Self {
        Service {
            kind: ServiceType::Simple,
            exec_start: Vec::new(),
            exec_stop: None,
            restart: RestartPolicy::No,
            restart_sec: 1,
            user: None,
            group: None,
            environment: Vec::new(),
            working_directory: None,
            output: Output::Journal,
            timeout_stop_sec: 10,
        }
    }
}

/// Split a command line into words, honouring single and double quotes and
/// backslash escapes. `ExecStart=/sbin/foo "a b" 'c d'` → `["/sbin/foo",
/// "a b", "c d"]`. Unterminated quotes are an error.
pub fn split_words(s: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut in_word = false;
    for ch in s.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if escaped {
        return Err(format!("trailing backslash in command: {s}"));
    }
    if in_single || in_double {
        return Err(format!("unterminated quote in command: {s}"));
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

/// Parse one unit file's text. Returns the unit plus non-fatal warnings
/// (unknown keys). Hard errors are returned as `Err`.
pub fn parse_unit(name: &str, text: &str) -> Result<(Unit, Vec<String>), String> {
    let is_service = name.ends_with(".service");
    let is_target = name.ends_with(".target");
    if !is_service && !is_target {
        return Err(format!("{name}: unit name must end in .service or .target"));
    }
    let mut section = String::new();
    let mut unit = Unit {
        name: name.to_string(),
        description: String::new(),
        after: Vec::new(),
        wants: Vec::new(),
        requires: Vec::new(),
        service: if is_service {
            Some(Service::default())
        } else {
            None
        },
        wanted_by: Vec::new(),
    };
    let mut warnings = Vec::new();

    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(format!(
                    "{name}:{}: malformed section header: {line}",
                    lineno + 1
                ));
            }
            section = line[1..line.len() - 1].to_string();
            match section.as_str() {
                "Unit" | "Service" | "Install" => {}
                other => {
                    return Err(format!(
                        "{name}:{}: unknown section [{other}] (dracinit subset: [Unit] [Service] [Install])",
                        lineno + 1
                    ));
                }
            }
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => {
                return Err(format!(
                    "{name}:{}: malformed line (expected Key=Value): {line}",
                    lineno + 1
                ));
            }
        };
        if section.is_empty() {
            return Err(format!(
                "{name}:{}: key outside any section: {line}",
                lineno + 1
            ));
        }
        let list = |v: &str| -> Vec<String> { v.split_whitespace().map(str::to_string).collect() };
        match (section.as_str(), key) {
            ("Unit", "Description") => unit.description = value.to_string(),
            ("Unit", "After") => unit.after.extend(list(value)),
            ("Unit", "Wants") => unit.wants.extend(list(value)),
            ("Unit", "Requires") => unit.requires.extend(list(value)),
            ("Service", _) if !is_service => {
                return Err(format!(
                    "{name}:{}: [Service] in a .target file",
                    lineno + 1
                ));
            }
            ("Service", "Type") => {
                let svc = unit.service.as_mut().unwrap();
                svc.kind = match value {
                    "simple" => ServiceType::Simple,
                    "oneshot" => ServiceType::Oneshot,
                    other => {
                        return Err(format!(
                            "{name}:{}: unknown Type={other} (simple|oneshot)",
                            lineno + 1
                        ));
                    }
                };
            }
            ("Service", "ExecStart") => {
                let svc = unit.service.as_mut().unwrap();
                svc.exec_start = split_words(value)
                    .map_err(|e| format!("{name}:{}: ExecStart: {e}", lineno + 1))?;
            }
            ("Service", "ExecStop") => {
                let svc = unit.service.as_mut().unwrap();
                svc.exec_stop = Some(
                    split_words(value)
                        .map_err(|e| format!("{name}:{}: ExecStop: {e}", lineno + 1))?,
                );
            }
            ("Service", "Restart") => {
                let svc = unit.service.as_mut().unwrap();
                svc.restart = match value {
                    "no" => RestartPolicy::No,
                    "on-failure" => RestartPolicy::OnFailure,
                    "always" => RestartPolicy::Always,
                    other => {
                        return Err(format!(
                            "{name}:{}: unknown Restart={other} (no|on-failure|always)",
                            lineno + 1
                        ));
                    }
                };
            }
            ("Service", "RestartSec") => {
                let svc = unit.service.as_mut().unwrap();
                svc.restart_sec = value.parse::<u64>().map_err(|_| {
                    format!(
                        "{name}:{}: RestartSec must be a number of seconds",
                        lineno + 1
                    )
                })?;
            }
            ("Service", "User") => unit.service.as_mut().unwrap().user = Some(value.to_string()),
            ("Service", "Group") => unit.service.as_mut().unwrap().group = Some(value.to_string()),
            ("Service", "Environment") => {
                let svc = unit.service.as_mut().unwrap();
                let (k, v) = value.split_once('=').ok_or_else(|| {
                    format!("{name}:{}: Environment must be KEY=VALUE", lineno + 1)
                })?;
                svc.environment.push((k.to_string(), v.to_string()));
            }
            ("Service", "WorkingDirectory") => {
                unit.service.as_mut().unwrap().working_directory = Some(value.to_string())
            }
            ("Service", "StandardOutput") => {
                let svc = unit.service.as_mut().unwrap();
                svc.output = match value {
                    "journal" => Output::Journal,
                    "console" => Output::Console,
                    "null" => Output::Null,
                    other => {
                        return Err(format!(
                            "{name}:{}: unknown StandardOutput={other} (journal|console|null)",
                            lineno + 1
                        ));
                    }
                };
            }
            ("Service", "TimeoutStopSec") => {
                let svc = unit.service.as_mut().unwrap();
                svc.timeout_stop_sec = value.parse::<u64>().map_err(|_| {
                    format!(
                        "{name}:{}: TimeoutStopSec must be a number of seconds",
                        lineno + 1
                    )
                })?;
            }
            ("Install", "WantedBy") => unit.wanted_by.extend(list(value)),
            (sec, key) => {
                warnings.push(format!(
                    "{name}:{}: unknown key {key} in [{sec}] — ignored (recorded as debt, see PHASE2-DESIGN.md)",
                    lineno + 1
                ));
            }
        }
    }

    if is_service {
        let svc = unit.service.as_ref().unwrap();
        if svc.exec_start.is_empty() {
            return Err(format!("{name}: .service unit has no ExecStart"));
        }
    }
    Ok((unit, warnings))
}

/// Compute the boot closure of `target`: the target plus the transitive
/// `Wants`/`Requires` of every unit in it. Returns the units in start
/// order (topological, honouring `After` edges between closure members).
///
/// `load` resolves a unit name to its parsed `Unit` (or `None` if the file
/// does not exist). Errors: a `Requires` entry that cannot be loaded, or a
/// dependency cycle. A `Wants` entry that cannot be loaded is skipped with
/// a warning.
pub fn boot_order<F>(target: &str, load: &F) -> Result<(Vec<Unit>, Vec<String>), String>
where
    F: Fn(&str) -> Option<Unit>,
{
    let mut warnings = Vec::new();
    let mut closure: BTreeMap<String, Unit> = BTreeMap::new();
    let mut queue: Vec<String> = vec![target.to_string()];
    let mut queued: HashSet<String> = HashSet::new();
    queued.insert(target.to_string());

    while let Some(name) = queue.pop() {
        let unit = match load(&name) {
            Some(u) => u,
            None => {
                // Only reachable for the root target itself; Wants/Requires
                // misses are handled below where the relationship is known.
                return Err(format!("cannot load unit {name}"));
            }
        };
        for dep in unit.requires.iter() {
            match load(dep) {
                Some(_) => {
                    if queued.insert(dep.clone()) {
                        queue.push(dep.clone());
                    }
                }
                None => {
                    return Err(format!(
                        "{} requires {} but it cannot be loaded",
                        unit.name, dep
                    ));
                }
            }
        }
        for dep in unit.wants.iter() {
            match load(dep) {
                Some(_) => {
                    if queued.insert(dep.clone()) {
                        queue.push(dep.clone());
                    }
                }
                None => {
                    warnings.push(format!(
                        "{} wants {} but it cannot be loaded — skipped",
                        unit.name, dep
                    ));
                }
            }
        }
        closure.insert(name, unit);
    }

    // Topological sort (Kahn) over After edges inside the closure.
    let names: BTreeSet<String> = closure.keys().cloned().collect();
    let mut indegree: HashMap<String, usize> = HashMap::new();
    let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
    for name in &names {
        indegree.insert(name.clone(), 0);
    }
    for (name, unit) in &closure {
        for dep in &unit.after {
            if names.contains(dep) {
                // dep must come first: edge dep -> name.
                *indegree.get_mut(name).unwrap() += 1;
                dependents
                    .entry(dep.clone())
                    .or_default()
                    .push(name.clone());
            }
        }
    }
    let mut ready: Vec<String> = names
        .iter()
        .filter(|n| indegree[*n] == 0)
        .cloned()
        .collect();
    ready.sort();
    let mut ordered: Vec<Unit> = Vec::new();
    // Always take the alphabetically-first ready unit: deterministic order,
    // and a valid topological order (every emitted unit's After deps have
    // already been emitted).
    while !ready.is_empty() {
        let name = ready.remove(0);
        let unit = closure.get(&name).unwrap().clone();
        ordered.push(unit);
        if let Some(next) = dependents.get(&name) {
            let mut next = next.clone();
            next.sort();
            for dep in next {
                let d = indegree.get_mut(&dep).unwrap();
                *d -= 1;
                if *d == 0 {
                    ready.push(dep);
                }
            }
        }
        ready.sort();
    }
    if ordered.len() != closure.len() {
        let stuck: Vec<String> = names
            .iter()
            .filter(|n| !ordered.iter().any(|u| &u.name == *n))
            .cloned()
            .collect();
        return Err(format!("dependency cycle involving: {}", stuck.join(", ")));
    }
    Ok((ordered, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_full_service() {
        let (u, warns) = parse_unit(
            "demo.service",
            "[Unit]\nDescription=Demo\nAfter=core.target\nWants=a.service\nRequires=b.service\n\n[Service]\nType=oneshot\nExecStart=/bin/echo \"hello world\" 'x y'\nRestart=on-failure\nRestartSec=3\nUser=drac\nEnvironment=FOO=bar\nEnvironment=BAZ=qux quux\nWorkingDirectory=/tmp\nStandardOutput=console\nTimeoutStopSec=5\n\n[Install]\nWantedBy=multi-user.target\n",
        )
        .unwrap();
        assert!(warns.is_empty());
        assert_eq!(u.description, "Demo");
        assert_eq!(u.after, vec!["core.target"]);
        assert_eq!(u.wants, vec!["a.service"]);
        assert_eq!(u.requires, vec!["b.service"]);
        let s = u.service.unwrap();
        assert_eq!(s.kind, ServiceType::Oneshot);
        assert_eq!(s.exec_start, vec!["/bin/echo", "hello world", "x y"]);
        assert_eq!(s.restart, RestartPolicy::OnFailure);
        assert_eq!(s.restart_sec, 3);
        assert_eq!(s.user.as_deref(), Some("drac"));
        assert_eq!(
            s.environment,
            vec![
                ("FOO".into(), "bar".into()),
                ("BAZ".into(), "qux quux".into())
            ]
        );
        assert_eq!(s.working_directory.as_deref(), Some("/tmp"));
        assert_eq!(s.output, Output::Console);
        assert_eq!(s.timeout_stop_sec, 5);
        assert_eq!(u.wanted_by, vec!["multi-user.target"]);
    }

    #[test]
    fn parse_errors() {
        assert!(parse_unit("x.service", "[Service]\nType=simple\n").is_err()); // no ExecStart
        assert!(parse_unit("x.service", "[Bogus]\nA=1\n").is_err()); // unknown section
        assert!(parse_unit("x.service", "notakeyvalue\n").is_err());
        assert!(parse_unit("x.service", "[Service]\nType=weird\nExecStart=/bin/true\n").is_err());
        assert!(parse_unit("x.target", "[Service]\nExecStart=/bin/true\n").is_err());
        assert!(parse_unit("x.txt", "[Unit]\n").is_err());
    }

    #[test]
    fn unknown_key_is_warning_not_error() {
        let (_, warns) = parse_unit(
            "x.service",
            "[Service]\nExecStart=/bin/true\nSocketActivation=yes\n",
        )
        .unwrap();
        assert_eq!(warns.len(), 1);
        assert!(warns[0].contains("SocketActivation"));
    }

    #[test]
    fn split_words_quoting() {
        assert_eq!(
            split_words("/bin/echo a b").unwrap(),
            vec!["/bin/echo", "a", "b"]
        );
        assert_eq!(
            split_words("cmd \"a b\" 'c d' e\\ f").unwrap(),
            vec!["cmd", "a b", "c d", "e f"]
        );
        assert!(split_words("cmd \"unterminated").is_err());
        assert!(split_words("cmd trailing\\").is_err());
        assert_eq!(split_words("").unwrap(), Vec::<String>::new());
    }

    fn fixture_units() -> HashMap<String, Unit> {
        let mut m = HashMap::new();
        let add = |m: &mut HashMap<String, Unit>, name: &str, text: &str| {
            m.insert(name.to_string(), parse_unit(name, text).unwrap().0);
        };
        add(
            &mut m,
            "multi-user.target",
            "[Unit]\nDescription=Multi-user\nWants=core.target getty.service\nAfter=core.target\n",
        );
        add(
            &mut m,
            "core.target",
            "[Unit]\nDescription=Core\nWants=dracdev.service\n",
        );
        add(
            &mut m,
            "dracdev.service",
            "[Unit]\nDescription=Devices\nAfter=core.target\n[Service]\nExecStart=/sbin/dracdev\n",
        );
        add(&mut m, "getty.service", "[Unit]\nDescription=Getty\nAfter=core.target dracdev.service\n[Service]\nExecStart=/sbin/dracgetty tty1\nRestart=always\n");
        m
    }

    #[test]
    fn boot_order_respects_after() {
        let units = fixture_units();
        let load = |n: &str| units.get(n).cloned();
        let (order, warns) = boot_order("multi-user.target", &load).unwrap();
        assert!(warns.is_empty());
        let names: Vec<&str> = order.iter().map(|u| u.name.as_str()).collect();
        // core.target first (multi-user After core.target), dracdev before
        // getty (getty After dracdev), multi-user last.
        assert_eq!(names[0], "core.target");
        assert!(
            names.iter().position(|n| *n == "dracdev.service").unwrap()
                < names.iter().position(|n| *n == "getty.service").unwrap()
        );
        assert_eq!(*names.last().unwrap(), "multi-user.target");
        assert_eq!(names.len(), 4);
    }

    #[test]
    fn boot_order_missing_wants_is_warning() {
        let mut units = fixture_units();
        units
            .get_mut("core.target")
            .unwrap()
            .wants
            .push("ghost.service".into());
        let load = |n: &str| units.get(n).cloned();
        let (order, warns) = boot_order("multi-user.target", &load).unwrap();
        assert_eq!(warns.len(), 1);
        assert!(warns[0].contains("ghost.service"));
        assert_eq!(order.len(), 4);
    }

    #[test]
    fn boot_order_missing_requires_is_fatal() {
        let mut units = fixture_units();
        units
            .get_mut("core.target")
            .unwrap()
            .requires
            .push("ghost.service".into());
        let load = |n: &str| units.get(n).cloned();
        assert!(boot_order("multi-user.target", &load).is_err());
    }

    #[test]
    fn boot_order_cycle_is_fatal() {
        let mut units = fixture_units();
        units
            .get_mut("dracdev.service")
            .unwrap()
            .after
            .push("getty.service".into());
        // getty After dracdev AND dracdev After getty = cycle.
        let load = |n: &str| units.get(n).cloned();
        let err = boot_order("multi-user.target", &load).unwrap_err();
        assert!(err.contains("cycle"));
    }

    /// The unit files shipped in `etc/dracinit/services/` must parse with
    /// zero warnings, and `multi-user.target` must pull in `dracdev` first,
    /// then `core.target`, then `dracdod` (it has `After=core.target`),
    /// then both gettys, then itself.
    #[test]
    fn shipped_unit_files_parse() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../etc/dracinit/services");
        let mut units = HashMap::new();
        for name in [
            "dracdev.service",
            "zram.service",
            "core.target",
            "dracdod.service",
            "getty-console.service",
            "getty-tty1.service",
            "multi-user.target",
        ] {
            let text = std::fs::read_to_string(dir.join(name))
                .unwrap_or_else(|e| panic!("cannot read shipped {name}: {e}"));
            let (unit, warns) = parse_unit(name, &text).unwrap();
            assert!(warns.is_empty(), "{name} warnings: {warns:?}");
            units.insert(name.to_string(), unit);
        }
        let dracdev = units.get("dracdev.service").unwrap();
        assert_eq!(
            dracdev.service.as_ref().unwrap().exec_start,
            vec!["/sbin/dracdev"]
        );
        assert_eq!(
            dracdev.service.as_ref().unwrap().restart,
            RestartPolicy::OnFailure
        );
        let zram = units.get("zram.service").unwrap();
        assert_eq!(
            zram.service.as_ref().unwrap().exec_start,
            vec!["/usr/bin/dracdisk", "zram", "50%"]
        );
        assert_eq!(zram.service.as_ref().unwrap().kind, ServiceType::Oneshot);
        let load = |n: &str| units.get(n).cloned();
        let (order, warns) = boot_order("core.target", &load).unwrap();
        assert!(warns.is_empty());
        let names: Vec<&str> = order.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "dracdev.service",
                "zram.service",
                "core.target",
                "dracdod.service"
            ]
        );
        let (order, warns) = boot_order("multi-user.target", &load).unwrap();
        assert!(warns.is_empty());
        let names: Vec<&str> = order.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "dracdev.service",
                "zram.service",
                "core.target",
                "dracdod.service",
                "getty-console.service",
                "getty-tty1.service",
                "multi-user.target"
            ]
        );
    }
}
