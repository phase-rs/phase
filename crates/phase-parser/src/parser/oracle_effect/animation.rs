use std::str::FromStr;

use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_till, take_until};
use nom::character::complete::{multispace0, multispace1, satisfy};
use nom::combinator::{eof, opt, peek, recognize, value};
use nom::multi::{many0, separated_list1};
use nom::sequence::{pair, preceded, terminated};
use nom::Parser;

use super::super::oracle_nom::error::{oracle_err, OracleError, OracleResult};
use super::super::oracle_nom::primitives as nom_primitives;
use super::super::oracle_nom::quantity as nom_quantity;
use super::super::oracle_static::{is_all_creature_types_phrase, split_type_retention_clause};
use super::super::oracle_util::{parse_count_expr_combinator, split_around};
use super::token::{
    map_token_keyword, push_unique_string, split_token_keyword_list, title_case_word,
};
use crate::parser::oracle_ir::ast::*;
use crate::parser::oracle_ir::context::ParseContext;
use crate::parser::oracle_nom::bridge::nom_on_lower;
use crate::types::ability::{ContinuousModification, PtValue, QuantityExpr, QuantityRef};
use crate::types::card_type::{noncreature_subtype_set, CoreType, Supertype};
#[cfg(test)]
use crate::types::keywords::Keyword;
use crate::types::mana::ManaColor;

pub(crate) fn parse_animation_spec(text: &str, _ctx: &mut ParseContext) -> Option<AnimationSpec> {
    let lower = text.to_lowercase();
    if lower.contains(" copy of ")
        || lower.contains(" of your choice")
        || lower.contains(" all activated abilities ")
        || lower.contains(" loses all other card types ")
        || lower.contains(" all colors")
    {
        return None;
    }

    let mut spec = AnimationSpec::default();
    let mut rest = text.trim().trim_end_matches('.');

    // Check for ability-loss suffixes using pre-lowered text
    let rest_lower = rest.to_lowercase();
    for suffix in [
        " and loses all other abilities",
        " and it loses all other abilities",
        " and loses all abilities",
    ] {
        if rest_lower.ends_with(suffix) {
            let end = rest.len() - suffix.len();
            rest = rest[..end].trim_end_matches(',').trim();
            spec.remove_all_abilities = true;
            break;
        }
    }

    if let Some(stripped) = rest.strip_prefix("a ") {
        rest = stripped;
    } else if let Some(stripped) = rest.strip_prefix("an ") {
        rest = stripped;
    }

    let (leading_supertypes, after_supertypes) = strip_animation_supertypes(rest);
    spec.supertypes = leading_supertypes;
    rest = after_supertypes;

    // CR 107.3c + CR 107.3i: an explicit binder defines the same X for both
    // P/T slots. Interpret the complete quantity expression before considering
    // the announced-X fallback (Sage of the Maze, Obuun, Cactus Preserve).
    if let Some((before_where, _, after_where)) = nom_primitives::scan_preceded(rest, |input| {
        terminated(
            tag_no_case::<_, _, OracleError<'_>>("where x is"),
            alt((multispace1, eof)),
        )
        .parse(input)
    }) {
        // Trim whitespace before the comma so it cannot leak into keywords.
        let before_where = before_where.trim().trim_end_matches(',').trim();
        let after_where = after_where.trim();
        if after_where.is_empty() {
            return None;
        }
        let after_where_lower = after_where.to_lowercase();
        rest = parse_cost_x_become_pt_prefix(before_where).unwrap_or(before_where);

        let dynamic_qty = super::lower::parse_where_x_quantity_expression(&after_where_lower)?;
        spec.dynamic_power = Some(dynamic_qty.clone());
        spec.dynamic_toughness = Some(dynamic_qty);
    }

    if let Some((power, toughness, after_pt)) = parse_fixed_become_pt_prefix(rest) {
        spec.power = Some(power);
        spec.toughness = Some(toughness);
        rest = after_pt;
    } else if spec.dynamic_power.is_none() && spec.dynamic_toughness.is_none() {
        // Only apply X-cost activation path if dynamic P/T wasn't already set by
        // "where X is" pattern detection above. This prevents CostXPaid from
        // overwriting SourcePower for patterns like "X/X where X is ~'s power".
        if let Some(after_pt) = parse_cost_x_become_pt_prefix(rest) {
            // CR 107.3 + CR 107.3a: "{X}{G}: ~ becomes an X/X creature" — P/T resolves
            // to the X paid for the activation cost. Maps Variable("X")/Variable("X") to
            // CostXPaid so the animate effect reads cost_x_paid at resolution (not Variable
            // which only resolves while the spell/ability is on the stack).
            let cost_x = QuantityExpr::Ref {
                qty: QuantityRef::CostXPaid,
            };
            spec.dynamic_power = Some(cost_x.clone());
            spec.dynamic_toughness = Some(cost_x);
            rest = after_pt;
        }
    }

    if let Some((descriptor, power, toughness, grants)) = split_animation_base_pt_clause(rest) {
        spec.power = Some(power);
        spec.toughness = Some(toughness);
        spec.grants.extend(grants);
        rest = descriptor;
    }

    if spec.dynamic_power.is_none() && spec.dynamic_toughness.is_none() {
        // Only apply split_animation_dynamic_pt_clause if dynamic P/T wasn't already
        // set by "where X is" pattern detection above. This prevents overwriting
        // SourcePower with other quantity references.
        if let Some((descriptor, value)) = split_animation_dynamic_pt_clause(rest) {
            spec.dynamic_power = Some(value.clone());
            spec.dynamic_toughness = Some(value);
            rest = descriptor;
        }
    }

    let (descriptor, grants) = split_animation_keyword_clause(rest);
    spec.grants.extend(grants);
    rest = descriptor;

    if let Some((colors, after_colors)) = parse_animation_color_prefix(rest) {
        spec.colors = Some(colors);
        rest = after_colors;
    }

    // Read the statement from the whole text: a retention clause can sit in a
    // part that the steps above cut off the descriptor.
    spec.card_types = card_type_statement(text, rest);

    let (parsed_supertypes, types) = parse_animation_type_parts(
        rest,
        spec.power.is_some()
            || spec.toughness.is_some()
            || spec.dynamic_power.is_some()
            || spec.dynamic_toughness.is_some(),
    );
    for supertype in parsed_supertypes {
        if !spec.supertypes.contains(&supertype) {
            spec.supertypes.push(supertype);
        }
    }
    spec.types = types;

    if spec.power.is_none()
        && spec.toughness.is_none()
        && spec.dynamic_power.is_none()
        && spec.dynamic_toughness.is_none()
        && spec.colors.is_none()
        && spec.grants.is_empty()
        && spec.types.is_empty()
        && spec.supertypes.is_empty()
        && !spec.remove_all_abilities
    {
        None
    } else {
        Some(spec)
    }
}

/// CR 205.1a + CR 205.1b: whether the animation replaces the permanent's card
/// types or adds to them. Only card types written in `descriptor` count, so a
/// `Creature` inferred from a P/T states nothing. Quoted abilities in `text`
/// are granted text and are not read.
fn card_type_statement(text: &str, descriptor: &str) -> CardTypeStatement {
    let written: Vec<CoreType> = parse_animation_type_parts(descriptor, false)
        .1
        .iter()
        .filter_map(|name| CoreType::from_str(name).ok())
        .collect();
    if written.is_empty() {
        return CardTypeStatement::Unstated;
    }

    let lower = text.to_lowercase();
    let own_text = nom_primitives::mask_double_quoted_spans_preserving_len(&lower);
    // CR 205.1b: an "artifact creature" keeps its prior card types.
    let artifact_creature =
        written.contains(&CoreType::Artifact) && written.contains(&CoreType::Creature);
    if artifact_creature
        || has_in_addition_to_other_types(&own_text)
        || split_type_retention_clause(&own_text).is_some()
    {
        CardTypeStatement::Retained
    } else {
        CardTypeStatement::Replaced
    }
}

/// CR 205.4a: Peel leading supertype words before P/T/color/type parsing so
/// "becomes a legendary 4/4 …" (Sarkhan, the Dragonspeaker) does not stall at
/// `legendary` and fall through to keyword-only partial parses.
fn strip_animation_supertypes(mut text: &str) -> (Vec<Supertype>, &str) {
    let mut supertypes = Vec::new();
    loop {
        let trimmed = text.trim_start();
        let trimmed_lower = trimmed.to_lowercase();
        let Some((supertype, stripped)) = nom_on_lower(trimmed, &trimmed_lower, |i| {
            alt((
                value(Supertype::Legendary, tag("legendary ")),
                value(Supertype::Snow, tag("snow ")),
                value(Supertype::Basic, tag("basic ")),
            ))
            .parse(i)
        }) else {
            return (supertypes, trimmed);
        };
        if !supertypes.contains(&supertype) {
            supertypes.push(supertype);
        }
        text = stripped;
    }
}

pub(crate) fn animation_modifications(
    spec: &AnimationSpec,
) -> Vec<crate::types::ability::ContinuousModification> {
    use crate::types::ability::ContinuousModification;
    use crate::types::card_type::CoreType;

    let mut modifications = Vec::new();

    if let Some(power) = spec.power {
        modifications.push(ContinuousModification::SetPower { value: power });
    }
    if let Some(toughness) = spec.toughness {
        modifications.push(ContinuousModification::SetToughness { value: toughness });
    }
    if let Some(value) = &spec.dynamic_power {
        modifications.push(ContinuousModification::SetPowerDynamic {
            value: value.clone(),
        });
    }
    if let Some(value) = &spec.dynamic_toughness {
        modifications.push(ContinuousModification::SetToughnessDynamic {
            value: value.clone(),
        });
    }
    if let Some(colors) = &spec.colors {
        modifications.push(ContinuousModification::SetColor {
            colors: colors.clone(),
        });
    }
    if spec.remove_all_abilities {
        modifications.push(ContinuousModification::RemoveAllAbilities);
    }
    for supertype in &spec.supertypes {
        modifications.push(ContinuousModification::AddSupertype {
            supertype: *supertype,
        });
    }
    let (type_grants, ability_grants): (Vec<_>, Vec<_>) =
        spec.grants.iter().partition(|grant| grant.is_type_change());
    modifications.extend(ability_grants.into_iter().map(AnimationGrant::modification));
    for type_name in &spec.types {
        if let Ok(core_type) = CoreType::from_str(type_name) {
            modifications.push(ContinuousModification::AddType { core_type });
        } else {
            modifications.push(ContinuousModification::AddSubtype {
                subtype: type_name.clone(),
            });
        }
    }
    // CR 205.3d: an object can't gain a subtype that doesn't correspond to one
    // of its types, so a creature-type grant follows the `AddType Creature` it
    // needs. The resolved effect receives one timestamp (CR 613.7b), and the
    // engine applies that effect's modifications in vector order.
    modifications.extend(type_grants.into_iter().map(AnimationGrant::modification));

    modifications
}

/// The core types granted additively (`AddType`), in written order.
pub(in crate::parser) fn added_card_types(
    modifications: &[ContinuousModification],
) -> impl Iterator<Item = CoreType> + '_ {
    modifications.iter().filter_map(|modification| {
        if let ContinuousModification::AddType { core_type } = modification {
            Some(*core_type)
        } else {
            None
        }
    })
}

/// CR 205.1a: Set the named card types by collapsing the additive grants.
/// The insertion index is measured after the grants are removed.
pub(in crate::parser) fn replace_added_card_types(
    mut modifications: Vec<ContinuousModification>,
    insertion_index: usize,
) -> Vec<ContinuousModification> {
    let core_types = added_card_types(&modifications).collect();
    modifications
        .retain(|modification| !matches!(modification, ContinuousModification::AddType { .. }));
    modifications.insert(
        insertion_index,
        ContinuousModification::SetCardTypes { core_types },
    );
    modifications
}

/// CR 205.1b: the inverse of [`replace_added_card_types`], for a retention
/// stated after the animation, or an as-enters choice (CR 613.2a). Each set card type becomes an additive grant in
/// the same position. Only card types are restored: prior creature types are
/// still dropped.
pub(in crate::parser) fn restore_added_card_types(modifications: &mut Vec<ContinuousModification>) {
    *modifications = std::mem::take(modifications)
        .into_iter()
        .flat_map(|modification| match modification {
            ContinuousModification::SetCardTypes { core_types } => core_types
                .into_iter()
                .map(|core_type| ContinuousModification::AddType { core_type })
                .collect(),
            other => vec![other],
        })
        .collect();
}

