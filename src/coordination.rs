use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::parent;

pub(crate) fn open_lock(archive: &Path, suffix: &str) -> Result<(PathBuf, File)> {
    let archive = match archive.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if archive.symlink_metadata().is_ok() {
                bail!("Целевой файл архива недоступен: {}", archive.display());
            }
            let name = archive.file_name().context("Укажите имя файла архива")?;
            std::fs::create_dir_all(parent(archive))?;
            parent(archive).canonicalize()?.join(name)
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Не удалось разрешить путь {}", archive.display()));
        }
    };
    let mut name = archive
        .file_name()
        .context("Укажите имя файла архива")?
        .to_os_string();
    name.push(suffix);
    let lock = archive.with_file_name(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .with_context(|| format!("Не удалось открыть файл блокировки {}", lock.display()))?;
    Ok((archive, file))
}

pub(crate) fn try_lock(file: &File) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error).context("Не удалось заблокировать архив"),
    }
}

pub(crate) fn open_collection_lock(archive: &Path) -> Result<(PathBuf, File)> {
    open_lock(archive, ".collect.lock")
}

/// Claim the background collector for an archive until the returned handle is dropped.
pub fn try_claim_daemon(archive: impl AsRef<Path>) -> Result<Option<File>> {
    let (_, file) = open_lock(archive.as_ref(), ".daemon.lock")?;
    Ok(try_lock(&file)?.then_some(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_paths_share_the_lock_until_the_owner_exits() -> Result<()> {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let nested = directory.path().join("nested");
        std::fs::create_dir(&nested)?;
        let archive = directory.path().join("history.sqlite3");
        let (resolved, first) = open_lock(&archive, ".collect.lock")?;
        let alias = nested.join("../history.sqlite3");
        let (alias_resolved, second) = open_lock(&alias, ".collect.lock")?;
        assert_eq!(resolved, alias_resolved);
        assert!(try_lock(&first)?);
        assert!(!try_lock(&second)?);
        let daemon = try_claim_daemon(&archive)?.expect("daemon lease");
        assert!(try_claim_daemon(&alias)?.is_none());
        drop(first);
        assert!(try_lock(&second)?);
        drop(daemon);
        assert!(try_claim_daemon(&alias)?.is_some());
        assert!(
            directory
                .path()
                .join("history.sqlite3.collect.lock")
                .exists()
        );
        Ok(())
    }
}
