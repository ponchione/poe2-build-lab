//! JSON-safe `f64` codec emitting ordinary JSON numbers for finite values while preserving
//! `+inf`/`-inf` (such as Chaos Inoculation `ChaosMaximumHitTaken`) across JSON round-trips.

use serde::{Deserialize, Deserializer, Serializer, de};

#[derive(Deserialize)]
#[serde(untagged)]
enum RawJsonF64 {
    Num(f64),
    Str(String),
}

impl RawJsonF64 {
    fn into_f64<E: de::Error>(self) -> Result<f64, E> {
        match self {
            Self::Num(v) => Ok(v),
            Self::Str(s) => match s.as_str() {
                "inf" | "+inf" | "Infinity" => Ok(f64::INFINITY),
                "-inf" | "-Infinity" => Ok(f64::NEG_INFINITY),
                "nan" | "NaN" => Ok(f64::NAN),
                other => other
                    .parse::<f64>()
                    .map_err(|_| de::Error::custom(format!("invalid float '{other}'"))),
            },
        }
    }
}

pub fn serialize<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if value.is_finite() {
        serializer.serialize_f64(*value)
    } else if value.is_infinite() {
        serializer.serialize_str(if value.is_sign_positive() {
            "inf"
        } else {
            "-inf"
        })
    } else {
        serializer.serialize_str("nan")
    }
}

pub fn deserialize<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    RawJsonF64::deserialize(deserializer)?.into_f64()
}

pub mod opt_json_f64 {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::RawJsonF64;

    pub fn serialize<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            None => serializer.serialize_none(),
            Some(v) => super::serialize(v, serializer),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<RawJsonF64>::deserialize(deserializer)?
            .map(RawJsonF64::into_f64)
            .transpose()
    }
}
