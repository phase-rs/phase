// CR 604 / CR 613 - shared static parser grammar utilities.

use super::anthem::PrintedSubject;
use super::evasion::combine_conditions;
use super::oracle_trigger::{with_card_qualifier, NthEventTimingKind};
#[allow(unused_imports)]
use super::prelude::*;
#[allow(unused_imports)]
use super::support::*;
use crate::parser::oracle_effect::parse_effect_chain_with_context_ability_root;
use crate::parser::oracle_nom::defender_exception;
use crate::parser::oracle_nom::defender_exception::DefenderExceptionSegment;
use crate::types::ability::PlayerFilter;
use crate::types::ability::TurnWindow;
use nom::character::complete::{alphanumeric1, char, digit1, one_of};
use nom::combinator::{all_consuming, map_res, not, opt, peek, recognize};
use nom::sequence::{delimited, pair, terminated};

/// CR 509.1b: "can't block X" is the whitelist "can block only attackers that
/// are not X" — the single inversion authority for every "can't block
/// <object>" reading (rule statics here; the shared restriction grammar
/// `parse_restriction_modes` for granted restrictions and for printed
/// enchanted/equipped predicates, e.g. Spectral Grasp's "Enchanted creature
/// can't block creatures you control.").
pub(crate) fn cant_block_object_mode(object: TargetFilter) -> StaticMode {
    StaticMode::BlockRestriction {
        filter: TargetFilter::Not {
            filter: Box::new(object),
        },
    }
}

/// CR 509.1b + CR 611.2c: "<population> can't block <source>" restricts one
/// attacker, so it is carried by the source as "can't be blocked by
/// <population>". Combat matches the population against each blocker as
/// blocks are declared, which also reaches creatures that enter later
/// (Sabertooth Alley Cat). `None` for any other mode, and for a subject that
/// names particular objects ("target creature").
pub(crate) fn source_cant_be_blocked_by_population(
    mode: &StaticMode,
    subject: &TargetFilter,
) -> Option<StaticMode> {
    let StaticMode::BlockRestriction {
        filter: TargetFilter::Not { filter: object },
    } = mode
    else {
        return None;
    };
    (matches!(object.as_ref(), TargetFilter::SelfRef) && subject.names_enumerable_population())
        .then(|| StaticMode::CantBeBlockedBy {
            filter: subject.clone(),
        })
}

/// Lower a parsed rule-static predicate into the runtime static mode.
///
/// `block_object` is the CR 509.1b OBJECT axis of a blocking prohibition —
/// "<subject> can't block **<object>**" — the blocker-side mirror of the
/// attack side's `attack_defended` defender scope (CR 508.1b). It is
/// meaningful only for [`RuleStaticPredicate::CantBlock`]; every other
/// predicate passes `None`.
pub(crate) fn lower_rule_static(
    predicate: RuleStaticPredicate,
    block_object: Option<TargetFilter>,
    affected: TargetFilter,
    description: &str,
) -> StaticDefinition {
    // CR 509.1b: a filtered object narrows the blanket prohibition to a subset
    // of attackers. `BlockRestriction` is a whitelist ("can block only
    // attackers matching filter"), so "can't block X" is exactly "can block
    // only things that are NOT X" — the same construction the compound
    // "can't attack you or block <object>" template already lowers to.
    if let (RuleStaticPredicate::CantBlock, Some(object)) = (predicate, block_object) {
        return StaticDefinition::new(cant_block_object_mode(object))
            .affected(affected)
            .description(description.to_string());
    }
    match predicate {
        RuleStaticPredicate::CantUntap => StaticDefinition::new(StaticMode::CantUntap)
            .affected(affected)
            .description(description.to_string()),
        RuleStaticPredicate::CantAttack => StaticDefinition::new(StaticMode::CantAttack)
            .affected(affected)
            .description(description.to_string()),
        RuleStaticPredicate::CantBlock => StaticDefinition::new(StaticMode::CantBlock)
            .affected(affected)
            .description(description.to_string()),
        RuleStaticPredicate::CantAttackOrBlock => {
            StaticDefinition::new(StaticMode::CantAttackOrBlock)
                .affected(affected)
                .description(description.to_string())
        }
        RuleStaticPredicate::CantCrew => StaticDefinition::new(StaticMode::CantCrew)
            .affected(affected)
            .description(description.to_string()),
        RuleStaticPredicate::CantBeActivated => {
            StaticDefinition::new(StaticMode::CantBeActivated {
                who: ProhibitionScope::AllPlayers,
                source_filter: TargetFilter::SelfRef,
                exemption: ActivationExemption::None,
                // CR 606.2: not kind-narrowed — blocks any activated ability.
                kind: None,
            })
            .affected(affected)
            .description(description.to_string())
        }
        RuleStaticPredicate::CantBeSacrificed => {
            StaticDefinition::new(StaticMode::Other("CantBeSacrificed".to_string()))
                .affected(affected)
                .description(description.to_string())
        }
        RuleStaticPredicate::MustAttack => StaticDefinition::new(StaticMode::MustAttack)
            .affected(affected)
            .description(description.to_string()),
        RuleStaticPredicate::MustBlock => StaticDefinition::new(StaticMode::MustBlock)
            .affected(affected)
            .description(description.to_string()),
        RuleStaticPredicate::MustBeBlocked => {
            StaticDefinition::new(StaticMode::MustBeBlocked { by: None })
                .affected(affected)
                .description(description.to_string())
        }
        RuleStaticPredicate::Goaded => StaticDefinition::new(StaticMode::Goaded)
            .affected(affected)
            .description(description.to_string()),
        RuleStaticPredicate::BlockOnlyCreaturesWithFlying => {
            StaticDefinition::new(StaticMode::BlockRestriction {
                filter: crate::types::statics::block_only_creatures_with_flying_filter(),
            })
            .affected(affected)
            .description(description.to_string())
        }
        RuleStaticPredicate::Shroud if rule_static_affected_is_player_scope(&affected) => {
            StaticDefinition::new(StaticMode::Shroud)
                .affected(affected)
                .description(description.to_string())
        }
        RuleStaticPredicate::Shroud => StaticDefinition::continuous()
            .affected(affected)
            .modifications(vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Shroud,
            }])
            .description(description.to_string()),
        RuleStaticPredicate::Hexproof if rule_static_affected_is_player_scope(&affected) => {
            StaticDefinition::new(StaticMode::Hexproof)
                .affected(affected)
                .description(description.to_string())
        }
        RuleStaticPredicate::Hexproof => StaticDefinition::continuous()
            .affected(affected)
            .modifications(vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Hexproof,
            }])
            .description(description.to_string()),
        RuleStaticPredicate::MayLookAtTopOfLibrary => {
            StaticDefinition::new(StaticMode::MayLookAtTopOfLibrary {
                library: crate::types::ability::ControllerRef::You,
            })
            .affected(affected)
            .description(description.to_string())
        }
        RuleStaticPredicate::LoseAllAbilities => StaticDefinition::continuous()
            .affected(affected)
            .modifications(vec![ContinuousModification::RemoveAllAbilities])
            .description(description.to_string()),
        RuleStaticPredicate::NoMaximumHandSize => {
            StaticDefinition::new(StaticMode::NoMaximumHandSize)
                .affected(affected)
                .description(description.to_string())
        }
        RuleStaticPredicate::MayPlayAdditionalLand => {
            StaticDefinition::new(StaticMode::MayPlayAdditionalLand)
                .affected(affected)
                .description(description.to_string())
        }
    }
}

pub(crate) fn rule_static_affected_is_player_scope(affected: &TargetFilter) -> bool {
    matches!(
        affected,
        TargetFilter::Player
            | TargetFilter::AllPlayers
            | TargetFilter::Controller
            | TargetFilter::OriginalController
            | TargetFilter::ScopedPlayer
            | TargetFilter::SpecificPlayer { .. }
            // CR 607.2d / CR 607.2m (by analogy): "players who last chose <anchor>"
            // is a player-scope subject for rule statics (Two Streams Facility's
            // land-drop grant).
            | TargetFilter::PlayerWhoChoseLabel { .. }
            | TargetFilter::SourceChosenPlayer
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringPlayer
            | TargetFilter::DefendingPlayer { .. }
    ) || matches!(
        affected,
        TargetFilter::Typed(TypedFilter {
            type_filters,
            controller: Some(_),
            properties,
        }) if type_filters.is_empty() && properties.is_empty()
    )
}

/// Determine player scope for "can't [verb]" patterns based on subject phrasing.
/// Handles "your opponents can't ...", "you can't ...", and "players can't ..." subjects.
pub(crate) fn parse_player_scope_filter(tp: &TextPair<'_>) -> TargetFilter {
    if nom_primitives::scan_contains(tp.lower, "your opponents")
        || nom_tag_tp(tp, "opponents").is_some()
    {
        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
    } else if nom_tag_tp(tp, "enchanted player").is_some()
        || nom_primitives::scan_contains(tp.lower, "enchanted player")
    {
        // CR 303.4e + CR 702.5d: Player Auras (Curse cycle) scope restrictions
        // to the player this Aura enchants.
        TargetFilter::AttachedTo
    } else if nom_tag_tp(tp, "you ").is_some()
        || nom_primitives::scan_contains(tp.lower, "you can't")
    {
        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You))
    } else {
        TargetFilter::Typed(TypedFilter::default())
    }
}

/// CR 119.7 + CR 119.8: Determine player scope for "[possessor] life total[s]
/// can't change" patterns. The possessor is a possessive noun phrase ("your",
/// "your opponents'", "each opponent's", "players'") rather than the bare
/// subject form handled by `parse_player_scope_filter`.
pub(crate) fn parse_life_total_scope_filter(lower: &str) -> TargetFilter {
    // Opponent possessives — scoped to opponents only.
    if nom_primitives::scan_contains(lower, "your opponents'")
        || nom_primitives::scan_contains(lower, "each opponent's")
        || nom_primitives::scan_contains(lower, "an opponent's")
    {
        return TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent));
    }
    // Self possessive — "your life total" / "your life totals" — scoped to controller.
    if nom_primitives::scan_contains(lower, "your life total") {
        return TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You));
    }
    // All-players plural — "players' life totals" / "each player's life total".
    if nom_primitives::scan_contains(lower, "players'")
        || nom_primitives::scan_contains(lower, "each player's")
    {
        return TargetFilter::Typed(TypedFilter::default());
    }
    // Default: all players (matches "Players' life totals can't change" etc.).
    TargetFilter::Typed(TypedFilter::default())
}

/// Extract zone names referenced in Oracle text.
/// Handles "graveyards", "libraries", "exile" and their singular/plural forms.
pub(crate) fn parse_zone_names_from_tp(tp: &TextPair) -> Vec<Zone> {
    let mut zones = Vec::new();
    if nom_primitives::scan_contains(tp.lower, "graveyard") {
        zones.push(Zone::Graveyard);
    }
    if nom_primitives::scan_contains(tp.lower, "librar") {
        zones.push(Zone::Library);
    }
    if nom_primitives::scan_contains(tp.lower, "exile") {
        zones.push(Zone::Exile);
    }
    zones
}

/// CR 601.3 + CR 601.2a: Parse a "from anywhere other than <zone>" casting
/// restriction into the explicit list of *prohibited* zones.
///
/// "Anywhere other than [hand]" is the inverse of `parse_zone_names_from_tp`'s
/// "from [zone-list]" form: it names the single zone a spell *may* be cast from,
/// so the prohibited set is "every cast-capable zone except that one". The only
/// zones a spell can be cast from are Hand, Graveyard, Library, Exile, and
/// Command (Stack/Battlefield are never cast-from zones — CR 601.2a moves a card
/// "from where it is to the stack"), so the complement of `allowed` over that set
/// is the prohibited list. Drannith Magistrate ("anywhere other than their
/// hands") and the static half of the Avatar's Wrath class collapse here.
///
/// Returns `None` when the restriction is not of the "anywhere other than" form,
/// so the caller falls back to the explicit zone-list parser.
pub(crate) fn parse_cast_from_anywhere_other_than_tp(tp: &TextPair) -> Option<Vec<Zone>> {
    if !nom_primitives::scan_contains(tp.lower, "from anywhere other than") {
        return None;
    }
    // Currently only the "their hand(s)" allowed-zone phrasing is printed. The
    // allowed zone is the hand; the prohibited set is its complement.
    let allowed = if nom_primitives::scan_contains(tp.lower, "their hand")
        || nom_primitives::scan_contains(tp.lower, "your hand")
    {
        Zone::Hand
    } else {
        return None;
    };
    Some(crate::parser::oracle_target::cast_capable_zones_except(
        allowed,
    ))
}

/// Parse a color name from Oracle text, delegating to the shared nom color combinator.
///
/// Accepts leading/trailing whitespace and requires complete consumption (no trailing text
/// beyond whitespace). This preserves the original behavior of the match-based implementation.
pub(crate) fn parse_named_color(text: &str) -> Option<ManaColor> {
    let lower = text.trim().to_ascii_lowercase();
    let (rest, color) = nom_primitives::parse_color.parse(&lower).ok()?;
    if rest.is_empty() {
        Some(color)
    } else {
        None
    }
}

/// CR 614.1b: Parse a step name from Oracle text using nom combinators.
pub(crate) fn parse_step_name_nom(input: &str) -> OracleResult<'_, Phase> {
    alt((
        value(Phase::Draw, tag("draw step")),
        value(Phase::Untap, tag("untap step")),
        value(Phase::Upkeep, tag("upkeep step")),
    ))
    .parse(input)
}

/// CR 205.2a: Check if a lowercase descriptor names a core card type that can modify
/// "creatures" (e.g., "artifact" in "artifact creatures"). Returns the TypeFilter if so.
/// Delegates to the existing nom type-word combinator for authoritative type recognition.
pub(crate) fn try_parse_core_type_descriptor(descriptor_lower: &str) -> Option<TypeFilter> {
    match nom_target::parse_type_filter_word(descriptor_lower) {
        Ok(("", tf)) => match tf {
            TypeFilter::Artifact
            | TypeFilter::Enchantment
            | TypeFilter::Land
            | TypeFilter::Planeswalker => Some(tf),
            _ => None, // "creature", "instant", "sorcery" are not creature modifiers
        },
        _ => None,
    }
}

