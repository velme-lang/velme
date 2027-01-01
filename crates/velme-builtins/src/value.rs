//! Runtime values (`runtime/30` R-RUN-01): immutable and structurally compared.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::memory::{HEADER_BYTES, SLOT_BYTES, list_bytes, record_bytes, slot_bytes};
use crate::{Date, Error, Number};

/// A Velme value (R-RUN-01). A present value of a `T?` is the `T` value itself; `nothing` is [`Value::Nothing`].
///
/// Equality is structural (`language/11` R-TYP-20): lists by length and items, records field by field, numbers
/// numerically.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Value {
    /// A `Number`.
    Number(Number),
    /// A `Text`.
    Text(Arc<str>),
    /// A calendar date.
    Date(Date),
    /// A `Boolean`.
    Boolean(bool),
    /// `nothing`.
    Nothing,
    /// A `List<T>`.
    List(List),
    /// A record.
    Record(Arc<Record>),
    /// An insertion-ordered dictionary (R-IR-33).
    Map(Map),
    /// A dictionary item, with structural key-then-value equality.
    Entry(Arc<Entry>),
}

/// A map keeps entries in insertion order and a deterministic lookup index (D-219).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Map(Arc<MapData>);

#[derive(Debug, PartialEq, Eq, Hash)]
struct MapData {
    entries: Vec<Arc<Entry>>,
    index: BTreeMap<MapKey, usize>,
    bytes: u64,
    optional_values: bool,
}

/// Canonical ordering for a map key, consistent with Velme equality.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MapKey {
    /// A numeric key.
    Number(Number),
    /// A text key.
    Text(Arc<str>),
    /// A calendar day key (R-IR-33).
    Date(Date),
}

impl MapKey {
    /// Convert a validated key to its canonical index representation.
    pub fn from_value(value: &Value) -> Result<Self, Error> {
        match value {
            Value::Number(n) => Ok(Self::Number(*n)),
            Value::Text(s) => Ok(Self::Text(s.clone())),
            Value::Date(d) => Ok(Self::Date(*d)),
            _ => Err(Error::Internal),
        }
    }
}

/// An Entry's public fields are immutable once shared by a value (R-IR-33).
#[derive(Debug, Clone)]
pub struct Entry {
    /// The key.
    pub key: Value,
    /// The value.
    pub value: Value,
    bytes: u64,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.value == other.value
    }
}
impl Eq for Entry {}
impl std::hash::Hash for Entry {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key.hash(state);
        self.value.hash(state);
    }
}
impl Entry {
    /// Logical size, including an optional value's tag (§7.1).
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    fn new(key: Value, value: Value, optional: bool) -> Self {
        let bytes = HEADER_BYTES
            .saturating_add(slot_bytes(&key, false))
            .saturating_add(slot_bytes(&value, optional));
        Self { key, value, bytes }
    }
}

impl Map {
    /// Entries in first-insertion order.
    pub fn entries(&self) -> &[Arc<Entry>] {
        &self.0.entries
    }
    /// Whether V is optional.
    pub fn optional_values(&self) -> bool {
        self.0.optional_values
    }
    /// Logical size (§7.1).
    pub fn bytes(&self) -> u64 {
        self.0.bytes
    }
    /// An absent key differs from a present `nothing`.
    pub fn get(&self, key: &Value) -> Result<Option<&Value>, Error> {
        Ok(self
            .0
            .index
            .get(&MapKey::from_value(key)?)
            .and_then(|i| self.0.entries.get(*i))
            .map(|e| &e.value))
    }
}

/// A list value: its items, shared by every copy, and its logical size in bytes, worked out once when it is built
/// (`runtime/30` §7.1), so charging memory for it never walks it again. Two lists are equal when their items are, whatever
/// the static type their size was worked out for.
#[derive(Debug, Clone)]
pub struct List(Arc<Items>);

#[derive(Debug)]
struct Items {
    bytes: u64,
    /// Whether the items are of an optional type, which costs each 8 bytes more (§7.1).
    optional: bool,
    items: Vec<Value>,
}

impl List {
    /// The logical size of the list (§7.1).
    pub fn bytes(&self) -> u64 {
        self.0.bytes
    }

    /// Whether the list's item type is optional, so a list made of some of its items has the same.
    pub fn optional_items(&self) -> bool {
        self.0.optional
    }
}

impl PartialEq for List {
    fn eq(&self, other: &List) -> bool {
        self.0.items == other.0.items
    }
}

impl Eq for List {}

impl std::hash::Hash for List {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.items.hash(state);
    }
}

impl std::ops::Deref for List {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        &self.0.items
    }
}

/// A record value: its type's name and its fields in declaration order (R-RUN-01, R-TYP-23).
#[derive(Debug, Clone)]
pub struct Record {
    /// The record type's name.
    pub name: String,
    /// The fields, in declaration order.
    pub fields: Vec<(String, Value)>,
    /// Effective JSON keys in declaration order when at least one differs from its field name (R-SYN-30).
    json_keys: Option<Arc<[String]>>,
    /// Its logical size, worked out when it was built (§7.1).
    bytes: u64,
}

impl PartialEq for Record {
    fn eq(&self, other: &Record) -> bool {
        self.name == other.name && self.fields == other.fields
    }
}

impl Eq for Record {}

impl std::hash::Hash for Record {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        self.fields.hash(state);
    }
}