/// CR 205.1a + CR 613.1d (Layer 4): Build the layer-4 modifications for a
/// "[subject] becomes a [type]" animation, applying SUBTYPE **replacement** (not
/// addition) unless the effect is "in addition to its other types".
///
/// `animation_modifications` is the purely-additive base (the CR 205.1b
/// "in addition" reading). When `is_additive` is false, CR 205.1a applies: a
/// granted subtype replaces the existing subtypes from the same set — so a
/// creature that "becomes a Frog" ends up with subtypes exactly `[Frog]` rather
/// than retaining its prior creature types (Human, Soldier, …). This injects a
/// `RemoveAllSubtypes` for each affected subtype set before its first
/// `AddSubtype`.
///
/// CR 205.1a: When the animation's text names a card type and retains nothing
/// (`CardTypeStatement::Replaced`), the named types replace the permanent's card
/// types. An unwritten or retained card type uses `AddType`.
pub(crate) fn animation_modifications_with_replacement(
    spec: &AnimationSpec,
    is_additive: bool,
) -> Vec<crate::types::ability::ContinuousModification> {
    use crate::types::card_type::SubtypeSet;

    let base = animation_modifications(spec);
    if is_additive {
        return base;
    }

    let replaces_card_types = spec.card_types == CardTypeStatement::Replaced;

    let mut out = Vec::with_capacity(base.len() + 1);
    let mut removed_sets: Vec<SubtypeSet> = Vec::new();
    for modification in base {
        // CR 205.1a: a granted subtype replaces existing subtypes from its set —
        // inject `RemoveAllSubtypes` once per affected set before the AddSubtype.
        if let ContinuousModification::AddSubtype { subtype } = &modification {
            let set = noncreature_subtype_set(subtype).unwrap_or(SubtypeSet::Creature);
            if !removed_sets.contains(&set) {
                out.push(ContinuousModification::RemoveAllSubtypes { set });
                removed_sets.push(set);
            }
        }
        out.push(modification);
    }
    let first_type_slot = out
        .iter()
        .position(|modification| matches!(modification, ContinuousModification::AddType { .. }));
    match first_type_slot {
        Some(index) if replaces_card_types => replace_added_card_types(out, index),
        _ => out,
    }
}

/// Parse a color word prefix from animation text, handling "colorless" and
/// the five MTG colors.
///
/// Delegates color word recognition to `nom_primitives::parse_color` for the
/// five named colors, with manual handling for "colorless" (no `ManaColor`).
fn parse_animation_color_prefix(text: &str) -> Option<(Vec<ManaColor>, &str)> {
    let mut rest = text.trim_start();
    let mut saw_color = false;
    let mut colors = Vec::new();

    loop {
        if let Some(stripped) = strip_prefix_word(rest, "colorless") {
            saw_color = true;
            rest = stripped;
        } else {
            // Delegate the five named colors to nom combinator
            let lower = rest.to_lowercase();
            if let Ok((rest_lower, color)) = nom_primitives::parse_color.parse(&lower) {
                let consumed = lower.len() - rest_lower.len();
                let after = &rest[consumed..];
                // Word boundary: color word must be followed by whitespace or end
                if after.is_empty() || after.starts_with(char::is_whitespace) {
                    saw_color = true;
                    colors.push(color);
                    rest = after.trim_start();
                } else {
                    break;
                }
            } else {
                break;
            }
        }

        if let Some(stripped) = rest.strip_prefix("and ") {
            rest = stripped;
            continue;
        }
        break;
    }

    saw_color.then_some((colors, rest.trim_start()))
}

fn strip_prefix_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(word)?;
    if rest.is_empty() {
        Some(rest)
    } else if rest.starts_with(' ') {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// `pub(crate)` so the additive-type leaf in `oracle_static/type_change.rs`
/// (`parse_additive_type_clause_modifications`) can share this exact "leading
/// fixed `N/M`" test rather than reimplementing it. That leaf keys its
/// animation-parsing route on this prefix precisely because the *trailing*
/// "base power and toughness N/M" form must keep the older word-split route —
/// see the double-emit guard documented there.
pub(crate) fn parse_fixed_become_pt_prefix(text: &str) -> Option<(i32, i32, &str)> {
    let (rest, (power, toughness)) = nom_primitives::parse_pt_value.parse(text).ok()?;
    match (power, toughness) {
        (
            crate::types::ability::PtValue::Fixed(power),
            crate::types::ability::PtValue::Fixed(toughness),
        ) => Some((power, toughness, rest.trim_start())),
        _ => None,
    }
}

/// CR 107.3 + CR 107.3a: Recognize "X/X" at the start of a "becomes" descriptor
/// and map it to the CostXPaid dynamic quantity (the X paid in the activation cost).
///
/// Returns the remainder after the "X/X" token when both power and toughness
/// are `Variable("X")`. Returns `None` for `*/*`, fixed P/T, or asymmetric X
/// (e.g. "X/1" — not yet supported in this path, falls through to other parsers).
///
/// This enables X-cost creature-land animate abilities like "{X}{G}: Until end
/// of turn, ~ becomes an X/X green Hydra creature" (Lair of the Hydra) to
/// produce SetPowerDynamic + SetToughnessDynamic modifications keyed to
/// CostXPaid.
fn parse_cost_x_become_pt_prefix(text: &str) -> Option<&str> {
    let (rest, (power, toughness)) = nom_primitives::parse_pt_value.parse(text).ok()?;
    match (power, toughness) {
        (PtValue::Variable(ref p), PtValue::Variable(ref t))
            if p.eq_ignore_ascii_case("x") && t.eq_ignore_ascii_case("x") =>
        {
            Some(rest.trim_start())
        }
        _ => None,
    }
}

/// CR 613.1d/f/g: animation clauses can simultaneously change types, grant
/// keyword abilities, and set base P/T. Keep those written components together
/// so later lowering emits Layer 4, Layer 6, and Layer 7 modifications.
fn split_animation_base_pt_clause(text: &str) -> Option<(&str, i32, i32, Vec<AnimationGrant>)> {
    let lower = text.to_lowercase();
    let (_, (descriptor_lower, power, toughness, grants)) =
        parse_animation_base_pt_clause(&lower).ok()?;
    let descriptor = text[..descriptor_lower.len()].trim_end_matches(',').trim();
    Some((descriptor, power, toughness, grants))
}

fn parse_animation_base_pt_clause(
    input: &str,
) -> OracleResult<'_, (&str, i32, i32, Vec<AnimationGrant>)> {
    let (rest, descriptor) = take_until(" with base power and toughness ").parse(input)?;
    let (rest, _) = tag(" with base power and toughness ").parse(rest)?;
    let (rest, (power, toughness)) = nom_primitives::parse_pt_value.parse(rest)?;
    let (power, toughness) = match (power, toughness) {
        (PtValue::Fixed(power), PtValue::Fixed(toughness)) => (power, toughness),
        _ => return Err(oracle_err(rest)),
    };
    let (rest, grants) = opt(parse_base_pt_trailing_grants).parse(rest)?;
    Ok((
        rest,
        (descriptor, power, toughness, grants.unwrap_or_default()),
    ))
}

fn parse_base_pt_trailing_keyword_intro(input: &str) -> OracleResult<'_, ()> {
    let (rest, _) = multispace0(input)?;
    let (rest, _) = alt((tag(", and "), tag(", "), tag("and "))).parse(rest)?;
    let (rest, _) = opt(alt((
        tag("has "),
        tag("have "),
        tag("gains "),
        tag("gain "),
    )))
    .parse(rest)?;
    Ok((rest, ()))
}

fn parse_base_pt_trailing_grants(input: &str) -> OracleResult<'_, Vec<AnimationGrant>> {
    let (rest, _) = parse_base_pt_trailing_keyword_intro(input)?;
    let (rest, raw_clause) = take_till(|c| c == '"' || c == '.').parse(rest)?;
    let grants = split_token_keyword_list(raw_clause.trim())
        .into_iter()
        .filter_map(classify_animation_grant)
        .collect();
    Ok((rest, grants))
}

/// The words that introduce a power and toughness read from a quantity.
fn parse_dynamic_pt_intro(input: &str) -> OracleResult<'_, &str> {
    alt((
        tag("power and toughness each equal to "),
        tag("power and toughness are each equal to "),
        tag("base power and base toughness each equal to "),
        tag("base power and base toughness are each equal to "),
        tag("base power and toughness each equal to "),
        tag("base power and toughness are each equal to "),
    ))
    .parse(input)
}

fn parse_dynamic_pt_clause(input: &str) -> OracleResult<'_, (&str, QuantityExpr)> {
    let (rest, descriptor) = alt((take_until(" with "), take_until(" and has "))).parse(input)?;
    let (rest, _) = alt((tag(" with "), tag(" and has "))).parse(rest)?;
    let (rest, _) = parse_dynamic_pt_intro(rest)?;
    let (rest, qty) = alt((
        nom::combinator::map(nom_quantity::parse_quantity_ref, |qty| QuantityExpr::Ref {
            qty,
        }),
        parse_count_expr_combinator,
    ))
    .parse(rest)?;
    let (rest, _) = opt(tag(".")).parse(rest)?;
    let (rest, _) = eof.parse(rest)?;
    Ok((rest, (descriptor, qty)))
}

fn split_animation_dynamic_pt_clause(text: &str) -> Option<(&str, QuantityExpr)> {
    let lower = text.to_lowercase();
    let (_, (descriptor_lower, value)) = parse_dynamic_pt_clause(lower.as_str()).ok()?;
    let descriptor = text[..descriptor_lower.len()].trim_end_matches(',').trim();
    Some((descriptor, value))
}

/// Classification of a single token within a "becomes [type expression]" noun
/// phrase. Encodes the full design space so callers can't conflate core types
/// (emitted as `AddType`) with subtypes (emitted as `AddSubtype`) or supertypes
/// (emitted as `AddSupertype`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum AnimationTypeToken {
    /// CR 205.2a core type — maps to `ContinuousModification::AddType`.
    CoreType(&'static str),
    /// CR 205.3 subtype — maps to `ContinuousModification::AddSubtype`.
    Subtype(String),
    /// CR 205.4 supertype — maps to `ContinuousModification::AddSupertype`.
    Supertype(Supertype),
}

/// Zero-width word-boundary check: next char must be non-alphabetic (whitespace,
/// punctuation, or end-of-input). Mirrors the pattern used by `parse_article_number`
/// and `parse_keyword_name` to prevent "land" from swallowing "landwalk".
fn alpha_word_boundary(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        peek(alt((
            nom::combinator::eof,
            recognize(satisfy(|c: char| !c.is_ascii_alphabetic())),
        ))),
    )
    .parse(input)
}

/// Parse a CR 205.2a core type keyword (case-insensitive, word-boundary terminated).
fn parse_animation_core_type(input: &str) -> OracleResult<'_, AnimationTypeToken> {
    let (rest, core) = alt((
        value("Artifact", tag_no_case("artifact")),
        value("Creature", tag_no_case("creature")),
        value("Enchantment", tag_no_case("enchantment")),
        value("Land", tag_no_case("land")),
        value("Planeswalker", tag_no_case("planeswalker")),
    ))
    .parse(input)?;
    // CR 205.2a: accept an optional plural "s" so a plural-subject animation
    // ("All lands are 1/1 creatures that are still lands") recognizes the same
    // core type as the singular "becomes a creature" form. The trailing word
    // boundary still rejects longer words ("landwalk", "creatured").
    let (rest, _) = opt(tag_no_case::<_, _, OracleError<'_>>("s")).parse(rest)?;
    let (rest, _) = alpha_word_boundary(rest)?;
    Ok((rest, AnimationTypeToken::CoreType(core)))
}

/// CR 205.2a: map one whole type word — singular or plural — to its core type,
/// or `None` if the word is not a core type.
///
/// `pub(crate)` so the copy-exception type-list mapper
/// (`become_copy_except.rs::append_color_and_type_modifications`) can share this
/// crate's one plural-tolerant core-type recognizer rather than hand-rolling a
/// suffix strip. `CoreType::from_str` matches the singular literals only, so a
/// plural head word — "they're 3/3 **creatures** in addition to their other
/// types" (Rebuild the City, Astral Dragon) — would otherwise fall through and
/// be emitted as a fabricated `AddSubtype{"Creatures"}` instead of
/// `AddType{Creature}`, leaving the tokens non-creatures.
///
/// The word must be consumed in full: [`parse_animation_core_type`]'s own
/// word boundary already rejects "landwalk" / "creatured", and the emptiness
/// check here rejects a bare prefix match.
pub(crate) fn core_type_from_animation_word(word: &str) -> Option<CoreType> {
    let (rest, token) = parse_animation_core_type(word).ok()?;
    if !rest.is_empty() {
        return None;
    }
    let AnimationTypeToken::CoreType(name) = token else {
        return None;
    };
    CoreType::from_str(name).ok()
}

