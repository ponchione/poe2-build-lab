use std::fmt;

use serde::de::{self, Deserializer, Visitor};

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

impl<'de> serde::Deserialize<'de> for ConfigValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ConfigValueVisitor)
    }
}

/// Serde adapter for `BTreeMap<u32, V>` using decimal string keys so both TOML
/// (`{ 26725 = "jewel-1" }`) and JSON (`{ "26725": "jewel-1" }`) deserialize cleanly.
pub(crate) mod u32_map_serde {
    use std::collections::BTreeMap;
    use std::fmt;

    use serde::de::{Deserializer, MapAccess, Visitor};
    use serde::ser::{SerializeMap, Serializer};
    use serde::{Deserialize, Serialize};

    use crate::buildspec::xml_fmt::IntBuf;

    pub fn serialize<S, V>(map: &BTreeMap<u32, V>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        V: Serialize,
    {
        let mut ser_map = serializer.serialize_map(Some(map.len()))?;
        let mut ib = IntBuf::new();
        for (&k, v) in map {
            ser_map.serialize_entry(ib.fmt_u32(k), v)?;
        }
        ser_map.end()
    }

    pub fn deserialize<'de, D, V>(deserializer: D) -> Result<BTreeMap<u32, V>, D::Error>
    where
        D: Deserializer<'de>,
        V: Deserialize<'de>,
    {
        struct U32MapVisitor<V>(std::marker::PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for U32MapVisitor<V> {
            type Value = BTreeMap<u32, V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map with unsigned integer keys")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut map = BTreeMap::new();
                while let Some((k, v)) = access.next_entry::<String, V>()? {
                    let parsed = k.parse::<u32>().map_err(|_| {
                        serde::de::Error::custom(format!("expected u32 map key, got `{k}`"))
                    })?;
                    map.insert(parsed, v);
                }
                Ok(map)
            }
        }

        deserializer.deserialize_map(U32MapVisitor(std::marker::PhantomData))
    }
}

/// Optional wrapper around `u32_map_serde` for `Option<BTreeMap<u32, V>>` in override structs.
pub(crate) mod u32_map_opt_serde {
    use std::collections::BTreeMap;

    use serde::de::Deserializer;
    use serde::ser::Serializer;
    use serde::{Deserialize, Serialize};

    #[derive(Deserialize)]
    #[serde(transparent)]
    #[serde(bound(deserialize = "V: Deserialize<'de>"))]
    struct Wrapper<V>(#[serde(with = "super::u32_map_serde")] BTreeMap<u32, V>);

    pub fn serialize<S, V>(opt: &Option<BTreeMap<u32, V>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        V: Serialize,
    {
        match opt {
            Some(map) => super::u32_map_serde::serialize(map, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D, V>(deserializer: D) -> Result<Option<BTreeMap<u32, V>>, D::Error>
    where
        D: Deserializer<'de>,
        V: Deserialize<'de>,
    {
        let opt = Option::<Wrapper<V>>::deserialize(deserializer)?;
        Ok(opt.map(|w| w.0))
    }
}

/// Serde adapter for `BTreeMap<String, BTreeMap<u32, u32>>` using decimal string inner keys
/// so both TOML and JSON round-trip `MinionSkillIndexLookup` tables cleanly.
pub(crate) mod nested_u32_map_serde {
    use std::collections::BTreeMap;
    use std::fmt;

    use serde::de::{Deserializer, MapAccess, Visitor};
    use serde::ser::{SerializeMap, Serializer};
    use serde::{Deserialize, Serialize};

    #[derive(Deserialize)]
    #[serde(transparent)]
    struct InnerMap(#[serde(with = "super::u32_map_serde")] BTreeMap<u32, u32>);

    struct InnerMapRef<'a>(&'a BTreeMap<u32, u32>);

    impl Serialize for InnerMapRef<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            super::u32_map_serde::serialize(self.0, serializer)
        }
    }

    pub fn serialize<S>(
        map: &BTreeMap<String, BTreeMap<u32, u32>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut ser_map = serializer.serialize_map(Some(map.len()))?;
        for (k, inner) in map {
            ser_map.serialize_entry(k, &InnerMapRef(inner))?;
        }
        ser_map.end()
    }

    pub fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<BTreeMap<String, BTreeMap<u32, u32>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OuterVisitor;

        impl<'de> Visitor<'de> for OuterVisitor {
            type Value = BTreeMap<String, BTreeMap<u32, u32>>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of grantedEffect names to u32->u32 maps")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut out = BTreeMap::new();
                while let Some((k, v)) = access.next_entry::<String, InnerMap>()? {
                    out.insert(k, v.0);
                }
                Ok(out)
            }
        }

        deserializer.deserialize_map(OuterVisitor)
    }
}
