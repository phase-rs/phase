//! Display-only printing annotations a deck submission carries (the printings sidecar).
//!
//! CR 203.1 + CR 206.1: a card's illustration and expansion symbol have no effect on
//! game play, so a printing is display data and no rules path reads these types.

use std::fmt;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::num::NonZeroU8;
use std::sync::Arc;

use serde::de::{DeserializeOwned, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Number, Value};

use crate::types::card::CardFace;

/// One printing of a card, with its automatic catalog provenance when assigned.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CardPrinting {
    pub set_code: String,
    pub collector_number: String,
    #[serde(default)]
    pub automatic_art_catalog_version: Option<NonZeroU8>,
    #[serde(default, deserialize_with = "present_finish")]
    pub finish: Option<Value>,
}

impl Serialize for CardPrinting {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct PrintingView<'a> {
            set_code: &'a str,
            collector_number: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            automatic_art_catalog_version: Option<NonZeroU8>,
            #[serde(skip_serializing_if = "Option::is_none")]
            finish: Option<&'a Value>,
            #[serde(skip_serializing_if = "Option::is_none")]
            resolved_finish: Option<CardFinish>,
        }

        let finish = self.finish.as_ref();
        PrintingView {
            set_code: &self.set_code,
            collector_number: &self.collector_number,
            automatic_art_catalog_version: self.automatic_art_catalog_version,
            finish,
            resolved_finish: finish.map(resolve_retained_finish),
        }
        .serialize(serializer)
    }
}

impl CardPrinting {
    pub fn owner(set_code: impl Into<String>, collector_number: impl Into<String>) -> Self {
        Self {
            set_code: set_code.into(),
            collector_number: collector_number.into(),
            finish: None,
            automatic_art_catalog_version: None,
        }
    }
}

fn present_finish<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    AnyElement::finish().deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardFinish {
    Nonfoil,
    Foil(FoilTreatment),
    Etched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoilTreatment {
    Standard,
    Surge,
    Fracture,
    Galaxy,
    Retro,
    Ripple,
    Rainbow,
    DoubleRainbow,
    Halo,
    Confetti,
    OilSlick,
    StepAndCompleat,
    Mana,
    Textured,
    Masterpiece,
    FirstPlace,
    ChocoboTrack,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishIntent {
    Foil,
    Etched,
    Surge,
}

/// Catalog finish metadata for a selected printing.
#[derive(Debug, Default, Deserialize)]
pub struct FinishResolutionInput {
    pub intent: Option<FinishIntent>,
    pub games: Option<Vec<String>>,
    pub finishes: Option<Vec<String>>,
    pub promo_types: Option<Vec<String>>,
    pub set_code: Option<String>,
    pub frame: Option<String>,
}

impl FinishResolutionInput {
    fn foil_treatment(&self) -> FoilTreatment {
        use FoilTreatment::*;

        // Priority follows the treatment, independent of catalog tag order.
        const PROMOS: [(&str, FoilTreatment); 14] = [
            ("surgefoil", Surge),
            ("fracturefoil", Fracture),
            ("galaxyfoil", Galaxy),
            ("ripplefoil", Ripple),
            ("rainbowfoil", Rainbow),
            ("doublerainbow", DoubleRainbow),
            ("halofoil", Halo),
            ("confettifoil", Confetti),
            ("oilslick", OilSlick),
            ("stepandcompleat", StepAndCompleat),
            ("manafoil", Mana),
            ("textured", Textured),
            ("firstplacefoil", FirstPlace),
            ("chocobotrackfoil", ChocoboTrack),
        ];
        if let Some(tags) = &self.promo_types {
            if let Some((_, treatment)) = PROMOS
                .into_iter()
                .find(|(tag, _)| tags.iter().any(|value| value.as_str() == *tag))
            {
                return treatment;
            }
        }
        if matches!(
            self.set_code.as_deref(),
            Some("exp" | "mps" | "mp2" | "med" | "puma")
        ) {
            Masterpiece
        } else if matches!(self.frame.as_deref(), Some("1993" | "1997")) {
            Retro
        } else {
            Standard
        }
    }

    /// Resolve an opened copy whose supplying booster sheet is marked foil.
    /// Sheet provenance is authoritative even when the catalog omits foil.
    pub fn resolve_foil_sheet(&self) -> CardFinish {
        match self.finishes.as_deref() {
            Some([finish]) if finish == "etched" => CardFinish::Etched,
            _ => CardFinish::Foil(self.foil_treatment()),
        }
    }

    pub fn resolve(&self) -> CardFinish {
        let contains = |values: &Option<Vec<String>>, expected| {
            values
                .as_ref()
                .is_some_and(|values| values.iter().any(|value| value == expected))
        };
        if !contains(&self.games, "paper") {
            return CardFinish::Nonfoil;
        }
        let foil =
            contains(&self.finishes, "foil").then(|| CardFinish::Foil(self.foil_treatment()));
        let etched = contains(&self.finishes, "etched").then_some(CardFinish::Etched);
        let requested = match self.intent {
            Some(FinishIntent::Foil | FinishIntent::Surge) => foil,
            Some(FinishIntent::Etched) => etched,
            None => {
                return match self.finishes.as_deref() {
                    Some([_]) => foil.or(etched).unwrap_or(CardFinish::Nonfoil),
                    _ => CardFinish::Nonfoil,
                };
            }
        };
        requested.unwrap_or_else(|| {
            let nonfoil = contains(&self.finishes, "nonfoil").then_some(CardFinish::Nonfoil);
            fallback_finish([nonfoil, foil, etched].into_iter().flatten())
        })
    }
}

#[expect(clippy::disallowed_methods, reason = "display finish preference")]
fn fallback_finish(available: impl Iterator<Item = CardFinish>) -> CardFinish {
    available
        .min_by_key(|finish| match finish {
            CardFinish::Nonfoil => 0,
            CardFinish::Foil(_) => 1,
            CardFinish::Etched => 2,
        })
        .unwrap_or(CardFinish::Nonfoil)
}

/// The printing an object-level display carrier holds (`GameObject`, `TriggerSourceContext`,
/// `CompanionInfo`, and the event and view rows copied from them). A shared pointer
/// rather than an inline `CardPrinting`: the inline pair of `String`s is 48 bytes in every
/// carrier, and the effect resolver's debug-build stack frame (it recurses once per
/// resolved sub-ability) copied it through many temporaries; inline, the carriers added
/// about 35 KB to that frame in debug builds, enough to overflow the 16 MiB test-thread
/// stack (`RUST_MIN_STACK`). A pointer is 8 bytes and a carrier copy is a reference-count
/// increment. Serializes as the `CardPrinting` it points to.
pub type SharedPrinting = Arc<CardPrinting>;

/// The deck-list field a printing annotation names: one variant per card-section
/// field of `DeckData` (sticker sheets are not cards), serialized as that field's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckSection {
    MainDeck,
    Sideboard,
    Commander,
    Companion,
    AttractionDeck,
    PlanarDeck,
    SchemeDeck,
    ContraptionDeck,
    SignatureSpell,
    /// A section name this build does not know (a newer peer's). Decoded so the
    /// annotation cannot fail its deck; never produced by this build.
    #[serde(other)]
    Unknown,
}

/// The owner's explicit printing for `count` copies of `name` in `section`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckPrinting {
    pub section: DeckSection,
    pub name: String,
    pub count: u32,
    #[serde(with = "owner_printing_pair")]
    pub printing: CardPrinting,
}

