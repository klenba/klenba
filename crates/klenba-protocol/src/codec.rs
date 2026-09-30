//! How binary values appear in JSON: IDs and name tags as lowercase hex, everything
//! else as standard base64. Used through `#[serde(with = "...")]`.

use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, EntryId, KeyId, NameTag, NamespaceId, UserId};

use crate::DeviceId;

/// A fixed-size identifier written as lowercase hex.
pub trait HexId: Sized + Copy {
    fn to_hex(&self) -> String;
    fn from_hex(s: &str) -> Option<Self>;
}

macro_rules! hex_id {
    ($($t:ty),*) => {$(
        impl HexId for $t {
            fn to_hex(&self) -> String {
                <$t>::to_hex(self)
            }
            fn from_hex(s: &str) -> Option<Self> {
                <$t>::from_hex(s)
            }
        }
    )*};
}

hex_id!(
    KeyId,
    EntryId,
    NamespaceId,
    UserId,
    ChunkId,
    NameTag,
    DeviceId
);

fn invalid_hex<E: serde::de::Error>(s: &str) -> E {
    E::custom(format!("invalid hex identifier `{s}`"))
}

pub mod hex {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{HexId, invalid_hex};

    pub fn serialize<T: HexId, S: Serializer>(id: &T, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&id.to_hex())
    }

    pub fn deserialize<'de, T: HexId, D: Deserializer<'de>>(d: D) -> Result<T, D::Error> {
        let s = String::deserialize(d)?;
        T::from_hex(&s).ok_or_else(|| invalid_hex(&s))
    }
}

/// An optional identifier: lowercase hex, or null.
pub mod hex_opt {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{HexId, invalid_hex};

    pub fn serialize<T: HexId, S: Serializer>(id: &Option<T>, s: S) -> Result<S::Ok, S::Error> {
        match id {
            Some(id) => s.serialize_some(&id.to_hex()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: HexId, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|s| T::from_hex(&s).ok_or_else(|| invalid_hex(&s)))
            .transpose()
    }
}

pub mod hex_vec {
    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{HexId, invalid_hex};

    pub fn serialize<T: HexId, S: Serializer>(ids: &[T], s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(ids.len()))?;
        for id in ids {
            seq.serialize_element(&id.to_hex())?;
        }
        seq.end()
    }

    pub fn deserialize<'de, T: HexId, D: Deserializer<'de>>(d: D) -> Result<Vec<T>, D::Error> {
        Vec::<String>::deserialize(d)?
            .iter()
            .map(|s| T::from_hex(s).ok_or_else(|| invalid_hex(s)))
            .collect()
    }
}

/// A map keyed by namespace ID, written as a JSON object with hex keys.
pub mod hex_map {
    use std::collections::BTreeMap;

    use klenba_core::NamespaceId;
    use serde::ser::SerializeMap;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{HexId, invalid_hex};

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<NamespaceId, u64>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let mut out = s.serialize_map(Some(map.len()))?;
        for (k, v) in map {
            out.serialize_entry(&HexId::to_hex(k), v)?;
        }
        out.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<NamespaceId, u64>, D::Error> {
        BTreeMap::<String, u64>::deserialize(d)?
            .into_iter()
            .map(|(k, v)| {
                Ok((
                    <NamespaceId as HexId>::from_hex(&k).ok_or_else(|| invalid_hex(&k))?,
                    v,
                ))
            })
            .collect()
    }
}

pub mod b64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD
            .decode(&s)
            .map_err(|_| serde::de::Error::custom("invalid base64"))
    }
}

pub mod b64_array {
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer, const N: usize>(
        bytes: &[u8; N],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        super::b64::serialize(bytes, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
        d: D,
    ) -> Result<[u8; N], D::Error> {
        super::b64::deserialize(d)?
            .try_into()
            .map_err(|_| serde::de::Error::custom(format!("expected {N} bytes")))
    }
}

/// Entry kinds as `"file"` and `"dir"`.
pub mod kind {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::EntryKind;

    pub fn serialize<S: Serializer>(kind: &EntryKind, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match kind {
            EntryKind::File => "file",
            EntryKind::Dir => "dir",
        })
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<EntryKind, D::Error> {
        match String::deserialize(d)?.as_str() {
            "file" => Ok(EntryKind::File),
            "dir" => Ok(EntryKind::Dir),
            other => Err(serde::de::Error::custom(format!(
                "unknown entry kind `{other}`"
            ))),
        }
    }
}