/// Check that a string is one or more capitalized words.
/// Build a TypedFilter for a subtype, using the correct core type.
/// Uses `infer_core_type_for_subtype` to map artifact/land/enchantment subtypes
/// to their parent type instead of defaulting everything to Creature.
/// "Historic" is a quality (CR 700.6), and creature types named back to back
/// ("Eldrazi Spawn") are separate requirements (CR 205.3b).
pub(crate) fn typed_filter_for_subtype(subtype: &str) -> TypedFilter {
    use crate::types::ability::TypeFilter;
    // CR 205.4a + CR 205.3m: a compound "<supertype> <subtype>" descriptor
    // ("Legendary Human", "Snow Elf") peels its leading supertype word into a
    // `HasSupertype` property so the remainder resolves to the REAL subtype —
    // rather than fabricating a zero-match `Subtype("Legendary Human")` (General's
    // Enforcer "Legendary Humans you control", Kashi-Tribe Elite "Legendary
    // Snakes you control").
    if let Some((supertype, rest)) = split_leading_supertype(subtype) {
        let mut filter = typed_filter_for_subtype(rest);
        filter
            .properties
            .push(FilterProp::HasSupertype { value: supertype });
        return filter;
    }
    // CR 110.5a + CR 506.3: a bare battlefield descriptor ("Untapped", "Tapped",
    // "Attacking", …) used as a whole creature descriptor names a status the
    // creature HAS (CR 110.5a: "status is not a characteristic") or a combat role
    // it's in (CR 506.3), not a creature subtype — resolve it to a typed FilterProp
    // instead of fabricating a zero-match `Subtype("Untapped")` (Builder's
    // Blessing / Castle "Untapped creatures you control get +0/+2").
    if let Some(filter) = bare_status_creature_filter(subtype) {
        return filter;
    }
    // CR 700.6: "Historic" names a quality of the object, not a subtype (On the
    // Shoulders of Giants: "Historic creatures you control").
    // `parse_type_phrase_folding` reads the word only before a type word, which the
    // caller has cut off.
    if all_consuming(tag_no_case::<_, _, OracleError<'_>>("historic"))
        .parse(subtype)
        .is_ok()
    {
        return TypedFilter::creature().properties(vec![FilterProp::Historic]);
    }
    // CR 205.3b + CR 205.3m: creature types named back to back are separate
    // types (Broodwarden: "Eldrazi Spawn creatures you control").
    if let Some(types) = adjacent_creature_types(subtype) {
        let mut filter = TypedFilter::creature();
        filter.type_filters.extend(types);
        return filter;
    }
    if let Some(core_type) = infer_core_type_for_subtype(subtype) {
        let type_filter = match core_type {
            crate::types::card_type::CoreType::Artifact => TypeFilter::Artifact,
            crate::types::card_type::CoreType::Land => TypeFilter::Land,
            crate::types::card_type::CoreType::Enchantment => TypeFilter::Enchantment,
            _ => TypeFilter::Creature,
        };
        TypedFilter::new(type_filter).subtype(subtype.to_string())
    } else {
        TypedFilter::creature().subtype(subtype.to_string())
    }
}

/// CR 110.5a + CR 506.3: Recognize a bare battlefield descriptor ("untapped",
/// "tapped", "attacking", "blocking", "transformed", "suspected") used as a whole
/// creature descriptor and resolve it to a creature filter carrying the matching
/// `FilterProp`. These name a permanent's status (CR 110.5, "not a characteristic"
/// per CR 110.5a) or its combat role (CR 506.3), never a creature subtype.
/// Reuses the `parse_combat_status_prefix`
/// allowlist (appending a space to satisfy its prefix-boundary rule, then
/// requiring the whole word be consumed) so "Untapped creatures you control"
/// filters on `FilterProp::Untapped` rather than a zero-match `Subtype("Untapped")`.
fn bare_status_creature_filter(descriptor: &str) -> Option<TypedFilter> {
    let with_space = format!("{} ", descriptor.to_lowercase());
    let (prop, consumed) = crate::parser::oracle_target::parse_combat_status_prefix(&with_space)?;
    (consumed == with_space.len()).then(|| TypedFilter::creature().properties(vec![prop]))
}

/// CR 205.4a: Peel a leading supertype word off a compound "<supertype>
/// <subtype>" subject descriptor ("Legendary Human", "Snow Elf"), returning the
/// supertype and the original-case remainder. Returns `None` for a bare
/// supertype (no following subtype) or a descriptor with no leading supertype,
/// so a plain subtype falls through to the subtype path unchanged.
fn split_leading_supertype(descriptor: &str) -> Option<(Supertype, &str)> {
    let lower = descriptor.to_lowercase();
    // Consume the supertype word AND its separating space atomically: a bare
    // supertype (no following subtype) fails the trailing ` ` and declines here,
    // so a plain subtype falls through to the subtype path unchanged.
    let (rest_lower, supertype) = terminated(
        nom_target::parse_supertype_word,
        tag::<_, _, OracleError<'_>>(" "),
    )
    .parse(&lower)
    .ok()?;
    let rest = descriptor[descriptor.len() - rest_lower.len()..].trim();
    (!rest.is_empty()).then_some((supertype, rest))
}

/// CR 205.3b + CR 205.3m: the creature types a descriptor names back to back
/// ("Eldrazi Spawn"). `parse_type_phrase_folding` owns that reading and keeps
/// the two-word "Time Lord" whole. `None` for a single subtype.
fn adjacent_creature_types(descriptor: &str) -> Option<Vec<TypeFilter>> {
    let (filter, rest) = parse_type_phrase_folding(descriptor);
    let TargetFilter::Typed(typed) = filter else {
        return None;
    };
    (rest.trim().is_empty()
        && typed.controller.is_none()
        && typed.properties.is_empty()
        && typed.type_filters.len() > 1
        && typed
            .type_filters
            .iter()
            .all(|filter| matches!(filter, TypeFilter::Subtype(_))))
    .then_some(typed.type_filters)
}

pub(crate) fn is_capitalized_words(s: &str) -> bool {
    let trimmed = s.trim();
    !trimmed.is_empty()
        && trimmed
            .split_whitespace()
            .all(|w| w.chars().next().is_some_and(|c| c.is_uppercase()))
}

/// CR 205.3m: Parse a capitalized-subtype list of the form
/// `<Subtype>[ (or|and)[ a] <Subtype>]*` followed by space-delimited predicate text.
/// Returns (filter, remainder_starting_at_predicate). Invoked AFTER the caller has
/// already consumed a leading `"<subject> that's a "` prefix.
///
/// For a single subtype → `TargetFilter::Typed(typed_filter_for_subtype(X).controller(You))`.
/// For multiple → `TargetFilter::Or` of per-subtype typed filters (all controller=You).
/// Plural subtypes are normalized via `parse_subtype`.
pub(crate) fn try_parse_thats_a_subtype_list(input: &str) -> Option<(TargetFilter, &str)> {
    use nom::multi::separated_list1;

    fn parse_subtype_word(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
        use nom::bytes::complete::take_while1;
        let (rest, word) = take_while1(|c: char| c.is_alphabetic() || c == '-').parse(input)?;
        if !word.chars().next().is_some_and(|c| c.is_uppercase()) {
            return Err(nom::Err::Error(nom::error::Error::new(
                input,
                nom::error::ErrorKind::Fail,
            )));
        }
        Ok((rest, word))
    }

    fn parse_conjunction(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
        alt((tag(" or a "), tag(" and a "), tag(" or "), tag(" and "))).parse(input)
    }

    let (rest, words): (&str, Vec<&str>) = separated_list1(parse_conjunction, parse_subtype_word)
        .parse(input)
        .ok()?;
    // Predicate must follow a space
    let predicate = rest.strip_prefix(' ')?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    if predicate.is_empty() {
        return None;
    }
    let filters: Vec<TargetFilter> = words
        .iter()
        .map(|w| {
            let canonical = parse_subtype(w)
                .map(|(c, _)| c)
                .unwrap_or_else(|| w.to_string());
            TargetFilter::Typed(typed_filter_for_subtype(&canonical).controller(ControllerRef::You))
        })
        .collect();
    let filter = if filters.len() == 1 {
        filters.into_iter().next()?
    } else {
        TargetFilter::Or { filters }
    };
    Some((filter, predicate))
}

/// CR 604.1 + CR 611.3a + CR 613.1f: a non-Continuous restriction primary
/// (e.g. `CantBeBlocked`) may be conjoined with a trailing keyword grant
/// ("can't be blocked and has shroud."). A single `StaticDefinition` can carry
/// only one `StaticMode`, so when the primary is NON-Continuous and a trailing
/// "and has <kw-list>" clause is present, emit a companion `Continuous` def for
/// the recovered keyword(s), inheriting the primary's suffix condition.
///
/// GAP-1 guard: only appends a companion when the primary is non-Continuous —
/// benign Continuous lines ("gets +1/+1 and has trample and lifelink") are
/// already merged into one def by `parse_continuous_modifications` and must NOT
/// be split.
pub(crate) fn with_keyword_companion(
    primary: StaticDefinition,
    predicate: &str,
    affected: &TargetFilter,
    description: &str,
    suffix_cond: Option<&StaticCondition>,
) -> Vec<StaticDefinition> {
    if matches!(primary.mode, StaticMode::Continuous) {
        return vec![primary];
    }
    let mut companion_mods = Vec::new();
    if let Some(keyword_text) = extract_keyword_clause(predicate) {
        for part in split_keyword_list(keyword_text.trim().trim_end_matches('.')) {
            push_grant_clause_modifications(&mut companion_mods, part.as_ref(), None);
        }
    }
    if companion_mods.is_empty() {
        return vec![primary];
    }
    let mut companion = StaticDefinition::continuous()
        .affected(affected.clone())
        .modifications(companion_mods)
        .description(description.to_string());
    if let Some(cond) = suffix_cond {
        companion.condition = Some(cond.clone());
    }
    vec![primary, companion]
}

/// CR 613.1f + CR 611.3a: Parse a comma-and list of "<keyword> if <condition>"
/// clauses (Multiclass Baldric: "lifelink if you control a Cleric, deathtouch
/// if you control a Rogue, ..."). The successful parse IS the detector — no
/// `contains`. The leading "has " prefix is stripped by the caller.
pub(crate) fn parse_conditional_keyword_list(
    input: &str,
) -> OracleResult<'_, Vec<(Keyword, StaticCondition)>> {
    separated_list1(
        // Oxford-comma tolerant: longest separator first.
        alt((tag(", and "), tag(" and "), tag(", "))),
        nom::sequence::pair(
            map_keyword_run,
            preceded(tag(" if "), parse_attached_condition_run),
        ),
    )
    .parse(input)
}

/// Parse a single keyword spelled as a run of alphabetic words, returning the
/// mapped `Keyword`. Consumes greedily up to (but not including) " if ".
pub(crate) fn map_keyword_run(input: &str) -> OracleResult<'_, Keyword> {
    let (rest, word) = take_until::<_, _, OracleError<'_>>(" if ").parse(input)?;
    match map_keyword(word.trim()) {
        Some(kw) => Ok((rest, kw)),
        None => Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::MapRes,
        ))),
    }
}

/// Parse a condition run up to the next list separator (", " / " and ") or the
/// end of input, delegating the recovered text to `parse_attached_static_condition`.
///
/// `take_until(", ")` is tried before `take_until(" and ")` and both before the
/// `rest` fallback: a `, ` separator (also the prefix of `, and `) terminates the
/// clause first; the bare ` and ` form is the joiner of the final two members;
/// `rest` captures the last member, which has no trailing separator. The
/// recovered span is a single subtype-presence condition with no embedded
/// separators, so the shortest non-empty match is always the correct boundary.
pub(crate) fn parse_attached_condition_run(input: &str) -> OracleResult<'_, StaticCondition> {
    let (remaining, cond_span) = alt((
        take_until::<_, _, OracleError<'_>>(", "),
        take_until(" and "),
        rest,
    ))
    .parse(input)?;
    let cond_text = cond_span.trim().trim_end_matches('.');
    match parse_attached_static_condition(cond_text) {
        Some(cond) => Ok((remaining, cond)),
        None => Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::MapRes,
        ))),
    }
}

/// Parse the predicate of an enchanted/equipped grant, handling:
/// - Non-standard keyword phrasings: "can attack as though it had haste", "can't be blocked"
/// - Conditional grants: "gets +1/+1 as long as you control a Wizard"
/// - Compound restriction + keyword grants: "can't be blocked and has shroud"
/// - Per-subtype conditional keyword lists: "lifelink if you control a Cleric, ..."
/// - Turn-gated alternatives: "has deathtouch during your turn. Otherwise, it has reach."
/// - Standard continuous grants: "gets +N/+M", "has keyword", "for each", "where X is"
///
/// Returns a `Vec` because compound forms produce more than one
/// `StaticDefinition` (a single `StaticDefinition` carries only one
/// `StaticMode`). Simple lines return a length-1 vec; unparsed lines an empty
/// vec.
///
/// CR 509.1c: Capture the inner "<quality>" of a filtered "must be blocked by
/// <quality> if able" lure conjunct.
///
/// The BARE form ("must be blocked if able" → `StaticMode::MustBeBlocked { by:
/// None }`) is modeled by `try_split_and_must_attack_block` /
/// `RuleStaticPredicate::MustBeBlocked`. The FILTERED form ("must be blocked by
/// a Dalek if able", "must be blocked by an Eldrazi if able") lowers to the
/// parameterized `StaticMode::MustBeBlocked { by: Some(filter) }`. This
/// combinator captures ONLY the filtered form — the `tag("must be blocked by ")`
/// requires the "by " that the bare form lacks — and returns the inner quality
/// span; the caller parses it into a `TargetFilter`. The successful combinator
/// parse IS the detector (no `contains`/`find` dispatch).
pub(crate) fn parse_must_be_blocked_by_quality(input: &str) -> OracleResult<'_, &str> {
    let (rest, _) = tag("must be blocked by ").parse(input)?;
    let (after, inner) = take_until(" if able").parse(rest)?;
    let (after, _) = tag(" if able").parse(after)?;
    Ok((after, inner))
}

/// CR 509.1c + CR 105.4: Lower a captured "<quality>" span (e.g.
/// "a Dalek", "an Eldrazi", "a creature of the chosen color") to the blocker
/// `TargetFilter`. Composes the SAME quality combinators `CantBeBlockedBy` uses
/// (`parse_chosen_qualifier_subject`, then `parse_filter_phrase_union`). Returns
/// `None` when the quality fails to constrain the blocker at all — either
/// `TargetFilter::Any` or the empty `Typed` filter the leg grammar yields for
/// an UNRECOGNIZED noun — so an unparseable requirement is never silently
/// weakened to "any blocker satisfies".
fn must_be_blocked_quality_to_filter(quality: &str) -> Option<TargetFilter> {
    // Operate on the lowercase quality (mirrors the `CantBeBlockedBy` path, whose
    // `filter_text` is a slice of the already-lowercased predicate). `TextPair`
    // requires `lower` to be the lowercase of `original`, so pair them honestly
    // even when the caller passes mixed-case input (e.g. a direct unit test).
    let quality_lower = quality.to_lowercase();
    let quality_tp = TextPair::new(quality, &quality_lower);
    // CR 509.1c + CR 608.2c (issue #10364): the captured span is a filter and
    // nothing else, so read it through the SAME authority the CR 509.1b
    // restriction path uses. The shape that needs it is a separator following
    // the quality's own trailing suffix - "creatures with power 2 or less
    // and/or Walls" - which the leg grammar's early union loop runs before and
    // therefore never sees.
    //
    // `BlockFilterPhrase` is what makes `filter_constrains_blocker`'s contract
    // ("decline rather than weaken") true for a dropped disjunct too: an
    // unreadable "and/or" leg is `DroppedDisjunct`, which returns `None` here,
    // so a STRICTER-than-printed CR 509.1c requirement is never published.
    // Reading only the filter would not catch it - `filter_constrains_blocker`
    // inspects the filter alone and accepts any non-empty `Typed`.
    //
    // The article-led disjunct ("a Dalek and/or a Wall") is the live shape for
    // this grammar, since the qualities it captures are article-led.
    // `fold_type_union`'s continuation guard is `starts_with_type_word`, which
    // has no article arm, so that leg is not folded - it is DECLINED, as an
    // honest gap. Folding it would mean composing
    // `oracle_target::fold_article_led_type_union` into the continuation guard;
    // no printed card needs that yet.
    let filter = match parse_chosen_qualifier_subject(&quality_tp) {
        Some(chosen) => BlockFilterPhrase::from_whole_phrase_filter(chosen),
        None => parse_block_filter_phrase(&quality_lower),
    };
    let BlockFilterPhrase::Filter { filter, .. } = filter else {
        return None;
    };
    filter_constrains_blocker(&filter).then_some(filter)
}

/// CR 509.1c: Does `filter` actually narrow the set of legal blockers? An
/// unconstrained filter — `TargetFilter::Any`, or an empty `Typed` carrying no
/// type, property, or controller constraint (what `parse_type_phrase_folding` returns for
/// an unrecognized noun like "a splorf") — matches every blocker and therefore
/// expresses no quality requirement. Lowering such a filter into a
/// `MustBeBlocked { by }` would silently degrade "must be blocked by <X>" to
/// "must be blocked by anything"; rejecting it lets callers surface the gap.
fn filter_constrains_blocker(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Any => false,
        TargetFilter::Typed(typed) => {
            !typed.type_filters.is_empty()
                || !typed.properties.is_empty()
                || typed.controller.is_some()
        }
        _ => true,
    }
}

/// CR 509.1c: Parse a filtered "must be blocked by <quality> if able" span
/// anchored at the start of `input` → the blocker `TargetFilter`. Used by the
/// conditional attached-grant path (Ace's Baseball Bat) where the residual
/// conjunct is already isolated. Returns `None` for the bare form or an
/// unrecognized quality.
pub(crate) fn parse_must_be_blocked_by_filter(input: &str) -> Option<TargetFilter> {
    let (_, quality) = parse_must_be_blocked_by_quality(input).ok()?;
    must_be_blocked_quality_to_filter(quality)
}

/// CR 509.1c: Classification of a scanned "must be blocked by <quality> if able"
/// conjunct. Distinguishes an ABSENT conjunct (no `Some`) from a PRESENT one,
/// and within present, whether the quality is recognized vs. unrecognized — so
/// the un-gated attached-grant path can surface an `Unimplemented` residual for
/// an unrecognized quality instead of silently dropping the block requirement.
pub(crate) enum MustBeBlockedByConjunct {
    /// The quality lowered to a recognized blocker `TargetFilter`.
    Recognized(TargetFilter),
    /// The conjunct is present but its quality is unrecognized (would weaken to
    /// `TargetFilter::Any`). Carries the reconstructed conjunct text so the
    /// requirement can be surfaced as an `Unimplemented` residual diagnostic —
    /// never silently dropped.
    Unrecognized(String),
}

/// Scan the predicate for a filtered "must be blocked by <quality> if able"
/// conjunct at any word boundary and classify it. The successful combinator
/// parse IS the detector — `scan_at_word_boundaries` tries
/// `parse_must_be_blocked_by_quality` at each word start, so there is no
/// `contains`/`find` dispatch. Returns `None` when only the bare form or no lure
/// is present.
pub(crate) fn extract_must_be_blocked_by_conjunct(
    predicate: &str,
) -> Option<MustBeBlockedByConjunct> {
    let lower = predicate.to_lowercase();
    let quality =
        nom_primitives::scan_at_word_boundaries(&lower, parse_must_be_blocked_by_quality)?;
    Some(match must_be_blocked_quality_to_filter(quality) {
        Some(filter) => MustBeBlockedByConjunct::Recognized(filter),
        None => {
            MustBeBlockedByConjunct::Unrecognized(format!("must be blocked by {quality} if able"))
        }
    })
}

/// CR 509.1c: Build the sibling `Effect::Unimplemented` residual for an attached
/// grant conjunct the typed static modes can't model. Carried inside a
/// `GrantAbility` continuous modification so coverage flags the gap (stable
/// category key `"attached_grant_unmodeled_conjunct"`) and the swallow check
/// defers, rather than silently dropping the requirement. Shared by the gated
/// (`try_parse_inverted_attached_combat_grant`) and un-gated attached-grant
/// paths so both surface unrecognized conjuncts identically.
pub(crate) fn attached_grant_unmodeled_conjunct_residual(
    affected: TargetFilter,
    residual_text: &str,
) -> StaticDefinition {
    StaticDefinition::continuous()
        .affected(affected)
        .modifications(vec![ContinuousModification::GrantAbility {
            definition: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                crate::types::ability::Effect::unimplemented(
                    "attached_grant_unmodeled_conjunct",
                    residual_text.to_string(),
                ),
            )),
        }])
        .description(residual_text.to_string())
}

/// CR 611.3 + CR 611.3a: the restriction modes an attached ("enchanted/equipped
/// creature") predicate hosts on its Aura/Equipment source. Targeting
/// prohibitions are excluded: they keep their condition and companion grants
/// through the shared suffix/composition path.
fn attached_restriction_modes(predicate_lower: &str) -> Option<Vec<StaticMode>> {
    parse_restriction_modes(predicate_lower).filter(|modes| {
        !modes
            .iter()
            .any(|mode| matches!(mode, StaticMode::CantBeTargeted { .. }))
    })
}

/// CR 509.1b + CR 611.3a: peel a terminal "and can't/cannot <restriction>"
/// conjunct off an attached predicate ("has base power and toughness 1/1 and
/// can't block Detectives" — Burden of Proof's Otherwise tail). The
/// restriction is an effect of the source's static ability, not an ability
/// the creature gains (CR 613.1f), so it is hosted on the source like every
/// other attached restriction. The remainder must be one whole restriction
/// that `parse_restriction_modes` reads; anything else declines.
fn split_trailing_restriction_conjunct<'a>(
    predicate: &TextPair<'a>,
) -> Option<(TextPair<'a>, Vec<StaticMode>)> {
    let (before, _, rest) = nom_primitives::scan_preceded(predicate.lower, |i| {
        terminated(
            tag::<_, _, OracleError<'_>>("and "),
            peek(alt((tag("can't "), tag("cannot ")))),
        )
        .parse(i)
    })?;
    let modes = attached_restriction_modes(rest.trim_end().trim_end_matches('.'))?;
    let (head, _) = predicate.split_at(before.len());
    Some((head.trim_end(), modes))
}