/// An admitted fresh submission, with a typed finish separate from the carrier codec.
pub struct SubmittedDeckPrinting {
    row: DeckPrinting,
    finish: CardFinish,
}

impl SubmittedDeckPrinting {
    pub fn from_validated_row(mut row: DeckPrinting) -> Self {
        if !matches!(
            row.section,
            DeckSection::MainDeck | DeckSection::Sideboard | DeckSection::Commander
        ) {
            row.printing.finish = None;
        }
        let finish = row
            .printing
            .finish
            .as_ref()
            .map_or(CardFinish::Nonfoil, resolve_retained_finish);
        Self { row, finish }
    }
}

fn resolve_retained_finish(finish: &Value) -> CardFinish {
    match finish {
        Value::String(value) if value == "etched" => CardFinish::Etched,
        Value::Object(fields) if fields.len() == 1 => match fields.get("foil") {
            Some(value @ Value::String(_)) => CardFinish::Foil(
                FoilTreatment::deserialize(value).unwrap_or(FoilTreatment::Standard),
            ),
            _ => CardFinish::Nonfoil,
        },
        _ => CardFinish::Nonfoil,
    }
}

impl From<SubmittedDeckPrinting> for DeckPrinting {
    fn from(SubmittedDeckPrinting { mut row, finish }: SubmittedDeckPrinting) -> Self {
        row.printing.finish = match finish {
            CardFinish::Nonfoil => None,
            CardFinish::Etched | CardFinish::Foil(_) => Some(serde_json::json!(finish)),
        };
        row
    }
}

pub fn admit_validated_deck_printings(rows: &mut Vec<DeckPrinting>) {
    *rows = std::mem::take(rows)
        .into_iter()
        .map(|row| SubmittedDeckPrinting::from_validated_row(row).into())
        .collect();
}

mod owner_printing_pair {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{present_finish, CardPrinting, Value};

    #[derive(Serialize)]
    struct BorrowedPair<'a> {
        set_code: &'a str,
        collector_number: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        finish: Option<&'a Value>,
    }

    #[derive(Deserialize)]
    struct Pair {
        set_code: String,
        collector_number: String,
        #[serde(default, deserialize_with = "present_finish")]
        finish: Option<Value>,
    }

    pub(super) fn serialize<S: Serializer>(
        printing: &CardPrinting,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        BorrowedPair {
            set_code: printing.set_code.as_str(),
            collector_number: printing.collector_number.as_str(),
            finish: printing.finish.as_ref(),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<CardPrinting, D::Error> {
        let Pair {
            set_code,
            collector_number,
            finish,
        } = Pair::deserialize(deserializer)?;
        Ok(CardPrinting {
            finish,
            ..CardPrinting::owner(set_code, collector_number)
        })
    }
}

/// Resource bound against abuse, not a validity rule: the most elements one deck
/// list's printings sidecar may carry. One sidecar annotates at most every card copy
/// of its list, and the server's name-list ceilings sum to 1 412 copies per list
/// (pinned by a const assertion beside those ceilings in `lobby-broker`'s
/// `inbound_guard.rs`), so 2 048, the next power of two, admits a deck at every
/// ceiling with a distinct printing on every copy. Per deck list, not per frame.
pub const MAX_DECK_PRINTING_ENTRIES: usize = 2048;

/// Resource bound against abuse, not a validity rule: the most bytes of a card name
/// anywhere in a submitted deck list. The name lists' guard and the printings
/// sidecar's bound read this one definition. (The longest card name in the card data
/// is 141 bytes.)
pub const MAX_DECK_CARD_NAME_LEN: usize = 256;

/// Resource bound against abuse, not a validity rule: the most bytes of a printing's
/// set code (the longest published set code is 6 bytes).
pub const MAX_PRINTING_SET_CODE_LEN: usize = 32;

/// Resource bound against abuse, not a validity rule: the most bytes of a printing's
/// collector number (the longest published collector number is 10 bytes).
pub const MAX_PRINTING_COLLECTOR_NUMBER_LEN: usize = 32;

/// The wording of the entry-cap refusal (the same wording `validate_deck_list` uses),
/// so the decoder and the typed check report one message for one constant.
fn too_many_printings(field: &str, max: usize) -> String {
    format!("{field} must contain at most {max} entries")
}

/// The single decoder for a deck list's `printings` field. Each element is read
/// whole and then decoded on its own; one that does not decode is dropped, and a
/// value that is not a sequence decodes as no annotations, so, within
/// `MAX_DECK_PRINTING_ENTRIES` elements, an annotation the codec can read as a value
/// never fails the deck that carries it. More than `MAX_DECK_PRINTING_ENTRIES`
/// elements of any shape fail the decode (resource abuse, A3); the element past the
/// cap is skipped unread, never materialised by this decoder (a codec that buffered
/// the frame first has already read it). An element the
/// codec itself cannot read (a JSON number outside the finite f64 range; on the
/// wasm path a `Set` or an out-of-range BigInt) is the codec's frame error, exactly
/// as the same value in any other field would be; it is propagated, never swallowed,
/// because a streaming deserializer that failed inside an element cannot resume.
pub fn deserialize_deck_printings<'de, D>(deserializer: D) -> Result<Vec<DeckPrinting>, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(LenientElements::<DeckPrinting> {
        max_elements: MAX_DECK_PRINTING_ENTRIES,
        field: "printings",
        elements: PhantomData,
    })
}

const MAX_FINISH_BYTES: usize = 256;
const MAX_FINISH_DEPTH: usize = 8;

fn validate_finish_bounds(finish: &Value) -> Result<(), String> {
    fn walk(value: &Value, depth_left: usize, nodes_left: &mut usize) -> Result<(), String> {
        *nodes_left = nodes_left.checked_sub(1).ok_or_else(finish_size_error)?;
        let children: &mut dyn Iterator<Item = &Value> = match value {
            Value::Array(items) => &mut items.iter(),
            Value::Object(fields) => &mut fields.values(),
            _ => return Ok(()),
        };
        let depth_left = depth_left.checked_sub(1).ok_or_else(|| {
            format!("must have at most {MAX_FINISH_DEPTH} nested array/object levels")
        })?;
        for child in children {
            walk(child, depth_left, nodes_left)?;
        }
        Ok(())
    }

    fn finish_size_error() -> String {
        format!("must be at most {MAX_FINISH_BYTES} compact JSON bytes")
    }

    struct BudgetWriter(usize);

    impl Write for BudgetWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| io::Error::other("finish byte budget exceeded"))?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut nodes_left = MAX_FINISH_BYTES;
    walk(finish, MAX_FINISH_DEPTH, &mut nodes_left)?;
    serde_json::to_writer(BudgetWriter(MAX_FINISH_BYTES), finish).map_err(|_| finish_size_error())
}

