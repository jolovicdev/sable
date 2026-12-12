//! Epic Games (through `legendary`) and Amazon Games (through `nile`).

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SableError;
use serde_json::Value;

use crate::secrets::BoxFuture;
use crate::store::{InstalledLaunch, StoreGame, StoreInstall, StoreProvider};
use crate::{json_arr, json_str, read_json};

/// Finds a store tool on `PATH` or in Sable's tools directory.
pub fn find_tool(name: &str, tools_dir: &Utf8Path) -> Option<Utf8PathBuf> {
    let local = tools_dir.join(name);
    if local.is_file() {
        Some(local)
    } else {
        sable_wine::which(name)
    }
}

async fn exec(program: &Utf8Path, args: &[&str]) -> Result<Vec<u8>, SableError> {
    let out = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| SableError::RuntimeMissing {
            runtime: format!("{program} ({e})"),
        })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = format!(
            "{program} failed: {}",
            err.lines().last().unwrap_or_default()
        );
        return Err(SableError::Unsupported { message: msg });
    }
    Ok(out.stdout)
}

fn external(
    program: &Utf8Path,
    args: &[&str],
) -> BoxFuture<'static, Result<StoreInstall, SableError>> {
    let plan = StoreInstall::External {
        program: program.to_path_buf(),
        args: args.iter().map(|s| (*s).to_string()).collect(),
    };
    Box::pin(async move { Ok(plan) })
}

/// The entry point an Amazon game declares in the `fuel.json` at its root.
pub(crate) fn fuel_launch(install_dir: &Utf8Path) -> Option<InstalledLaunch> {
    let fuel = read_json(&install_dir.join("fuel.json"))?;
    let executable = fuel.pointer("/Main/Command")?.as_str()?.replace('\\', "/");
    let args = fuel
        .pointer("/Main/Args")
        .map(json_arr)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    Some(InstalledLaunch { executable, args })
}

pub struct Legendary {
    pub program: Utf8PathBuf,
    /// Holds legendary's `installed.json`.
    pub config_dir: Utf8PathBuf,
}

impl StoreProvider for Legendary {
    fn id(&self) -> &'static str {
        "epic"
    }
    fn auth_url(&self) -> Option<String> {
        Some("https://legendary.gl/epiclogin".into())
    }

    fn exchange_code<'a>(&'a self, code: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move {
            exec(&self.program, &["auth", "--code", code.trim()])
                .await
                .map(drop)
        })
    }

    fn sync_library(&self) -> BoxFuture<'_, Result<Vec<StoreGame>, SableError>> {
        Box::pin(async move {
            let stdout = exec(&self.program, &["list", "--json"]).await?;
            let list: Value = serde_json::from_slice(&stdout).map_err(|e| {
                SableError::invalid(format!("{} returned invalid JSON: {e}", self.program))
            })?;
            Ok(json_arr(&list)
                .iter()
                .filter_map(|g| {
                    let plats = json_arr(&g["metadata"]["releaseInfo"][0]["platform"]);
                    let cover = json_arr(&g["metadata"]["keyImages"])
                        .iter()
                        .find(|i| i["type"] == "DieselGameBoxTall")
                        .and_then(|i| json_str(i, "url"))
                        .map(str::to_string);
                    Some(StoreGame {
                        provider: "epic",
                        external_id: json_str(g, "app_name")?.into(),
                        title: json_str(g, "app_title").unwrap_or_default().into(),
                        cover_url: cover,
                        windows: plats.is_empty() || plats.iter().any(|p| p == "Windows"),
                        linux: false,
                    })
                })
                .collect())
        })
    }

    fn plan_install<'a>(
        &'a self,
        id: &'a str,
        target: &'a Utf8Path,
    ) -> BoxFuture<'a, Result<StoreInstall, SableError>> {
        external(
            &self.program,
            &["install", id, "-y", "--game-folder", target.as_str()],
        )
    }

    fn installed_launch(&self, id: &str, _install_dir: &Utf8Path) -> Option<InstalledLaunch> {
        let installed = read_json(&self.config_dir.join("installed.json"))?;
        let game = installed.get(id)?;
        let executable = json_str(game, "executable")?.replace('\\', "/");
        let args = json_str(game, "launch_parameters")
            .and_then(|a| sable_installer::lutris::split_args(a).ok())
            .unwrap_or_default();
        Some(InstalledLaunch { executable, args })
    }

    fn uninstall<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move {
            exec(&self.program, &["uninstall", id, "-y", "--keep-files"])
                .await
                .map(drop)
        })
    }
}

pub struct Nile {
    pub program: Utf8PathBuf,
    pub config_dir: Utf8PathBuf,
}

impl StoreProvider for Nile {
    fn id(&self) -> &'static str {
        "amazon"
    }
    fn auth_url(&self) -> Option<String> {
        None
    }

    fn exchange_code<'a>(&'a self, _code: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move { exec(&self.program, &["auth", "--login"]).await.map(drop) })
    }

    fn sync_library(&self) -> BoxFuture<'_, Result<Vec<StoreGame>, SableError>> {
        Box::pin(async move {
            exec(&self.program, &["library", "sync"]).await?;
            let text = std::fs::read(self.config_dir.join("library.json"))?;
            let doc: Value =
                serde_json::from_slice(&text).map_err(|e| SableError::invalid(e.to_string()))?;
            Ok(json_arr(&doc)
                .iter()
                .filter_map(|g| {
                    let p = &g["product"];
                    let logo = p["productDetail"]["details"]["logoUrl"]
                        .as_str()
                        .map(str::to_string);
                    Some(StoreGame {
                        provider: "amazon",
                        external_id: json_str(p, "id")?.into(),
                        title: json_str(p, "title").unwrap_or_default().into(),
                        cover_url: logo,
                        windows: true,
                        linux: false,
                    })
                })
                .collect())
        })
    }

    fn plan_install<'a>(
        &'a self,
        id: &'a str,
        target: &'a Utf8Path,
    ) -> BoxFuture<'a, Result<StoreInstall, SableError>> {
        external(&self.program, &["install", id, "--path", target.as_str()])
    }

    fn installed_launch(&self, _id: &str, install_dir: &Utf8Path) -> Option<InstalledLaunch> {
        fuel_launch(install_dir)
    }

    fn uninstall<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async move { exec(&self.program, &["uninstall", id]).await.map(drop) })
    }
}
