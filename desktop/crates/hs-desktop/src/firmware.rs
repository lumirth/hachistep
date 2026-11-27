use anyhow::{ensure, Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Firmware {
    Path(PathBuf),
    Legacy { name: String, hash: String },
}

impl Firmware {
    pub fn from_path(path: PathBuf) -> Result<Self> {
        validate(&path)?;
        Ok(Self::Path(path))
    }

    pub fn migrate(self) -> Option<Self> {
        match &self {
            Self::Path(_) => Some(self),
            Self::Legacy { hash, .. } => legacy_retained(hash).map(|_| self),
        }
    }

    pub fn path(&self) -> Option<PathBuf> {
        match self {
            Self::Path(path) => Some(path.clone()),
            Self::Legacy { hash, .. } => legacy_retained(hash),
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Path(path) => crate::settings::filename(path),
            Self::Legacy { name, .. } => name.clone(),
        }
    }
}

pub(crate) fn validate(path: &Path) -> Result<()> {
    let metadata =
        fs::metadata(path).with_context(|| format!("Could not open {}", path.display()))?;
    ensure!(metadata.is_file(), "Firmware must be a file");
    ensure!(
        metadata.len() == 49_152,
        "Firmware must contain 49,152 bytes"
    );
    Ok(())
}

pub(crate) fn stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    Some((modified, metadata.len()))
}

fn legacy_retained(hash: &str) -> Option<PathBuf> {
    if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let path = ProjectDirs::from("", "", "hachistep")?
        .data_local_dir()
        .join("firmware")
        .join(format!("{hash}.bin"));
    let bytes = fs::read(&path).ok()?;
    (bytes.len() == 49_152 && format!("{:x}", Sha256::digest(&bytes)) == hash).then_some(path)
}