/// CR 509.1b + CR 604.1 + CR 611.3a + CR 613.1f: Enchanted/equipped predicate dispatch.
pub(crate) fn parse_enchanted_equipped_predicate(
    predicate: &str,
    affected: TargetFilter,
    description: &str,
) -> Vec<StaticDefinition> {
    let pred_lower = predicate.to_lowercase();
    let pred_tp = TextPair::new(predicate, &pred_lower);

    // --- PATTERN 3b: "<head>. Otherwise, [it] <tail>" alternative ---
    // CR 508.1c + CR 509.1b + CR 604.1 + CR 611.3a + CR 613.1f: the head keeps
    // its own gate and every definition of the tail is gated on the complement.
    // The head's gate is a turn window (Hunter's Blowgun: "Equipped creature has
    // deathtouch during your turn. Otherwise, it has reach.") or an "as long as"
    // condition (Bonds of Faith: "Enchanted creature gets +2/+2 as long as it's a
    // Human. Otherwise, it can't attack or block.").
    // (The `type VE<'a>` alias this function carried was consumed only by the
    // CR 702.3b two-`tag` `alt` that now delegates to the shared recognizer.)
    if let Some((head_tp, tail_tp)) = pred_tp
        .split_around(". otherwise, ")
        .or_else(|| pred_tp.split_around(". otherwise "))
    {
        let head = head_tp.original.trim();
        // CR 604.1: the head carries the gating turn condition
        // ("has deathtouch during your turn"). Strip it to DuringYourTurn, then
        // parse the bare keyword grant.
        let (head_predicate, turn_condition) = strip_suffix_turn_condition(head);
        if let Some(mut primary) = parse_continuous_gets_has(
            &head_predicate,
            affected.clone(),
            description,
            PrintedSubject::Other,
        ) {
            // Recover the head's EFFECTIVE gating condition (CR 611.3a — the
            // companion must be the strict complement of whatever gates the head):
            //   (a) a trailing turn condition ("during your turn") stripped above
            //       → DuringYourTurn (Hunter's Blowgun); or
            //   (b) an "as long as <cond>" condition carried on the parsed head def
            //       (e.g. Clutch of Undeath "gets +3/+3 as long as it's a Zombie");
            //       `parse_continuous_gets_has` populates `primary.condition` from
            //       its own " as long as " split.
            // If neither is present there is no recoverable head condition: do NOT
            // emit an unconditional companion (that would apply both clauses at
            // once). Bail out of PATTERN 3b so the line falls through to the
            // single-def path, preventing any regression on unanticipated
            // "otherwise" phrasings.
            let head_condition = turn_condition.clone().or_else(|| primary.condition.clone());
            if let Some(head_condition) = head_condition {
                // The head def retains its own gating condition: for the turn case
                // re-assert it; for the as-long-as case it is already preserved.
                primary.condition = Some(head_condition.clone());
                // The tail may start with "it " / "it has " — strip both to reach
                // the bare attached predicate, then re-add "has " so the grant
                // grammar sees a verb.
                let tail_lower = tail_tp.lower;
                let tail_orig = tail_tp.original;
                let tail_predicate =
                    if let Some(rest) = nom_tag_lower(tail_orig, tail_lower, "it has ") {
                        format!("has {rest}")
                    } else if let Some(rest) = nom_tag_lower(tail_orig, tail_lower, "it ") {
                        rest.to_string()
                    } else {
                        tail_orig.trim().to_string()
                    };
                let tail_lower = tail_predicate.to_lowercase();
                let tail_pair = TextPair::new(&tail_predicate, &tail_lower);
                // CR 509.1b + CR 611.3a: a trailing restriction conjunct of the
                // Otherwise tail is hosted on the source under the same complement
                // gate (Burden of Proof's "… and can't block Detectives"); it must not
                // ride the companion's modifications as a layer-6 grant, which a later
                // ability-removing effect would erase (CR 613.1f).
                let (companion_tail, restriction_modes) =
                    split_trailing_restriction_conjunct(&tail_pair)
                        .unwrap_or((tail_pair, Vec::new()));
                // The tail is an attached predicate like any other, so RE-ENTER
                // this function on it: a sentence that is entirely a restriction
                // ("can't attack or block" — Bonds of Faith) comes back as
                // source-hosted statics. The input is strictly shorter, so the
                // recursion ends. An unread tail returns an empty vec; fall
                // through then, so that Armament of Nyx ("Otherwise, prevent
                // all damage that would be dealt by enchanted creature.")
                // keeps its `Unrecognized` condition as a visible gap.
                let mut companions = parse_enchanted_equipped_predicate(
                    companion_tail.original,
                    affected.clone(),
                    description,
                );
                if !companions.is_empty() {
                    companions.extend(restriction_modes.into_iter().map(|mode| {
                        StaticDefinition::new(mode)
                            .affected(affected.clone())
                            .description(description.to_string())
                    }));
                    // CR 611.3a: every companion is gated on the strict complement
                    // of the head's effective condition, conjoined with any
                    // condition of its own, so the two sentences never apply
                    // simultaneously.
                    let otherwise = StaticCondition::Not {
                        condition: Box::new(head_condition),
                    };
                    let mut defs = vec![primary];
                    for mut companion in companions {
                        if let Some(gate) =
                            combine_conditions(companion.condition.take(), Some(otherwise.clone()))
                        {
                            attach_gated_condition(&mut companion, gate, head);
                        }
                        defs.push(companion);
                    }
                    return defs;
                }
            }
        }
    }

    // --- PATTERN 3a: "[has ]<kw> if <cond>, <kw> if <cond>, ..." list ---
    // CR 613.1f + CR 611.3a: per-subtype conditional keyword grants. Each clause
    // becomes a Continuous{AddKeyword} gated on its own condition. The combinator
    // parse IS the detector (no contains). Multiclass Baldric.
    {
        let list_input = nom_tag_lower(&pred_lower, &pred_lower, "has ").unwrap_or(&pred_lower);
        if let Ok((rest, pairs)) = parse_conditional_keyword_list(list_input) {
            if rest.trim().trim_end_matches('.').is_empty() && pairs.len() > 1 {
                return pairs
                    .into_iter()
                    .map(|(kw, cond)| {
                        StaticDefinition::continuous()
                            .affected(affected.clone())
                            .modifications(vec![ContinuousModification::AddKeyword { keyword: kw }])
                            .condition(cond)
                            .description(description.to_string())
                    })
                    .collect();
            }
        }
    }

    // CR 502.3: enchanted/equipped host untap restriction with optional trailing
    // "if …" / "as long as …" (Venarian Gold, Winter's Rest canonical rewrite).
    if nom_primitives::scan_contains(&pred_lower, "doesn't untap during")
        || nom_primitives::scan_contains(&pred_lower, "don\u{2019}t untap during")
    {
        if let Some(predicate) = parse_rule_static_predicate(predicate) {
            let mut def = lower_rule_static(predicate, None, affected.clone(), description);
            if matches!(predicate, RuleStaticPredicate::CantUntap) {
                if let Some((_, after_cond)) = pred_tp.split_around(" as long as ") {
                    let condition_text = after_cond.original.trim().trim_end_matches('.');
                    // CR 502.3: this "as long as" split bypasses
                    // `extract_cant_untap_condition`, so it must apply the shared
                    // untap-step enforceability gate itself — otherwise a
                    // scoped-designation or payment-continuation leaf reaching
                    // THIS path would still be a false green.
                    def.condition = Some(
                        parse_attached_static_condition(condition_text)
                            .map(|condition| gate_cant_untap_condition(condition, condition_text))
                            .unwrap_or_else(|| {
                                unparsed_gate_condition(
                                    condition_text,
                                    ConditionGatePolarity::Positive,
                                )
                            }),
                    );
                } else if let Some(condition) = extract_cant_untap_condition(&pred_lower) {
                    // CR 502.3 + CR 611.3a: "it" is the enchanted creature
                    // (Venarian Gold).
                    def.condition = Some(rebind_source_object_quantities_to_recipient(
                        condition,
                        &pred_lower,
                    ));
                }
            }
            return vec![def];
        }
    }

    // CR 611.2 + CR 701.27: restriction-only enchanted/equipped predicates
    // ("can't attack, block, or transform" — Bound by Moonsilver class). Must
    // precede continuous-grant parsing, which would otherwise return an empty vec
    // and let the line fall through to a SelfRef combat lock on the Aura source.
    // CR 611.3a: targeting prohibitions retain their condition and companion
    // grants through the shared suffix/composition path below.
    if let Some(modes) = attached_restriction_modes(pred_lower.trim().trim_end_matches('.')) {
        return modes
            .into_iter()
            .map(|mode| {
                StaticDefinition::new(mode)
                    .affected(affected.clone())
                    .description(description.to_string())
            })
            .collect();
    }

    // --- Non-standard keyword phrasings (check before continuous grants) ---

    // CR 702.10: "can attack as though it had haste" → AddKeyword(Haste)
    if nom_primitives::scan_contains(&pred_lower, "can attack as though it had haste") {
        return vec![StaticDefinition::continuous()
            .affected(affected)
            .modifications(vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Haste,
            }])
            .description(description.to_string())];
    }

    // CR 509.1b: "can't be blocked" on enchanted/equipped creature
    //
    // Only peel a trailing static-grant " unless " rider (Heroic Defiance:
    // "gets +3/+3 unless it shares a color…") when the split point sits OUTSIDE a
    // quoted/granted ability. A granted ability's own inner "unless" (e.g. Sunken
    // Field's "Counter target spell unless its controller pays {1}") must stay
    // with the quoted text. `split_around_outside_quotes` is the single authority
    // for that rule.
    let unless_split = pred_tp.split_around_outside_quotes(" unless ");
    // The gap text travels with the condition so the acceptance gate downstream
    // can label the deferral with the exact clause it could not enforce. The
    // clause's grammatical polarity no longer has to travel with it: the
    // enforcement-point remedy (`static_helpers::unenforceable_gate_marker`) is
    // inert in both directions, so `attach_gated_condition` needs only the text.
    let (body_tp, suffix_condition, gap_text) = if let Some((body_tp, condition_tp)) = unless_split
    {
        (
            body_tp,
            super::shared::parse_unless_static_condition(&pred_tp, Some(&affected)).map(
                |condition| {
                    rebind_source_object_quantities_to_recipient(condition, condition_tp.original)
                },
            ),
            condition_tp
                .original
                .trim()
                .trim_end_matches('.')
                .to_string(),
        )
    } else if let Some((body_tp, condition_tp)) =
        pred_tp.split_around_outside_quotes(" as long as ")
    {
        let condition_text = condition_tp.original.trim().trim_end_matches('.');
        (
            body_tp,
            Some(parse_attached_static_condition(condition_text).unwrap_or(
                StaticCondition::Unrecognized {
                    text: condition_text.to_string(),
                },
            )),
            condition_text.to_string(),
        )
    } else {
        (pred_tp, None, String::new())
    };
    let body_lower = body_tp.lower;

    // CR 702.3b + CR 508.1c: "can attack [<class>] as though
    // <pronoun> didn't have defender" on an attached subject (and on the plural
    // subjects the creatures-you-control prefix handler at line ~620 routes here).
    // Shares ONE recognizer with the non-attached static production, the
    // effect-side production and both conjunctive grammars.
    //
    // This arm sits BELOW the trailing-condition split so a printed
    // `" as long as …"` / `" unless …"` rider is peeled by the SAME machinery the
    // sibling evasion arms use, then conjoined with any class the interposed
    // segment carries. It previously sat ABOVE the split and matched a PREFIX of
    // the unsplit predicate, which silently DISCARDED that rider and published an
    // unconditional permission — an enchanted/equipped subject could attack with
    // no regard for a condition this parser can represent.
    //
    // The recognizer is still a PREFIX match, and it must stay one: an
    // all-consuming policy here makes the arm decline, the line fall through, and
    // the `AddKeyword(Defender)` inverse win. What changed is WHAT it is offered —
    // the split's body rather than the whole predicate. Animate Wall, whose tail is
    // ".", takes the no-rider path and is unmoved; guarded by
    // `attached_subject_production_still_fires_with_a_trailing_rider` and
    // `attached_subject_defender_exception_keeps_its_trailing_condition`.
    if let Some((segment, rest)) =
        defender_exception::parse_defender_exception_predicate(body_lower)
    {
        // CR 702.3b: DECLINE the duration form outright rather than falling
        // through. "Enchanted creature can attack THIS TURN as though it didn't
        // have defender" is a TEMPORARY exception to Defender; the generic
        // continuous parser below reads the tail as a grant and emits
        // `AddKeyword(Defender)` — the exact INVERSE of the printed permission,
        // and the #8785 defect shape on a sibling grammar.
        //
        // An empty `Vec` means "not parsed here": callers fall back to
        // `parse_static_line` (production (b)), which declines this form too, so
        // the line ends up UNPARSED and visible as a coverage gap instead of
        // silently reversed. That is the honest answer for a shape no corpus card
        // prints as a static line, and it makes the two static productions agree
        // rather than disagree. Guarded by
        // `defender_exception_duration_form_is_declined_by_both_static_productions`.
        if matches!(segment, DefenderExceptionSegment::DurationAdverbial) {
            return Vec::new();
        }
        {
            let mut def = StaticDefinition::new(StaticMode::CanAttackWithDefender)
                .affected(affected.clone())
                .description(description.to_string());
            // ONE conjoin authority, shared with the non-attached production.
            if let Some(condition) =
                combine_conditions(segment.permission_condition(), suffix_condition.clone())
            {
                if suffix_condition.is_some() {
                    // A printed trailing gate participates, so route the result
                    // through the shared enforcement-point remedy: a gate this
                    // parser cannot represent on `CanAttackWithDefender` becomes
                    // the inert marker and the permission fails CLOSED.
                    attach_gated_condition(&mut def, condition, &gap_text);
                } else {
                    // No printed rider: unchanged from base, and NOT routed through
                    // the remedy, which would re-wrap an already-inert terminal with
                    // an empty gap text and lose the clause it names.
                    def = def.condition(condition);
                }
            }

            // CR 702.3b: a RULES-BEARING remainder must not be dropped. The
            // recognizer returns unconsumed input, and base bound it as `_rest`
            // and discarded it — so "Enchanted creature can attack as though it
            // didn't have defender AND HAS FLYING." kept the permission and lost
            // the flying grant, while coverage reported the card as supported.
            // This is the same defect the non-attached production composes around;
            // fixing it there and not here fixed the instance rather than the class.
            //
            // The companion is parsed by RE-ENTERING this production on the peeled
            // remainder with the SAME `affected` — it is the authority for attached
            // predicates, so "has flying" is already its job. The recursion is on a
            // strictly shorter input that no longer contains the defender clause,
            // so it cannot re-enter this arm forever.
            //
            // If the conjunction or the companion cannot be modelled, DECLINE the
            // whole clause (empty vec) rather than emit a partial: callers fall
            // back and the line shows as an unimplemented gap. A partial prefix
            // must not be green. Guarded by
            // `attached_subject_rules_bearing_remainder_composes_or_declines`.
            let tail = rest.trim().trim_end_matches('.').trim();
            if !tail.is_empty() {
                let Some(companion_pred) = nom_tag_lower(tail, tail, "and ") else {
                    return Vec::new();
                };
                let companions = parse_enchanted_equipped_predicate(
                    companion_pred,
                    affected.clone(),
                    description,
                );
                if companions.is_empty() {
                    return Vec::new();
                }
                // CR 508.1c: the printed trailing gate governs EVERY
                // conjunct, not just the first. The recursion above is handed
                // `companion_pred`, which comes from the body AFTER the trailing
                // condition was split off — so a companion never sees that gate on
                // its own, and composing without re-applying it grants the
                // companion UNCONDITIONALLY while the permission stays gated.
                // "…can attack as though it didn't have defender AND HAS FLYING as
                // long as you control a Mountain" would grant flying with no
                // Mountain. That is a fail-OPEN, and it is the same conjoin rule
                // the non-attached composer already applies to both halves.
                //
                // `combine_conditions` so a companion carrying its own inner
                // condition CONJOINS rather than being overwritten, and
                // `attach_gated_condition` so a gate unrepresentable on the
                // companion's mode fails CLOSED exactly as it does on the
                // permission. Guarded by the conditional-companion fixture in
                // `attached_subject_rules_bearing_remainder_composes_or_declines`.
                let mut composed = vec![def];
                for mut companion in companions {
                    if let Some(gate) = suffix_condition.clone() {
                        if let Some(merged) =
                            combine_conditions(companion.condition.clone(), Some(gate))
                        {
                            attach_gated_condition(&mut companion, merged, &gap_text);
                        }
                    }
                    composed.push(companion);
                }
                return composed;
            }
            return vec![def];
        }
    }

    if nom_tag_lower(body_lower, body_lower, "can't be blocked").is_some() {
        // "can't be blocked except by" → CantBeBlockedExceptBy
        if let Some(rest) = nom_tag_lower(body_lower, body_lower, "can't be blocked except by ") {
            // Fail closed on a dropped disjunct, and it MUST be a `return`: the
            // blanket `CantBeBlocked` form at the end of this block is the
            // fall-through, so skipping the arm would publish total
            // unblockability (see `classify_block_exception`).
            let Some(kind) = classify_block_exception(rest) else {
                return Vec::new();
            };
            let mut def = StaticDefinition::new(StaticMode::CantBeBlockedExceptBy { kind })
                .affected(affected.clone())
                .description(description.to_string());
            if let Some(condition) = &suffix_condition {
                attach_gated_condition(&mut def, condition.clone(), &gap_text);
            }
            let companion_condition = def.condition.clone();
            return with_keyword_companion(
                def,
                body_tp.original,
                &affected,
                description,
                companion_condition.as_ref(),
            );
        }
        // CR 509.1b: "can't be blocked by <filter>" → CantBeBlockedBy
        if let Some(rest) = nom_tag_lower(body_lower, body_lower, "can't be blocked by ") {
            let filter_text = rest.trim_end_matches('.');
            // CR 105.4 + CR 608.2c (issue #327): see parallel comment in
            // `parse_static_line_inner`'s CantBeBlockedBy branch.
            let filter_text_tp = TextPair::new(filter_text, filter_text);
            // CR 509.1b + CR 608.2c (issue #10364): the tail after "by " is the
            // whole blocker filter, so fold its union legs - a leg's own trailing
            // suffix ("creatures with power 2 or less and/or Walls") closes the
            // leg before the leg grammar's early union loop can see the
            // separator.
            let phrase = match parse_chosen_qualifier_subject(&filter_text_tp) {
                Some(chosen) => BlockFilterPhrase::from_whole_phrase_filter(chosen),
                None => parse_block_filter_phrase(filter_text),
            };
            // Coverage honesty, and it MUST be a `return`, not a skipped arm:
            // the blanket `CantBeBlocked` form below is this function's
            // fall-through, and it carries no `Unrecognized` marker when the line
            // has no gate - so skipping the arm would publish total
            // unblockability behind a green `supported: true`.
            if matches!(phrase, BlockFilterPhrase::DroppedDisjunct) {
                return Vec::new();
            }
            if let BlockFilterPhrase::Filter { filter, .. } = phrase {
                let mut def = StaticDefinition::new(StaticMode::CantBeBlockedBy { filter })
                    .affected(affected.clone())
                    .description(description.to_string());
                if let Some(condition) = &suffix_condition {
                    attach_gated_condition(&mut def, condition.clone(), &gap_text);
                }
                let companion_condition = def.condition.clone();
                return with_keyword_companion(
                    def,
                    body_tp.original,
                    &affected,
                    description,
                    companion_condition.as_ref(),
                );
            }
        }
        // CR 509.1b + CR 118.12a: the blanket evasion form. Awesome Presence
        // ("Enchanted creature can't be blocked unless defending player pays {3}
        // for each creature they control that's blocking it") lands here with an
        // `UnlessPay` gate, and `CantBeBlocked` is NOT in the combat-tax
        // enforcement set — CR 509.1c's payment is offered only for
        // `CantAttack`/`CantBlock`/`CantAttackOrBlock` (see
        // `combat::combat_tax_mode_matches`), never at block declaration against
        // an evasion static. The gate therefore defers it to an honest gap
        // instead of a condition the defending player is never prompted to
        // satisfy.
        let mut def = StaticDefinition::new(StaticMode::CantBeBlocked)
            .affected(affected.clone())
            .description(description.to_string());
        if let Some(condition) = &suffix_condition {
            attach_gated_condition(&mut def, condition.clone(), &gap_text);
        }
        let companion_condition = def.condition.clone();
        return with_keyword_companion(
            def,
            body_tp.original,
            &affected,
            description,
            companion_condition.as_ref(),
        );
    }

    // --- "can't be the target of ..." with a source-kind / quality qualifier ---
    // CR 115.1: not expressible by `CantBeTargeted { who }`; fail closed.
    if crate::parser::oracle_keyword::is_source_qualified_cant_be_targeted(body_lower) {
        return vec![super::evasion::source_qualified_cant_be_targeted_gap(
            affected,
            description,
        )];
    }

    // --- "can't be the target of spells or abilities [your opponents control]" ---
    // CR 702.18a / CR 702.11b / CR 109.5: Descriptive targeting prohibition.
    if let Some(scope) = crate::parser::oracle_keyword::classify_cant_be_targeted(body_lower) {
        let who = match scope {
            crate::parser::oracle_keyword::CantBeTargetedScope::AnyPlayer => {
                crate::types::statics::ProhibitionScope::AllPlayers
            }
            crate::parser::oracle_keyword::CantBeTargetedScope::OpponentsOnly => {
                crate::types::statics::ProhibitionScope::Opponents
            }
        };
        let mut def = StaticDefinition::new(StaticMode::CantBeTargeted { who })
            .affected(affected.clone())
            .description(description.to_string());
        if let Some(condition) = &suffix_condition {
            attach_gated_condition(&mut def, condition.clone(), &gap_text);
        }
        let companion_condition = def.condition.clone();
        return with_keyword_companion(
            def,
            body_tp.original,
            &affected,
            description,
            companion_condition.as_ref(),
        );
    }

    // --- Conditional grants: split "as long as" before passing to continuous parser ---
    // Handles both "gets +1/+1 as long as ..." and "has flying as long as ..."
    //
    // This branch re-splits `pred_tp` rather than reusing the `suffix_condition`
    // computed above, because the `" unless "` split is tried FIRST: a predicate
    // carrying BOTH riders reaches here with `body_tp` cut at the `"unless"` seam,
    // and only this second split isolates the grant from the `"as long as"` tail.
    // The split is quote-aware for the same reason the `" unless "` peel is: a
    // granted ability's own inner `"as long as"` must stay with its quoted text.
    if let Some((before_cond, after_cond)) = pred_tp.split_around_outside_quotes(" as long as ") {
        let continuous_text = before_cond.original;
        let condition_text = after_cond.original.trim().trim_end_matches('.');
        if let Some(mut def) = parse_continuous_gets_has(
            continuous_text,
            affected.clone(),
            description,
            PrintedSubject::Other,
        ) {
            let condition = parse_attached_static_condition(condition_text).unwrap_or(
                StaticCondition::Unrecognized {
                    text: condition_text.to_string(),
                },
            );
            // CR 611.3a + CR 118.12a: same enforcement-point bar as the evasion
            // branches above and the whole-predicate default below. `StaticMode::
            // Continuous` runs in the layer pipeline (CR 613), which offers no
            // optional-payment round-trip, so a CR 118.12a `UnlessPay` leaf —
            // which `parse_attached_static_condition` accepts from a bare
            // `"you pay {N}"` tail with no `"unless"` prefix — is unsatisfiable
            // here and is deferred to the honest gap marker instead of being
            // reported as a supported gate.
            //
            // The marker is INERT (`static_helpers::unenforceable_gate_marker`),
            // which matters most on this route: `Continuous` is a GRANT, so a
            // gate that read `true` forever would hand the enchanted creature an
            // unconditional P/T or keyword bonus the printed card confers only
            // on payment. `layers` already evaluates the ungated `UnlessPay` leaf
            // to `false`, so deferring it keeps the grant off rather than
            // switching it on. Covered by
            // `game::layers`'s `conditional_grant_with_unenforceable_payment_gate_does_not_apply`.
            attach_gated_condition(&mut def, condition, condition_text);
            return vec![def];
        }
    }

    // --- STANDARD DEFAULT (GAP-1 regression guard): whole-predicate continuous
    // parse. "gets +N/+M and has trample and lifelink" is merged into ONE
    // Continuous def by `parse_continuous_modifications`, so it returns here and
    // is NEVER split. ---
    {
        let mut defs = Vec::new();
        // CR 611.3a: parse the grant from the unless/as-long-as-stripped body and
        // attach any trailing `suffix_condition` (Heroic Defiance: "gets +3/+3
        // unless it shares a color with the most common color among all
        // permanents"), rather than parsing the whole predicate and dropping it.
        if let Some(mut def) = parse_continuous_gets_has(
            body_tp.original,
            affected.clone(),
            description,
            PrintedSubject::Other,
        ) {
            if let Some(condition) = &suffix_condition {
                // Same enforcement-point bar as the evasion branches above: a
                // CR 118.12a payment gate on a `Continuous` grant has no prompt
                // anywhere in the engine, so it is deferred rather than accepted.
                attach_gated_condition(&mut def, condition.clone(), &gap_text);
            }
            defs.push(def);
        }
        // CR 509.1c: "<grant> and must be blocked by <filter> if able"
        // (Slayer's Cleaver: "Equipped creature gets +3/+1 and must be blocked
        // by an Eldrazi if able."). `parse_continuous_modifications` models the
        // P/T/keyword grant; this branch models the filtered blocking
        // requirement as the typed `MustBeBlocked { by: Some(filter) }` static
        // (unconditional — this non-conditional path has no "as long as" gate).
        match extract_must_be_blocked_by_conjunct(predicate) {
            Some(MustBeBlockedByConjunct::Recognized(filter)) => {
                defs.push(
                    StaticDefinition::new(StaticMode::MustBeBlocked { by: Some(filter) })
                        .affected(affected.clone())
                        .description(description.to_string()),
                );
            }
            // CR 509.1c: the lure conjunct is present but its quality is
            // unrecognized (would weaken to `TargetFilter::Any`). Surface an
            // `Unimplemented` residual so coverage flags the gap — mirroring the
            // gated path (`try_parse_inverted_attached_combat_grant`) — instead
            // of silently dropping the blocking requirement.
            Some(MustBeBlockedByConjunct::Unrecognized(residual)) => {
                defs.push(attached_grant_unmodeled_conjunct_residual(
                    affected.clone(),
                    &residual,
                ));
            }
            None => {}
        }
        defs
    }
}

