//! Staging directories and atomic commits via `renameat2`.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::{SableError, TxId};

pub const STAGING_DIR: &str = ".sable-staging";

pub struct Staging {
    pub root: Utf8PathBuf,
    pub game_dir: Utf8PathBuf,
}

impl Staging {
    pub fn create(library: &Utf8Path, tx: TxId) -> Result<Self, SableError> {
        let root = library.join(STAGING_DIR).join(tx.to_string());
        if root.exists() {
            std::fs::remove_dir_all(&root)?;
        }
        let game_dir = root.join("game");
        std::fs::create_dir_all(&game_dir)?;
        Ok(Self { root, game_dir })
    }

    pub fn remove(&self) -> Result<(), SableError> {
        if self.root.exists() {
            std::fs::remove_dir_all(&self.root)?;
        }
        let parent = self
            .root
            .parent()
            .filter(|p| p.file_name() == Some(STAGING_DIR));
        if let Some(p) = parent
            && p.read_dir_utf8().is_ok_and(|mut d| d.next().is_none())
        {
            std::fs::remove_dir(p)?;
        }
        Ok(())
    }
}

fn cpath(path: &Utf8Path) -> Result<CString, SableError> {
    CString::new(path.as_std_path().as_os_str().as_bytes())
        .map_err(|_| SableError::invalid(format!("{path} contains a NUL byte")))
}

fn renameat2(src: &Utf8Path, dst: &Utf8Path, flags: libc::c_uint) -> Result<(), SableError> {
    let (s, d) = (cpath(src)?, cpath(dst)?);
    // SAFETY: both pointers are valid NUL-terminated strings for the duration of the call.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            s.as_ptr(),
            libc::AT_FDCWD,
            d.as_ptr(),
            flags,
        )
    } == 0
    {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if flags == libc::RENAME_NOREPLACE && err.raw_os_error() == Some(libc::EEXIST) {
        return Err(SableError::AlreadyExists {
            kind: "directory".into(),
            id: dst.to_string(),
        });
    }
    Err(err.into())
}

pub fn rename_noreplace(src: &Utf8Path, dst: &Utf8Path) -> Result<(), SableError> {
    renameat2(src, dst, libc::RENAME_NOREPLACE)
}

pub fn rename_exchange(a: &Utf8Path, b: &Utf8Path) -> Result<(), SableError> {
    renameat2(a, b, libc::RENAME_EXCHANGE)
}

fn clone_file(src: &Utf8Path, dst: &Utf8Path) -> Result<(), SableError> {
    use std::os::fd::AsRawFd;
    let (from, to) = (std::fs::File::open(src)?, std::fs::File::create(dst)?);
    // SAFETY: both descriptors are open for the duration of the call.
    if unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) } != 0 {
        drop(to);
        std::fs::copy(src, dst)?;
    }
    std::fs::set_permissions(dst, std::fs::metadata(src)?.permissions())?;
    Ok(())
}

/// Recursively copies `src` into `dst` using reflinks where possible. Symlinks are preserved.
pub fn clone_tree(src: &Utf8Path, dst: &Utf8Path) -> Result<(), SableError> {
    std::fs::create_dir_all(dst)?;
    for entry in src.read_dir_utf8()? {
        let entry = entry?;
        let (from, to, kind) = (
            entry.path(),
            dst.join(entry.file_name()),
            entry.file_type()?,
        );
        if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(from)?, &to)?;
        } else if kind.is_dir() {
            clone_tree(from, &to)?;
        } else {
            clone_file(from, &to)?;
        }
    }
    Ok(())
}

/// Copies or merges `src` into `dst`. Files at the destination are replaced.
pub fn merge_tree(src: &Utf8Path, dst: &Utf8Path) -> Result<(), SableError> {
    if !src.is_file() {
        return clone_tree(src, dst);
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let target = if dst.is_dir() {
        dst.join(src.file_name().unwrap_or("file"))
    } else {
        dst.to_path_buf()
    };
    clone_file(src, &target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap();
        (d, p)
    }

    #[test]
    fn noreplace_refuses_existing_target_and_exchange_swaps() {
        let (_d, root) = temp();
        for n in ["a", "b"] {
            std::fs::create_dir(root.join(n)).unwrap();
            std::fs::write(root.join(n).join("f"), n).unwrap();
        }
        assert!(matches!(
            rename_noreplace(&root.join("a"), &root.join("b")),
            Err(SableError::AlreadyExists { .. })
        ));
        rename_exchange(&root.join("a"), &root.join("b")).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("a/f")).unwrap(), "b");
        rename_noreplace(&root.join("a"), &root.join("c")).unwrap();
        assert!(root.join("c/f").exists());
    }

    #[test]
    fn clone_tree_copies_files_and_symlinks() {
        let (_d, root) = temp();
        std::fs::create_dir_all(root.join("src/sub")).unwrap();
        std::fs::write(root.join("src/sub/x"), "data").unwrap();
        std::os::unix::fs::symlink("sub/x", root.join("src/link")).unwrap();
        clone_tree(&root.join("src"), &root.join("dst")).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("dst/sub/x")).unwrap(),
            "data"
        );
        assert_eq!(
            std::fs::read_link(root.join("dst/link")).unwrap().to_str(),
            Some("sub/x")
        );
    }
}