/// Parse a CR 205.4 supertype keyword (case-insensitive, word-boundary terminated).
fn parse_animation_supertype(input: &str) -> OracleResult<'_, AnimationTypeToken> {
    let (rest, supertype) = alt((
        value(Supertype::Legendary, tag_no_case("legendary")),
        value(Supertype::Basic, tag_no_case("basic")),
        value(Supertype::Snow, tag_no_case("snow")),
        value(Supertype::World, tag_no_case("world")),
        value(Supertype::Ongoing, tag_no_case("ongoing")),
    ))
    .parse(input)?;
    let (rest, _) = alpha_word_boundary(rest)?;
    Ok((rest, AnimationTypeToken::Supertype(supertype)))
}

/// Parse a CR 205.3 subtype: a capitalized proper-noun word of length ≥ 2,
/// optionally hyphenated (`Power-Plant`, `Lhurgoyf`). Rejects single-letter
/// tokens (`X` in "X/X"), lowercase connectives (`and`, `gets`, `gains`,
/// `until`), and mid-word positions (if followed by `/`, `:`, digits, etc.).
fn parse_animation_subtype(input: &str) -> OracleResult<'_, AnimationTypeToken> {
    peek(satisfy(|c: char| c.is_ascii_uppercase())).parse(input)?;
    if let Ok(parsed) = parse_registered_animation_subtype(input) {
        return Ok(parsed);
    }
    let (rest, word) = recognize(pair(
        // First char: capital letter.
        satisfy(|c: char| c.is_ascii_uppercase()),
        // Second char must be alphabetic (no leading-hyphen tokens like "A-B").
        // Subsequent chars may be alphabetic or hyphen (for "Power-Plant").
        pair(
            satisfy(|c: char| c.is_ascii_alphabetic()),
            many0(satisfy(|c: char| c.is_ascii_alphabetic() || c == '-')),
        ),
    ))
    .parse(input)?;
    // Word-boundary: reject follow-ups like `/`, `:`, digits, `{`, `+`, `"` —
    // these indicate we landed mid-P/T-token (`Dragon3/3`) or mid-cost (`B:`).
    let (rest, _) = peek(alt((
        nom::combinator::eof,
        recognize(satisfy(|c: char| {
            c.is_whitespace() || matches!(c, ',' | '.' | ';' | ')' | '!' | '?')
        })),
    )))
    .parse(rest)?;
    Ok((rest, AnimationTypeToken::Subtype(word.to_string())))
}

fn parse_animation_type_token(input: &str) -> OracleResult<'_, AnimationTypeToken> {
    alt((
        parse_animation_core_type,
        parse_animation_supertype,
        parse_animation_subtype,
    ))
    .parse(input)
}

/// Parse a whitespace-separated sequence of type tokens, halting at the first
/// non-type token. Used by [`parse_animation_type_parts`] as the grammar root.
fn parse_animation_type_sequence(input: &str) -> OracleResult<'_, Vec<AnimationTypeToken>> {
    separated_list1(multispace1, parse_animation_type_token).parse(input)
}

/// CR 205.3: Case-insensitive subtype grammar — accepts either a capitalized
/// proper noun (standard form) OR a lowercase alphabetic word (≥ 2 chars,
/// optionally hyphenated). Used only in the "loose" type-sequence parse path
/// which requires the trailing "in addition to its other [creature ]types"
/// structural signal that guarantees the preceding phrase is a type
/// expression (e.g., trigger-effect text that has been pre-lowercased by the
/// oracle_trigger pipeline).
fn parse_animation_subtype_loose(input: &str) -> OracleResult<'_, AnimationTypeToken> {
    if let Ok(parsed) = parse_registered_animation_subtype(input) {
        return Ok(parsed);
    }
    let (rest, word) = recognize(pair(
        satisfy(|c: char| c.is_ascii_alphabetic()),
        pair(
            satisfy(|c: char| c.is_ascii_alphabetic()),
            many0(satisfy(|c: char| c.is_ascii_alphabetic() || c == '-')),
        ),
    ))
    .parse(input)?;
    let (rest, _) = peek(alt((
        nom::combinator::eof,
        recognize(satisfy(|c: char| {
            c.is_whitespace() || matches!(c, ',' | '.' | ';' | ')' | '!' | '?')
        })),
    )))
    .parse(rest)?;
    Ok((rest, AnimationTypeToken::Subtype(word.to_string())))
}

/// CR 205.3: registered subtype words identify subtypes.
/// Plural canonicalization is a parser convention, not a rules equivalence.
/// Retain this grammar's punctuation boundary even when the registry accepts
/// a broader word boundary, and consume multiword subtypes as one token.
fn parse_registered_animation_subtype(input: &str) -> OracleResult<'_, AnimationTypeToken> {
    let Some((canonical, consumed)) = super::super::oracle_util::parse_subtype(input) else {
        return Err(oracle_err(input));
    };
    let rest = &input[consumed..];
    let (rest, _) = peek(alt((
        eof,
        recognize(satisfy(|c: char| {
            c.is_whitespace() || matches!(c, ',' | '.' | ';' | ')' | '!' | '?')
        })),
    )))
    .parse(rest)?;
    Ok((rest, AnimationTypeToken::Subtype(canonical)))
}

/// Case-insensitive type-token parser: core type / supertype / subtype,
/// accepting lowercase subtypes so pre-lowered trigger-effect text (where the
/// CR 205.3 proper-noun casing has been destroyed upstream) can still be
/// decomposed. Halting words are excluded via the terminator arms in
/// [`parse_animation_type_sequence_loose`].
fn parse_animation_type_token_loose(input: &str) -> OracleResult<'_, AnimationTypeToken> {
    alt((
        parse_animation_core_type,
        parse_animation_supertype,
        parse_animation_subtype_loose,
    ))
    .parse(input)
}

fn parse_animation_type_sequence_loose(input: &str) -> OracleResult<'_, Vec<AnimationTypeToken>> {
    separated_list1(multispace1, parse_animation_type_token_loose).parse(input)
}

/// Run the strict (CR 205.3 capitalized) type-sequence parser; fall back to the
/// case-insensitive `_loose` variant when the input is terminated by an
/// "in addition to {its/their/his/her} other [creature ]types" structural signal. The tail
/// guarantees the preceding phrase is a type expression, so lowercase subtype
/// words are safe to classify. Shared by [`parse_becomes_type_modifications`]
/// and [`parse_animation_type_parts`] so both the static-ability and effect-
/// imperative paths decompose the descriptor identically.
fn try_parse_type_sequence_with_suffix(input: &str) -> Option<Vec<AnimationTypeToken>> {
    // Strict path first — preserves existing behavior when the CR 205.3
    // capitalization is present (native effect text, static abilities). The
    // terminator-halt grammar (capitalized subtype required) naturally stops
    // the sequence at lowercase connective words like "in".
    let suffix_parser = opt(preceded(multispace0, parse_in_addition_other_types_marker));
    if let Ok((_, (tokens, _))) = (parse_animation_type_sequence, suffix_parser).parse(input) {
        return Some(tokens);
    }

    // Loose fallback: only fires when the trailing "in addition to its other
    // [creature ]types" marker is present, which structurally guarantees the
    // preceding phrase is a type expression. Because the loose subtype
    // grammar accepts any alphabetic word, we must first split the input on
    // the structural marker so the loose sequence doesn't greedily consume
    // "in addition to its other types" as six subtypes.
    let (prefix, _) = split_in_addition_tail(input)?;
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return None;
    }
    if let Ok((_, tokens)) = parse_animation_type_sequence_loose(prefix) {
        return Some(tokens);
    }

    None
}

/// Split `input` on the " in addition to {its/their/his/her} other
/// [creature ]types" marker, returning the prefix and the matched marker
/// variant. Returns `None` if the marker is absent. Uses `take_until` to
/// locate the marker, then [`parse_in_addition_other_types_marker`] to consume
/// and recognize the variant.
///
/// `pub(crate)` so `try_parse_become_choice` (`oracle_effect/subject.rs`) can
/// share this exact split rather than reimplementing it: the "of your choice"
/// forms (Navigator's Compass) carry the same trailing marker as the fixed-type
/// forms (Possessed Goat) this was built for.
pub(crate) fn split_in_addition_tail(input: &str) -> Option<(&str, &str)> {
    type VE<'a> = OracleError<'a>;
    let (_, prefix) =
        nom::bytes::complete::take_until::<_, _, VE<'_>>(" in addition to ")(input).ok()?;
    let pos = prefix.len();
    let rest = input[pos..].trim_start();
    let (_, matched) = parse_in_addition_other_types_marker(rest).ok()?;
    Some((prefix, matched))
}

/// nom combinator: match the full "in addition to {its/their/his/her} other
/// [creature ]types" marker. The two independent axes — possessive pronoun and
/// type scope (all "types" vs only "creature types") — are composed as a single
/// `alt` and a single `opt`, not enumerated as the 4×2 = 8 `tag` cross product.
/// See `oracle_nom/PATTERNS.md` §8 ("compose, don't enumerate permutations").
/// `recognize` returns the consumed slice, preserving the matched-marker
/// semantics callers rely on. `opt(tag("creature "))` makes the scope axis
/// order-independent — no "longest alternative first" ordering footgun.
fn parse_in_addition_other_types_marker(input: &str) -> OracleResult<'_, &str> {
    recognize((
        tag("in addition to "),
        alt((tag("its"), tag("their"), tag("his"), tag("her"))),
        tag(" other "),
        // CR 105.3 + CR 205.1b: the "in addition" clause can enumerate colors
        // and/or types — "in addition to its other colors and types" (Possessed
        // Goat), "in addition to its other types". `opt(tag("colors and "))`
        // makes the color scope an independent axis (compose, don't enumerate);
        // `opt(tag("creature "))` keeps the type-scope axis order-independent.
        opt(tag("colors and ")),
        opt(tag("creature ")),
        tag("types"),
    ))
    .parse(input)
}

/// nom combinator: locate the marker anywhere in `input`, skipping preceding
/// text. Named rather than inlined into [`has_in_addition_to_other_types`] so
/// lifetime elision binds the parser's borrow to the `input` parameter;
/// inlining the combinator over a local `String` tripped E0597 on the
/// temporary parser's drop.
///
/// `pub(crate)` so the replacement handler (`parse_as_enters_becomes`) and the
/// classifier recognizer (`parse_as_enters_becomes_in_addition`) share the same
/// CR 205.1b/105.3 marker class instead of reimplementing bespoke literal tags.
pub(crate) fn locate_in_addition_other_types_marker(input: &str) -> OracleResult<'_, &str> {
    preceded(
        take_until("in addition to "),
        parse_in_addition_other_types_marker,
    )
    .parse(input)
}

/// CR 105.3: detect the additive-color reading of a "becomes" descriptor —
/// "in addition to its other colors [and types]". When present, the granted
/// color is ADDED to the object's existing colors (CR 105.3 "in addition")
/// rather than replacing them. Used by `build_become_clause` to convert the
/// default `SetColor` (CR 105.3 replacement) into per-color `AddColor`.
pub(crate) fn has_in_addition_to_other_colors(text: &str) -> bool {
    let lower = text.to_lowercase();
    nom_primitives::scan_contains(&lower, "in addition to ")
        && nom_primitives::scan_contains(&lower, "other colors")
}

pub(crate) fn has_in_addition_to_other_types(text: &str) -> bool {
    let lower = text.to_lowercase();
    locate_in_addition_other_types_marker(&lower).is_ok()
}

