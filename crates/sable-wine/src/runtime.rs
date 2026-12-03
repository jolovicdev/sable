//! Discovery of installed Proton, Wine and umu builds.

use std::collections::HashSet;

use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeKind {
    GeProton,
    ProtonSteam,
    ProtonCompat,
    Wine,
}

impl RuntimeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GeProton => "ge-proton",
            Self::ProtonSteam => "proton-steam",
            Self::ProtonCompat => "proton",
            Self::Wine => "wine",
        }
    }

    pub fn is_proton(self) -> bool {
        !matches!(self, Self::Wine)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInfo {
    /// Stable identifier, `<kind>:<name>`.
    pub id: String,
    pub kind: RuntimeKind,
    pub name: String,
    pub path: Utf8PathBuf,
    pub managed: bool,
}

const STABLE_WINESERVERS: &[&str] = &[
    "/usr/lib/x86_64-linux-gnu/wine/wineserver",
    "/usr/lib/aarch64-linux-gnu/wine/wineserver",
    "/usr/lib/wine/wineserver",
    "/usr/lib64/wine/wineserver",
    "/usr/lib/i386-linux-gnu/wine/wineserver",
];

const DEV_WINESERVERS: &[&str] = &[
    "/usr/lib/x86_64-linux-gnu/wine-development/wineserver",
    "/usr/lib/aarch64-linux-gnu/wine-development/wineserver",
    "/usr/lib/wine-development/wineserver",
    "/usr/lib/i386-linux-gnu/wine-development/wineserver",
];

fn find_wineserver(wine: &Utf8Path, fallbacks: &[&Utf8Path]) -> Option<Utf8PathBuf> {
    let sibling = wine.with_file_name("wineserver");
    if sibling.is_file() {
        return Some(sibling);
    }
    if let Ok(canon) = wine.canonicalize_utf8() {
        let canon_sibling = canon.with_file_name("wineserver");
        if canon_sibling.is_file() {
            return Some(canon_sibling);
        }
    }
    fallbacks
        .iter()
        .find(|p| p.is_file())
        .map(|p| (*p).to_path_buf())
}

fn resolve_system_wineserver(wine: &Utf8Path) -> Option<Utf8PathBuf> {
    if let Some(found) = find_wineserver(wine, &[]) {
        return Some(found);
    }
    if let Some(found) = crate::which("wineserver") {
        return Some(found);
    }
    let is_dev = wine
        .canonicalize_utf8()
        .ok()
        .and_then(|p| p.file_name().map(str::to_string))
        .is_some_and(|n| n.contains("development"));
    let (first, second) = if is_dev {
        (DEV_WINESERVERS, STABLE_WINESERVERS)
    } else {
        (STABLE_WINESERVERS, DEV_WINESERVERS)
    };
    let fallbacks: Vec<&Utf8Path> = first
        .iter()
        .chain(second.iter())
        .map(|p| Utf8Path::new(*p))
        .collect();
    find_wineserver(wine, &fallbacks)
}

impl RuntimeInfo {
    /// `wine` executable of a standalone build, or Proton's bundled one.
    pub fn wine_binary(&self) -> Utf8PathBuf {
        if self.kind == RuntimeKind::Wine {
            let bin = self.path.join("bin/wine");
            return if bin.is_file() {
                bin
            } else {
                self.path.clone()
            };
        }
        ["files/bin/wine", "dist/bin/wine"]
            .into_iter()
            .map(|r| self.path.join(r))
            .find(|p| p.is_file())
            .unwrap_or_else(|| self.path.join("files/bin/wine"))
    }

    /// Entry script (`proton`) for Proton runtimes.
    pub fn proton_script(&self) -> Utf8PathBuf {
        self.path.join("proton")
    }

    /// `wineserver` matching [`Self::wine_binary`].
    pub fn wineserver_binary(&self) -> Utf8PathBuf {
        let wine = self.wine_binary();
        let sibling = wine.with_file_name("wineserver");
        if sibling.is_file() || self.kind != RuntimeKind::Wine || self.managed || !wine.is_file() {
            return sibling;
        }
        resolve_system_wineserver(&wine).unwrap_or(sibling)
    }
}

const STEAM_DIRS: &[&str] = &[
    ".steam/root",
    ".steam/steam",
    ".local/share/Steam",
    ".steam/debian-installation",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ".var/app/com.valvesoftware.Steam/data/Steam",
];

/// Steam installation roots, deduplicated by canonical path.
pub fn steam_roots(home: &Utf8Path) -> Vec<Utf8PathBuf> {
    let mut seen = HashSet::new();
    STEAM_DIRS
        .iter()
        .filter_map(|rel| home.join(rel).canonicalize_utf8().ok())
        .filter(|p| p.join("steamapps").is_dir() && seen.insert(p.clone()))
        .collect()
}

/// Library folders listed in `steamapps/libraryfolders.vdf`, including the root itself.
pub fn steam_library_folders(root: &Utf8Path) -> Vec<Utf8PathBuf> {
    let mut folders = vec![root.to_path_buf()];
    let Ok(text) = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) else {
        return folders;
    };
    for line in text.lines() {
        let mut parts = line.split('"').filter(|p| !p.trim().is_empty());
        if parts.next() == Some("path")
            && let Some(raw) = parts.next()
        {
            let p = Utf8PathBuf::from(raw.replace("\\\\", "\\"));
            let c = p.canonicalize_utf8().unwrap_or(p);
            if !folders.contains(&c) {
                folders.push(c);
            }
        }
    }
    folders
}

