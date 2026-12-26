use serde::{Serialize, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Canonical JSON: object keys sorted at every depth, whatever order the
/// `serde_json::Map` keeps. Stored digests depend on these exact bytes, so a
/// `Value` inside a serialized struct must be wrapped in this too.
pub(crate) struct Sorted<'a>(pub &'a Value);
impl Serialize for Sorted<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(object) => {
                let mut pairs: Vec<_> = object.iter().collect();
                pairs.sort_unstable_by_key(|(k, _)| *k);
                serializer.collect_map(pairs.into_iter().map(|(k, v)| (k, Sorted(v))))
            }
            Value::Array(items) => serializer.collect_seq(items.iter().map(Sorted)),
            scalar => scalar.serialize(serializer),
        }
    }
}
pub fn dumps(v: &Value) -> String {
    dumps_typed(&Sorted(v))
}
/// For types that hold no bare `Value`: fields keep their declaration order.
pub(crate) fn dumps_typed<T: Serialize + ?Sized>(v: &T) -> String {
    serde_json::to_string(v).expect("JSON value is serializable")
}
struct DigestWriter(Sha256);
impl std::io::Write for DigestWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub fn digest(v: &Value) -> String {
    digest_typed(&Sorted(v))
}
/// For types that hold no bare `Value`: fields keep their declaration order.
pub(crate) fn digest_typed<T: Serialize + ?Sized>(v: &T) -> String {
    let mut writer = DigestWriter(Sha256::new());
    serde_json::to_writer(&mut writer, v).expect("JSON value is serializable");
    hex::encode(writer.0.finalize())
}
pub fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
pub fn int(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or(0)
}
pub(crate) fn flag(v: &Value, key: &str) -> bool {
    v[key].as_bool().unwrap_or_else(|| int(v, key) != 0)
}
pub fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
pub(crate) fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (a.as_object_mut(), b) {
        a.extend(b);
    }
    a
}
pub(crate) const BILL_DETAIL_KEYS: &[&str] = &[
    "matched",
    "unmatched",
    "outside",
    "local_unmatched",
    "weights",
    "manual_weights",
];

pub(crate) fn without(mut v: Value, keys: &[&str]) -> Value {
    if let Some(m) = v.as_object_mut() {
        for k in keys {
            m.remove(*k);
        }
    }
    v
}

// Python sorts integer dictionary keys numerically before encoding them as strings.
// This only applies to the original in-memory billing weights, not parsed snapshots.
pub fn billing_digest(v: &Value) -> String {
    struct Weights<'a>(&'a Value);
    impl Serialize for Weights<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut pairs: Vec<_> = self.0.as_object().into_iter().flatten().collect();
            pairs.sort_unstable_by_key(|(k, _)| (k.parse::<i64>().unwrap_or(0), *k));
            serializer.collect_map(pairs.into_iter().map(|(k, v)| (k, Sorted(v))))
        }
    }
    struct Bill<'a>(&'a Value);
    impl Serialize for Bill<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut pairs: Vec<_> = self.0.as_object().into_iter().flatten().collect();
            pairs.sort_unstable_by_key(|(k, _)| *k);
            let mut map = serializer.serialize_map(Some(pairs.len()))?;
            for (k, v) in pairs {
                if k == "weights" {
                    map.serialize_entry(k, &Weights(v))?;
                } else {
                    map.serialize_entry(k, &Sorted(v))?;
                }
            }
            map.end()
        }
    }
    digest_typed(&Bill(v))
}
