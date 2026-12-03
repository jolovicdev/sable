//! Process descriptions for Windows games run through umu/Proton or standalone Wine.

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};

use crate::prefix_lock::PrefixVerb;
use crate::runtime::RuntimeInfo;

/// A command ready for the session supervisor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WineCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Stops leftover processes in the prefix (`wineserver -k`).
    pub kill_program: String,
    pub kill_env: BTreeMap<String, String>,
}

/// Settings shared by both engines.
#[derive(Clone, Debug)]
pub struct WineRequest<'a> {
    pub runtime: &'a RuntimeInfo,
    pub prefix: &'a Utf8Path,
    pub executable: &'a Utf8Path,
    pub args: &'a [String],
    pub win32: bool,
    pub esync: bool,
    pub fsync: bool,
    pub ntsync: bool,
    pub wayland: bool,
    pub hdr: bool,
    pub dll_overrides: Option<String>,
}

impl WineRequest<'_> {
    fn build(
        &self,
        program: String,
        vars: impl IntoIterator<Item = (&'static str, String)>,
        flags: &[(&'static str, bool)],
    ) -> WineCommand {
        let mut env: BTreeMap<String, String> =
            vars.into_iter().map(|(k, v)| (k.into(), v)).collect();
        env.insert("WINEPREFIX".into(), self.prefix.to_string());
        for &(k, on) in flags {
            if on {
                env.insert(k.into(), "1".into());
            }
        }
        if let Some(o) = &self.dll_overrides {
            env.insert("WINEDLLOVERRIDES".into(), o.clone());
        }
        let mut args = vec![self.executable.to_string()];
        args.extend(self.args.iter().cloned());
        WineCommand {
            program,
            args,
            env,
            kill_program: self.runtime.wineserver_binary().to_string(),
            kill_env: BTreeMap::from([("WINEPREFIX".into(), self.prefix.to_string())]),
        }
    }
}

/// Runs games through `umu-run` with a Proton build chosen and installed by Sable.
pub struct ProtonUmuEngine<'a> {
    pub umu_run: &'a Utf8Path,
    pub game_id: &'a str,
    pub store: &'a str,
    pub verb: PrefixVerb,
    pub umu_folders: Option<Utf8PathBuf>,
}

impl ProtonUmuEngine<'_> {
    pub fn command(&self, req: &WineRequest<'_>) -> WineCommand {
        let mut vars = vec![
            ("GAMEID", self.game_id.into()),
            ("STORE", self.store.into()),
            ("PROTONPATH", req.runtime.path.to_string()),
            ("WINEARCH", "win64".into()),
            ("PROTON_VERB", self.verb.proton_verb().into()),
        ];
        if let Some(f) = &self.umu_folders {
            vars.push(("UMU_FOLDERS_PATH", f.to_string()));
        }
        let flags = [
            ("PROTON_NO_ESYNC", !req.esync),
            ("PROTON_NO_FSYNC", !req.fsync),
            ("PROTON_USE_NTSYNC", req.ntsync),
            ("PROTON_ENABLE_WAYLAND", req.wayland),
            ("PROTON_ENABLE_HDR", req.hdr),
        ];
        req.build(self.umu_run.to_string(), vars, &flags)
    }
}

/// Ensures `<prefix>/pfx` symlinks to `.` when absent, matching `umu-run`'s layout so direct
/// Proton launches (`STEAM_COMPAT_DATA_PATH=<prefix>`) share the exact same `drive_c` and
/// registry files as `umu-run` and standalone Wine.
pub fn ensure_proton_pfx_link(prefix: &Utf8Path) -> std::io::Result<()> {
    std::fs::create_dir_all(prefix.as_std_path())?;
    let pfx = prefix.join("pfx");
    if std::fs::symlink_metadata(pfx.as_std_path()).is_err() {
        std::os::unix::fs::symlink(".", pfx.as_std_path())?;
    }
    Ok(())
}