fn is_proton_dir(d: &Utf8Path) -> bool {
    d.join("proton").is_file() && (d.join("files").is_dir() || d.join("dist").is_dir())
}

fn subdirs(dir: &Utf8Path) -> Vec<Utf8PathBuf> {
    let Ok(entries) = dir.read_dir_utf8() else {
        return Vec::new();
    };
    let mut out: Vec<_> = entries
        .flatten()
        .map(|e| e.path().to_path_buf())
        .filter(|p| p.is_dir())
        .collect();
    out.sort();
    out
}

fn proton_name(dir: &Utf8Path) -> String {
    std::fs::read_to_string(dir.join("version"))
        .ok()
        .and_then(|v| v.split_whitespace().nth(1).map(str::to_string))
        .unwrap_or_else(|| dir.file_name().unwrap_or("proton").to_string())
}

/// Every runtime Sable can use. `managed_root` is Sable's own runtimes directory.
pub fn discover(managed_root: &Utf8Path, home: &Utf8Path) -> Vec<RuntimeInfo> {
    let mut found: Vec<RuntimeInfo> = Vec::new();
    let mut push = |kind: RuntimeKind, name: String, path: Utf8PathBuf, managed: bool| {
        let id = format!("{}:{name}", kind.as_str());
        if !found.iter().any(|r| r.id == id) {
            found.push(RuntimeInfo {
                id,
                kind,
                name,
                path,
                managed,
            });
        }
    };

    for dir in subdirs(&managed_root.join("ge-proton")) {
        if is_proton_dir(&dir) {
            push(RuntimeKind::GeProton, proton_name(&dir), dir, true);
        }
    }
    for dir in subdirs(&managed_root.join("wine")) {
        if dir.join("bin/wine").is_file() {
            push(
                RuntimeKind::Wine,
                dir.file_name().unwrap_or("wine").into(),
                dir,
                true,
            );
        }
    }
    for root in steam_roots(home) {
        for dir in subdirs(&root.join("compatibilitytools.d")) {
            if is_proton_dir(&dir) {
                let name = proton_name(&dir);
                let kind = if name.starts_with("GE-Proton") {
                    RuntimeKind::GeProton
                } else {
                    RuntimeKind::ProtonCompat
                };
                push(kind, name, dir, false);
            }
        }
        for lib in steam_library_folders(&root) {
            for dir in subdirs(&lib.join("steamapps/common")) {
                let name = dir.file_name().unwrap_or_default();
                if name.starts_with("Proton") && is_proton_dir(&dir) {
                    push(RuntimeKind::ProtonSteam, name.into(), dir, false);
                }
            }
        }
    }
    if let Some(wine) = crate::which("wine") {
        push(RuntimeKind::Wine, "system".into(), wine, false);
    }
    found
}

/// Preferred default runtime: newest GE-Proton, then Proton Experimental, then any Proton.
pub fn default_proton(runtimes: &[RuntimeInfo]) -> Option<&RuntimeInfo> {
    runtimes
        .iter()
        .filter(|r| r.kind == RuntimeKind::GeProton)
        .max_by_key(|r| version_key(&r.name))
        .or_else(|| runtimes.iter().find(|r| r.name == "Proton - Experimental"))
        .or_else(|| runtimes.iter().find(|r| r.kind.is_proton()))
}

fn version_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter_map(|p| p.parse().ok())
        .collect()
}

