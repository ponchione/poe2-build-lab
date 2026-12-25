use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DbFileStamp {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl DbFileStamp {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        if !path.exists() {
            bail!(
                "file {} does not exist (run 'poe2lab ingest' if this is data/poe2.db)",
                path.display()
            );
        }
        let meta =
            fs::metadata(path).with_context(|| format!("failed to stat {}", path.display()))?;
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        Ok(Self {
            path: path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            dev,
            #[cfg(unix)]
            ino,
        })
    }
}

pub(crate) struct StampedValue<T> {
    pub(crate) stamp: DbFileStamp,
    pub(crate) value: T,
}

pub(crate) fn ensure_stamped<'a, T>(
    slot: &'a mut Option<StampedValue<T>>,
    path: &Path,
    loader: impl FnOnce(&Path) -> Result<T>,
) -> Result<(bool, &'a T)> {
    let stamp = DbFileStamp::read(path)?;
    let changed = !slot.as_ref().is_some_and(|c| c.stamp == stamp);
    if changed {
        *slot = Some(StampedValue {
            stamp,
            value: loader(path)?,
        });
    }
    Ok((changed, ensured(slot)))
}

/// The value a preceding `ensure_*` call loaded into `slot`.
pub(crate) fn ensured<T>(slot: &Option<StampedValue<T>>) -> &T {
    &slot.as_ref().expect("session resource ensured").value
}
