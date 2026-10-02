//! The subset of deterministic CBOR (RFC 8949, section 4.2.1) that klenba uses.
//!
//! Supported: unsigned and negative integers, byte strings, text strings, arrays, maps
//! and booleans. Encoding is always deterministic: shortest-form heads, definite lengths,
//! map keys sorted by their encoded bytes. Decoding accepts only that form, so every
//! value has exactly one encoding. Unknown map keys are the caller's to ignore.

use crate::Error;

const MAX_DEPTH: usize = 16;
const FALSE: u8 = 0xf4;
const TRUE: u8 = 0xf5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Uint(u64),
    /// The negative integer `-1 - n`.
    Nint(u64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Bool(bool),
}

impl Value {
    pub(crate) fn text(s: &str) -> Value {
        Value::Text(s.to_owned())
    }

    pub(crate) fn int(i: i64) -> Value {
        if i >= 0 {
            Value::Uint(i as u64)
        } else {
            Value::Nint(!(i as u64))
        }
    }

    pub(crate) fn bytes(b: &[u8]) -> Value {
        Value::Bytes(b.to_vec())
    }

    /// A map with text keys.
    pub(crate) fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
        Value::Map(
            entries
                .into_iter()
                .map(|(k, v)| (Value::text(k), v))
                .collect(),
        )
    }

    pub(crate) fn into_u64(self, field: &str) -> Result<u64, Error> {
        match self {
            Value::Uint(n) => Ok(n),
            _ => Err(wrong_type(field, "an unsigned integer")),
        }
    }

    pub(crate) fn into_u32(self, field: &str) -> Result<u32, Error> {
        u32::try_from(self.into_u64(field)?).map_err(|_| wrong_type(field, "a 32-bit integer"))
    }

    pub(crate) fn into_i64(self, field: &str) -> Result<i64, Error> {
        match self {
            Value::Uint(n) => i64::try_from(n).ok(),
            Value::Nint(n) => i64::try_from(n).ok().map(|n| -1 - n),
            _ => None,
        }
        .ok_or_else(|| wrong_type(field, "a 64-bit signed integer"))
    }

    pub(crate) fn into_bool(self, field: &str) -> Result<bool, Error> {
        match self {
            Value::Bool(b) => Ok(b),
            _ => Err(wrong_type(field, "a boolean")),
        }
    }

    pub(crate) fn into_text(self, field: &str) -> Result<String, Error> {
        match self {
            Value::Text(s) => Ok(s),
            _ => Err(wrong_type(field, "a text string")),
        }
    }

    pub(crate) fn into_bytes(self, field: &str) -> Result<Vec<u8>, Error> {
        match self {
            Value::Bytes(b) => Ok(b),
            _ => Err(wrong_type(field, "a byte string")),
        }
    }

    pub(crate) fn into_byte_array<const N: usize>(self, field: &str) -> Result<[u8; N], Error> {
        self.into_bytes(field)?
            .try_into()
            .map_err(|_| Error::malformed(format!("field `{field}` must be {N} bytes")))
    }

    pub(crate) fn into_array(self, field: &str) -> Result<Vec<Value>, Error> {
        match self {
            Value::Array(items) => Ok(items),
            _ => Err(wrong_type(field, "an array")),
        }
    }

    pub(crate) fn into_fields(self, field: &str) -> Result<Fields, Error> {
        match self {
            Value::Map(entries) => Ok(Fields(entries)),
            _ => Err(wrong_type(field, "a map")),
        }
    }
}

fn wrong_type(field: &str, expected: &str) -> Error {
    Error::malformed(format!("field `{field}` must be {expected}"))
}

/// The entries of a decoded map, looked up by text key. Keys never asked for are ignored.
pub(crate) struct Fields(Vec<(Value, Value)>);

impl Fields {
    pub(crate) fn required(&mut self, key: &str) -> Result<Value, Error> {
        let position = self
            .0
            .iter()
            .position(|(k, _)| matches!(k, Value::Text(t) if t == key))
            .ok_or_else(|| Error::malformed(format!("missing required field `{key}`")))?;
        Ok(self.0.swap_remove(position).1)
    }
}

pub(crate) fn encode(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write(value, &mut out);
    out
}

