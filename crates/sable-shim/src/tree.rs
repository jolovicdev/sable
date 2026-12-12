//! Enumeration and classification of the processes a session owns.
//!
//! Enumeration is restricted to the shim's own descendants (or its cgroup). On
//! kernels without `CONFIG_PROC_CHILDREN` descendants are found from the parent
//! pid of every process; only their `stat` files are read.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::OnceLock;

use camino::Utf8Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: i32,
    /// Basename of `argv[0]`, split on both `/` and `\` so Wine paths work.
    pub argv0: String,
    /// Basename of the resolved `/proc/<pid>/exe` target, when readable.
    pub exe: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Foreground,
    Infrastructure,
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn children_of(pid: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
        return out;
    };
    for task in tasks.flatten() {
        let path = task.path().join("children");
        if let Ok(text) = fs::read_to_string(path) {
            out.extend(
                text.split_ascii_whitespace()
                    .filter_map(|p| p.parse::<i32>().ok()),
            );
        }
    }
    out
}

/// Whether the kernel provides `/proc/<pid>/task/<tid>/children` (`CONFIG_PROC_CHILDREN`).
fn has_children_files() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let pid = std::process::id();
        fs::metadata(format!("/proc/{pid}/task/{pid}/children")).is_ok()
    })
}

/// The parent pid in a `/proc/<pid>/stat` line.
fn parent_from_stat(stat: &str) -> Option<i32> {
    // The command name is parenthesised and may contain spaces; state and ppid follow the last ')'.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_ascii_whitespace().nth(1)?.parse().ok()
}

/// Children of every process, keyed by parent pid, from each `/proc/<pid>/stat`.
fn children_by_parent() -> HashMap<i32, Vec<i32>> {
    let mut out: HashMap<i32, Vec<i32>> = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        if let Some(ppid) = fs::read_to_string(entry.path().join("stat"))
            .ok()
            .as_deref()
            .and_then(parent_from_stat)
        {
            out.entry(ppid).or_default().push(pid);
        }
    }
    out
}

fn walk(root: i32, children: impl Fn(i32) -> Vec<i32>) -> Vec<i32> {
    let mut seen = HashSet::new();
    let mut stack = children(root);
    let mut out = Vec::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        out.push(pid);
        stack.extend(children(pid));
    }
    out
}

/// All live descendants of `root`, found by walking `/proc/<pid>/task/<tid>/children`,
/// or the parent pids in `/proc/<pid>/stat` where the kernel lacks those files.
pub fn descendants(root: i32) -> Vec<i32> {
    if has_children_files() {
        return walk(root, children_of);
    }
    let table = children_by_parent();
    walk(root, |pid| table.get(&pid).cloned().unwrap_or_default())
}

/// Members of a cgroup v2 directory other than `exclude`.
pub fn cgroup_members(dir: &Utf8Path, exclude: i32) -> Vec<i32> {
    fs::read_to_string(dir.join("cgroup.procs"))
        .map(|text| {
            text.lines()
                .filter_map(|l| l.trim().parse::<i32>().ok())
                .filter(|pid| *pid != exclude)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the process exists and is not a zombie.
pub fn is_live(pid: i32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The command name is parenthesised and may contain spaces; the state follows the last ')'.
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_ascii_whitespace().next())
        .is_some_and(|state| state != "Z" && state != "X")
}

pub fn inspect(pid: i32) -> Option<ProcInfo> {
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let argv0_raw = cmdline.split(|b| *b == 0).next().unwrap_or_default();
    let argv0 = basename(&String::from_utf8_lossy(argv0_raw)).to_string();
    let exe = fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    Some(ProcInfo { pid, argv0, exe })
}

/// Name-based classification rules for one session.
pub struct Classifier {
    infrastructure: HashSet<String>,
    include: HashSet<String>,
    exclude: HashSet<String>,
}

impl Classifier {
    pub fn new(infrastructure: &[&str], include: &[String], exclude: &[String]) -> Self {
        let lower = |s: &str| s.to_ascii_lowercase();
        Self {
            infrastructure: infrastructure.iter().map(|s| lower(s)).collect(),
            include: include.iter().map(|s| lower(s)).collect(),
            exclude: exclude.iter().map(|s| lower(s)).collect(),
        }
    }

    pub fn classify(&self, info: &ProcInfo) -> Class {
        let names = [
            Some(info.argv0.to_ascii_lowercase()),
            info.exe.as_deref().map(str::to_ascii_lowercase),
        ];
        let any = |set: &HashSet<String>| names.iter().flatten().any(|n| set.contains(n));
        if any(&self.include) {
            Class::Foreground
        } else if any(&self.exclude) || any(&self.infrastructure) {
            Class::Infrastructure
        } else {
            Class::Foreground
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(argv0: &str, exe: Option<&str>) -> ProcInfo {
        ProcInfo {
            pid: 1,
            argv0: basename(argv0).to_string(),
            exe: exe.map(str::to_string),
        }
    }

    #[test]
    fn wine_paths_and_overrides_classify() {
        let c = Classifier::new(
            sable_ipc::shim::INFRASTRUCTURE_PROCESSES,
            &["explorer.exe".to_string()],
            &["launcher.exe".to_string()],
        );
        assert_eq!(
            c.classify(&info(
                r"C:\windows\system32\services.exe",
                Some("wine64-preloader")
            )),
            Class::Infrastructure
        );
        assert_eq!(
            c.classify(&info("/usr/bin/wineserver", Some("wineserver"))),
            Class::Infrastructure
        );
        assert_eq!(
            c.classify(&info(r"Z:\games\Game.exe", Some("wine64-preloader"))),
            Class::Foreground
        );
        assert_eq!(
            c.classify(&info(r"C:\windows\explorer.exe", None)),
            Class::Foreground
        );
        assert_eq!(
            c.classify(&info(r"C:\x\Launcher.exe", None)),
            Class::Infrastructure
        );
    }

    #[test]
    fn parent_pid_is_read_after_the_command_name() {
        assert_eq!(parent_from_stat("42 (my game) S 17 42 42 0"), Some(17));
        assert_eq!(parent_from_stat("42 (a) b) R 1 42"), Some(1));
        assert_eq!(parent_from_stat("garbage"), None);
    }

    #[test]
    fn descendants_are_found_from_parent_pids_without_children_files() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 5 & wait"])
            .spawn()
            .unwrap();
        let me = std::process::id() as i32;
        let pid = child.id() as i32;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let (found, grandchildren) = loop {
            let table = children_by_parent();
            let found = walk(me, |p| table.get(&p).cloned().unwrap_or_default());
            let grandchildren = table.get(&pid).cloned().unwrap_or_default();
            if !grandchildren.is_empty() || std::time::Instant::now() >= deadline {
                break (found, grandchildren);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found.contains(&pid), "{found:?}");
        assert!(!grandchildren.is_empty(), "the sleep under sh is missing");
        assert!(grandchildren.iter().all(|g| found.contains(g)), "{found:?}");
    }

    #[test]
    fn own_children_are_listed_and_live() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let me = std::process::id() as i32;
        let pid = child.id() as i32;
        assert!(descendants(me).contains(&pid));
        assert!(is_live(pid));
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        let proc_info = loop {
            let info = inspect(pid).unwrap();
            if info.argv0 == "sleep" || std::time::Instant::now() >= deadline {
                break info;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(proc_info.argv0, "sleep");
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!is_live(pid));
    }
}
