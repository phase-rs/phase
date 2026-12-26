//! Prepares one MTGJSON card face as Oracle-parser input and parses it. The card-data export,
//! the test scenario harness and `parse-card` all go through here.

use crate::mtgjson::AtomicCard;
use crate::parser::oracle::{parse_oracle_text, ParsedAbilities};
use crate::parser::oracle_util::{apply_bracket_mode, BracketMode};
use crate::types::card::CleaveVariant;

/// Exact primary Oracle-parser input prepared by the production face builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OracleParserInput {
    pub oracle_text: String,
    pub card_name: String,
    pub keyword_names: Vec<String>,
    pub types: Vec<String>,
    pub subtypes: Vec<String>,
    pub has_cleave_variant: bool,
    cleave_oracle_text: Option<String>,
}

impl OracleParserInput {
    /// Parse the prepared text, and the bracket-removed text when the face has Cleave. Both
    /// parses are complete, so diagnostics can read all of the second one. A card face stores
    /// only its `CleaveVariant`.
    pub fn parse(&self) -> (ParsedAbilities, Option<ParsedAbilities>) {
        parse_prepared_oracle_text(
            &self.oracle_text,
            self.cleave_oracle_text.as_deref(),
            &self.card_name,
            &self.keyword_names,
            &self.types,
            &self.subtypes,
        )
    }
}

impl From<ParsedAbilities> for CleaveVariant {
    fn from(parsed: ParsedAbilities) -> Self {
        Self {
            abilities: parsed.abilities,
            triggers: parsed.triggers,
            static_abilities: parsed.statics,
            replacements: parsed.replacements,
        }
    }
}

/// Prepare the single primary parse performed by `build_oracle_face_inner`.
pub fn prepare_oracle_parser_input(
    mtgjson: &AtomicCard,
    skip_mtgjson_keywords: bool,
) -> OracleParserInput {
    let mtgjson_keyword_names = mtgjson
        .keywords
        .as_ref()
        .map(|keywords| {
            keywords
                .iter()
                .map(|keyword| keyword.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let keyword_names = if skip_mtgjson_keywords {
        vec!["__force_keyword_extract__".to_string()]
    } else {
        mtgjson_keyword_names
    };
    let raw_oracle_text = mtgjson.text.as_deref().unwrap_or("");
    let (oracle_text, cleave_text) = prepare_cleave_oracle_text(raw_oracle_text, &keyword_names);
    OracleParserInput {
        oracle_text,
        card_name: mtgjson
            .face_name
            .as_deref()
            .unwrap_or(&mtgjson.name)
            .to_string(),
        keyword_names,
        types: mtgjson.types.clone(),
        subtypes: mtgjson.subtypes.clone(),
        has_cleave_variant: cleave_text.is_some(),
        cleave_oracle_text: cleave_text,
    }
}

/// CR 702.148a-b + CR 612: Cleave removes bracketed rules text as a text-changing effect.
fn prepare_cleave_oracle_text(
    raw_oracle_text: &str,
    keyword_names: &[String],
) -> (String, Option<String>) {
    if keyword_names.iter().any(|name| name == "cleave") {
        (
            apply_bracket_mode(raw_oracle_text, BracketMode::KeepContent),
            Some(apply_bracket_mode(raw_oracle_text, BracketMode::RemoveSpan)),
        )
    } else {
        (raw_oracle_text.to_string(), None)
    }
}

/// CR 702.148a-b + CR 612: Parse a face's Oracle text under Cleave's
/// text-changing semantics, returning the printed-cost parse and (when the face
/// has Cleave) the bracket-removed cleave variant.
///
/// `prepare_cleave_oracle_text` and `parse_prepared_oracle_text` are the single
/// authority for the cleave bracket prep. The real card-data build pipeline
/// (`build_oracle_face_inner`) reaches them through `prepare_oracle_parser_input`
/// and `OracleParserInput::parse`, and the test scenario harness
/// (`scenario::build_face_from_oracle`) through this function, so the two cannot
/// silently diverge:
///   * The base parse keeps the bracketed clause but drops the bracket
///     characters (`BracketMode::KeepContent`) so the printed-cost spell parses
///     correctly. For non-cleave faces the strip is a no-op (the text never
///     enters the strip), preserving every other parse — and the strip is GATED
///     on the face having Cleave so the ~362 planeswalkers using `[+N]`/`[−N]`
///     loyalty brackets are never corrupted.
///   * When the face has Cleave, a SECOND parse over the bracket-removed text
///     (`BracketMode::RemoveSpan`) is stashed in the returned `CleaveVariant`.
///     The casting flow swaps this onto the stack object when the spell is cast
///     for its cleave cost. This is a leaf parse — never re-projected, so there
///     is no cleave recursion.
pub fn parse_oracle_with_cleave_brackets(
    raw_oracle_text: &str,
    card_name: &str,
    keyword_names: &[String],
    types: &[String],
    subtypes: &[String],
) -> (ParsedAbilities, Option<CleaveVariant>) {
    let (base_oracle_text, cleave_text) =
        prepare_cleave_oracle_text(raw_oracle_text, keyword_names);
    let (parsed, cleave_parsed) = parse_prepared_oracle_text(
        &base_oracle_text,
        cleave_text.as_deref(),
        card_name,
        keyword_names,
        types,
        subtypes,
    );
    (parsed, cleave_parsed.map(CleaveVariant::from))
}

fn parse_prepared_oracle_text(
    base_oracle_text: &str,
    cleave_text: Option<&str>,
    card_name: &str,
    keyword_names: &[String],
    types: &[String],
    subtypes: &[String],
) -> (ParsedAbilities, Option<ParsedAbilities>) {
    let parse = |text: &str| parse_oracle_text(text, card_name, keyword_names, types, subtypes);
    (parse(base_oracle_text), cleave_text.map(parse))
}
