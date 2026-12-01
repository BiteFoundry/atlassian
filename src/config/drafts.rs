use std::{collections::HashMap, fs, path::Path};

use anyhow::{Context, Result};
use bitefoundry_auth::write_atomic_0600;
use serde::{Deserialize, Serialize};

use super::drafts_file_path;

/// Persistent draft store backed by `drafts.json` (`0600` permissions on Unix).
/// Keys follow conventions like `"comment:PROJ-123"`, `"issue:PROJ"`, `"page:ENG:12345"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DraftStore {
    pub drafts: HashMap<String, String>,
}

impl DraftStore {
    pub fn load() -> Self {
        Self::load_from(&drafts_file_path()).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read drafts file: {}", path.display()))?;
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        let map: HashMap<String, String> = serde_json::from_str(&raw)
            .with_context(|| format!("Failed to parse drafts file: {}", path.display()))?;
        Ok(Self { drafts: map })
    }

    pub fn save(&self) -> Result<()> {
        #[cfg(test)]
        if std::env::var_os("ATLASSIAN_CONFIG_DIR").is_none() {
            return Ok(());
        }
        self.save_to(&drafts_file_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let bytes =
            serde_json::to_vec_pretty(&self.drafts).context("Failed to serialize drafts")?;
        write_atomic_0600(path, &bytes)
            .with_context(|| format!("Failed to save drafts file: {}", path.display()))
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.drafts.get(key).map(String::as_str)
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        if value.trim().is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(key, value);
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.drafts.remove(key)
    }

    pub fn len(&self) -> usize {
        self.drafts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.drafts.is_empty()
    }
}
