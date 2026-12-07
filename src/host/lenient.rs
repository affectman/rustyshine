//! Reading files a newer host wrote.
//!
//! Some sections of the settings refuse names they do not know, so a mistake of the
//! panel is an error and not a setting that silently does nothing. A file is another
//! matter: the owner keeps the previous executable to roll back to, and that host then
//! meets the fields of the newer one. It drops them, says so in the log and starts,
//! instead of refusing the whole file.
use serde::de::{self, DeserializeOwned, Deserializer, Visitor};
use serde_json::Value;

/// A deserializer that only learns which fields a struct declares.
struct Names<'a>(&'a mut Option<&'static [&'static str]>);

impl<'de> Deserializer<'de> for Names<'_> {
    type Error = de::value::Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("not a struct"))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        *self.0 = Some(fields);
        Err(de::Error::custom("only the names were wanted"))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
        byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
        identifier ignored_any
    }
}

/// The field names a struct reads, as its `Deserialize` implementation declares them.
pub(crate) fn fields<T: DeserializeOwned>() -> &'static [&'static str] {
    let mut names = None;
    let _ = T::deserialize(Names(&mut names));
    names.unwrap_or(&[])
}

/// Remove from the object at `path` the fields `T` does not read, and return their
/// dotted names. A missing object, or a value that is not one, is left alone: reading
/// it reports what is wrong.
pub(crate) fn forget<T: DeserializeOwned>(value: &mut Value, path: &[&str]) -> Vec<String> {
    let mut section = Some(value);
    for key in path {
        section = section.and_then(|value| value.get_mut(*key));
    }
    let Some(Value::Object(object)) = section else {
        return Vec::new();
    };
    let known = fields::<T>();
    let unknown: Vec<String> = object
        .keys()
        .filter(|key| !known.contains(&key.as_str()))
        .cloned()
        .collect();
    for key in &unknown {
        object.remove(key);
    }
    unknown
        .into_iter()
        .map(|key| [path.join("."), key].join("."))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default, deny_unknown_fields)]
    struct Strict {
        known: bool,
        #[serde(rename = "renamed")]
        other: u8,
    }

    #[test]
    fn the_names_are_those_the_file_uses() {
        assert_eq!(fields::<Strict>(), ["known", "renamed"]);
        // Not a struct: nothing to learn, nothing is dropped.
        assert!(fields::<u8>().is_empty());
    }

    #[test]
    fn fields_of_a_newer_version_are_dropped_and_named() {
        let mut file = json!({
            "section": {"known": true, "renamed": 3, "from_the_future": 1, "also": "x"},
            "untouched": {"from_the_future": 1}
        });
        assert!(serde_json::from_value::<Strict>(file["section"].clone()).is_err());
        let mut dropped = forget::<Strict>(&mut file, &["section"]);
        dropped.sort();
        assert_eq!(dropped, ["section.also", "section.from_the_future"]);
        assert_eq!(
            serde_json::from_value::<Strict>(file["section"].clone()).unwrap(),
            Strict {
                known: true,
                other: 3
            }
        );
        assert_eq!(file["untouched"], json!({"from_the_future": 1}));
    }

    #[test]
    fn a_missing_or_odd_section_is_left_for_the_reader() {
        let mut file = json!({"section": "not an object", "nested": {"inner": null}});
        assert!(forget::<Strict>(&mut file, &["section"]).is_empty());
        assert!(forget::<Strict>(&mut file, &["absent"]).is_empty());
        assert!(forget::<Strict>(&mut file, &["nested", "inner"]).is_empty());
        assert_eq!(file["section"], "not an object");
    }
}