/// Check every printing in the engine's serialized projection of a decoded
/// saved state. Both printing codecs emit objects, regardless of input shape.
pub fn validate_saved_state_finish_bounds(
    state: &crate::types::game_state::GameState,
) -> Result<(), String> {
    fn walk(value: &Value, path: &mut String) -> Result<(), String> {
        use std::fmt::Write as _;

        let depth = path.len();
        match value {
            Value::Object(fields) => {
                let is_printing =
                    fields.contains_key("set_code") && fields.contains_key("collector_number");
                for (key, child) in fields {
                    write!(path, ".{key}").expect("writing to a String cannot fail");
                    if is_printing && key == "finish" {
                        // The finish is opaque. Its own bounds include everything nested in it.
                        validate_finish_bounds(child)
                            .map_err(|reason| format!("{path} {reason}"))?;
                    } else {
                        walk(child, path)?;
                    }
                    path.truncate(depth);
                }
            }
            Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    write!(path, "[{index}]").expect("writing to a String cannot fail");
                    walk(child, path)?;
                    path.truncate(depth);
                }
            }
            _ => {}
        }
        Ok(())
    }

    let serialized = serde_json::to_value(state)
        .map_err(|error| format!("Failed to inspect imported GameState: {error}"))?;
    walk(&serialized, &mut String::from("state"))
}

/// Resource bounds on a deck list's printings sidecar: at most
/// `MAX_DECK_PRINTING_ENTRIES` entries and size limits on printing metadata. Only abuse is
/// refused; an empty, control-character, unknown-section, zero-count or unknown-name
/// annotation is a validity problem that normalization drops and is never an error here.
/// The single authority for every ingress: the server guard, P2P admission and WASM
/// initialize. `field` names the sidecar in the error (e.g. `deck.printings`).
pub fn validate_deck_printings_bounds(
    field: &str,
    printings: &[DeckPrinting],
) -> Result<(), String> {
    if printings.len() > MAX_DECK_PRINTING_ENTRIES {
        return Err(too_many_printings(field, MAX_DECK_PRINTING_ENTRIES));
    }
    for (index, entry) in printings.iter().enumerate() {
        // Destructured without `..`: a string field added to either struct is a
        // compile error here rather than an unbounded field.
        let DeckPrinting {
            section: _,
            name,
            count: _,
            printing:
                CardPrinting {
                    set_code,
                    collector_number,
                    finish,
                    automatic_art_catalog_version: _,
                },
        } = entry;
        if name.len() > MAX_DECK_CARD_NAME_LEN {
            return Err(format!(
                "{field}[{index}].name must be at most {MAX_DECK_CARD_NAME_LEN} bytes"
            ));
        }
        if set_code.len() > MAX_PRINTING_SET_CODE_LEN {
            return Err(format!(
                "{field}[{index}].printing.set_code must be at most {MAX_PRINTING_SET_CODE_LEN} bytes"
            ));
        }
        if collector_number.len() > MAX_PRINTING_COLLECTOR_NUMBER_LEN {
            return Err(format!(
                "{field}[{index}].printing.collector_number must be at most {MAX_PRINTING_COLLECTOR_NUMBER_LEN} bytes"
            ));
        }
        if let Some(finish) = finish {
            validate_finish_bounds(finish)
                .map_err(|reason| format!("{field}[{index}].printing.finish {reason}"))?;
        }
    }
    Ok(())
}

/// Reads each element whole through `AnyElement`, so a malformed element leaves the
/// stream intact, then decodes it into `T` from memory, dropping failures. Reading
/// stops, with an error, at the first element past `max_elements`.
struct LenientElements<T> {
    max_elements: usize,
    field: &'static str,
    elements: PhantomData<fn() -> T>,
}

impl<'de, T: DeserializeOwned> Visitor<'de> for LenientElements<T> {
    type Value = Vec<T>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a sequence of annotations")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
        let mut kept = Vec::new();
        // Every element read counts toward the cap, kept or dropped, so a frame of
        // malformed elements cannot pass the bound by being dropped first.
        for _ in 0..self.max_elements {
            // `?` here is the codec failing to read the element at all: propagated.
            let Some(raw) = seq.next_element_seed(AnyElement {
                depth_left: ELEMENT_DEPTH,
                location: ElementLocation::Row,
            })?
            else {
                return Ok(kept);
            };
            // A malformed annotation is dropped, never an error.
            if let Ok(value) = T::deserialize(raw) {
                kept.push(value);
            }
        }
        // At the cap, one more element of any shape is abuse: it is skipped unread by
        // `IgnoredAny` (never materialised by this decoder) and fails the decode,
        // which rejects the frame.
        if seq.next_element::<IgnoredAny>()?.is_some() {
            return Err(serde::de::Error::custom(too_many_printings(
                self.field,
                self.max_elements,
            )));
        }
        Ok(kept)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Vec<T>, D::Error> {
        d.deserialize_any(self)
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Vec<T>, E> {
        Ok(Vec::new())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<T>, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Vec::new())
    }
}

/// Skip deeply nested content unrelated to the fields that define a row.
const ELEMENT_DEPTH: u8 = 16;

/// Materialises one element as a `serde_json::Value` through the codec's
/// `deserialize_any`, from any self-describing codec. Unlike `Value`'s own
/// `Deserialize`, it accepts byte buffers and non-string map keys (both read and
/// dropped) and never treats an object key specially (`Value` reinterprets
/// serde_json's private raw-value token when the `raw_value` feature is on, which
/// `lobby-broker` enables in every server build).
#[derive(Clone, Copy)]
struct AnyElement {
    depth_left: u8,
    location: ElementLocation,
}

#[derive(Clone, Copy)]
enum ElementLocation {
    Row,
    Printing,
    Finish,
    Other,
}

impl AnyElement {
    fn finish() -> Self {
        Self {
            // Bound recursion for self-describing codecs that do not impose
            // their own JSON nesting limit.
            depth_left: 128,
            location: ElementLocation::Finish,
        }
    }

    fn child(self) -> Self {
        // Only called from a visitor, which runs only when `depth_left > 0`.
        Self {
            depth_left: self.depth_left - 1,
            location: match self.location {
                ElementLocation::Finish => ElementLocation::Finish,
                _ => ElementLocation::Other,
            },
        }
    }

    fn value_at(self, key: &Value) -> Self {
        let mut child = self.child();
        match (self.location, key.as_str()) {
            (ElementLocation::Row, Some("printing")) => {
                child.location = ElementLocation::Printing;
            }
            (ElementLocation::Printing, Some("finish")) => {
                child = Self::finish();
            }
            _ => {}
        }
        child
    }

    fn non_json<E: serde::de::Error>(self) -> Result<Value, E> {
        if matches!(self.location, ElementLocation::Finish) {
            Err(E::custom("printing finish must be a JSON value"))
        } else {
            Ok(Value::Null)
        }
    }
}

