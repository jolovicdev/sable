//! Host checks for game runtimes.

use camino::Utf8Path;
use sable_ipc::{CheckStatus, DoctorCheck};
use sable_wine::runtime::RuntimeInfo;

use crate::gpu::GpuInfo;

fn check(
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

fn flag_check(
    id: &str,
    title: &str,
    ok: bool,
    fail_status: CheckStatus,
    detail: impl Into<String>,
    hint: Option<&str>,
) -> DoctorCheck {
    check(
        id,
        title,
        if ok { CheckStatus::Pass } else { fail_status },
        detail,
        (!ok).then_some(hint).flatten(),
    )
}

fn tool(id: &str, title: &str, bins: &[&str], missing: CheckStatus, hint: &str) -> DoctorCheck {
    match bins.iter().find_map(|b| sable_wine::which(b)) {
        Some(path) => check(id, title, CheckStatus::Pass, path.to_string(), None),
        None => check(
            id,
            title,
            missing,
            format!("{} not found on PATH", bins[0]),
            Some(hint),
        ),
    }
}

fn icd_arches() -> (Vec<String>, bool, bool) {
    let (mut names, mut has64, mut has32) = (Vec::new(), false, false);
    for dir in ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d"] {
        let Ok(entries) = Utf8Path::new(dir).read_dir_utf8() else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(json) = std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .ok_or(())
            else {
                continue;
            };
            let icd = &json["ICD"];
            let lib = icd["library_path"].as_str().unwrap_or_default();
            let file = entry.file_name().to_string();
            let (is64, is32) = match icd["library_arch"].as_str() {
                Some("64") => (true, false),
                Some("32") => (false, true),
                _ => {
                    let hint = format!("{lib} {file}");
                    let is32 =
                        hint.contains("i386") || hint.contains("i686") || hint.contains("lib32");
                    let bare = !lib.contains('/');
                    let lib32 = bare
                        && ["/usr/lib/i386-linux-gnu", "/usr/lib32"]
                            .iter()
                            .any(|d| Utf8Path::new(d).join(lib).exists());
                    let lib64 = !bare
                        || ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"]
                            .iter()
                            .any(|d| Utf8Path::new(d).join(lib).exists());
                    (!is32 && lib64, is32 || lib32)
                }
            };
            has64 |= is64;
            has32 |= is32;
            if is64 || is32 {
                names.push(file);
            }
        }
    }
    (names, has64, has32)
}

fn nofile_limit() -> Option<u64> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid out pointer.
    (unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0).then_some(limit.rlim_max)
}

fn kernel_at_least(major: u32, minor: u32) -> bool {
    let rel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut p = rel
        .trim()
        .split(['.', '-'])
        .filter_map(|s| s.parse::<u32>().ok());
    (p.next().unwrap_or(0), p.next().unwrap_or(0)) >= (major, minor)
}

