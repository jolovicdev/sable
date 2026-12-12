//! The common interface of store integrations.

use camino::Utf8PathBuf;
use sable_core::SableError;
use sable_installer::InstallerPlan;

use crate::secrets::BoxFuture;

/// A title the account owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreGame {
    pub provider: &'static str,
    pub external_id: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub windows: bool,
    pub linux: bool,
}

/// How a store game gets installed.
#[derive(Clone, Debug)]
pub enum StoreInstall {
    /// A regular installer plan (downloads and extraction run by the installer engine).
    Plan(Box<InstallerPlan>),
    /// A GOG Galaxy build downloaded by the depot downloader.
    GogBuild { product: String, build_id: String },
    /// The store's own command-line tool performs the install.
    External {
        program: Utf8PathBuf,
        args: Vec<String>,
    },
}

/// A game's entry point as the store's tool recorded it after an install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledLaunch {
    /// Relative to the install directory, with `/` separators.
    pub executable: String,
    pub args: Vec<String>,
}

pub trait StoreProvider: Send + Sync {
    fn id(&self) -> &'static str;
    /// Where the user signs in, if the store uses a browser login.
    fn auth_url(&self) -> Option<String>;
    /// Completes sign-in with the code or key the user pasted back.
    fn exchange_code<'a>(&'a self, code: &'a str) -> BoxFuture<'a, Result<(), SableError>>;
    fn sync_library(&self) -> BoxFuture<'_, Result<Vec<StoreGame>, SableError>>;
    fn plan_install<'a>(
        &'a self,
        external_id: &'a str,
        target: &'a camino::Utf8Path,
    ) -> BoxFuture<'a, Result<StoreInstall, SableError>>;
    /// The entry point of a game that [`StoreInstall::External`] installed into
    /// `install_dir`, read from the store tool's own records.
    fn installed_launch(
        &self,
        _external_id: &str,
        _install_dir: &camino::Utf8Path,
    ) -> Option<InstalledLaunch> {
        None
    }
    /// Notifies an external store tool that a game has been uninstalled.
    fn uninstall<'a>(&'a self, _external_id: &'a str) -> BoxFuture<'a, Result<(), SableError>> {
        Box::pin(async { Ok(()) })
    }
}
