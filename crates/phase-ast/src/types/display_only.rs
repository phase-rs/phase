//! Shared display-only carrier. The engine owns the rules projection.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::hash::{Hash, Hasher};

/// The serde newtype name the rules projection recognizes: a reserved serialization name,
/// not a Rust identifier, so no type should be given it (a `#[serde(rename)]` could, and a
/// repository grep keeps it to this one definition). Every wire codec renders a named
/// newtype as its inner value, so the name never reaches a serialized form.
pub const DISPLAY_ONLY_MARKER: &str = "$phase_engine::private::DisplayOnly";

/// A value shown to players that no rule and no AI decision may read.
///
/// Placement rule: keep optionality or collection membership inside `DisplayOnly`. An outer
/// option or set would be visible to derived equality and to the rules projection. Use
/// `#[serde(default, skip_serializing_if = "...")]` to omit empty carriers from the wire,
/// with `DisplayOnly::is_none` for options and `DisplayOnly::is_empty` for sets and sequences.
/// A carrier is a named struct or struct-variant field only: never `#[serde(flatten)]`, never
/// a map value, a sequence or tuple element, an enum newtype payload or the root. A map
/// value's entry is dropped by the projection, so map membership would become invisible;
/// serde's flatten and internally tagged serializers forward the inner value without the
/// newtype name, so a flattened or internally tagged payload `DisplayOnly` is projected in
/// full.
///
/// Reads are explicit through [`DisplayOnly::get`]; there is deliberately no `Deref`, so a
/// predicate that reads display data is visible to review and to grep.
#[derive(Clone, Copy, Default)]
pub struct DisplayOnly<T>(T);

impl<T> DisplayOnly<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    pub fn get(&self) -> &T {
        &self.0
    }

    pub fn get_mut(&mut self) -> &mut T {
        &mut self.0
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

/// A collection a [`DisplayOnly`] carrier field may hold, so one
/// `DisplayOnly::is_empty` path serves every collection carrier.
pub trait DisplayCollection: private::Sealed {
    fn collection_is_empty(&self) -> bool;
}

mod private {
    pub trait Sealed {}
    impl<T> Sealed for std::collections::BTreeSet<T> {}
    impl<T: Clone> Sealed for im::Vector<T> {}
}

impl<T> DisplayCollection for std::collections::BTreeSet<T> {
    fn collection_is_empty(&self) -> bool {
        self.is_empty()
    }
}

impl<T: Clone> DisplayCollection for im::Vector<T> {
    fn collection_is_empty(&self) -> bool {
        self.is_empty()
    }
}

impl<C: DisplayCollection> DisplayOnly<C> {
    /// The absent-when-empty predicate for `skip_serializing_if` on a collection carrier field.
    pub fn is_empty(&self) -> bool {
        self.0.collection_is_empty()
    }
}

impl<T: Ord> DisplayOnly<std::collections::BTreeSet<T>> {
    pub fn insert(&mut self, value: T) {
        self.0.insert(value);
    }

    pub fn remove(&mut self, value: &T) {
        self.0.remove(value);
    }
}

impl<T: Clone> DisplayOnly<im::Vector<T>> {
    pub fn push_back(&mut self, value: T) {
        self.0.push_back(value);
    }
}

impl<T> DisplayOnly<Option<T>> {
    /// The absent-when-empty predicate for `skip_serializing_if` on an optional carrier field.
    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }
}

/// Always equal: display data never takes part in rules-state equality (CR 104.4b).
impl<T> PartialEq for DisplayOnly<T> {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl<T> Eq for DisplayOnly<T> {}

/// Constant hash, consistent with the always-true equality.
impl<T> Hash for DisplayOnly<T> {
    fn hash<H: Hasher>(&self, _state: &mut H) {}
}

/// Constant text in both `{:?}` and `{:#?}`, so no Debug-keyed identity or golden text
/// depends on the display data.
impl<T> fmt::Debug for DisplayOnly<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DisplayOnly(..)")
    }
}

/// Wire-transparent: every codec renders the named newtype as its inner value, and the
/// name is the marker the rules projection recognizes.
impl<T: Serialize> Serialize for DisplayOnly<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_newtype_struct(DISPLAY_ONLY_MARKER, &self.0)
    }
}

/// Reads the inner shape; the marker is only needed to write.
impl<'de, T: Deserialize<'de>> Deserialize<'de> for DisplayOnly<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self)
    }
}