/// CR 205.1a + CR 205.2 + CR 205.3 + CR 613.1c: Decompose a "becomes a
/// [subtype]* [core-type]+ [in addition to its other types]?" descriptor into
/// a list of typed `ContinuousModification`s.
///
/// Built on the shared `parse_animation_type_sequence` combinator so callers
/// outside the effect-animation path (e.g., static-ability parsing of
/// "target creature ... becomes a Horror enchantment creature in addition to
/// its other types") get the same type-line decomposition: one `AddType` per
/// CR 205.2 core type, one `AddSubtype` per CR 205.3 subtype, and one
/// `AddSupertype` per CR 205.4 supertype.
///
/// The descriptor is the noun phrase *after* the "becomes a"/"becomes an"
/// article and *before* any trailing "in addition to its other types" clause.
/// Input must preserve original casing because the CR 205.3 subtype grammar
/// requires capitalized proper nouns.
pub(crate) fn parse_becomes_type_modifications(
    descriptor: &str,
) -> Vec<crate::types::ability::ContinuousModification> {
    use crate::types::ability::ContinuousModification;
    use crate::types::card_type::CoreType;

    let trimmed = descriptor
        .trim()
        .trim_end_matches('.')
        .trim_end_matches(',')
        .trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // Forward-parse: type-token sequence (halts at first non-classifying word
    // such as "in"), then optionally consume a trailing "in addition to its
    // other [creature] types" clause. The longer alternative is tried first
    // because nom's alt() is short-circuit. See oracle_nom/PATTERNS.md
    // ("Optional trailing clause after a token sequence").
    //
    // When the trailing "in addition to its other [creature] types" signal is
    // present and the strict (capitalized) grammar fails — e.g., trigger-effect
    // text that upstream lowercased before reaching here — retry with the
    // case-insensitive `_loose` variant. The structural tail guarantees the
    // preceding phrase is a type expression, so lowercase subtype words are
    // safe to classify (CR 205.3 applies regardless of glyph case).
    let tokens = match try_parse_type_sequence_with_suffix(trimmed) {
        Some(tokens) => tokens,
        None => return Vec::new(),
    };

    let mut modifications = Vec::new();
    for token in tokens {
        match token {
            AnimationTypeToken::CoreType(name) => {
                if let Ok(ct) = CoreType::from_str(name) {
                    let modification = ContinuousModification::AddType { core_type: ct };
                    if !modifications.contains(&modification) {
                        modifications.push(modification);
                    }
                }
            }
            AnimationTypeToken::Subtype(name) => {
                let modification = ContinuousModification::AddSubtype {
                    subtype: title_case_word(&name),
                };
                if !modifications.contains(&modification) {
                    modifications.push(modification);
                }
            }
            AnimationTypeToken::Supertype(supertype) => {
                let modification = ContinuousModification::AddSupertype { supertype };
                if !modifications.contains(&modification) {
                    modifications.push(modification);
                }
            }
        }
    }
    modifications
}

/// Parse the "becomes a [type expression]" noun phrase into core types +
/// subtypes. Built on nom combinators: tokenizes a sequence of type/subtype
/// words separated by whitespace, halting at the first token that doesn't
/// classify — punctuation (`,`, `.`), lowercase connectives (`and`, `gets`,
/// `gains`, `until`), P/T values (`3/3`, `X/X`), or cost tokens (`{B}:`).
/// This prevents misparses like *"this creature becomes a Dragon, gets +5/+3,
/// and gains flying"* from sweeping `Gets`, `And`, `Gains`, `Flying` in as
/// AddSubtype modifications — a common coverage false-positive pattern.
fn parse_animation_type_parts(text: &str, infer_creature: bool) -> (Vec<Supertype>, Vec<String>) {
    let descriptor = text.trim().trim_end_matches(',').trim();
    if descriptor.is_empty() {
        return (Vec::new(), Vec::new());
    }

    // See parse_becomes_type_modifications for the same forward-parse pattern.
    // oracle_nom/PATTERNS.md ("Optional trailing clause after a token sequence").
    let tokens = match try_parse_type_sequence_with_suffix(descriptor) {
        Some(tokens) => tokens,
        None => return (Vec::new(), Vec::new()),
    };

    let mut supertypes = Vec::new();
    let mut core_types = Vec::new();
    let mut subtypes = Vec::new();
    for token in tokens {
        match token {
            AnimationTypeToken::CoreType(name) => push_unique_string(&mut core_types, name),
            AnimationTypeToken::Subtype(name) => subtypes.push(title_case_word(&name)),
            AnimationTypeToken::Supertype(supertype) => {
                if !supertypes.contains(&supertype) {
                    supertypes.push(supertype);
                }
            }
        }
    }

    if core_types.is_empty() && subtypes.is_empty() {
        return (supertypes, Vec::new());
    }
    // CR 205.3 + CR 301.7: a P/T with no stated card type makes the object a
    // creature only when its subtypes are creature types. A subtype that the
    // card-type rules assign to another type (Vehicle, Treasure, Equipment)
    // keeps that type's object noncreature: a Vehicle is a creature only while
    // crewed.
    let only_noncreature_subtypes = !subtypes.is_empty()
        && subtypes
            .iter()
            .all(|subtype| noncreature_subtype_set(subtype).is_some());
    if core_types.is_empty() && infer_creature && !only_noncreature_subtypes {
        push_unique_string(&mut core_types, "Creature");
    }

    let mut types = core_types;
    for subtype in subtypes {
        push_unique_string(&mut types, subtype);
    }
    (supertypes, types)
}

/// Classify one member of an animation grant list: "all creature types" is
/// the layer-4 type grant (CR 205.3m + CR 613.1d), and any other member must be
/// a keyword (CR 613.1f). Every animation grant list ("with …", "with base
/// power and toughness N/N and has …", "and it gains …", "base power and
/// toughness become N/N and gain …") splits its members and classifies each
/// one here, so no list position can drop the type grant or read it as the
/// Changeling keyword.
pub(crate) fn classify_animation_grant(text: &str) -> Option<AnimationGrant> {
    if is_all_creature_types_phrase(text) {
        return Some(AnimationGrant::AllCreatureTypes);
    }
    map_token_keyword(text).map(AnimationGrant::Keyword)
}

fn split_animation_keyword_clause(text: &str) -> (&str, Vec<AnimationGrant>) {
    const NEEDLE: &str = " with ";
    let lower = text.to_lowercase();
    let Some((before, _)) = split_around(&lower, NEEDLE) else {
        return (text, Vec::new());
    };

    let pos = before.len();
    let prefix = text[..pos].trim_end_matches(',').trim();
    // allow-noncombinator: structural post-processing of an already-chunked
    // keyword phrase (split at the first `"` above); this is not parsing
    // dispatch. A nom-combinator rewrite would add a word-boundary scan
    // helper without improving correctness.
    let keyword_text = text[pos + NEEDLE.len()..]
        .split('"')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('.')
        .trim_end_matches(" in addition to its other types");
    // CR 205.1b + CR 305.7 + CR 613.1d (#2917, #1155): a trailing "that's still
    // a <type>" rider confirms the permanent keeps a prior card type — it is NOT
    // a keyword. The land family (Nissa, Who Shakes the World — "that's still a
    // land") and the planeswalker family (Gideon Blackblade — "that's still a
    // planeswalker") both carry such a rider. Without stripping it the last
    // keyword fuses with the rider ("haste that's still a land" /
    // "indestructible that's still a planeswalker") and is dropped by
    // `map_token_keyword`.
    let keyword_text = strip_still_a_type_rider(keyword_text);
    let grants = split_token_keyword_list(keyword_text)
        .into_iter()
        .filter_map(classify_animation_grant)
        .collect();
    (prefix, grants)
}

/// Cut a trailing "that's/that is/it's/they're still a[n] <type>" rider off a
/// keyword phrase so it cannot fuse with (and discard) the final keyword. The
/// rider marker (" that's still" et al.) is the same regardless of the trailing
/// type word, so truncating at the marker covers every "still a <type>" family
/// ("still a land" — Nissa; "still a planeswalker" — Gideon Blackblade #1155;
/// "still a creature"; "still an artifact") without enumerating type words.
fn strip_still_a_type_rider(text: &str) -> &str {
    let lower = text.to_lowercase();
    [
        " that's still",
        " that is still",
        " it's still",
        " they're still",
    ]
    .iter()
    .filter_map(|marker| lower.find(marker))
    .min()
    .map_or(text, |idx| text[..idx].trim_end())
}

/// nom combinator: the boundary between an animation clause and a conjoined
/// ability clause — "… and it has trample", "… and they gain flying",
/// "… and has defender".
///
/// CR 613.1f + CR 613.4b: the conjunct grants an ability (Layer 6) while the
/// clause before it sets types and base P/T (Layer 4 / Layer 7b). Both halves
/// belong to one printed sentence.
///
/// Two independent axes — the optional pronoun subject and the grant verb — are
/// composed as a single `opt` and a single `alt`, never the 2 × 4 `tag` cross
/// product. Mirrors [`parse_in_addition_other_types_marker`] in this file (see
/// `oracle_nom/PATTERNS.md` §8, "compose, don't enumerate permutations").
///
/// The conjunction carries **no leading space**: this combinator is driven by
/// `nom_primitives::scan_preceded`, which advances to word boundaries and
/// `trim_start()`s the remainder, so the slice offered to it never begins with
/// whitespace. A `tag(" and ")` here would match at most the first position and
/// then never again.
fn parse_animation_conjunct_boundary(input: &str) -> OracleResult<'_, ()> {
    let (input, _) = tag("and ").parse(input)?;
    let (input, _) = opt(alt((tag("it "), tag("they ")))).parse(input)?;
    let (input, _) = alt((tag("has "), tag("have "), tag("gains "), tag("gain "))).parse(input)?;
    Ok((input, ()))
}

/// CR 613.1d + CR 613.4b + CR 613.1f: peel a conjoined ability clause off the
/// end of an animation body, returning `(animation_body, conjunct_tail)`.
///
/// Without this peel one printed sentence loses a half: "it's a 0/0 creature in
/// addition to its other types and it has annihilator 2" yields either the
/// animation or the keyword, never both. CR 205.1b keeps the prior types while
/// the animation adds Creature, so both halves must survive.
///
/// The boundary is located by word-boundary scanning (`scan_preceded` — the
/// `scan_timing_restrictions` idiom) rather than a substring search, so the
/// verb can never match inside a longer word.
///
/// **Deliberately not consumed by [`parse_animation_spec`] itself.**
/// `parse_animation_spec` has ~53 call sites, and the one-shot animate effects
/// among them ("becomes a 4/4 creature and gains haste until end of turn")
/// already parse this tail on their own; silently consuming it there would
/// grant the keyword twice. This peel is invoked only from
/// `parse_pronoun_becomes_type_static`, a 6.6× smaller blast radius.
pub(crate) fn split_animation_conjunct_clause(text: &str) -> Option<(&str, &str)> {
    // `parse_animation_conjunct_boundary` is built from case-sensitive `tag`s, so
    // the scan runs over an ASCII-lowered copy and the offsets it yields are
    // mapped back onto `text`, keeping the returned slices in their original
    // case. This is the `nom_on_lower` contract applied to a scan rather than to
    // a single parse. `to_ascii_lowercase` is required, not incidental: it
    // preserves byte length, which is what makes the offsets transferable —
    // `to_lowercase` does not and must not be substituted here.
    //
    // No current card text reaches the capitalized form, because a conjunct
    // boundary is mid-sentence by construction. Lowering makes that independent
    // of which half of a `TextPair` the caller happens to pass, rather than a
    // property of today's single call site.
    let lower = text.to_ascii_lowercase();
    let (before, (), tail) =
        nom_primitives::scan_preceded(&lower, parse_animation_conjunct_boundary)?;
    let body = text[..before.len()]
        .trim_end()
        .trim_end_matches(',')
        .trim_end();
    let tail = text[lower.len() - tail.len()..].trim();
    // A line that is *only* a conjunct is not an animation with a tail.
    (!body.is_empty()).then_some((body, tail))
}

/// CR 613.1f (Layer 6): map an animation conjunct tail to the keywords it
/// grants — "trample", "vigilance and menace", "flying, haste".
///
/// Returns `None` rather than an empty or partial vector, so the caller declines
/// the whole line instead of emitting a silent half-parse (an animation whose
/// ability clause was quietly dropped). Three cases decline:
/// * the tail opens a quoted ability — owned by
///   `parse_quoted_ability_modifications`, not by keyword mapping;
/// * the tail yields no tokens at all;
/// * any token fails to map, which would leave a partial grant behind.
///
/// Reuses the same `split_token_keyword_list` + [`classify_animation_grant`]
/// pair that [`split_animation_keyword_clause`] uses for the `" with "` tail —
/// the two clause shapes are grammatical siblings and must not drift apart.
pub(crate) fn parse_animation_conjunct_keywords(tail: &str) -> Option<Vec<ContinuousModification>> {
    if peek(tag::<_, _, OracleError<'_>>("\"")).parse(tail).is_ok() {
        return None;
    }
    // `split_token_keyword_list` recognises only the lowercase separators
    // (" and ", ", and ", ", "), so the tail is lowered before splitting.
    // `map_token_keyword` already lowercases its own input, which is why this
    // split is the only case-sensitive step left in the path.
    let keyword_text = tail.trim_end_matches('.').trim().to_ascii_lowercase();
    let tokens = split_token_keyword_list(&keyword_text);
    if tokens.is_empty() {
        return None;
    }
    // Every fragment must classify, or the whole tail declines.
    tokens
        .iter()
        .map(|token| classify_animation_grant(token).map(|grant| grant.modification()))
        .collect()
}

