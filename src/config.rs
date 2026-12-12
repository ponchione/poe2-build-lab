use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VendorLock {
    pub pob2: RepoPin,
    pub skilltree: RepoPin,
    pub luajit: RepoPin,
    pub luautf8: RepoPin,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoPin {
    pub repo: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    pub rev: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeManifest {
    pub luajit_rev: String,
    pub luautf8_rev: String,
    #[serde(default)]
    pub luautf8_tag: Option<String>,
    pub luajit_version: String,
    pub built_at: String,
}

#[derive(Debug, Clone)]
pub struct WorkspacePaths {
    pub root: PathBuf,
}

impl WorkspacePaths {
    pub fn discover(explicit_root: Option<&Path>) -> Result<Self> {
        if let Some(root) = explicit_root {
            let abs = fs::canonicalize(root)
                .with_context(|| format!("failed to resolve workspace root {}", root.display()))?;
            return Ok(Self { root: abs });
        }

        let mut dir = std::env::current_dir().context("failed to read current directory")?;
        loop {
            if dir.join("vendor.lock").is_file() {
                return Ok(Self { root: dir });
            }
            if !dir.pop() {
                break;
            }
        }
        bail!("could not find vendor.lock in current directory or any parent directory");
    }

    pub fn vendor_lock(&self) -> PathBuf {
        self.root.join("vendor.lock")
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join(".runtime")
    }

    pub fn luajit_bin(&self) -> PathBuf {
        self.runtime_dir().join("bin").join("luajit")
    }

    pub fn luautf8_lib_dir(&self) -> PathBuf {
        self.runtime_dir().join("lib")
    }

    pub fn luautf8_lib(&self) -> PathBuf {
        self.luautf8_lib_dir().join("lua-utf8.so")
    }

    pub fn runtime_manifest(&self) -> PathBuf {
        self.runtime_dir().join("manifest.json")
    }

    pub fn pob2_dir(&self) -> PathBuf {
        self.root.join("vendor").join("PathOfBuilding-PoE2")
    }

    pub fn pob2_src_dir(&self) -> PathBuf {
        self.pob2_dir().join("src")
    }

    pub fn skilltree_dir(&self) -> PathBuf {
        self.root.join("vendor").join("poe2-skilltree-export")
    }

    pub fn worker_script(&self) -> PathBuf {
        self.root.join("lua").join("pob2_worker.lua")
    }

    pub fn load_vendor_lock(&self) -> Result<VendorLock> {
        let path = self.vendor_lock();
        let text = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn load_runtime_manifest(&self) -> Result<RuntimeManifest> {
        let path = self.runtime_manifest();
        let text = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }
}