pub(crate) fn push_dynamic_pt_modifications(
    modifications: &mut Vec<ContinuousModification>,
    power: i32,
    toughness: i32,
    quantity: QuantityExpr,
) {
    if power != 0 {
        modifications.push(ContinuousModification::AddDynamicPower {
            value: scale_pt_quantity(power, &quantity),
        });
    }
    if toughness != 0 {
        modifications.push(ContinuousModification::AddDynamicToughness {
            value: scale_pt_quantity(toughness, &quantity),
        });
    }
}

pub(crate) fn scale_pt_quantity(amount: i32, quantity: &QuantityExpr) -> QuantityExpr {
    match amount {
        1 => quantity.clone(),
        -1 => QuantityExpr::Multiply {
            factor: -1,
            inner: Box::new(quantity.clone()),
        },
        n => QuantityExpr::Multiply {
            factor: n,
            inner: Box::new(quantity.clone()),
        },
    }
}

/// What a "lose(s) <object>" predicate (or the "has/have no abilities" form)
/// names. Parser-local — maps to one `ContinuousModification` each.
///
/// Two object shapes share the one lose-verb head: the "all [other] abilities,
/// card types, creature types, and land types" enumeration, and the singular
/// CR 113.10 self-reference "this ability".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LossMember {
    Abilities,
    CardTypes,
    CreatureTypes,
    /// CR 205.3i: land types (Alpine Moon, Lithoform Blight, Ultima, Origin of
    /// Oblivion — "loses all land types and abilities").
    LandTypes,
    /// CR 113.10 + CR 602.1: the ONE activated ability whose own resolution says
    /// so — "this creature loses this ability". Produced today by the thirteen
    /// Licids, where it heads the compound "loses this ability and becomes an
    /// Aura enchantment with enchant creature" (Flanking Licid's "becomes a
    /// creature enchantment that reads \"…\" instead of a creature" variant
    /// included). Great Fang Chroniclers prints the same clause as an
    /// intra-sentence ", then this creature loses this ability" tail, which
    /// `split_comma_clause_boundary` does not yet cut, so it reaches this arm
    /// only through the two-sentence parser tests in
    /// `oracle_effect/tests.rs`.
    /// CR 113.10 is the authorizing rule and names this exact predicate: "an
    /// effect that removes an ability will state that the object 'loses' that
    /// ability." Singular where `Abilities` is total.
    ThisAbility,
}

/// CR 205.1a + CR 205.3i + CR 613.1d/f: Parse a "lose(s) <object>" predicate at
/// the start of `input` (lowercase).
///
/// The lose-verb head is factored out of both objects it can take, so the
/// conjugation axis is matched once:
///
/// * "all [other] <list>" — a comma-and enumeration of `abilities` /
///   `card types` / `creature types` / `land types` in any subset and order, so
///   `separated_list1` over a four-way `alt` covers every combination. The
///   literal substrings "loses all other card types" never appear contiguously
///   in the Oxford-comma form, so whole-phrase `tag()` arms would be dead code.
///   None of the four tags share a prefix, so `alt` ordering carries no hazard.
/// * "this ability" — CR 113.10's singular self-reference (the thirteen Licids;
///   Great Fang Chroniclers once its ", then" tail is chunked). CR 113.10: "An
///   effect that removes an ability will state that the object 'loses' that
///   ability." Disjoint from the "all " head, so the two arms cannot shadow
///   each other.
///
/// "has/have no abilities" (Xu-Ifit, Osteoharmonist) is the "has" form of the
/// same ability removal and yields `LossMember::Abilities`.
pub(crate) fn parse_loss_enumeration(input: &str) -> OracleResult<'_, Vec<LossMember>> {
    alt((
        preceded(
            alt((tag("loses "), tag("lose "))),
            alt((
                preceded(
                    alt((tag("all other "), tag("all "))),
                    separated_list1(
                        // Oxford-comma tolerant: longest separator first so ", and "
                        // is not pre-consumed by ", ".
                        alt((tag(", and "), tag(" and "), tag(", "))),
                        alt((
                            value(LossMember::Abilities, tag("abilities")),
                            value(LossMember::CardTypes, tag("card types")),
                            value(LossMember::CreatureTypes, tag("creature types")),
                            value(LossMember::LandTypes, tag("land types")),
                        )),
                    ),
                ),
                // CR 113.10 + CR 602.1: the singular form names the one printed
                // activated ability the clause belongs to, not a category.
                value(vec![LossMember::ThisAbility], tag("this ability")),
            )),
        ),
        value(vec![LossMember::Abilities], parse_has_no_abilities),
    ))
    .parse(input)
}

/// CR 613.1f: "has/have no abilities" — the "has" form of an ability-removing
/// effect (layer 6). Maps to the same member as "loses all abilities".
fn parse_has_no_abilities(input: &str) -> OracleResult<'_, ()> {
    value((), (alt((tag("has "), tag("have "))), tag("no abilities"))).parse(input)
}

/// Scan `lower` for a "loses all [other] ..." enumeration (or the "has/have no
/// abilities" form) at any word boundary (the clause appears mid-string in
/// "is a [type] ... and it loses all ...") and return the parsed loss members.
/// The successful parse is the detector — no `contains()`.
pub(crate) fn scan_loss_enumeration(lower: &str) -> Vec<LossMember> {
    nom_primitives::scan_at_word_boundaries(lower, parse_loss_enumeration).unwrap_or_default()
}

/// Opening anchors for a nested single-quoted granted ability inside a
/// double-quoted grant body. Grant verbs are mid-sentence and lowercase in
/// Oracle text; ` and '` covers chained grants (Old-Growth Troll: `'{T}: …' and
/// '{1}, {T}, …'`).
const NESTED_ABILITY_QUOTE_OPENERS: [&str; 5] =
    [" have '", " has '", " gain '", " gains '", " and '"];

/// Find the next nested single-quoted ability span as `(open_quote, close_quote)`
/// indices (both point at the `'` delimiter). Each opener is tried from
/// `search_from`; the earliest match wins. The closing quote is the next `'`
/// after the opener — never `rfind`, so multiple chained grants promote
/// independently.
fn next_nested_ability_quote_span(body: &str, search_from: usize) -> Option<(usize, usize)> {
    let mut next_open: Option<usize> = None;
    for anchor in NESTED_ABILITY_QUOTE_OPENERS {
        if let Some(rel) = body[search_from..].find(anchor) {
            let abs_open = search_from + rel + anchor.len() - 1;
            next_open = Some(next_open.map_or(abs_open, |cur| cur.min(abs_open)));
        }
    }
    let open_quote = next_open?;
    let content_start = open_quote + 1;
    // Digital-only Alchemy (no CR entry): the closer is the next `'` that is
    // NOT a mid-word apostrophe. A naive first-quote close breaks on
    // contractions inside the granted ability (Bloodrage Alpha's boon: "…
    // you don't control.'" closed at "don", corrupting the granted trigger
    // and stranding "t control.'"). A `'` with word characters on BOTH sides
    // is always an apostrophe, never a delimiter; the genuine closer follows
    // sentence punctuation (`.'`) or whitespace.
    let bytes = body.as_bytes();
    let mut rel_close = None;
    for (i, ch) in body[content_start..].char_indices() {
        if ch != '\'' {
            continue;
        }
        let abs = content_start + i;
        let prev_word = abs
            .checked_sub(1)
            .and_then(|p| bytes.get(p))
            .is_some_and(|b| b.is_ascii_alphanumeric());
        let next_word = bytes
            .get(abs + 1)
            .is_some_and(|b| b.is_ascii_alphanumeric());
        if prev_word && next_word {
            continue;
        }
        rel_close = Some(i);
        break;
    }
    let close_quote = content_start + rel_close?;
    Some((open_quote, close_quote))
}

/// A granted ability may nest one quote level deep inside a double-quoted grant
/// body (Koth emblem: `Mountains you control have '{T}: …'`; Roar saga chapter
/// II: `Creatures you control have '{T}: Add {R}, {G}, or {W}.'`; Old-Growth
/// Troll / Harold and Bob: `Enchanted Forest has '{T}: …' and '{1}, {T}, …'`).
/// Downstream grant parsers recognise only double-quoted ability bodies — single
/// quotes are ambiguous with apostrophes — so promote each nested pair to double
/// quotes independently. Openers are anchored on grant verbs (`have '` / `has '`
/// / `gain '` / `gains '`) or chained ` and '` so a possessive apostrophe in the
/// subject phrase is never mistaken for the delimiter.
pub(crate) fn promote_nested_ability_quotes(body: &str) -> String {
    let mut pairs = Vec::new();
    let mut search_from = 0;
    while let Some((open_quote, close_quote)) = next_nested_ability_quote_span(body, search_from) {
        pairs.push((open_quote, close_quote));
        search_from = close_quote + 1;
    }
    if pairs.is_empty() {
        return body.to_string();
    }
    let mut promoted = String::with_capacity(body.len());
    let mut last = 0;
    for (open_quote, close_quote) in pairs {
        promoted.push_str(&body[last..open_quote]);
        promoted.push('"');
        promoted.push_str(&body[open_quote + 1..close_quote]);
        promoted.push('"');
        last = close_quote + 1;
    }
    promoted.push_str(&body[last..]);
    promoted
}