#[cfg(test)]
mod test_den_bugbear {
    use super::*;
    use crate::parser::parse_oracle_text;
    use crate::types::ability::{
        ContinuousModification, ControllerRef, Duration, Effect, TargetFilter, TypeFilter,
    };
    use crate::types::card_type::SubtypeSet;

    /// Kitesail Larcenist ("become Treasure artifacts") is the replacement row.
    /// The additive row is synthetic: it passes the additive flag on the same
    /// descriptor to isolate that guard. Its nearest printed wording is Ygra,
    /// Eater of All ("Other creatures are Food artifacts in addition to their
    /// other types").
    #[test]
    fn treasure_artifact_animation_replaces_types_only_in_replacement_mode() {
        let spec = parse_animation_spec("a Treasure artifact", &mut ParseContext::default())
            .expect("Treasure artifact animation descriptor");

        assert!(matches!(
            animation_modifications_with_replacement(&spec, false).as_slice(),
            [
                ContinuousModification::SetCardTypes { core_types },
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Artifact
                },
                ContinuousModification::AddSubtype { subtype },
            ] if core_types == &[CoreType::Artifact] && subtype == "Treasure"
        ));
        assert!(matches!(
            animation_modifications_with_replacement(&spec, true).as_slice(),
            [
                ContinuousModification::AddType {
                    core_type: CoreType::Artifact
                },
                ContinuousModification::AddSubtype { subtype },
            ] if subtype == "Treasure"
        ));
    }

    /// CR 205.3 + CR 301.7: a stated P/T with only a noncreature subtype does
    /// not make the object a creature; a creature subtype still does. New New
    /// York's printed line gives noncreature artifacts the Vehicle subtype and
    /// a 3/3 P/T, and they become creatures only when crewed.
    #[test]
    fn animation_pt_with_a_noncreature_subtype_does_not_infer_creature() {
        assert_eq!(
            parse_animation_type_parts("Vehicles in addition to their other types", true).1,
            vec!["Vehicle".to_string()]
        );
        assert_eq!(
            parse_animation_type_parts("Treasure", true).1,
            vec!["Treasure".to_string()]
        );
        assert_eq!(
            parse_animation_type_parts("Dragon", true).1,
            vec!["Creature".to_string(), "Dragon".to_string()],
            "a creature subtype still implies a creature"
        );

        // The plural form (New New York) and the singular form with a Vehicle
        // exclusion in the subject (Ghirapur) are different grammar branches.
        for (name, line, power, toughness, crew) in [
            (
                "New New York",
                "At the beginning of combat on your turn, until end of turn, noncreature artifacts you control become 3/3 Vehicles in addition to their other types and gain flying, haste, and crew 1.",
                3,
                3,
                1,
            ),
            (
                "Ghirapur",
                "At the beginning of combat on your turn, until end of turn, each noncreature, non-Vehicle artifact you control becomes a 5/3 Vehicle in addition to its other types and gains trample, haste, and crew 2.",
                5,
                3,
                2,
            ),
        ] {
            let parsed = parse_oracle_text(line, name, &[], &["Plane".into()], &[]);
            let trigger = parsed.triggers.first().expect("the combat trigger");
            let Some(execute) = trigger.execute.as_ref() else {
                panic!("{name}: the trigger carries its animation");
            };
            let Effect::GenericEffect {
                static_abilities, ..
            } = execute.effect.as_ref()
            else {
                panic!("{name}: expected an animation effect, got {:?}", execute.effect);
            };
            let modifications: Vec<_> = static_abilities
                .iter()
                .flat_map(|s| &s.modifications)
                .collect();
            assert!(
                modifications.contains(&&ContinuousModification::AddSubtype {
                    subtype: "Vehicle".into()
                }),
                "{name}: the objects become Vehicles: {modifications:?}"
            );
            assert!(
                !modifications.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddType {
                        core_type: CoreType::Creature
                    }
                )),
                "{name}: a Vehicle is not a creature until crewed: {modifications:?}"
            );
            assert!(
                modifications.contains(&&ContinuousModification::SetPower { value: power }),
                "{name}: {modifications:?}"
            );
            assert!(
                modifications.contains(&&ContinuousModification::SetToughness { value: toughness }),
                "{name}: {modifications:?}"
            );
            assert!(
                modifications.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Crew { power: got, .. }
                    } if *got == crew
                )),
                "{name}: crew {crew}: {modifications:?}"
            );
        }
    }

    #[test]
    fn animation_registered_subtypes_are_canonical_and_word_bounded() {
        for (printed, canonical) in [
            ("Warriors", "Warrior"),
            ("Elves", "Elf"),
            ("Time Lords", "Time Lord"),
        ] {
            let (_, token) = parse_animation_subtype(printed).expect("registered subtype");
            assert!(matches!(token, AnimationTypeToken::Subtype(ref name) if name == canonical));
            let descriptor = format!("{printed} in addition to their other types");
            assert_eq!(
                parse_becomes_type_modifications(&descriptor),
                vec![ContinuousModification::AddSubtype {
                    subtype: canonical.into()
                }]
            );
            assert_eq!(
                parse_becomes_type_modifications(&descriptor.to_lowercase()),
                vec![ContinuousModification::AddSubtype {
                    subtype: canonical.into()
                }]
            );
        }
        assert!(parse_animation_subtype("warriors").is_err());
        assert!(parse_animation_subtype("Warriors3/3").is_err());
        assert!(parse_animation_subtype("Warriors:").is_err());
        assert!(parse_animation_subtype("Noveltype").is_ok());
    }

    /// #2917 (CR 305.7 / 613.1d): a trailing "that's still a land" rider must
    /// not truncate the keyword list. Nissa, Who Shakes the World grants the
    /// animated land BOTH vigilance and haste — previously haste fused with the
    /// rider ("haste that's still a land") and was dropped.
    #[test]
    fn animation_keywords_survive_still_a_land_rider() {
        use crate::types::keywords::Keyword;
        let (_, keywords) = split_animation_keyword_clause(
            "a 0/0 Elemental creature with vigilance and haste that's still a land",
        );
        assert!(
            keywords.contains(&AnimationGrant::Keyword(Keyword::Vigilance)),
            "expected Vigilance, got {keywords:?}"
        );
        assert!(
            keywords.contains(&AnimationGrant::Keyword(Keyword::Haste)),
            "expected Haste (must not be dropped by the rider), got {keywords:?}"
        );
    }

    #[test]
    fn test_animation_with_quoted_trigger() {
        let text = r#"a 3/2 red Goblin creature with "Whenever this creature attacks, create a 1/1 red Goblin creature token that's tapped and attacking." It's still a land"#;
        let spec = parse_animation_spec(text, &mut ParseContext::default());
        eprintln!("spec = {:?}", spec);
        assert!(spec.is_some(), "animation spec should be Some");
        let spec = spec.unwrap();
        assert_eq!(spec.power, Some(3));
        assert_eq!(spec.toughness, Some(2));
    }

    /// Regression: parse_animation_type_parts must halt at connectives and
    /// punctuation rather than sweeping subsequent words in as subtypes.
    /// Previously a text like "Dragon, gets +5/+3, and gains flying and trample"
    /// produced subtypes ["Dragon", "Gets", "+5/+3", "And", "Gains", "Flying", "Trample"].
    #[test]
    fn animation_types_halts_at_connectives_and_punctuation() {
        assert_eq!(
            parse_animation_type_parts("Dragon", true).1,
            vec!["Creature", "Dragon"]
        );
        assert_eq!(
            parse_animation_type_parts("artifact creature Golem", false).1,
            vec!["Artifact", "Creature", "Golem"]
        );

        // Trailing comma on a valid subtype: accept the subtype, stop after.
        assert_eq!(
            parse_animation_type_parts("Dragon, gets +5/+3, and gains flying", true).1,
            vec!["Creature", "Dragon"]
        );

        // Lowercase word immediately after subtype must terminate parsing.
        assert_eq!(
            parse_animation_type_parts("Golem until end of combat", false).1,
            vec!["Golem"]
        );

        // P/T tokens and quoted triggers must not become subtypes.
        assert_eq!(
            parse_animation_type_parts("Cat X/X", true).1,
            vec!["Creature", "Cat"]
        );
        assert_eq!(
            parse_animation_type_parts("Shade and gains \"{B}: This creature gets +1/+1\"", true,)
                .1,
            vec!["Creature", "Shade"],
        );

        // Leading lowercase connective before any subtype → nothing parseable.
        assert_eq!(
            parse_animation_type_parts("in addition to its other types and gains flying", false).1,
            Vec::<String>::new()
        );
    }

    #[test]
    fn animation_dynamic_pt_equal_to_recipient_mana_value() {
        let spec = parse_animation_spec(
            "an artifact creature with power and toughness each equal to its mana value",
            &mut ParseContext::default(),
        )
        .expect("Karn/Sydri animation phrase should parse");
        assert_eq!(spec.types, vec!["Artifact", "Creature"]);

        let mods = animation_modifications(&spec);
        let expected = crate::types::ability::QuantityExpr::Ref {
            qty: crate::types::ability::QuantityRef::ObjectManaValue {
                scope: crate::types::ability::ObjectScope::Recipient,
            },
        };
        assert!(
            mods.contains(&crate::types::ability::ContinuousModification::AddType {
                core_type: crate::types::card_type::CoreType::Artifact,
            })
        );
        assert!(
            mods.contains(&crate::types::ability::ContinuousModification::AddType {
                core_type: crate::types::card_type::CoreType::Creature,
            })
        );
        assert!(mods.contains(
            &crate::types::ability::ContinuousModification::SetPowerDynamic {
                value: expected.clone(),
            }
        ));
        assert!(mods.contains(
            &crate::types::ability::ContinuousModification::SetToughnessDynamic { value: expected }
        ));
    }

    #[test]
    fn animation_dynamic_pt_accepts_complete_numeric_count_expressions() {
        for expression in [
            "X",
            "X plus 2",
            "X minus 1",
            "two plus X",
            "three",
            "twice X",
        ] {
            let spec = parse_animation_spec(
                &format!(
                    "a green Fractal with base power and toughness each equal to {expression}"
                ),
                &mut ParseContext::default(),
            )
            .unwrap_or_else(|| panic!("numeric expression must parse completely: {expression}"));
            assert_eq!(spec.colors, Some(vec![ManaColor::Green]));
            assert_eq!(spec.types, vec!["Creature", "Fractal"]);
            assert_eq!(spec.dynamic_power, spec.dynamic_toughness);
            assert!(spec.dynamic_power.is_some());
        }
    }

    #[test]
    fn animation_dynamic_pt_rejects_incomplete_or_unsupported_numeric_expressions() {
        let prefix = "a green Fractal with base power and toughness each equal to ";
        let accepted = format!("{prefix}X plus 1");
        let (_, (descriptor, quantity)) = parse_dynamic_pt_clause(&accepted)
            .expect("the complete X plus 1 control must reach the dynamic P/T parser");
        assert_eq!(descriptor, "a green Fractal");
        assert_eq!(
            quantity,
            QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_owned(),
                    },
                }),
                offset: 1,
            },
            "X plus 1 must retain its dynamic quantity rather than only accepting the prefix"
        );

        for expression in [
            "X plus X",
            "X plus the number of creatures you control",
            "X plus 1 and gains flying",
        ] {
            assert!(
                parse_dynamic_pt_clause(&format!("{prefix}{expression}")).is_err(),
                "unsupported or trailing expression must not parse cleanly: {expression}"
            );
        }
    }

    #[test]
    fn become_subtype_replaces_when_not_additive() {
        // CR 205.1a: "becomes a Frog" replaces creature subtypes — a Human
        // Soldier becomes ONLY a Frog — so the granted subtype is preceded by a
        // RemoveAllSubtypes{Creature} wipe (not appended additively).
        use crate::types::ability::ContinuousModification as CM;
        use crate::types::card_type::SubtypeSet;

        let spec = parse_animation_spec("a green Frog", &mut ParseContext::default())
            .expect("Frog animation should parse");
        let mods = animation_modifications_with_replacement(&spec, false);

        let wipe = mods.iter().position(|m| {
            matches!(
                m,
                CM::RemoveAllSubtypes {
                    set: SubtypeSet::Creature
                }
            )
        });
        let add = mods
            .iter()
            .position(|m| matches!(m, CM::AddSubtype { subtype } if subtype == "Frog"));
        assert!(
            wipe.is_some(),
            "non-additive become must wipe creature subtypes, got {mods:?}"
        );
        assert!(add.is_some(), "expected AddSubtype(Frog), got {mods:?}");
        assert!(
            wipe.unwrap() < add.unwrap(),
            "the RemoveAllSubtypes wipe must precede the granted subtype, got {mods:?}"
        );
    }

    #[test]
    fn become_additive_keeps_existing_subtypes() {
        // CR 205.1b: "in addition to its other types" stays additive — no wipe.
        use crate::types::ability::ContinuousModification as CM;

        let spec = parse_animation_spec("a green Frog", &mut ParseContext::default())
            .expect("Frog animation should parse");
        let mods = animation_modifications_with_replacement(&spec, true);

        assert!(
            !mods
                .iter()
                .any(|m| matches!(m, CM::RemoveAllSubtypes { .. })),
            "additive become must not wipe subtypes, got {mods:?}"
        );
        assert!(
            mods.iter()
                .any(|m| matches!(m, CM::AddSubtype { subtype } if subtype == "Frog")),
            "expected AddSubtype(Frog), got {mods:?}"
        );
    }

    #[test]
    fn become_artifact_creature_stays_additive() {
        // CR 205.1b: "becomes an artifact creature" is additive (gains artifact,
        // stays a creature) — keep AddType, never collapse to SetCardTypes.
        use crate::types::ability::ContinuousModification as CM;
        use crate::types::card_type::CoreType;

        let spec = parse_animation_spec("an artifact creature", &mut ParseContext::default())
            .expect("artifact creature animation should parse");
        let mods = animation_modifications_with_replacement(&spec, false);

        assert!(mods.iter().any(|m| matches!(
            m,
            CM::AddType {
                core_type: CoreType::Artifact
            }
        )));
        assert!(mods.iter().any(|m| matches!(
            m,
            CM::AddType {
                core_type: CoreType::Creature
            }
        )));
        assert!(
            !mods.iter().any(|m| matches!(m, CM::SetCardTypes { .. })),
            "artifact creature must stay additive, got {mods:?}"
        );
    }

    #[test]
    fn animation_base_pt_preserves_trailing_bare_keyword() {
        let spec = parse_animation_spec(
            "a Halfling Scout with base power and toughness 2/3 and lifelink",
            &mut ParseContext::default(),
        )
        .expect("Frodo-style animation phrase should parse");

        let mods = animation_modifications(&spec);
        assert!(
            mods.contains(&crate::types::ability::ContinuousModification::SetPower { value: 2 })
        );
        assert!(mods
            .contains(&crate::types::ability::ContinuousModification::SetToughness { value: 3 }));
        assert!(
            mods.contains(&crate::types::ability::ContinuousModification::AddType {
                core_type: crate::types::card_type::CoreType::Creature,
            })
        );
        assert!(
            mods.contains(&crate::types::ability::ContinuousModification::AddSubtype {
                subtype: "Halfling".to_string(),
            })
        );
        assert!(
            mods.contains(&crate::types::ability::ContinuousModification::AddSubtype {
                subtype: "Scout".to_string(),
            })
        );
        assert!(
            mods.contains(&crate::types::ability::ContinuousModification::AddKeyword {
                keyword: Keyword::Lifelink,
            })
        );
    }

    #[test]
    fn animation_and_has_base_pt_equal_to_recipient_mana_value() {
        let spec = parse_animation_spec(
            "a creature in addition to its other types and has base power and base toughness each equal to its mana value",
            &mut ParseContext::default(),
        )
        .expect("Zur-style animation phrase should parse");
        assert_eq!(spec.types, vec!["Creature"]);

        let mods = animation_modifications(&spec);
        let expected = crate::types::ability::QuantityExpr::Ref {
            qty: crate::types::ability::QuantityRef::ObjectManaValue {
                scope: crate::types::ability::ObjectScope::Recipient,
            },
        };
        assert!(mods.contains(
            &crate::types::ability::ContinuousModification::SetPowerDynamic {
                value: expected.clone(),
            }
        ));
        assert!(mods.contains(
            &crate::types::ability::ContinuousModification::SetToughnessDynamic { value: expected }
        ));
    }

    /// Regression: supertypes (CR 205.4) must be captured without halting the
    /// sequence. A leading or mid-phrase `legendary` / `basic` / `snow` word in
    /// the noun phrase must not prevent the subtype that follows from being
    /// captured.
    #[test]
    fn animation_types_captures_supertypes_without_halting_sequence() {
        let (supertypes, types) = parse_animation_type_parts("legendary Angel creature", false);
        assert_eq!(supertypes, vec![Supertype::Legendary]);
        assert_eq!(types, vec!["Creature", "Angel"]);

        assert_eq!(
            parse_animation_type_parts("legendary Angel creature", false).1,
            vec!["Creature", "Angel"]
        );
        let (supertypes, types) = parse_animation_type_parts("basic Forest", false);
        assert_eq!(supertypes, vec![Supertype::Basic]);
        assert_eq!(types, vec!["Forest"]);

        // Supertype between core type and subtype must not halt.
        let (supertypes, types) = parse_animation_type_parts("snow Creature Elemental", false);
        assert_eq!(supertypes, vec![Supertype::Snow]);
        assert_eq!(types, vec!["Creature", "Elemental"]);
        assert_eq!(
            parse_animation_type_parts("snow Creature Elemental", false).1,
            vec!["Creature", "Elemental"]
        );
    }

    /// Issue #2362 (Sarkhan, the Dragonspeaker): "+1: … becomes a legendary
    /// 4/4 red Dragon creature with flying, indestructible, and haste" must emit
    /// full layer-4 mods, not keywords alone.
    #[test]
    fn sarkhan_become_legendary_dragon_animation_spec() {
        use crate::types::ability::ContinuousModification;
        use crate::types::card_type::{CoreType, Supertype};

        let spec = parse_animation_spec(
            "a legendary 4/4 red Dragon creature with flying, indestructible, and haste",
            &mut ParseContext::default(),
        )
        .expect("Sarkhan +1 animation phrase must parse");
        assert_eq!(spec.supertypes, vec![Supertype::Legendary]);
        assert_eq!(spec.power, Some(4));
        assert_eq!(spec.toughness, Some(4));
        assert_eq!(spec.colors, Some(vec![ManaColor::Red]));
        assert_eq!(
            spec.types,
            vec!["Creature".to_string(), "Dragon".to_string()]
        );
        assert_eq!(
            spec.grants,
            vec![
                AnimationGrant::Keyword(Keyword::Flying),
                AnimationGrant::Keyword(Keyword::Indestructible),
                AnimationGrant::Keyword(Keyword::Haste),
            ]
        );

        let mods = animation_modifications(&spec);
        assert!(mods.contains(&ContinuousModification::AddSupertype {
            supertype: Supertype::Legendary,
        }));
        assert!(mods.contains(&ContinuousModification::SetPower { value: 4 }));
        assert!(mods.contains(&ContinuousModification::SetToughness { value: 4 }));
        assert!(mods.contains(&ContinuousModification::SetColor {
            colors: vec![ManaColor::Red],
        }));
        assert!(mods.contains(&ContinuousModification::AddType {
            core_type: CoreType::Creature,
        }));
        assert!(mods.contains(&ContinuousModification::AddSubtype {
            subtype: "Dragon".to_string(),
        }));
    }

    /// Regression: the subtype grammar must reject tokens where a capital
    /// letter is followed directly by a hyphen (`A-B`). Real MTG subtypes
    /// like `Power-Plant` have at least two alphabetic chars before the
    /// hyphen, so tightening the grammar here closes a lexicon-laxness gap.
    #[test]
    fn animation_subtype_rejects_leading_hyphen_tokens() {
        assert!(parse_animation_subtype("A-B").is_err());
        // Valid hyphenated subtype still parses.
        let (_, token) = parse_animation_subtype("Power-Plant").expect("hyphenated subtype");
        assert_eq!(token, AnimationTypeToken::Subtype("Power-Plant".into()));
    }

    /// CR 205.1a + CR 205.2 + CR 205.3 + CR 613.1c: "becomes a ..." descriptor
    /// must decompose into one AddType per core type and one AddSubtype per
    /// canonical subtype, rather than collapsing the whole phrase into a
    /// single AddSubtype string. This guards the Jump Scare pattern and the
    /// general class of compound type grants.
    #[test]
    fn becomes_type_modifications_decomposes_subtype_and_core_types() {
        use crate::types::ability::ContinuousModification;
        use crate::types::card_type::{CoreType, Supertype};

        // Pure core type.
        assert_eq!(
            parse_becomes_type_modifications("creature"),
            vec![ContinuousModification::AddType {
                core_type: CoreType::Creature
            }]
        );

        // Two core types.
        assert_eq!(
            parse_becomes_type_modifications("artifact creature"),
            vec![
                ContinuousModification::AddType {
                    core_type: CoreType::Artifact
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                },
            ]
        );

        // Jump Scare: subtype + two core types.
        assert_eq!(
            parse_becomes_type_modifications("Horror enchantment creature"),
            vec![
                ContinuousModification::AddSubtype {
                    subtype: "Horror".into()
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Enchantment
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                },
            ]
        );

        // Vehicle is a CR 205.3 artifact subtype, not a core type.
        assert_eq!(
            parse_becomes_type_modifications("Vehicle artifact creature"),
            vec![
                ContinuousModification::AddSubtype {
                    subtype: "Vehicle".into()
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Artifact
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                },
            ]
        );

        // Trailing "in addition to its other types" clause is stripped.
        assert_eq!(
            parse_becomes_type_modifications(
                "Horror enchantment creature in addition to its other types"
            ),
            vec![
                ContinuousModification::AddSubtype {
                    subtype: "Horror".into()
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Enchantment
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                },
            ]
        );

        // Supertype (CR 205.4) is recognized and emitted with the type phrase.
        assert_eq!(
            parse_becomes_type_modifications("legendary Angel creature"),
            vec![
                ContinuousModification::AddSupertype {
                    supertype: Supertype::Legendary
                },
                ContinuousModification::AddSubtype {
                    subtype: "Angel".into()
                },
                ContinuousModification::AddType {
                    core_type: CoreType::Creature
                },
            ]
        );

        // Empty / malformed input produces no modifications.
        assert!(parse_becomes_type_modifications("").is_empty());
        assert!(parse_becomes_type_modifications("   ").is_empty());
    }

    /// CR 205.3 + CR 613.1c: Case-insensitive fallback — trigger-effect text
    /// that has been pre-lowercased by the upstream `oracle_trigger` pipeline
    /// (which runs `effect_text.to_lowercase()` before dispatch) must still
    /// decompose into typed modifications when the "in addition to its other
    /// types" structural marker guarantees a type expression. Covers the
    /// Clavileño class: "target attacking Vampire that isn't a Demon becomes
    /// a Demon in addition to its other types."
    #[test]
    fn becomes_type_modifications_lowercase_with_in_addition_tail() {
        use crate::types::ability::ContinuousModification;

        assert_eq!(
            parse_becomes_type_modifications("demon in addition to its other types"),
            vec![ContinuousModification::AddSubtype {
                subtype: "Demon".into()
            }]
        );

        // Creature types tail variant.
        assert_eq!(
            parse_becomes_type_modifications("zombie in addition to its other creature types"),
            vec![ContinuousModification::AddSubtype {
                subtype: "Zombie".into()
            }]
        );

        // Without the tail, loose mode must NOT fire — "demon" alone would
        // have been a capitalized subtype in the original CR 205.3 grammar,
        // but lacking the structural signal we must reject lowercase input.
        assert!(parse_becomes_type_modifications("demon").is_empty());

        // parse_animation_type_parts exercises the same fallback.
        assert_eq!(
            parse_animation_type_parts("demon in addition to its other types", false).1,
            vec!["Demon"]
        );
    }

    /// CR 107.3 + CR 107.3a: "{X}{G}: Until end of turn, ~ becomes an X/X green Hydra creature"
    /// The X/X P/T in a "becomes" predicate must map to CostXPaid (not Variable("X")),
    /// so the animate effect reads cost_x_paid at resolution rather than failing to resolve X.
    /// Covers Lair of the Hydra and future X-cost X/X animation patterns.
    #[test]
    fn animation_spec_x_x_becomes_cost_x_paid() {
        use crate::types::ability::{ContinuousModification, QuantityExpr, QuantityRef};
        use crate::types::card_type::CoreType;

        let spec =
            parse_animation_spec("an X/X green Hydra creature", &mut ParseContext::default())
                .expect("X/X creature-land animate spec must parse");

        // Dynamic P/T must be CostXPaid (not Variable("X")).
        let expected_qty = QuantityExpr::Ref {
            qty: QuantityRef::CostXPaid,
        };
        assert_eq!(
            spec.dynamic_power,
            Some(expected_qty.clone()),
            "dynamic_power must be CostXPaid"
        );
        assert_eq!(
            spec.dynamic_toughness,
            Some(expected_qty),
            "dynamic_toughness must be CostXPaid"
        );
        // Fixed P/T must be None (X/X is dynamic, not fixed).
        assert_eq!(spec.power, None);
        assert_eq!(spec.toughness, None);

        // Type list must include Creature and Hydra.
        assert!(
            spec.types.iter().any(|t| t == "Creature"),
            "must include Creature"
        );
        assert!(
            spec.types.iter().any(|t| t == "Hydra"),
            "must include Hydra"
        );

        // animation_modifications must emit SetPowerDynamic, SetToughnessDynamic, AddType(Creature), AddSubtype(Hydra).
        let mods = animation_modifications(&spec);
        assert!(
            mods.contains(&ContinuousModification::SetPowerDynamic {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::CostXPaid
                }
            }),
            "must include SetPowerDynamic(CostXPaid)"
        );
        assert!(
            mods.contains(&ContinuousModification::SetToughnessDynamic {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::CostXPaid
                }
            }),
            "must include SetToughnessDynamic(CostXPaid)"
        );
        assert!(
            mods.contains(&ContinuousModification::AddType {
                core_type: CoreType::Creature
            }),
            "must include AddType(Creature)"
        );
        assert!(
            mods.contains(&ContinuousModification::AddSubtype {
                subtype: "Hydra".to_string()
            }),
            "must include AddSubtype(Hydra)"
        );
    }

    /// CR 107.3a: X/X P/T with no explicit type (bare "X/X creature" with infer_creature=true).
    #[test]
    fn animation_spec_bare_x_x_infers_creature() {
        use crate::types::ability::QuantityRef;

        let spec = parse_animation_spec("an X/X creature", &mut ParseContext::default())
            .expect("bare X/X creature must parse");

        assert!(spec.dynamic_power.is_some(), "dynamic_power must be set");
        assert!(
            spec.dynamic_toughness.is_some(),
            "dynamic_toughness must be set"
        );
        if let Some(crate::types::ability::QuantityExpr::Ref { qty }) = spec.dynamic_power {
            assert_eq!(qty, QuantityRef::CostXPaid, "must be CostXPaid");
        } else {
            panic!("dynamic_power must be Ref(CostXPaid)");
        }
        assert!(
            spec.types.iter().any(|t| t == "Creature"),
            "must infer Creature"
        );
    }

    /// #833 Cactus Preserve: "an X/X green Plant creature with reach, where X is ..."
    /// — the trailing comma before "where X is" must not leak into the keyword
    /// extraction, or the keyword clause is silently dropped.
    #[test]
    fn animation_spec_x_x_with_keyword_and_where_clause() {
        let spec = parse_animation_spec(
            "an X/X green Plant creature with reach, where X is the greatest mana value among your commanders",
            &mut ParseContext::default(),
        )
        .expect("Cactus Preserve animation phrase must parse");

        assert!(
            // allow-raw-authority: test asserts the parser-output AnimationSpec.grants vec; no GameState/live object exists at parse time
            spec.grants
                .contains(&AnimationGrant::Keyword(Keyword::Reach)),
            "must include Reach keyword, got: {:?}",
            spec.grants
        );
        assert!(
            spec.types.iter().any(|t| t == "Creature"),
            "must include Creature"
        );
        assert!(
            spec.types.iter().any(|t| t == "Plant"),
            "must include Plant"
        );
    }

    /// SHAPE — Sage of the Maze defines one composite X for both P/T slots.
    /// CR 107.3c + CR 107.3i: the text defines X; both instances share its value.
    #[test]
    fn animation_where_x_expression_shape_and_malformed_binders() {
        let spec = parse_animation_spec(
            "an X/X Citizen creature with haste in addition to its other types, where X is twice the number of Gates you control",
            &mut ParseContext::default(),
        )
        .expect("Sage of the Maze's verbatim descriptor must parse");
        let Some(QuantityExpr::Multiply { factor: 2, inner }) = &spec.dynamic_power else {
            panic!(
                "expected a doubled Gate count, got {:?}",
                spec.dynamic_power
            );
        };
        let QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(filter),
                },
        } = inner.as_ref()
        else {
            panic!("expected a typed object count, got {inner:?}");
        };
        assert!(filter
            .type_filters
            .contains(&TypeFilter::Subtype("Gate".into())));
        // CR 109.5: 'you' refers to this ability's controller.
        assert_eq!(filter.controller, Some(ControllerRef::You));
        assert_eq!(spec.dynamic_power, spec.dynamic_toughness);
        assert_eq!((spec.power, spec.toughness), (None, None));
        assert!(spec.types.contains(&"Creature".into()));
        assert!(spec.types.contains(&"Citizen".into()));
        // allow-raw-authority: parser-output grant vector, with no live GameState
        assert!(spec
            .grants
            .contains(&AnimationGrant::Keyword(Keyword::Haste)));

        // Robustness inputs, not invented Oracle: an explicit empty/broken
        // binder must not be reinterpreted as announced mana X.
        for malformed in [
            "an X/X Citizen creature with haste, where X is ",
            "an X/X Citizen creature with haste, where X is",
            "an X/X Citizen creature with haste, where X is twice",
        ] {
            assert!(
                parse_animation_spec(malformed, &mut ParseContext::default()).is_none(),
                "{malformed}"
            );
        }
        // The marker must end at a word boundary, not inside 'island'.
        let non_marker = parse_animation_spec(
            "an X/X creature, where X island",
            &mut ParseContext::default(),
        )
        .expect("a non-marker does not introduce an explicit X binder");
        assert_eq!(
            non_marker.dynamic_power,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::CostXPaid
            })
        );
    }

    /// SHAPE — full printed Sage text must retain the animation's target,
    /// duration and restriction, not merely its separate mana ability.
    #[test]
    fn sage_of_the_maze_full_oracle_animation_shape() {
        let parsed = parse_oracle_text(
            "{T}: Add two mana in any combination of colors.\n{T}: Until end of turn, target land you control becomes an X/X Citizen creature with haste in addition to its other types, where X is twice the number of Gates you control. Activate only as a sorcery.\nTap an untapped Gate you control: Untap this creature.",
            "Sage of the Maze", &[], &["Creature".into()], &["Elf".into(), "Wizard".into()],
        );
        let animation = parsed.abilities.get(1).expect("second printed ability");
        // CR 602.5d: this animation retains sorcery timing.
        assert!(animation.is_sorcery_speed());
        let Effect::GenericEffect {
            static_abilities,
            duration,
            target,
            ..
        } = animation.effect.as_ref()
        else {
            panic!(
                "expected a real animation effect, got {:?}",
                animation.effect
            );
        };
        // CR 611.2a: the effect lasts until end of turn.
        assert_eq!(*duration, Some(Duration::UntilEndOfTurn));
        let Some(TargetFilter::Typed(target)) = target else {
            panic!("expected a controlled-land target");
        };
        assert!(target.type_filters.contains(&TypeFilter::Land));
        assert_eq!(target.controller, Some(ControllerRef::You));
        let modifications: Vec<_> = static_abilities
            .iter()
            .flat_map(|s| &s.modifications)
            .collect();
        let power = modifications
            .iter()
            .find_map(|m| match m {
                ContinuousModification::SetPowerDynamic { value } => Some(value),
                _ => None,
            })
            .expect("dynamic power survives full parsing");
        assert!(matches!(power, QuantityExpr::Multiply { factor: 2, .. }));
        assert!(modifications.iter().any(
            |m| matches!(m, ContinuousModification::SetToughnessDynamic { value } if value == power)
        ));
    }

    /// CR 107.3c: "X/X where X is ~'s power" — X is bound to the source's power,
    /// NOT the cost paid. This pattern must be detected before the X-cost activation
    /// path to avoid the false match that would emit CostXPaid.
    /// Covers Obuun, Mul Daya Ancestor and similar patterns.
    #[test]
    fn animation_spec_x_x_where_x_is_source_power() {
        use crate::types::ability::{ContinuousModification, QuantityExpr, QuantityRef};

        let spec = parse_animation_spec(
            "an X/X Elemental creature, where X is ~'s power",
            &mut ParseContext::default(),
        )
        .expect("X/X where X is ~'s power must parse");

        // Dynamic P/T must be SourcePower (not CostXPaid).
        let expected_qty = QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope: crate::types::ability::ObjectScope::Source,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        };
        assert_eq!(
            spec.dynamic_power,
            Some(expected_qty.clone()),
            "dynamic_power must be SourcePower"
        );
        assert_eq!(
            spec.dynamic_toughness,
            Some(expected_qty),
            "dynamic_toughness must be SourcePower"
        );
        // Fixed P/T must be None (X/X is dynamic, not fixed).
        assert_eq!(spec.power, None);
        assert_eq!(spec.toughness, None);

        // Type list must include Creature and Elemental.
        assert!(
            spec.types.iter().any(|t| t == "Creature"),
            "must include Creature, got: {:?}",
            spec.types
        );
        assert!(
            spec.types.iter().any(|t| t == "Elemental"),
            "must include Elemental, got: {:?}",
            spec.types
        );

        // animation_modifications must emit SetPowerDynamic, SetToughnessDynamic with SourcePower.
        let mods = animation_modifications(&spec);
        assert!(
            mods.contains(&ContinuousModification::SetPowerDynamic {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    }
                }
            }),
            "must include SetPowerDynamic(SourcePower)"
        );
        assert!(
            mods.contains(&ContinuousModification::SetToughnessDynamic {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    }
                }
            }),
            "must include SetToughnessDynamic(SourcePower)"
        );
    }
}

