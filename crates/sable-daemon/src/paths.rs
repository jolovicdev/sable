use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SessionId;

pub fn env_opt(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|v| !v.is_empty())
}

pub fn env_or(var: &str, default: &str) -> String {
    env_opt(var).unwrap_or_else(|| default.to_string())
}

fn xdg(var: &str, home: &Utf8Path, fallback: &str) -> Utf8PathBuf {
    env_opt(var)
        .map(Utf8PathBuf::from)
        .unwrap_or_else(|| home.join(fallback))
}

/// Filesystem locations used by the daemon, derived from XDG base directories.
#[derive(Clone, Debug)]
pub struct Paths {
    pub home: Utf8PathBuf,
    pub config: Utf8PathBuf,
    pub data: Utf8PathBuf,
    pub cache: Utf8PathBuf,
    pub state: Utf8PathBuf,
    pub runtime: Utf8PathBuf,
    pub socket: Utf8PathBuf,
}

impl Paths {
    pub fn from_env() -> Self {
        let home = Utf8PathBuf::from(env_or("HOME", "/"));
        Self {
            config: xdg("XDG_CONFIG_HOME", &home, ".config").join("sable"),
            data: xdg("XDG_DATA_HOME", &home, ".local/share").join("sable"),
            cache: xdg("XDG_CACHE_HOME", &home, ".cache").join("sable"),
            state: xdg("XDG_STATE_HOME", &home, ".local/state").join("sable"),
            runtime: sable_ipc::paths::runtime_dir(),
            socket: sable_ipc::paths::socket_path(),
            home,
        }
    }

    pub fn runtimes(&self) -> Utf8PathBuf {
        self.data.join("runtimes")
    }
    pub fn prefixes(&self) -> Utf8PathBuf {
        self.data.join("prefixes")
    }
    pub fn media(&self) -> Utf8PathBuf {
        self.data.join("media")
    }
    pub fn snapshots(&self) -> Utf8PathBuf {
        self.data.join("snapshots")
    }
    pub fn logs(&self) -> Utf8PathBuf {
        self.state.join("logs")
    }
    pub fn downloads(&self) -> Utf8PathBuf {
        self.cache.join("downloads")
    }
    pub fn library(&self) -> Utf8PathBuf {
        xdg("SABLE_LIBRARY_DIR", &self.home, "Games")
    }
    pub fn session_log(&self, slug: &str, id: SessionId) -> Utf8PathBuf {
        self.logs().join(format!("{slug}-{id}.log"))
    }
    pub fn session_control(&self, id: SessionId) -> Utf8PathBuf {
        self.runtime.join("sessions").join(format!("{id}.sock"))
    }
    pub fn session_result(&self, id: SessionId) -> Utf8PathBuf {
        self.state.join("sessions").join(format!("{id}.result"))
    }
    pub fn session_temp(&self, id: SessionId) -> Utf8PathBuf {
        self.runtime.join("sessions").join(id.to_string())
    }

    pub fn create_all(&self) -> std::io::Result<()> {
        let dirs = [
            self.config.clone(),
            self.data.clone(),
            self.cache.clone(),
            self.logs(),
            self.snapshots(),
            self.state.join("sessions"),
            self.runtime.join("sessions"),
        ];
        dirs.iter().try_for_each(std::fs::create_dir_all)
    }
}