pub(crate) fn strip_quoted_segments(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut in_quote = false;
    for ch in text.chars() {
        if ch == '"' {
            if !in_quote {
                remove_trailing_quote_connector(&mut output);
            }
            in_quote = !in_quote;
            output.push(' ');
        } else if in_quote {
            output.push(' ');
        } else {
            output.push(ch);
        }
    }
    output
}

pub(crate) fn remove_trailing_quote_connector(text: &mut String) {
    let trimmed_len = text.trim_end().len();
    text.truncate(trimmed_len);
    for connector in [" and", " or"] {
        if text.ends_with(connector) {
            let new_len = text.len() - connector.len();
            text.truncate(new_len);
            break;
        }
    }
    text.push(' ');
}

/// CR 613.4c: Scan text for "get(s) +X/+X" and resolve X via where_x_expression.
/// Returns AddDynamicPower + AddDynamicToughness modifications if found.
/// CR 613.4c: Parse a variable P/T modifier pattern like "+x/+x", "-x/-0", "+0/-x".
/// Returns (power_sign, power_is_x, toughness_sign, toughness_is_x) and remaining text.
/// CR 613.4c: parse a variable P/T grant body "±P/±T" where each axis is either
/// the variable X (dynamic — returned as `None`) or a fixed integer magnitude
/// (returned as `Some(n)`, `n >= 0`). Accepting a fixed magnitude alongside X is
/// what lets a MIXED grant like Cranial Ram "+X/+1" parse: previously each axis
/// was restricted to `x`/`0`, so the fixed `+1` failed `digit`-matching and the
/// whole pattern was rejected, dropping the equip static. The sign is returned
/// separately per axis so the caller applies it uniformly to the dynamic
/// One axis of a variable P/T grant: a fixed integer magnitude, the primary
/// variable `x`, or the secondary variable `y`. `y` is meaningful only on a
/// "+X/+Y" pump whose two axes bind to different quantities (Aspect of Wolf);
/// the caller must accept a distinct `y` axis only when a paired
/// "where X is <A>, and Y is <B>" binding was structurally parsed — otherwise
/// the pattern is left unsupported (Snowblind's `-X/-Y`, whose X/Y are defined
/// by later conditional sentences, must NOT synthesize a cost-X static).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PtAxisMag {
    Fixed(i32),
    VarX,
    VarY,
}

/// Parsed axes of a variable P/T grant: `(p_sign, p_mag, t_sign, t_mag)`.
type VariablePtAxes = (i32, PtAxisMag, i32, PtAxisMag);

pub(crate) fn parse_variable_pt_pattern(
    input: &str,
) -> nom::IResult<&str, VariablePtAxes, OracleError<'_>> {
    fn axis(input: &str) -> nom::IResult<&str, (i32, PtAxisMag), OracleError<'_>> {
        let (rest, sign) = alt((value(-1i32, tag("-")), value(1i32, tag("+")))).parse(input)?;
        let (rest, mag) = alt((
            value(PtAxisMag::VarX, tag("x")),
            value(PtAxisMag::VarY, tag("y")),
            map_res(digit1, |d: &str| d.parse::<i32>().map(PtAxisMag::Fixed)),
        ))
        .parse(rest)?;
        Ok((rest, (sign, mag)))
    }
    let (rest, (p_sign, p_mag)) = axis(input)?;
    let (rest, _) = tag("/").parse(rest)?;
    let (rest, (t_sign, t_mag)) = axis(rest)?;
    Ok((rest, (p_sign, p_mag, t_sign, t_mag)))
}

pub(crate) fn parse_fixed_pt_in_text(lower: &str) -> Option<(i32, i32)> {
    // CR 613.4c: Layer 7c additive P/T grant — "gets/has +N/+M". The copula
    // ("has"/"have") is accepted alongside "gets"/"get" so equip/anthem lines
    // that phrase the grant as "Equipped creature has +2/+2 and has …"
    // (Tinfoil Helm) resolve to the same additive modification as "gets +2/+2".
    nom_primitives::scan_at_word_boundaries(lower, |input| {
        let (rest, _) = alt((
            tag::<_, _, OracleError<'_>>("gets "),
            tag::<_, _, OracleError<'_>>("get "),
            tag::<_, _, OracleError<'_>>("has "),
            tag::<_, _, OracleError<'_>>("have "),
        ))
        .parse(input)?;
        // sign-required: "protection"/"flying"/etc. after "has " fail here.
        let (rest, pt) = nom_primitives::parse_pt_modifier.parse(rest)?;
        // CR 122.1a + CR 613.4c: a "+N/+M counter" is a counter placement, NOT a
        // static P/T grant — exclude it so counter-placement lines (e.g. Melira,
        // Sylvok Outcast "can't have -1/-1 counters put on them") do not misfire
        // into an anthem. This counter-suffix guard is the load-bearing exclusion:
        // `scan_at_word_boundaries` retries at every word, so a front "can't have"
        // lookahead would be positionally ineffective; the suffix guard here is
        // what actually rejects the counter-placement class.
        peek(not(preceded(
            space0,
            alt((tag("counters"), tag("counter"))),
        )))
        .parse(rest)?;
        Ok((rest, pt))
    })
}

/// CR 205.4a + CR 205.4b: recognize a "... is <supertype>" grant riding on an
/// attached-subject predicate body and return the granted supertype. Supertypes
/// are additive (CR 205.4b) and are never card types. Generalizes the former
/// legendary-only recognizer to every CR 205.4a supertype via
/// [`nom_target::parse_supertype_word`] (Legendary/Basic/Snow), so Glittering
/// Frost ("Enchanted land is snow.") and In Bolas's Clutches ("Enchanted
/// permanent is legendary.") both flow through this ONE seam:
/// `parse_continuous_modifications` pushes `AddSupertype { supertype }` for the
/// returned supertype.
///
/// Scans at word boundaries so the grant is still found when it is one conjunct
/// of a compound aura predicate ("... is legendary, gets +1/+1, and has
/// flying"). `parse_supertype_word` consumes no trailing boundary by contract,
/// so the `peek(not(alphanumeric1))` guard rejects a longer word that merely
/// starts with a supertype (e.g. "snow" in "snowman").
pub(crate) fn parse_supertype_grant(lower: &str) -> Option<Supertype> {
    nom_primitives::scan_at_word_boundaries(lower, |input| {
        let (rest, _) = tag::<_, _, OracleError<'_>>("is ").parse(input)?;
        let (rest, supertype) = nom_target::parse_supertype_word(rest)?;
        peek(not(alphanumeric1::<_, OracleError<'_>>)).parse(rest)?;
        Ok((rest, supertype))
    })
}

pub(crate) fn parse_clause_before_optional_period(input: &str) -> OracleResult<'_, &str> {
    terminated(alt((take_until("."), rest)), opt(tag("."))).parse(input)
}

pub(crate) fn split_type_retention_clause(input: &str) -> Option<(&str, CoreType)> {
    let (descriptor, retention_clause) =
        nom_primitives::scan_split_at_phrase(input, |i| parse_type_retention_clause(i))?;
    let (_, retained_core_type) = parse_type_retention_clause(retention_clause).ok()?;
    Some((descriptor, retained_core_type))
}

pub(crate) fn parse_type_retention_clause(input: &str) -> OracleResult<'_, CoreType> {
    let (input, is_plural) = alt((
        value(false, alt((tag("it's still "), tag("that's still ")))),
        value(true, tag("they're still ")),
        // CR 205.1b: relative-clause retention attached to a plural/singular
        // subject — "[plural] that are still lands", "[singular] that is still
        // a land". Distinct from the standalone-sentence forms above so the
        // animation building block can keep land/artifact types when the
        // retention rides on the same clause rather than a new sentence.
        value(true, tag("that are still ")),
        value(false, tag("that is still ")),
    ))
    .parse(input)?;

    let (input, _) = if is_plural {
        (input, None)
    } else {
        let (input, article) = opt(nom_primitives::parse_article).parse(input)?;
        (input, article)
    };

    alt((
        value(CoreType::Artifact, alt((tag("artifact"), tag("artifacts")))),
        value(CoreType::Battle, alt((tag("battle"), tag("battles")))),
        value(CoreType::Creature, alt((tag("creature"), tag("creatures")))),
        value(
            CoreType::Enchantment,
            alt((tag("enchantment"), tag("enchantments"))),
        ),
        value(CoreType::Instant, alt((tag("instant"), tag("instants")))),
        value(CoreType::Kindred, alt((tag("kindred"), tag("kindreds")))),
        value(CoreType::Land, alt((tag("land"), tag("lands")))),
        value(
            CoreType::Planeswalker,
            alt((tag("planeswalker"), tag("planeswalkers"))),
        ),
        value(CoreType::Sorcery, alt((tag("sorcery"), tag("sorceries")))),
    ))
    .parse(input)
}

pub(crate) fn push_base_pt_mana_value_dynamic_modifications(
    modifications: &mut Vec<ContinuousModification>,
    lower: &str,
) -> bool {
    let Some(value) = parse_base_pt_mana_value_dynamic(lower) else {
        return false;
    };
    modifications.push(ContinuousModification::SetPowerDynamic {
        value: value.clone(),
    });
    modifications.push(ContinuousModification::SetToughnessDynamic { value });
    true
}

/// One side of a dynamic base-P/T value token like `X/X` or `-X/2`.
/// Dynamic sides carry the sign (`+X` vs `-X`); fixed sides carry the literal.
#[derive(Clone, Copy)]
pub(crate) enum BasePtSide {
    Dynamic { sign: i32 },
    Fixed { value: i32 },
}

/// Build a `QuantityExpr` for one side of a dynamic base-P/T pattern.
pub(crate) fn base_pt_side_to_expr(side: BasePtSide, x_ref: &QuantityRef) -> QuantityExpr {
    match side {
        BasePtSide::Fixed { value } => QuantityExpr::Fixed { value },
        BasePtSide::Dynamic { sign } => {
            let inner = QuantityExpr::Ref { qty: x_ref.clone() };
            if sign < 0 {
                QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(inner),
                }
            } else {
                inner
            }
        }
    }
}

/// Resolve the `QuantityRef` that X binds to for a dynamic base-P/T effect.
/// Spell-cast contexts (Biomass Mutation) have no explicit "where X is" clause:
/// X is the cost X paid when the spell was cast, so fall back to `CostXPaid`.
/// When a "where X is …" expression is present, parse it via the nom quantity grammar.
pub(crate) fn resolve_base_pt_x_ref(where_x_expression: Option<&str>) -> Option<QuantityRef> {
    if let Some(expr) = where_x_expression {
        return super::oracle_nom::quantity::parse_quantity_ref_complete(expr)
            .ok()
            .map(|(_, qty)| qty);
    }
    // CR 107.3m: In a spell-cast context, X refers to the value paid for {X}.
    Some(QuantityRef::CostXPaid)
}

pub(crate) fn parse_base_power_mod(text: &str) -> Option<i32> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    if nom_primitives::scan_contains(tp.lower, "base power and toughness") {
        return None;
    }
    let power_text = tp.strip_after("base power ")?.original.trim();
    parse_single_pt_value(power_text)
}

pub(crate) fn parse_base_toughness_mod(text: &str) -> Option<i32> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    if nom_primitives::scan_contains(tp.lower, "base power and toughness") {
        return None;
    }
    let toughness_text = tp.strip_after("base toughness ")?.original.trim();
    parse_single_pt_value(toughness_text)
}

pub(crate) fn parse_single_pt_value(text: &str) -> Option<i32> {
    let value = text
        .split(|c: char| c.is_whitespace() || matches!(c, '.' | ','))
        .next()?;
    value.replace('+', "").parse::<i32>().ok()
}

pub(crate) fn parse_quoted_rule_static_modifications(
    text: &str,
) -> Option<Vec<ContinuousModification>> {
    // CR 602.1: A cost separator inside a double-quoted granted ability
    // (`Creatures you control have "{T}: Add {R}."`) is part of the inner
    // activated ability, not the outer static line — mask quoted spans before
    // testing so the static grant path is not skipped (Roar of the Fifth People
    // chapter II, #5978).
    if unquoted_cost_separator(text).is_some() {
        return None;
    }

    // CR 113.10 + CR 113.3d: Grant each parsed static ability in order and
    // preserve its full definition, including its functioning zones and scope.
    // Unrecognized static text falls through to the other quote classifiers.
    //
    // Trailing punctuation: the host clause leaves the inner text bookended
    // by a list comma or period (e.g. `..., "Other commanders you control get
    // +2/+2 and have lifelink," and is a Performer ...`). Strip it before
    // delegating so the inner keyword-list parser doesn't choke on the comma.
    let trimmed = text.trim().trim_end_matches([',', '.', ';']).trim();
    let defs = parse_static_line_multi(trimmed);
    if defs.is_empty() {
        return None;
    }
    let modifications: Vec<_> = defs
        .into_iter()
        .map(|definition| ContinuousModification::GrantStaticAbility {
            definition: Box::new(definition),
        })
        .collect();
    Some(modifications)
}

/// Parse a single quoted ability string into a typed AbilityDefinition.
///
/// If the text contains a cost separator (e.g., `{T}: ...`), it's treated as an
/// activated ability with the cost parsed separately. Otherwise it's treated as
/// a spell-like effect.
pub(crate) fn parse_quoted_ability(text: &str) -> AbilityDefinition {
    let lower = text.to_lowercase();

    // CR 702.142a: Detect "Boast — " prefix and strip it, adding the implicit
    // Boast activation restrictions + tag. This handles cards that grant Boast
    // abilities via quoted text (e.g., Besieged Viking Village).
    if let Some(((), rest_original)) = nom_on_lower(text, &lower, |i| {
        value(
            (),
            alt((
                tag("boast \u{2014} "),
                tag("boast -- "),
                tag("boast—"),
                tag("boast-"),
            )),
        )
        .parse(i)
    }) {
        let mut def = parse_quoted_ability(rest_original);
        // CR 702.142a: "Activate only if this creature attacked this turn
        // and only once each turn."
        def.activation_restrictions
            .push(ActivationRestriction::OnlyOnceEachTurn);
        def.activation_restrictions
            .push(ActivationRestriction::RequiresCondition {
                condition: Some(ParsedCondition::SourceAttackedThisTurn),
            });
        // CR 702.142b: Tag as Boast for meta-reference effects.
        def.ability_tag = Some(AbilityTag::Boast);
        def.description = Some(format!("Boast \u{2014} {rest_original}"));
        return def;
    }

    // CR 603.1: Detect trigger prefixes and route to trigger parser.
    // Quoted ability text starting with "When"/"Whenever"/"At the beginning of" is a
    // triggered ability, not a spell-like effect chain. Extract the trigger's execute
    // chain as the granted AbilityDefinition (trigger metadata like mode/condition is
    // handled by the GrantTrigger path if available, but the effect chain is always useful).
    if nom_tag_lower(&lower, &lower, "when ").is_some()
        || nom_tag_lower(&lower, &lower, "whenever ").is_some()
        || nom_tag_lower(&lower, &lower, "at the beginning of ").is_some()
        || nom_tag_lower(&lower, &lower, "at the end of ").is_some()
    {
        let trigger = super::oracle_trigger::parse_trigger_line(text, "~");
        if let Some(execute) = trigger.execute {
            return *execute;
        }
        // Fallback: parse as effect chain if trigger parsing produced no execute
    }

    // Find the cost/effect separator — look for ": " after a cost-like prefix
    // (mana symbols, {T}, loyalty, etc.)
    if let Some(colon_pos) = find_cost_separator(text) {
        let cost_text = text[..colon_pos].trim();
        let effect_text = text[colon_pos + 1..].trim();
        let cost = crate::parser::oracle_cost::parse_activation_cost(cost_text);
        // CR 602.5c: When an object acquires an activated ability with a
        // use restriction (e.g. "Activate only as a sorcery", "Activate only
        // once each turn") from another object, that restriction applies to
        // the acquired ability. The restriction lives inside the granted
        // quoted text, so strip it with the single authority used by
        // standalone activated abilities (CR 602.5d/602.5e timing rules)
        // instead of leaving it as an unparsed trailing sentence.
        let (effect_text, constraints) =
            crate::parser::oracle::strip_activated_constraints(effect_text);
        // CR 116.2b + CR 708.7: flag the granted activated-ability body so a head
        // clause of "turn this/~ creature face up" lowers to the printed
        // `Effect::TurnFaceUp { SelfRef }` resolving effect (Etrata, Deadly
        // Fugitive's "{2}{U}{B}: Turn this creature face up. ..."), rather than
        // being rejected as the rule-based morph/disguise special action.
        let mut ctx = ParseContext {
            in_granted_activated_ability: true,
            ..ParseContext::default()
        };
        // CR 602.1: the cost separator starts this granted ability's own effect body.
        let mut def = parse_effect_chain_with_context_ability_root(
            &effect_text,
            AbilityKind::Activated,
            &mut ctx,
        );
        def.cost = Some(cost);
        def.activation_restrictions.extend(constraints.restrictions);
        // CR 606.2 + CR 606.3: an activated ability with a loyalty symbol in
        // its cost is a loyalty ability even when it is granted through quoted
        // text (Way of the Pyromancer's "[+1]: Add {R}."), so it carries the
        // same timing as a printed one: a player may activate it only "any time
        // they have priority and the stack is empty during a main phase of
        // their turn". Mirrors the printed path in
        // `parser::oracle::apply_loyalty_restrictions`. Encoded as `AsSorcery`
        // (via the single `sorcery_speed()` authority) so ActivateAsInstant
        // permissions (The Wandering Emperor) still override it at runtime.
        // The once-per-permanent clause is enforced by the planeswalker
        // activation gate, never by the per-ability `OnlyOnceEachTurn`.
        if def
            .cost
            .as_ref()
            .is_some_and(crate::types::ability::is_loyalty_ability_cost)
        {
            def = def.sorcery_speed();
        }
        // CR 601.2f: Fold a trailing self-referential "This ability costs {X}
        // less to activate, where X is ~'s power" node into `cost_reduction`
        // (the same AST-level extractor standalone activated abilities use). The
        // reduction's `Power{Source}` is host-referential (the equipped
        // creature), an untouched third channel — no interaction with the
        // GrantingObject cost/effect rewrite. Enables The Dominion Bracelet.
        crate::parser::oracle::extract_cost_reduction_from_chain(&mut def);
        // CR 201.5a: the granter self-reference marker is rendered to the granting
        // object's printed name by `oracle_util::render_granting_self_reference`, at
        // the three parse entry points (`parse_oracle_text`,
        // `catalog_rules_text_abilities`, `oracle_effect::token::push_parsed_statics`)
        // — NOT collapsed to the host token `~` here, which is what made a granted
        // "Sacrifice <granter>" print as the equipped creature's name.
        def.description = Some(text.to_string());
        crate::parser::oracle_effect::refuse_linked_paid_cast_in_activated_mana_ability(
            &mut def, text,
        );
        def
    } else {
        // No cost separator — treat as spell-like ability text
        let mut def = parse_effect_chain(text, AbilityKind::Spell);
        def.description = Some(text.to_string());
        def
    }
}