#[cfg(test)]
mod test_all_creature_types_grant {
    use super::*;
    use crate::types::ability::ContinuousModification;

    fn spec(text: &str) -> AnimationSpec {
        parse_animation_spec(text, &mut ParseContext::default()).expect("animation spec")
    }

    /// CR 205.3m + CR 613.1d: the member classifier is the one place an
    /// animation grant list decides between the layer-4 type grant and a
    /// layer-6 keyword. "loses all creature types" is a removal, never a grant
    /// member, and no member maps to the Changeling keyword.
    #[test]
    fn grant_member_classifier_separates_type_grant_from_keywords() {
        assert_eq!(
            classify_animation_grant("all creature types"),
            Some(AnimationGrant::AllCreatureTypes)
        );
        assert_eq!(
            classify_animation_grant("vigilance"),
            Some(AnimationGrant::Keyword(Keyword::Vigilance))
        );
        assert_eq!(classify_animation_grant("loses all creature types"), None);
        assert_eq!(
            classify_animation_grant("changeling"),
            Some(AnimationGrant::Keyword(Keyword::Changeling)),
            "the printed keyword still maps"
        );
    }

    /// Every printed animation grant list lowers the same way: the type grant
    /// follows the `AddType Creature` it needs (CR 205.3d), and Changeling never
    /// appears. Each body is the printed "becomes …" object phrase, verbatim, with
    /// its duration removed. No printed animation puts the type grant before a
    /// keyword; Wings of Velis Vel's interior conjunct ("has base power and
    /// toughness 4/4, gains all creature types, and gains flying") is a
    /// coordinated predicate, not an animation, and is covered verbatim by
    /// `oracle_static::tests::all_creature_types_grant_conjunct_in_every_position`.
    #[test]
    fn every_animation_list_position_lowers_the_type_grant() {
        for (text, keyword, source) in [
            // "This land becomes a 2/2 creature with all creature types until
            // end of turn." The sole member.
            ("a 2/2 creature with all creature types", None, "Mutavault"),
            // "This land becomes a 4/3 creature with vigilance and all creature
            // types until end of turn." The last member after a keyword.
            (
                "a 4/3 creature with vigilance and all creature types",
                Some(Keyword::Vigilance),
                "Faceless Haven",
            ),
            // "This land becomes a 3/3 creature with vigilance and all creature
            // types."
            (
                "a 3/3 creature with vigilance and all creature types",
                Some(Keyword::Vigilance),
                "Soulstone Sanctuary",
            ),
        ] {
            let spec = spec(text);
            assert!(
                spec.grants.contains(&AnimationGrant::AllCreatureTypes),
                "{source} ({text}): {:?}",
                spec.grants
            );
            let mods = animation_modifications(&spec);
            let creature = mods
                .iter()
                .position(|m| {
                    *m == ContinuousModification::AddType {
                        core_type: CoreType::Creature,
                    }
                })
                .unwrap_or_else(|| panic!("{source} ({text}): no AddType Creature in {mods:?}"));
            let grant = mods
                .iter()
                .position(|m| *m == ContinuousModification::AddAllCreatureTypes)
                .unwrap_or_else(|| panic!("{source} ({text}): no type grant in {mods:?}"));
            assert!(creature < grant, "{source} ({text}): {mods:?}");
            assert!(
                !mods.contains(&ContinuousModification::AddKeyword {
                    keyword: Keyword::Changeling
                }),
                "{source} ({text}): {mods:?}"
            );
            if let Some(keyword) = keyword {
                assert!(
                    mods.contains(&ContinuousModification::AddKeyword { keyword }),
                    "{source} ({text}): {mods:?}"
                );
            }
        }
    }