fn write_head(major: u8, arg: u64, out: &mut Vec<u8>) {
    let major = major << 5;
    if arg < 24 {
        out.push(major | arg as u8);
    } else if let Ok(a) = u8::try_from(arg) {
        out.extend_from_slice(&[major | 24, a]);
    } else if let Ok(a) = u16::try_from(arg) {
        out.push(major | 25);
        out.extend_from_slice(&a.to_be_bytes());
    } else if let Ok(a) = u32::try_from(arg) {
        out.push(major | 26);
        out.extend_from_slice(&a.to_be_bytes());
    } else {
        out.push(major | 27);
        out.extend_from_slice(&arg.to_be_bytes());
    }
}

fn write(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Uint(n) => write_head(0, *n, out),
        Value::Nint(n) => write_head(1, *n, out),
        Value::Bytes(b) => {
            write_head(2, b.len() as u64, out);
            out.extend_from_slice(b);
        }
        Value::Text(s) => {
            write_head(3, s.len() as u64, out);
            out.extend_from_slice(s.as_bytes());
        }
        Value::Array(items) => {
            write_head(4, items.len() as u64, out);
            for item in items {
                write(item, out);
            }
        }
        Value::Map(entries) => {
            let mut sorted: Vec<(Vec<u8>, &Value)> =
                entries.iter().map(|(k, v)| (encode(k), v)).collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            debug_assert!(
                sorted.windows(2).all(|w| w[0].0 != w[1].0),
                "duplicate map key"
            );
            write_head(5, sorted.len() as u64, out);
            for (key, value) in sorted {
                out.extend_from_slice(&key);
                write(value, out);
            }
        }
        Value::Bool(b) => out.push(if *b { TRUE } else { FALSE }),
    }
}

/// Decodes exactly one deterministic CBOR value that fills all of `bytes`.
pub(crate) fn decode(bytes: &[u8]) -> Result<Value, Error> {
    let mut decoder = Decoder { bytes, pos: 0 };
    let value = decoder.value(0)?;
    if decoder.pos != bytes.len() {
        return Err(Error::malformed("trailing bytes after CBOR value"));
    }
    Ok(value)
}

