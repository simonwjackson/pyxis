//! Core-owned temporary files for provider downloads and cached audio.
use std::fs;
use std::path::{Path, PathBuf};

use ulid::Ulid;

pub(crate) struct StagingFile {
    path: PathBuf,
}

impl StagingFile {
    pub(crate) fn new(root: &Path) -> Result<Self, std::io::Error> {
        fs::create_dir_all(root)?;
        Ok(StagingFile {
            path: root.join(format!("{}.partial", Ulid::new())),
        })
    }

    pub(crate) fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