    /// The "and it gains …" conjunct tail classifies with the same helper. The
    /// member list is Faceless Haven's and Soulstone Sanctuary's printed "with
    /// vigilance and all creature types".
    #[test]
    fn conjunct_tail_classifies_the_type_grant() {
        assert_eq!(
            parse_animation_conjunct_keywords("vigilance and all creature types"),
            Some(vec![
                ContinuousModification::AddKeyword {
                    keyword: Keyword::Vigilance
                },
                ContinuousModification::AddAllCreatureTypes,
            ])
        );
    }
}

#[cfg(test)]
mod test_card_type_statement {
    use super::*;
    use crate::parser::oracle::parse_oracle_text;

    /// Every `modifications` list in the parse of a card, in print order.
    fn lists(name: &str, types: &[&str], text: &str) -> Vec<Vec<ContinuousModification>> {
        fn walk(value: &serde_json::Value, out: &mut Vec<Vec<ContinuousModification>>) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, inner) in map {
                        if key == "modifications" {
                            out.push(serde_json::from_value(inner.clone()).unwrap());
                        }
                        walk(inner, out);
                    }
                }
                serde_json::Value::Array(items) => {
                    items.iter().for_each(|item| walk(item, out));
                }
                _ => {}
            }
        }
        let types: Vec<String> = types.iter().map(|t| t.to_string()).collect();
        let parsed = parse_oracle_text(text, name, &[], &types, &[]);
        let mut out = Vec::new();
        walk(&serde_json::to_value(&parsed).unwrap(), &mut out);
        out
    }

    fn set_lists(lists: &[Vec<ContinuousModification>]) -> Vec<Vec<CoreType>> {
        lists
            .iter()
            .flatten()
            .filter_map(|m| match m {
                ContinuousModification::SetCardTypes { core_types } => Some(core_types.clone()),
                _ => None,
            })
            .collect()
    }

    fn added(lists: &[Vec<ContinuousModification>]) -> Vec<CoreType> {
        lists
            .iter()
            .flat_map(|list| added_card_types(list))
            .collect()
    }

    /// CR 205.1a: a written card type with no retention replaces the types.
    #[test]
    fn a_written_card_type_replaces_the_card_types() {
        use CoreType::{Creature, Enchantment, Land};
        let cases: [(&str, &str, &str, Vec<CoreType>); 10] = [
            ("Opal Guardian", "Enchantment", "When an opponent casts a creature spell, if this permanent is an enchantment, this enchantment becomes a 3/4 Gargoyle creature with flying and protection from red.", vec![Creature]),
            ("Lurking Evil", "Enchantment", "Pay half your life, rounded up: This enchantment becomes a 4/4 Phyrexian Horror creature with flying.", vec![Creature]),
            ("Opal Acrolith", "Enchantment", "Whenever an opponent casts a creature spell, if this permanent is an enchantment, it becomes a 2/4 Soldier creature.\n{0}: This permanent becomes an enchantment.", vec![Creature, Enchantment]),
            ("Hidden Stag", "Enchantment", "Whenever an opponent plays a land, if this permanent is an enchantment, it becomes a 3/2 Elk Beast creature.\nWhenever you play a land, if this permanent is a creature, it becomes an enchantment.", vec![Creature, Enchantment]),
            ("Soul Sculptor", "Creature", "{1}{W}, {T}: Target creature becomes an enchantment and loses all abilities until a player casts a creature spell.", vec![Enchantment]),
            ("Hydro-Man, Fluid Felon", "Creature", "Whenever you cast a blue spell, if Hydro-Man is a creature, he gets +1/+1 until end of turn.\nAt the beginning of your end step, untap Hydro-Man. Until your next turn, he becomes a land and gains \"{T}: Add {U}.\" (He's not a creature during that time.)", vec![Land]),
            ("Arlinn, the Moon's Fury", "Planeswalker", "[+2]: Add {R}{G}.\n[0]: Until end of turn, Arlinn becomes a 5/5 Werewolf creature with trample, indestructible, and haste.", vec![Creature]),
            ("Sarkhan, the Dragonspeaker", "Planeswalker", "[+1]: Until end of turn, Sarkhan becomes a legendary 4/4 red Dragon creature with flying, indestructible, and haste. (He doesn't lose loyalty while he's not a planeswalker.)", vec![Creature]),
            ("Sarkhan the Masterless", "Planeswalker", "[+1]: Until end of turn, each planeswalker you control becomes a 4/4 red Dragon creature and gains flying.", vec![Creature]),
            ("The Multifaceted Phyrexian", "Creature", "Pay 1 life, Sacrifice another creature: Target creature an opponent controls becomes a 3/3 green Elk creature. (This effect lasts indefinitely.)", vec![Creature]),
        ];
        for (name, card_type, text, expected) in cases {
            let lists = lists(name, &[card_type], text);
            let set: Vec<CoreType> = set_lists(&lists).into_iter().flatten().collect();
            let mut set_sorted = set.clone();
            set_sorted.sort_by_key(|t| format!("{t:?}"));
            let mut expected = expected;
            expected.sort_by_key(|t| format!("{t:?}"));
            assert_eq!(set_sorted, expected, "{name}: {lists:?}");
            assert!(added(&lists).is_empty(), "{name}: {lists:?}");
        }
        let lists = lists(
            "Sarkhan, the Dragonspeaker",
            &["Planeswalker"],
            "[+1]: Until end of turn, Sarkhan becomes a legendary 4/4 red Dragon creature with flying, indestructible, and haste.",
        );
        assert!(lists.iter().flatten().any(|m| matches!(
            m,
            ContinuousModification::AddSupertype {
                supertype: Supertype::Legendary
            }
        )));
    }

    /// CR 613.2a: an as-enters choice that sets power and toughness is copiable,
    /// so its modes add the card type and leave other type effects in place.
    #[test]
    fn an_as_enters_choice_adds_its_card_type() {
        for (name, text) in [
            ("Primal Plasma", "As this creature enters, it becomes your choice of a 3/3 creature, a 2/2 creature with flying, or a 1/6 creature with defender."),
            ("Corrupted Shapeshifter", "Devoid (This card has no color.)\nAs this creature enters, it becomes your choice of a 3/3 creature with flying, a 2/5 creature with vigilance, or a 0/12 creature with defender."),
        ] {
            let lists = lists(name, &["Creature"], text);
            assert!(set_lists(&lists).is_empty(), "{name}: {lists:?}");
            assert_eq!(added(&lists), vec![CoreType::Creature; 3], "{name}: {lists:?}");
        }
    }

    /// CR 205.1b: every retention wording keeps `AddType`.
    #[test]
    fn a_retained_card_type_stays_additive() {
        use CoreType::{Creature, Enchantment, Land, Planeswalker};
        let cases: [(&str, &str, &str, Vec<CoreType>); 7] = [
            ("Treetop Village", "Land", "{1}{G}: This land becomes a 3/3 green Ape creature with trample until end of turn. It's still a land.", vec![Creature, Land]),
            ("Cavernous Maw", "Land", "{2}: This land becomes a 3/3 Elemental creature until end of turn. It's still a Cave land.", vec![Creature, Land]),
            ("Cacophony Unleashed", "Enchantment", "Whenever this enchantment or another enchantment you control enters, until end of turn, this enchantment becomes a legendary 6/6 Nightmare God creature with menace and deathtouch. It's still an enchantment.", vec![Creature, Enchantment]),
            ("Gideon, Champion of Justice", "Planeswalker", "[0]: Until end of turn, Gideon becomes a Human Soldier creature with power and toughness each equal to the number of loyalty counters on him and gains indestructible. He's still a planeswalker.", vec![Creature, Planeswalker]),
            ("Raging Ravine", "Land", "{2}{R}{G}: Until end of turn, this land becomes a 3/3 red and green Elemental creature with \"Whenever this creature attacks, put a +1/+1 counter on it.\" It's still a land.", vec![Creature]),
            ("Rude Awakening", "Sorcery", "Until end of turn, lands you control become 2/2 creatures that are still lands.", vec![Creature]),
            ("Animate Land", "Instant", "Until end of turn, target land becomes a 3/3 creature that's still a land.", vec![Creature]),
        ];
        for (name, card_type, text, expected) in cases {
            let lists = lists(name, &[card_type], text);
            assert!(set_lists(&lists).is_empty(), "{name}: {lists:?}");
            assert_eq!(added(&lists), expected, "{name}: {lists:?}");
            // Reach: the animation itself lowered.
            assert!(
                lists.iter().flatten().any(|m| matches!(
                    m,
                    ContinuousModification::SetPower { .. }
                        | ContinuousModification::AddSubtype { .. }
                )),
                "{name}: {lists:?}"
            );
        }
    }

    /// CR 205.1: an animation that writes no card type sets none.
    #[test]
    fn an_unwritten_card_type_sets_nothing() {
        for (name, card_type, text) in [
            ("Figure of Destiny", "Creature", "{R/W}: This creature becomes a Kithkin Spirit with base power and toughness 2/2."),
            ("Dance of the Skywise", "Instant", "Until end of turn, target creature you control becomes a blue Dragon Illusion with base power and toughness 4/4, loses all abilities, and gains flying."),
            ("Tenth District Hero", "Creature", "{1}{W}, Collect evidence 2: This creature becomes a Human Detective with base power and toughness 4/4 and gains vigilance."),
        ] {
            let lists = lists(name, &[card_type], text);
            assert!(set_lists(&lists).is_empty(), "{name}: {lists:?}");
            assert!(
                lists
                    .iter()
                    .flatten()
                    .any(|m| matches!(m, ContinuousModification::AddSubtype { .. })),
                "{name}: {lists:?}"
            );
        }
    }

    /// CR 205.1b: artifact creatures and "in addition" retain; a granted
    /// ability's text says nothing about the animation itself.
    #[test]
    fn artifact_creature_retains_and_quoted_text_is_not_read() {
        use CoreType::{Artifact, Creature};
        for (name, text) in [
            ("Karn's Touch", "Target noncreature artifact becomes an artifact creature with power and toughness each equal to its mana value until end of turn. (It retains its abilities.)"),
            ("Skilled Animator", "When this creature enters, target artifact you control becomes an artifact creature with base power and toughness 5/5 for as long as this creature remains on the battlefield."),
        ] {
            let lists = lists(name, &["Instant"], text);
            assert!(set_lists(&lists).is_empty(), "{name}: {lists:?}");
            assert_eq!(added(&lists), vec![Artifact, Creature], "{name}");
        }

        let statement = |text: &str| {
            parse_animation_spec(text, &mut ParseContext::default())
                .expect("animation spec")
                .card_types
        };
        assert_eq!(
            statement("a 3/3 Beast creature with \"If it's still a creature, draw a card.\""),
            CardTypeStatement::Replaced
        );
        assert_eq!(
            statement("a Zombie creature in addition to its other types"),
            CardTypeStatement::Retained
        );
        assert_eq!(statement("a green Frog"), CardTypeStatement::Unstated);
    }
}