struct Decoder<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.remaining() {
            return Err(Error::malformed("truncated CBOR"));
        }
        let slice = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn argument(&mut self, info: u8) -> Result<u64, Error> {
        let (value, smallest) = match info {
            0..=23 => return Ok(u64::from(info)),
            24 => (u64::from(self.take(1)?[0]), 24),
            25 => (
                u64::from(u16::from_be_bytes(self.take(2)?.try_into().unwrap())),
                0x100,
            ),
            26 => (
                u64::from(u32::from_be_bytes(self.take(4)?.try_into().unwrap())),
                0x1_0000,
            ),
            27 => (
                u64::from_be_bytes(self.take(8)?.try_into().unwrap()),
                0x1_0000_0000,
            ),
            _ => return Err(Error::malformed("indefinite or reserved CBOR length")),
        };
        if value < smallest {
            return Err(Error::malformed("CBOR integer not in shortest form"));
        }
        Ok(value)
    }

    fn length(&mut self, info: u8) -> Result<usize, Error> {
        let length = usize::try_from(self.argument(info)?)
            .map_err(|_| Error::malformed("CBOR length too large"))?;
        // Every item takes at least one byte, so no honest length exceeds what is left.
        if length > self.remaining() {
            return Err(Error::malformed("truncated CBOR"));
        }
        Ok(length)
    }

    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        // The root is at depth 0, so at most MAX_DEPTH levels.
        if depth >= MAX_DEPTH {
            return Err(Error::malformed("CBOR nested too deeply"));
        }
        let initial = self.take(1)?[0];
        let (major, info) = (initial >> 5, initial & 0x1f);
        Ok(match major {
            0 => Value::Uint(self.argument(info)?),
            1 => Value::Nint(self.argument(info)?),
            2 => {
                let n = self.length(info)?;
                Value::Bytes(self.take(n)?.to_vec())
            }
            3 => {
                let n = self.length(info)?;
                let text = std::str::from_utf8(self.take(n)?)
                    .map_err(|_| Error::malformed("CBOR text is not UTF-8"))?;
                Value::Text(text.to_owned())
            }
            4 => {
                let n = self.length(info)?;
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(self.value(depth + 1)?);
                }
                Value::Array(items)
            }
            5 => {
                let n = self.length(info)?;
                let mut entries = Vec::with_capacity(n);
                let mut previous_key: Option<&[u8]> = None;
                for _ in 0..n {
                    let key_start = self.pos;
                    let key = self.value(depth + 1)?;
                    let key_bytes = &self.bytes[key_start..self.pos];
                    if previous_key.is_some_and(|prev| prev >= key_bytes) {
                        return Err(Error::malformed(
                            "CBOR map keys duplicated or not in deterministic order",
                        ));
                    }
                    previous_key = Some(key_bytes);
                    entries.push((key, self.value(depth + 1)?));
                }
                Value::Map(entries)
            }
            7 if initial == FALSE => Value::Bool(false),
            7 if initial == TRUE => Value::Bool(true),
            6 => return Err(Error::malformed("CBOR tags are not supported")),
            _ => return Err(Error::malformed("unsupported CBOR simple value or float")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(value: Value, expected_hex: &str) {
        let encoded = encode(&value);
        assert_eq!(hex::encode(&encoded), expected_hex, "{value:?}");
        assert_eq!(decode(&encoded).unwrap(), value);
    }

    // Examples from RFC 8949 Appendix A.
    #[test]
    fn rfc_examples() {
        round_trip(Value::Uint(0), "00");
        round_trip(Value::Uint(23), "17");
        round_trip(Value::Uint(24), "1818");
        round_trip(Value::Uint(1000), "1903e8");
        round_trip(Value::Uint(1_000_000), "1a000f4240");
        round_trip(Value::Uint(1_000_000_000_000), "1b000000e8d4a51000");
        round_trip(Value::Uint(u64::MAX), "1bffffffffffffffff");
        round_trip(Value::int(-1), "20");
        round_trip(Value::int(-1000), "3903e7");
        round_trip(Value::int(i64::MIN), "3b7fffffffffffffff");
        round_trip(Value::Bool(false), "f4");
        round_trip(Value::Bool(true), "f5");
        round_trip(Value::bytes(&[1, 2, 3, 4]), "4401020304");
        round_trip(Value::text("IETF"), "6449455446");
        round_trip(Value::text("\u{00fc}"), "62c3bc");
        round_trip(
            Value::Array(vec![Value::Uint(1), Value::Uint(2), Value::Uint(3)]),
            "83010203",
        );
    }

    #[test]
    fn map_keys_are_sorted_by_encoding() {
        // Shorter keys sort first because the length is part of the encoded head.
        let value = Value::map([
            ("executable", Value::Bool(false)),
            ("size", Value::Uint(1)),
            ("kind", Value::text("file")),
        ]);
        let encoded = encode(&value);
        assert_eq!(
            hex::encode(&encoded),
            "a3646b696e646466696c656473697a65016a65786563757461626c65f4"
        );
        let Value::Map(entries) = decode(&encoded).unwrap() else {
            panic!()
        };
        let keys: Vec<_> = entries.into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            vec![
                Value::text("kind"),
                Value::text("size"),
                Value::text("executable")
            ]
        );
    }

    #[test]
    fn rejects_non_deterministic_input() {
        for (hex_input, why) in [
            ("1817", "non-shortest integer"),
            ("190017", "non-shortest integer"),
            ("5f4101ff", "indefinite length"),
            ("a2616201616101", "unsorted map keys"),
            ("a2616101616101", "duplicate map keys"),
            ("f93c00", "float"),
            ("f6", "null"),
            ("c100", "tag"),
            ("0000", "trailing bytes"),
            ("62c3", "truncated text"),
            ("62c328", "invalid UTF-8"),
            ("9b00000000ffffffff", "length larger than input"),
        ] {
            let bytes = hex::decode(hex_input).unwrap();
            assert!(
                matches!(decode(&bytes), Err(Error::Malformed(_))),
                "{why}: {hex_input}"
            );
        }
    }

    #[test]
    fn rejects_deep_nesting() {
        // Arrays of one inside arrays of one, around an integer: one level each.
        let nested = |levels: usize| {
            let mut bytes = vec![0x81; levels - 1];
            bytes.push(0x00);
            bytes
        };
        assert!(decode(&nested(MAX_DEPTH)).is_ok(), "16 levels");
        assert!(decode(&nested(MAX_DEPTH + 1)).is_err(), "17 levels");
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..20_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state % 24) as usize;
            let bytes: Vec<u8> = (0..len).map(|i| (state >> (i % 8 * 8)) as u8).collect();
            let _ = decode(&bytes);
        }
    }
}
