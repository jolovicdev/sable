//! Per-prefix runtime ownership.
//!
//! A prefix may only be served by one `wineserver` (one Wine/Proton build) at a
//! time. Matching runtimes join the running server; mismatched ones are refused.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::sync::Mutex;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SableError;

/// How a process enters a prefix, as passed to Proton in `PROTON_VERB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefixVerb {
    WaitForExitAndRun,
    RunInPrefix,
}

impl PrefixVerb {
    pub fn proton_verb(self) -> &'static str {
        match self {
            Self::WaitForExitAndRun => "waitforexitandrun",
            Self::RunInPrefix => "runinprefix",
        }
    }
}

/// Whether Proton at `proton_dir` would leave `prefix` as it is (`version` matches `CURRENT_PREFIX_VERSION`).
pub fn proton_prefix_current(prefix: &Utf8Path, proton_dir: &Utf8Path) -> bool {
    let (Ok(stamp), Ok(script)) = (
        std::fs::read_to_string(prefix.join("version")),
        std::fs::read_to_string(proton_dir.join("proton")),
    ) else {
        return false;
    };
    script
        .lines()
        .find_map(|l| l.trim().strip_prefix("CURRENT_PREFIX_VERSION="))
        .is_some_and(|v| v.trim().trim_matches('"') == stamp.trim())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PrefixInode {
    pub dev: u64,
    pub ino: u64,
}

impl PrefixInode {
    fn of(path: &Utf8Path) -> std::io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
}

struct Active {
    path: Utf8PathBuf,
    runtime_id: String,
    holders: usize,
}

/// Held by the caller for as long as its process uses the prefix.
#[derive(Debug, PartialEq, Eq)]
pub struct PrefixClaim {
    pub inode: PrefixInode,
    pub path: Utf8PathBuf,
    pub runtime_id: String,
    pub verb: PrefixVerb,
}

#[derive(Default)]
pub struct PrefixLocks {
    active: Mutex<HashMap<PrefixInode, Active>>,
}

impl PrefixLocks {
    pub fn acquire(&self, prefix: &Utf8Path, runtime_id: &str) -> Result<PrefixClaim, SableError> {
        std::fs::create_dir_all(prefix)?;
        let path = prefix.canonicalize_utf8()?;
        let inode = PrefixInode::of(&path)?;
        let mut active = self
            .active
            .lock()
            .map_err(|_| SableError::internal("prefix lock table poisoned"))?;
        let verb = match active.get_mut(&inode) {
            Some(e) if e.runtime_id == runtime_id => {
                e.holders += 1;
                PrefixVerb::RunInPrefix
            }
            Some(e) => {
                return Err(SableError::PrefixBusyWithDifferentRuntime {
                    active_runtime: e.runtime_id.clone(),
                    requested_runtime: runtime_id.into(),
                });
            }
            None => {
                active.insert(
                    inode,
                    Active {
                        path: path.clone(),
                        runtime_id: runtime_id.into(),
                        holders: 1,
                    },
                );
                PrefixVerb::WaitForExitAndRun
            }
        };
        Ok(PrefixClaim {
            inode,
            path,
            runtime_id: runtime_id.into(),
            verb,
        })
    }

    pub fn release(&self, claim: &PrefixClaim) {
        if let Ok(mut active) = self.active.lock()
            && let Some(entry) = active.get_mut(&claim.inode)
        {
            entry.holders = entry.holders.saturating_sub(1);
            if entry.holders == 0 {
                active.remove(&claim.inode);
            }
        }
    }

    /// Runtime currently serving `prefix`, if any. Never creates the prefix.
    pub fn active_runtime(&self, prefix: &Utf8Path) -> Option<(Utf8PathBuf, String)> {
        let inode = PrefixInode::of(prefix).ok()?;
        let active = self.active.lock().ok()?;
        active
            .get(&inode)
            .map(|a| (a.path.clone(), a.runtime_id.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("pfx")).unwrap();
        (dir, path)
    }

    #[test]
    fn looking_up_a_missing_prefix_does_not_create_it() {
        let (_d, pfx) = temp();
        let locks = PrefixLocks::default();
        assert!(locks.active_runtime(&pfx).is_none() && !pfx.exists());
        let claim = locks.acquire(&pfx, "wine:9.0").unwrap();
        assert_eq!(
            locks.active_runtime(&pfx).map(|(_, r)| r).as_deref(),
            Some("wine:9.0")
        );
        locks.release(&claim);
        assert!(locks.active_runtime(&pfx).is_none());
    }

    #[test]
    fn prefix_is_current_only_when_stamps_match() {
        let (dir, pfx) = temp();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let proton = root.join("proton-build");
        std::fs::create_dir_all(&proton).unwrap();
        std::fs::create_dir_all(&pfx).unwrap();
        std::fs::write(
            proton.join("proton"),
            "#!/usr/bin/env python3\nCURRENT_PREFIX_VERSION=\"11.0-100\"\n",
        )
        .unwrap();
        assert!(!proton_prefix_current(&pfx, &proton));
        std::fs::write(pfx.join("version"), "11.0-100\n").unwrap();
        assert!(proton_prefix_current(&pfx, &proton));
        std::fs::write(pfx.join("version"), "10.0-34").unwrap();
        assert!(
            !proton_prefix_current(&pfx, &proton)
                && !proton_prefix_current(&pfx, &root.join("missing"))
        );
    }

    #[test]
    fn first_waits_second_joins_mismatch_is_refused() {
        let (_d, pfx) = temp();
        let locks = PrefixLocks::default();
        let game = locks.acquire(&pfx, "ge-proton:GE-Proton10-34").unwrap();
        let tool = locks.acquire(&pfx, "ge-proton:GE-Proton10-34").unwrap();
        assert_eq!(game.verb, PrefixVerb::WaitForExitAndRun);
        assert_eq!(
            (tool.verb, tool.verb.proton_verb()),
            (PrefixVerb::RunInPrefix, "runinprefix")
        );
        let err = locks.acquire(&pfx, "proton-steam:Proton 9.0").unwrap_err();
        assert_eq!(
            err,
            SableError::PrefixBusyWithDifferentRuntime {
                active_runtime: "ge-proton:GE-Proton10-34".into(),
                requested_runtime: "proton-steam:Proton 9.0".into(),
            }
        );
        locks.release(&tool);
        locks.release(&game);
        let next = locks.acquire(&pfx, "proton-steam:Proton 9.0").unwrap();
        assert_eq!(next.verb, PrefixVerb::WaitForExitAndRun);
    }

    #[test]
    fn different_spellings_of_one_prefix_share_a_lock() {
        let (dir, pfx) = temp();
        std::fs::create_dir_all(&pfx).unwrap();
        let link = Utf8PathBuf::from_path_buf(dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(&pfx, &link).unwrap();
        let locks = PrefixLocks::default();
        let a = locks.acquire(&pfx, "wine:9.0").unwrap();
        let b = locks.acquire(&link.join("."), "wine:9.0").unwrap();
        assert_eq!((a.inode, b.verb), (b.inode, PrefixVerb::RunInPrefix));
        assert!(locks.acquire(&link, "wine:10.0").is_err());
    }
}
