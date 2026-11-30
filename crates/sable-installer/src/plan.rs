//! The installer plan: a validated, fully typed description of an installation.
//!
//! Both native `sable.install.toml` files and Lutris scripts compile into this
//! form before anything is downloaded, so malformed installers fail immediately.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::template::Template;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileSource {
    Url {
        url: String,
        filename: String,
        sha256: Option<String>,
    },
    /// The user must supply the file (for example a purchased installer).
    UserProvided { prompt: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSpec {
    pub id: String,
    pub source: FileSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveFormat {
    Tar,
    TarGz,
    TarXz,
    TarBz2,
    TarZst,
    Zip,
    SevenZip,
    Rar,
    /// GOG Linux `.sh` installer: a shell stub followed by a zip archive.
    GogShell,
}

const ARCHIVE_EXTS: &[(&str, ArchiveFormat)] = &[
    (".tar.gz", ArchiveFormat::TarGz),
    (".tgz", ArchiveFormat::TarGz),
    (".tar.xz", ArchiveFormat::TarXz),
    (".txz", ArchiveFormat::TarXz),
    (".tar.bz2", ArchiveFormat::TarBz2),
    (".tbz2", ArchiveFormat::TarBz2),
    (".tar.zst", ArchiveFormat::TarZst),
    (".tzst", ArchiveFormat::TarZst),
    (".tar", ArchiveFormat::Tar),
    (".zip", ArchiveFormat::Zip),
    (".7z", ArchiveFormat::SevenZip),
    (".rar", ArchiveFormat::Rar),
    (".sh", ArchiveFormat::GogShell),
];

impl ArchiveFormat {
    /// Guesses the format from a file name.
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        ARCHIVE_EXTS
            .iter()
            .find(|(ext, _)| lower.ends_with(ext))
            .map(|(_, fmt)| *fmt)
    }

    /// Parses a format alias or extension (such as `zip`, `tar.gz`, `tgz`, or `gzip`).
    pub fn parse_hint(hint: &str) -> Option<Self> {
        let lower = hint.to_ascii_lowercase();
        if lower == "gzip" {
            return Some(Self::TarGz);
        }
        let bare = lower.strip_prefix('.').unwrap_or(&lower);
        ARCHIVE_EXTS
            .iter()
            .find(|(ext, _)| &ext[1..] == bare)
            .map(|(_, fmt)| *fmt)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigFormat {
    Ini,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegValueData {
    String(String),
    Dword(u32),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    PromptChoice {
        id: String,
        description: String,
        /// `(value, label)` pairs.
        options: Vec<(String, String)>,
        preselect: Option<String>,
    },
    RequestDiscOrFile {
        prompt: String,
        /// A file that must exist on the disc, relative to its root.
        requires: Option<String>,
    },
    EnsureRuntime {
        runtime: String,
    },
    FetchUrl {
        file: String,
    },
    VerifyHash {
        file: String,
        sha256: String,
    },
    ExtractArchive {
        src: Template,
        dst: Template,
        format: Option<ArchiveFormat>,
    },
    ExtractInnoSetup {
        src: Template,
        dst: Template,
        gog: bool,
    },
    InitWinePrefix {
        prefix: Template,
        win32: bool,
    },
    WineExec {
        prefix: Template,
        executable: Template,
        args: Vec<Template>,
        working_dir: Option<Template>,
        env: BTreeMap<String, Template>,
    },
    /// Runs a Windows setup program, then finds the game it installed and stores it in
    /// the `game_exe` input (relative to the game directory).
    RunWindowsSetup {
        prefix: Template,
        executable: Template,
        args: Vec<Template>,
        working_dir: Option<Template>,
        title: String,
    },
    Winetricks {
        prefix: Template,
        verbs: Vec<String>,
    },
    PatchWineRegistry {
        prefix: Template,
        key: String,
        name: String,
        value: RegValueData,
    },
    CopyOrMerge {
        src: Template,
        dst: Template,
        merge: bool,
    },
    MovePath {
        src: Template,
        dst: Template,
    },
    CreateDirectory {
        path: Template,
    },
    WriteTextFile {
        path: Template,
        content: Template,
        append: bool,
    },
    WriteIniOrJson {
        path: Template,
        format: ConfigFormat,
        data: serde_json::Value,
        merge: bool,
    },
    ChmodExecutable {
        path: Template,
    },
    RunProgram {
        program: Template,
        args: Vec<Template>,
        working_dir: Option<Template>,
        env: BTreeMap<String, Template>,
    },
}

impl Step {
    pub fn label(&self) -> &'static str {
        match self {
            Self::PromptChoice { .. } => "Waiting for a choice",
            Self::RequestDiscOrFile { .. } => "Waiting for a disc",
            Self::EnsureRuntime { .. } => "Preparing runtime",
            Self::FetchUrl { .. } => "Downloading",
            Self::VerifyHash { .. } => "Verifying",
            Self::ExtractArchive { .. } | Self::ExtractInnoSetup { .. } => "Extracting",
            Self::InitWinePrefix { .. } => "Creating Wine prefix",
            Self::WineExec { .. } | Self::RunWindowsSetup { .. } => "Running installer",
            Self::Winetricks { .. } => "Installing Windows components",
            Self::PatchWineRegistry { .. } => "Updating registry",
            Self::CopyOrMerge { .. } | Self::MovePath { .. } => "Copying files",
            Self::CreateDirectory { .. } => "Creating directories",
            Self::WriteTextFile { .. } | Self::WriteIniOrJson { .. } => "Writing configuration",
            Self::ChmodExecutable { .. } => "Setting permissions",
            Self::RunProgram { .. } => "Running program",
        }
    }
}

/// How the installed game is launched.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEntry {
    pub exe: Option<Template>,
    pub args: Vec<String>,
    pub working_dir: Option<Template>,
    pub prefix: Option<Template>,
    pub win32: bool,
    pub options: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallerPlan {
    pub name: String,
    pub slug: String,
    pub version: String,
    pub runner: String,
    pub files: Vec<FileSpec>,
    pub steps: Vec<Step>,
    pub game: GameEntry,
    pub env: BTreeMap<String, String>,
}

impl InstallerPlan {
    /// Ids of every input menu the plan asks.
    pub fn inputs(&self) -> Vec<&str> {
        self.steps
            .iter()
            .filter_map(|s| match s {
                Step::PromptChoice { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }
}