pub fn checks(
    runtimes: &[RuntimeInfo],
    umu: Option<&Utf8Path>,
    gpus: &Result<Vec<GpuInfo>, String>,
) -> Vec<DoctorCheck> {
    let mut out = Vec::new();
    match gpus {
        Ok(list) if !list.is_empty() => out.extend(list.iter().map(|g| {
            check(
                "vulkan-device",
                "Vulkan device",
                CheckStatus::Pass,
                format!(
                    "{} (driver {}, Vulkan {}, {} MiB)",
                    g.name,
                    g.driver_version,
                    g.api_version,
                    g.vram_bytes >> 20
                ),
                None,
            )
        })),
        Ok(_) => out.push(check(
            "vulkan-device",
            "Vulkan device",
            CheckStatus::Fail,
            "no Vulkan devices",
            Some("Install the Vulkan driver for your GPU."),
        )),
        Err(err) => out.push(check(
            "vulkan-device",
            "Vulkan device",
            CheckStatus::Fail,
            err.clone(),
            Some("Install the Vulkan loader (libvulkan1)."),
        )),
    }

    let (icds, has64, has32) = icd_arches();
    out.push(flag_check(
        "vulkan-icd-64",
        "64-bit Vulkan drivers",
        has64,
        CheckStatus::Fail,
        if icds.is_empty() {
            "no ICD manifests found".into()
        } else {
            icds.join(", ")
        },
        Some("Install your GPU's 64-bit Vulkan driver."),
    ));
    out.push(flag_check(
        "vulkan-icd-32",
        "32-bit Vulkan drivers",
        has32,
        CheckStatus::Warn,
        if has32 { "32-bit driver present" } else { "no 32-bit Vulkan driver" },
        Some("32-bit Windows games need the i386 Vulkan driver (for example mesa-vulkan-drivers:i386 or the NVIDIA 32-bit libraries)."),
    ));

    let proton: Vec<&str> = runtimes
        .iter()
        .filter(|r| r.kind.is_proton())
        .map(|r| r.name.as_str())
        .collect();
    out.push(flag_check(
        "proton",
        "Proton builds",
        !proton.is_empty(),
        CheckStatus::Warn,
        if proton.is_empty() {
            "none installed".into()
        } else {
            proton.join(", ")
        },
        Some("Install GE-Proton with `sable-cli runtime install ge-proton`."),
    ));
    out.push(flag_check(
        "umu",
        "umu-launcher",
        umu.is_some(),
        CheckStatus::Warn,
        umu.map_or_else(|| "umu-run not found".into(), ToString::to_string),
        Some("Install it with `sable-cli runtime install umu`."),
    ));

    let ntsync = Utf8Path::new("/dev/ntsync").exists();
    out.push(flag_check(
        "ntsync",
        "NTSYNC driver",
        ntsync,
        CheckStatus::Info,
        if ntsync {
            "/dev/ntsync is available"
        } else {
            "/dev/ntsync is missing"
        },
        Some("Load the ntsync module (Linux 6.14 or newer) for the fastest Wine synchronisation."),
    ));
    let fsync = kernel_at_least(5, 16);
    out.push(flag_check(
        "fsync",
        "futex_waitv (fsync)",
        fsync,
        CheckStatus::Warn,
        if fsync {
            "kernel supports futex_waitv"
        } else {
            "kernel older than 5.16"
        },
        None,
    ));
    let limit = nofile_limit().unwrap_or(0);
    out.push(flag_check(
        "esync",
        "File descriptor limit (esync)",
        limit >= 524_288,
        CheckStatus::Warn,
        format!("hard limit {limit}"),
        Some("Raise the open file hard limit to at least 524288 (DefaultLimitNOFILE in systemd)."),
    ));

    for (id, title, bins, status, hint) in [
        (
            "innoextract",
            "innoextract",
            &["innoextract"][..],
            CheckStatus::Warn,
            "Needed for GOG offline installers.",
        ),
        (
            "7z",
            "7-Zip",
            &["7z", "7zz"][..],
            CheckStatus::Warn,
            "Needed for .7z and .rar archives in installers.",
        ),
        (
            "gamescope",
            "gamescope",
            &["gamescope"][..],
            CheckStatus::Info,
            "Install gamescope for resolution scaling and HDR.",
        ),
        (
            "mangohud",
            "MangoHud",
            &["mangohud"][..],
            CheckStatus::Info,
            "Install MangoHud for the performance overlay.",
        ),
        (
            "gamemode",
            "GameMode",
            &["gamemoderun"][..],
            CheckStatus::Info,
            "Install gamemode for CPU governor tuning.",
        ),
    ] {
        out.push(tool(id, title, bins, status, hint));
    }
    match sable_wine::which("bwrap") {
        Some(bin) => match crate::sandbox::probe_bwrap(&bin) {
            Ok(()) => {
                out.push(check(
                    "bwrap",
                    "Bubblewrap sandbox",
                    CheckStatus::Pass,
                    format!("{bin} (user namespaces ok)"),
                    None,
                ));
                match crate::sandbox::probe_nested_bwrap(&bin) {
                    Ok(()) => out.push(check(
                        "bwrap-nested",
                        "Nested Bubblewrap (Proton Lockout)",
                        CheckStatus::Pass,
                        "nested user/PID namespaces ok (Proton umu-run sandboxing supported)",
                        None,
                    )),
                    Err(err) => out.push(check(
                        "bwrap-nested",
                        "Nested Bubblewrap (Proton Lockout)",
                        CheckStatus::Warn,
                        format!("nested namespaces unavailable: {err}"),
                        Some(
                            "Proton (umu-run) sandboxing nests pressure-vessel inside Bubblewrap. \
                             Check AppArmor userns restrictions or use standalone Wine for Lockout.",
                        ),
                    )),
                }
            }
            Err(err) => out.push(check(
                "bwrap",
                "Bubblewrap sandbox",
                CheckStatus::Warn,
                format!("{bin}: {err}"),
                Some(
                    "Unprivileged user namespaces may be restricted by AppArmor \
                     (check `sysctl kernel.apparmor_restrict_unprivileged_userns`).",
                ),
            )),
        },
        None => out.push(check(
            "bwrap",
            "Bubblewrap sandbox",
            CheckStatus::Info,
            "bwrap not found on PATH",
            Some("Install bubblewrap to enable per-game filesystem and network sandboxing."),
        )),
    }
    match crate::sandbox::probe_landlock() {
        Some(abi) => out.push(check(
            "landlock",
            "Linux Landlock LSM",
            CheckStatus::Info,
            format!("ABI v{abi} enabled"),
            None,
        )),
        None => out.push(check(
            "landlock",
            "Linux Landlock LSM",
            CheckStatus::Info,
            "not enabled in kernel",
            None,
        )),
    }
    out
}