/// Runs games directly through `<PROTONPATH>/proton <verb>` without `umu-run` / `pressure-vessel`.
///
/// Used when Sable wraps Proton inside its own single-level Bubblewrap sandbox on hosts whose
/// AppArmor/kernel policy (e.g. Ubuntu 25.04+/26.04 and Pop!_OS 26.04 `bwrap-userns-restrict`)
/// blocks nested user namespaces inside `/usr/bin/bwrap`.
pub struct ProtonDirectEngine<'a> {
    pub game_id: &'a str,
    pub install_dir: Option<&'a Utf8Path>,
    pub verb: PrefixVerb,
}

impl ProtonDirectEngine<'_> {
    pub fn command(&self, req: &WineRequest<'_>) -> WineCommand {
        let app_id = self.game_id.strip_prefix("umu-").unwrap_or(self.game_id);
        let numeric_app_id = if !app_id.is_empty() && app_id.bytes().all(|b| b.is_ascii_digit()) {
            app_id
        } else {
            "0"
        };
        let install_path = self
            .install_dir
            .or_else(|| req.executable.parent().filter(|p| !p.as_str().is_empty()))
            .unwrap_or(req.prefix);
        let vars = [
            ("STEAM_COMPAT_DATA_PATH", req.prefix.to_string()),
            (
                "STEAM_COMPAT_CLIENT_INSTALL_PATH",
                req.runtime.path.to_string(),
            ),
            ("STEAM_COMPAT_INSTALL_PATH", install_path.to_string()),
            ("SteamAppId", numeric_app_id.into()),
            ("SteamGameId", self.game_id.into()),
            ("WINEARCH", "win64".into()),
        ];
        let flags = [
            ("PROTON_NO_ESYNC", !req.esync),
            ("PROTON_NO_FSYNC", !req.fsync),
            ("PROTON_USE_NTSYNC", req.ntsync),
            ("PROTON_ENABLE_WAYLAND", req.wayland),
            ("PROTON_ENABLE_HDR", req.hdr),
        ];
        let mut cmd = req.build(req.runtime.proton_script().to_string(), vars, &flags);
        cmd.args.insert(0, self.verb.proton_verb().into());
        cmd
    }
}

/// Runs games with a standalone Wine build.
pub struct WineStandaloneEngine;

impl WineStandaloneEngine {
    pub fn command(&self, req: &WineRequest<'_>) -> WineCommand {
        let wine = req.runtime.wine_binary().to_string();
        let vars = [
            ("WINEARCH", if req.win32 { "win32" } else { "win64" }.into()),
            ("WINE", wine.clone()),
            ("WINESERVER", req.runtime.wineserver_binary().to_string()),
        ];
        req.build(
            wine,
            vars,
            &[("WINEESYNC", req.esync), ("WINEFSYNC", req.fsync)],
        )
    }
}

/// Selects Wine's graphics driver in the prefix registry (`wayland` or the default `x11`).
/// Must be called while no `wineserver` runs for the prefix.
pub fn set_graphics_driver(prefix: &Utf8Path, wayland: bool) -> Result<(), sable_core::SableError> {
    use crate::reg::{RegData, RegFile};
    let path = prefix.join("user.reg");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !wayland => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            RegFile::new("\\User\\S-1-5-21-0-0-0-1000").serialize()
        }
        Err(e) => return Err(e.into()),
    };
    let mut reg =
        RegFile::parse(&text).map_err(|e| sable_core::SableError::invalid(e.to_string()))?;
    let key = "Software\\Wine\\Drivers";
    if wayland {
        let now = sable_core::time::unix_now();
        reg.set(
            key,
            Some("Graphics"),
            RegData::String("wayland".into()),
            now,
        );
    } else if !reg.delete(key, Some("Graphics")) {
        return Ok(());
    }
    let tmp = prefix.join("user.reg.sable-tmp");
    std::fs::write(&tmp, reg.serialize())?;
    std::fs::rename(tmp, path)?;
    Ok(())
}
