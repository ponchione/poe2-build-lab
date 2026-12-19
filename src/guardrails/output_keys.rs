use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::WorkspacePaths;
use crate::pob::{DeltaResult, EvalOutput};

pub(crate) const AUDIT_EVAL_OUTPUT_KEYS: &[&str] = &[
    "FullDPS",
    "CombinedDPS",
    "TotalDPS",
    "TotalDotDPS",
    "TotalEHP",
    "Life",
    "LifeUnreserved",
    "EnergyShield",
    "Mana",
    "ManaUnreserved",
    "Spirit",
    "SpiritUnreserved",
    "Armour",
    "Evasion",
    "Ward",
    "Str",
    "Dex",
    "Int",
    "ReqStr",
    "ReqStrString",
    "ReqDex",
    "ReqDexString",
    "ReqInt",
    "ReqIntString",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "PhysicalEnemyDamage",
    "FireEnemyDamage",
    "ColdEnemyDamage",
    "LightningEnemyDamage",
    "ChaosEnemyDamage",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "FireResistOverCap",
    "ColdResistOverCap",
    "LightningResistOverCap",
    "ChaosResistOverCap",
    "MissingFireResist",
    "MissingColdResist",
    "MissingLightningResist",
    "MissingChaosResist",
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "EnergyShieldRecharge",
    "LifeRecharge",
    "LifeLeechRateTotal",
    "EnergyShieldLeechRateTotal",
    "LifeFlaskRecovery",
    "LifeRecoupRecoveryAvg",
    "EnergyShieldRecoupRecoveryAvg",
    "LifeOnHitRate",
    "EnergyShieldOnHitRate",
    "WardRegenRecovery",
    "ManaRegenRecovery",
    "ManaLeechRateTotal",
    "ManaOnHitRate",
    "ManaPerSecondCost",
    "LifePerSecondCost",
    "ESPerSecondCost",
    "WardPerSecondCost",
    "UnreservedNightguard",
    "EternalLifeWarning",
    "sharedMindOverMatter",
    "CharmLimit",
    "StunAvoidChance",
    "StunThreshold",
    "AilmentThreshold",
    "FreezeAvoidChance",
    "BleedAvoidChance",
    "PoisonAvoidChance",
    "ShockAvoidChance",
    "IgniteAvoidChance",
    "ChillAvoidChance",
    "CurseAvoidChance",
    "ChannelTime",
    "Speed",
    "AverageDamage",
    "Duration",
];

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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputKeysFixture {
    pub keys: BTreeMap<String, OutputKeyMeta>,
}

/// Authoritative registry of PoB2 `mainOutput` keys verified in `tests/fixtures/output_keys.json`.
#[derive(Debug, Clone)]
pub struct OutputKeyRegistry {
    fixture: OutputKeysFixture,
}

impl OutputKeyRegistry {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        type Stamp = (u64, u64, u32);
        static CACHE: OnceLock<Mutex<HashMap<PathBuf, (Stamp, OutputKeyRegistry)>>> =
            OnceLock::new();
        let stamp = fs::metadata(path).ok().map(|m| {
            let (s, ns) = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
            (m.len(), s, ns)
        });
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(st) = stamp
            && let Ok(guard) = cache.lock()
            && let Some((prev_st, reg)) = guard.get(path)
            && *prev_st == st
        {
            return Ok(reg.clone());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read output keys fixture {}", path.display()))?;
        let fixture: OutputKeysFixture = serde_json::from_str(&text)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        let reg = Self { fixture };
        if let Some(st) = stamp
            && let Ok(mut guard) = cache.lock()
        {
            guard.insert(path.to_path_buf(), (st, reg.clone()));
        }
        Ok(reg)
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

    pub fn len(&self) -> usize {
        self.fixture.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fixture.keys.is_empty()
    }

    pub(crate) fn verify_numeric_key(&self, key: &str) -> std::result::Result<(), OutputKeyError> {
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
        Ok(())
    }

    fn require_scalar_f64(
        &self,
        key: &str,
        value: Option<f64>,
    ) -> std::result::Result<f64, OutputKeyError> {
        self.verify_numeric_key(key)?;
        value.ok_or_else(|| OutputKeyError::MissingOutputKey {
            key: key.to_string(),
        })
    }

    fn require_scalar_f64_with_fallback(
        &self,
        primary_key: &str,
        fallback_key: &str,
        get: impl Fn(&str) -> Option<f64>,
    ) -> std::result::Result<f64, OutputKeyError> {
        self.verify_numeric_key(primary_key)?;
        self.verify_numeric_key(fallback_key)?;

        if let Some(v) = get(primary_key) {
            return Ok(v);
        }
        get(fallback_key).ok_or_else(|| OutputKeyError::MissingOutputKey {
            key: format!("{primary_key} (and fallback {fallback_key})"),
        })
    }

    fn optional_scalar_f64(
        &self,
        key: &str,
        value: Option<f64>,
    ) -> std::result::Result<Option<f64>, OutputKeyError> {
        self.verify_numeric_key(key)?;
        Ok(value)
    }

    /// Reads a verified numeric output key (including non-finite values such as `+inf` for CI
    /// `ChaosMaximumHitTaken`). Fails loudly if the key is unverified or absent from `eval`.
    pub fn require_f64(
        &self,
        eval: &EvalOutput,
        key: &str,
    ) -> std::result::Result<f64, OutputKeyError> {
        self.require_scalar_f64(key, eval.get_f64(key))
    }

    /// Reads a verified conditional numeric key (e.g. `ReqStr` or `ReqInt`), falling back to a
    /// verified always-present numeric companion key. Fails loudly if unverified or both absent.
    pub fn require_f64_with_fallback(
        &self,
        eval: &EvalOutput,
        primary_key: &str,
        fallback_key: &str,
    ) -> std::result::Result<f64, OutputKeyError> {
        self.require_scalar_f64_with_fallback(primary_key, fallback_key, |k| eval.get_f64(k))
    }

    /// Reads a verified optional numeric key that PoB2 only populates when applicable.
    pub fn optional_f64(
        &self,
        eval: &EvalOutput,
        key: &str,
    ) -> std::result::Result<Option<f64>, OutputKeyError> {
        self.optional_scalar_f64(key, eval.get_f64(key))
    }

    /// Reads a verified numeric output key from a [`DeltaResult`]. Fails loudly if unverified,
    /// wrong type, or absent from `delta`.
    pub fn require_delta_f64(&self, delta: &DeltaResult, key: &str) -> Result<f64> {
        self.require_scalar_f64(key, delta.get_f64(key))
            .map_err(anyhow::Error::from)
    }

    /// Reads a verified optional numeric output key from a [`DeltaResult`]. Fails loudly if
    /// unverified or wrong type.
    pub fn optional_delta_f64(&self, delta: &DeltaResult, key: &str) -> Result<Option<f64>> {
        self.optional_scalar_f64(key, delta.get_f64(key))
            .map_err(anyhow::Error::from)
    }

    /// Reads a verified conditional numeric key from a [`DeltaResult`], falling back to a verified
    /// companion key. Fails loudly if either key is unverified/wrong type or both are absent.
    pub fn require_delta_f64_with_fallback(
        &self,
        delta: &DeltaResult,
        primary_key: &str,
        fallback_key: &str,
    ) -> Result<f64> {
        self.require_scalar_f64_with_fallback(primary_key, fallback_key, |k| delta.get_f64(k))
            .map_err(anyhow::Error::from)
    }
}
