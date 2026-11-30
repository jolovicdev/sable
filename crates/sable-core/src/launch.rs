use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

/// Fully resolved process description handed to the supervisor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedLaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    /// `None` removes the variable from the inherited environment.
    pub env: BTreeMap<String, Option<String>>,
    pub working_dir: Utf8PathBuf,
}

impl ResolvedLaunchSpec {
    pub fn new(program: impl Into<String>, working_dir: impl Into<Utf8PathBuf>) -> Self {
        Self {
            program: program.into(),
            working_dir: working_dir.into(),
            ..Self::default()
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn set_env(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.env.insert(key.into(), Some(value.into()));
    }

    /// Wraps the current command with a prefix command (for example gamescope `--`).
    pub fn wrap(self, program: impl Into<String>, mut prefix_args: Vec<String>) -> Self {
        prefix_args.push(self.program);
        prefix_args.extend(self.args);
        Self {
            program: program.into(),
            args: prefix_args,
            ..self
        }
    }

    /// Command line rendered for logs. Not suitable for shell execution.
    pub fn display_command(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(|p| {
                if p.is_empty() || p.contains(char::is_whitespace) {
                    format!("{p:?}")
                } else {
                    p.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// A Wine program run in a game's prefix instead of the game.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WineTool {
    Winecfg,
    Regedit,
    /// A Wine command prompt in its own window.
    Console,
    /// winetricks with the given verbs, run unattended.
    Winetricks {
        verbs: Vec<String>,
    },
    /// Any Windows program, run in the prefix.
    Run {
        path: Utf8PathBuf,
        args: Vec<String>,
    },
}

impl WineTool {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Winecfg => "winecfg",
            Self::Regedit => "regedit",
            Self::Console => "console",
            Self::Winetricks { .. } => "winetricks",
            Self::Run { .. } => "run",
        }
    }

    /// Rejects winetricks verbs that look like options or contain invalid characters,
    /// and programs that do not exist.
    pub fn validate(&self) -> Result<(), crate::SableError> {
        match self {
            Self::Winetricks { verbs } if verbs.is_empty() => Err(crate::SableError::invalid(
                "winetricks needs at least one verb",
            )),
            Self::Winetricks { verbs } => {
                for verb in verbs {
                    let valid = !verb.starts_with('-')
                        && verb.chars().all(|c| {
                            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '=' | '.')
                        });
                    if !valid {
                        return Err(crate::SableError::invalid(format!(
                            "{verb:?} is not a winetricks verb"
                        )));
                    }
                }
                Ok(())
            }
            Self::Run { path, .. } if !path.is_file() => {
                Err(crate::SableError::ExecutableMissing {
                    path: path.to_string(),
                })
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_prepends_wrapper_command() {
        let spec = ResolvedLaunchSpec::new("/games/x/game", "/games/x")
            .arg("--windowed")
            .wrap("gamescope", vec!["-W".into(), "1920".into(), "--".into()]);
        assert_eq!(spec.program, "gamescope");
        assert_eq!(
            spec.args,
            ["-W", "1920", "--", "/games/x/game", "--windowed"]
        );
        assert_eq!(
            spec.display_command(),
            "gamescope -W 1920 -- /games/x/game --windowed"
        );
    }
}