/// `umu-run` from Sable's runtimes directory (newest first), then `PATH`.
pub fn find_umu(managed_root: &Utf8Path) -> Option<Utf8PathBuf> {
    let mut versions = subdirs(&managed_root.join("umu"));
    versions.sort_by_key(|d| version_key(d.file_name().unwrap_or_default()));
    versions
        .iter()
        .rev()
        .flat_map(|d| [d.join("umu/umu-run"), d.join("umu-run")])
        .find(|p| p.is_file())
        .or_else(|| crate::which("umu-run"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_proton(dir: &Utf8Path, ver: &str) {
        std::fs::create_dir_all(dir.join("files/bin")).unwrap();
        std::fs::write(dir.join("proton"), "#!/usr/bin/env python3\n").unwrap();
        std::fs::write(dir.join("files/bin/wine"), "").unwrap();
        std::fs::write(dir.join("version"), format!("1700000000 {ver}\n")).unwrap();
    }

    #[test]
    fn discovers_managed_compat_and_steam_proton() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let (home, managed) = (root.join("home"), root.join("runtimes"));
        let steam = home.join(".steam/debian-installation");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        for link in ["root", "steam"] {
            std::os::unix::fs::symlink(&steam, home.join(".steam").join(link)).unwrap();
        }
        fake_proton(
            &steam.join("compatibilitytools.d/GE-Proton11-15-x86_64"),
            "GE-Proton11-15",
        );
        fake_proton(
            &steam.join("steamapps/common/Proton - Experimental"),
            "experimental-10",
        );
        fake_proton(&managed.join("ge-proton/GE-Proton10-34"), "GE-Proton10-34");
        fake_proton(&managed.join("ge-proton/GE-Proton10-4"), "GE-Proton10-4");

        let found = discover(&managed, &home);
        let ids: Vec<&str> = found.iter().map(|r| r.id.as_str()).collect();
        let expected = [
            "ge-proton:GE-Proton10-34",
            "ge-proton:GE-Proton11-15",
            "proton-steam:Proton - Experimental",
        ];
        for id in expected {
            assert!(ids.contains(&id), "{ids:?}");
        }
        assert_eq!(
            ids.iter().filter(|i| i.contains("GE-Proton11-15")).count(),
            1
        );
        assert_eq!(default_proton(&found).unwrap().name, "GE-Proton11-15");
        let exp = found
            .iter()
            .find(|r| r.kind == RuntimeKind::ProtonSteam)
            .unwrap();
        assert!(exp.wine_binary().ends_with("files/bin/wine"));
        assert!(exp.wineserver_binary().ends_with("files/bin/wineserver"));
    }

    #[test]
    fn version_keys_sort_numerically() {
        assert!(version_key("GE-Proton10-4") < version_key("GE-Proton10-34"));
        assert!(version_key("GE-Proton9-27") < version_key("GE-Proton10-1"));
    }

    #[test]
    fn wineserver_resolution_handles_siblings_symlinks_and_wrappers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();

        // Sibling wineserver is preferred when present.
        let sibling_dir = root.join("sibling/bin");
        std::fs::create_dir_all(&sibling_dir).unwrap();
        std::fs::write(sibling_dir.join("wine"), "").unwrap();
        std::fs::write(sibling_dir.join("wineserver"), "").unwrap();
        assert_eq!(
            find_wineserver(&sibling_dir.join("wine"), &[]),
            Some(sibling_dir.join("wineserver"))
        );

        // Symlinked wine resolves to wineserver next to the symlink target.
        let link_dir = root.join("links");
        std::fs::create_dir_all(&link_dir).unwrap();
        let link_wine = link_dir.join("wine");
        std::os::unix::fs::symlink(sibling_dir.join("wine"), &link_wine).unwrap();
        assert_eq!(
            find_wineserver(&link_wine, &[]),
            Some(sibling_dir.join("wineserver"))
        );

        // Wrapper wine without a sibling falls back to distro library paths.
        let wrap_dir = root.join("wrap");
        let lib_dir = root.join("lib/wine");
        std::fs::create_dir_all(&wrap_dir).unwrap();
        std::fs::create_dir_all(&lib_dir).unwrap();
        let wrap_wine = wrap_dir.join("wine");
        let lib_server = lib_dir.join("wineserver");
        std::fs::write(&wrap_wine, "#!/bin/sh\n").unwrap();
        std::fs::write(&lib_server, "").unwrap();
        assert_eq!(
            find_wineserver(&wrap_wine, &[lib_server.as_path()]),
            Some(lib_server)
        );

        // Managed builds and non-existent paths always return the sibling path.
        let managed_bin = root.join("managed/bin");
        std::fs::create_dir_all(&managed_bin).unwrap();
        std::fs::write(managed_bin.join("wine"), "").unwrap();
        let managed = RuntimeInfo {
            id: "wine:custom".into(),
            kind: RuntimeKind::Wine,
            name: "custom".into(),
            path: root.join("managed"),
            managed: true,
        };
        assert_eq!(managed.wineserver_binary(), managed_bin.join("wineserver"));

        let fake = RuntimeInfo {
            id: "wine:system".into(),
            kind: RuntimeKind::Wine,
            name: "system".into(),
            path: root.join("missing/bin/wine"),
            managed: false,
        };
        assert_eq!(
            fake.wineserver_binary(),
            root.join("missing/bin/wineserver")
        );
    }
}
