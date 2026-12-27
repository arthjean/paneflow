use std::fmt;

use serde::de::{
    Deserialize, DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use zvariant::Signature;

/// A variant of any type, which is read to its end and not kept.
///
/// `serde::de::IgnoredAny` alone isn't enough: `zvariant` looks up the file descriptor of each
/// handle that it goes over, and a header field that zbus ignores can hold a handle for which the
/// message brought none.
pub(super) struct SkippedVariant;

impl<'de> Deserialize<'de> for SkippedVariant {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(SkippedVariantVisitor)
    }
}

struct SkippedVariantVisitor;

impl<'de> Visitor<'de> for SkippedVariantVisitor {
    type Value = SkippedVariant;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a variant")
    }

    fn visit_seq<V>(self, mut visitor: V) -> Result<SkippedVariant, V::Error>
    where
        V: SeqAccess<'de>,
    {
        let signature = visitor
            .next_element::<Signature>()?
            .ok_or_else(|| V::Error::invalid_length(0, &self))?;
        visitor
            .next_element_seed(Skipped(&signature))?
            .ok_or_else(|| V::Error::invalid_length(1, &self))?;

        Ok(SkippedVariant)
    }
}

/// A value of the type of a signature, which is read to its end and not kept.
#[derive(Clone, Copy)]
struct Skipped<'s>(&'s Signature);

impl<'de> DeserializeSeed<'de> for Skipped<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
    where
        D: Deserializer<'de>,
    {
        match self.0 {
            // A handle is encoded as a `u32`: the index of its file descriptor.
            #[cfg(unix)]
            Signature::Fd => u32::deserialize(deserializer).map(drop),
            Signature::Variant => SkippedVariant::deserialize(deserializer).map(drop),
            Signature::Array(_) | Signature::Dict { .. } | Signature::Structure(_) => {
                deserializer.deserialize_any(self)
            }
            _ => IgnoredAny::deserialize(deserializer).map(drop),
        }
    }
}

impl<'de> Visitor<'de> for Skipped<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "a value of signature `{}`", self.0)
    }

    fn visit_seq<V>(self, mut visitor: V) -> Result<(), V::Error>
    where
        V: SeqAccess<'de>,
    {
        match self.0 {
            Signature::Structure(fields) => {
                for (i, field) in fields.iter().enumerate() {
                    visitor
                        .next_element_seed(Skipped(field))?
                        .ok_or_else(|| V::Error::invalid_length(i, &self))?;
                }
            }
            Signature::Array(element) => {
                while visitor.next_element_seed(Skipped(element))?.is_some() {}
            }
            _ => return Err(V::Error::custom("only an array or a structure is a sequence")),
        }

        Ok(())
    }

    fn visit_map<V>(self, mut visitor: V) -> Result<(), V::Error>
    where
        V: MapAccess<'de>,
    {
        let Signature::Dict { key, value } = self.0 else {
            return Err(V::Error::custom("only a dict is a map"));
        };
        while visitor.next_key_seed(Skipped(key))?.is_some() {
            visitor.next_value_seed(Skipped(value))?;
        }

        Ok(())
    }
}