/// True when `trimmed_prefix` is a bracketed planeswalker loyalty cost (`[+N]`,
/// `[−N]`, `[0]`, `[-N]`) as printed in granted-ability text (Ichormoon Gauntlet).
fn is_bracket_loyalty_cost_prefix(trimmed_prefix: &str) -> bool {
    parse_bracket_loyalty_cost_prefix(trimmed_prefix).is_ok()
}

fn parse_bracket_loyalty_cost_prefix(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
    let loyalty_number = recognize(pair(opt(one_of("+−–-")), digit1));
    all_consuming(delimited(tag("["), loyalty_number, tag("]"))).parse(input)
}

/// Find the position of the cost/effect separator colon in ability text.
///
/// Looks for `: ` or `:\n` that appears after cost-like content (mana symbols,
/// {T}, numeric loyalty, or text-based costs like "Sacrifice this token").
/// Returns the byte offset of the colon, or None.
pub(crate) fn find_cost_separator(text: &str) -> Option<usize> {
    // Walk through looking for ':' that follows a closing brace or known cost prefix
    for (idx, ch) in text.char_indices() {
        if ch == ':' && idx > 0 {
            let prefix = &text[..idx];
            // Must have cost-like content before the colon
            let trimmed_prefix = prefix.trim();
            let lower_prefix = trimmed_prefix.to_lowercase();
            let has_cost = prefix.contains('{')
                || trimmed_prefix.parse::<i32>().is_ok()
                || is_bracket_loyalty_cost_prefix(trimmed_prefix)
                || trimmed_prefix.strip_prefix('+').is_some() // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                || trimmed_prefix.strip_prefix('\u{2212}').is_some() // minus sign for loyalty // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                // CR 118.12: Text-based costs — sacrifice, discard, pay life, tap/untap, exile, remove
                || is_text_based_cost_prefix(&lower_prefix);
            if has_cost {
                return Some(idx);
            }
        }
    }
    None
}

/// CR 602.1: Activated abilities have a cost and an effect and are written as
/// "[Cost]: [Effect]"; CR 602.1a puts the whole activation cost before the colon.
/// CR 604.1: a static ability is written as a statement — never in that shape.
/// So text carrying a cost separator OUTSIDE any quoted granted ability is an
/// activated ability, not a static one.
///
/// Quoted spans are masked first (CR 602.1: inside a granted ability the colon
/// belongs to the INNER ability, e.g. `Creatures you control have "{T}: Add
/// {R}."`), so masking keeps that line a static grant.
/// This is the single authority for the rule; `parse_static_line_inner` and
/// `parse_quoted_rule_static_modifications` both consult it.
///
/// The returned offset is an index into the QUOTE-MASKED text, not into `text`
/// (masking also trims a trailing ` and`/` or` connector, so the masked string is
/// shorter); every caller uses `.is_some()`.
pub(crate) fn unquoted_cost_separator(text: &str) -> Option<usize> {
    find_cost_separator(&strip_quoted_segments(text))
}

/// Check if a prefix string looks like a text-based activated ability cost.
/// Handles common Oracle text cost patterns that don't use mana symbols:
/// "Sacrifice this token", "Discard a card", "Pay 2 life", "Tap an untapped creature",
/// "Exile ~ from your graveyard", "Remove a counter from ~", etc.
pub(crate) fn is_text_based_cost_prefix(lower_prefix: &str) -> bool {
    type E<'a> = OracleError<'a>;

    alt((
        value((), tag::<_, _, E>("sacrifice ")),
        value((), tag("discard ")),
        value((), tag("pay ")),
        value((), tag("tap ")),
        value((), tag("untap ")),
        value((), tag("exile ")),
        value((), tag("remove ")),
        value((), tag("reveal ")),
        value((), tag("return ")),
    ))
    .parse(lower_prefix)
    .is_ok()
}

/// CR 613.4c: For "+N/+M for each X and has [keyword]" patterns, the for-each
/// filter clause ends at " and has " / " and gains " / " and have ". Returns
/// the input slice truncated at the first matching boundary, or unchanged if
/// no boundary is present. Mirrors the keyword recognition in
/// `extract_keyword_clause` but in the inverse direction (returns the
/// pre-boundary span instead of the post-boundary one).
/// Peel a trailing grant conjunct off a dynamic "for each <count>" clause so the
/// count itself parses cleanly. Strips a trailing keyword grant (" and has
/// flying") and — CR 205.1b — a trailing type-addition (" and is an Avatar in
/// addition to its other types"). The peeled clause is recovered separately by
/// the caller (`extract_keyword_clause` / `parse_additive_type_clause_modifications`
/// over the full description); without this the count parse fails on the tail and
/// the whole dynamic pump collapses to a fixed +N/+M (Avatar Destiny, Machinist's
/// Arsenal). The type-addition arm is guarded on the "in addition to" marker so a
/// genuine "<count> and is <...>" count phrase is never mis-truncated.
pub(crate) fn strip_trailing_keyword_clause(clause: &str) -> &str {
    for needle in [" and gains ", " and gain ", " and has ", " and have "] {
        if let Some(pos) = clause.find(needle) {
            return &clause[..pos];
        }
    }
    // CR 205.1b: peel a trailing type-addition (" and is an Avatar in addition
    // to its other types"), guarded on the "in addition to " tail so a genuine
    // "<count> and is <...>" count phrase is never mis-truncated. Mirrors the
    // type-addition grammar in `type_change.rs`: scan word boundaries for the
    // "and is " verb boundary whose remainder reaches " in addition to ", and
    // return the span preceding it. `clause` is already lowercase (caller passes
    // `after_for_each.lower`), so tags match directly.
    if let Some((before, _)) = nom_primitives::scan_split_at_phrase(clause, |i| {
        (
            tag::<_, _, OracleError<'_>>("and is "),
            take_until::<_, _, OracleError<'_>>(" in addition to "),
            tag::<_, _, OracleError<'_>>(" in addition to "),
        )
            .parse(i)
    }) {
        return before.trim_end();
    }
    clause
}

pub(crate) fn extract_keyword_clause(text: &str) -> Option<&str> {
    let lower = text.to_lowercase();

    for needle in [
        " and gains ",
        " and gain ",
        " and has ",
        " and have ",
        " gains ",
        " gain ",
        " has ",
        " have ",
    ] {
        if let Some(pos) = lower.find(needle) {
            return Some(&text[pos + needle.len()..]);
        }
    }

    for prefix in ["gains ", "gain ", "has ", "have "] {
        if nom_tag_lower(&lower, &lower, prefix).is_some() {
            return Some(&text[prefix.len()..]);
        }
    }

    None
}

/// Extract the keyword text from "lose [keyword]" / "loses [keyword]" clauses.
/// Mirrors `extract_keyword_clause` but for keyword removal.
pub(crate) fn extract_lose_keyword_clause(text: &str) -> Option<&str> {
    let lower = text.to_lowercase();

    for needle in [" and loses ", " and lose "] {
        if let Some(pos) = lower.find(needle) {
            let after = &text[pos + needle.len()..];
            // Stop before "and gains" to avoid consuming the gain clause
            let end = lower[pos + needle.len()..]
                .find(" and gain") // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                .unwrap_or(after.len());
            return Some(&after[..end]);
        }
    }

    for prefix in ["loses ", "lose "] {
        if let Some(rest) = nom_tag_lower(&lower, &lower, prefix) {
            let after = &text[prefix.len()..];
            // Stop before "and gains"/"and gain" to avoid consuming the gain clause
            let end = rest.find(" and gain").unwrap_or(after.len()); // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            return Some(&after[..end]);
        }
    }

    None
}

/// Parse a leading P/T pair from Oracle text, returning values and remainder.
///
/// CR 613.4b: Layer 7b base power/toughness literals after "with base power
/// and toughness". Composes the signed [`nom_primitives::parse_pt_modifier`]
/// path and an unsigned `N/N` path so trailing clause text (e.g. "and loses
/// all abilities") is left in the nom remainder for downstream parsers.
pub(crate) fn parse_pt_mod_with_remainder(input: &str) -> OracleResult<'_, (i32, i32)> {
    let input = input.trim();
    alt((
        nom_primitives::parse_pt_modifier,
        (
            nom_primitives::parse_number,
            char('/'),
            nom_primitives::parse_number,
        )
            .map(|(power, _, toughness)| (power as i32, toughness as i32)),
    ))
    .parse(input)
}

/// Parse a P/T modifier like "+2/+3", "-1/-1", "+3/-2" from Oracle text.
///
/// Delegates to the shared nom P/T combinator for signed P/T values.
/// Falls back to manual parsing for unsigned values (e.g. "0/0") which the
/// nom combinator doesn't handle (it requires explicit +/- signs).
pub(crate) fn parse_pt_mod(text: &str) -> Option<(i32, i32)> {
    let text = text.trim();
    // CR 613.4c: consume an optional "an additional " qualifier ("gets an
    // additional +N/+M" — Taste for Mayhem, Divine Sacrament, Patriarch's Desire,
    // Strange Augmentation). It marks a second Layer 7c grant stacked on the base
    // modification but carries no P/T semantics of its own, so the underlying
    // +N/+M is parsed identically (the enclosing gate is attached separately). The
    // cheap "an" guard keeps the common no-qualifier call off the lowercase
    // allocation path.
    let text = match text.get(..2) {
        Some(head) if head.eq_ignore_ascii_case("an") => {
            let lower = text.to_lowercase();
            nom_tag_lower(text, &lower, "an additional ").unwrap_or(text)
        }
        _ => text,
    };
    // Try the nom combinator first — handles +N/+M, -N/-M, +N/-M patterns.
    if let Ok((_, (p, t))) = nom_primitives::parse_pt_modifier.parse(text) {
        return Some((p, t));
    }
    // Fallback for unsigned values: "0/0", "1/1", etc. (used in base P/T contexts).
    let slash = text.find('/')?;
    let p_str = &text[..slash];
    let rest = &text[slash + 1..];
    let t_end = rest
        .find(|c: char| c.is_whitespace() || c == '.' || c == ',')
        .unwrap_or(rest.len());
    let t_str = &rest[..t_end];
    let p = p_str.replace('+', "").parse::<i32>().ok()?;
    let t = t_str.replace('+', "").parse::<i32>().ok()?;
    Some((p, t))
}

/// CR 702.34a / CR 702.128a / CR 702.180a: Map a bare graveyard alt-cost keyword
/// token (one whose cost, when granted with no explicit value, is the recipient
/// card's own mana cost) to the `Keyword` carrying `ManaCost::SelfManaCost`.
/// Parameterized over the keyword by a single `alt()` of token tags — adding a
/// future self-cost keyword is one more `value(..)` arm, not a new sibling
/// branch in `map_keyword`. Returns `None` for any other text so `map_keyword`
/// continues its normal dispatch.
fn map_self_cost_graveyard_keyword(word: &str) -> Option<Keyword> {
    let lower = word.to_ascii_lowercase();
    let (_, keyword) = all_consuming(alt((
        value(
            Keyword::Flashback(crate::types::keywords::FlashbackCost::Mana(
                ManaCost::SelfManaCost,
            )),
            tag::<_, _, OracleError<'_>>("flashback"),
        ),
        value(
            Keyword::Embalm(crate::types::keywords::EmbalmCost::Mana(
                ManaCost::SelfManaCost,
            )),
            tag("embalm"),
        ),
        value(Keyword::Harmonize(ManaCost::SelfManaCost), tag("harmonize")),
    )))
    .parse(lower.as_str())
    .ok()?;
    Some(keyword)
}

/// CR 205.3 + CR 613.1d: "all creature types" as the object of a grant ("gains
/// all creature types", "with all creature types") is a type-changing effect
/// (layer 4), not the Changeling keyword (layer 6). The phrase must be the whole
/// fragment (trailing period allowed).
pub(crate) fn is_all_creature_types_phrase(text: &str) -> bool {
    let lower = text.trim().trim_end_matches('.').trim().to_lowercase();
    let matched = all_consuming(tag::<_, _, OracleError<'_>>("all creature types"))
        .parse(lower.as_str())
        .is_ok();
    matched
}

/// Map a keyword grant to its typed form, declining unsupported payloads.
pub(crate) fn map_keyword(text: &str) -> Option<Keyword> {
    let word = text.trim().trim_end_matches('.').trim();
    if word.is_empty() {
        return None;
    }
    // CR 702.34a (Flashback) / CR 702.128a (Embalm) / CR 702.180a (Harmonize):
    // a bare graveyard alt-cost keyword granted by an effect ("target ... gains
    // flashback/embalm/harmonize until end of turn. The [keyword] cost is equal
    // to its mana cost") carries no printed cost — its cost is the granted card's
    // own mana cost. `ManaCost::SelfManaCost` is the single building block that
    // resolves to the recipient's mana cost at cast time (see
    // `game::keywords::resolve_keyword_mana_cost`), so the grant is parameterized
    // by keyword over one self-cost representation rather than baking a concrete
    // cost. The trailing "the [keyword] cost is equal to its mana cost" sentence
    // is therefore redundant reminder text (dropped by the effect-chain parser).
    if let Some(keyword) = map_self_cost_graveyard_keyword(word) {
        return Some(keyword);
    }
    // "all creature types" is NOT a keyword: it is a layer-4 type grant
    // (`ContinuousModification::AddAllCreatureTypes`). Callers that accept the
    // phrase check `is_all_creature_types_phrase` before mapping a keyword.
    if let Some(keyword) = parse_landwalk_keyword(word) {
        return Some(keyword);
    }
    match super::oracle_keyword::parse_oracle_keyword_from_str(word) {
        Some(Keyword::Unknown(_)) => {
            // Fall through to Oracle-format parser for parameterized keywords
            // like "protection from red" that use spaces instead of colons.
            super::oracle_keyword::parse_granted_keyword_fragment(word)
        }
        keyword => keyword,
    }
}

pub(crate) fn parse_landwalk_keyword(text: &str) -> Option<Keyword> {
    match text.trim().to_ascii_lowercase().as_str() {
        "plainswalk" => Some(Keyword::Landwalk("Plains".to_string())), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        "islandwalk" => Some(Keyword::Landwalk("Island".to_string())), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        "swampwalk" => Some(Keyword::Landwalk("Swamp".to_string())), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        "mountainwalk" => Some(Keyword::Landwalk("Mountain".to_string())), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        "forestwalk" => Some(Keyword::Landwalk("Forest".to_string())), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        _ => None,
    }
}

/// CR 702.14a: Parse one of the five basic-land landwalk keyword tokens
/// (`plainswalk`, `islandwalk`, `swampwalk`, `mountainwalk`, `forestwalk`)
/// and return the canonical capitalized basic subtype string that
/// `Keyword::Landwalk(String)` carries (e.g. `swampwalk` → `"Swamp"`).
///
/// This is a *qualifier extractor* used by static-line parsers that need
/// to reference the land subtype directly. It does NOT replace
/// `parse_landwalk_keyword` (which produces a `Keyword`), and the existing
/// allow-list at `oracle_target.rs` for landwalk tokens is unaffected.
pub(crate) fn parse_basic_landwalk_qualifier(input: &str) -> OracleResult<'_, &'static str> {
    alt((
        value("Plains", tag("plainswalk")),
        value("Island", tag("islandwalk")),
        value("Swamp", tag("swampwalk")),
        value("Mountain", tag("mountainwalk")),
        value("Forest", tag("forestwalk")),
    ))
    .parse(input)
}

/// CR 601.3 + CR 604.6: Parse the affected-card filter of a graveyard
/// cast-permission ability. When the filter text is a self-reference phrase
/// ("this card", "this creature", "this permanent", ...), the permission
/// applies only to the source card itself, so it lowers to
/// `TargetFilter::SelfRef`. The returned `bool` is the `self_ref_permission`
/// flag: when `true`, the caller sets the static's `active_zones` to the zones its
/// permission names (CR 604.6 — the permission applies while the card is in a zone
/// it could be cast from). A non-self-reference filter (e.g. a creature
/// type) falls through to `parse_type_phrase_folding` and is not zone-restricted here.
pub(crate) fn parse_graveyard_permission_filter(input: &str) -> (TargetFilter, bool) {
    if all_consuming(parse_self_subject).parse(input).is_ok() {
        return (TargetFilter::SelfRef, true);
    }
    let (filter, _) = parse_type_phrase_folding(input);
    (filter, false)
}

/// The permission's own source card as a cast-permission subject.
pub(crate) fn parse_self_subject(input: &str) -> OracleResult<'_, &str> {
    // `normalize_self_references` substitutes `~` for type phrases ("this
    // creature", ...) but leaves `SELF_REF_PARSE_ONLY_PHRASES` ("this card")
    // verbatim, so both forms denote the source card.
    for phrase in std::iter::once("~").chain(SELF_REF_PARSE_ONLY_PHRASES.iter().copied()) {
        if let Ok(parsed) = tag::<_, _, OracleError<'_>>(phrase).parse(input) {
            return Ok(parsed);
        }
    }
    Err(crate::parser::oracle_nom::error::oracle_err(input))
}

