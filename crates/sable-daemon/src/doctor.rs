//! Environment checks reported by `sable-cli doctor`.

use sable_ipc::{CheckStatus, DoctorCheck, DoctorReport};

use crate::state::Daemon;

pub fn check(
    id: &str,
    title: &str,
    status: CheckStatus,
    detail: impl Into<String>,
    hint: Option<&str>,
) -> DoctorCheck {
    DoctorCheck {
        id: id.into(),
        title: title.into(),
        status,
        detail: detail.into(),
        hint: hint.map(Into::into),
    }
}

pub async fn run(daemon: &Daemon) -> DoctorReport {
    let cgroup2 = std::path::Path::new("/sys/fs/cgroup/cgroup.controllers").exists();
    let backend = daemon.backend.name();
    let children =
        std::path::Path::new(&format!("/proc/{0}/task/{0}/children", std::process::id())).exists();
    let shim_ok =
        daemon.shim_bin.is_file() || sable_wine::which(daemon.shim_bin.as_str()).is_some();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let rows = [
        (
            "cgroup2",
            "Unified cgroup hierarchy",
            cgroup2,
            CheckStatus::Warn,
            if cgroup2 {
                "cgroup v2 is mounted".into()
            } else {
                "cgroup v2 is not mounted".into()
            },
            "Sessions fall back to subreaper supervision.",
        ),
        (
            "supervisor",
            "Session supervision",
            backend == "systemd-scope",
            CheckStatus::Info,
            format!("using the {backend} backend"),
            "Run sabled inside a systemd user session for per-game cgroup scopes.",
        ),
        (
            "proc-children",
            "Process tree tracking",
            children,
            CheckStatus::Info,
            if children {
                "/proc task children files are available".into()
            } else {
                "kernel lacks CONFIG_PROC_CHILDREN".into()
            },
            "Sessions follow child processes by scanning every /proc/<pid>/stat, which is slower.",
        ),
        (
            "shim",
            "Session helper",
            shim_ok,
            CheckStatus::Fail,
            daemon.shim_bin.to_string(),
            "Install sable-shim next to sabled or set SABLE_SHIM_BIN.",
        ),
    ];
    let mut checks: Vec<DoctorCheck> = rows
        .into_iter()
        .map(|(id, title, ok, fail, detail, hint)| {
            check(
                id,
                title,
                if ok { CheckStatus::Pass } else { fail },
                detail,
                (!ok).then_some(hint),
            )
        })
        .collect();
    checks.push(check("kernel", "Kernel", CheckStatus::Info, kernel, None));
    checks.extend(crate::runners::doctor_checks(daemon));
    DoctorReport { checks }
}
