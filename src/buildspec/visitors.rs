use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize};

use super::schema::ConfigValue;

struct ConfigValueVisitor;

impl<'de> Visitor<'de> for ConfigValueVisitor {
    type Value = ConfigValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a boolean, integer, floating-point number, or string")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(ConfigValue::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(ConfigValue::Int(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        match i64::try_from(v) {
            Ok(i) => Ok(ConfigValue::Int(i)),
            Err(_) => Ok(ConfigValue::Float(v as f64)),
        }
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(ConfigValue::Float(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(ConfigValue::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(ConfigValue::String(v))
    }
}

impl<'de> Deserialize<'de> for ConfigValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ConfigValueVisitor)
    }
}

/// Serde adapter for `BTreeMap<u32, V>` using decimal string keys so both TOML
/// (`{ 26725 = "jewel-1" }`) and JSON (`{ "26725": "jewel-1" }`) deserialize cleanly.
pub(crate) mod u32_map_serde {
    use std::collections::BTreeMap;
    use std::fmt;
    use std::marker::PhantomData;

    use serde::de::{Deserializer, Error, MapAccess, Visitor};
    use serde::{Deserialize, Serialize, Serializer};

    pub fn serialize<S: Serializer, V: Serialize>(
        map: &BTreeMap<u32, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_map(map.iter().map(|(k, v)| (k.to_string(), v)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<u32, V>, D::Error> {
        struct U32MapVisitor<V>(PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for U32MapVisitor<V> {
            type Value = BTreeMap<u32, V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map with unsigned integer keys")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                let mut map = BTreeMap::new();
                while let Some((k, v)) = access.next_entry::<String, V>()? {
                    let parsed = k.parse::<u32>().map_err(|_| {
                        M::Error::custom(format!("expected u32 map key, got `{k}`"))
                    })?;
                    map.insert(parsed, v);
                }
                Ok(map)
            }
        }

        deserializer.deserialize_map(U32MapVisitor(PhantomData))
    }
}

/// A `BTreeMap<u32, V>` that goes through [`u32_map_serde`] when nested in another type.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
#[serde(bound(serialize = "V: Serialize", deserialize = "V: Deserialize<'de>"))]
struct U32Map<V>(#[serde(with = "u32_map_serde")] BTreeMap<u32, V>);

/// [`u32_map_serde`] for the optional maps in override structs.
pub(crate) fn deserialize_opt_u32_map<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<u32, V>>, D::Error> {
    Ok(Option::<U32Map<V>>::deserialize(deserializer)?.map(|map| map.0))
}

/// Serde adapter for `BTreeMap<String, BTreeMap<u32, u32>>` using decimal string inner keys
/// so both TOML and JSON round-trip `MinionSkillIndexLookup` tables cleanly.
pub(crate) mod nested_u32_map_serde {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serializer};

    use super::U32Map;

    type Nested = BTreeMap<String, BTreeMap<u32, u32>>;

    pub fn serialize<S: Serializer>(map: &Nested, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(map.iter().map(|(k, inner)| (k, U32Map(inner.clone()))))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Nested, D::Error> {
        let map = BTreeMap::<String, U32Map<u32>>::deserialize(deserializer)?;
        Ok(map.into_iter().map(|(k, inner)| (k, inner.0)).collect())
    }
}
