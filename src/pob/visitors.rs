use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, Visitor};

use super::protocol::{ConfigValue, OutputScalar};

struct OutputScalarVisitor;

impl<'de> Visitor<'de> for OutputScalarVisitor {
    type Value = OutputScalar;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a boolean, number, or string")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(OutputScalar::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(OutputScalar::Number(v as f64))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(OutputScalar::Number(v as f64))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(OutputScalar::Number(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(OutputScalar::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(OutputScalar::String(v))
    }
}

impl<'de> Deserialize<'de> for OutputScalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(OutputScalarVisitor)
    }
}

impl<'de> Deserialize<'de> for ConfigValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match OutputScalar::deserialize(deserializer)? {
            OutputScalar::Bool(v) => Self::Bool(v),
            OutputScalar::Number(v) => Self::Number(v),
            OutputScalar::String(v) => Self::String(v),
        })
    }
}