/// CR 601.3 + CR 604.6: Parse the trailing condition gate on a graveyard
/// cast-permission ability ("You may cast this card from your graveyard
/// [as long as|if] [condition]"). The permission is a zone-restricted ability
/// (CR 604.6) that allows a cast under CR 601.3; the condition restricts when
/// the permission applies. Both the durative "as long as" form and the
/// turn-history "if" form (Oathsworn Vampire — "if you gained life this turn")
/// are evaluated when the permission is queried, so they share the same
/// `StaticCondition` carrier. The condition body is delegated to
/// `parse_inner_condition` — the single authority for game-state conditions.
pub(crate) fn parse_graveyard_permission_condition(
    input: &str,
) -> OracleResult<'_, StaticCondition> {
    let (rest, condition) = preceded(
        alt((tag(" as long as "), tag(" if "))),
        nom_condition::parse_inner_condition,
    )
    .parse(input)?;
    let (rest, _) = opt(tag(".")).parse(rest)?;
    Ok((rest, condition))
}

/// CR 614.1a + CR 607.1: The linked stack-exit destination sentence shared by
/// every "cast this way" permission ("… If a spell cast this way would be put
/// into your graveyard, exile it instead."). Single authority for the literal:
/// both the all-consuming recognizer below and
/// `restriction::split_exile_spell_cast_this_way_rider` (which peels the
/// sentence off a rider run before the additional-cost parse) key on this text.
pub(crate) const EXILE_SPELL_CAST_THIS_WAY_RIDER: &str =
    "if a spell cast this way would be put into your graveyard, exile it instead";

/// CR 614.1a + CR 607.1: Recognize the trailing "If a spell cast this way
/// would be put into your graveyard, exile it instead." sentence as a
/// whole-text suffix (leading period/space tolerated). The sentence is the
/// CR 614.1a replacement of the stack→graveyard event, linked back to the
/// cast permission by "this way" (CR 607.1).
pub(crate) fn parse_exile_spell_cast_this_way_rider(input: &str) -> OracleResult<'_, ()> {
    all_consuming(preceded(
        terminated(opt(tag(".")), space0),
        value(
            (),
            terminated(tag(EXILE_SPELL_CAST_THIS_WAY_RIDER), opt(tag("."))),
        ),
    ))
    .parse(input)
}

pub(crate) fn parse_top_of_library_permission_condition(trailing: &str) -> Option<StaticCondition> {
    let (rest, condition) = parse_top_of_library_permission_condition_and_rest(trailing)?;
    let (rest, _) = opt(tag::<_, _, OracleError<'_>>(".")).parse(rest).ok()?;
    if !rest.is_empty() {
        return None;
    }
    Some(condition)
}

/// CR 611.3a: The gate-prefixed condition WITH the text that follows it — the
/// sequencing form of [`parse_top_of_library_permission_condition`], for
/// permission shapes whose trailing may carry a second clause after the gate
/// (e.g. a CR 118.9 alt-cost rider). Single authority for the " as long as "
/// marker and the condition grammar; the full-consumption form above delegates
/// here, so the two cannot drift.
pub(crate) fn parse_top_of_library_permission_condition_and_rest(
    trailing: &str,
) -> Option<(&str, StaticCondition)> {
    let (rest, condition) = preceded(
        tag::<_, _, OracleError<'_>>(" as long as "),
        nom_condition::parse_inner_condition,
    )
    .parse(trailing)
    .ok()?;
    Some((rest, condition))
}

/// CR 118.9 + CR 119.4: Helper to parse the optional alt-cost rider that may
/// follow a top-of-library cast permission. Bolas's Citadel form: "If you
/// cast a spell this way, pay life equal to its mana value rather than pay
/// its mana cost." Scans for the rider's opening "if you cast" inside the
/// trailing text and the full line, slicing from that index forward so the
/// existing `try_parse_alt_cost_rider` (which expects the input to start at
/// the rider) sees a clean prefix.
pub(crate) fn parse_top_of_library_alt_cost_rider(
    trailing: &str,
    text: &str,
) -> Option<crate::types::ability::AbilityCost> {
    fn try_from(input: &str) -> Option<crate::types::ability::AbilityCost> {
        // Scan past any leading text (the "you may play ... library."
        // sentence) until the rider's opening anchor; pure-nom
        // `take_until + alt` keeps this on the combinator path. Both
        // anchors map to the same underlying rider parser.
        let lower = input.to_lowercase();
        type E<'a> = OracleError<'a>;
        let mut anchor = nom::branch::alt((
            nom::bytes::complete::take_until::<_, _, E>("if you cast a spell this way"),
            nom::bytes::complete::take_until::<_, _, E>("if you cast it this way"),
        ));
        let (after_skip, _) = anchor.parse(lower.as_str()).ok()?;
        // Slice the original (preserves casing) at the same offset; nom's
        // `take_until` returned the consumed prefix, so the rider starts at
        // `input.len() - after_skip.len()`.
        let idx = input.len() - after_skip.len();
        super::oracle_effect::try_parse_alt_cost_rider(&input[idx..])
    }
    try_from(trailing).or_else(|| try_from(text))
}

/// Parse the optional " using (its|their) <keyword> (ability|abilities)" rider on
/// graveyard-cast-permission statics. Returns the named alt-cost keyword's kind.
/// CR 118.9: the rider restricts the permission to casting via the named alt cost.
pub(crate) fn parse_alt_cost_rider(input: &str) -> OracleResult<'_, KeywordKind> {
    preceded(
        tag(" using "),
        preceded(
            terminated(alt((tag("its"), tag("their"))), tag(" ")),
            terminated(
                nom_primitives::parse_alt_cost_keyword_name_to_kind,
                preceded(tag(" "), alt((tag("abilities"), tag("ability")))),
            ),
        ),
    )
    .parse(input)
}

/// CR 601.2f: Classification of a cost-modifier subject against the
/// "the <ordinal> <qualifier> spell <timing> costs …" template.
///
/// Three outcomes, kept as a typed enum rather than an `Option` so the caller
/// can tell "not an Nth-spell line" apart from "an Nth-spell line whose
/// qualifier we can't yet represent." The latter MUST decline the whole cost
/// static — emitting a filterless, gateless reducer would silently drop both
/// the printed "<ordinal> … each turn" once-per-turn restriction and the
/// qualifier (e.g. "kicked"), reducing every spell the controller casts.
pub(crate) enum NthQualifiedSpell {
    /// The subject is not a "the <ordinal> … spell <timing> costs …" line; the
    /// caller proceeds with its ordinary cost-modifier parsing.
    NotApplicable,
    /// A representable Nth-spell subject: the qualifying spell filter, the timing
    /// window over which the ordinal is measured, and the 1-based ordinal `N`
    /// ("first" → 1, "second" → 2, …). The gate is
    /// `SpellsCast(filter) == N - 1` (see [`nth_qualified_spell_condition`]).
    Supported {
        filter: TargetFilter,
        timing: NthEventTimingKind,
        ordinal: u32,
    },
    /// The "the <ordinal> … spell <timing>" shape is present, but the qualifier or
    /// timing window can't be lowered to a spell filter + once-per-turn gate
    /// (e.g. "the first kicked spell you cast each turn" — kicker-paid state is
    /// not a representable spell-cost filter, or an opponent-/their-turn window
    /// with no static condition). The caller must decline the cost static.
    UnsupportedQualifier,
}

/// CR 601.2f: Parse the leading "the <ordinal> " of an
/// "the <ordinal> <qualifier> spell <timing> costs/has …" subject, returning the
/// 1-based ordinal (`"first"` → 1, `"second"` → 2, …) and the remaining subject.
///
/// Parameterizes what was a hardcoded `"the first "` prefix so every printed
/// ordinal — not just the first — is covered (Highspire Bell-Ringer, Uthros
/// Psionicist, Monk Class, Raging Battle Mouse, and Alisaie Leveilleur all print
/// "the second spell you cast each turn costs …"). The ordinal threads into
/// [`nth_qualified_spell_condition`] as the `SpellsCast == N - 1` gate.
fn parse_spell_ordinal_prefix(subject: &str) -> Option<(u32, &str)> {
    preceded(
        tag::<_, _, OracleError<'_>>("the "),
        terminated(parse_ordinal_word, tag(" ")),
    )
    .parse(subject)
    .ok()
    .map(|(rest, ordinal)| (ordinal, rest))
}

/// Map an English ordinal word to its 1-based value. Only "first"/"second" occur
/// on printed once-per-turn spell-cost modifiers today; the higher ordinals are
/// included so the whole ordinal class stays covered without a follow-up edit.
/// The trailing `" "` guard in [`parse_spell_ordinal_prefix`] enforces a word
/// boundary, so "firstborn" / "seconds" never partial-match.
fn parse_ordinal_word(i: &str) -> OracleResult<'_, u32> {
    alt((
        value(1u32, tag("first")),
        value(2, tag("second")),
        value(3, tag("third")),
        value(4, tag("fourth")),
        value(5, tag("fifth")),
        value(6, tag("sixth")),
        value(7, tag("seventh")),
        value(8, tag("eighth")),
        value(9, tag("ninth")),
        value(10, tag("tenth")),
    ))
    .parse(i)
}

/// CR 601.2f + CR 107.3: Parse a "first qualified spell <timing> costs less"
/// cost-reduction subject into the spell filter that qualifies the spell and the
/// timing window over which "first" is measured.
///
/// Builds for the class, not the card. The subject decomposes into three
/// independent axes, each parsed by a shared building block:
///   1. Pre-spell type qualifier ("non-Lemur creature spell with flying") — via
///      `parse_type_phrase_folding`, which preserves keyword qualifiers.
///   2. Post-spell modifier ("with {X} in its mana cost", CR 107.3 + CR 202.1) —
///      via `oracle_trigger::parse_post_spell_modifier`, the same combinator the
///      paired "whenever you cast your first spell with {X}…" trigger uses.
///   3. Timing phrase ("each turn" vs "during each of your turns") — via
///      `split_first_spell_timing`, which distinguishes the unrestricted
///      ("each turn", any player's turn) from the controller-turn restricted
///      form (reusing `NthEventTimingKind` from the paired trigger).
///
/// Examples this covers (previously only the "during each of your turns" form
/// parsed; the "each turn" + "with {X}" form silently dropped its filter and
/// once-per-turn gate):
///   - Zimone, Infinite Analyst: "The first spell you cast with {X} in its mana
///     cost each turn costs {1} less to cast for each +1/+1 counter on ~."
///   - "The first non-Lemur creature spell with flying you cast during each of
///     your turns costs {1} less to cast."
///
/// Returns [`NthQualifiedSpell::UnsupportedQualifier`] when the
/// "the <ordinal> … spell <timing>" shape is present but the qualifier/timing
/// can't be represented (e.g. "the first kicked spell you cast each turn"), so
/// the caller declines the static instead of emitting a broad reducer.
pub(crate) fn parse_nth_qualified_spell_filter(lower: &str) -> NthQualifiedSpell {
    let Some((ordinal, after_prefix)) = parse_spell_ordinal_prefix(lower) else {
        return NthQualifiedSpell::NotApplicable;
    };

    // Split the subject at the cast infix that separates the pre-spell
    // qualifier ("<type> spell") from the post-spell modifier + timing region
    // ("with {X} in its mana cost each turn cost[s] ..."). CR templating always
    // places the caster phrase between the spell noun and any post-spell modifier.
    let Some((pre, post)) = split_first_spell_cast_region(after_prefix) else {
        return NthQualifiedSpell::NotApplicable;
    };

    // Scan the post-caster region for the timing phrase. Everything before
    // it is a leading post-spell modifier ("with {X} in its mana cost"); the
    // cost-modification verb ("costs {1} less …") follows the timing phrase and
    // is discarded. The timing phrase — not a " cost" literal — is the anchor,
    // because " cost" also occurs inside "in its mana cost". A missing timing
    // phrase means this is some other "the first … you cast" construction, not
    // the per-turn first-spell cost template.
    let Some((timing, post_modifier_text)) = split_first_spell_timing(post.trim()) else {
        return NthQualifiedSpell::NotApplicable;
    };

    // From here the "the first … spell <timing> costs …" shape is confirmed, so
    // any failure to represent the qualifier/timing is an UnsupportedQualifier
    // (decline the whole static), never a silent fall-through to a broad reducer.

    // Only the unrestricted ("each turn") and controller-turn ("during each of
    // your turns") windows have a representable `StaticCondition` for a cost
    // static. Opponent-/their-turn windows are not printed on cost reducers and
    // have no static condition — decline rather than emit a reduction that drops
    // the printed timing restriction.
    if !matches!(
        timing,
        NthEventTimingKind::Unrestricted | NthEventTimingKind::Restricted(PlayerFilter::Controller)
    ) {
        return NthQualifiedSpell::UnsupportedQualifier;
    }

    // Pre-spell type/keyword qualifier (strip a bare trailing "spell" noun so a
    // post-modifier-only subject collapses to no type filter).
    let pre_trimmed = pre.trim();
    let pre_type = if all_consuming(tag::<_, _, OracleError<'_>>("spell"))
        .parse(pre_trimmed)
        .is_ok()
    {
        ""
    } else if let Ok((_, stripped)) = all_consuming(terminated(
        take_until::<_, _, OracleError<'_>>(" spell"),
        tag(" spell"),
    ))
    .parse(pre_trimmed)
    {
        stripped
    } else {
        pre_trimmed
    }
    .trim();
    let type_filter = if pre_type.is_empty() {
        None
    } else if all_consuming(tag::<_, _, OracleError<'_>>("historic"))
        .parse(pre_type)
        .is_ok()
    {
        // CR 700.6: bare "historic" is a card-property adjective, not a type word.
        // `parse_type_phrase_folding` only emits `FilterProp::Historic` when a type word
        // follows (oracle_target.rs), so the bare "historic spell" subject must
        // lower the property here. Covers every "first historic spell you cast …"
        // grantor (Peri Brown class) without weakening the `parse_type_phrase_folding`
        // guard, and benefits both the keyword-grant and cost-modifier callers.
        Some(TargetFilter::Typed(
            TypedFilter::card().properties(vec![FilterProp::Historic]),
        ))
    } else if all_consuming(tag::<_, _, OracleError<'_>>("kicked"))
        .parse(pre_type)
        .is_ok()
    {
        // CR 702.33d: bare "kicked spell" — kicker-paid qualifier for Vine Gecko
        // class cost reducers.
        Some(TargetFilter::Typed(
            TypedFilter::card().properties(vec![FilterProp::WasKicked]),
        ))
    } else {
        let (filter, remainder) = parse_type_phrase_folding(pre_type);
        if remainder.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
            Some(filter)
        } else {
            // Unrecognized pre-spell qualifier — decline rather than emit a cost
            // reduction that ignores the printed restriction.
            return NthQualifiedSpell::UnsupportedQualifier;
        }
    };

    // Post-spell modifier ("with {X} in its mana cost", etc.). Empty is allowed
    // (bare "spell"), but non-empty text that the modifier combinator rejects
    // means an unsupported qualifier — decline.
    let post_filter = if post_modifier_text.is_empty() {
        None
    } else {
        match super::oracle_trigger::parse_post_spell_modifier(post_modifier_text) {
            Some(filter) => Some(filter),
            None => return NthQualifiedSpell::UnsupportedQualifier,
        }
    };

    let filter = match (type_filter, post_filter) {
        (None, None) => TargetFilter::Typed(TypedFilter::card()),
        (Some(f), None) | (None, Some(f)) => f,
        (Some(a), Some(b)) => TargetFilter::And {
            filters: vec![a, b],
        },
    };
    NthQualifiedSpell::Supported {
        filter,
        timing,
        ordinal,
    }
}

/// CR 601.2f: Audit that a "the <ordinal> … spell <timing> has [keyword]" subject
/// is FULLY represented by `parse_nth_qualified_spell_filter` — i.e. the text
/// AFTER the timing phrase is empty.
///
/// `parse_nth_qualified_spell_filter` discards everything after the timing
/// phrase (the cost-modification verb on the cost-reducer path, "costs {1} less
/// …"). On the keyword-grant path the grant verb was already split off by the
/// caller, so a clean subject must terminate at the timing phrase. Any trailing
/// residue means an unrepresentable qualifier sits in the discarded region
/// (Rain of Riches' "that mana from a Treasure was spent to cast"; TARDIS Bay's
/// post-timing "with mana value 2 or greater"), so the keyword-grant caller must
/// decline rather than emit a residue-blind gate.
///
/// Lives next to the parser whose discard it audits. Called ONLY from the
/// keyword-grant arm — the cost-modifier consumer legitimately expects trailing
/// cost-verb text, so this guard must NOT move into the shared
/// `parse_nth_qualified_spell_filter`.
pub(crate) fn nth_qualified_spell_subject_fully_consumed(subject: &str) -> bool {
    let Some((_ordinal, after_prefix)) = parse_spell_ordinal_prefix(subject) else {
        return false;
    };
    let Some((_, post)) = split_first_spell_cast_region(after_prefix) else {
        return false;
    };
    let Some((_, _, after_timing)) =
        nom_primitives::scan_preceded(post.trim(), parse_first_spell_timing_phrase)
    else {
        return false;
    };
    after_timing.trim().is_empty()
}

fn split_first_spell_cast_region(subject: &str) -> Option<(&str, &str)> {
    [
        " you cast ",
        " your opponents cast ",
        " opponents cast ",
        " each opponent casts ",
    ]
    .into_iter()
    .find_map(|phrase| {
        nom_primitives::split_once_on(subject, phrase)
            .ok()
            .map(|(_, split)| split)
    })
}

/// CR 601.2 + CR 102.1: Match the timing phrase of a first-qualified-spell
/// subject at the current position, returning the timing kind. Unlike
/// `oracle_trigger::parse_timing_tail`, this is NOT `all_consuming` — the
/// cost-modification verb ("costs {1} less …") follows the timing phrase mid-
/// string. Longest alternatives are ordered first so "during each of your turns"
/// wins over "during your turn", and the controller forms over "each turn".
fn parse_first_spell_timing_phrase(i: &str) -> OracleResult<'_, NthEventTimingKind> {
    alt((
        value(
            NthEventTimingKind::Restricted(PlayerFilter::Controller),
            alt((tag("during each of your turns"), tag("during your turn"))),
        ),
        value(
            NthEventTimingKind::Restricted(PlayerFilter::Opponent),
            alt((
                tag("during each opponent's turn"),
                tag("during each opponent\u{2019}s turn"),
            )),
        ),
        value(
            NthEventTimingKind::Restricted(PlayerFilter::TriggeringPlayer),
            alt((tag("during their turn"), tag("during each of their turns"))),
        ),
        value(NthEventTimingKind::Unrestricted, tag("each turn")),
        value(NthEventTimingKind::Unrestricted, tag("in a turn")),
    ))
    .parse(i)
}

/// Isolate the timing phrase of a first-qualified-spell subject from any leading
/// post-spell modifier. Word-boundary scans for the position where
/// `parse_first_spell_timing_phrase` matches; text before that is the post-spell
/// modifier. Returns `None` when no recognized timing phrase is present.
fn split_first_spell_timing(text: &str) -> Option<(NthEventTimingKind, &str)> {
    let (before, timing, _) = nom_primitives::scan_preceded(text, parse_first_spell_timing_phrase)?;
    Some((timing, before.trim_end()))
}

/// CR 601.2f + CR 107.3: Build the "the <ordinal> qualified spell <timing>" gate.
/// The 1-based `ordinal` (`"first"` → 1, `"second"` → 2, …) lowers to
/// `SpellsCast(filter) == ordinal - 1`: the reduction applies precisely
/// while exactly `ordinal - 1` matching spells have already been cast this turn,
/// so the spell now being cast is the Nth (the currently-casting spell is not yet
/// counted, matching the merged `first == 0` behavior). The timing axis adds a
/// turn-owner restriction only for the "during each of your turns" form; "each
/// turn" allows the Nth qualifying spell on any player's turn.
pub(crate) fn nth_qualified_spell_condition(
    filter: &TargetFilter,
    timing: &NthEventTimingKind,
    ordinal: u32,
) -> StaticCondition {
    let nth_this_turn = StaticCondition::QuantityComparison {
        lhs: QuantityExpr::Ref {
            qty: QuantityRef::SpellsCast {
                scope: CountScope::Controller,
                filter: Some(filter.clone()),
                window: TurnWindow::ThisTurn,
            },
        },
        comparator: Comparator::EQ,
        rhs: QuantityExpr::Fixed {
            value: ordinal as i32 - 1,
        },
    };

    match timing {
        // "each turn" — no turn-ownership restriction (CR 601.2: the Nth
        // qualifying spell of the turn regardless of whose turn it is).
        NthEventTimingKind::Unrestricted => nth_this_turn,
        // "during each of your turns" — additionally gate on the controller's
        // turn (CR 102.1 active-player reading for a cost static).
        NthEventTimingKind::Restricted(PlayerFilter::Controller) => StaticCondition::And {
            conditions: vec![StaticCondition::DuringYourTurn, nth_this_turn],
        },
        // Other player-scoped turn windows have no representable `StaticCondition`
        // for a cost static; the caller declines these via the filter parser.
        NthEventTimingKind::Restricted(_) => {
            unreachable!("unsupported player-scoped turn window for cost static")
        }
    }
}

/// CR 117.7 + CR 601.2f: Detect a self-spell cost-modification subject.
/// Matches the leading "this spell ", "this card ", or "~ " prefix used when
/// a spell reduces/raises its own cast cost (e.g., Tolarian Terror:
/// "This spell costs {1} less to cast for each instant and sorcery card in
/// your graveyard."). Callers use this to flag self-reference so the static
/// is emitted with `affected = SelfRef` and `active_zones = self_spell_cost_mod_active_zones()`
/// instead of the default battlefield scope.
pub(crate) fn parse_self_spell_cost_subject(lower: &str) -> Option<()> {
    nom_on_lower(lower, lower, self_spell_cost_subject).map(|_| ())
}

/// The subject [`parse_self_spell_cost_subject`] detects, as a combinator.
pub(crate) fn self_spell_cost_subject(input: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("this spell "), tag("this card "), tag("~ ")))).parse(input)
}

