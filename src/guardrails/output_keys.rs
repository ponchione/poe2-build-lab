use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::WorkspacePaths;
use crate::pob::EvalOutput;

pub fn output_keys_fixture_path(paths: &WorkspacePaths) -> PathBuf {
    paths
        .root
        .join("tests")
        .join("fixtures")
        .join("output_keys.json")
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum OutputKeyError {
    #[error("output key '{key}' is not recorded in tests/fixtures/output_keys.json")]
    UnverifiedKey { key: String },

    #[error("required verified PoB2 output key '{key}' is missing from evaluation output")]
    MissingOutputKey { key: String },

    #[error("output key '{key}' had unexpected scalar type (expected {expected})")]
    WrongValueType { key: String, expected: &'static str },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputKeyMeta {
    pub value_type: String,
    pub always_present: bool,
    #[serde(default)]
    pub present_in: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputKeysFixture {
    pub schema_version: u32,
    pub pob2_version: String,
    pub tree_version: String,
    #[serde(default)]
    pub guardrail_keys: BTreeMap<String, Vec<String>>,
    pub keys: BTreeMap<String, OutputKeyMeta>,
}

/// Authoritative registry of PoB2 `mainOutput` keys verified in `tests/fixtures/output_keys.json`.
///
/// Every guardrail pass reads PoB2 outputs strictly through this registry so:
/// 1. Reading an unverified / typoed key is rejected immediately (`UnverifiedKey`).
/// 2. Missing keys in a PoB2 `EvalOutput` fail the audit loudly (`MissingOutputKey`) instead of
///    silently defaulting to zero and letting a broken evaluation pass (§6.6).
#[derive(Debug, Clone)]
pub struct OutputKeyRegistry {
    fixture: OutputKeysFixture,
}

impl OutputKeyRegistry {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read output keys fixture {}", path.display()))?;
        let fixture: OutputKeysFixture = serde_json::from_str(&text)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        Ok(Self { fixture })
    }

    pub fn load_from_workspace(paths: &WorkspacePaths) -> Result<Self> {
        Self::load_from_path(&output_keys_fixture_path(paths))
    }

    pub fn is_verified(&self, key: &str) -> bool {
        self.fixture.keys.contains_key(key)
    }

    pub fn meta(&self, key: &str) -> Option<&OutputKeyMeta> {
        self.fixture.keys.get(key)
    }

    pub fn fixture(&self) -> &OutputKeysFixture {
        &self.fixture
    }

    /// Reads a verified numeric output key (including non-finite values such as `+inf` for CI
    /// `ChaosMaximumHitTaken`). Fails loudly if the key is unverified or absent from `eval`.
    pub fn require_f64(
        &self,
        eval: &EvalOutput,
        key: &str,
    ) -> std::result::Result<f64, OutputKeyError> {
        let meta = self
            .fixture
            .keys
            .get(key)
            .ok_or_else(|| OutputKeyError::UnverifiedKey {
                key: key.to_string(),
            })?;
        if meta.value_type != "number" {
            return Err(OutputKeyError::WrongValueType {
                key: key.to_string(),
                expected: "number",
            });
        }
        eval.get_f64(key)
            .ok_or_else(|| OutputKeyError::MissingOutputKey {
                key: key.to_string(),
            })
    }

    /// Reads a verified conditional numeric key (e.g. `ReqStr` or `ReqInt`, which PoB2 only emits
    /// when > 0), falling back to a verified always-present numeric companion key (e.g.
    /// `ReqStrString`, `ReqIntString`). Fails loudly if either key is unverified or if both are
    /// absent from `eval`.
    pub fn require_f64_with_fallback(
        &self,
        eval: &EvalOutput,
        primary_key: &str,
        fallback_key: &str,
    ) -> std::result::Result<f64, OutputKeyError> {
        let primary_meta =
            self.fixture
                .keys
                .get(primary_key)
                .ok_or_else(|| OutputKeyError::UnverifiedKey {
                    key: primary_key.to_string(),
                })?;
        if primary_meta.value_type != "number" {
            return Err(OutputKeyError::WrongValueType {
                key: primary_key.to_string(),
                expected: "number",
            });
        }
        let fallback_meta =
            self.fixture
                .keys
                .get(fallback_key)
                .ok_or_else(|| OutputKeyError::UnverifiedKey {
                    key: fallback_key.to_string(),
                })?;
        if fallback_meta.value_type != "number" {
            return Err(OutputKeyError::WrongValueType {
                key: fallback_key.to_string(),
                expected: "number",
            });
        }

        if let Some(v) = eval.get_f64(primary_key) {
            return Ok(v);
        }
        eval.get_f64(fallback_key)
            .ok_or_else(|| OutputKeyError::MissingOutputKey {
                key: format!("{primary_key} (and fallback {fallback_key})"),
            })
    }

    /// Reads a verified optional numeric key that PoB2 only populates when applicable (for example
    /// `LifeFlaskRecovery`, which PoB2 leaves `nil` when no Life Flask is equipped, such as on a
    /// Chaos Inoculation character). Still fails loudly with [`OutputKeyError::UnverifiedKey`] if
    /// `key` is not recorded in `tests/fixtures/output_keys.json`.
    pub fn optional_f64(
        &self,
        eval: &EvalOutput,
        key: &str,
    ) -> std::result::Result<Option<f64>, OutputKeyError> {
        let meta = self
            .fixture
            .keys
            .get(key)
            .ok_or_else(|| OutputKeyError::UnverifiedKey {
                key: key.to_string(),
            })?;
        if meta.value_type != "number" {
            return Err(OutputKeyError::WrongValueType {
                key: key.to_string(),
                expected: "number",
            });
        }
        Ok(eval.get_f64(key))
    }

    /// Reads a verified boolean output key. Fails loudly if unverified or absent.
    pub fn require_bool(
        &self,
        eval: &EvalOutput,
        key: &str,
    ) -> std::result::Result<bool, OutputKeyError> {
        let meta = self
            .fixture
            .keys
            .get(key)
            .ok_or_else(|| OutputKeyError::UnverifiedKey {
                key: key.to_string(),
            })?;
        if meta.value_type != "bool" {
            return Err(OutputKeyError::WrongValueType {
                key: key.to_string(),
                expected: "bool",
            });
        }
        eval.get_bool(key)
            .ok_or_else(|| OutputKeyError::MissingOutputKey {
                key: key.to_string(),
            })
    }
}