impl<'de> DeserializeSeed<'de> for AnyElement {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        if self.depth_left == 0 {
            if matches!(self.location, ElementLocation::Finish) {
                return Err(serde::de::Error::custom(
                    "printing finish exceeds nesting limit",
                ));
            }
            IgnoredAny::deserialize(deserializer)?;
            return Ok(Value::Null);
        }
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for AnyElement {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any value")
    }

    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_i128<E: serde::de::Error>(self, v: i128) -> Result<Value, E> {
        Number::from_i128(v).map_or_else(|| self.non_json(), |v| Ok(Value::Number(v)))
    }
    fn visit_u128<E: serde::de::Error>(self, v: u128) -> Result<Value, E> {
        Number::from_u128(v).map_or_else(|| self.non_json(), |v| Ok(Value::Number(v)))
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Value, E> {
        Number::from_f64(v).map_or_else(|| self.non_json(), |v| Ok(Value::Number(v)))
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    // Bytes (a JS Uint8Array/ArrayBuffer) have no JSON form and no annotation field holds them.
    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Value, E> {
        self.non_json()
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        loop {
            let seed = match (self.location, items.len()) {
                (ElementLocation::Row, 3) => {
                    let mut child = self.child();
                    child.location = ElementLocation::Printing;
                    child
                }
                (ElementLocation::Printing, 2) => Self::finish(),
                _ => self.child(),
            };
            let Some(item) = seq.next_element_seed(seed)? else {
                break;
            };
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut entries = Map::new();
        while let Some(key) = map.next_key_seed(self.child())? {
            let value = map.next_value_seed(self.value_at(&key))?;
            // A non-string key (a JS `Map` with number keys) names no annotation field.
            if let Value::String(key) = key {
                entries.insert(key, value);
            } else if matches!(self.location, ElementLocation::Finish) {
                return Err(serde::de::Error::custom(
                    "printing finish keys must be strings",
                ));
            }
        }
        Ok(Value::Object(entries))
    }
}

/// The identity `round_trip_name` resolves a face by: its printed name plus its Scryfall
/// oracle id when one is recorded. The single face-identity authority for the retained
/// printing record and for counting copies of a face in a pool list.
pub fn deck_face_identity(face: &CardFace) -> (&str, Option<&str>) {
    (face.name.as_str(), face.scryfall_oracle_id.as_deref())
}

/// Index-free form of `DeckEntryLookupName`: which round-trip lookup name `section`'s rows
/// use for a face. The entry index a binding carries is invalidated by command-zone
/// netting, zero-count pruning and companion removal; the face identity is not. The two
/// types also live at different times: the index form in a payload, this one for a game.
/// So this is a separate type rather than a parameter of the payload binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckFaceLookupName {
    pub section: DeckSection,
    pub face_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle_id: Option<String>,
    /// The normalized (round-trip) name the section's rows carry for this face.
    pub name: String,
}

impl DeckFaceLookupName {
    pub fn of(section: DeckSection, face: &CardFace, name: String) -> Self {
        let (face_name, oracle_id) = deck_face_identity(face);
        Self {
            section,
            face_name: face_name.to_string(),
            oracle_id: oracle_id.map(str::to_string),
            name,
        }
    }

    /// True when this entry names `face` in `section` (identity, never a raw name compare).
    pub fn names(&self, section: DeckSection, face: &CardFace) -> bool {
        self.section == section
            && deck_face_identity(face) == (self.face_name.as_str(), self.oracle_id.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PositionedDeckFacePrintings {
    pub(crate) face: DeckFaceLookupName,
    pub(crate) rows: Vec<Option<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReleasedCompanionPrinting {
    pub(crate) face: DeckFaceLookupName,
    pub(crate) count: u32,
    pub(crate) printing: Option<CardPrinting>,
}

/// CR 203.1 + CR 206.1: a seat's owner-chosen printings, retained beside its deck pool so
/// an object created from a pool entry after load (a companion put into hand, a sideboard
/// card brought in from outside the game) can carry the owner's printing. Display-only:
/// no rules or AI path reads it. The registration is immutable. A game-local
/// companion release updates only the private outside-game allocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckPrintingRecord {
    /// The match's first-loaded payload's normalized rows, unchanged (round-trip names,
    /// original order); carried unclamped into later games by `load_next_game_decks`.
    rows: Vec<DeckPrinting>,
    /// One entry per distinct (section, face identity, lookup key), in first-seen order.
    lookup_names: Vec<DeckFaceLookupName>,
    /// Private original registration ordinals for copies registered outside the game.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outside_positions: Vec<PositionedDeckFacePrintings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    released_companion: Option<ReleasedCompanionPrinting>,
}

impl DeckPrintingRecord {
    pub(crate) fn new(rows: Vec<DeckPrinting>, lookup_names: Vec<DeckFaceLookupName>) -> Self {
        Self {
            rows,
            lookup_names,
            outside_positions: Vec::new(),
            released_companion: None,
        }
    }

    pub(crate) fn with_outside_positions(
        mut self,
        outside_positions: Vec<PositionedDeckFacePrintings>,
    ) -> Self {
        self.outside_positions = outside_positions;
        self
    }

    pub(crate) fn clear_private_positions(&mut self) {
        self.outside_positions.clear();
        self.released_companion = None;
    }

    pub(crate) fn has_private_positions(&self) -> bool {
        !self.outside_positions.is_empty() || self.released_companion.is_some()
    }

    pub(crate) fn positioned_face(
        &self,
        section: DeckSection,
        face: &CardFace,
    ) -> Option<&DeckFaceLookupName> {
        self.positioned_rows(section, face)
            .map(|placement| &placement.face)
    }

    pub(crate) fn positioned_rows(
        &self,
        section: DeckSection,
        face: &CardFace,
    ) -> Option<&PositionedDeckFacePrintings> {
        self.outside_positions
            .iter()
            .find(|placement| placement.face.names(section, face))
    }

    pub(crate) fn clear_companion_release(record: &mut Arc<Self>) {
        if record.released_companion.is_some() {
            Arc::make_mut(record).released_companion = None;
        }
    }

    pub(crate) fn register_companion_release(&mut self, release: ReleasedCompanionPrinting) {
        self.released_companion = Some(release);
    }

    pub(crate) fn companion_release(&self, face: &CardFace) -> Option<&ReleasedCompanionPrinting> {
        self.released_companion
            .as_ref()
            .filter(|release| release.face.names(DeckSection::Sideboard, face))
    }

    pub fn rows(&self) -> &[DeckPrinting] {
        &self.rows
    }

    /// The first round-trip name the payload bound for `face` in `section`.
    pub fn lookup_name(&self, section: DeckSection, face: &CardFace) -> Option<&str> {
        self.lookup_names
            .iter()
            .find(|entry| entry.names(section, face))
            .map(|entry| entry.name.as_str())
    }

    /// The first key for `face` if no other face in `section` claims it, even as a later key.
    /// A continuation uses only this key to select the face's registered row stream.
    pub(crate) fn unambiguous_lookup_name(
        &self,
        section: DeckSection,
        face: &CardFace,
    ) -> Option<&str> {
        let name = self.lookup_name(section, face)?;
        // Hand-built resolved payloads can share a key across faces. Ingress cannot:
        // round_trip_name depends only on the database and face.
        let shared = self.lookup_names.iter().any(|entry| {
            entry.section == section && entry.name == name && !entry.names(section, face)
        });
        (!shared).then_some(name)
    }

    /// `face`'s rows in `section`, in stream order. Both names are normalized round-trip
    /// names (the row's by `normalize_deck_printings`, the binding's by `round_trip_name`),
    /// never a raw face-name compare. Empty when the record binds no such face there.
    pub(crate) fn rows_for(
        &self,
        section: DeckSection,
        face: &CardFace,
    ) -> impl Iterator<Item = &DeckPrinting> {
        self.rows_named(section, self.lookup_name(section, face))
    }

    /// `section`'s rows under the normalized `name`, in stream order; none for `None`.
    pub(crate) fn rows_named<'a>(
        &'a self,
        section: DeckSection,
        name: Option<&'a str>,
    ) -> impl Iterator<Item = &'a DeckPrinting> {
        self.rows
            .iter()
            .filter(move |row| row.section == section && Some(row.name.as_str()) == name)
    }

    /// The printing of copy `ordinal` (0-based) of `face` in `section`, counting that face's
    /// rows in stream order (the order `entry_copies` consumes them at load). Stateless.
    pub fn printing_of(
        &self,
        section: DeckSection,
        face: &CardFace,
        ordinal: u32,
    ) -> Option<&CardPrinting> {
        if let Some(placement) = self
            .outside_positions
            .iter()
            .find(|placement| placement.face.names(section, face))
        {
            let index = placement.rows.get(ordinal as usize).copied().flatten()?;
            let row = self.rows.get(index)?;
            return (row.section == section
                && self
                    .lookup_names
                    .iter()
                    .any(|known| known.name == row.name && known.names(section, face)))
            .then_some(&row.printing);
        }
        let mut skip = ordinal;
        self.rows_for(section, face).find_map(|row| {
            if skip < row.count {
                Some(&row.printing)
            } else {
                skip -= row.count;
                None
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::starter_decks::DeckData;

    const CAP_MESSAGE: &str = "printings must contain at most 2048 entries";

    /// A native-shape frame: a `#[serde(flatten)]` envelope over an adjacently tagged
    /// enum, which serde buffers as `Content` before the field decoder runs.
    #[derive(Deserialize)]
    #[serde(tag = "type", content = "data")]
    enum Frame {
        Create { deck: DeckData },
    }

    #[derive(Deserialize)]
    struct Envelope {
        #[serde(flatten)]
        message: Frame,
    }

    const VALID_ELEMENT: &str = r#"{"section":"main_deck","name":"Plains","count":1,"printing":{"set_code":"M21","collector_number":"1"}}"#;

    fn deck_json(elements: &[&str]) -> String {
        format!(r#"{{"main_deck":[],"printings":[{}]}}"#, elements.join(","))
    }

    fn repeated(element: &'static str, count: usize) -> Vec<&'static str> {
        vec![element; count]
    }

    /// Decodes `deck` (a `DeckData` JSON object) through every codec shape the
    /// production frames take, returning each result.
    fn decode_every_shape(deck: &str) -> Vec<(&'static str, Result<DeckData, String>)> {
        let streaming = serde_json::from_str::<DeckData>(deck).map_err(|e| e.to_string());
        let tag_first = serde_json::from_str::<Frame>(&format!(
            r#"{{"type":"Create","data":{{"deck":{deck}}}}}"#
        ))
        .map(|Frame::Create { deck }| deck)
        .map_err(|e| e.to_string());
        let content_first = serde_json::from_str::<Frame>(&format!(
            r#"{{"data":{{"deck":{deck}}},"type":"Create"}}"#
        ))
        .map(|Frame::Create { deck }| deck)
        .map_err(|e| e.to_string());
        let flatten = serde_json::from_str::<Envelope>(&format!(
            r#"{{"type":"Create","data":{{"deck":{deck}}}}}"#
        ))
        .map(|Envelope { message }| {
            let Frame::Create { deck } = message;
            deck
        })
        .map_err(|e| e.to_string());
        let from_value = serde_json::from_str::<Value>(deck)
            .map_err(|e| e.to_string())
            .and_then(|value| serde_json::from_value::<DeckData>(value).map_err(|e| e.to_string()));
        vec![
            ("streaming", streaming),
            ("tag-first", tag_first),
            ("content-first", content_first),
            ("flatten", flatten),
            ("from_value", from_value),
        ]
    }

    /// P2-V1: 2049 elements fail in every shape; 2048 decode and are kept.
    #[test]
    fn decode_refuses_more_than_the_cap_in_every_codec_shape() {
        // Reach guard: at the cap the decoder ran and kept every valid element.
        let at_cap = deck_json(&repeated(VALID_ELEMENT, MAX_DECK_PRINTING_ENTRIES));
        for (shape, result) in decode_every_shape(&at_cap) {
            let deck = result.unwrap_or_else(|e| panic!("{shape}: {e}"));
            assert_eq!(deck.printings.len(), MAX_DECK_PRINTING_ENTRIES, "{shape}");
        }

        // One past the cap: valid elements.
        let over_valid = deck_json(&repeated(VALID_ELEMENT, MAX_DECK_PRINTING_ENTRIES + 1));
        for (shape, result) in decode_every_shape(&over_valid) {
            let err = result.expect_err(shape);
            assert!(err.contains(CAP_MESSAGE), "{shape}: {err}");
        }

        // One past the cap: elements the lenient decoder would drop. The cap counts
        // raw elements before they are dropped.
        let over_malformed = deck_json(&repeated("0", MAX_DECK_PRINTING_ENTRIES + 1));
        for (shape, result) in decode_every_shape(&over_malformed) {
            let err = result.expect_err(shape);
            assert!(err.contains(CAP_MESSAGE), "{shape}: {err}");
        }
    }

    /// P2-V1 boundary and non-sequence siblings: at the cap, malformed elements are
    /// dropped without failing the deck; a non-sequence `printings` decodes empty.
    #[test]
    fn decode_admits_the_cap_of_malformed_elements_and_non_sequences() {
        let at_cap_malformed = deck_json(&repeated("0", MAX_DECK_PRINTING_ENTRIES));
        for (shape, result) in decode_every_shape(&at_cap_malformed) {
            let deck = result.unwrap_or_else(|e| panic!("{shape}: {e}"));
            assert!(deck.printings.is_empty(), "{shape}");
        }
        for non_sequence in ["null", "{}", r#"{"a":[1,2,3]}"#, "7", r#""text""#] {
            let deck = format!(r#"{{"main_deck":[],"printings":{non_sequence}}}"#);
            for (shape, result) in decode_every_shape(&deck) {
                let deck = result.unwrap_or_else(|e| panic!("{shape} {non_sequence}: {e}"));
                assert!(deck.printings.is_empty(), "{shape} {non_sequence}");
            }
        }
    }

    /// P2-V1: the element past the cap is skipped unread by `IgnoredAny`, never
    /// materialised by `AnyElement`. On a streaming codec a number the codec cannot
    /// read (`1e400`) at position 2049 therefore yields the cap error rather than
    /// the codec's own `number out of range`. Streaming shapes only: the buffered
    /// shapes read the frame into serde `Content` before the decoder runs.
    #[test]
    fn element_past_the_cap_is_skipped_unread_on_streaming_codecs() {
        let mut elements = repeated("0", MAX_DECK_PRINTING_ENTRIES);
        elements.push("1e400");
        let deck = deck_json(&elements);
        let results = decode_every_shape(&deck);
        for (shape, result) in &results {
            let err = result.as_ref().expect_err(shape);
            if matches!(*shape, "streaming" | "tag-first") {
                assert!(err.contains(CAP_MESSAGE), "{shape}: {err}");
            } else {
                assert!(err.contains("number out of range"), "{shape}: {err}");
            }
        }

        // Reach guard: the same unreadable number INSIDE the cap is the codec's
        // frame error (propagated, never swallowed), so the sentinel above is
        // discriminating.
        let mut inside = repeated("0", 3);
        inside.push("1e400");
        let (_, streaming) = decode_every_shape(&deck_json(&inside))
            .into_iter()
            .next()
            .expect("streaming shape first");
        let err = streaming.expect_err("1e400 inside the cap");
        assert!(err.contains("number out of range"), "{err}");
    }

    #[test]
    fn owner_sidecar_ignores_forged_display_provenance() {
        for marker in ["1", r#"{"malformed":true}"#] {
            let row = format!(
                r#"{{"section":"main_deck","name":"Forest","count":2,"printing":{{"set_code":"m21","collector_number":"272","automatic_art_catalog_version":{marker}}}}}"#
            );
            for (shape, result) in decode_every_shape(&deck_json(&[&row])) {
                let deck = result.unwrap_or_else(|err| panic!("{shape}: {err}"));
                assert_eq!(deck.printings.len(), 1, "{shape}: {marker}");
                assert_eq!(
                    deck.printings[0].printing.automatic_art_catalog_version,
                    None
                );
                assert_eq!(
                    serde_json::to_value(&deck.printings).unwrap(),
                    serde_json::json!([
                        {"section":"main_deck","name":"Forest","count":2,
                         "printing":{"set_code":"m21","collector_number":"272"}}
                    ]),
                    "{shape}: {marker}"
                );
            }
        }
    }

    #[test]
    fn typed_owner_sidecar_serializes_only_the_printing_pair() {
        let mut row = entry("Forest", "m21", "272");
        row.printing.automatic_art_catalog_version = NonZeroU8::new(1);
        assert_eq!(
            serde_json::to_value(row).unwrap()["printing"],
            serde_json::json!({"set_code":"m21","collector_number":"272"})
        );
    }

    #[test]
    fn stored_deck_sidecars_decode_finishes_without_fresh_admission() {
        let mut nested = serde_json::json!({"foil": 7});
        for _ in 0..24 {
            nested = serde_json::json!({"history": [nested]});
        }
        let rows = [
            serde_json::json!({"foil": "future-treatment"}),
            serde_json::json!({"foil": 7}),
            Value::Null,
            serde_json::json!("nonfoil"),
            serde_json::json!("etched"),
            nested,
        ];
        let mut values = vec![serde_json::from_str::<Value>(VALID_ELEMENT).unwrap()];
        for finish in rows {
            let mut value = values[0].clone();
            value["printing"]["finish"] = finish;
            values.push(value);
        }
        let mut elements: Vec<String> = values.iter().map(Value::to_string).collect();
        elements.insert(2, r#"{"section":"sideboard","name":7}"#.to_owned());
        for (shape, result) in decode_every_shape(&deck_json(
            &elements.iter().map(String::as_str).collect::<Vec<_>>(),
        )) {
            let deck = result.unwrap_or_else(|err| panic!("{shape}: {err}"));
            assert_eq!(
                serde_json::to_value(deck.printings).unwrap(),
                serde_json::json!(values),
                "{shape}"
            );
        }
    }

    #[test]
    fn fresh_finish_admission_changes_only_the_finish() {
        let input = [
            (
                serde_json::json!({"foil": "future-treatment"}),
                Some(serde_json::json!({"foil": "standard"})),
            ),
            (serde_json::json!({"foil": 7}), None),
            (Value::Null, None),
            (serde_json::json!("nonfoil"), None),
            (
                serde_json::json!("etched"),
                Some(serde_json::json!("etched")),
            ),
            (
                serde_json::json!({"foil": "surge"}),
                Some(serde_json::json!({"foil": "surge"})),
            ),
        ];
        for (value, expected) in input {
            let mut row = entry("Eternal Witness", "cmm", "286");
            row.printing.finish = Some(value);
            let mut expected_row = row.clone();
            expected_row.printing.finish = expected;
            let mut rows = vec![row];
            validate_deck_printings_bounds("printings", &rows).unwrap();
            admit_validated_deck_printings(&mut rows);
            assert_eq!(rows, [expected_row]);
        }
    }

    #[test]
    fn classifies_and_admits_real_printing_treatments() {
        use serde_json::json;

        // The metadata columns project the facts that affect finish resolution.
        for (name, set, number, frame, finishes, promos, token) in [
            (
                "Mox Opal",
                "2xm",
                "275",
                "2015",
                &["nonfoil", "foil"][..],
                &[][..],
                "standard",
            ),
            (
                "Squall, SeeD Mercenary",
                "fin",
                "547",
                "2015",
                &["foil"],
                &["surgefoil"],
                "surge",
            ),
            (
                "Emrakul, the Exigent Doom",
                "fra",
                "413",
                "2015",
                &["foil"],
                &["fracturefoil"],
                "fracture",
            ),
            (
                "Hallowed Fountain",
                "unf",
                "528",
                "2015",
                &["foil"],
                &["galaxyfoil"],
                "galaxy",
            ),
            (
                "Grand Abolisher",
                "cmm",
                "460",
                "2015",
                &["etched"],
                &[],
                "etched",
            ),
            (
                "Sol Ring",
                "sld",
                "1664",
                "1997",
                &["nonfoil", "foil"],
                &[],
                "retro",
            ),
            (
                "Satya, Aetherflux Genius",
                "m3c",
                "142",
                "2015",
                &["foil"],
                &["ripplefoil"],
                "ripple",
            ),
            (
                "Bitterblossom",
                "sld",
                "1898",
                "2015",
                &["foil"],
                &["rainbowfoil"],
                "rainbow",
            ),
            (
                "Howling Mine",
                "brr",
                "83z",
                "1997",
                &["foil"],
                &["serialized", "doublerainbow"],
                "double_rainbow",
            ),
            (
                "Questing Beast",
                "sld",
                "1263",
                "2015",
                &["foil"],
                &["halofoil"],
                "halo",
            ),
            (
                "Nature's Will",
                "wot",
                "102",
                "2015",
                &["foil"],
                &["confettifoil"],
                "confetti",
            ),
            (
                "Tyrranax Rex",
                "one",
                "355",
                "2015",
                &["foil"],
                &["oilslick", "raisedfoil"],
                "oil_slick",
            ),
            (
                "Sheoldred, the Apocalypse",
                "dmu",
                "436",
                "2015",
                &["foil"],
                &["stepandcompleat"],
                "step_and_compleat",
            ),
            (
                "Koma, World-Eater",
                "fdn",
                "408",
                "2015",
                &["foil"],
                &["manafoil"],
                "mana",
            ),
            (
                "Liliana, the Last Hope",
                "2x2",
                "573",
                "2015",
                &["foil"],
                &["textured"],
                "textured",
            ),
            (
                "Mox Opal",
                "mps",
                "19",
                "2015",
                &["foil"],
                &[],
                "masterpiece",
            ),
            (
                "Aatchik, Emerald Radian",
                "dft",
                "473",
                "2015",
                &["foil"],
                &["firstplacefoil"],
                "first_place",
            ),
            (
                "Island",
                "fic",
                "479",
                "2015",
                &["foil"],
                &["chocobotrackfoil"],
                "chocobo_track",
            ),
        ] {
            let expected = expected_finish(token);
            let intent = if token == "etched" { "etched" } else { "foil" };
            let input: FinishResolutionInput = serde_json::from_value(json!({
                "set_code": set, "frame": frame, "games": ["paper"], "finishes": finishes,
                "promo_types": promos, "intent": intent
            }))
            .unwrap();
            let result = json!(input.resolve());
            assert_eq!(result, expected, "{name} {set} {number}");
            assert_fresh_finish(name, set, number, Some(result), Some(expected));

            let automatic = FinishResolutionInput {
                intent: None,
                ..input
            };
            let expected_automatic = if finishes.len() == 1 {
                expected_finish(token)
            } else {
                json!("nonfoil")
            };
            assert_eq!(
                json!(automatic.resolve()),
                expected_automatic,
                "{name} {set} {number}, automatic"
            );
        }
    }

    fn expected_finish(token: &str) -> Value {
        if token == "etched" {
            serde_json::json!("etched")
        } else {
            serde_json::json!({"foil": token})
        }
    }

    fn assert_fresh_finish(
        name: &str,
        set: &str,
        number: &str,
        incoming: Option<Value>,
        expected: Option<Value>,
    ) {
        use serde_json::json;

        let mut row = entry(name, set, number);
        row.printing.finish = incoming;
        let mut rows = vec![row];
        validate_deck_printings_bounds("printings", &rows).unwrap();
        admit_validated_deck_printings(&mut rows);
        let [row] = rows.as_slice() else {
            panic!("missing admitted printing")
        };
        let mut printing = json!({"set_code": set, "collector_number": number});
        if let Some(finish) = expected {
            printing["finish"] = finish.clone();
            printing["resolved_finish"] = finish;
        }
        assert_eq!(json!(row.printing), printing, "{name} {set} {number}");
        printing.as_object_mut().unwrap().remove("resolved_finish");
        assert_eq!(
            json!(row),
            json!({"section": "main_deck", "name": name, "count": 1, "printing": printing})
        );
    }

    #[test]
    fn admits_historical_future_and_malformed_finishes_on_a_specialized_printing() {
        use serde_json::json;

        // Howling Mine BRR 83z classifies as Double Rainbow for a fresh selection.
        for (input, expected) in [
            (
                Some(json!({"foil": "double_rainbow"})),
                Some(json!({"foil": "double_rainbow"})),
            ),
            (
                Some(json!({"foil": "standard"})),
                Some(json!({"foil": "standard"})),
            ),
            (
                Some(json!({"foil": "surge"})),
                Some(json!({"foil": "surge"})),
            ),
            (Some(json!("etched")), Some(json!("etched"))),
            (None, None),
            (
                Some(json!({"foil": "future-treatment"})),
                Some(json!({"foil": "standard"})),
            ),
            (Some(json!({"foil": 7})), None),
        ] {
            assert_fresh_finish("Howling Mine", "brr", "83z", input, expected);
        }
    }

    #[test]
    fn finish_resolution_prioritizes_promos_then_masterpiece_then_retro() {
        use serde_json::json;

        // Augment the Mox Opal MPS 19 and Howling Mine BRR 83z inputs to isolate overlaps.
        for (set, frame, tags, expected) in [
            ("mps", "2015", &["fracturefoil"][..], "fracture"),
            ("mps", "1997", &[], "masterpiece"),
            ("2xm", "1997", &[], "retro"),
            ("brr", "1997", &["doublerainbow"], "double_rainbow"),
            ("brr", "1997", &["surgefoil", "doublerainbow"], "surge"),
            ("brr", "1997", &["doublerainbow", "surgefoil"], "surge"),
        ] {
            let input: FinishResolutionInput = serde_json::from_value(json!({
                "set_code": set, "frame": frame, "promo_types": tags,
                "games": ["paper"], "finishes": ["foil"], "intent": "foil"
            }))
            .unwrap();
            assert_eq!(
                json!(input.resolve()),
                json!({"foil": expected}),
                "{input:?}"
            );
        }
    }

    #[test]
    fn finish_resolution_accepts_legacy_requests_without_printing_metadata() {
        use serde_json::json;

        // Howling Mine BRR 83z with progressively fewer selected-row facts.
        for (input, expected) in [
            (
                json!({"games": ["paper"], "finishes": ["foil"], "promo_types": ["doublerainbow"]}),
                json!({"foil": "double_rainbow"}),
            ),
            (
                json!({"games": ["paper"], "finishes": ["foil"]}),
                json!({"foil": "standard"}),
            ),
            (
                json!({"games": ["paper"], "intent": "foil"}),
                json!("nonfoil"),
            ),
            (
                json!({"finishes": ["foil"], "intent": "foil"}),
                json!("nonfoil"),
            ),
        ] {
            let input: FinishResolutionInput = serde_json::from_value(input).unwrap();
            assert_eq!(json!(input.resolve()), expected, "{input:?}");
        }
    }

    #[test]
    fn resolves_finishes_only_from_the_selected_printings_availability() {
        use CardFinish::{Etched, Foil, Nonfoil};
        use FoilTreatment::{Standard, Surge};

        for (intent, games, finishes, promo_types, expected) in [
            (
                FinishIntent::Foil,
                &["mtgo"][..],
                &["nonfoil", "foil"][..],
                &[][..],
                Nonfoil,
            ), // ME4 186
            (
                FinishIntent::Foil,
                &["paper"],
                &["nonfoil", "foil"],
                &[],
                Foil(Standard),
            ), // CMM 286
            (
                FinishIntent::Etched,
                &["paper"],
                &["nonfoil", "foil"],
                &[],
                Nonfoil,
            ), // CMM 286
            (FinishIntent::Foil, &["paper"], &["nonfoil"], &[], Nonfoil), // LEG 276
            (FinishIntent::Etched, &["paper"], &["etched"], &[], Etched), // CMM 612
            (FinishIntent::Foil, &["paper"], &["etched"], &[], Etched),   // CMM 612
            (
                FinishIntent::Foil,
                &["paper"],
                &["foil"],
                &["surgefoil"],
                Foil(Surge),
            ), // FIN 547
            (
                FinishIntent::Surge,
                &["paper"],
                &["nonfoil", "foil"],
                &[],
                Foil(Standard),
            ), // FIN 243
            (
                FinishIntent::Foil,
                &[],
                &["foil"],
                &["fracturefoil"],
                Nonfoil,
            ),
            (
                FinishIntent::Foil,
                &["paper"],
                &["nonfoil"],
                &["fracturefoil"],
                Nonfoil,
            ),
            (
                FinishIntent::Etched,
                &["paper"],
                &["foil"],
                &["fracturefoil"],
                Foil(FoilTreatment::Fracture),
            ),
            (FinishIntent::Foil, &["unknown"], &["foil"], &[], Nonfoil),
            (FinishIntent::Foil, &["paper"], &[], &[], Nonfoil),
            (FinishIntent::Foil, &["paper"], &["unknown"], &[], Nonfoil),
            (
                FinishIntent::Foil,
                &["paper"],
                &["unknown", "foil"],
                &[],
                Foil(Standard),
            ),
        ] {
            let strings =
                |values: &[&str]| Some(values.iter().map(|value| (*value).to_owned()).collect());
            let input = FinishResolutionInput {
                intent: Some(intent),
                games: strings(games),
                finishes: strings(finishes),
                promo_types: strings(promo_types),
                set_code: None,
                frame: None,
            };
            assert_eq!(input.resolve(), expected, "{input:?}");
        }
    }

    #[test]
    fn finish_fallback_prefers_classified_foil_to_etched_without_nonfoil() {
        let foil = CardFinish::Foil(FoilTreatment::Surge);
        assert_eq!(
            fallback_finish([CardFinish::Etched, foil].into_iter()),
            foil
        );
    }

    fn entry(name: &str, set_code: &str, collector_number: &str) -> DeckPrinting {
        DeckPrinting {
            section: DeckSection::MainDeck,
            name: name.to_string(),
            count: 1,
            printing: CardPrinting::owner(set_code, collector_number),
        }
    }

    /// P2-V2: the entry cap on typed values.
    #[test]
    fn bounds_refuse_more_than_the_cap_of_entries() {
        let at_cap = vec![entry("Plains", "M21", "1"); MAX_DECK_PRINTING_ENTRIES];
        assert_eq!(
            validate_deck_printings_bounds("x.printings", &at_cap),
            Ok(())
        );
        let over = vec![entry("Plains", "M21", "1"); MAX_DECK_PRINTING_ENTRIES + 1];
        assert_eq!(
            validate_deck_printings_bounds("x.printings", &over),
            Err("x.printings must contain at most 2048 entries".to_string())
        );
    }

    /// P2-V2: byte caps on each of the three strings, at and one past the cap.
    #[test]
    fn bounds_refuse_oversized_strings_by_bytes() {
        let name_at = "a".repeat(MAX_DECK_CARD_NAME_LEN);
        let code_at = "s".repeat(MAX_PRINTING_SET_CODE_LEN);
        let number_at = "1".repeat(MAX_PRINTING_COLLECTOR_NUMBER_LEN);
        assert_eq!(
            validate_deck_printings_bounds("x.printings", &[entry(&name_at, &code_at, &number_at)]),
            Ok(())
        );

        let long_name = "a".repeat(MAX_DECK_CARD_NAME_LEN + 1);
        assert_eq!(
            validate_deck_printings_bounds("x.printings", &[entry(&long_name, "M21", "1")]),
            Err("x.printings[0].name must be at most 256 bytes".to_string())
        );
        let long_code = "s".repeat(MAX_PRINTING_SET_CODE_LEN + 1);
        assert_eq!(
            validate_deck_printings_bounds(
                "x.printings",
                &[
                    entry("Plains", "M21", "1"),
                    entry("Plains", &long_code, "1")
                ]
            ),
            Err("x.printings[1].printing.set_code must be at most 32 bytes".to_string())
        );
        let long_number = "1".repeat(MAX_PRINTING_COLLECTOR_NUMBER_LEN + 1);
        assert_eq!(
            validate_deck_printings_bounds("x.printings", &[entry("Plains", "M21", &long_number)]),
            Err("x.printings[0].printing.collector_number must be at most 32 bytes".to_string())
        );

        // Bytes, not chars: 128 two-byte characters sit at the name cap, 129 are over.
        let multibyte_at = "é".repeat(MAX_DECK_CARD_NAME_LEN / 2);
        assert_eq!(multibyte_at.len(), MAX_DECK_CARD_NAME_LEN);
        assert_eq!(
            validate_deck_printings_bounds("x.printings", &[entry(&multibyte_at, "M21", "1")]),
            Ok(())
        );
        let multibyte_over = "é".repeat(MAX_DECK_CARD_NAME_LEN / 2 + 1);
        assert!(validate_deck_printings_bounds(
            "x.printings",
            &[entry(&multibyte_over, "M21", "1")]
        )
        .is_err());
    }

    #[test]
    fn finish_bounds_cover_both_wire_forms_and_count_compact_json() {
        fn rows(finish: &Value, positional: bool) -> Vec<DeckPrinting> {
            let mut deck = serde_json::json!({
                "main_deck": ["Forest"],
                "printings": [{
                    "section": "main_deck", "name": "Forest", "count": 1,
                    "printing": {"set_code": "m21", "collector_number": "272", "finish": finish}
                }]
            });
            if positional {
                deck["printings"][0] =
                    serde_json::json!(["main_deck", "Forest", 1, ["m21", "272", finish]]);
            }
            let deck: crate::game::deck_loading::PlayerDeckList =
                serde_json::from_value(deck).expect("decode supported sidecar shape");
            assert_eq!(deck.printings.len(), 1);
            assert_eq!(deck.printings[0].printing.finish.as_ref(), Some(finish));
            deck.printings
        }

        fn nested(depth: usize) -> Value {
            (0..depth).fold(Value::Null, |child, level| {
                if level % 2 == 0 {
                    serde_json::json!([child])
                } else {
                    serde_json::json!({"a": child})
                }
            })
        }

        let cases = [
            (Value::String("a".repeat(254)), true),
            (Value::String("a".repeat(255)), false),
            (Value::String("é".repeat(127)), true),
            (Value::String("é".repeat(128)), false),
            (Value::String("\"".repeat(127)), true),
            (Value::String("\"".repeat(128)), false),
            (serde_json::json!({ "\"".repeat(125): 0 }), true),
            (serde_json::json!({ "\"".repeat(126): 0 }), false),
            (nested(8), true),
            (nested(9), false),
            (Value::Array(vec![Value::Null; 256]), false),
            (Value::Null, true),
        ];
        for positional in [false, true] {
            for (finish, accepted) in &cases {
                let verdict =
                    validate_deck_printings_bounds("deck.printings", &rows(finish, positional));
                if *accepted {
                    verdict.expect("finish fits the bounds");
                } else {
                    assert!(verdict
                        .unwrap_err()
                        .starts_with("deck.printings[0].printing.finish "));
                }
            }
            let mut malformed = rows(&serde_json::json!({"foil": 7}), positional);
            validate_deck_printings_bounds("deck.printings", &malformed).unwrap();
            admit_validated_deck_printings(&mut malformed);
            assert_eq!(malformed[0].printing.finish, None);
        }
    }

    /// P2-V2 / R1: validity-only problems are never refused by the resource bound.
    #[test]
    fn bounds_admit_invalid_but_in_bounds_annotations() {
        let mut unknown_section = entry("Plains", "M21", "1");
        unknown_section.section = DeckSection::Unknown;
        let mut zero_count = entry("Plains", "M21", "1");
        zero_count.count = 0;
        let annotations = [
            entry("", "", ""),
            entry("Bad\nName", "M\u{0}21", "1\t"),
            entry("No Such Card Anywhere", "ZZZ", "999"),
            unknown_section,
            zero_count,
        ];
        assert_eq!(
            validate_deck_printings_bounds("x.printings", &annotations),
            Ok(())
        );
    }
}