pub(crate) fn parse_self_spell_target_cost_filter(lower: &str) -> Option<TargetFilter> {
    let (_, target_text) = preceded(
        take_until::<_, _, OracleError<'_>>(" if "),
        preceded(
            alt((tag(" if it targets "), tag(" if this spell targets "))),
            preceded(opt(alt((tag("a "), tag("an "), tag("one or more ")))), rest),
        ),
    )
    .parse(lower)
    .ok()?;

    let target_text = target_text.trim().trim_end_matches('.');
    let (target_filter, remainder) = parse_type_phrase_folding(target_text);
    if !remainder.trim().is_empty() || matches!(target_filter, TargetFilter::Any) {
        return None;
    }

    // CR 109.2 + CR 109.2b: "a creature spell" is a spell on the stack.
    let target_filter = scope_target_spell_phrase(target_filter, target_text);
    // CR 109.2: "a creature card" is a card, not a permanent.
    let names_card = pair(
        nom_target::parse_type_phrase,
        tag::<_, _, OracleError<'_>>(" card"),
    )
    .parse(target_text)
    .is_ok();
    let target_filter = if names_card {
        with_card_qualifier(target_filter)
    } else {
        target_filter
    };

    Some(TargetFilter::Typed(TypedFilter::card().properties(vec![
        FilterProp::Targets {
            filter: Box::new(target_filter),
        },
    ])))
}

/// CR 115.9b + CR 601.2f: the "that target[s] <X>" clause in the subject of a
/// spell cost modifier.
pub(crate) enum CostModifierTargetClause {
    /// The subject has no target clause.
    Absent,
    /// The spells the clause restricts the modifier to.
    Restricts(TargetFilter),
    /// A clause the typed surface cannot carry; the caller fails closed.
    Unparsed,
}

/// CR 115.9b + CR 601.2f: read the target clause before the cost verb. A clause
/// that is not read whole is `Unparsed`: dropping it would change the cost of
/// every spell in the modifier's scope.
pub(crate) fn parse_cost_modifier_target_clause(lower: &str) -> CostModifierTargetClause {
    let Ok((_, subject)) = take_until::<_, _, OracleError<'_>>(" cost").parse(lower) else {
        return CostModifierTargetClause::Absent;
    };
    let Ok((clause, _)) = take_until::<_, _, OracleError<'_>>(" that target").parse(subject) else {
        return CostModifierTargetClause::Absent;
    };
    match parse_cost_modifier_target_property(clause) {
        Some(property) => CostModifierTargetClause::Restricts(TargetFilter::Typed(
            TypedFilter::card().properties(vec![property]),
        )),
        None => CostModifierTargetClause::Unparsed,
    }
}

/// CR 115.9b: the target property of a whole " that target[s] <X>" clause.
fn parse_cost_modifier_target_property(clause: &str) -> Option<FilterProp> {
    if let Some(filter) = parse_cost_modifier_targeted_filter(clause) {
        return Some(FilterProp::Targets {
            filter: Box::new(filter),
        });
    }
    // The shared relative-clause grammar, accepted only for one target property
    // that consumes the whole clause.
    let (properties, consumed) = parse_that_clause_suffix(clause, None)?;
    if consumed != clause.len() {
        return None;
    }
    let [property] = <[FilterProp; 1]>::try_from(properties).ok()?;
    let restricts = matches!(
        &property,
        FilterProp::Targets { filter } | FilterProp::TargetsOnly { filter }
            if **filter != TargetFilter::Any
    );
    restricts.then_some(property)
}

/// CR 115.9b: the single thing a " that target[s] <X>" clause names.
fn parse_cost_modifier_targeted_filter(clause: &str) -> Option<TargetFilter> {
    type VE<'a> = OracleError<'a>;

    let (input, _) = tag::<_, _, VE>(" that target").parse(clause).ok()?;
    let (input, _) = opt(tag::<_, _, VE>("s")).parse(input).ok()?;
    let (input, _) = tag::<_, _, VE>(" ").parse(input).ok()?;
    let (target_text, _) = opt(alt((
        tag::<_, _, VE>("one or more "),
        tag("a "),
        tag("an "),
    )))
    .parse(input)
    .ok()?;

    let target_text = target_text.trim();
    if matches!(
        target_text,
        "this creature" | "this permanent" | "this card" | "~" | "itself"
    ) {
        return Some(TargetFilter::SelfRef);
    }
    parse_commander_subject_filter(target_text)
        .or_else(|| {
            let (filter, remainder) = parse_type_phrase_folding(target_text);
            (remainder.trim().is_empty() && !matches!(filter, TargetFilter::Any)).then_some(filter)
        })
        .or_else(|| {
            // CR 303.4b + CR 303.4m: the player the source is attached to.
            all_consuming(tag::<_, _, VE>("enchanted player"))
                .parse(target_text)
                .ok()
                .map(|_| TargetFilter::AttachedTo)
        })
}

pub(crate) fn strip_cost_modifier_target_clause(prefix: &str) -> &str {
    take_until::<_, _, OracleError<'_>>(" that target")
        .parse(prefix)
        .map_or(prefix, |(_, before)| before)
}

pub(crate) fn merge_cost_modifier_target_filter(
    spell_filter: Option<TargetFilter>,
    target_filter: Option<TargetFilter>,
) -> Option<TargetFilter> {
    let Some(target_filter) = target_filter else {
        return spell_filter;
    };

    let TargetFilter::Typed(target_typed) = target_filter else {
        return match spell_filter {
            Some(spell_filter) => Some(TargetFilter::And {
                filters: vec![spell_filter, target_filter],
            }),
            None => Some(target_filter),
        };
    };

    let target_props = target_typed.properties;
    match spell_filter {
        Some(TargetFilter::Typed(mut tf)) => {
            tf.properties.extend(target_props);
            Some(TargetFilter::Typed(tf))
        }
        Some(spell_filter) => Some(TargetFilter::And {
            filters: vec![
                spell_filter,
                TargetFilter::Typed(TypedFilter::card().properties(target_props)),
            ],
        }),
        None => Some(TargetFilter::Typed(
            TypedFilter::card().properties(target_props),
        )),
    }
}

/// CR 601.2f: Parse the Trinisphere-class cost-floor static.
///
/// Pattern (canonical form, with optional trailing "as long as <condition>"):
///   "each spell that would cost less than <N> mana to cast costs <N> mana to cast"
///
/// Both numbers must be the same — that's the floor. Per the Trinisphere
/// ruling, this is a "directly affect the total cost" effect applied after
/// every additive/subtractive modifier, just before the cost is "locked in".
///
/// Returns a `StaticMode::ModifyCost` (Minimum) with `spell_filter = None` (the printed
/// pattern affects all spells; future filtered variants would attach a filter
/// here) and any trailing "as long as" / "if" condition lifted into the
/// `StaticDefinition.condition` field (handles Trinisphere's "as long as this
/// artifact is untapped" gate).
pub(crate) fn try_parse_cost_floor(text: &str, lower: &str) -> Option<StaticDefinition> {
    use nom::sequence::preceded;

    // Strip optional trailing condition before matching the body — keeps the
    // body combinator focused on the cost-floor shape only.
    let (body_lower, condition_text) = if let Some((cond_pos, marker)) = [" as long as ", " if "]
        .into_iter()
        .filter_map(|marker| lower.rfind(marker).map(|pos| (pos, marker)))
        .max_by_key(|(pos, _)| *pos)
    {
        let cond = lower[cond_pos + marker.len()..]
            .trim()
            .trim_end_matches('.')
            .to_string();
        (lower[..cond_pos].trim_end_matches('.'), Some(cond))
    } else {
        (lower.trim_end_matches('.'), None)
    };

    // Body combinator: "each spell that would cost less than <N> mana to cast costs <N> mana to cast"
    let parse_body = (
        tag::<_, _, OracleError<'_>>("each spell that would cost less than "),
        nom_primitives::parse_number_or_x,
        tag(" mana to cast costs "),
        nom_primitives::parse_number_or_x,
        tag(" mana to cast"),
    );
    let (rest, (_, n1, _, n2, _)) = preceded(
        // Tolerate leading whitespace from the canonical-rewrite path.
        nom::character::complete::space0,
        parse_body,
    )
    .parse(body_lower)
    .ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    if n1 != n2 {
        return None;
    }
    let amount = ManaCost::generic(n1);

    let mut definition = StaticDefinition::new(StaticMode::ModifyCost {
        mode: CostModifyMode::Minimum,
        amount,
        spell_filter: None,
        dynamic_count: None,
        // CR 601.2f: the cost floor is applied after every Reduce/Raise settles
        // and only ever ADDS generic mana, so the CR 118.7b reach axis — which
        // governs where an unmatched colored REDUCTION unit may go — never
        // engages here. Present only because the field is shared with Reduce.
        reach: CostReductionReach::SpillsToGeneric,
    })
    .description(text.to_string());

    if let Some(cond_text) = condition_text {
        if let Some(sc) = parse_cost_modifier_condition(&cond_text) {
            definition.condition = Some(sc);
        } else if let Ok((rest_cond, sc)) = nom_condition::parse_inner_condition(&cond_text) {
            if rest_cond.trim().is_empty() || rest_cond.trim() == "." {
                definition.condition = Some(sc);
            }
        }
    }

    Some(definition)
}

#[cfg(test)]
mod tests {
    use super::promote_nested_ability_quotes;

    #[test]
    fn promote_nested_ability_quotes_old_growth_troll_chained_grants() {
        let body = "Enchanted Forest has '{T}: Add {G}{G}' and '{1}, {T}, Sacrifice this land: Create a tapped 4/4 green Troll Warrior creature token with trample.'";
        assert_eq!(
            promote_nested_ability_quotes(body),
            "Enchanted Forest has \"{T}: Add {G}{G}\" and \"{1}, {T}, Sacrifice this land: Create a tapped 4/4 green Troll Warrior creature token with trample.\""
        );
    }

    #[test]
    fn promote_nested_ability_quotes_harold_and_bob_single_grant() {
        let body = "Enchanted Forest has '{T}: Add three mana of any one color. You get two rad counters.'";
        assert_eq!(
            promote_nested_ability_quotes(body),
            "Enchanted Forest has \"{T}: Add three mana of any one color. You get two rad counters.\""
        );
    }

    #[test]
    fn promote_nested_ability_quotes_roar_creature_tap_mana_grant() {
        let body = "Creatures you control have '{T}: Add {R}, {G}, or {W}.'";
        assert_eq!(
            promote_nested_ability_quotes(body),
            "Creatures you control have \"{T}: Add {R}, {G}, or {W}.\""
        );
    }

    #[test]
    fn promote_nested_ability_quotes_leaves_unquoted_bodies_unchanged() {
        let body = "Creatures you control have flying";
        assert_eq!(promote_nested_ability_quotes(body), body);
    }

    /// CR 509.1b + CR 611.3a: the peel accepts exactly a terminal "and
    /// can't/cannot <restriction>" conjunct that `parse_restriction_modes`
    /// reads whole, and declines every other attached tail.
    #[test]
    fn split_trailing_restriction_conjunct_peels_and_declines() {
        use super::{
            attached_restriction_modes, parse_continuous_gets_has, parse_restriction_modes,
            split_trailing_restriction_conjunct, FilterProp, StaticMode, TargetFilter, TextPair,
            TypedFilter,
        };
        use crate::types::statics::ProhibitionScope;

        // Burden of Proof's Otherwise tail, from its verbatim line after
        // PATTERN 3b's "it has " → "has " rewrite.
        let original = "has base power and toughness 1/1 and can't block Detectives.";
        let lower = original.to_lowercase();
        let (head, modes) = split_trailing_restriction_conjunct(&TextPair::new(original, &lower))
            .expect("the terminal restriction conjunct is peeled");
        assert_eq!(head.original, "has base power and toughness 1/1");
        assert_eq!(head.lower, "has base power and toughness 1/1");
        assert_eq!(
            modes,
            vec![StaticMode::BlockRestriction {
                filter: TargetFilter::Not {
                    filter: Box::new(TargetFilter::Typed(
                        TypedFilter::default().subtype("Detective".to_string()),
                    )),
                },
            }]
        );
        // The original case is kept on the head the caller re-parses.
        let original_case = "Has Base Power and Toughness 1/1 and can't block Detectives.";
        let lower_case = original_case.to_lowercase();
        let (head, _) =
            split_trailing_restriction_conjunct(&TextPair::new(original_case, &lower_case))
                .expect("the peel is case-insensitive");
        assert_eq!(head.original, "Has Base Power and Toughness 1/1");

        let affected =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EnchantedBy]));

        // (i) Hunter's Blowgun's Otherwise tail ("Otherwise, it has reach."):
        // no conjunct, so the peel declines.
        let blowgun = "has reach.";
        assert!(
            parse_continuous_gets_has(
                blowgun,
                affected.clone(),
                blowgun,
                super::PrintedSubject::Other
            )
            .is_some(),
            "reach guard: the tail is a live continuous tail"
        );
        assert!(split_trailing_restriction_conjunct(&TextPair::new(blowgun, blowgun)).is_none());

        // (ii) Bonds of Faith's Otherwise tail ("Otherwise, it can't attack or
        // block."): a restriction, but not an "and " conjunct.
        let bonds = "can't attack or block.";
        assert_eq!(
            parse_restriction_modes("can't attack or block"),
            Some(vec![StaticMode::CantAttack, StaticMode::CantBlock]),
            "reach guard: the restriction itself parses"
        );
        assert!(split_trailing_restriction_conjunct(&TextPair::new(bonds, bonds)).is_none());

        // (iii) Shielding Plax's predicate ("Enchanted creature can't be the
        // target of spells or abilities your opponents control."): targeting
        // prohibitions stay on the shared composition path.
        let plax = "can't be the target of spells or abilities your opponents control";
        assert_eq!(
            parse_restriction_modes(plax),
            Some(vec![StaticMode::CantBeTargeted {
                who: ProhibitionScope::Opponents,
            }]),
            "reach guard: the targeting prohibition parses"
        );
        assert!(attached_restriction_modes(plax).is_none());
    }
}