impl Record {
    /// The logical size of the record (§7.1).
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The field called `name`.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// The effective JSON key of the `index`-th field (R-SYN-30).
    pub fn json_key(&self, index: usize) -> &str {
        self.json_keys
            .as_deref()
            .and_then(|keys| keys.get(index))
            .map(String::as_str)
            .unwrap_or_else(|| self.fields.get(index).map_or("", |(name, _)| name.as_str()))
    }

    /// Shared effective JSON keys when at least one differs from its field name.
    pub fn json_keys(&self) -> Option<&Arc<[String]>> {
        self.json_keys.as_ref()
    }

    /// Each field paired with its effective JSON key, in declaration order (R-SYN-30, R-TYP-23).
    pub fn keyed_fields(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.fields
            .iter()
            .enumerate()
            .map(|(i, (_, value))| (self.json_key(i), value))
    }
}

impl Value {
    /// Builds a whole map; duplicate keys keep their first position and last value (D-219).
    pub fn map_of(pairs: Vec<(Value, Value)>, optional_values: bool) -> Result<Value, Error> {
        let mut entries: Vec<Arc<Entry>> = Vec::new();
        let mut index: BTreeMap<MapKey, usize> = BTreeMap::new();
        for (key, value) in pairs {
            let lookup = MapKey::from_value(&key)?;
            if let Some(first) = index.keys().next()
                && std::mem::discriminant(first) != std::mem::discriminant(&lookup)
            {
                return Err(Error::Internal);
            }
            if let Some(i) = index.get(&lookup).copied() {
                let entry = entries.get_mut(i).ok_or(Error::Internal)?;
                // Retain the first key's representation too.
                *entry = Arc::new(Entry::new(entry.key.clone(), value, optional_values));
            } else {
                index.insert(lookup, entries.len());
                entries.push(Arc::new(Entry::new(key, value, optional_values)));
            }
        }
        let bytes = entries.iter().fold(HEADER_BYTES, |n, e| {
            n.saturating_add(SLOT_BYTES)
                .saturating_add(e.bytes().saturating_sub(HEADER_BYTES))
        });
        Ok(Value::Map(Map(Arc::new(MapData {
            entries,
            index,
            bytes,
            optional_values,
        }))))
    }

    /// A dictionary item whose value has the given optionality.
    pub fn entry_of(key: Value, value: Value, optional: bool) -> Value {
        Value::Entry(Arc::new(Entry::new(key, value, optional)))
    }

    /// A `Text` value.
    pub fn text(text: &str) -> Value {
        Value::Text(text.into())
    }

    /// A `List` value whose item type is not optional.
    pub fn list(items: Vec<Value>) -> Value {
        Value::list_of(items, false)
    }

    /// A `List` value whose item type is optional if `optional`, which the static types say (`runtime/30` §7.1).
    pub fn list_of(items: Vec<Value>, optional: bool) -> Value {
        Value::List(List(Arc::new(Items {
            bytes: list_bytes(&items, optional),
            optional,
            items,
        })))
    }

    /// A record value none of whose fields is optional.
    pub fn record(name: &str, fields: Vec<(String, Value)>) -> Value {
        let optional = vec![false; fields.len()];
        Value::record_of(name, fields, &optional)
    }

    /// A record value whose `i`th field is of an optional type if `optional[i]`, which the record type says.
    pub fn record_of(name: &str, fields: Vec<(String, Value)>, optional: &[bool]) -> Value {
        Value::record_of_keyed(name, fields, optional, None)
    }

    /// A record value carrying its effective JSON keys when at least one differs from its Velme field name (R-SYN-30).
    ///
    /// Invariant: within one program a record type name fixes its field names and effective JSON keys, so two equal
    /// records of the same program always carry the same keys and `PartialEq`/`Eq`/`Hash` may ignore `json_keys`
    /// without breaking determinism (INV-3). When `Some`, `json_keys` must have one entry per field in declaration
    /// order.
    pub fn record_of_keyed(
        name: &str,
        fields: Vec<(String, Value)>,
        optional: &[bool],
        json_keys: Option<Arc<[String]>>,
    ) -> Value {
        if let Some(keys) = &json_keys {
            debug_assert_eq!(
                keys.len(),
                fields.len(),
                "record `{name}` json_keys count must match field count"
            );
        }
        let json_keys = json_keys
            .filter(|keys| keys.len() == fields.len() && keys.iter().zip(&fields).any(|(key, (name, _))| key != name));
        Value::Record(Arc::new(Record {
            name: name.to_owned(),
            bytes: record_bytes(fields.iter().map(|(_, value)| value).zip(optional.iter().copied())),
            fields,
            json_keys,
        }))
    }
}

impl From<Number> for Value {
    fn from(n: Number) -> Value {
        Value::Number(n)
    }
}

#[cfg(all(test, debug_assertions))]
mod key_invariant_tests {
    use super::*;

    /// P16c arch F7: a json_keys length mismatch must trip the debug assertion rather than silently falling back.
    #[test]
    #[should_panic(expected = "json_keys count must match field count")]
    fn p16c_arch_f7_key_count_mismatch_asserts() {
        let _ = Value::record_of_keyed(
            "R",
            vec![("a".to_owned(), Value::text("x"))],
            &[false],
            Some(Arc::from(["k1".to_owned(), "k2".to_owned()])),
        );
    }
}
