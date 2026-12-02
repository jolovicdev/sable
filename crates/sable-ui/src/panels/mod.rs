//! State and updates of the settings drawer, artwork picker, and add/install wizard.

mod artwork;
mod inspector;
mod wizard;

pub use self::artwork::{ArtworkMsg, ArtworkPickerState, update_artwork};
pub use self::inspector::{
    InspectorField, InspectorMsg, InspectorState, Loaded, RemoveFlag, resolved_sandbox,
    update_inspector,
};
pub use self::wizard::{
    WizardField, WizardKind, WizardMsg, WizardState, on_install_done, on_install_prompt,
    on_progress, update_wizard,
};

macro_rules! call_resp {
    ($client:expr, $req:expr, $pat:path) => {
        match $client.call($req).await {
            Ok($pat(v)) => Ok(v),
            Ok(other) => Err(sable_ipc::client::ClientError::Unexpected(format!(
                "{other:?}"
            ))),
            Err(e) => Err(e),
        }
    };
}
pub(crate) use call_resp;

pub(crate) async fn pick_file(title: &str) -> Option<String> {
    let req = ashpd::desktop::file_chooser::SelectedFiles::open_file()
        .title(title)
        .modal(true);
    let resp = req.send().await.ok()?.response().ok()?;
    resp.uris()
        .first()?
        .to_file_path()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
}

pub(crate) async fn pick_folder(title: &str) -> Option<String> {
    let req = ashpd::desktop::file_chooser::SelectedFiles::open_file()
        .title(title)
        .directory(true)
        .modal(true);
    let resp = req.send().await.ok()?.response().ok()?;
    resp.uris()
        .first()?
        .to_file_path()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
}
