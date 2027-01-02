// CR 601.3 — casting/activation restriction statics.

use nom::bytes::complete::take_till;
use nom::character::complete::char;
use nom::combinator::{all_consuming, opt, verify};
use nom::sequence::{delimited, pair, preceded, terminated};

use crate::parser::oracle_condition::parse_restriction_condition;
use crate::types::ability::TurnWindow;
use crate::types::statics::RuleModExemptionAction;

#[allow(unused_imports)]
use super::prelude::*;
#[allow(unused_imports)]
use super::support::*;

/// CR 601.2 + CR 602.5 + CR 117.1a + CR 117.1b: Parse "[subject] can cast spells
/// and activate abilities only during {your | their own} turn(s)" — City of
/// Solitude class. Emits TWO statics (cast-half + activate-half) so the
/// runtime gates dispatch independently.
///
/// Subject → scope via the shared `strip_casting_prohibition_subject` helper.
/// Trailing "only during X turn(s)" → typed `WhenKind` via the same shared
/// `parse_when_clause` combinator that the cast-only branch uses.
///
/// Grammar:
///   <SUBJECT> "can cast spells and activate abilities " parse_when_clause
pub(crate) fn parse_cast_and_activate_only_during(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let lower = tp.lower;
    if !nom_primitives::scan_contains(lower, "can cast spells and activate abilities only during") {
        return None;
    }
    // Subject → scope.
    let (who, after_subject) = strip_casting_prohibition_subject(lower)?;
    // Verb phrase + shared when-clause combinator.
    fn parse_predicate(i: &str) -> OracleResult<'_, WhenKind> {
        let (i, _) =
            tag::<_, _, OracleError<'_>>("can cast spells and activate abilities ").parse(i)?;
        let (i, kind) = parse_when_clause(i)?;
        Ok((i, kind))
    }
    let (rest, kind) = parse_predicate(after_subject).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    let when = when_kind_to_condition(kind);

    // Preserve full Oracle text on both emitted statics' `description`.
    // CR 605.1a: City of Solitude per its 2009-10-01 ruling blocks mana
    // abilities — emit `ActivationExemption::None`. Future printings that
    // carve out mana abilities ("...except mana abilities") may extend the
    // parser to detect the exemption suffix; today no printed card uses that
    // shape.
    Some(vec![
        StaticDefinition::new(StaticMode::CantCastDuring {
            who: who.clone(),
            when: when.clone(),
        })
        .description(text.to_string()),
        StaticDefinition::new(StaticMode::CantActivateDuring {
            who,
            when,
            exemption: ActivationExemption::None,
        })
        .description(text.to_string()),
    ])
}

/// CR 704.5j: Parse a "the \"legend rule\" doesn't apply [to <scope> you control]"
/// static-ability line into a
/// `StaticMode::RuleModExemption { action: RuleModExemptionAction::LegendRule }`
/// definition.
///
/// - Global form ("the legend rule doesn't apply.") → `affected: None`
///   (Mirror Gallery).
/// - Scoped form ("... doesn't apply to <scope> you control.") → a
///   controller-scoped `affected` filter derived from `<scope>`.
///
/// Anchored on the canonical opening, so conditional / compound forms that do
/// not begin with the exemption clause — "If there are exactly two permanents
/// named …" (Brothers Yamazaki), "As long as you control …" (Mothers Yamazaki),
/// "Numot … have vigilance and haste, and the legend rule doesn't apply to
/// them" (The Herald of Numot) — fall through and remain Unimplemented rather
/// than being misparsed.
pub(crate) fn parse_legend_rule_exemption(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    let rest = nom_tag_tp(tp, "the \"legend rule\" doesn't apply")?;

    // Global form: nothing (or just the sentence terminator) follows.
    if rest.lower.trim().trim_end_matches('.').trim().is_empty() {
        return Some(
            StaticDefinition::new(StaticMode::RuleModExemption {
                action: RuleModExemptionAction::LegendRule,
            })
            .description(text.to_string()),
        );
    }

    // Scoped form: "... to <scope> you control."
    let scope = nom_tag_tp(&rest, " to ")?;
    let affected = parse_legend_rule_scope(&scope)?;
    Some(
        StaticDefinition::new(StaticMode::RuleModExemption {
            action: RuleModExemptionAction::LegendRule,
        })
        .affected(affected)
        .description(text.to_string()),
    )
}

/// CR 704.5i: Parse "Planeswalkers you control aren't put into their owners'
/// graveyards for having 0 loyalty." (Sanctum Lurker) into a
/// `StaticMode::RuleModExemption { action: RuleModExemptionAction::ZeroLoyalty }`
/// static whose controller-scoped affected filter names the planeswalkers the
/// source's controller controls.
///
/// Anchored on the full subject + predicate: conditional or compound variants
/// fall through rather than being broadened past what the card says.
pub(crate) fn parse_zero_loyalty_exemption(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    let rest = nom_tag_tp(tp, "planeswalkers you control")?;
    fn parse_predicate(input: &str) -> OracleResult<'_, ()> {
        all_consuming(value(
            (),
            terminated(
                (
                    tag(" aren"),
                    nom_condition::parse_apostrophe,
                    tag("t put into their owners"),
                    nom_condition::parse_apostrophe,
                    tag(" graveyards for having 0 loyalty"),
                ),
                opt(tag(".")),
            ),
        ))
        .parse(input)
    }
    parse_predicate(rest.lower.trim_end()).ok()?;
    Some(
        StaticDefinition::new(StaticMode::RuleModExemption {
            action: RuleModExemptionAction::ZeroLoyalty,
        })
        .affected(TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Planeswalker).controller(ControllerRef::You),
        ))
        .description(text.to_string()),
    )
}

/// CR 704.5a + CR 704.5b + CR 402.2: Parse "you|players [have no maximum hand
/// size and] don't lose the game for <reason>" into an optional
/// `NoMaximumHandSize` static followed by the one loss exemption the reason
/// names: "having 0 or less life" (Phyrexian Unlife class) or "drawing from an
/// empty library" (Mine, Mine, Mine!).
///
/// The clause switches off one state-based action, so it never lowers to
/// `CantLoseTheGame`. Anchored on the whole line: an unknown subject or reason
/// returns `None` instead of a broader protection.
pub(crate) fn parse_loss_exemption_statics(
    text: &str,
    lower: &str,
) -> Option<Vec<StaticDefinition>> {
    fn parse_line(
        input: &str,
    ) -> OracleResult<'_, (TargetFilter, Option<()>, RuleModExemptionAction)> {
        all_consuming(terminated(
            (
                alt((
                    value(
                        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
                        tag("you "),
                    ),
                    value(TargetFilter::Player, tag("players ")),
                )),
                opt(value((), tag("have no maximum hand size and "))),
                preceded(
                    (
                        tag("don"),
                        nom_condition::parse_apostrophe,
                        tag("t lose the game for "),
                    ),
                    alt((
                        value(
                            RuleModExemptionAction::ZeroLife,
                            tag("having 0 or less life"),
                        ),
                        value(
                            RuleModExemptionAction::EmptyLibraryDraw,
                            tag("drawing from an empty library"),
                        ),
                    )),
                ),
            ),
            opt(tag(".")),
        ))
        .parse(input)
    }

    let (_, (affected, hand_size, action)) = parse_line(lower.trim_end()).ok()?;
    let exemption = StaticDefinition::new(StaticMode::RuleModExemption { action })
        .affected(affected.clone())
        .description(text.to_string());
    let hand_size = hand_size
        .map(|()| lower_rule_static(RuleStaticPredicate::NoMaximumHandSize, None, affected, text));
    Some(hand_size.into_iter().chain([exemption]).collect())
}

/// CR 704.5j: Resolve the `<scope>` noun phrase of a legend-rule exemption
/// ("permanents you control", "creatures you control", "tokens you control",
/// "commanders you control", "Slivers you control", ...) into a
/// controller-scoped `affected` filter. The legend rule applies only to
/// permanents (CR 704.5j: "legendary permanents"), so only permanent card
/// types are accepted as bare-type scopes. Returns `None` for scopes this
/// parser cannot resolve precisely (e.g. the bare pronoun "them"), so those
/// cards are deferred rather than given a filter that silently matches nothing.
/// "creature tokens you control" is handled explicitly (The Master, Multiplied).
/// CR 109.5: "you control" resolves to the source's controller.
pub(crate) fn parse_legend_rule_scope(scope: &TextPair<'_>) -> Option<TargetFilter> {
    // Drop the trailing sentence terminator so the combinator suffix split sees
    // a clean "<descriptor> you control" phrase. allow-noncombinator: punctuation
    // cleanup on a pre-tokenized chunk, not parsing dispatch.
    let lower = scope.lower.trim_end().trim_end_matches('.').trim_end();
    let cleaned = TextPair::new(&scope.original[..lower.len()], lower);
    let base = parse_subject_suffix(&cleaned, " you control")?;

    // "permanents you control" — every permanent the controller controls
    // (Sakashima of a Thousand Faces, Mirror Box).
    if base.lower == "permanents" {
        return Some(TargetFilter::Typed(
            TypedFilter::permanent().controller(ControllerRef::You),
        ));
    }

    // "<Subtype>s you control" — permanents of a single subtype (Sliver
    // Gravemother, Spider-Verse). Require the subtype to consume the whole base
    // so multi-word scopes ("creature tokens") are deferred, not truncated.
    if base.lower == "creature tokens" {
        return Some(TargetFilter::Typed(
            TypedFilter::creature()
                .properties(vec![FilterProp::Token])
                .controller(ControllerRef::You),
        ));
    }

    // CR 704.5j: bare permanent card-type scopes ("creatures you control",
    // "artifacts you control", ...). Generalizes the "creatures" case (Council
    // of Reeds) to the whole "<permanent type>s you control" class. Only
    // permanent types map — the legend rule applies solely to permanents.
    if let Some(card_type) = legend_rule_permanent_type(base.lower) {
        return Some(TargetFilter::Typed(
            TypedFilter::new(card_type).controller(ControllerRef::You),
        ));
    }

    // CR 111.1 + CR 704.5j: "tokens you control" — any token permanent (Cadric,
    // Soul Kindler). Token-ness is a property, not a card type.
    if base.lower == "tokens" {
        return Some(TargetFilter::Typed(
            TypedFilter::permanent()
                .properties(vec![FilterProp::Token])
                .controller(ControllerRef::You),
        ));
    }

    // CR 903.3 + CR 704.5j: "commanders you control" — permanents that are
    // commanders. Commander designation is a card attribute, modeled as a
    // permanent property.
    if base.lower == "commanders" {
        return Some(TargetFilter::Typed(
            TypedFilter::permanent()
                .properties(vec![FilterProp::IsCommander])
                .controller(ControllerRef::You),
        ));
    }

    if let Some((canonical, consumed)) = parse_subtype(base.original) {
        if consumed == base.original.len() {
            return Some(TargetFilter::Typed(
                TypedFilter::permanent()
                    .subtype(canonical)
                    .controller(ControllerRef::You),
            ));
        }
    }

    None
}

/// CR 704.5j: Map a plural permanent card-type word ("creatures", "artifacts",
/// …) to its `TypeFilter`. Only permanent types are returned — the legend rule
/// applies solely to permanents — so instant/sorcery words (and anything else)
/// yield `None` and the card stays deferred rather than mis-scoped.
fn legend_rule_permanent_type(word: &str) -> Option<crate::types::ability::TypeFilter> {
    use crate::types::ability::TypeFilter;
    // Composed via nom `alt`/`value` per the combinator mandate; a new permanent
    // type is one extra `value(..., tag(...))` branch. Instant/sorcery words (and
    // anything else) fail every branch, so the card stays deferred.
    let (rest, tf) = alt((
        value(
            TypeFilter::Creature,
            tag::<_, _, OracleError<'_>>("creatures"),
        ),
        value(TypeFilter::Artifact, tag("artifacts")),
        value(TypeFilter::Enchantment, tag("enchantments")),
        value(TypeFilter::Planeswalker, tag("planeswalkers")),
        value(TypeFilter::Land, tag("lands")),
        value(TypeFilter::Battle, tag("battles")),
    ))
    .parse(word)
    .ok()?;
    rest.is_empty().then_some(tf)
}

/// CR 604.1 + CR 207.2c: split a leading "if <condition>, " gate off a static line,
/// returning the condition text (original case) and the remaining clause. A line
/// with no leading "if" yields `(None, tp)` unchanged. The condition ends at the
/// first ", " — the same clause boundary the leading-conditional grammar uses.
pub(crate) fn split_leading_if_gate<'a>(tp: &TextPair<'a>) -> (Option<&'a str>, TextPair<'a>) {
    let split = preceded(
        tag::<_, _, OracleError<'_>>("if "),
        pair(take_until(", "), tag(", ")),
    )
    .parse(tp.lower);
    let Ok((body_lower, (condition_lower, _))) = split else {
        return (None, *tp);
    };
    // ASCII lowercasing preserves byte lengths, so the lowercase offsets index
    // the original-case text.
    let body_start = tp.lower.len() - body_lower.len();
    let condition_start = body_start - ", ".len() - condition_lower.len();
    (
        Some(&tp.original[condition_start..condition_start + condition_lower.len()]),
        TextPair::new(&tp.original[body_start..], body_lower),
    )
}

/// CR 101.2: true when `lower` is exactly "<subject> can't be countered[.]" with
/// nothing after the phrase, so no unmodeled tail ("and the damage can't be
/// prevented") can ride along.
pub(crate) fn is_bare_cant_be_countered_clause(lower: &str) -> bool {
    all_consuming((
        take_until::<_, _, OracleError<'_>>("can't be countered"),
        tag("can't be countered"),
        opt(tag(".")),
    ))
    .parse(lower)
    .is_ok()
}

/// CR 604.1: the gate of a spell's own static line. X there is the X announced for
/// the spell (CR 107.3a + CR 107.3i), read from the spell object as `CostXPaid`;
/// every other gate goes to the shared static condition grammar.
fn parse_self_spell_gate(gate_text: &str) -> Option<StaticCondition> {
    let lower = gate_text.to_lowercase();
    let threshold = nom_parse_lower(&lower, |input| {
        all_consuming(nom_condition::parse_announced_x_threshold).parse(input)
    });
    match threshold {
        Some((comparator, amount)) => Some(StaticCondition::QuantityComparison {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::CostXPaid,
            },
            comparator,
            rhs: QuantityExpr::Fixed {
                value: i32::try_from(amount).ok()?,
            },
        }),
        None => parse_static_condition(gate_text),
    }
}

/// nom: "<this spell> can't be countered and the damage can't be prevented[.]", with
/// nothing after it. The first clause must name the spell itself.
fn parse_uncounterable_unpreventable_clause(input: &str) -> OracleResult<'_, TargetFilter> {
    all_consuming(terminated(
        verify(nom_target::parse_self_reference, |subject| {
            matches!(subject, TargetFilter::SelfRef)
        }),
        (
            tag(" can't be countered and the damage "),
            alt((tag("can't"), tag("cannot"))),
            tag(" be prevented"),
            opt(tag(".")),
        ),
    ))
    .parse(input)
}

/// CR 101.2 + CR 113.6 + CR 604.2 + CR 615.12: "[If <gate>, ]this spell can't be
/// countered and the damage can't be prevented." (Banefire; Demonfire behind
/// "Hellbent — "). One static line of the spell states two prohibitions under one
/// gate, so it yields two definitions that share the condition. Both function on the
/// stack: `CantBeCountered` by the CR 113.6g default its self-reference already
/// has, the damage half by naming the zone, because a self-referential
/// `DamagePreventionDisabled` without zones belongs to a permanent.
///
/// Atomic: a gate that doesn't type yields `None`, which leaves the line to the
/// single-return "can't be countered" arm and its coverage-visible marker.
pub(crate) fn parse_self_spell_uncounterable_unpreventable_statics(
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let (gate_text, body) = split_leading_if_gate(&tp);
    let subject = nom_parse_lower(body.lower, parse_uncounterable_unpreventable_clause)?;
    let gate = match gate_text {
        Some(gate_text) => Some((parse_self_spell_gate(gate_text)?, gate_text)),
        None => None,
    };

    let uncounterable = StaticDefinition::new(StaticMode::CantBeCountered);
    let unpreventable =
        StaticDefinition::new(StaticMode::DamagePreventionDisabled { combat_scope: None })
            .active_zones(vec![Zone::Stack]);
    Some(
        [uncounterable, unpreventable]
            .into_iter()
            .map(|def| {
                let mut def = def.affected(subject.clone()).description(text.to_string());
                if let Some((condition, gate_text)) = &gate {
                    attach_gated_condition(&mut def, condition.clone(), gate_text);
                }
                def
            })
            .collect(),
    )
}

/// Parse the subject of "X can't be countered" lines.
/// CR 101.2: Returns SelfRef for "~ can't be countered", or a typed filter for
/// "Green spells you control can't be countered", "Creature spells you control can't be countered", etc.
pub(crate) fn parse_cant_be_countered_subject(tp: &TextPair) -> TargetFilter {
    // Find the subject before "can't be countered"
    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    if let Some(pos) = tp.lower.find("can't be countered") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        let subject = tp.lower[..pos].trim();
        // Self-referential: "~" or card name (handled by tp.contains matching the card name)
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        if subject.is_empty() || subject == "~" || subject.ends_with(" ~") {
            // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            return TargetFilter::SelfRef;
        }
        let normalized = format!("all {subject}");
        let (filter, rest) = parse_target(&normalized);
        if rest.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
            return filter;
        }
    }
    TargetFilter::SelfRef
}

/// CR 301.5 + CR 303.4 + CR 701.3a: Parse a positive attachment restriction —
/// "~ can be attached only to {filter}" — into a `StaticMode::AttachmentRestriction`
/// carrying the legal-host `TargetFilter`.
///
/// The subject is always the source Aura/Equipment itself: by the time the static
/// parser sees the line, "This Equipment" / the card name has already been
/// normalized to `~` (see `SELF_REF_TYPE_PHRASES` / `normalize_self_refs_for_static`).
/// We therefore require the `~` subject and reject any non-self subject so a
/// hypothetical "other equipment can be attached only to ..." (no such printed
/// card) is deferred rather than mis-scoped.
///
/// Grammar:
///   "~ can be attached only to " <FILTER> "."?
///
/// `<FILTER>` is parsed by the shared `parse_target` building block (the same
/// combinator used for "a creature with power N or greater", "a legendary
/// creature", "an {type}", etc.) — no new filter language is invented. The
/// entire remainder must be consumed; a non-empty tail means the filter phrase
/// was only partially understood, so we bail to avoid a silently-wrong filter.
///
/// Corpus: O-Naginata ("a creature with power 3 or greater"), Gate Smasher
/// ("a creature with toughness 4 or greater"), Konda's Banner ("a legendary
/// creature").
pub(crate) fn parse_attach_only_restriction(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    // Require the self-referential subject + verb phrase. `nom_tag_tp` consumes
    // the prefix on the lowercase view while preserving original casing on the
    // returned remainder (needed for `parse_target`'s type-name canonicalization).
    let rest = nom_tag_tp(tp, "~ can be attached only to ")?;

    // Trim the sentence terminator before handing the noun phrase to parse_target.
    // allow-noncombinator: punctuation cleanup on a pre-tokenized chunk, not dispatch.
    let host_phrase = rest.original.trim().trim_end_matches('.').trim();

    let (filter, tail) = parse_target(host_phrase);
    // The whole host phrase must be consumed and must resolve to a real filter —
    // `parse_target` returns `TargetFilter::Any` / `SelfRef` for input it cannot
    // interpret, which would silently whitelist everything/nothing.
    if !tail.trim().is_empty() || matches!(filter, TargetFilter::Any | TargetFilter::SelfRef) {
        return None;
    }

    Some(
        StaticDefinition::new(StaticMode::AttachmentRestriction { filter })
            .affected(TargetFilter::SelfRef)
            .description(text.to_string()),
    )
}

/// CR 605.1a: Parse the optional "unless they're mana abilities" suffix that
/// follows a `CantBeActivated` predicate. Returns `ActivationExemption::None`
/// (and the unconsumed input) when no suffix is present.
///
/// Composed from nom `tag()`/`alt()`/`value()`/`preceded`/`opt` so additional
/// exemption kinds can be added as one combinator branch when a real card needs
/// them — do not add variants speculatively.
pub(crate) fn parse_activation_exemption_suffix(
    input: &str,
) -> OracleResult<'_, ActivationExemption> {
    // CR 605.1a: the " unless they're mana abilities" carve-out, tolerant of both
    // the ASCII and U+2019 apostrophe via the shared suffix combinator.
    let mut parser = opt(value(
        ActivationExemption::ManaAbilities,
        super::shared::parse_mana_ability_exemption_suffix,
    ));
    let (rest, exemption) = parser.parse(input)?;
    Ok((rest, exemption.unwrap_or_default()))
}

pub(crate) fn parse_cant_be_activated_exemption_in_text(lower: &str) -> ActivationExemption {
    nom_primitives::scan_preceded(lower, |i| {
        // CR 605.1a: dual-apostrophe predicate + dual-apostrophe exemption suffix,
        // so a U+2019 self-reference / attached line still records the carve-out.
        preceded(
            super::shared::parse_cant_be_activated_predicate,
            parse_activation_exemption_suffix,
        )
        .parse(i)
    })
    .and_then(|(_, exemption, tail)| {
        let trimmed_tail = tail.trim_end_matches('.').trim();
        if trimmed_tail.is_empty() {
            Some(exemption)
        } else {
            None
        }
    })
    .unwrap_or_default()
}

/// CR 602.5 + CR 603.2a: Parse global filter-scoped activation prohibitions.
///
/// Shape: `"Activated abilities of <source-filter> can't be activated[ unless they're <kind> abilities]."`
///
/// Source filter dispatch:
/// - `"sources with the chosen name"` → `TargetFilter::HasChosenName` (Pithing Needle,
///   Phyrexian Revoker, Sorcerous Spyglass — the chosen-name name-picker class).
/// - Otherwise delegates to `parse_type_phrase_folding` for type-list + controller-suffix
///   forms (Karn, Clarion Conqueror).
///
/// The scope on the activator axis is always `AllPlayers` — CR 602.5 prohibits the
/// ability itself, not a specific player; opponent-ness rides on the filter's
/// `ControllerRef`.
///
/// CR 605.1a: The optional "unless they're mana abilities" suffix produces
/// `ActivationExemption::ManaAbilities`; runtime enforcement (CR 605.1a definition
/// of mana abilities) lives in `casting.rs::is_blocked_by_cant_be_activated` via
/// `mana_abilities::is_mana_ability` — the single classifier authority.
///
/// Returns `None` for the self-reference case ("its activated abilities can't be activated"
/// / "activated abilities can't be activated" on creature text), which the self-ref
/// branch below handles directly.
pub(crate) fn parse_filter_scoped_cant_be_activated(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    // Require the "activated abilities of " prefix — distinguishes from the self-ref
    // "its activated abilities can't be activated" / bare "activated abilities can't be
    // activated" forms which are handled separately.
    let rest_tp = nom_tag_tp(tp, "activated abilities of ")?;

    // CR 605.1a: Pithing Needle / Phyrexian Revoker / Sorcerous Spyglass class —
    // "sources with the chosen name". Composed nom dispatch: `tag` matches the
    // chosen-name source phrase, then `tag` consumes the predicate, then the
    // exemption combinator handles the optional suffix.
    if let Ok((after_source, source_filter)) = (value(
        TargetFilter::HasChosenName,
        tag::<_, _, OracleError<'_>>("sources with the chosen name"),
    ))
    .parse(rest_tp.lower)
    {
        // CR 605.1a: the predicate carries either apostrophe glyph — mirror the
        // dual-branch used everywhere else (no global apostrophe normalization).
        if let Ok((after_predicate, _)) = alt((
            tag::<_, _, OracleError<'_>>(" can't be activated"),
            tag::<_, _, OracleError<'_>>(" can\u{2019}t be activated"),
        ))
        .parse(after_source)
        {
            // Optional "unless they're..." suffix, then the trailing period (or end-of-input).
            if let Ok((tail, exemption)) = parse_activation_exemption_suffix(after_predicate) {
                let trimmed_tail = tail.trim_end_matches('.').trim();
                if trimmed_tail.is_empty() {
                    return Some(
                        StaticDefinition::new(StaticMode::CantBeActivated {
                            who: ProhibitionScope::AllPlayers,
                            source_filter,
                            exemption,
                            // CR 606.2: "activated abilities of X" prohibitions are
                            // not kind-narrowed — they block any activated ability.
                            kind: None,
                        })
                        .description(text.to_string()),
                    );
                }
            }
        }
    }

    // Otherwise fall back to the type-list + controller-suffix form (Karn,
    // Clarion, Damping Matrix, Sharkey). Split ON the "... can't be activated"
    // predicate — rather than requiring the line to END there — so an optional
    // " unless they're mana abilities" carve-out (Damping Matrix: "Activated
    // abilities of artifacts and creatures can't be activated unless they're mana
    // abilities") is parsed the same way as the chosen-name branch above.
    // CR 605.1a: accept both apostrophe glyphs on the type-list predicate too.
    // `parse_type_phrase_folding` consumes the filter and leaves the predicate. Re-wrap
    // that tail as a TextPair so the predicate stays in the nom parser family.
    let (source_filter, filter_tail) = parse_type_phrase_folding(rest_tp.original);
    let filter_end = rest_tp.original.len().checked_sub(filter_tail.len())?;
    let filter_tail = TextPair::new(
        &rest_tp.original[filter_end..],
        &rest_tp.lower[filter_end..],
    );
    // `parse_type_phrase_folding` returns `SelfRef` for unparseable input — treat that as a
    // parse failure and fall through to the self-ref branch in parse_static_line.
    if matches!(source_filter, TargetFilter::SelfRef) {
        return None;
    }
    let after_predicate = nom_tag_tp(&filter_tail, " can't be activated")
        .or_else(|| nom_tag_tp(&filter_tail, " can\u{2019}t be activated"))?;
    // CR 605.1a: optional " unless they're mana abilities" carve-out (Damping
    // Matrix); the suffix combinator yields `ActivationExemption::None` when it is
    // absent (Karn, Clarion). Nothing but a trailing period may follow it.
    let (exempt_tail, exemption) = parse_activation_exemption_suffix(after_predicate.lower).ok()?;
    if !exempt_tail.trim_end_matches('.').trim().is_empty() {
        return None;
    }
    Some(
        StaticDefinition::new(StaticMode::CantBeActivated {
            who: ProhibitionScope::AllPlayers,
            source_filter,
            exemption,
            // CR 606.2: "activated abilities of X" prohibitions are not
            // kind-narrowed — they block any activated ability.
            kind: None,
        })
        .description(text.to_string()),
    )
}

/// CR 602.5 + CR 606.2: Parse the subject-first loyalty-activation prohibition
/// `"<subject> can't activate <type>s' loyalty abilities"` — The Immortal Sun:
/// "Players can't activate planeswalkers' loyalty abilities."
///
/// The subject axis routes through the shared `strip_casting_prohibition_subject`
/// (players → `AllPlayers`, you → `Controller`, your opponents → `Opponents`), so
/// this combinator covers the whole scope class, not just this one card. The
/// possessive type phrase ("planeswalkers'") is parsed generically via the shared
/// `nom_target::parse_type_phrase`, so `source_filter = Typed(Planeswalker)` for
/// this card and the same combinator would emit any other possessive type. That
/// permanent axis is required: paired with `kind = Some(Loyalty)` it leaves
/// alone a loyalty ability of a permanent that isn't a planeswalker (CR 606.3;
/// Grand Master of Flowers at seven loyalty). `kind = Some(Loyalty)` narrows to loyalty abilities only (CR 606.2:
/// an activated ability with a loyalty symbol in its cost); runtime
/// classification routes through the single-authority `is_loyalty_ability_cost`
/// in `casting.rs::is_blocked_by_cant_be_activated`.
///
/// Dual-apostrophe on both the `can't` verb and the possessive `'`, since there
/// is no global apostrophe normalization in the parser pipeline (mirrors every
/// other activation-prohibition predicate).
pub(crate) fn parse_subject_cant_activate_loyalty(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    // 1. Subject → scope via the shared building block (single authority for
    //    subject→`ProhibitionScope` mapping).
    let (who, predicate) = strip_casting_prohibition_subject(tp.lower)?;
    // 2. "can't activate " — dual apostrophe.
    let (after_verb, _) = alt((
        tag::<_, _, OracleError<'_>>("can't activate "),
        tag("can\u{2019}t activate "),
    ))
    .parse(predicate)
    .ok()?;
    // 3. Possessive plural type phrase → `Typed(...)` generically.
    let (after_type, source_filter) = nom_target::parse_type_phrase(after_verb).ok()?;
    // 4. Possessive apostrophe + " loyalty abilities" (dual apostrophe); only a
    //    trailing period may follow.
    let (tail, _) = alt((
        tag::<_, _, OracleError<'_>>("' loyalty abilities"),
        tag("\u{2019} loyalty abilities"),
        tag("'s loyalty abilities"),
        tag("\u{2019}s loyalty abilities"),
    ))
    .parse(after_type)
    .ok()?;
    if !tail.trim_end_matches('.').trim().is_empty() {
        return None;
    }
    Some(
        StaticDefinition::new(StaticMode::CantBeActivated {
            who,
            source_filter,
            // CR 605.1a: no mana-ability carve-out on this class.
            exemption: ActivationExemption::None,
            // CR 606.2: narrow the prohibition to loyalty abilities only.
            kind: Some(ActivatedAbilityKind::Loyalty),
        })
        .description(text.to_string()),
    )
}

/// CR 701.23 + CR 101.2: Parse CantSearchLibrary statics — a "can't search"
/// continuous effect takes precedence over any effect directing a search.
///
/// Supported Oracle classes:
/// - "Spells and abilities <scope> can't cause their controller to search their
///   library." (Ashiok class)
/// - "Players can't search libraries." / "Each player can't search libraries."
///   (Mindlock Orb class)
pub(crate) fn parse_cant_search_library(tp: &TextPair<'_>, text: &str) -> Option<StaticDefinition> {
    fn parse_search_negation_prefix(input: &str) -> OracleResult<'_, ()> {
        let (input, _) = alt((
            value((), tag::<_, _, OracleError<'_>>("can't ")),
            value((), tag("cannot ")),
            value((), tag("may not ")),
        ))
        .parse(input)?;
        Ok((input, ()))
    }

    fn parse_cause_controller_search_their_library(input: &str) -> OracleResult<'_, ()> {
        let (input, _) = parse_search_negation_prefix(input)?;
        let (input, _) = tag::<_, _, OracleError<'_>>("cause their controller to ").parse(input)?;
        let (input, _) = tag("search ").parse(input)?;
        let (input, _) = tag("their library").parse(input)?;
        Ok((input, ()))
    }

    fn parse_search_libraries(input: &str) -> OracleResult<'_, ()> {
        let (input, _) = parse_search_negation_prefix(input)?;
        let (input, _) = tag::<_, _, OracleError<'_>>("search ").parse(input)?;
        let (input, _) = tag("libraries").parse(input)?;
        Ok((input, ()))
    }

    // Ashiok class: "Spells and abilities <scope> can't cause their controller to
    // search their library."
    if let Some(rest_tp) = nom_tag_tp(tp, "spells and abilities ") {
        // Strip the controller suffix — scope identifier rides on the possessive phrase.
        let (cause, predicate) = strip_controller_possessive_scope(rest_tp.original)?;
        let predicate_lower = predicate.to_lowercase();
        // Compose as modal + causal clause + search target; avoid verbatim phrase matching.
        nom_on_lower(predicate, &predicate_lower, |i| {
            let (i, _) = parse_cause_controller_search_their_library(i)?;
            let (i, _) = opt(tag(".")).parse(i)?;
            let (i, _) = eof(i)?;
            Ok((i, ()))
        })?;
        return Some(
            StaticDefinition::new(StaticMode::CantSearchLibrary {
                cause,
                subject: SearchProhibitionSubject::CauseController,
            })
            .description(text.to_string()),
        );
    }

    // Mindlock Orb class: "Players can't search libraries." / "Each player can't
    // search libraries." (all players), and opponent-scoped direct search
    // prohibitions ("Your opponents can't search libraries.").
    let (cause, predicate) = strip_casting_prohibition_subject(tp.lower)?;
    if !matches!(
        cause,
        ProhibitionScope::AllPlayers | ProhibitionScope::Opponents
    ) {
        return None;
    }
    let predicate_lower = predicate.to_lowercase();
    // Compose as modal + "search" + object noun, not a single full-string tag.
    nom_on_lower(predicate, &predicate_lower, |i| {
        let (i, _) = parse_search_libraries(i)?;
        let (i, _) = opt(tag(".")).parse(i)?;
        let (i, _) = eof(i)?;
        Ok((i, ()))
    })?;

    Some(
        StaticDefinition::new(StaticMode::CantSearchLibrary {
            cause,
            subject: SearchProhibitionSubject::Searcher,
        })
        .description(text.to_string()),
    )
}

/// CR 701.23f + CR 614.1a: Parse the top-N library-search restriction class —
/// "If an opponent would search a library, that player searches the top N cards
/// of that library instead." (Aven Mindcensor). Parameterized by SEARCHER scope
/// (`who`) and the visible-portion `count`. Lowers to
/// `StaticMode::RestrictLibrarySearchToTop`; runtime enforcement lives in
/// game/effects/search_library.rs.
///
/// Supported Oracle classes:
/// - "If an opponent would search a library, that player searches the top N
///   cards of that library instead." (`who = Opponents`)
/// - "If a player would search a library, that player searches the top N cards
///   of that library instead." (`who = AllPlayers`)
pub(crate) fn parse_restrict_search_to_top(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    fn parse_restrict_clause(input: &str) -> OracleResult<'_, (ProhibitionScope, u32)> {
        let (input, _) = tag::<_, _, OracleError<'_>>("if ").parse(input)?;
        // Searcher scope: "an opponent" → Opponents, "a player" → AllPlayers.
        let (input, who) = alt((
            value(ProhibitionScope::Opponents, tag("an opponent")),
            value(ProhibitionScope::AllPlayers, tag("a player")),
        ))
        .parse(input)?;
        let (input, _) =
            tag(" would search a library, that player searches the top ").parse(input)?;
        let (input, count) = nom_primitives::parse_number(input)?;
        let (input, _) = tag(" cards of that library instead").parse(input)?;
        let (input, _) = opt(tag(".")).parse(input)?;
        let (input, _) = eof(input)?;
        Ok((input, (who, count)))
    }

    let (who, count) =
        nom_on_lower(tp.original, tp.lower, parse_restrict_clause).map(|(parsed, _rest)| parsed)?;
    Some(
        StaticDefinition::new(StaticMode::RestrictLibrarySearchToTop { who, count })
            .description(text.to_string()),
    )
}

fn parse_control_players_during_own_library_search_clause(
    input: &str,
) -> OracleResult<'_, ProhibitionScope> {
    let (input, _) = tag::<_, _, OracleError<'_>>("you control ").parse(input)?;
    let (input, who) = alt((
        value(ProhibitionScope::Opponents, tag("your opponents")),
        value(ProhibitionScope::AllPlayers, tag("players")),
    ))
    .parse(input)?;
    let (input, _) = tag(" while ").parse(input)?;
    let (input, _) = alt((tag("they're "), tag("they are "))).parse(input)?;
    let (input, _) = tag("searching their libraries").parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    let (input, _) = eof(input)?;
    Ok((input, who))
}

/// Single parser-authoritative classifier for the search-scoped player-control
/// static. Keeping routing and semantic parsing on the same nom production
/// prevents the classifier from accepting a sentence the leaf parser rejects.
pub(crate) fn is_control_players_during_own_library_search(lower: &str) -> bool {
    nom_parse_lower(
        lower,
        parse_control_players_during_own_library_search_clause,
    )
    .is_some()
}

/// CR 724.1a + CR 724.5: Parse the class that controls scoped players only
/// while they search their own libraries. The scope remains parameterized so
/// this is an engine building block rather than an Opposition Agent special
/// case.
pub(crate) fn parse_control_players_during_own_library_search(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    let (who, _) = nom_on_lower(
        tp.original,
        tp.lower,
        parse_control_players_during_own_library_search_clause,
    )?;
    Some(
        StaticDefinition::new(StaticMode::ControlPlayersDuringOwnLibrarySearch { who })
            .description(text.to_string()),
    )
}

/// CR 603.2 + CR 101.2: Parse "Triggered abilities <scope> can't cause you to
/// sacrifice or exile <affected>." statics (The Master, Multiplied class). The
/// "can't" effect takes precedence over the triggered ability directing the action.
///
/// Supported Oracle class:
/// - "Triggered abilities you control can't cause you to sacrifice or exile
///   creature tokens you control."
pub(crate) fn parse_cant_cause_sacrifice_or_exile(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    fn parse_sacrifice_or_exile_negation(input: &str) -> OracleResult<'_, ()> {
        let (input, _) = alt((
            value((), tag::<_, _, OracleError<'_>>("can't ")),
            value((), tag("cannot ")),
            value((), tag("may not ")),
        ))
        .parse(input)?;
        let (input, _) = tag::<_, _, OracleError<'_>>("cause you to ").parse(input)?;
        let (input, _) =
            alt((tag("sacrifice or exile "), tag("exile or sacrifice "))).parse(input)?;
        Ok((input, ()))
    }

    let rest = nom_tag_tp(tp, "triggered abilities ")?;
    let (cause, predicate) = strip_controller_possessive_scope(rest.original)?;
    let predicate_lower = predicate.to_lowercase();
    nom_on_lower(predicate, &predicate_lower, |i| {
        let (i, _) = parse_sacrifice_or_exile_negation(i)?;
        let (i, _) = tag("creature tokens you control").parse(i)?;
        let (i, _) = opt(tag(".")).parse(i)?;
        let (i, _) = eof(i)?;
        Ok((i, ()))
    })?;
    let affected = TargetFilter::Typed(
        TypedFilter::creature()
            .properties(vec![FilterProp::Token])
            .controller(ControllerRef::You),
    );
    Some(
        StaticDefinition::new(StaticMode::CantCauseSacrificeOrExile { cause })
            .affected(affected)
            .description(text.to_string()),
    )
}

/// CR 701.9a (discard) + CR 701.21a (sacrifice) + CR 109.5: One action phrase
/// inside a "can't cause you to <action list>" forced-action prohibition. A
/// future forced action (e.g. "can't cause you to pay life") slots in as an
/// additional `alt()` branch here without restructuring the caller.
fn parse_forced_action_phrase(input: &str) -> OracleResult<'_, CostCategory> {
    alt((
        value(
            CostCategory::SacrificesPermanent,
            tag("sacrifice permanents"),
        ),
        value(CostCategory::Discards, tag("discard cards")),
    ))
    .parse(input)
}

/// A list of 1+ forced-action phrases joined by ", "/" or "/" and " (Tamiyo,
/// Collector of Tales: "discard cards or sacrifice permanents").
fn parse_forced_action_list(input: &str) -> OracleResult<'_, Vec<CostCategory>> {
    separated_list1(
        alt((
            tag(", and "),
            tag(", or "),
            tag(" and "),
            tag(" or "),
            tag(", "),
        )),
        parse_forced_action_phrase,
    )
    .parse(input)
}

/// CR 701.9a (discard) + CR 701.21a (sacrifice) + CR 609.3 + CR 109.5: Parse
/// "Spells and abilities <scope> can't cause you to <action list>." statics —
/// a player-level protection distinct from `CantCauseSacrificeOrExile` (The
/// Master, Multiplied — triggered abilities ONLY, filtered to a specific
/// affected-object subset): this protects the player wholesale against ANY
/// spell or ability, regardless of which permanent/card would be affected.
///
/// Supported Oracle classes:
/// - "Spells and abilities your opponents control can't cause you to
///   sacrifice permanents." (Sigarda, Host of Herons; Tajuru Preserver)
/// - "Spells and abilities your opponents control can't cause you to discard
///   cards or sacrifice permanents." (Tamiyo, Collector of Tales)
pub(crate) fn parse_cant_cause_forced_action(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    let rest_tp = nom_tag_tp(tp, "spells and abilities ")?;
    // Scope rides on the controller-possessive suffix, mirroring
    // `parse_cant_search_library` (Ashiok class) and
    // `parse_cant_cause_sacrifice_or_exile` (The Master, Multiplied class).
    let (cause, predicate) = strip_controller_possessive_scope(rest_tp.original)?;
    let predicate_lower = predicate.to_lowercase();
    let (actions, _) = nom_on_lower(predicate, &predicate_lower, |i| {
        let (i, _) = tag("can't cause you to ").parse(i)?;
        let (i, actions) = parse_forced_action_list(i)?;
        let (i, _) = opt(tag(".")).parse(i)?;
        let (i, _) = eof(i)?;
        Ok((i, actions))
    })?;
    Some(
        StaticDefinition::new(StaticMode::CantCauseForcedAction { cause, actions })
            .description(text.to_string()),
    )
}

/// CR 603.2g + CR 603.6a + CR 700.4: Parse Torpor Orb / Hushbringer-class
/// "Creatures entering [the battlefield] [and dying] don't cause abilities to trigger."
///
/// The optional `and dying` clause toggles the `Dies` event in the event set.
/// Parser constructs events in canonical order `[EntersBattlefield, Dies]`.
pub(crate) fn parse_suppress_triggers(tp: &TextPair<'_>, text: &str) -> Option<StaticDefinition> {
    use crate::types::statics::SuppressedTriggerEvent;

    // Consume the type-list + optional controller suffix (e.g., "Creatures your
    // opponents control"). `parse_type_phrase_folding` returns the unconsumed tail.
    let (source_filter, tail) = parse_type_phrase_folding(tp.original);
    // Require a meaningful type constraint — reject the `SelfRef` fallback that
    // `parse_type_phrase_folding` returns when it fails to identify any type.
    if matches!(source_filter, TargetFilter::SelfRef) {
        return None;
    }
    // Match the predicate: "entering [the battlefield] [and dying] don't cause
    // abilities to trigger[.]"
    let tail_trimmed = tail.trim_start();
    let tail_lower = tail_trimmed.to_lowercase();
    // Start with "entering"
    let after_entering = nom_tag_lower(tail_trimmed, &tail_lower, "entering ")?;
    let after_entering_lower = after_entering.to_lowercase();
    // Optional "the battlefield " — accept both with and without (Oracle errata varies).
    let after_tb = nom_tag_lower(after_entering, &after_entering_lower, "the battlefield ")
        .unwrap_or(after_entering);
    let after_tb_lower = after_tb.to_lowercase();
    // Optional "[or|and] dying" clause (Hushbringer — the Oracle uses "or";
    // accept "and" too for defensive parsing of close variants).
    let (events, after_dying) = if let Some(rest) =
        nom_tag_lower(after_tb, &after_tb_lower, "or dying ")
            .or_else(|| nom_tag_lower(after_tb, &after_tb_lower, "and dying "))
    {
        (
            vec![
                SuppressedTriggerEvent::EntersBattlefield,
                SuppressedTriggerEvent::Dies,
            ],
            rest,
        )
    } else {
        (vec![SuppressedTriggerEvent::EntersBattlefield], after_tb)
    };
    let after_dying_lower = after_dying.to_lowercase();
    let after_verb = nom_tag_lower(after_dying, &after_dying_lower, "don't cause abilities")?;
    let trigger_source_filter =
        if let Some(rest) = nom_tag_lower(after_verb, &after_verb.to_lowercase(), " of ") {
            let (filter, remainder) = parse_type_phrase_folding(rest);
            if matches!(filter, TargetFilter::SelfRef)
                || !matches!(remainder.trim(), "to trigger" | "to trigger.")
            {
                return None;
            }
            Some(filter)
        } else if matches!(after_verb.trim(), "to trigger" | "to trigger.") {
            None
        } else {
            return None;
        };
    Some(
        StaticDefinition::new(StaticMode::SuppressTriggers {
            source_filter,
            trigger_source_filter,
            events,
        })
        .description(text.to_string()),
    )
}

/// CR 109.5 + CR 102.1: Strip a "<possessive> control" / "<possessive> controls" suffix
/// from an Oracle noun phrase and return `(ProhibitionScope, remaining_predicate)`.
///
/// Used by Ashiok-class prohibitions where the scope rides on the controller suffix
/// of a preceding noun phrase (e.g., "spells and abilities your opponents control ...").
/// Distinct from `strip_casting_prohibition_subject` which consumes sentence-subject
/// pronoun forms like "you" / "your opponents".
pub(crate) fn strip_controller_possessive_scope(tp: &str) -> Option<(ProhibitionScope, &str)> {
    let lower = tp.to_lowercase();
    // Try "your opponents control " first (plural form — Ashiok).
    if let Some(rest) = nom_tag_lower(tp, &lower, "your opponents control ") {
        return Some((ProhibitionScope::Opponents, rest));
    }
    // "an opponent controls " (singular form).
    if let Some(rest) = nom_tag_lower(tp, &lower, "an opponent controls ") {
        return Some((ProhibitionScope::Opponents, rest));
    }
    // "you control " — Controller scope.
    if let Some(rest) = nom_tag_lower(tp, &lower, "you control ") {
        return Some((ProhibitionScope::Controller, rest));
    }
    None
}

/// Strip a subject prefix that maps to a `ProhibitionScope`.
/// Returns `(scope, remaining_predicate)` or `None` if no known subject prefix matches.
/// Shared by all casting prohibition parsers (CantCastDuring, PerTurnCastLimit, etc.).
pub(crate) fn strip_casting_prohibition_subject(tp: &str) -> Option<(ProhibitionScope, &str)> {
    nom_tag_lower(tp, tp, "each opponent ")
        .or_else(|| nom_tag_lower(tp, tp, "your opponents "))
        .map(|rest| (ProhibitionScope::Opponents, rest))
        .or_else(|| nom_tag_lower(tp, tp, "you ").map(|rest| (ProhibitionScope::Controller, rest)))
        .or_else(|| {
            nom_tag_lower(tp, tp, "each player ")
                .or_else(|| nom_tag_lower(tp, tp, "players "))
                .map(|rest| (ProhibitionScope::AllPlayers, rest))
        })
        .or_else(|| {
            // CR 303.4e: "Enchanted player" — the player enchanted by an aura.
            nom_tag_lower(tp, tp, "enchanted player ")
                .map(|rest| (ProhibitionScope::EnchantedCreatureController, rest))
        })
}

/// CR 601.2 + CR 601.3a + CR 604.1: Parse the "<SUBJECT> who has/have cast a [type] spell
/// this turn can't cast additional [type] spells." phrasing (Ethersworn Canonist) into
/// the equivalent `PerTurnCastLimit { max: 1, spell_filter: <type> }`.
///
/// Casting prohibitions are authorized by CR 601.2 (legality-to-cast check) and CR
/// 601.3a (the "qualities prohibit casting" rule); the per-turn enforcement window
/// is the static itself (CR 604.1).
///
/// The conditional subject ("who has cast a [type] spell this turn") combined with
/// "can't cast additional [type] spells" is logically equivalent to "can't cast more
/// than one [type] spell each turn" — once a player has cast a matching spell, every
/// further matching spell is "additional" and prohibited.
///
/// The subject prefix is parsed via the shared `strip_casting_prohibition_subject`
/// building block so this combinator covers the full subject axis (each player, each
/// opponent, you, your opponents, enchanted player — not just AllPlayers). Both the
/// subject-clause type phrase and the object-clause type phrase must match. If they
/// diverge (a hypothetical future card like "who has cast an artifact spell ... can't
/// cast noncreature spells"), the `max=1` reduction is no longer sound and we return
/// `None` so the line falls through to other parsers (or `Unimplemented`).
pub(crate) fn parse_conditional_subject_per_turn_cast_limit(
    tp: &str,
    text: &str,
) -> Option<StaticDefinition> {
    // 1. Strip subject prefix → scope, via the shared building block. This is the
    //    single authority for subject→`ProhibitionScope` mapping; inlining a
    //    hard-coded "each player" branch here would silently exclude every other
    //    scope (each opponent, you, your opponents, enchanted player).
    let (who, predicate) = strip_casting_prohibition_subject(tp)?;

    // 2. Nom dispatch on the predicate: assemble the conditional-cast grammar as
    //    composed combinators.
    //   ("who has cast " | "who have cast ") ("a " | "an ") <SUBJECT_TYPE>
    //   " spell this turn can't cast additional " <OBJECT_TYPE> (" spell" | " spells") "."?
    //
    // `take_until` is the canonical nom combinator for "everything up to delimiter",
    // the structural counterpart to manually slicing on a found substring.
    let mut parser = (
        alt((
            tag::<_, _, OracleError<'_>>("who has cast "),
            tag("who have cast "),
        )),
        alt((tag("a "), tag("an "))),
        take_until(" spell"),
        tag(" spell"),
        tag(" this turn can't cast additional "),
        take_until(" spell"),
        alt((tag(" spells"), tag(" spell"))),
        opt(tag(".")),
    );
    let (rest, (_, _, subject_type_text, _, _, object_type_text, _, _)) =
        parser.parse(predicate).ok()?;
    // Disallow trailing content — we matched the entire restriction sentence.
    if !rest.trim().is_empty() {
        return None;
    }

    // Both type phrases must canonicalize identically to preserve the `max=1` equivalence.
    let (subject_filter, subject_rest) = parse_type_phrase_folding(subject_type_text.trim());
    let (object_filter, object_rest) = parse_type_phrase_folding(object_type_text.trim());
    if !subject_rest.trim().is_empty() || !object_rest.trim().is_empty() {
        return None;
    }
    if subject_filter != object_filter {
        return None;
    }

    // Verify a real type filter was extracted; mirrors the gate `parse_per_turn_cast_limit`
    // uses on the standard "more than N" phrasing.
    let spell_filter = match &subject_filter {
        TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => Some(subject_filter),
        _ => None,
    };
    // Untyped "<SUBJECT> who has cast a spell" is not a real sentence in printed
    // Magic; require a typed filter to avoid over-matching.
    spell_filter.as_ref()?;

    Some(
        StaticDefinition::new(StaticMode::PerTurnCastLimit {
            who,
            max: 1,
            spell_filter,
        })
        .description(text.to_string()),
    )
}

/// CR 101.2 + CR 604.1: Parse per-turn casting limits from Oracle text.
/// Handles "Each player/opponent can't cast more than N [type] spell(s) each turn"
/// and the alternate phrasing "You can cast no more than N spells each turn."
pub(crate) fn parse_per_turn_cast_limit(tp: &str, text: &str) -> Option<StaticDefinition> {
    // CR 601.2 + CR 601.3a + CR 604.1: Conditional-subject phrasing — "<SUBJECT> who
    // has cast a [type] spell this turn can't cast additional [type] spells."
    // Semantically equivalent to `max=1` per-turn cast limit on the same [type]
    // (Ethersworn Canonist). The two type phrases must match — if they diverge, the
    // equivalence breaks and we bail (defensive: future cards with mismatched types
    // would need a different model).
    if let Some(def) = parse_conditional_subject_per_turn_cast_limit(tp, text) {
        return Some(def);
    }

    // 1. Strip subject → scope, yielding the predicate
    let (who, predicate) = strip_casting_prohibition_subject(tp)?;

    // 2. Strip casting verb → "more than N ..." remainder.
    // If the predicate doesn't start with the limit phrase, check for compound
    // "and" clauses (e.g., "can cast spells only during your turn and you can
    // cast no more than two spells each turn") — re-parse the second clause.
    let after_more_than = nom_tag_lower(predicate, predicate, "can't cast more than ")
        .or_else(|| nom_tag_lower(predicate, predicate, "can cast no more than "))
        .or_else(|| {
            // Compound clause: look for " and " joining two restrictions
            // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
            predicate.split_once(" and ").and_then(|(_, second)| {
                // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                let (_, rest) = strip_casting_prohibition_subject(second)?;
                nom_tag_lower(rest, rest, "can't cast more than ")
                    .or_else(|| nom_tag_lower(rest, rest, "can cast no more than "))
            })
        })?;

    // 3. Extract limit count
    let (max, rest) = parse_number(after_more_than)?;

    // 4. Require "each turn" suffix
    let before_each_turn = rest
        .trim_start()
        .strip_suffix(" each turn.") // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        .or_else(|| rest.trim_start().strip_suffix(" each turn"))?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.

    // 5. Extract optional spell type filter between count and "spell(s)"
    let type_text = before_each_turn
        .strip_suffix(" spells") // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        .or_else(|| before_each_turn.strip_suffix(" spell")) // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        .unwrap_or("")
        .trim();

    let spell_filter = if type_text.is_empty() {
        None
    } else {
        let (filter, _) = parse_type_phrase_folding(type_text);
        match &filter {
            TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => Some(filter),
            _ => None,
        }
    };

    Some(
        StaticDefinition::new(StaticMode::PerTurnCastLimit {
            who,
            max,
            spell_filter,
        })
        .description(text.to_string()),
    )
}

/// CR 101.2 + CR 109.5 + CR 508.1 + CR 601.3a: "Each [scope] who [did X] this turn
/// can't [Y]" — a static prohibition gated on a PER-AFFECTED-PLAYER predicate
/// (Angelic Arbiter, Ward of Bones).
///
/// The clauses are:
/// - "Each opponent who attacked with a creature this turn can't cast spells."
///   → `CantBeCast { who: Opponents }` + `per_player_condition: YouAttackedThisTurn`
///   (CR 601.3a cast prohibition).
/// - "Each opponent who cast a spell this turn can't attack with creatures."
///   → `CantAttack` with `affected = opponents' creatures` +
///   `per_player_condition: YouCastSpellThisTurn { filter: None }` (CR 508.1
///   declare-attackers prohibition).
/// - "Each opponent who controls more lands than you can't play lands." (Ward
///   of Bones, line 2) → `StaticMode::Other("CantPlayLand")`, `affected` =
///   opponents' player scope, `per_player_condition: QuantityComparison`
///   (`controls_more_than_you_condition` — a relative permanent-count gate
///   rather than a turn-activity predicate).
///
/// Ward of Bones's OTHER clause ("controls more creatures than you can't cast
/// creature spells. The same is true for artifacts and enchantments.") is NOT
/// handled here — each named type is an independent per-type prohibition, so
/// it needs a multi-def result and is owned by the sibling
/// `parse_relative_count_typed_cast_prohibitions` on the multi-static path.
///
/// The per-affected-player predicate is stored in `per_player_condition` (CR
/// 109.5: evaluated against the AFFECTED player — the caster, or the attacking
/// creature's controller), NEVER in `condition` (which is the source-relative
/// functioning gate). `condition` stays `None` so the prohibition is not
/// globally gated.
///
/// Composed from the shared `strip_casting_prohibition_subject` building block plus
/// nom `tag`/`alt`/`value` — no string-matching dispatch.
pub(crate) fn parse_per_player_conditional_prohibition(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    let (leading_condition, body) = split_leading_if_gate(tp);

    // 1. Strip the subject → scope. For "each opponent who ..." this yields
    //    (Opponents, "who ..."), while Prahv's leading-if form yields
    //    (Controller, "can't ..."). The subject mapping remains centralized in
    //    `strip_casting_prohibition_subject`.
    let (who, predicate) = strip_casting_prohibition_subject(body.lower)?;
    if leading_condition.is_some() && who != ProhibitionScope::Controller {
        // A leading-if predicate is written from the static's controller's
        // perspective. The per-player restriction parser must not reinterpret
        // that predicate as applying to opponents, all players, or an enchanted
        // player; those subjects need their own grammar and runtime binding.
        return None;
    }
    if leading_condition.is_none() && who != ProhibitionScope::Opponents {
        return None;
    }

    let leading_condition = match leading_condition {
        Some(text) => Some(parse_leading_if_per_player_condition(text)?),
        None => None,
    };

    // 2. Strip the relative-clause marker and parse the per-player predicate.
    let (rest, cond) = if let Some(cond) = leading_condition {
        (predicate, cond)
    } else {
        let rest = nom_tag_lower(predicate, predicate, "who ")?;
        let (rest, cond) = alt((
            value(
                ParsedCondition::YouAttackedThisTurn,
                tag::<_, _, OracleError<'_>>("attacked with a creature this turn"),
            ),
            // CR 508.6: "attacked you or a planeswalker you control this turn" — the
            // attacked-defender is the source's controller (CR 109.5 "you"), distinct
            // from `YouAttackedThisTurn`'s attacked-anyone. Longer disjunctive form
            // first; the bare "attacked you this turn" is the same predicate (the
            // planeswalker disjunct collapses to the controller via CR 508.5).
            // Sandswirl Wanderglyph.
            value(
                ParsedCondition::YouAttackedSourceControllerThisTurn,
                alt((
                    tag::<_, _, OracleError<'_>>(
                        "attacked you or a planeswalker you control this turn",
                    ),
                    tag("attacked you this turn"),
                )),
            ),
            value(
                ParsedCondition::YouCastSpellThisTurn { filter: None },
                tag::<_, _, OracleError<'_>>("cast a spell this turn"),
            ),
            // CR 109.4 + CR 109.5 + CR 115.10 (Ward of Bones line 2): the board-state
            // relative-count predicate "controls more <type> than you". Unlike the
            // turn-activity predicates above, this is a LIVE per-affected-player board
            // comparison (re-evaluated on each query), built by the shared
            // `controls_more_than_you_condition` as
            // `ObjectCount(<type>, ScopedPlayer) GT ObjectCount(<type>, You)`. Pairs
            // with the "play lands" verb branch below for "each opponent who controls
            // more lands than you can't play lands".
            map(
                preceded(
                    tag::<_, _, OracleError<'_>>("controls more "),
                    terminated(nom_target::parse_type_filter_word, tag(" than you")),
                ),
                controls_more_than_you_condition,
            ),
            // NOTE: the *multi-type cast* relative-count predicate ("... can't cast
            // <type> spells. The same is true for <T1> and <T2>", Ward of Bones line 1)
            // is NOT routed here — each type is an independent prohibition needing a
            // multi-def result, owned by `parse_relative_count_typed_cast_prohibitions`
            // on the multi-static path, which runs before this single-def parser. The
            // condition arm above only ever pairs with a single-type verb (play lands);
            // the multi-type cast verbs fall through to `None` below.
        ))
        .parse(rest)
        .ok()?;
        (rest, cond)
    };

    // 3. Strip the prohibition connector " can't " and dispatch on the verb.
    let rest = alt((tag::<_, _, OracleError<'_>>(" can't "), tag("can't ")))
        .parse(rest)
        .ok()?
        .0;

    // CR 601.3: "... can't cast spells" — bare (untyped) cast-side prohibition.
    if let Some(tail) = nom_tag_lower(rest, rest, "cast spells") {
        if tail.trim_end_matches('.').is_empty() {
            return Some(
                StaticDefinition::new(StaticMode::CantBeCast { who })
                    .per_player_condition(cond)
                    .description(text.to_string()),
            );
        }
    }

    // CR 508.1: "... can't attack with creatures" — attack-side prohibition. The
    // `affected` filter is opponents' creatures (CR 109.5: `ControllerRef::Opponent`
    // resolves against the source's controller), so the remote CantAttack scan in
    // combat restricts the Arbiter-controller's opponents' creatures.
    //
    // INVARIANT: `per_player_condition` on a CantAttack/CantAttackOrBlock static is
    // only honored on the remote-scan path (`check_static_ability`). The intrinsic
    // `active_static_definitions` path in combat does NOT apply it, so the `affected`
    // filter here must stay a remote filter (opponents' creatures), never SelfRef —
    // a SelfRef CantAttack would be applied unconditionally, bypassing the gate.
    if let Some(tail) = nom_tag_lower(rest, rest, "attack with creatures") {
        if tail.trim_end_matches('.').is_empty() {
            let controller = match who {
                ProhibitionScope::Controller => ControllerRef::You,
                ProhibitionScope::Opponents => ControllerRef::Opponent,
                ProhibitionScope::AllPlayers | ProhibitionScope::EnchantedCreatureController => {
                    return None
                }
            };
            let affected = TargetFilter::Typed(TypedFilter::creature().controller(controller));
            return Some(
                StaticDefinition::new(StaticMode::CantAttack)
                    .affected(affected)
                    .per_player_condition(cond)
                    .description(text.to_string()),
            );
        }
    }

    // CR 305.1 (Ward of Bones line 2): "... can't play lands" — land-play
    // prohibition. `CantPlayLand` is a player-scoped `Other` mode with no `who`
    // field, so the opponent scope rides on the `affected` filter (opponents'
    // player scope: `ControllerRef::Opponent` resolves against the source's
    // controller in `static_filter_matches`). The per-player relative-count gate
    // ("controls more lands than you") rides on `per_player_condition`; the
    // runtime CantPlayLand seam (`check_static_other_by_name`) evaluates it and
    // bars ONLY an opponent controlling strictly more lands than the source's
    // controller. This emits the exact `StaticMode::Other("CantPlayLand")` string
    // the unconditional dispatch.rs path uses, so `player_has_static_other` /
    // `handle_play_land` enforce both the conditional and unconditional forms.
    if let Some(tail) = nom_tag_lower(rest, rest, "play lands") {
        if tail.trim_end_matches('.').is_empty() {
            let affected =
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent));
            return Some(
                StaticDefinition::new(StaticMode::Other("CantPlayLand".to_string()))
                    .affected(affected)
                    .per_player_condition(cond)
                    .description(text.to_string()),
            );
        }
    }

    None
}

/// The shared condition parser owns the leading-if condition grammar. The
/// per-player prohibition fields retain their historical compact leaves for the
/// exact turn-history predicates already used by Angelic Arbiter and Prahv.
fn parse_leading_if_per_player_condition(text: &str) -> Option<ParsedCondition> {
    let condition = parse_restriction_condition(text)?;
    match condition {
        ParsedCondition::QuantityComparison {
            lhs:
                QuantityExpr::Ref {
                    qty:
                        QuantityRef::SpellsCast {
                            scope: CountScope::Controller,
                            filter,
                            window: TurnWindow::ThisTurn,
                        },
                },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        } => Some(ParsedCondition::YouCastSpellThisTurn { filter }),
        ParsedCondition::QuantityComparison {
            lhs:
                QuantityExpr::Ref {
                    qty:
                        QuantityRef::AttackedThisTurn {
                            scope: CountScope::Controller,
                            filter,
                        },
                },
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        } if filter.is_none() || filter == Some(TargetFilter::Typed(TypedFilter::creature())) => {
            Some(ParsedCondition::YouAttackedThisTurn)
        }
        // Keep every other parsed condition explicit. This is deliberately
        // exhaustive: adding a new ParsedCondition variant must force its
        // per-player restriction semantics to be classified here instead of
        // silently inheriting this parser's fallback behavior.
        other @ ParsedCondition::SourceMatchesFilter { .. }
        | other @ ParsedCondition::SourceInZone { .. }
        | other @ ParsedCondition::SourceIsAttacking
        | other @ ParsedCondition::SourceIsAttackingOrBlocking
        | other @ ParsedCondition::SourceIsBlocked
        | other @ ParsedCondition::SourcePowerAtLeast { .. }
        | other @ ParsedCondition::SourceHasCounterAtLeast { .. }
        | other @ ParsedCondition::SourceHasNoCounter { .. }
        | other @ ParsedCondition::SourceEnteredThisTurn
        | other @ ParsedCondition::SourceAttackedThisTurn
        | other @ ParsedCondition::SourceIsCreature
        | other @ ParsedCondition::SourceAttachedTo { .. }
        | other @ ParsedCondition::SourceUntappedAttachedTo { .. }
        | other @ ParsedCondition::SourceLacksKeyword { .. }
        | other @ ParsedCondition::SourceIsColor { .. }
        | other @ ParsedCondition::FirstSpellThisGame
        | other @ ParsedCondition::OpponentSearchedLibraryThisTurn
        | other @ ParsedCondition::BeenAttackedThisStep
        | other @ ParsedCondition::ZoneCardCountAtLeast { .. }
        | other @ ParsedCondition::ZoneCardTypeCountAtLeast { .. }
        | other @ ParsedCondition::ZoneCoreTypeCardCountAtLeast { .. }
        | other @ ParsedCondition::ZoneSubtypeCardCountAtLeast { .. }
        | other @ ParsedCondition::OpponentPoisonAtLeast { .. }
        | other @ ParsedCondition::HandSizeExact { .. }
        | other @ ParsedCondition::HandSizeOneOf { .. }
        | other @ ParsedCondition::QuantityVsEachOpponent { .. }
        | other @ ParsedCondition::QuantityComparison { .. }
        | other @ ParsedCondition::CreaturesYouControlTotalPowerAtLeast { .. }
        | other @ ParsedCondition::YouControlLandSubtypeAny { .. }
        | other @ ParsedCondition::YouControlSubtypeCountAtLeast { .. }
        | other @ ParsedCondition::YouControlCoreTypeCountAtLeast { .. }
        | other @ ParsedCondition::YouControlColorPermanentCountAtLeast { .. }
        | other @ ParsedCondition::YouControlSubtypeOrGraveyardCardSubtype { .. }
        | other @ ParsedCondition::YouControlLegendaryCreature
        | other @ ParsedCondition::YouControlNamedPlaneswalker { .. }
        | other @ ParsedCondition::ControlsCreatureWithKeyword { .. }
        | other @ ParsedCondition::YouControlCreatureWithPowerAtLeast { .. }
        | other @ ParsedCondition::YouControlCreatureWithPt { .. }
        | other @ ParsedCondition::YouControlAnotherColorlessCreature
        | other @ ParsedCondition::YouControlSnowPermanentCountAtLeast { .. }
        | other @ ParsedCondition::YouControlDifferentPowerCreatureCountAtLeast { .. }
        | other @ ParsedCondition::YouControlLandsWithSameNameAtLeast { .. }
        | other @ ParsedCondition::YouControlNoCreatures
        | other @ ParsedCondition::YouAttackedThisTurn
        | other @ ParsedCondition::YouAttackedSourceControllerThisTurn
        | other @ ParsedCondition::YouAttackedWithAtLeast { .. }
        | other @ ParsedCondition::YouPlayedLandThisTurn
        | other @ ParsedCondition::YouCastSpellThisTurn { .. }
        | other @ ParsedCondition::YouCastNoncreatureSpellThisTurn
        | other @ ParsedCondition::YouCastSpellCountAtLeast { .. }
        | other @ ParsedCondition::YouGainedLifeThisTurn
        | other @ ParsedCondition::YouCreatedTokenThisTurn
        | other @ ParsedCondition::YouDiscardedCardThisTurn
        | other @ ParsedCondition::YouSacrificedArtifactThisTurn
        | other @ ParsedCondition::CreatureDiedThisTurn
        | other @ ParsedCondition::YouHadCreatureEnterThisTurn
        | other @ ParsedCondition::YouHadAngelOrBerserkerEnterThisTurn
        | other @ ParsedCondition::YouHadArtifactEnterThisTurn
        | other @ ParsedCondition::BattlefieldEntriesThisTurn { .. }
        | other @ ParsedCondition::CardsLeftYourGraveyardThisTurnAtLeast { .. }
        | other @ ParsedCondition::PlayerCountAtLeast { .. }
        | other @ ParsedCondition::HasCityBlessing
        | other @ ParsedCondition::HasEnduringStory
        | other @ ParsedCondition::CompletedDungeon { .. }
        | other @ ParsedCondition::IsMonarch
        | other @ ParsedCondition::HasMaxSpeed
        | other @ ParsedCondition::IsYourTurn
        | other @ ParsedCondition::IsOpponentsTurn
        | other @ ParsedCondition::CurrentPhaseIs { .. }
        | other @ ParsedCondition::SpellTargetsFilter { .. }
        | other @ ParsedCondition::ControlsCommander { .. }
        | other @ ParsedCondition::And { .. }
        | other @ ParsedCondition::Or { .. }
        | other @ ParsedCondition::Not { .. } => Some(other),
    }
}

/// CR 109.4 + CR 109.5 + CR 115.10: Build the per-affected-player predicate
/// "controls more `<type>` than you" as a board-count comparison.
///
/// The evaluated candidate — the player the enclosing prohibition scopes over —
/// is `ControllerRef::ScopedPlayer` (CR 115.10: bound to the evaluated player by
/// `resolve_quantity_scoped`); "you" is the source's controller
/// (CR 109.5 → `ControllerRef::You`). The predicate holds when the candidate
/// controls strictly more (`Comparator::GT`) permanents of `<type>` than the
/// source's controller. Built entirely from the shared `QuantityRef::ObjectCount`
/// building block — no new condition variant, no new evaluator arm. Takes the
/// filter by value and clones it once for the `lhs`, moving it into the `rhs`.
fn controls_more_than_you_condition(type_filter: TypeFilter) -> ParsedCondition {
    let count_controlled_by = |ctrl: ControllerRef, tf: TypeFilter| QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter::new(tf).controller(ctrl)),
        },
    };
    ParsedCondition::QuantityComparison {
        lhs: count_controlled_by(ControllerRef::ScopedPlayer, type_filter.clone()),
        comparator: Comparator::GT,
        rhs: count_controlled_by(ControllerRef::You, type_filter),
    }
}

/// Parse the Ward-of-Bones predicate frame (the subject is already stripped):
/// "who controls more `<T0>` than you can't cast `<T0>` spells\[. the same is true
/// for `<T1>` and `<T2>`\]\[.\]". `input` is the already-lowercase predicate.
/// Returns `(count_type, primary_spell_type, continuation)` — the caller gates on
/// `count_type == primary_spell_type` and full consumption. The continuation
/// reuses the two-conjunct "and"-only "the same is true for" grammar.
#[allow(clippy::type_complexity)]
fn parse_relative_count_prohibition_frame(
    input: &str,
) -> OracleResult<'_, (TypeFilter, TypeFilter, Option<Vec<TypeFilter>>)> {
    let (input, _) = tag::<_, _, OracleError<'_>>("who controls more ").parse(input)?;
    let (input, count_type) = nom_target::parse_type_filter_word(input)?;
    let (input, _) = tag(" than you can't cast ").parse(input)?;
    let (input, spell_type) = nom_target::parse_type_filter_word(input)?;
    let (input, _) = tag(" spells").parse(input)?;
    let (input, continuation) = opt(preceded(
        tag(". the same is true for "),
        separated_list1(tag(" and "), nom_target::parse_type_filter_word),
    ))
    .parse(input)?;
    let (input, _) = opt(tag(".")).parse(input)?;
    Ok((input, (count_type, spell_type, continuation)))
}

/// CR 101.2 + CR 109.4 + CR 109.5 + CR 115.10 + CR 601.3a (Ward of Bones): "Each
/// opponent who controls more `<T0>` than you can't cast `<T0>` spells\[. The same
/// is true for `<T1>` and `<T2>`\]." — a *relative-count* cast prohibition.
///
/// Each type is an INDEPENDENT prohibition: an opponent controlling more `<Ti>`
/// than you can't cast `<Ti>` spells, gated on its OWN "controls more `<Ti>` than
/// you" count. This emits one `CantBeCast` static per type. Collapsing all types
/// onto a single (creature) count is rules-incorrect per the card's 2008-08-01
/// ruling: an opponent with more artifacts but not more creatures would be
/// wrongly ALLOWED to cast artifact spells (and the converse wrongly prohibited).
///
/// The "the same is true for" continuation replicates the WHOLE sentence — both
/// the count subject and the cast predicate — per type, so the count-type and the
/// spell-type move together and are the SAME `TypeFilter` in each emitted static
/// (the caller enforces `count_type == spell_type`). Mirrors the
/// one-static-per-listed-item pattern of `parse_keyword_grant_from_exiled_object_static`
/// (Rayami) and `parse_recipient_qualified_grant_static` (Scion of Draco).
pub(crate) fn parse_relative_count_typed_cast_prohibitions(
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);

    // Subject → scope. Only opponent-scoped text is printed in this class.
    let (who, predicate) = strip_casting_prohibition_subject(tp.lower)?;
    if who != ProhibitionScope::Opponents {
        return None;
    }

    let (rest, (count_type, spell_type, continuation)) =
        parse_relative_count_prohibition_frame(predicate).ok()?;
    // The whole frame must be consumed, and the count-type must name the same
    // type as the primary spell-type ("more creatures … creature spells"); a
    // leftover tail or a type mismatch means another parser should claim the line.
    if !rest.trim().is_empty() || count_type != spell_type {
        return None;
    }

    let mut types = vec![spell_type];
    if let Some(more) = continuation {
        types.extend(more);
    }
    // One independent static per type: an opponent controlling more `<Ti>` than
    // you can't cast `<Ti>` spells (CR 601.3a), gated on that type's own count.
    let defs = types
        .into_iter()
        .map(|tf| {
            StaticDefinition::new(StaticMode::CantBeCast { who: who.clone() })
                .affected(TargetFilter::Typed(TypedFilter::new(tf.clone())))
                .per_player_condition(controls_more_than_you_condition(tf))
                .description(text.to_string())
        })
        .collect();
    Some(defs)
}

/// CR 101.2: Parse casting prohibition from Oracle text.
/// Handles multiple patterns:
/// - "[Subject] can't cast [type] spells" (Steel Golem, Hymn of the Wilds)
/// - "[Type] spells can't be cast" — passive voice (Aether Storm)
/// - "[Subject] can't cast spells with mana value N or less/greater" (Brisela)
/// - "[Subject] can't cast spells with the chosen name" (Alhammarret)
/// - "[Subject] can't cast spells of the chosen type" (Archon of Valor's Reach)
/// - "Enchanted creature's controller can't cast [type] spells" (Brand of Ill Omen)
///
/// `raw_lower` is the pre-`strip_reminder_text` lowercase line so trailing
/// `(as long as/if <condition>)` gates are not lost to reminder stripping.
pub(crate) fn parse_cant_cast_type_spells(
    tp: &str,
    text: &str,
    raw_lower: &str,
) -> Option<StaticDefinition> {
    // CR 611.3a: gate parentheticals must be read from the raw line — `strip_reminder_text`
    // removes every parenthetical span before this parser runs.
    let gate_condition_text = match extract_trailing_parenthetical_gate_condition(raw_lower) {
        ParentheticalGateExtract::Unrecognized => return None,
        ParentheticalGateExtract::Recognized(cond) => Some(cond),
        ParentheticalGateExtract::Absent | ParentheticalGateExtract::Benign => None,
    };

    // Exclude patterns handled by other parsers
    if nom_primitives::scan_contains(tp, "can't cast more than")
        || nom_primitives::scan_contains(tp, "can't cast spells during")
        || nom_primitives::scan_contains(tp, "can't cast spells from")
        || nom_primitives::scan_contains(tp, "can cast spells only")
    {
        return None;
    }

    // --- Passive voice: "[Type] spells can't be cast" (Aether Storm) ---
    // CR 101.2: "Creature spells can't be cast" → AllPlayers, Creature filter
    if let Some(def) = parse_passive_cant_be_cast(tp, text) {
        return Some(def);
    }

    // --- "Enchanted creature's controller can't cast [type] spells" ---
    // CR 303.4e: Aura-based restriction on the enchanted creature's controller.
    if let Some(def) = parse_enchanted_controller_cant_cast(tp, text) {
        return Some(def);
    }

    // NOTE: "Each opponent who attacked with a creature this turn can't cast
    // spells" is handled earlier in `parse_static_line_inner` by
    // `parse_per_player_conditional_prohibition`, which preserves the per-affected-
    // player turn-activity predicate (CR 101.2 + CR 601.3a) instead of approximating
    // it as an unconditional opponent cast-lock.

    // 1. Strip subject → scope
    let (who, predicate) = strip_casting_prohibition_subject(tp)?;

    // 2. Match "can't cast "
    let after_cant_cast = nom_tag_lower(predicate, predicate, "can't cast ")?;

    let trimmed = after_cant_cast.trim_end_matches('.');

    // --- "spells with mana value N or less/greater" ---
    if let Some(rest) = nom_tag_lower(trimmed, trimmed, "spells with mana value ") {
        return attach_parsed_static_gate(
            parse_cant_cast_mana_value(rest, who, text)?,
            gate_condition_text,
        );
    }

    // --- "spells with the chosen name" ---
    if nom_tag_lower(trimmed, trimmed, "spells with the chosen name").is_some() {
        let def = StaticDefinition::new(StaticMode::CantBeCast { who })
            .affected(TargetFilter::HasChosenName)
            .description(text.to_string());
        return attach_parsed_static_gate(def, gate_condition_text);
    }

    // --- "spells of the chosen type" ---
    if nom_tag_lower(trimmed, trimmed, "spells of the chosen type").is_some() {
        let filter = TargetFilter::Typed(TypedFilter {
            properties: vec![FilterProp::IsChosenCardType],
            ..TypedFilter::default()
        });
        let def = StaticDefinition::new(StaticMode::CantBeCast { who })
            .affected(filter)
            .description(text.to_string());
        return attach_parsed_static_gate(def, gate_condition_text);
    }

    // --- "spells of the chosen color" ---
    // CR 101.2 + CR 105.4: scope the prohibition to spells whose colors (CR 105.2)
    // include the source's chosen color — not every spell. Mirrors the "chosen
    // type" branch above; runtime resolution lives in `cant_cast_filter_matches`.
    if nom_tag_lower(trimmed, trimmed, "spells of the chosen color").is_some() {
        let filter = TargetFilter::Typed(TypedFilter {
            properties: vec![FilterProp::CHOSEN_COLOR],
            ..TypedFilter::default()
        });
        let def = StaticDefinition::new(StaticMode::CantBeCast { who })
            .affected(filter)
            .description(text.to_string());
        return attach_parsed_static_gate(def, gate_condition_text);
    }

    // --- "spells with the same name as the exiled card / a card exiled with ~" ---
    // CR 101.2 + CR 601.3 + CR 607.2a: only spells sharing a name with a card
    // linked as exiled with the source are prohibited. The referent grammar is
    // the shared `parse_same_name_suffix`; any other referent is declined here,
    // never widened to a prohibition on every spell.
    if let Some(rest) = nom_tag_lower(trimmed, trimmed, "spells") {
        if let Ok((tail, prop @ FilterProp::SameNameAsExiledBySource)) =
            crate::parser::oracle_target::parse_same_name_suffix(rest)
        {
            if tail.trim().is_empty() {
                let def = StaticDefinition::new(StaticMode::CantBeCast { who })
                    .affected(TargetFilter::Typed(TypedFilter {
                        properties: vec![prop],
                        ..TypedFilter::default()
                    }))
                    .description(text.to_string());
                return attach_parsed_static_gate(def, gate_condition_text);
            }
        }
    }

    // --- "spells with even mana values" / "spells with odd mana values" ---
    // CR 601.3a is the authorizing rule, and its own example is this card: "A
    // player controls Void Winnower, which reads, in part, 'Your opponents
    // can't cast spells with even mana values.'" That rule reads the parity as
    // one of the "certain qualities" a prohibition names, so it belongs in
    // `affected` — the same slot the chosen-type and chosen-color arms above
    // use for their quality. CR 202.3 defines the mana value whose parity is
    // taken.
    //
    // Attaching the filter is not decoration: `is_blocked_by_cant_be_cast_for`
    // SKIPS its filter test when `affected` is `None` and falls through to
    // prohibited, so an unscoped parity static locks out every spell an
    // opponent could cast rather than the even-mana-value half — a total cast
    // prison from a card that only ever restricts half the curve.
    //
    // The parity grammar itself is delegated to `parse_mana_value_suffix`, the
    // single authority for every mana-value suffix form, instead of being
    // respelled here; the `ManaValueParity` guard keeps this arm from claiming
    // any other suffix form the shared parser recognizes, and full consumption
    // keeps it from claiming a parity clause with an unparsed tail.
    if let Some(rest) = nom_tag_lower(trimmed, trimmed, "spells ") {
        if let Some((prop, consumed)) = parse_mana_value_suffix(rest, &mut ParseContext::default())
        {
            if matches!(prop, FilterProp::ManaValueParity { .. })
                && rest[consumed..].trim().is_empty()
            {
                let def = StaticDefinition::new(StaticMode::CantBeCast { who })
                    .affected(TargetFilter::Typed(TypedFilter {
                        properties: vec![prop],
                        ..TypedFilter::default()
                    }))
                    .description(text.to_string());
                return attach_parsed_static_gate(def, gate_condition_text);
            }
        }
    }

    // --- "spells by paying alternative costs" ---
    if nom_tag_lower(trimmed, trimmed, "spells by paying alternative cost").is_some() {
        let def =
            StaticDefinition::new(StaticMode::CantBeCast { who }).description(text.to_string());
        return attach_parsed_static_gate(def, gate_condition_text);
    }

    // --- "[type] spells" / "[type] spell" — standard type-based prohibition ---
    // 4. Require it ends with "spell" or "spells"
    let before_spells = trimmed
        .strip_suffix(" spells") // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        .or_else(|| trimmed.strip_suffix(" spell"))?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.

    // 5. Parse type filter from the remaining text
    let type_text = before_spells.trim();
    let spell_filter = if type_text.is_empty() {
        None
    } else {
        let (filter, _) = parse_type_phrase_folding(type_text);
        match &filter {
            TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => Some(filter),
            _ => None,
        }
    };

    // CR 101.2: Wire the casting prohibition scope from the subject parse.
    let mut def =
        StaticDefinition::new(StaticMode::CantBeCast { who }).description(text.to_string());
    if let Some(filter) = spell_filter {
        def = def.affected(filter);
    }
    attach_parsed_static_gate(def, gate_condition_text)
}

/// CR 101.2: Shared passive-voice "`<subject>` can't be cast" SUBJECT filter
/// parser — `<subject>` may be "[type] spells", "[type] spells with mana value
/// N or greater/less", "[type] spells with {X} in their mana cost[s]", or
/// "spells with the chosen name". `before_cant` is the text with the trailing
/// " can't be cast" suffix already stripped.
///
/// Shared by the static-layer wrapper [`parse_passive_cant_be_cast`] (Aether
/// Storm class permanents) and the effect-layer wrapper
/// `try_parse_passive_cant_be_cast_effect` in `oracle_effect/mod.rs`
/// (Conjurer's Ban class temporary spell-sourced bans) — the subject grammar
/// is identical; only the produced ability type (`StaticDefinition` vs
/// `Effect::AddRestriction`) differs.
pub(crate) fn parse_passive_cant_be_cast_spell_filter(before_cant: &str) -> Option<TargetFilter> {
    // Check for "spells with mana value N or less/greater" pattern
    // E.g., "noncreature spells with mana value 4 or greater can't be cast"
    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    if let Some(pos) = before_cant.find(" spells with mana value ") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        let type_text = &before_cant[..pos];
        let mv_rest = &before_cant[pos + " spells with mana value ".len()..];
        let (filter, remainder) = parse_type_phrase_folding(type_text);
        if !remainder.trim().is_empty() {
            return None;
        }
        let mut tf = match filter {
            TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => tf,
            _ => return None,
        };
        // Parse mana value condition
        if let Some((n, after_n)) = parse_number(mv_rest) {
            let after_n = after_n.trim_start();
            if nom_tag_lower(after_n, after_n, "or greater").is_some() {
                tf = tf.properties(vec![FilterProp::Cmc {
                    comparator: Comparator::GE,
                    value: QuantityExpr::Fixed { value: n as i32 },
                }]);
            } else if nom_tag_lower(after_n, after_n, "or less").is_some() {
                tf = tf.properties(vec![FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Fixed { value: n as i32 },
                }]);
            }
        }
        return Some(TargetFilter::Typed(tf));
    }

    // --- "[Type] spells with {X} in their mana costs can't be cast" (passive voice) ---
    // CR 101.2 + CR 107.3: Gaddock Teeg class — prohibits casting spells whose
    // printed mana cost contains an {X} symbol. Combines an optional type prefix
    // ("noncreature") with the `HasXInManaCost` filter property. Resolved at cast
    // time by `cant_cast_filter_matches` → `SpellCastRecord.has_x_in_cost`.
    fn parse_passive_x_mana_cost_prefix(input: &str) -> OracleResult<'_, &str> {
        let (input, type_text) = terminated(
            take_until(" spells with {x} in "),
            tag(" spells with {x} in "),
        )
        .parse(input)?;
        let (input, _) = alt((tag("their mana costs"), tag("their mana cost"))).parse(input)?;
        let (input, _) = opt(tag(".")).parse(input)?;
        let (input, _) = eof(input)?;
        Ok((input, type_text))
    }
    if let Ok((_, type_text)) = parse_passive_x_mana_cost_prefix(before_cant) {
        let (filter, remainder) = parse_type_phrase_folding(type_text);
        if remainder.trim().is_empty() {
            // Only accept Typed filters with concrete type_filters; reject
            // unsupported shapes (AnyOf, bare Any) to avoid silently broadening
            // the prohibition scope.
            let tf = match filter {
                TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => tf,
                _ => return None,
            };
            let tf = tf.properties(vec![FilterProp::HasXInManaCost]);
            return Some(TargetFilter::Typed(tf));
        }
    }

    // --- "Spells with the chosen name can't be cast" (passive voice) ---
    // CR 101.2 + CR 201.2: the name-lock hatebears — Meddling Mage, Nevermore,
    // Voidstone Gargoyle. The active-voice equivalent ("[subject] can't cast
    // spells with the chosen name") is handled in `parse_cant_cast_type_spells`;
    // mirror it here for the passive form. `HasChosenName` is resolved at cast
    // time by `cant_cast_filter_matches` against the source's chosen card name.
    if let Some(rest) = nom_tag_lower(before_cant, before_cant, "spells with the chosen name") {
        if rest.trim().is_empty() {
            return Some(TargetFilter::HasChosenName);
        }
    }

    // Require " spells" at the end of the subject
    let type_text = before_cant.strip_suffix(" spells")?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.

    let (filter, remainder) = parse_type_phrase_folding(type_text);
    if !remainder.trim().is_empty() {
        return None;
    }
    match &filter {
        TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => {}
        _ => return None,
    }

    Some(filter)
}

/// Parse passive voice "[Type] spells can't be cast" pattern.
/// E.g., Aether Storm: "Creature spells can't be cast."
/// Also handles "[Type] spells with mana value N or greater/less can't be cast."
pub(crate) fn parse_passive_cant_be_cast(tp: &str, text: &str) -> Option<StaticDefinition> {
    // Look for "spells can't be cast" suffix
    let trimmed = tp.trim_end_matches('.');
    let before_cant = trimmed.strip_suffix(" can't be cast")?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    let filter = parse_passive_cant_be_cast_spell_filter(before_cant)?;
    Some(
        StaticDefinition::new(StaticMode::CantBeCast {
            who: ProhibitionScope::AllPlayers,
        })
        .affected(filter)
        .description(text.to_string()),
    )
}

/// CR 101.2 + CR 601.3 + CR 602.5: Parse the leading temporal prefix of a
/// `"During [your turn | combat], ..."` prohibition.
fn parse_temporal_prohibition_prefix(input: &str) -> OracleResult<'_, CastingProhibitionCondition> {
    let (input, _) = tag("during ").parse(input)?;
    let (input, when) = alt((
        value(
            CastingProhibitionCondition::DuringYourTurn,
            tag("your turn"),
        ),
        value(CastingProhibitionCondition::DuringCombat, tag("combat")),
    ))
    .parse(input)?;
    let (input, _) = tag(", ").parse(input)?;
    Ok((input, when))
}

fn is_non_empty_typed(tf: &TypedFilter) -> bool {
    !tf.type_filters.is_empty() || tf.controller.is_some() || !tf.properties.is_empty()
}

enum TemporalFilterShape {
    Typed(TypedFilter),
    Or(Vec<TargetFilter>),
    Unsupported,
}

/// Exhaustive over every `TargetFilter` variant (no catch-all wildcard) so a
/// newly added variant forces an explicit decision here rather than silently
/// falling through.
fn classify_temporal_filter(filter: TargetFilter) -> TemporalFilterShape {
    match filter {
        TargetFilter::Typed(tf) => TemporalFilterShape::Typed(tf),
        TargetFilter::Or { filters } => TemporalFilterShape::Or(filters),
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Not { .. }
        | TargetFilter::And { .. }
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::CastingSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => TemporalFilterShape::Unsupported,
    }
}

enum TemporalTypedFilter {
    Single(TypedFilter),
    Disjunction(Vec<TypedFilter>),
}

/// Fail-closed structural guard for `parse_type_phrase_folding`: accepts only
/// a non-empty `Typed` filter or a non-empty `Or` of non-empty `Typed` legs.
fn extract_temporal_typed_filter(filter: TargetFilter) -> Option<TemporalTypedFilter> {
    match classify_temporal_filter(filter) {
        TemporalFilterShape::Typed(tf) => {
            is_non_empty_typed(&tf).then_some(TemporalTypedFilter::Single(tf))
        }
        TemporalFilterShape::Or(filters) if !filters.is_empty() => {
            let legs = filters
                .into_iter()
                .map(|leg| match classify_temporal_filter(leg) {
                    TemporalFilterShape::Typed(tf) if is_non_empty_typed(&tf) => Some(tf),
                    TemporalFilterShape::Typed(_)
                    | TemporalFilterShape::Or(_)
                    | TemporalFilterShape::Unsupported => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Some(TemporalTypedFilter::Disjunction(legs))
        }
        TemporalFilterShape::Or(_) | TemporalFilterShape::Unsupported => None,
    }
}

/// CR 109.2: An unqualified object description naming a card type or subtype
/// without naming a non-battlefield zone or "card" refers to a permanent on
/// the battlefield. Delegates card-type detection to
/// `oracle_target::type_filter_includes_card` and zone classification to
/// `shared::properties_allow_only_battlefield`.
pub(super) fn constrain_typed_to_battlefield_if_unzoned(mut tf: TypedFilter) -> TypedFilter {
    let names_card = tf.type_filters.iter().any(type_filter_includes_card);
    if !names_card
        && properties_allow_only_battlefield(&tf.properties)
        && !tf.properties.contains(&FilterProp::InZone {
            zone: Zone::Battlefield,
        })
    {
        tf.properties.push(FilterProp::InZone {
            zone: Zone::Battlefield,
        });
    }
    tf
}

impl TemporalTypedFilter {
    fn into_target_filter(self) -> TargetFilter {
        match self {
            Self::Single(tf) => TargetFilter::Typed(tf),
            Self::Disjunction(legs) => TargetFilter::Or {
                filters: legs.into_iter().map(TargetFilter::Typed).collect(),
            },
        }
    }

    fn into_battlefield_defaulted_filter(self) -> TargetFilter {
        match self {
            Self::Single(tf) => TargetFilter::Typed(constrain_typed_to_battlefield_if_unzoned(tf)),
            Self::Disjunction(legs) => TargetFilter::Or {
                filters: legs
                    .into_iter()
                    .map(constrain_typed_to_battlefield_if_unzoned)
                    .map(TargetFilter::Typed)
                    .collect(),
            },
        }
    }
}

/// CR 601.3: Parse the spell-filter object of `"can't cast <clause>"` in a
/// temporal-prefix prohibition.
/// - `"spells"` → `Some(None)` (unfiltered)
/// - `"<type> spell[s]"` → `Some(Some(filter))` (fail-closed if any qualifier
///   remains unconsumed or if `parse_type_phrase_folding` yields an empty or
///   non-typed filter)
fn parse_temporal_cast_spell_filter(cast_clause_lower: &str) -> Option<Option<TargetFilter>> {
    let (_, body) = all_consuming(terminated(
        take_till::<_, _, OracleError<'_>>(|c| c == '.'),
        (opt(tag(".")), space0),
    ))
    .parse(cast_clause_lower)
    .ok()?;

    if all_consuming(tag::<_, _, OracleError<'_>>("spells"))
        .parse(body)
        .is_ok()
    {
        return Some(None);
    }

    let (_, type_text) = alt((
        terminated(
            take_until::<_, _, OracleError<'_>>(" spells"),
            all_consuming(tag(" spells")),
        ),
        terminated(
            take_until::<_, _, OracleError<'_>>(" spell"),
            all_consuming(tag(" spell")),
        ),
    ))
    .parse(body)
    .ok()?;

    let (filter, remainder) = parse_type_phrase_folding(type_text);
    if !remainder.trim().is_empty() {
        return None;
    }
    let typed_filter = extract_temporal_typed_filter(filter)?;
    Some(Some(typed_filter.into_target_filter()))
}

/// CR 602.5 + CR 109.2 + CR 605.1a: Parse the optional tail following
/// `" or activate abilities"` in a temporal-prefix prohibition.
///
/// Accepts:
/// - `""` / `"."` → `(None, ActivationExemption::None)`
/// - `" that aren't mana abilities."` / `" unless they're mana abilities."` →
///   `(None, ActivationExemption::ManaAbilities)`
/// - `" of <type-phrase>[ <exemption>]."` →
///   `(Some(typed_filter.into_battlefield_defaulted_filter()), exemption)`
///
/// Fails closed (`None`) on empty/unrecognized `"of ..."` phrases or any
/// unconsumed trailing clause.
fn parse_temporal_activate_clause(
    activate_tail_orig: &str,
    activate_tail_lower: &str,
) -> Option<(Option<TargetFilter>, ActivationExemption)> {
    let (_, body_lower) = all_consuming(terminated(
        take_till::<_, _, OracleError<'_>>(|c| c == '.'),
        (opt(tag(".")), space0),
    ))
    .parse(activate_tail_lower)
    .ok()?;
    let body_orig = activate_tail_orig.get(..body_lower.len())?;

    if let Ok((filter_lower, _)) = tag::<_, _, OracleError<'_>>(" of ").parse(body_lower) {
        let prefix_len = body_lower.len() - filter_lower.len();
        let filter_orig = body_orig.get(prefix_len..)?;
        let (raw_filter, after_filter) = parse_type_phrase_folding(filter_orig);
        if after_filter.len() >= filter_orig.len() {
            return None;
        }
        let typed_filter = extract_temporal_typed_filter(raw_filter)?;
        let consumed = filter_orig.len() - after_filter.len();
        let after_filter_lower = filter_lower.get(consumed..)?;
        let (_, exemption) = all_consuming(terminated(parse_activation_exemption_suffix, space0))
            .parse(after_filter_lower)
            .ok()?;
        return Some((
            Some(typed_filter.into_battlefield_defaulted_filter()),
            exemption,
        ));
    }

    let (_, exemption) = all_consuming(terminated(parse_activation_exemption_suffix, space0))
        .parse(body_lower)
        .ok()?;
    Some((None, exemption))
}

/// CR 101.2 + CR 601.3 + CR 602.5 + CR 109.2 + CR 605.1a: Parse
/// `"During [your turn | combat], [subject] can't cast [type] spells [or activate abilities [of <types>] [that aren't mana abilities]]."`
///
/// Emits `CantCastDuring` alone for cast-only lines, or paired
/// `[CantCastDuring, CantActivateDuring]` for compound cast+activate lines:
/// - Yuriko, Blade of the Mighty (`DuringCombat`, `AllPlayers`, `ManaAbilities`)
/// - Hand to Hand (`DuringCombat`, `AllPlayers`, `affected: Instant`, `ManaAbilities`)
/// - Grand Abolisher & Myrel, Shield of Argive (`DuringYourTurn`, `Opponents`,
///   activate `affected: Artifact | Creature | Enchantment` in `Zone::Battlefield`,
///   `ActivationExemption::None`)
pub(crate) fn parse_temporal_prefix_cant_cast_or_activate(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let (after_prefix, when) = parse_temporal_prohibition_prefix(tp.lower).ok()?;
    let (who, predicate) = strip_casting_prohibition_subject(after_prefix)?;
    let (after_cant_cast, _) = (
        tag::<_, _, OracleError<'_>>("can"),
        nom_condition::parse_apostrophe,
        tag("t cast "),
    )
        .parse(predicate)
        .ok()?;

    let (cast_clause_lower, activate_tail) = if let Ok((activate_tail_lower, (cast_lower, _))) = (
        take_until::<_, _, OracleError<'_>>(" or activate abilities"),
        tag(" or activate abilities"),
    )
        .parse(after_cant_cast)
    {
        let tail_offset = tp.lower.len().checked_sub(activate_tail_lower.len())?;
        let activate_tail_orig = tp.original.get(tail_offset..)?;
        (cast_lower, Some((activate_tail_orig, activate_tail_lower)))
    } else {
        (after_cant_cast, None)
    };

    let spell_filter = parse_temporal_cast_spell_filter(cast_clause_lower)?;

    let mut cast_def = StaticDefinition::new(StaticMode::CantCastDuring {
        who: who.clone(),
        when: when.clone(),
    })
    .description(text.to_string());
    if let Some(filter) = spell_filter {
        cast_def = cast_def.affected(filter);
    }

    let mut defs = vec![cast_def];
    if let Some((activate_tail_orig, activate_tail_lower)) = activate_tail {
        let (activate_affected, exemption) =
            parse_temporal_activate_clause(activate_tail_orig, activate_tail_lower)?;
        let mut act_def = StaticDefinition::new(StaticMode::CantActivateDuring {
            who,
            when,
            exemption,
        })
        .description(text.to_string());
        if let Some(filter) = activate_affected {
            act_def = act_def.affected(filter);
        }
        defs.push(act_def);
    }

    Some(defs)
}

/// CR 101.2 + CR 601.3: Single-static fallback for cast-only temporal-prefix
/// prohibitions (`"During [time], [subject] can't cast [type] spells."`).
///
/// Fails closed (`None`) on compound cast+activate lines so single-return
/// `parse_static_line` never silently drops the activation half.
pub(crate) fn parse_temporal_prefix_cant_cast(
    tp: &TextPair<'_>,
    text: &str,
) -> Option<StaticDefinition> {
    let mut defs = parse_temporal_prefix_cant_cast_or_activate(tp, text)?;
    if defs.len() == 1 {
        defs.pop()
    } else {
        None
    }
}

/// Parse "Enchanted creature's controller can't cast [type] spells" pattern.
/// E.g., Brand of Ill Omen: "Enchanted creature's controller can't cast creature spells."
pub(crate) fn parse_enchanted_controller_cant_cast(
    tp: &str,
    text: &str,
) -> Option<StaticDefinition> {
    let rest = nom_tag_lower(tp, tp, "enchanted creature's controller ")
        .or_else(|| nom_tag_lower(tp, tp, "enchanted creature\u{2019}s controller "))?;
    let after_cant_cast = nom_tag_lower(rest, rest, "can't cast ")
        .or_else(|| nom_tag_lower(rest, rest, "can\u{2019}t cast "))?;

    let trimmed = after_cant_cast.trim_end_matches('.');
    let before_spells = trimmed
        .strip_suffix(" spells") // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        .or_else(|| trimmed.strip_suffix(" spell"))?; // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.

    let type_text = before_spells.trim();
    let spell_filter = if type_text.is_empty() {
        None
    } else {
        let (filter, _) = parse_type_phrase_folding(type_text);
        match &filter {
            TargetFilter::Typed(tf) if !tf.type_filters.is_empty() => Some(filter),
            _ => None,
        }
    };

    let mut def = StaticDefinition::new(StaticMode::CantBeCast {
        who: ProhibitionScope::EnchantedCreatureController,
    })
    .description(text.to_string());
    if let Some(filter) = spell_filter {
        def = def.affected(filter);
    }
    Some(def)
}

/// Parse "mana value N or less" / "mana value N or greater" from the remainder
/// after "spells with mana value ".
pub(crate) fn parse_cant_cast_mana_value(
    rest: &str,
    who: ProhibitionScope,
    text: &str,
) -> Option<StaticDefinition> {
    let (n, after_n) = parse_number(rest)?;
    let after_n = after_n.trim_start();

    let prop = if nom_tag_lower(after_n, after_n, "or less").is_some() {
        FilterProp::Cmc {
            comparator: Comparator::LE,
            value: QuantityExpr::Fixed { value: n as i32 },
        }
    } else if nom_tag_lower(after_n, after_n, "or greater").is_some() {
        FilterProp::Cmc {
            comparator: Comparator::GE,
            value: QuantityExpr::Fixed { value: n as i32 },
        }
    } else {
        return None;
    };

    let filter = TargetFilter::Typed(TypedFilter {
        properties: vec![prop],
        ..TypedFilter::default()
    });
    Some(
        StaticDefinition::new(StaticMode::CantBeCast { who })
            .affected(filter)
            .description(text.to_string()),
    )
}

/// CR 101.2: Parse per-turn draw limit from Oracle text.
/// Handles "[Subject] can't draw more than N card(s) each turn."
/// E.g., Spirit of the Labyrinth: "Each player can't draw more than one card each turn."
/// E.g., Narset, Parter of Veils: "Each opponent can't draw more than one card each turn."
pub(crate) fn parse_per_turn_draw_limit(tp: &str, text: &str) -> Option<StaticDefinition> {
    // 1. Strip subject → scope
    let (who, predicate) = strip_casting_prohibition_subject(tp)?;

    // 2. Match "can't draw more than "
    let after_more_than = nom_tag_lower(predicate, predicate, "can't draw more than ")?;

    // 3. Extract limit count
    let (max, rest) = parse_number(after_more_than)?;

    // 4. Require "card(s) each turn" suffix via nom combinator
    let rest = rest.trim_start();
    let rest_lower = rest.to_lowercase();
    alt((
        value(
            (),
            tag::<&str, &str, (&str, nom::error::ErrorKind)>("card each turn"),
        ),
        value((), tag("cards each turn")),
    ))
    .parse(rest_lower.as_str())
    .ok()?;

    Some(
        StaticDefinition::new(StaticMode::PerTurnDrawLimit { who, max })
            .description(text.to_string()),
    )
}

/// CR 101.2 / CR 121.3: Parse blanket draw prohibition from Oracle text.
/// Handles "[Subject] can't draw cards."
/// E.g., Omen Machine: "Players can't draw cards."
/// E.g., Maralen of the Mornsong: "Players can't draw cards."
pub(crate) fn parse_cant_draw_cards(tp: &str, text: &str) -> Option<StaticDefinition> {
    let (who, _) = parse_cant_draw_cards_predicate(tp)?;
    Some(StaticDefinition::new(StaticMode::CantDraw { who }).description(text.to_string()))
}

/// CR 101.2 / CR 121.3: "[Subject] can't draw (cards|a card)" — the subject and
/// the draw prohibition shared by `parse_cant_draw_cards` and
/// `parse_cant_draw_cards_or_gain_life`. Returns the subject's scope and the
/// text after the draw object.
fn parse_cant_draw_cards_predicate(tp: &str) -> Option<(ProhibitionScope, &str)> {
    type VE<'a> = OracleError<'a>;

    let (who, predicate) = strip_casting_prohibition_subject(tp)?;
    let rest = nom_tag_lower(predicate, predicate, "can't draw ")
        .or_else(|| nom_tag_lower(predicate, predicate, "can\u{2019}t draw "))?;
    let (rest, _) = alt((
        value((), tag::<_, _, VE<'_>>("cards")),
        value((), tag::<_, _, VE<'_>>("a card")),
    ))
    .parse(rest)
    .ok()?;
    Some((who, rest))
}

/// CR 101.2 + CR 121.3 + CR 119.7: "[Subject] can't draw cards or gain life."
/// — two prohibitions sharing one subject (Mornsong Aria). The single-static
/// `parse_cant_draw_cards` stops after "cards" and silently drops the life clause.
pub(crate) fn parse_cant_draw_cards_or_gain_life(
    tp: &str,
    text: &str,
) -> Option<Vec<StaticDefinition>> {
    let (who, rest) = parse_cant_draw_cards_predicate(tp)?;
    let rest = nom_tag_lower(rest, rest, " or gain life")?;
    if !rest.trim_end_matches('.').trim().is_empty() {
        return None;
    }

    // Both prohibitions bind the one parsed subject, so the life clause's
    // player scope is derived from `who` rather than re-scanned from the text.
    let life_scope = match &who {
        ProhibitionScope::AllPlayers => TargetFilter::Typed(TypedFilter::default()),
        ProhibitionScope::Opponents => {
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
        }
        ProhibitionScope::Controller => {
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You))
        }
        // CR 303.4e: "Enchanted player" — the player the Aura is attached to.
        ProhibitionScope::EnchantedCreatureController => TargetFilter::AttachedTo,
    };

    Some(vec![
        StaticDefinition::new(StaticMode::CantDraw { who }).description(text.to_string()),
        StaticDefinition::new(StaticMode::CantGainLife)
            .affected(life_scope)
            .description(text.to_string()),
    ])
}

/// CR 121.1 + CR 613.11: Parse a draw-source redirection static from Oracle
/// text: "[Subject] draw(s) cards from the bottom of [your|their] library
/// rather than/instead of the top." → `DrawFromBottom { who }`.
/// E.g., River Song ("Meet in Reverse"): "You draw cards from the bottom of
/// your library rather than the top."
pub(crate) fn parse_draw_from_bottom(tp: &str, text: &str) -> Option<StaticDefinition> {
    type VE<'a> = OracleError<'a>;

    // Subject axis → `ProhibitionScope` via the shared building block.
    let (who, predicate) = strip_casting_prohibition_subject(tp)?;
    // Verb axis ("draw"/"draws") × quantity axis ("cards"/"a card") — composed, not permuted.
    // Covers "draw a card", "draw cards", "draws a card", "draws cards".
    let (rest, _) = alt((tag::<_, _, VE<'_>>("draw "), tag("draws ")))
        .parse(predicate)
        .ok()?;
    let (rest, _) = alt((tag::<_, _, VE<'_>>("cards"), tag("a card")))
        .parse(rest)
        .ok()?;
    let (rest, _) = tag::<_, _, VE<'_>>(" from the bottom of ")
        .parse(rest)
        .ok()?;
    // Possessive axis composed (not permuted).
    let (rest, _) = alt((tag::<_, _, VE<'_>>("your "), tag("their ")))
        .parse(rest)
        .ok()?;
    let (rest, _) = tag::<_, _, VE<'_>>("library ").parse(rest).ok()?;
    // Connector axis composed (not permuted).
    let (rest, _) = alt((tag::<_, _, VE<'_>>("rather than"), tag("instead of")))
        .parse(rest)
        .ok()?;
    let (rest, _) = tag::<_, _, VE<'_>>(" the top").parse(rest).ok()?;
    // STRICT: reject a silently-dropped trailing clause — the redirect must be
    // the whole sentence, not a fragment with an unparsed remainder.
    let tail = rest.trim();
    if !matches!(tail, "" | ".") {
        return None;
    }
    Some(StaticDefinition::new(StaticMode::DrawFromBottom { who }).description(text.to_string()))
}

/// Parse the subject of "[type] cards in [zones] can't enter the battlefield".
/// CR 604.3: Extracts the card type filter and zone restrictions into a TypedFilter.
pub(crate) fn parse_cant_enter_battlefield_subject(tp: &TextPair) -> TargetFilter {
    let mut card_type = None;
    let mut properties = Vec::new();

    // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
    if let Some(pos) = tp.lower.find("can't enter the battlefield") {
        // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
        let subject = tp.lower[..pos].trim();
        // "creature cards in graveyards and libraries" → card_type = Creature
        if let Some(type_part) = subject.split(" cards").next() {
            card_type = match type_part.trim() {
                "creature" => Some(TypeFilter::Creature), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                "artifact" => Some(TypeFilter::Artifact), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                "enchantment" => Some(TypeFilter::Enchantment), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                "instant" => Some(TypeFilter::Instant), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                "sorcery" => Some(TypeFilter::Sorcery), // allow-noncombinator: moved legacy static parser code; refactor-only split preserves behavior.
                _ => None,
            };
        }
    }

    let zones = parse_zone_names_from_tp(tp);
    if !zones.is_empty() {
        properties.push(FilterProp::InAnyZone { zones });
    }

    TargetFilter::Typed(TypedFilter {
        type_filters: card_type.into_iter().collect(),
        properties,
        ..TypedFilter::default()
    })
}

/// CR 604.2 + CR 601.2a + CR 305.1: Parse graveyard play/cast permission statics.
/// CR 402.2 + CR 514.1: Parse maximum hand size modification patterns.
///
/// Patterns:
/// - "Your maximum hand size is [N]." → SetTo(N)
/// - "Your maximum hand size is increased by [N]." → AdjustedBy(+N)
/// - "Your maximum hand size is reduced by [N]." → AdjustedBy(-N)
/// - "Each opponent's maximum hand size is reduced by [N]." → AdjustedBy(-N), opponent scope
/// - "The chosen player's maximum hand size is [N]." → SetTo(N), chosen player scope
/// - "Your maximum hand size is equal to [quantity]." → EqualTo(quantity)
pub(crate) fn try_parse_max_hand_size(tp: &TextPair<'_>, text: &str) -> Option<StaticDefinition> {
    type NomErr<'a> = OracleError<'a>;

    let lower_trimmed = tp.lower.trim_end_matches('.');

    // Dispatch on subject prefix to determine affected filter
    let (affected, rest) = if let Ok((r, _)) =
        tag::<_, _, NomErr>("your maximum hand size is ").parse(lower_trimmed)
    {
        (
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            r,
        )
    } else if let Ok((r, _)) =
        tag::<_, _, NomErr>("each opponent's maximum hand size is ").parse(lower_trimmed)
    {
        (
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
            r,
        )
    } else if let Ok((r, _)) =
        tag::<_, _, NomErr>("the chosen player's maximum hand size is ").parse(lower_trimmed)
    {
        (TargetFilter::Player, r)
    } else {
        return None;
    };

    // Parse the modification kind
    let modification = if let Ok((num_rest, _)) = tag::<_, _, NomErr>("increased by ").parse(rest) {
        let (_, n) = nom_primitives::parse_number(num_rest).ok()?;
        HandSizeModification::AdjustedBy(n as i32)
    } else if let Ok((num_rest, _)) = tag::<_, _, NomErr>("reduced by ").parse(rest) {
        let (_, n) = nom_primitives::parse_number(num_rest).ok()?;
        HandSizeModification::AdjustedBy(-(n as i32))
    } else if let Ok((qty_rest, _)) = tag::<_, _, NomErr>("equal to ").parse(rest) {
        // "equal to the number of hour counters on ~" → dynamic quantity
        let qty_ref = nom_primitives::parse_number(qty_rest)
            .ok()
            .map(|(_, n)| QuantityExpr::Fixed { value: n as i32 })
            .or_else(|| parse_quantity_ref(qty_rest).map(|qr| QuantityExpr::Ref { qty: qr }))?;
        HandSizeModification::EqualTo(qty_ref)
    } else {
        // Plain "is [N]" → SetTo
        let (_, n) = nom_primitives::parse_number(rest).ok()?;
        HandSizeModification::SetTo(n)
    };

    Some(
        StaticDefinition::new(StaticMode::MaximumHandSize { modification })
            .affected(affected)
            .description(text.to_string()),
    )
}

/// CR 118.9b: the casting methods a "using its <keyword> ability" graveyard
/// permission can be honored with, because the engine casts them from the
/// graveyard: Blitz (Sabin, Master Monk; Tenacious Underdog) and Bestow
/// (Detective's Phoenix). Warp, Sneak and Mutate have no graveyard cast route,
/// so a permission requiring them is declined rather than modeled.
fn graveyard_cast_method_is_modeled(kind: KeywordKind) -> bool {
    matches!(kind, KeywordKind::Blitz | KeywordKind::Bestow)
}

/// Handles three patterns, each with an optional alt-cost rider:
/// 1. "Once during each of your turns, you may cast [filter] from your graveyard[ rider]." (Lurrus, Karador)
/// 2. "You may play [filter] from your graveyard[ rider]." (Crucible of Worlds, Icetill Explorer)
/// 3. "You may cast [filter] from your graveyard[ rider]." (Conduit of Worlds, Ninja Teen)
///
/// Rider grammar (both possessive and number-insensitive):
///   " using " alt("its" | "their") " " <keyword_name> " " alt("ability" | "abilities")
///
/// When present, the rider becomes the permission's typed
/// `required_cast_keyword` (CR 118.9b); `affected` keeps only the card
/// selection. A rider naming a method with no graveyard cast route in the
/// engine, or an unrecognized " using ..." rider, declines the permission.
/// CR 604.2 + CR 118.9: static continuous effect granting permission to cast via an
/// alternative cost associated with the named keyword.
pub(crate) fn try_parse_graveyard_cast_permission(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // CR 110.4 + CR 305.1 + CR 601.2a: Muldrotha-class — "During each of your
    // turns, you may play a land or cast a permanent spell of each permanent
    // type from your graveyard." A single permission grants both the land
    // play and permanent-spell cast, with each permanent type acting as an
    // independent per-turn slot. The reminder text "(If a card has multiple
    // permanent types, choose one as you play it.)" is stripped upstream by
    // `strip_reminder_text`, so this matcher only sees the rules-text clause.
    //
    // The combined "play a land or cast a permanent spell" wording is a
    // single-sentence shape — no other shipping card uses it. Match it as a
    // fixed nom prefix and bail out immediately with the typed
    // `OncePerTurnPerPermanentType` frequency + `CardPlayMode::Play` (Play
    // covers both "play a land" and "cast a permanent spell" branches).
    // Accept both the canonical "play a land or cast" Oracle wording and the
    // older "play a land and cast" printing — both are equivalent under CR
    // 110.4 (the per-permanent-type slot is what enforces the cap, not the
    // conjunction). Try each prefix in turn via the file-wide `or_else`
    // chaining idiom (see e.g. the article-stripping `"a "`/`"an "` chain
    // below) — both calls are nom `tag()` matches under the hood.
    let muldrotha_alt = nom_tag_lower(
        lower,
        lower,
        "during each of your turns, you may play a land or cast a permanent spell of each permanent type from your graveyard",
    )
    .or_else(|| {
        nom_tag_lower(
            lower,
            lower,
            "during each of your turns, you may play a land and cast a permanent spell of each permanent type from your graveyard",
        )
    });
    if let Some(remainder) = muldrotha_alt {
        // CR 601.3: the fixed lead must END the sentence. Any gate or rider
        // after it ("… from your graveyard if you control a Zombie.") isn't
        // modelled here, and the populated turn condition would otherwise hide
        // the swallowed-clause diagnostic, so decline (honest Unimplemented).
        if !is_punctuation_only(remainder) {
            return None;
        }
        // Affected filter: any permanent (CR 110.4 — artifact, battle,
        // creature, enchantment, land, planeswalker). The downstream slot
        // picker enforces the per-permanent-type per-turn limit.
        let affected = TargetFilter::Typed(TypedFilter::new(TypeFilter::Permanent));
        // CR 102.1 + CR 601.3: "During each of your turns" limits the grant to
        // turns its controller is the active player. The frequency only caps the
        // count per turn; the turn restriction rides the condition, which every
        // offer/admission/prepare consumer reads through `active_static_definitions`.
        return Some(
            StaticDefinition::new(StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::OncePerTurnPerPermanentType,
                play_mode: CardPlayMode::Play,
                graveyard_destination_replacement: None,
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: GraveyardPermissionPool::OwnGraveyard,
                cast_limit: PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            })
            .affected(affected)
            .condition(StaticCondition::DuringYourTurn)
            .description(text.to_string()),
        );
    }

    // CR 611.2a + CR 514.2: strip an optional LEADING duration head HERE, before
    // the combined-permission branch below, so a sentence that states its window
    // up front reaches the same body as its headless twin.
    //
    // This used to sit further down, AFTER
    // `try_parse_unlimited_combined_graveyard_permission`. That branch requires
    // a leading `"you may play "` and splits on `" and cast "` — it is the only
    // one that builds the two-part `Or[Land, Card]` filter — so the Will cycle's
    // windowed form never reached it and fell through to the single-verb
    // dispatch, which yields a LAND-ONLY `affected`.
    //
    // MEASURED, the same sentence in both forms:
    //   "You may play lands and cast spells from your graveyard."
    //       -> affected = Or[ Typed[Land], Typed[Card] ]   (both halves)
    //   "Until end of turn, you may play lands and cast spells from your graveyard."
    //       -> affected = Typed[Land]                      (cast half LOST)
    //
    // `graveyard_permission_sources` consults `affected` to decide which
    // graveyard cards a permission offers, so dropping the `Card` branch removed
    // the spell half of every windowed permission in this class — silently, and
    // only at runtime, which is why parse-shape tests never saw it.
    //
    // The phrase -> `Duration` mapping stays owned by the single duration grammar
    // (`oracle_nom::duration::parse_duration`); this site owns only the leading
    // position and the ", " split. `opt`-shaped, so text with no leading duration
    // reaches every branch below byte-identically.
    //
    // CR 611.2a's second sentence ("If no duration is stated, it lasts until the
    // end of the game") makes the captured window load-bearing, but
    // `StaticDefinition` has no duration/expiry field, so there is no storage
    // site at this layer. The value is consumed and EXPLICITLY DISCARDED to make
    // the body reachable.
    //
    // DISCARDING IT IS SAFE ONLY BECAUSE NO CARD ROUTES HERE YET. Measured: the
    // corpus contains zero `GraveyardCastPermission` statics, because the Will
    // cycle's sentence reaches the EFFECT path, not this static path. Any future
    // change that routes a windowed permission through here must thread the
    // window to a real expiry first — otherwise CR 611.2a makes the grant last
    // until end of GAME, which is strictly worse than not parsing it.
    let lower = {
        use crate::parser::oracle_nom::duration::parse_duration;
        match nom_on_lower(lower, lower, |i| {
            terminated(parse_duration, tag::<_, _, OracleError<'_>>(", ")).parse(i)
        }) {
            Some((_duration, rest)) => rest,
            None => lower,
        }
    };

    // CR 305.1 + CR 601.2a + CR 114.4: Unlimited combined permission —
    // "You may play lands and cast permanent spells from your graveyard."
    // (Wrenn and Realmbreaker emblem). Composed through the shared branch
    // filter parser so trailing rules text is not silently dropped.
    if let Some(def) = try_parse_unlimited_combined_graveyard_permission(text, lower) {
        return Some(def);
    }

    // CR 305.1 + CR 601.2a + CR 700.6: Disjunctive once-per-turn permission —
    // "Once during each of your turns, you may play a <land-filter> or cast a
    // <spell-filter> from your graveyard." (The Eighth Doctor, Serra Paragon).
    // `Play` mode covers both the land-play branch (CR 305.1) and the
    // spell-cast branch (CR 601.2a); the two branch filters are merged so the
    // permission's `affected` admits either class of card. Parsed before the
    // single-verb dispatch below because the disjunctive lead shares the
    // "once during each of your turns, you may" prefix with the cast-only form.
    //
    // The granted leave-battlefield rider ("If you do, it gains \"…exile…\"")
    // that may follow is a CR 614.1a Moved replacement on the *resolved*
    // permanent (origin Battlefield → Exile), NOT the stack-exit
    // `graveyard_destination_replacement` (which is structurally unreachable for
    // permanent spells). Attaching it requires a resolution-grant carrier on the
    // permission. Until that exists, decline this parser so the unmodeled rider
    // remains an honest coverage gap instead of being silently dropped.
    if let Some(def) = try_parse_disjunctive_graveyard_cast_permission(text, lower) {
        return Some(def);
    }

    // NOTE: the leading-duration head (B1's U1) is stripped ABOVE, before the
    // combined-permission branch, rather than here. It used to sit at this
    // position, which put it AFTER
    // `try_parse_unlimited_combined_graveyard_permission` and so hid the Will
    // cycle's windowed form from the only branch that builds the two-part
    // `Or[Land, Card]` filter. See the hoisted site for the measurement.

    // CR 102.1 + CR 601.3: Optional "during your turn, " timing qualifier
    // (Festival of Embers). When present, the permission is gated to the source
    // controller's turn via `StaticCondition::DuringYourTurn` — not silently
    // dropped.
    let (lower, during_your_turn_head) = match nom_tag_lower(lower, lower, "during your turn, ") {
        Some(r) => (r, true),
        None => (lower, false),
    };

    // Determine pattern and extract the rest after the prefix. The third flag
    // records whether the lead itself names "each of your turns" (CR 102.1).
    let (rest, frequency, play_mode, each_of_your_turns) = if let Some(r) = nom_tag_lower(
        lower,
        lower,
        "once during each of your turns, you may cast ",
    ) {
        (r, CastFrequency::OncePerTurn, CardPlayMode::Cast, true)
    } else if let Some(r) = nom_tag_lower(lower, lower, "you may play ") {
        (r, CastFrequency::Unlimited, CardPlayMode::Play, false)
    } else {
        let r = nom_tag_lower(lower, lower, "you may cast ")?;
        (r, CastFrequency::Unlimited, CardPlayMode::Cast, false)
    };
    // CR 102.1 + CR 601.3: "during your turn" and "(once) during each of your
    // turns" both limit the grant to turns its controller is the active
    // player. The frequency only caps the count per turn.
    let your_turn_only = during_your_turn_head || each_of_your_turns;

    let (filter_text, zones, trailing, pool_props) = split_graveyard_permission_anchor(rest)?;

    // Strip leading article via nom tag ("a ", "an ")
    let filter_text = nom_tag_lower(filter_text, filter_text, "a ")
        .or_else(|| nom_tag_lower(filter_text, filter_text, "an "))
        .unwrap_or(filter_text);

    // Remove " spell"/" spells" — parse_type_phrase_folding expects bare type words.
    // "lands" is already a valid type phrase, so no stripping needed for Play mode.
    let cleaned: Cow<str> = if nom_primitives::scan_contains(filter_text, "spells") {
        Cow::Owned(filter_text.replacen(" spells", "", 1))
    } else if nom_primitives::scan_contains(filter_text, "spell") {
        Cow::Owned(filter_text.replacen(" spell", "", 1))
    } else {
        Cow::Borrowed(filter_text)
    };

    let (filter, self_ref_permission) = parse_graveyard_permission_filter(&cleaned);

    // CR 607.1 + CR 122.1 + CR 614.1c + CR 614.1d: peel the linked "if you cast
    // a spell this way, that <permanent> enters with a [counter] counter on it"
    // / "… enters tapped" rider off the trailing text so the rider rides the
    // permission and the remaining riders (extra_cost, condition) parse against
    // the rider-free tail (Noctis, Prince of Lucis; Leonardo, Sewer Samurai —
    // both finality; Edgar, Master Machinist — tapped).
    let (trailing, enters_rider) = split_cast_this_way_enters_rider(trailing);
    let (enters_with_counter, enter_tapped) = match enters_rider {
        EntersWithRider::Absent => (None, crate::types::zones::EtbTapState::Unspecified),
        EntersWithRider::Parsed(counter) => {
            (Some(counter), crate::types::zones::EtbTapState::Unspecified)
        }
        EntersWithRider::ParsedTapped => (None, crate::types::zones::EtbTapState::Tapped),
        EntersWithRider::Unmodeled => return None,
    };

    // Parse optional alt-cost rider from the text after "from your graveyard".
    // Thread its remainder so the final strict-consumption check below sees
    // exactly the text no modeled rider consumed.
    //
    // CR 118.9b: "An effect that allows you to cast a spell may require a
    // certain alternative cost to be paid." The rider is the permission's
    // required casting method, carried typed on the permission (not as a card
    // selector in `affected`). A method the engine can't cast from the
    // graveyard (warp: Timeline Culler; sneak: Ninja Teen; mutate: Brokkos,
    // Apex of Forever) declines the whole permission, so it stays an honest
    // gap rather than a permission whose only legal cast doesn't exist. A
    // " using ..." rider that isn't recognized declines too, so an unknown
    // method never becomes an unrestricted permission.
    let (trailing, required_cast_keyword) = match parse_alt_cost_rider(trailing) {
        Ok((rest, kind)) if graveyard_cast_method_is_modeled(kind) => (rest, Some(kind)),
        Ok(_) => return None,
        Err(_)
            if tag::<_, _, OracleError<'_>>(" using ")
                .parse(trailing)
                .is_ok() =>
        {
            return None;
        }
        Err(_) => (trailing, None),
    };
    // CR 614.1a + CR 607.1: peel the linked stack-exit destination sentence
    // BEFORE the additional-cost rider parse below — that parser's tail
    // validation rejects the still-present sentence, so the split must run
    // first. A sentence present but not in the modeled trailing-suffix position
    // (`Unmodeled`) declines the whole permission rather than silently dropping
    // the replacement clause.
    let (trailing, destination_rider) = split_exile_spell_cast_this_way_rider(trailing);
    let graveyard_destination_replacement = match destination_rider {
        GraveyardDestinationRider::Absent => None,
        GraveyardDestinationRider::Parsed(zone) => Some(zone),
        GraveyardDestinationRider::Unmodeled => return None,
    };
    // CR 601.2f: Optional "by <cost> in addition to (paying )?(their|its) other
    // costs" ADDITIONAL non-mana cost rider (Festival of Embers pay-life; Dragon
    // Man, Reformed Robot discard). Recognized before the permission-condition
    // fallback so it isn't misread as a condition tail. A present-but-unmodeled
    // rider DECLINES the whole permission so the dropped cost surfaces as an
    // honest coverage gap instead of a strictly-more-permissive misparse (a cast
    // that silently skips a required additional cost). The typed outcome carries
    // its own remainder so a successfully modeled rider cannot be mistaken for
    // an absent one by the strict-consumption check below.
    let (trailing, extra_cost) = parse_optional_additional_cast_cost(trailing)?;
    // `.trim()` (not `.is_empty()`): a two-sentence "if X. If you do, Y."
    // permission leaves a whitespace-only residual (Undead Sprinter) that must
    // still be treated as fully consumed so the gate condition is not re-dropped.
    //
    // CR 601.3: a gate that is printed ("if …" / "as long as …") but not fully
    // modelled declines the WHOLE permission. Emitting it with no condition
    // would make the card castable from the graveyard unconditionally (strictly
    // more permissive than printed). Declining leaves the line an honest
    // unsupported gap. Measured over the export: only Risen Executioner's "if
    // you pay {1} more …" cost-shaped gate moves.
    let gate_present = alt((
        tag::<_, _, OracleError<'_>>(" as long as "),
        tag::<_, _, OracleError<'_>>(" if "),
    ))
    .parse(trailing)
    .is_ok();
    let (condition, residual) = match parse_graveyard_permission_condition(trailing) {
        Ok((rest, condition)) if rest.trim().is_empty() => (Some(condition), rest),
        Ok(_) => return None,
        Err(_) if gate_present => return None,
        Err(_) => (None, trailing),
    };
    // CR 601.3 + CR 607.1: once the modelled lead, anchor, riders and gate are
    // consumed, the rest of the line must be punctuation only. Any other residual
    // is an unmodelled gate ("… unless you control a Zombie") or linked rider
    // ("If you do, it perpetually becomes …" — Mischievous Lookout). Emitting the
    // permission without it would be strictly more permissive than printed. And
    // a populated turn-restriction condition would discharge the
    // swallowed-clause expectation that used to flag the residual. So decline,
    // and the line falls through to an honest Unimplemented.
    if !is_punctuation_only(residual) {
        return None;
    }
    // CR 604.6 + CR 113.6f: the exile tail is modeled only as the card's own
    // unlimited, rider-free "You may cast this card from ... exile" permission.
    let own_unlimited_cast = self_ref_permission
        && frequency == CastFrequency::Unlimited
        && play_mode == CardPlayMode::Cast
        && required_cast_keyword.is_none()
        && enters_with_counter.is_none()
        && enter_tapped.is_unspecified()
        && graveyard_destination_replacement.is_none()
        && extra_cost.is_none()
        && is_punctuation_only(residual);
    // allow-noncombinator: typed `Vec<Zone>` membership, not text dispatch.
    if zones.contains(&Zone::Exile) && !own_unlimited_cast {
        return None;
    }

    let affected = filter;
    // CR 400.7 + CR 604.2: the pool provenance the anchor stated ("cards in
    // your graveyard that were put there from … this turn") narrows WHICH
    // graveyard cards the permission offers. It rides `affected`, which
    // `casting::graveyard_object_castable_by_permission_sources` already
    // evaluates per graveyard card — so the pool needs no axis of its own on
    // `StaticMode::GraveyardCastPermission`.
    let affected = inject_filter_props(affected, pool_props);

    let mut def = StaticDefinition::new(StaticMode::GraveyardCastPermission {
        frequency,
        play_mode,
        graveyard_destination_replacement,
        extra_cost,
        enters_with_counter,
        enter_tapped,
        required_cast_keyword,
        pool: GraveyardPermissionPool::OwnGraveyard,
        cast_limit: PermissionCastLimit::Unlimited,
        mana_spend_permission: None,
        enters_modifications: Default::default(),
    })
    .affected(affected)
    .description(text.to_string());
    // CR 102.1 + CR 601.3: the lead's turn restriction and a parsed gate both
    // hold; neither may displace the other.
    let condition = match (condition, your_turn_only) {
        (Some(gate), true) => Some(StaticCondition::And {
            conditions: vec![StaticCondition::DuringYourTurn, gate],
        }),
        (Some(gate), false) => Some(gate),
        (None, true) => Some(StaticCondition::DuringYourTurn),
        (None, false) => None,
    };
    if let Some(condition) = condition {
        def = def.condition(condition);
    }
    if self_ref_permission {
        def = def.active_zones(zones);
    }
    Some(def)
}

/// CR 604.2 + CR 400.7: Outcome of reading the provenance
/// qualifier that may follow the pool anchor.
///
/// Three states rather than `Option<Vec<_>>` for the same reason the sibling
/// cost/destination riders in this module use three: a qualifier that is
/// PRESENT but not representable must DECLINE the whole permission, and an
/// `Option` conflates that with "no qualifier printed". Collapsing them is not
/// hypothetical — it offers the entire graveyard where the card prints a
/// this-turn pool (measured on Raul, Trouble Shooter's "that were milled this
/// turn", which this parser must still refuse: CR 701.17a scopes milling to the
/// TOP of the library, so it is not the same predicate as a library→graveyard
/// zone change and must not be approximated by one).
enum GraveyardPoolQualifier {
    /// No qualifier printed (Karador, Lurrus, Kess — and the bare pool anchor).
    Absent,
    /// Qualifier printed and lowered to AND-combined provenance properties,
    /// with the byte length it consumed from the post-anchor text.
    Parsed(Vec<FilterProp>, usize),
    /// Qualifier printed but its predicate is not modeled — decline, so the
    /// gap stays honest instead of widening the pool to the whole graveyard.
    Unmodeled,
}

/// CR 601.2a + CR 113.6b: The pool-qualified graveyard anchor — "cast a
/// creature spell **from among cards in your graveyard** that were put there
/// from anywhere other than the battlefield this turn" (Banon, the Returners'
/// Leader; Kagha, Shadow Archdruid).
///
/// Distinct from the bare `" from your graveyard"` anchor (Karador, Lurrus,
/// Kess) only in that it names the pool as a card set and may qualify it with a
/// provenance clause. Both lower to the same
/// `StaticMode::GraveyardCastPermission`; the qualifier rides `affected`.
/// Mirrors the established exile-side anchor `"from among cards exiled with"`.
const GRAVEYARD_POOL_ANCHOR: &str = " from among cards in your graveyard";

/// CR 604.2 + CR 400.7: Split a cast-permission body at its zone anchor,
/// returning the filter text before it, the zones it names, the rider text
/// after it, and the provenance properties the pool qualifier stated (empty for
/// the zone tail).
///
/// The pool anchor is tried FIRST and kept explicit so a future widening of
/// either anchor cannot make the zone tail shadow the qualified one.
///
/// `None` is a REFUSAL, not "some other shape". Two causes:
///   * a provenance qualifier is printed but unmodeled. Leaving it in `trailing`
///     is NOT sufficient — measured on Raul, Trouble Shooter, whose "that were
///     milled this turn" tail was consumed by the permission-condition fallback
///     and produced a permission over the WHOLE graveyard.
///   * the pool phrase is followed by rules-bearing text. The only
///     strict-consumption gate downstream fires when a destination rider is
///     present (`graveyard_destination_replacement.is_some()`), so a
///     pool-anchored line carrying a cost or other rider would emit a permission
///     with that rider dropped. No printed card in this class carries one, so
///     requiring a punctuation-only tail costs no coverage and closes the hole
///     for BOTH callers — including the disjunctive one, which discards its
///     branch remainder entirely.
fn split_graveyard_permission_anchor(
    rest: &str,
) -> Option<(&str, Vec<Zone>, &str, Vec<FilterProp>)> {
    if let Ok((_, (filter_text, after))) =
        nom_primitives::split_once_on(rest, GRAVEYARD_POOL_ANCHOR)
    {
        let (trailing, props) = match read_graveyard_pool_qualifier(after) {
            GraveyardPoolQualifier::Unmodeled => return None,
            GraveyardPoolQualifier::Absent => (after, Vec::new()),
            GraveyardPoolQualifier::Parsed(props, consumed) => (&after[consumed..], props),
        };
        if !is_punctuation_only(trailing) {
            return None;
        }
        return Some((filter_text, vec![Zone::Graveyard], trailing, props));
    }
    let (filter_text, zones, trailing) =
        nom_primitives::scan_preceded(rest, parse_cast_permission_zone_tail)?;
    Some((filter_text.trim_end(), zones, trailing, Vec::new()))
}

/// [`split_graveyard_permission_anchor`] restricted to a graveyard-only anchor;
/// the exile tail belongs only to the direct self-permission path.
fn split_graveyard_only_anchor(rest: &str) -> Option<(&str, &str, Vec<FilterProp>)> {
    split_graveyard_permission_anchor(rest)
        .filter(|(_, zones, _, _)| *zones == [Zone::Graveyard])
        .map(|(filter_text, _, trailing, props)| (filter_text, trailing, props))
}

/// CR 400.7: Classify the text following the pool anchor.
///
/// The rule is deliberately inverted from "recognise the qualifiers I know":
/// anything that is NOT a recognised provenance qualifier and NOT an immediate
/// clause end is `Unmodeled`. A recognise-list discriminator is what let the
/// first cut through — it keyed on a leading `"that "` relative clause, and Eye
/// of Duskmantle qualifies its pool with a POSSESSIVE-PERFECT clause instead
/// ("cards in your graveyard **you've surveilled this turn**"), so the guard
/// read "no qualifier printed" and emitted a permission over the whole
/// graveyard — with its "pay life equal to its mana value rather than paying
/// its mana cost" alternative cost dropped as well. The full suite was green
/// through that; only the card-by-card parse delta caught it.
///
/// So the qualifier slot is closed by default. Widening it is an explicit act:
/// teach `parse_graveyard_pool_provenance_suffix` the new predicate, and the
/// card starts parsing. Until then it stays an honest gap.
fn read_graveyard_pool_qualifier(after: &str) -> GraveyardPoolQualifier {
    if let Some((props, consumed)) =
        crate::parser::oracle_target::parse_graveyard_pool_provenance_suffix(
            after,
            Some(Zone::Graveyard),
        )
    {
        return GraveyardPoolQualifier::Parsed(props, consumed);
    }
    // No qualifier occupies the slot only when the pool phrase ENDS here — the
    // clause closes with a full stop, or the text runs out.
    //
    // `.` and end-of-text ONLY, deliberately. An earlier cut also admitted `,`
    // and `;`, which is a door that opens the WRONG WAY: a qualifier introduced
    // after a comma would read `Absent` and emit a whole-graveyard permission,
    // the same over-permissive direction Raul and Eye of Duskmantle failed in.
    // MEASURED before narrowing: the four cards in the corpus carrying this
    // anchor (Banon, Kagha, Raul, Eye of Duskmantle) all continue with a
    // recognised qualifier or a full stop, so refusing `,`/`;` costs no
    // coverage and removes the only remaining way past this guard. MTG
    // templating does not comma-separate a restrictive qualifier from its head
    // noun; if that ever changes, ADD the shape to
    // `parse_graveyard_pool_provenance_suffix` rather than reopening this.
    let closes_here = after.trim_start().chars().next().is_none_or(|c| c == '.');
    if closes_here {
        GraveyardPoolQualifier::Absent
    } else {
        GraveyardPoolQualifier::Unmodeled
    }
}

/// CR 604.2: AND-combine extra properties onto a permission's `affected`
/// filter, keeping the `Typed`-in-place / `And`-wrap shape so a `Typed` filter
/// stays a `Typed` filter.
fn inject_filter_props(filter: TargetFilter, props: Vec<FilterProp>) -> TargetFilter {
    if props.is_empty() {
        return filter;
    }
    match filter {
        TargetFilter::Typed(mut tf) => {
            tf.properties.extend(props);
            TargetFilter::Typed(tf)
        }
        other => TargetFilter::And {
            filters: vec![
                other,
                TargetFilter::Typed(crate::types::ability::TypedFilter {
                    type_filters: vec![],
                    controller: None,
                    properties: props,
                }),
            ],
        },
    }
}

/// CR 113.6b + CR 604.6: the zones a cast permission names — "from your
/// graveyard", "from exile", or "from your graveyard or from exile".
fn parse_cast_permission_zone_tail(input: &str) -> OracleResult<'_, Vec<Zone>> {
    preceded(
        tag("from "),
        alt((
            value(
                vec![Zone::Graveyard, Zone::Exile],
                tag("your graveyard or from exile"),
            ),
            value(vec![Zone::Graveyard], tag("your graveyard")),
            value(vec![Zone::Exile], tag("exile")),
        )),
    )
    .parse(input)
}

/// CR 113.6f + CR 601.3: the rider closing a card's own cast permission that
/// confines every cast of the card to the zones that permission names.
const EXCLUSIVE_CAST_PERMISSION_RIDER: &str = ", but not from anywhere else";

/// CR 601.3 + CR 113.6f + CR 101.2: "You may cast this card from <zones>, but
/// not from anywhere else." (Haakon, Stromgald Scourge).
///
/// One sentence, two rules: the card's own permission, lowered by the single
/// permission authority [`try_parse_graveyard_cast_permission`], and a
/// prohibition on every other origin. CR 113.6f makes that prohibition function
/// in every zone (hand, library, exile, command), so it rides the object's own
/// [`CastingRestriction`]s rather than a static, which functions only where its
/// source is.
///
/// Fails closed: the head must lower to the card's OWN, unlimited, rider-free,
/// duration-free cast permission ([`StaticDefinition::own_unlimited_cast_permission_zones`]).
/// Any other head returns `None`, and the line keeps the permission parser's
/// refusal of the residual rider.
pub(crate) fn try_parse_exclusive_own_cast_permission(
    text: &str,
    lower: &str,
) -> Option<(StaticDefinition, crate::types::ability::CastingRestriction)> {
    let (head, after) = super::oracle_nom::bridge::split_once_on_lower(
        text,
        lower,
        EXCLUSIVE_CAST_PERMISSION_RIDER,
    )?;
    if !is_punctuation_only(after) {
        return None;
    }
    let head = format!("{head}.");
    let head_lower = head.to_lowercase();
    // CR 611.2a: `try_parse_graveyard_cast_permission` consumes and DISCARDS a
    // leading duration ("Until end of turn, you may cast …"), because
    // `StaticDefinition` has nowhere to store it. Here that would make a timed
    // permission and its restriction permanent, so a duration-headed sentence
    // declines before the lossy parser sees it.
    let duration_head = {
        use crate::parser::oracle_nom::duration::parse_duration;
        terminated(parse_duration, tag::<_, _, OracleError<'_>>(", "))
            .parse(head_lower.as_str())
            .is_ok()
    };
    if duration_head {
        return None;
    }
    let def = try_parse_graveyard_cast_permission(&head, &head_lower)?;
    let (zones, pool) = def.own_unlimited_cast_permission_zones()?;
    Some((
        def.description(text.to_string()),
        crate::types::ability::CastingRestriction::OnlyFromZones { zones, pool },
    ))
}

/// CR 601.3 + CR 113.6f: "(Cast only from <zones>. Then exile it.)" — a
/// whole-line parenthetical that is a face's only statement of its own cast-zone
/// rule (Dark Tutor, the Adventure face of Hela, Mistress of Darkness). Its
/// Vengeance spell type has no Comprehensive Rules entry, so unlike a keyword's
/// reminder text the parenthesis restates no rule defined elsewhere: it is the
/// rule.
///
/// The same two rules as Haakon's "You may cast this card from <zones>, but not
/// from anywhere else" ([`try_parse_exclusive_own_cast_permission`]), with the
/// same lowering: the face's own unlimited cast permission for those zones
/// ([`own_unlimited_cast_permission`]) plus a [`CastingRestriction::OnlyFromZones`]
/// that confines every cast of the face to them (CR 113.6f: it functions in every
/// zone). Dark Tutor's printed "Then exile it." supplies the exile instruction.
/// The stack reuses the Adventure exile destination for this Vengeance spell.
/// Every printed member is an Adventure face, whose
/// own permission the engine reads when the card is cast as an Adventure
/// (CR 716.3a).
///
/// Fails closed on the zone: the engine reads an Adventure face's own permission
/// only from its owner's graveyard (`casting::adventure_face_own_graveyard_permission`),
/// so a rule naming exile declines and stays reminder text rather than parsing
/// to a permission no cast route reads.
///
/// [`CastingRestriction::OnlyFromZones`]: crate::types::ability::CastingRestriction::OnlyFromZones
pub(crate) fn try_parse_parenthesized_own_cast_zone_rule(
    line: &str,
) -> Option<(StaticDefinition, crate::types::ability::CastingRestriction)> {
    let text = line.trim();
    let lower = text.to_lowercase();
    let (_, zones) = all_consuming(delimited(
        char::<_, OracleError<'_>>('('),
        terminated(
            preceded(tag("cast only "), parse_cast_permission_zone_tail),
            tag(". then exile it."),
        ),
        char(')'),
    ))
    .parse(lower.as_str())
    .ok()?;
    if zones != [Zone::Graveyard] {
        return None;
    }
    let pool = GraveyardPermissionPool::OwnGraveyard;
    Some((
        own_unlimited_cast_permission(zones.clone(), pool).description(text.to_string()),
        crate::types::ability::CastingRestriction::OnlyFromZones { zones, pool },
    ))
}

/// CR 601.3 + CR 113.6b: a card's own unlimited, rider-free permission to cast
/// it from `zones` — the shape [`try_parse_graveyard_cast_permission`] builds
/// for "You may cast this card from <zones>." and
/// [`StaticDefinition::own_unlimited_cast_permission_zones`] accepts. The ability states the zones
/// it functions from (CR 113.6b), so they are its active zones.
fn own_unlimited_cast_permission(
    zones: Vec<Zone>,
    pool: GraveyardPermissionPool,
) -> StaticDefinition {
    StaticDefinition::new(StaticMode::GraveyardCastPermission {
        frequency: CastFrequency::Unlimited,
        play_mode: CardPlayMode::Cast,
        graveyard_destination_replacement: None,
        extra_cost: None,
        enters_with_counter: None,
        enter_tapped: Default::default(),
        required_cast_keyword: None,
        pool,
        cast_limit: PermissionCastLimit::Unlimited,
        mana_spend_permission: None,
        enters_modifications: Default::default(),
    })
    .affected(TargetFilter::SelfRef)
    .active_zones(zones)
}

/// CR 601.2f: Outcome of matching the "by <cost> in addition to … other costs"
/// ADDITIONAL-cost rider on a cast-from-zone permission. A plain `Option` would
/// conflate two structurally distinct outcomes — "no rider present" and "rider
/// present but its cost verb is not yet modeled" — which is precisely how the
/// silent-drop bug survived: an unmodeled rider read as `None` (Absent) emitted a
/// permission that skipped a required cost. The three-state enum forces the
/// caller to decide emit-vs-decline explicitly.
enum AdditionalCostRider {
    /// No additional-cost rider is present (Lurrus/Karador/Conduit).
    Absent,
    /// Rider present and its cost lowered to a concrete `AbilityCost`.
    Parsed(crate::types::ability::AbilityCost),
    /// Rider present but the cost verb/phrase is not yet modeled — the caller
    /// must DECLINE the whole permission so the dropped cost surfaces as an
    /// honest coverage gap (Unimplemented) instead of a strictly-more-permissive
    /// misparse (CR 601.2f: an additional cost that must be paid).
    Unmodeled,
}

/// CR 614.1a + CR 607.1: outcome of the trailing "If a spell cast this way
/// would be put into your graveyard, exile it instead." linked replacement
/// sentence. A plain `Option<Zone>` conflates "no sentence" with "sentence
/// present but not in the modeled trailing-suffix position"; the latter must
/// DECLINE the permission rather than silently drop a CR 614.1a clause.
enum GraveyardDestinationRider {
    /// No destination sentence is present (Lurrus/Karador/Conduit).
    Absent,
    /// Sentence present as the trailing suffix, lowered to the destination.
    Parsed(Zone),
    /// Sentence present but not the trailing suffix — the caller must DECLINE
    /// the whole permission so the dropped replacement stays an honest coverage
    /// gap instead of a permission that resolves the spell to its graveyard.
    Unmodeled,
}

/// CR 614.1a + CR 607.1: Split the trailing "If a spell cast this way would be
/// put into your graveyard, exile it instead." sentence off a rider text run,
/// returning the text before the sentence and the destination outcome. The
/// sentence is recognized only when the shared all-consuming
/// [`parse_exile_spell_cast_this_way_rider`] recognizes it as the trailing
/// suffix; any rider text following the sentence makes the outcome `Unmodeled`
/// (the clause cannot be dropped silently). The search text is the shared
/// [`EXILE_SPELL_CAST_THIS_WAY_RIDER`] const, so the splitter and the
/// recognizer cannot drift.
fn split_exile_spell_cast_this_way_rider(trailing: &str) -> (&str, GraveyardDestinationRider) {
    let Ok((_, (before, _after))) =
        nom_primitives::split_once_on(trailing, EXILE_SPELL_CAST_THIS_WAY_RIDER)
    else {
        return (trailing, GraveyardDestinationRider::Absent);
    };
    // allow-noncombinator: structural offset back to the rider start so the
    // all-consuming recognizer sees the full clause (mirrors :2269).
    let rider = &trailing[before.len()..];
    if parse_exile_spell_cast_this_way_rider(rider.trim_end()).is_ok() {
        (before, GraveyardDestinationRider::Parsed(Zone::Exile))
    } else {
        (before, GraveyardDestinationRider::Unmodeled)
    }
}

/// CR 601.2f: Parse a trailing ADDITIONAL-cost rider on a cast-from-zone
/// permission — "by <cost> in addition to (paying )?(their|its) other costs"
/// (Festival of Embers pay-life; Dragon Man, Reformed Robot discard). The cost is
/// paid on TOP of the spell's normal mana cost (CR 601.2f), distinct from the CR
/// 118.9 "rather than" alternative rider parsed by
/// `oracle_effect::try_parse_alt_cost_rider`. Cost semantics delegate to
/// [`parse_gerund_cost`] → the single cost authority, so the whole CR 601.2f
/// non-mana verb class (pay life, discard, sacrifice, tap, remove counters) is
/// covered rather than pay-life alone. The mode is fixed to `Additional` by the
/// "in addition to … other costs" closer. Composed from nom combinators so the
/// prefix × cost × closer axes stay independent. Returns
/// `(unconsumed remainder, [`AdditionalCostRider`])`: the typed outcome
/// distinguishes a present-but-unmodeled rider (`Unmodeled`) from an absent one
/// (`Absent`) — see the enum doc for why the distinction is load-bearing — and
/// the remainder is what the caller's strict-consumption check consumes, so a
/// successfully modeled rider is never mistaken for an absent one.
fn parse_cast_permission_additional_cost_rider(trailing: &str) -> (&str, AdditionalCostRider) {
    let trimmed = trailing.trim_start();
    // CR 601.2f: "by " opens the rider (the cost verb follows as a gerund).
    let Some(rest) = nom_tag_lower(trimmed, trimmed, "by ") else {
        return (trailing, AdditionalCostRider::Absent);
    };
    // CR 601.2f vs CR 118.9: split the cost phrase off the "in addition to …
    // other costs" closer. Its absence means this is not an ADDITIONAL rider (it
    // may be a "rather than" alternative or an unrelated tail) — treat as absent.
    let Ok((_, (cost_phrase, tail))) = nom_primitives::split_once_on(rest, " in addition to ")
    else {
        return (trailing, AdditionalCostRider::Absent);
    };
    // CR 601.2f: consume the closer — optional "paying " gerund (Noctis, Prince
    // of Lucis) then the required "(their|its) other costs" pronoun. The additive
    // strip leaves Festival's bare "their other costs" slice unchanged.
    let tail = nom_tag_lower(tail, tail, "paying ").unwrap_or(tail);
    let Some(after) = nom_tag_lower(tail, tail, "their other costs")
        .or_else(|| nom_tag_lower(tail, tail, "its other costs"))
    else {
        return (trailing, AdditionalCostRider::Unmodeled);
    };
    let after = after.trim_start();
    let after = after.strip_prefix('.').unwrap_or(after); // allow-noncombinator: punctuation cleanup on a pre-tokenized chunk, not parsing dispatch.
    if !after.trim().is_empty() {
        return (trailing, AdditionalCostRider::Unmodeled);
    }
    // CR 601.2f: lower the gerund cost via the single cost authority. An
    // unmodeled verb yields `Unimplemented` → decline the whole permission.
    match parse_gerund_cost(cost_phrase) {
        crate::types::ability::AbilityCost::Unimplemented { .. } => {
            (trailing, AdditionalCostRider::Unmodeled)
        }
        cost => (after, AdditionalCostRider::Parsed(cost)),
    }
}

fn parse_optional_additional_cast_cost(trailing: &str) -> Option<(&str, Option<CastExtraCost>)> {
    match parse_cast_permission_additional_cost_rider(trailing) {
        (_, AdditionalCostRider::Unmodeled) => None,
        (rest, AdditionalCostRider::Absent) => Some((rest, None)),
        (rest, AdditionalCostRider::Parsed(cost)) => Some((
            rest,
            Some(CastExtraCost {
                cost,
                mode: CastCostMode::Additional,
            }),
        )),
    }
}

/// True when `text` is only whitespace and sentence periods — the residue a
/// fully consumed rider run may leave. Nom-only so this stays a combinator
/// check rather than string-method dispatch.
fn is_punctuation_only(text: &str) -> bool {
    all_consuming(many0(tag::<_, _, OracleError<'_>>(".")))
        .parse(text.trim())
        .is_ok()
}

/// CR 601.2a + CR 113.6b: True when `lower` opens with this module's
/// cast-permission lead — from a graveyard, or the card's own exile tail —
/// regardless of whether the full permission parses. The document dispatcher
/// uses it to keep a declined permission line a strict `static_structure` gap instead of letting the
/// replacement/effect fallbacks reclaim it as a partial parse.
pub(crate) fn is_graveyard_cast_permission_lead(lower: &str) -> bool {
    let lower = lower.trim_start();
    let lower = nom_tag_lower(lower, lower, "once during each of your turns, ")
        .or_else(|| nom_tag_lower(lower, lower, "once each turn, "))
        .or_else(|| nom_tag_lower(lower, lower, "during your turn, "))
        .unwrap_or(lower);
    let Some(rest) = nom_tag_lower(lower, lower, "you may cast ")
        .or_else(|| nom_tag_lower(lower, lower, "you may play "))
    else {
        return false;
    };
    nom_primitives::scan_contains(rest, "from your graveyard")
        || preceded(
            parse_self_subject,
            preceded(tag(" "), parse_cast_permission_zone_tail),
        )
        .parse(rest)
        // allow-noncombinator: typed `Vec<Zone>` membership, not text dispatch.
        .is_ok_and(|(_, zones)| zones.contains(&Zone::Exile))
}

/// CR 607.1 + CR 122.1 + CR 614.1c: outcome of the linked "if you cast a spell
/// this way, that <permanent> enters with a [counter] counter on it" rider.
/// A plain `Option<CounterType>` conflates "no rider present" with "rider
/// present but not fully consumed" — the latter must DECLINE the permission
/// rather than silently dropping whatever follows the counter clause (a CR
/// 614.1a destination sentence, a type-grant tail, or a future rider).
enum EntersWithRider {
    /// No enters-with rider is present.
    Absent,
    /// Rider present and fully consumed as the trailing suffix.
    Parsed(crate::types::counter::CounterType),
    /// CR 614.1d: "If you cast a spell this way, that <permanent> enters
    /// tapped." present and fully consumed as the trailing suffix (Edgar,
    /// Master Machinist).
    ParsedTapped,
    /// Rider present but the recognizer left text after the counter clause —
    /// the caller must DECLINE so nothing is silently dropped.
    Unmodeled,
}

/// CR 607.1 + CR 122.1 + CR 614.1c: Peel the linked "if you cast a spell this
/// way, that <permanent> enters with a [counter] counter on it" rider off a
/// trailing text run. The rider is a CR 607.1 linked-permission back-reference —
/// the enters-with counter rides the cast permission (carried on the static's
/// `enters_with_counter` field), so it must be split off before the extra_cost /
/// condition / pool parsers consume the trailing text. Delegates the
/// counter-subject grammar to the shared
/// `oracle_effect::parse_cast_this_way_enters_with_counter` authority so the
/// effect path (Osteomancer/Tomb) and the static path recognize the same
/// shapes. Returns `(trailing, EntersWithRider::Absent)` unchanged when no such
/// rider is present.
fn split_cast_this_way_enters_rider(trailing: &str) -> (&str, EntersWithRider) {
    // "if you do" covers the self-granting shape (Undead Sprinter's "If you do,
    // this creature enters with a +1/+1 counter on it"). The slice is
    // recognizer-guarded below (only commits when the shared enters-with-counter
    // recognizer succeeds), so "if you do" cannot over-split an unrelated rider —
    // "if you don't …" fails the recognizer and returns the trailing unchanged.
    for marker in [
        "if you cast a spell this way",
        "if you cast it this way",
        "if you do",
    ] {
        if let Ok((_, (before, _after))) = nom_primitives::split_once_on(trailing, marker) {
            // allow-noncombinator: structural offset back to the rider start (the
            // `text.len() - rest.len()` idiom) so the shared recognizer sees the
            // full "if you cast … this way, …" clause including its marker.
            let rider = &trailing[before.len()..];
            let recognized = super::oracle_effect::parse_cast_this_way_enters_with_counter(rider)
                .map(|(counter_type, rest)| (EntersWithRider::Parsed(counter_type), rest))
                .or_else(|| {
                    super::oracle_effect::parse_cast_this_way_enters_tapped(rider)
                        .map(|rest| (EntersWithRider::ParsedTapped, rest))
                });
            if let Some((parsed, rest)) = recognized {
                // CR 614.1a + CR 607.1: commit the peel only when the recognizer
                // consumed the WHOLE rider. Text after the rider clause (a
                // destination sentence, a type-grant tail, "and attacking", or
                // a future rider) must decline the permission rather than being
                // silently dropped.
                let after = rest.trim_start();
                let after = opt(tag::<_, _, OracleError<'_>>("."))
                    .parse(after)
                    .map(|(after, _)| after)
                    .unwrap_or(after);
                if after.trim().is_empty() {
                    return (before, parsed);
                }
                // A document-level decline here is terminal for the
                // graveyard-permission class: the document dispatcher emits the
                // typed `static_structure` residual for a declined line headed by
                // this class's lead (`is_graveyard_cast_permission_lead`) instead
                // of letting the Priority-8 replacement fallback reclaim it. The
                // exile-permission caller (`try_parse_exile_cast_permission`)
                // still relies on its own strict remainder check.
                return (trailing, EntersWithRider::Unmodeled);
            }
        }
    }
    (trailing, EntersWithRider::Absent)
}

/// CR 108.3 + CR 109.5: Attach a "cards you own" ownership constraint to a typed
/// affected filter — the card's owner must be the permission's controller
/// (`you`). Returns `None` when the filter is not a `Typed` shape that can carry
/// the `FilterProp::Owned` constraint, so the caller declines rather than
/// silently dropping the ownership gate (Intrepid Paleontologist can exile an
/// opponent's graveyard card; only owned cards may be cast via the permission).
fn inject_owner_you_filter_prop(filter: TargetFilter) -> Option<TargetFilter> {
    match filter {
        TargetFilter::Typed(mut tf) => {
            tf.properties.push(FilterProp::Owned {
                controller: ControllerRef::You,
            });
            Some(TargetFilter::Typed(tf))
        }
        _ => None,
    }
}

/// CR 611.3d + CR 400.7b: the "it gains \"…\"" body of a graveyard
/// permission's "If you do, …" rider. Only granted triggers that parsed
/// completely are accepted: coverage does not walk the permission mode's
/// `enters_modifications`, so an unsupported inner ability would otherwise show
/// as supported. A granted replacement (The Eighth Doctor) declines: the latch
/// grants it on the stack, where "would leave the battlefield … exile" also
/// redirects the spell's own entry.
fn parse_graveyard_gains_rider(
    rider: &str,
) -> Option<crate::types::ability::PendingEntersModifications> {
    let (remainder, modifications, duration) =
        crate::parser::oracle_effect::try_parse_cast_this_way_gains_rider_body(rider)?;
    let supported = modifications.iter().all(|modification| {
        matches!(
            modification,
            ContinuousModification::GrantTrigger { trigger }
                if !matches!(trigger.mode, crate::types::triggers::TriggerMode::Unknown(_))
                    && trigger
                        .execute
                        .as_deref()
                        .is_some_and(|def| !crate::parser::oracle::has_unimplemented(def))
        )
    });
    (supported && duration.is_none() && is_punctuation_only(remainder)).then_some(
        crate::types::ability::PendingEntersModifications {
            modifications,
            cast_filter: None,
            duration: None,
        },
    )
}

/// CR 305.1 + CR 601.2a + CR 700.6: Parse the disjunctive once-per-turn
/// graveyard play/cast permission — "Once during each of your turns, you may
/// play a <land-filter> or cast a <spell-filter> from your graveyard." — into a
/// single `GraveyardCastPermission { frequency: OncePerTurn, play_mode: Play }`
/// whose `affected` filter is the union of the two branch filters.
///
/// Two zone-placement variants are accepted (both observed in printed cards):
/// - tail-zone: "play a <land> or cast a <spell> from your graveyard"
///   (The Eighth Doctor — "from your graveyard" once, at the end).
/// - per-branch-zone: "play a <land> from your graveyard or cast a <spell> from
///   your graveyard" (Serra Paragon — "from your graveyard" on each branch).
///
/// The parser parses whatever filter each branch carries (it does NOT assume
/// "historic"): Serra Paragon's spell branch carries "mana value 3 or less",
/// proving the filter axis is general. When both branches resolve to the same
/// filter (The Eighth Doctor: both "historic permanent"), the union collapses
/// to that single filter; otherwise it emits `TargetFilter::Or`.
///
/// A trailing "If you do, it gains \"…\"" rider rides the permission as
/// `enters_modifications` (CR 611.3d + CR 400.7b); see
/// [`parse_graveyard_gains_rider`]. Any other trailing text declines the whole
/// permission, so coverage never reports support while dropping rules text.
fn try_parse_disjunctive_graveyard_cast_permission(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // CR 601.2a: Frequency prefix. Only the once-per-turn lead is a real printed
    // shape for this disjunctive form today; accept both the canonical wording
    // and the shorter "once each turn" synonym via the file-wide `or_else` chain.
    // CR 102.1 + CR 601.3: "during each of your turns" restricts the grant to
    // its controller's turns; "once each turn" does not name whose turn.
    let (rest, your_turn_only) = nom_tag_lower(
        lower,
        lower,
        "once during each of your turns, you may play ",
    )
    .map(|rest| (rest, true))
    .or_else(|| {
        nom_tag_lower(lower, lower, "once each turn, you may play ").map(|rest| (rest, false))
    })?;
    // CR 611.3d: peel the "If you do, …" rider before the disjunction split, so
    // the quoted ability's text can't be mistaken for a branch.
    let (rest, enters_modifications) = match nom_primitives::split_once_on(rest, "if you do, ") {
        Ok((_, (before, after))) => {
            // The quoted body keeps its printed case.
            let rider = text.get(lower.len() - after.len()..)?;
            (before, parse_graveyard_gains_rider(rider)?)
        }
        Err(_) => (rest, Default::default()),
    };

    // CR 305.1 + CR 601.2a: The disjunction connector " or cast " splits the
    // land-play branch from the spell-cast branch. `split_once_on` is the
    // structural "everything up to delimiter" combinator.
    let (land_branch, spell_branch) = nom_primitives::split_once_on(rest, " or cast ")
        .ok()
        .map(|(_, pair)| pair)?;

    // The spell branch must end with the source-zone anchor. Strip a per-branch
    // " from your graveyard" if present (Serra form); otherwise the tail-zone
    // anchor (Eighth form) lives on the spell branch alone. The pool-anchor form
    // ("from among cards in your graveyard that were put there from your library
    // this turn" — Kagha, Shadow Archdruid) also yields the provenance
    // properties that narrow the pool.
    let (spell_branch, spell_trailing, spell_props) = split_graveyard_only_anchor(spell_branch)?;
    // A branch remainder carrying rules-bearing text would be
    // discarded here (this helper keeps no rider machinery, unlike the direct
    // caller), so refuse rather than drop it.
    if !is_punctuation_only(spell_trailing) {
        return None;
    }
    let spell_branch = spell_branch.trim();

    // The land branch optionally carries its own zone anchor (Serra form); strip
    // it when present so the bare filter phrase reaches the filter parser. A
    // branch with NO anchor keeps its text unchanged; a branch whose anchor
    // carries an unmodeled qualifier declines the whole permission rather than
    // dropping it.
    let (land_branch, land_props, land_states_its_own_anchor) =
        match split_graveyard_only_anchor(land_branch) {
            Some((before, trailing, props)) => {
                if !is_punctuation_only(trailing) {
                    return None;
                }
                (before.trim(), props, true)
            }
            None if branch_states_a_graveyard_anchor(land_branch) => return None,
            None => (land_branch, Vec::new(), false),
        };

    let land_filter = parse_graveyard_branch_filter(land_branch)?;
    let spell_filter = parse_graveyard_branch_filter(spell_branch)?;

    // A qualifier printed on ONE branch scopes THAT branch. ANDing
    // both branches' qualifiers onto the union would require a card satisfying
    // either printed alternative to satisfy BOTH — narrower than the card.
    //
    // The one case where the spell branch's qualifier legitimately governs the
    // land branch too is when the land branch states no anchor of its own, i.e.
    // the pool phrase is the shared trailing complement of both verbs: Kagha's
    // "you may play a land or cast a permanent spell from among cards in your
    // graveyard that were put there from your library this turn" reads with the
    // pool qualifying the whole disjunction, not the cast half alone.
    let land_props = if land_states_its_own_anchor {
        land_props
    } else {
        spell_props.clone()
    };
    let land_filter = inject_filter_props(land_filter, land_props);
    let spell_filter = inject_filter_props(spell_filter, spell_props);

    // CR 700.6: a land is itself a permanent, so when both branches resolve to
    // the same typed filter (historic land ⊆ historic permanent), collapse the
    // union to that single filter rather than emitting a redundant `Or`.
    // Compared AFTER each branch's qualifier is attached — collapsing first
    // would fuse two branches that differ only in their pool.
    let affected = if land_filter == spell_filter {
        land_filter
    } else {
        TargetFilter::Or {
            filters: vec![land_filter, spell_filter],
        }
    };

    let def = StaticDefinition::new(StaticMode::GraveyardCastPermission {
        frequency: CastFrequency::OncePerTurn,
        // CR 305.1: `Play` covers both the land-play and spell-cast branches.
        play_mode: CardPlayMode::Play,
        // Stack-exit redirect is wrong for the granted leave-battlefield
        // rider (see doc comment); leave it unset.
        graveyard_destination_replacement: None,
        extra_cost: None,
        enters_with_counter: None,
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        required_cast_keyword: None,
        pool: GraveyardPermissionPool::OwnGraveyard,
        cast_limit: PermissionCastLimit::Unlimited,
        mana_spend_permission: None,
        enters_modifications,
    })
    .affected(affected)
    .description(text.to_string());
    Some(if your_turn_only {
        def.condition(StaticCondition::DuringYourTurn)
    } else {
        def
    })
}

/// CR 305.1 + CR 601.2a + CR 114.4: Parse unlimited combined graveyard
/// permission — "You may play <land-filter> and cast <spell-filter> from your
/// graveyard." — using the shared branch-filter grammar and rejecting any
/// trailing rules-bearing suffix.
fn try_parse_unlimited_combined_graveyard_permission(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    let rest = nom_tag_lower(lower, lower, "you may play ")?;
    let (land_branch, spell_branch) = nom_primitives::split_once_on(rest, " and cast ")
        .ok()
        .map(|(_, pair)| pair)?;
    let (spell_branch, after_graveyard) =
        nom_primitives::split_once_on(spell_branch, " from your graveyard")
            .ok()
            .map(|(_, pair)| pair)?;
    if !after_graveyard.trim().trim_start_matches('.').is_empty() {
        return None;
    }
    let land_filter = parse_graveyard_branch_filter(land_branch.trim())?;
    let spell_filter = parse_graveyard_branch_filter(spell_branch.trim())?;
    let affected = if land_filter == spell_filter {
        land_filter
    } else {
        TargetFilter::Or {
            filters: vec![land_filter, spell_filter],
        }
    };
    Some(
        StaticDefinition::new(StaticMode::GraveyardCastPermission {
            frequency: CastFrequency::Unlimited,
            play_mode: CardPlayMode::Play,
            graveyard_destination_replacement: None,
            extra_cost: None,
            enters_with_counter: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            required_cast_keyword: None,
            pool: GraveyardPermissionPool::OwnGraveyard,
            cast_limit: PermissionCastLimit::Unlimited,
            mana_spend_permission: None,
            enters_modifications: Default::default(),
        })
        .affected(affected)
        .description(text.to_string()),
    )
}

/// CR 601.2a: true when a disjunctive branch names a graveyard source zone at
/// all, in either anchor form. Distinguishes "this branch carries no anchor"
/// (Kagha's bare "a land") from "this branch carries an anchor whose qualifier
/// is unmodeled" — the second must decline the permission, the first must not.
fn branch_states_a_graveyard_anchor(branch: &str) -> bool {
    nom_primitives::scan_contains(branch, " from your graveyard")
        || nom_primitives::scan_contains(branch, GRAVEYARD_POOL_ANCHOR)
}

/// Returns true when a disjunctive play/cast branch resolved to a concrete
/// typed object filter rather than a broad parser fallback or contextual
/// reference.
fn usable_disjunctive_permission_filter(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => !tf.type_filters.is_empty() || !tf.properties.is_empty(),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            !filters.is_empty() && filters.iter().all(usable_disjunctive_permission_filter)
        }
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Not { .. }
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — not a static
        // restriction recipient this classifier looks for.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => false,
    }
}

/// Strip the leading article and trailing " spell"/" spells" from a single
/// disjunctive-permission branch, then resolve it through
/// `parse_graveyard_permission_filter`. Mirrors the cleanup the single-verb
/// graveyard parser performs, so both paths share one filter grammar. Returns
/// `None` if the branch does not resolve to a usable typed filter.
fn parse_graveyard_branch_filter(branch: &str) -> Option<TargetFilter> {
    let branch = branch.trim();
    // Strip the leading article ("a "/"an ").
    let branch = nom_tag_lower(branch, branch, "a ")
        .or_else(|| nom_tag_lower(branch, branch, "an "))
        .unwrap_or(branch);

    // Drop " spell"/" spells" so `parse_type_phrase_folding` sees the bare type word;
    // "land"/"lands" is already a valid type phrase and needs no stripping.
    let cleaned: Cow<str> = if nom_primitives::scan_contains(branch, "spells") {
        Cow::Owned(branch.replacen(" spells", "", 1))
    } else if nom_primitives::scan_contains(branch, "spell") {
        Cow::Owned(branch.replacen(" spell", "", 1))
    } else {
        Cow::Borrowed(branch)
    };

    // CR 700.6: "historic spells" lowers to the Historic property on spell
    // cards; suffix stripping leaves the bare adjective, so expand to the card
    // phrase the type parser expects.
    let cleaned: Cow<str> = if cleaned == "historic" {
        Cow::Borrowed("historic card")
    } else {
        cleaned
    };

    let (filter, _self_ref) = parse_graveyard_permission_filter(&cleaned);
    // Reject the unparseable fallbacks so a branch we cannot model declines the
    // whole disjunctive parse rather than silently admitting everything.
    if usable_disjunctive_permission_filter(&filter) {
        Some(filter)
    } else {
        None
    }
}

/// CR 122.2 + CR 113.6b: Parse the counter-persistence static — "Counters
/// remain on ~ as it moves to any zone other than [zone list]." Overrides the
/// default CR 122.2 rule that counters cease to exist on a zone change, except
/// for moves into the excluded destination zones.
///
/// Class members (verbatim): Me, the Immortal and Skullbriar, the Walking
/// Grave, both "... other than a player's hand or library" →
/// `excluded_zones = [Hand, Library]`. The zone-list tail is parsed by a
/// combinator (`alt`) so additional "other than [zones]" exclusion sets slot
/// in without a new variant.
///
/// Anchors on the self-reference glyph `~` (the card name is normalized to `~`
/// upstream), so the parser is name-agnostic and covers the whole class.
pub(crate) fn try_parse_counters_persist_across_zones(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // "counters remain on ~ as it moves to any zone other than " <zone-list>
    let rest = nom_tag_lower(
        lower,
        lower,
        "counters remain on ~ as it moves to any zone other than ",
    )?;
    // allow-noncombinator: trailing-period/whitespace cleanup on the tokenized
    // tail before the zone-list combinator runs (matches the file-wide idiom at
    // lines 84/264/304/360); the actual parsing dispatch is the `alt` below.
    let rest = rest.trim_end_matches('.').trim();
    // Zone-list combinator: the only shipping exclusion set is "a player's hand
    // or library". Expressed as an `alt` so future exclusion phrasings are
    // added as sibling arms rather than string-equality checks.
    let excluded_zones = parse_excluded_zone_list(rest)?;
    Some(
        StaticDefinition::new(StaticMode::CountersPersistAcrossZones { excluded_zones })
            // CR 122.2: the persistence applies to this object's own counters.
            .affected(TargetFilter::SelfRef)
            // CR 113.6b: per Me's ruling the ability is read from the zone the
            // object is moving FROM; it must function in every zone the object
            // can carry counters out of, so it is active in all zones.
            .active_zones(vec![
                Zone::Battlefield,
                Zone::Graveyard,
                Zone::Exile,
                Zone::Command,
                Zone::Stack,
            ])
            .description(text.to_string()),
    )
}

/// CR 122.2: Parse the "any zone other than [zones]" exclusion list into the
/// typed destination-zone set whose moves still clear counters. Combinator-only
/// (no `contains` dispatch); add sibling `alt` arms for new exclusion phrasings.
fn parse_excluded_zone_list(rest: &str) -> Option<Vec<Zone>> {
    let res: nom::IResult<&str, Vec<Zone>, OracleError<'_>> = value(
        vec![Zone::Hand, Zone::Library],
        alt((
            tag::<_, _, OracleError<'_>>("a player's hand or library"),
            tag::<_, _, OracleError<'_>>("a player's library or hand"),
        )),
    )
    .parse(rest);
    res.ok()
        .and_then(|(remainder, zones)| remainder.trim().is_empty().then_some(zones))
}

/// CR 601.2a + CR 113.6b + CR 118.9: Parse the Maralen-class exile cast
/// permission line: "Once each turn, you may cast [filter] from among cards
/// exiled with ~ this turn [without paying its mana cost]." Mirrors
/// `try_parse_graveyard_cast_permission` for the exile-pool sibling.
///
/// Accepted shapes:
/// - "once each turn, you may cast a spell with mana value less than or equal
///   to <quantity_ref> from among cards exiled with ~ this turn without paying
///   its mana cost." (Maralen, Fae Ascendant → `OncePerTurn`, `ThisTurn`)
/// - The longer "once during each of your turns, you may cast …" synonym.
/// - Unlimited shape "you may cast <filter> from among cards you own exiled with
///   ~[.] [If you cast a spell this way, that <permanent> enters with a
///   [counter] counter on it.]" (Intrepid Paleontologist → `Unlimited`,
///   `Persistent`, owner=You constraint, finality `enters_with_counter`).
///
/// Returns `None` for shapes outside this class (graveyard/top-of-library/hand
/// permissions all anchor on different phrases earlier in the dispatch chain).
pub(crate) fn try_parse_exile_cast_permission(text: &str, lower: &str) -> Option<StaticDefinition> {
    let (lower, timing) = nom_tag_lower(lower, lower, "during your turn, ")
        .map_or((lower, ExileCastTiming::AnyTime), |rest| {
            (rest, ExileCastTiming::YourTurnOnly)
        });
    // CR 601.2a: Frequency prefix. Both "once each turn" (Maralen) and the
    // longer "once during each of your turns" synonym map to `OncePerTurn`; the
    // bare "you may cast" lead (Intrepid Paleontologist) has no per-turn cap →
    // `Unlimited`. The bare branch is safe: the mandatory " from among cards
    // [you own ]exiled with " anchor below gates it to this exile-pool class, so
    // a "you may cast … from your graveyard/hand" line still declines here.
    let (rest, frequency) = if let Some(rest) =
        nom_tag_lower(lower, lower, "once each turn, you may cast ").or_else(|| {
            nom_tag_lower(
                lower,
                lower,
                "once during each of your turns, you may cast ",
            )
        }) {
        (rest, CastFrequency::OncePerTurn)
    } else {
        // Bare "you may cast" lead (Intrepid Paleontologist) → Unlimited.
        let rest = nom_tag_lower(lower, lower, "you may cast ")?;
        (rest, CastFrequency::Unlimited)
    };

    // Strip the leading article — `parse_type_phrase_folding` expects the bare noun.
    let rest = nom_tag_lower(rest, rest, "a ")
        .or_else(|| nom_tag_lower(rest, rest, "an "))
        .unwrap_or(rest);

    // CR 113.6b: Anchor on " from among cards [you own ]exiled with " — the
    // class-defining phrase. Anything before is the affected filter; anything
    // after is the source self-reference plus optional finality / alt-cost /
    // "this turn" markers. CR 108.3: the "you own" ownership infix (Intrepid
    // Paleontologist) restricts eligibility to owned cards — recorded in
    // `owned_only` and applied as a `FilterProp::Owned` constraint below.
    let (filter_text, trailing, owned_only) = if let Ok((_, (f, t))) =
        nom_primitives::split_once_on(rest, " from among cards you own exiled with ")
    {
        (f, t, true)
    } else if let Ok((_, (f, t))) =
        nom_primitives::split_once_on(rest, " from among cards exiled with ")
    {
        (f, t, false)
    } else {
        return None;
    };

    // Drop trailing " spell"/" spells" so `parse_type_phrase_folding` sees the bare
    // type. Mirrors the graveyard / top-of-library / hand sibling parsers.
    let cleaned: Cow<str> = if nom_primitives::scan_contains(filter_text, "spells") {
        Cow::Owned(filter_text.replacen(" spells", "", 1))
    } else if nom_primitives::scan_contains(filter_text, "spell") {
        Cow::Owned(filter_text.replacen(" spell", "", 1))
    } else {
        Cow::Borrowed(filter_text)
    };

    // `parse_type_phrase_folding` already composes the dynamic "with mana value …"
    // suffix through `parse_mana_value_suffix`, so Maralen's filter
    // ("spell with mana value less than or equal to the number of Elves and
    // Faeries you control") resolves through one call — no bespoke combinator
    // chain needed here.
    let (filter, remainder) = parse_type_phrase_folding(&cleaned);
    if !remainder.trim().is_empty() {
        // Strict: any unconsumed remainder is a filter shape we don't yet
        // model. Decline so the line either dispatches to the next handler or
        // surfaces as Unimplemented (which the swallow detector picks up as a
        // coverage gap rather than a misparse).
        return None;
    }

    // CR 113.6b + CR 201.5: The source reference is normalized to `~` for
    // `SELF_REF_TYPE_PHRASES` (this creature, this permanent, …) but left
    // verbatim for `SELF_REF_PARSE_ONLY_PHRASES` ("this card"). Accept either
    // form so the static covers future cards that lean on the parse-only set.
    let after_source = strip_self_reference(trailing)?;

    // CR 607.1 + CR 122.1 + CR 614.1c: peel the linked "if you cast a spell this
    // way, that <permanent> enters with a [counter] counter on it" rider off the
    // trailing text (Intrepid Paleontologist — finality) so the enters-with
    // counter rides the permission and the Persistent strict-remainder check
    // below sees the counter-free tail.
    let (after_source, enters_rider) = split_cast_this_way_enters_rider(after_source);
    let enters_with_counter = match enters_rider {
        EntersWithRider::Absent => None,
        EntersWithRider::Parsed(counter) => Some(counter),
        // CR 614.1d: `ExileCastPermission` has no enters-tapped carrier, so an
        // exile permission with that rider declines (an honest gap, not a
        // permission that silently drops the rider).
        EntersWithRider::ParsedTapped | EntersWithRider::Unmodeled => return None,
    };

    // CR 601.2f: A parsed additional cost is part of this permission.
    let (after_source, extra_cost) = parse_optional_additional_cast_cost(after_source)?;

    // CR 108.3 + CR 109.5: apply the "cards you own" ownership constraint to the
    // affected filter — the card's owner must be the permission's controller.
    let filter = if owned_only {
        inject_owner_you_filter_prop(filter)?
    } else {
        filter
    };

    // CR 113.6b: Optional "this turn" suffix selects the per-turn rolling pool
    // (Maralen). Without it the permission reads the persistent `exile_links`
    // pool (Serpent's Soul-Jar).
    let (after_this_turn, pool) =
        if let Some(rest) = nom_tag_lower(after_source, after_source, " this turn") {
            (rest, ExileCardPool::ThisTurn)
        } else {
            let tail = after_source.trim().trim_start_matches('.').trim();
            if !tail.is_empty() {
                return None;
            }
            (after_source, ExileCardPool::Persistent)
        };

    // CR 118.9a: Optional " without paying its mana cost" / "their mana costs"
    // alt-cost rider selects the `WithoutPayingManaCost` shape; absence leaves
    // the static at `PayNormalCost`. The `scan_contains` is the same idiom the
    // sibling graveyard parser uses for its trailing alt-cost detection.
    let cost = if nom_primitives::scan_contains(after_this_turn, "without paying its mana cost")
        || nom_primitives::scan_contains(after_this_turn, "without paying their mana cost")
    {
        ExileCastCost::WithoutPayingManaCost
    } else {
        ExileCastCost::PayNormalCost
    };

    Some(
        StaticDefinition::new(StaticMode::ExileCastPermission {
            frequency,
            play_mode: CardPlayMode::Cast,
            cost,
            // CR 113.6b: The "this turn" suffix scoped the pool to the per-turn
            // rolling list; this Maralen-class permission has no turn-of-use
            // restriction beyond its once-each-turn frequency.
            pool,
            timing,
            // CR 609.4b / CR 702.8a: Maralen grants no mana-spend or flash
            // concession.
            mana_spend_permission: None,
            grants_flash: false,
            extra_cost,
            // CR 122.1 + CR 614.1c: linked enters-with counter rider peeled off
            // the trailing text above (Intrepid Paleontologist — finality).
            enters_with_counter,
            // CR 406.6: "you may cast" — the source's controller is the grantee.
            grantee: ExileCastGrantee::SourceController,
        })
        .affected(filter)
        .description(text.to_string()),
    )
}

/// CR 113.6b + CR 305.1 + CR 406.6 + CR 117.1c: Parse the persistent,
/// name-anchored exile-play permission — "[During your turn, ][as long as
/// <condition>, ]you may play lands and cast spells from among cards exiled
/// with ~[.]" (The Matrix of Time), the compact "you may play cards exiled
/// with ~" wording (Evendo Brushrazer), and the "you may look at cards exiled
/// with ~, and you may play lands and cast spells from among those cards."
/// variant (the Prosper/Tibalt impulse-commander class).
///
/// Distinguished from `try_parse_exile_cast_permission` (Maralen) by:
/// - **No "this turn" pool bound** → `pool: ExileCardPool::Persistent` reads the
///   lifetime `exile_links` set rather than the per-turn rolling list.
/// - **`Unlimited` frequency** → no once-per-turn cast slot.
/// - **`play_mode: Play`** → CR 305.1: "play lands and cast spells" collapses to
///   `Play`, which covers both lands (played) and non-land cards (cast). The
///   affected filter is `Any`; the persistent pool itself is the scope.
///
/// The optional leading "during your turn, " → `timing: YourTurnOnly`
/// (CR 117.1c). The "you may look at …" preamble is purely informational
/// (CR 601.3f: the controller must be able to look at the cards to cast them;
/// for face-up impulse exile this is always satisfiable) and is consumed
/// without affecting the emitted permission.
pub(crate) fn try_parse_persistent_exile_play_permission(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // CR 611.3a: A trailing "as long as <condition>" clause gates the
    // standing permission rather than belonging to the exile-pool reference.
    // Reuse the shared body-preserving splitter so the static classifier and
    // this permission parser agree on the condition boundary.
    let text_pair = TextPair::new(text, lower);
    let trailing_split = text_pair
        .split_around(" as long as ")
        .and_then(|_| split_trailing_gate_condition_with_body(&text_pair))
        .and_then(|(body, condition_text)| {
            parse_static_condition(condition_text).map(|condition| (body, condition))
        });
    let (permission_text, trailing_condition) =
        trailing_split.map_or((text, None), |(body, condition)| (body, Some(condition)));
    let permission_lower = permission_text.to_lowercase();
    let lower = permission_lower.as_str();

    // Optional leading timing qualifier. CR 117.1c: "during your turn, " gates
    // the permission to the source controller's turn.
    let (rest, timing) = match nom_tag_lower(lower, lower, "during your turn, ") {
        Some(r) => (r, ExileCastTiming::YourTurnOnly),
        None => (lower, ExileCastTiming::AnyTime),
    };

    let (rest, leading_condition) = match strip_leading_permission_condition(rest) {
        Some((rest, condition)) => (rest, Some(condition)),
        None => (rest, None),
    };
    let condition = super::evasion::combine_conditions(leading_condition, trailing_condition);

    // Optional "you may look at cards exiled with <self>, and " preamble
    // (CR 601.3f). When present, the play clause uses the "those cards" anaphor
    // rather than re-naming the source; when absent, the play clause names the
    // source directly via "from among cards exiled with <self>".
    let after_look = strip_look_at_exiled_preamble(rest);
    let uses_anaphor = after_look.is_some();
    let rest = after_look.unwrap_or(rest);

    // CR 406.6 + CR 607.1: The permission's subject names its grantee — "you
    // may …" grants the source's controller the whole pool; "each player may …
    // cards they exiled with ~" (Uba Mask) grants every player the pool cards
    // they exiled. The look-at preamble is a "you" shape only, so its anaphoric
    // play clause stays controller-scoped.
    let (rest, grantee) = if uses_anaphor {
        (
            nom_tag_lower(rest, rest, "you may ")?,
            ExileCastGrantee::SourceController,
        )
    } else {
        parse_exile_play_grantee(rest).ok()?
    };

    // Core permission phrase. CR 305.1: "play lands and cast spells" / "play
    // cards" lower to Play mode (lands are played, non-land cards are cast).
    // CR 601.2a: the bare "cast cards exiled with ~" wording (Azula, Cunning
    // Usurper) is spell-cast only and lowers to `Cast` — lands cannot be
    // "cast", so the Cast branch never admits exiled lands.
    let (rest, play_mode) = alt((
        value(
            CardPlayMode::Play,
            tag::<_, _, OracleError<'_>>("play lands and cast spells from among "),
        ),
        value(CardPlayMode::Cast, tag("cast ")),
        value(CardPlayMode::Play, tag("play ")),
    ))
    .parse(rest)
    .ok()?;
    // The play clause either names the source ("cards [they ]exiled with
    // <self>") or refers back to the look-at preamble's set ("those cards").
    let after_clause = if uses_anaphor {
        nom_tag_lower(rest, rest, "those cards")?
    } else {
        strip_exile_play_source_reference(rest, grantee)?
    };

    // CR 406.6: An optional "this turn" bound (Uba Mask: "…exiled with ~ this
    // turn") scopes the pool to the per-turn rolling list, so cards exiled on
    // an earlier turn are no longer playable; without it the lifetime
    // `exile_links` pool applies.
    let (after_clause, pool) = match nom_tag_lower(after_clause, after_clause, " this turn") {
        Some(rest) => (rest, ExileCardPool::ThisTurn),
        None => (after_clause, ExileCardPool::Persistent),
    };

    // CR 601.3b + CR 609.4b: Optional payment/timing-concession riders that ride
    // alongside the cast permission (Azula, Cunning Usurper). Parse them in
    // order off the tail so any leftover proves an unmodeled shape.
    let (after_riders, grants_flash, mana_spend_permission) =
        strip_exile_cast_concession_riders(after_clause)?;

    // CR 118.9: Optional trailing ALTERNATIVE-cost rider sentence — "If you cast
    // a spell this way, pay life equal to its mana value rather than pay its mana
    // cost." (Valgavoth, Terror Eater). Reuses the shared
    // `try_parse_alt_cost_rider` authority (the same helper that stamps
    // `TopOfLibraryCastPermission.alt_cost`), so the recognized cost shapes stay
    // in lockstep with the top-of-library Bolas's Citadel class. When present the
    // rider IS the only permitted remainder.
    let tail = after_riders.trim_start();
    // allow-noncombinator: punctuation cleanup (drop the sentence terminator) on a pre-tokenized chunk, not parsing dispatch.
    let tail = tail.strip_prefix('.').unwrap_or(tail).trim_start(); // allow-noncombinator: punctuation cleanup on a pre-tokenized chunk, not parsing dispatch.

    let extra_cost = if tail.is_empty() {
        None
    } else {
        // CR 113.6b: A non-empty tail must be the recognized alt-cost rider; an
        // unmodeled remainder declines so it surfaces as a coverage gap rather
        // than a silent misparse.
        let cost = super::oracle_effect::try_parse_alt_cost_rider(tail)?;
        Some(CastExtraCost {
            cost,
            mode: CastCostMode::Alternative,
        })
    };

    let mut definition = StaticDefinition::new(StaticMode::ExileCastPermission {
        // CR 601.2a: No once-per-turn cap on this class.
        frequency: CastFrequency::Unlimited,
        // CR 305.1 / CR 601.2a: `Play` covers lands + non-land cards; `Cast`
        // covers spells only, set by the "you may cast" wording.
        play_mode,
        // CR 305.1 / CR 601.3: Cards are played/cast at their normal cost.
        cost: ExileCastCost::PayNormalCost,
        // CR 406.6: Lifetime per-source exile-link pool, or the per-turn list
        // when the reference is bounded by "this turn".
        pool,
        timing,
        mana_spend_permission,
        grants_flash,
        // CR 118.9: Valgavoth's alternative pay-life cost (or None).
        extra_cost,
        // CR 122.1: no printed persistent exile-PLAY permission (The Matrix of
        // Time, Prosper/Tibalt, Azula, Valgavoth) carries an enters-with counter
        // rider — those riders appear only on the Cast-mode Maralen/Intrepid
        // class. Left `None`; the shared recognizer would slot here if such a
        // card ships.
        enters_with_counter: None,
        grantee,
    })
    // CR 305.1: The permission applies to every card in the source's exile
    // pool; the pool itself is the scope, so no type/MV constraint.
    .affected(TargetFilter::Any)
    .description(text.to_string());
    if let Some(condition) = condition {
        definition = definition.condition(condition);
    }

    Some(definition)
}

/// CR 406.2 + CR 122.1 + CR 611.3a: Parse the counter-linked exile-play
/// permission — "[During your turn, ]you may play|cast cards you don't own with
/// stash counters on them from exile[, and mana of any type can be spent to
/// cast those spells]" (Tinybones, Bauble Burglar). Lowers to
/// `ExileCastPermission { pool: CounterLinked }`: the affected filter's
/// `Counters` prop doubles as the pool key (kept on the filter — pool and
/// affected gates agree), so the permission covers exactly the exiled cards
/// carrying that counter, whoever put it there.
///
/// Distinguished from `try_parse_persistent_exile_play_permission` by the
/// counter-keyed pool (no "exiled with ~" source anchor); from Evelyn's
/// collection line by the absence of both the "once each turn, " prefix and
/// the "if it was exiled by an ability you controlled" provenance clause —
/// this grammar deliberately parses NEITHER, so a provenance-gated printing
/// declines honestly instead of widening to the source-agnostic pool. Every
/// unrecognized remainder declines to `None` (fail-closed into an honest
/// `Unimplemented` gap, never a widened permission).
pub(crate) fn try_parse_counter_linked_exile_play_permission(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // Optional leading timing qualifier. CR 604.1 + CR 611.3a: "during your
    // turn, " gates the permission to the source controller's turn.
    let (rest, timing) = match nom_tag_lower(lower, lower, "during your turn, ") {
        Some(r) => (r, ExileCastTiming::YourTurnOnly),
        None => (lower, ExileCastTiming::AnyTime),
    };

    // CR 406.6 + CR 607.1: the counter class is a "you" shape only — the
    // source's controller is the grantee. No "each player" evidence exists, so
    // that subject declines.
    let rest = nom_tag_lower(rest, rest, "you may ")?;

    // Core permission phrase. CR 305.1: "play" lowers to Play mode (lands are
    // played, non-land cards are cast). CR 601.2a: "cast" lowers to Cast —
    // spell-cast only. No "play lands and cast spells" long form: no printed
    // counter-keyed permission uses it.
    let (rest, play_mode) = alt((
        value(CardPlayMode::Play, tag::<_, _, OracleError<'_>>("play ")),
        value(CardPlayMode::Cast, tag("cast ")),
    ))
    .parse(rest)
    .ok()?;

    // CR 406.2: split the affected filter text from the zone anchor riders.
    let (_, (filter_text, trailing)) = nom_primitives::split_once_on(rest, " from exile").ok()?;

    // CR 108.3 + CR 109.5 + CR 122.1: one call builds the complete affected
    // filter — "cards you don't own with stash counters on them" lowers to
    // `Typed{Card, [Not(Owned{You}), Counters{stash}]}`. A non-blank remainder
    // proves an unmodeled filter shape and declines.
    let (filter, rem) = parse_type_phrase_folding(filter_text);
    if !rem.trim().is_empty() {
        return None;
    }

    // CR 122.1: the pool key — the filter must be `Typed` carrying exactly one
    // `Counters` prop, whose matcher scopes the pool. No counter prop means no
    // pool key, so the permission declines. The `Any` matcher ("a counter on
    // it") is accepted through the same code path.
    let TargetFilter::Typed(typed) = &filter else {
        return None;
    };
    let mut counter_props = typed.properties.iter().filter_map(|prop| match prop {
        FilterProp::Counters { counters, .. } => Some(counters),
        // Every other prop carries no pool key. Exhaustive by construction —
        // a new `FilterProp` variant fails to compile here rather than
        // silently reading as "some other prop" (mirrors
        // `FilterProp::references_tracked_set`). Grouped as there.
        // Combat / status.
        FilterProp::Attacking { .. }
        | FilterProp::Blocking
        | FilterProp::BlockingSource
        | FilterProp::CombatRelation { .. }
        | FilterProp::BlockStatus { .. }
        | FilterProp::AttackingAlone
        | FilterProp::BlockingAlone
        | FilterProp::Tapped
        | FilterProp::Untapped
        | FilterProp::IsSaddled
        | FilterProp::SaddledSource
        | FilterProp::CrewedThisTurn { .. }
        | FilterProp::ConvokedSource
        | FilterProp::ProtectorMatches { .. }
        | FilterProp::HasHasteOrControlledSinceTurnBegan
        | FilterProp::Suspected
        | FilterProp::Renowned
        | FilterProp::Goaded
        | FilterProp::Prepared
        | FilterProp::FaceDown
        | FilterProp::Transformed
        // Keywords / abilities.
        | FilterProp::WithKeyword { .. }
        | FilterProp::HasKeywordKind { .. }
        | FilterProp::WithoutKeyword { .. }
        | FilterProp::WithoutKeywordKind { .. }
        | FilterProp::HasManaAbility
        | FilterProp::HasNoAbilities
        // Mana / value.
        | FilterProp::Cmc { .. }
        | FilterProp::ManaValueParity { .. }
        | FilterProp::ManaCostIn { .. }
        | FilterProp::PtComparison { .. }
        | FilterProp::PowerGTSource
        | FilterProp::ColorCount { .. }
        | FilterProp::CardTypeCount { .. }
        | FilterProp::ManaSymbolCount { .. }
        | FilterProp::ToughnessGTPower
        | FilterProp::PowerExceedsBase
        | FilterProp::HasXInManaCost
        | FilterProp::HasXInActivationCost
        // Attachment.
        | FilterProp::CanEnchant { .. }
        | FilterProp::EnchantedBy
        | FilterProp::EquippedBy
        | FilterProp::AttachedTo { .. }
        | FilterProp::HasAttachment { .. }
        | FilterProp::HasAnyAttachmentOf { .. }
        // Identity / comparison.
        | FilterProp::Token
        | FilterProp::NonToken
        | FilterProp::RepresentedByCard
        | FilterProp::ControllerChoseLabel { .. }
        | FilterProp::TopmostInGraveyard { .. }
        | FilterProp::ControllerMatches { .. }
        | FilterProp::Owned { .. }
        | FilterProp::Another
        | FilterProp::Unpaired
        | FilterProp::OtherThanEarlierTargets
        | FilterProp::OtherThanTriggerObject
        | FilterProp::HasColor { .. }
        | FilterProp::HasSupertype { .. }
        | FilterProp::IsChosenCreatureType { .. }
        | FilterProp::MostPrevalentCreatureTypeIn { .. }
        | FilterProp::IsChosenColor { .. }
        | FilterProp::IsChosenCardType
        | FilterProp::MatchesLastChosenCardPredicate
        | FilterProp::NotColor { .. }
        | FilterProp::NotSupertype { .. }
        | FilterProp::AnyOf { .. }
        | FilterProp::Not { .. }
        | FilterProp::InTrackedSet { .. }
        | FilterProp::Historic
        | FilterProp::NotHistoric
        | FilterProp::DifferentNameFrom { .. }
        | FilterProp::DistinctFrom { .. }
        | FilterProp::SharesQuality { .. }
        | FilterProp::Named { .. }
        | FilterProp::SameName
        | FilterProp::SameNameAsParentTarget
        | FilterProp::SameNameAsExiledBySource
        | FilterProp::NameMatchesAnyPermanent { .. }
        | FilterProp::IsCommander
        | FilterProp::SharesCreatureTypeWithCommander
        // Zone / history.
        | FilterProp::WasPlayed
        | FilterProp::CastFromZone { .. }
        | FilterProp::CastThisTurn { .. }
        | FilterProp::InZone { .. }
        | FilterProp::InAnyZone { .. }
        | FilterProp::WasDealtDamageThisTurn
        | FilterProp::DealtDamageThisTurn { .. }
        | FilterProp::EnteredThisTurn
        | FilterProp::ControlledContinuouslySinceTurnBegan
        | FilterProp::ZoneChangedThisTurn { .. }
        | FilterProp::AttackedThisTurn { .. }
        | FilterProp::BlockedThisTurn
        | FilterProp::FoughtThisTurn
        | FilterProp::HadToAttackThisCombat
        | FilterProp::AttackedOrBlockedThisTurn
        | FilterProp::WasKicked
        // Counter-adjacent near-misses: neither keys the pool. `Modified`
        // (CR 700.9) is a three-leg disjunction (counters OR equipped OR
        // enchanted) — its counters leg alone is insufficient to scope a
        // counter-keyed pool. `CountersPutOnThisTurn` carries a `CounterMatch`
        // but describes a historical action (CR 122.6: counters put on the
        // object this turn), not current counters — the object stays matched
        // even after those counters are removed.
        | FilterProp::Modified
        | FilterProp::CountersPutOnThisTurn { .. }
        // Misc.
        | FilterProp::Foretold
        | FilterProp::HasAdventure
        | FilterProp::HasSingleTarget
        | FilterProp::Modal
        | FilterProp::PrepareSpell
        | FilterProp::TargetsOnly { .. }
        | FilterProp::Targets { .. }
        | FilterProp::CastWithManaFrom { .. }
        | FilterProp::CouldBeTargetedByTriggeringSpell
        | FilterProp::Other { .. } => None,
    });
    let matcher = counter_props.next()?.clone();
    if counter_props.next().is_some() {
        return None;
    }

    // CR 601.3b + CR 609.4b: optional payment/timing-concession riders riding
    // alongside the permission (Tinybones's any-TYPE spend rider, joined by
    // ", and "). Parsed in order off the tail so any leftover proves an
    // unmodeled shape.
    let (after_riders, grants_flash, mana_spend_permission) =
        strip_exile_cast_concession_riders(trailing)?;

    // CR 118.9: Optional trailing ALTERNATIVE-cost rider sentence (mirrors the
    // persistent handler: empty-or-recognized, else decline).
    let tail = after_riders.trim_start();
    // allow-noncombinator: punctuation cleanup (drop the sentence terminator) on a pre-tokenized chunk, not parsing dispatch.
    let tail = tail.strip_prefix('.').unwrap_or(tail).trim_start(); // allow-noncombinator: punctuation cleanup on a pre-tokenized chunk, not parsing dispatch.
    let extra_cost = if tail.is_empty() {
        None
    } else {
        // CR 113.6b: A non-empty tail must be the recognized alt-cost rider; an
        // unmodeled remainder declines so it surfaces as a coverage gap rather
        // than a silent misparse.
        let cost = super::oracle_effect::try_parse_alt_cost_rider(tail)?;
        Some(CastExtraCost {
            cost,
            mode: CastCostMode::Alternative,
        })
    };

    Some(
        StaticDefinition::new(StaticMode::ExileCastPermission {
            // CR 601.2a: No once-per-turn cap on this class. Deliberately NO
            // "once each turn, " prefix: Evelyn's once-per-turn shape carries
            // a provenance clause this grammar must never swallow.
            frequency: CastFrequency::Unlimited,
            play_mode,
            // CR 305.1 / CR 601.3: Cards are played/cast at their normal cost.
            cost: ExileCastCost::PayNormalCost,
            // CR 406.2 + CR 611.3a: the counter-keyed, source-agnostic pool.
            pool: ExileCardPool::CounterLinked { matcher },
            timing,
            mana_spend_permission,
            grants_flash,
            extra_cost,
            // CR 122.1: no printed counter-linked permission carries an
            // enters-with counter rider. Left `None`.
            enters_with_counter: None,
            // CR 406.6: "you may …" — the source's controller is the grantee.
            grantee: ExileCastGrantee::SourceController,
        })
        // The full filter — including the `Counters` prop — is kept, so the
        // pool and affected gates agree; no filter surgery.
        .affected(filter)
        .description(text.to_string()),
    )
}

/// CR 601.3b + CR 609.4b: Strip the optional flash-grant and mana-spend
/// concession riders that follow the core exile-cast clause (Azula, Cunning
/// Usurper: "… and you may cast them as though they had flash. Mana of any type
/// can be spent to cast those spells."; Tibalt's emblem / Rogue Class: "…, and
/// you may spend mana as though it were mana of any color to cast those
/// spells."). The mana rider comes from the shared rider grammar
/// (`oracle_effect::parse_mana_spend_rider`). Returns the remainder plus the
/// parsed `(grants_flash, mana_spend_permission)` pair. Each rider is optional
/// and recognized independently so future cards mixing only one of the two
/// still parse. Riders not present leave the defaults `(false, None)`. `None`
/// means a recognized single-kind rider: it has no `ManaSpendPermission` shape,
/// so the whole permission declines.
fn strip_exile_cast_concession_riders(
    input: &str,
) -> Option<(
    &str,
    bool,
    Option<crate::types::ability::ManaSpendPermission>,
)> {
    let mut rest = input.trim_start();
    let mut grants_flash = false;
    let mut mana_spend_permission = None;

    // CR 601.3b: "[and] you may cast them as though they had flash[.]"
    // Optional leading "and "/". " connective consumed via the file-wide
    // nom-tag idiom so the rider may follow either the period or the conjunction.
    if let Some(after) = nom_tag_lower(rest, rest, "and you may cast them as though they had flash")
        .or_else(|| nom_tag_lower(rest, rest, "you may cast them as though they had flash"))
    {
        grants_flash = true;
        let trimmed = after.trim_start();
        // allow-noncombinator: punctuation cleanup (drop the sentence terminator) between riders on a pre-tokenized chunk, not parsing dispatch.
        rest = trimmed.strip_prefix('.').unwrap_or(trimmed).trim_start(); // allow-noncombinator: punctuation cleanup between riders, not parsing dispatch.
    }

    // CR 609.4b + CR 118.14: the any-color / any-type spend rider is the
    // shared rider grammar (`parse_mana_spend_rider`), joined by an optional
    // ", and " / "and " connective (Tibalt's emblem, Rogue Class: "…exiled
    // with ~, and you may spend mana as though it were mana of any color to
    // cast those spells"; Azula: "Mana of any type can be spent to cast those
    // spells"). A single-kind rider has no `ManaSpendPermission` shape, so the
    // whole permission declines rather than widen to every mana.
    match preceded(
        opt(alt((tag::<_, _, OracleError<'_>>(", and "), tag("and ")))),
        super::oracle_effect::parse_mana_spend_rider,
    )
    .parse(rest)
    {
        Ok((after, super::oracle_effect::ManaSpendRider::Concession(permission))) => {
            mana_spend_permission = Some(permission);
            rest = after;
        }
        Ok((_, super::oracle_effect::ManaSpendRider::SingleKind)) => return None,
        Err(_) => {}
    }

    Some((rest, grants_flash, mana_spend_permission))
}

fn strip_leading_permission_condition(input: &str) -> Option<(&str, StaticCondition)> {
    let (rest, condition) = nom_condition::parse_condition(input).ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(", ").parse(rest).ok()?;
    Some((rest, condition))
}

fn strip_exile_play_source_reference(rest: &str, grantee: ExileCastGrantee) -> Option<&str> {
    let after_anchor = match grantee {
        ExileCastGrantee::SourceController => {
            // CR 607.2a: "the exiled card[s]" names the same linked pool as
            // "cards exiled with [this object]" (Null Summoner), so it needs no
            // self-reference after it.
            if let Some(after) = nom_tag_lower(rest, rest, "the exiled cards")
                .or_else(|| nom_tag_lower(rest, rest, "the exiled card"))
            {
                return Some(after);
            }
            nom_tag_lower(rest, rest, "cards exiled with ")
                .or_else(|| nom_tag_lower(rest, rest, "the cards exiled with "))?
        }
        // CR 406.6: "cards they exiled with <self>" — the per-player share of
        // the source's pool, bound to the "each player" subject.
        ExileCastGrantee::EachPlayerOwnExiles => {
            nom_tag_lower(rest, rest, "cards they exiled with ")?
        }
    };
    strip_self_reference(after_anchor)
}

/// CR 406.6 + CR 607.1: Parse the grantee subject of an exile-play permission:
/// "you may " → the source's controller; "each player may " → every player,
/// each for the cards they exiled (Uba Mask).
fn parse_exile_play_grantee(input: &str) -> OracleResult<'_, ExileCastGrantee> {
    alt((
        value(ExileCastGrantee::SourceController, tag("you may ")),
        value(
            ExileCastGrantee::EachPlayerOwnExiles,
            tag("each player may "),
        ),
    ))
    .parse(input)
}

/// CR 601.3f + CR 113.6b: Strip the "you may look at cards exiled with
/// <self>, and " informational preamble. Returns the remainder after the
/// conjunction when present, else `None`.
fn strip_look_at_exiled_preamble(lower: &str) -> Option<&str> {
    let rest = std::iter::once("you may look at cards exiled with ")
        .chain(std::iter::once("you may look at the cards exiled with "))
        .find_map(|prefix| nom_tag_lower(lower, lower, prefix))?;
    let rest = strip_self_reference(rest)?;
    nom_tag_lower(rest, rest, ", and ")
}

/// CR 113.6b + CR 201.5: Strip a self-reference token (`~` normalized name, or
/// any `SELF_REF_PARSE_ONLY_PHRASES` spelling like "this card") from the front.
fn strip_self_reference(lower: &str) -> Option<&str> {
    std::iter::once("~")
        .chain(SELF_REF_PARSE_ONLY_PHRASES.iter().copied())
        .chain([
            "this artifact",
            "this permanent",
            "this creature",
            "this equipment",
            "this land",
            "it",
        ])
        .find_map(|phrase| nom_tag_lower(lower, lower, phrase))
}

fn parse_activation_spend_prefix(input: &str) -> OracleResult<'_, Option<ManaType>> {
    let (input, concession) = preceded(
        opt(tag("you may ")),
        super::oracle_effect::parse_typed_mana_spend_concession,
    )
    .parse(input)?;
    if concession.permission != crate::types::ability::ManaSpendPermission::AnyColor {
        return Err(crate::parser::oracle_nom::error::oracle_err(input));
    }
    let (input, _) = tag(" to ").parse(input)?;
    Ok((input, concession.input_type))
}

pub(crate) fn is_activation_spend_static(lower: &str) -> bool {
    preceded(
        parse_activation_spend_prefix,
        alt((
            tag("activate abilities of "),
            tag("pay the activation costs of "),
        )),
    )
    .parse(lower)
    .is_ok()
}

/// CR 609.4b: Parse the activation-source-filtered any-color-mana spend static —
/// "You may spend mana as though it were mana of any color to activate abilities
/// of <subject>." or "... to pay the activation costs of <subject>'s abilities."
/// (Agatha's Soul Cauldron / Joiner Adept / Manascape Refractor). Lowers to
/// `StaticMode::SpendManaAsAnyColor { spell_filter: None,
/// activation_source_filter: Some(filter) }`, scoping the any-color concession to
/// activated abilities whose source permanent matches the subject filter (CR
/// 609.4b: the concession changes only how a cost is paid, never the cost).
///
/// The unfiltered board-wide form ("you may spend mana as though it were mana of
/// any color", Chromatic Orrery) and the spell-class-filtered form ("to cast
/// creature spells", Vizier) are handled separately and must not be swallowed
/// here — this handler requires an explicit activation-source scope.
pub(crate) fn try_parse_spend_any_color_to_activate_abilities(
    text: &str,
    tp: &TextPair<'_>,
) -> Option<StaticDefinition> {
    let (input_type, remaining) =
        nom_on_lower(tp.original, tp.lower, parse_activation_spend_prefix)?;
    let rest = TextPair::new(remaining, &tp.lower[tp.lower.len() - remaining.len()..]);

    let subject = nom_tag_tp(&rest, "activate abilities of ").or_else(|| {
        nom_tag_tp(&rest, "pay the activation costs of ")?
            .trim_end()
            .trim_end_matches('.')
            .strip_suffix("'s abilities") // allow-noncombinator: strips the possessive qualifier after the fixed activation-cost prefix.
    })?;
    let subject = subject.trim_end().trim_end_matches('.');
    let activation_source_filter = if strip_self_reference(subject.lower).is_some_and(str::is_empty)
    {
        TargetFilter::SelfRef
    } else {
        parse_continuous_subject_filter(subject.original)?
    };

    Some(
        StaticDefinition::new(StaticMode::SpendManaAsAnyColor {
            spell_filter: None,
            activation_source_filter: Some(activation_source_filter),
            input_type,
            concession: crate::types::ability::ManaSpendPermission::AnyColor,
        })
        .affected(TargetFilter::Player)
        .description(text.to_string()),
    )
}

/// CR 609.4b: Parse the spell-class-filtered any-type-mana spend static —
/// "You (may|can) spend mana of any type to cast <spell-filter> spells."
/// (Vizier of the Menagerie: "creature spells"). Lowers to
/// `StaticMode::SpendManaAsAnyColor { spell_filter: Some(filter) }`, scoping the
/// any-type-mana concession to spells the controller casts that match the filter
/// (CR 609.4b: the concession changes only how a cost is paid, never the cost).
///
/// The unfiltered board-wide form ("you may spend mana as though it were mana of
/// any color", Chromatic Orrery) is handled separately in `dispatch.rs` and
/// lowers to `spell_filter: None`. This handler requires the explicit "to cast
/// <X> spells" scope so it never swallows the board-wide phrasing.
///
/// The spell-filter is parsed with the same idiom as
/// [`try_parse_top_of_library_cast_permission`]: strip the leading article and
/// the trailing " spell"/" spells", then delegate to `parse_type_phrase_folding` so one
/// branch covers every spell class (creature, artifact, …), not just creatures.
pub(crate) fn try_parse_filtered_spend_any_type_to_cast(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // CR 609.4b + CR 118.14: "you may"/"you can" surface, then "spend mana of
    // any type to cast ". The "mana of any type" wording (vs "any color") is the
    // spell-cast any-type concession: at payment it also covers `{C}`.
    let rest = nom_tag_lower(text, lower, "you may spend mana of any type to cast ")
        .or_else(|| nom_tag_lower(text, lower, "you can spend mana of any type to cast "))?;

    // Trailing period is optional; strip it so the type phrase is clean.
    let rest = rest.trim_end().trim_end_matches('.').trim_end();

    // Strip a leading article — `parse_type_phrase_folding` expects the bare noun.
    let rest_lower = rest.to_ascii_lowercase();
    let filter_text = nom_tag_lower(rest, &rest_lower, "a ")
        .or_else(|| nom_tag_lower(rest, &rest_lower, "an "))
        .unwrap_or(rest);

    // Drop the trailing " spells"/" spell" token so `parse_type_phrase_folding` sees the
    // bare type/subtype phrase. `strip_suffix` (not `replacen`) anchors to the
    // end, so an interior "spell" (e.g. a hypothetical "spellshaper spells") is
    // never clipped. Without the "spell(s)" anchor this is not the targeted
    // class — bail so the static stays an honest defer rather than over-matching.
    let cleaned = filter_text
        .strip_suffix(" spells") // allow-noncombinator: suffix cleanup on the pre-tokenized filter chunk, not parse dispatch
        .or_else(|| filter_text.strip_suffix(" spell"))?; // allow-noncombinator: suffix cleanup on the pre-tokenized filter chunk, not parse dispatch

    let (filter, tail) = parse_type_phrase_folding(cleaned);
    // A non-empty unconsumed tail means an unrecognised spell class — defer.
    if !tail.trim().is_empty() {
        return None;
    }
    // `parse_type_phrase_folding` never yields `SelfRef`; for input it cannot classify
    // (e.g. an empty `cleaned` from "to cast  spells") it returns a degenerate
    // `Typed` carrying no type constraints and no properties, which would match
    // EVERY spell — exactly the board-wide concession this filtered handler must
    // not emit (CR 609.4b: the scope is the named spell class only). Bail on that
    // empty-filter shape so the line stays an honest defer; any non-degenerate
    // filter (`Or`/`And`, or a `Typed` with constraints) is kept.
    if matches!(
        &filter,
        TargetFilter::Typed(typed) if typed.type_filters.is_empty() && typed.properties.is_empty()
    ) {
        return None;
    }

    Some(
        StaticDefinition::new(StaticMode::SpendManaAsAnyColor {
            spell_filter: Some(filter),
            activation_source_filter: None,
            // CR 118.14: "mana of any type" — colorless included.
            input_type: None,
            concession: crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
        })
        // For the filtered (`Some`) path `affected` is documentation-only:
        // controller-scoping is enforced at runtime by the explicit
        // `obj.controller != player_id` gate in
        // `player_mana_spend_permission_for_spell_object`, which never reads
        // `def.affected`. Kept for intent + structural parity with the
        // board-wide (`None`) form, which DOES consult `affected`.
        .affected(TargetFilter::Controller)
        .description(text.to_string()),
    )
}

/// CR 401.5 + CR 118.9 + CR 601.2a: Parse "you may [play|cast] [filter] from
/// the top of your library [rider]" — top-of-library cast permission class
/// (Realmwalker, Future Sight, Magus of the Future, Bolas's Citadel, Vivien
/// on the Hunt static). Mirror of `try_parse_graveyard_cast_permission` but
/// anchored on " from the top of your library" instead of " from your
/// graveyard". Recognises the compound Bolas form "you may play lands and
/// cast spells from the top of your library" and lowers it to a single
/// `play_mode: Play` static with `affected: TargetFilter::Any` (per CR 305.1,
/// `Play` covers both lands and non-land spells).
///
/// The optional alt-cost rider (Bolas: "If you cast a spell this way, pay
/// life equal to its mana value rather than paying its mana cost.") is
/// recognised via the existing `oracle_effect::try_parse_alt_cost_rider`
/// helper and stamped into `StaticMode::TopOfLibraryCastPermission.alt_cost`.
///
/// CR 611.3d: the optional gains rider (Thundermane Dragon: "If you cast a
/// creature spell this way, it gains haste until end of turn.") is recognised
/// on the perimeter forms by `top_of_library_gains_rider` and stamped into
/// `StaticMode::TopOfLibraryCastPermission.enters_modifications`.
///
/// Also recognises the direct-object surface form — "you may [play|cast] the
/// top card of your library[<gate>]" (The Lunar Whale) — in which the verb's
/// object names the singular top card instead of bounding a filter with "from
/// the top of your library". There is no eligibility filter, so `affected` is
/// `TargetFilter::Any`. The object form's trailing text is validated
/// fail-closed by [`parse_top_of_library_object_form_trailing`]: only a bare
/// sentence end, a fully-typed " as long as <condition>" gate (optionally
/// followed by a supported alt-cost rider), or an alt-cost rider is accepted.
pub(crate) fn try_parse_top_of_library_cast_permission(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // CR 601.2a: Strip an optional once-per-turn frequency prefix FIRST, before
    // the Bolas-compound and disjunctive branches, so each branch sees the bare
    // "you may play/cast …" lead and inherits the correct frequency. "Once each
    // turn, …" (Assemble the Players, The Fourth Doctor) and the longer "Once
    // during each of your turns, …" synonym both lower to OncePerTurn; absence
    // keeps the Unlimited shape (Realmwalker, Future Sight, Crystal Skull).
    // Strip both `text` and `lower` in lockstep so downstream helpers
    // (alt-cost rider, condition parser, description) see aligned slices from
    // the same character offset.
    let (text, lower, frequency) = if let Some(r) = nom_tag_lower(lower, lower, "once each turn, ")
        .or_else(|| nom_tag_lower(lower, lower, "once during each of your turns, "))
    {
        let stripped_len = lower.len() - r.len();
        (&text[stripped_len..], r, CastFrequency::OncePerTurn)
    } else {
        (text, lower, CastFrequency::Unlimited)
    };

    // Compound Bolas's Citadel form first — "you may play lands and cast
    // spells from the top of your library". Both halves collapse to a single
    // `Play` permission with `affected: Any`: under CR 305.1, `Play` mode
    // already covers lands (played) and non-land spells (cast).
    if let Some(rest) = nom_tag_lower(
        lower,
        lower,
        "you may play lands and cast spells from the top of your library",
    ) {
        let alt_cost = parse_top_of_library_alt_cost_rider(rest, text);
        let enters_modifications = top_of_library_gains_rider(rest);
        let mut def = StaticDefinition::new(StaticMode::TopOfLibraryCastPermission {
            library: crate::types::ability::ControllerRef::You,
            mana_spend_permission: None,
            play_mode: CardPlayMode::Play,
            // CR 601.2a: inherit the once-per-turn cap stripped above (the
            // shipping Bolas's Citadel form has no prefix → Unlimited).
            frequency,
            alt_cost,
            enters_modifications,
        })
        .affected(TargetFilter::Any)
        .description(text.to_string());
        if let Some(condition) = parse_top_of_library_permission_condition(rest) {
            def = def.condition(condition);
        }
        return Some(def);
    }

    // CR 305.1 + CR 601.2a + CR 700.6: Disjunctive filtered permission —
    // "You may play <land-filter> and/or cast <spell-filter> from the top of
    // your library." (Crystal Skull, Isu Spyglass, The Fourth Doctor). `Play`
    // mode covers both branches; distinct branch filters merge to
    // `TargetFilter::Or`. Inherits the hoisted frequency so once-per-turn
    // disjunctive permissions keep their per-turn cap. Parsed after the
    // unfiltered Bolas compound so "play lands and cast spells" stays `Any`.
    if let Some(def) = try_parse_disjunctive_top_of_library_cast_permission(text, lower, frequency)
    {
        return Some(def);
    }

    // Standard form: "you may [play|cast] [filter] from the top of your library".
    let (rest, play_mode) = if let Some(r) = nom_tag_lower(lower, lower, "you may play ") {
        (r, CardPlayMode::Play)
    } else {
        let r = nom_tag_lower(lower, lower, "you may cast ")?;
        (r, CardPlayMode::Cast)
    };

    // CR 601.3 + CR 601.1a: Direct-object surface form — "you may [play|cast]
    // the top card of your library[<gate>]". The verb names the singular top
    // card as its object rather than bounding a filter with "from the top of
    // your library", so the permission carries no eligibility filter and
    // `affected` is `Any`: every top card is eligible, and the verb alone
    // selects the play mode. Same permission class as the perimeter forms
    // above — a surface variant, not a new mode.
    if let Some(after) = nom_tag_lower(rest, rest, "the top card of your library") {
        // CR 611.3a: a trailing shape the class cannot model — including an
        // " as long as " gate whose condition does not type — declines the
        // whole line (`?` propagates the `None`). Claiming it would emit an
        // UNCONDITIONAL permission with the printed gate dropped: the inverted
        // "as long as" rewrite re-attaches the split condition only when it
        // types, so the gate would otherwise be silently lost.
        let (condition, alt_cost) = parse_top_of_library_object_form_trailing(after)?.into_parts();
        let mut def = StaticDefinition::new(StaticMode::TopOfLibraryCastPermission {
            library: crate::types::ability::ControllerRef::You,
            mana_spend_permission: None,
            play_mode,
            frequency,
            alt_cost,
            // The object form's fail-closed trailing validator admits no gains
            // rider (no printed object-form card carries one).
            enters_modifications: Default::default(),
        })
        .affected(TargetFilter::Any)
        .description(text.to_string());
        if let Some(condition) = condition {
            def = def.condition(condition);
        }
        return Some(def);
    }

    // Anchor on " from the top of your library". The split helper returns
    // (consumed_so_far, after_split) — we need both halves: the filter text
    // sits before the anchor; the optional alt-cost rider sits after.
    let (filter_text, trailing) =
        nom_primitives::split_once_on(rest, " from the top of your library")
            .ok()
            .map(|(_, pair)| pair)?;

    // Strip leading article — `parse_type_phrase_folding` expects the bare noun.
    let filter_text = nom_tag_lower(filter_text, filter_text, "a ")
        .or_else(|| nom_tag_lower(filter_text, filter_text, "an "))
        .unwrap_or(filter_text);

    // Drop trailing " spell"/" spells" so `parse_type_phrase_folding` sees the bare
    // type/subtype phrase. "lands" is already a valid type phrase.
    let cleaned: Cow<str> = if nom_primitives::scan_contains(filter_text, "spells") {
        Cow::Owned(filter_text.replacen(" spells", "", 1))
    } else if nom_primitives::scan_contains(filter_text, "spell") {
        Cow::Owned(filter_text.replacen(" spell", "", 1))
    } else {
        Cow::Borrowed(filter_text)
    };

    let (filter, _) = parse_type_phrase_folding(&cleaned);

    let alt_cost = parse_top_of_library_alt_cost_rider(trailing, text);
    let enters_modifications = top_of_library_gains_rider(trailing);

    let mut def = StaticDefinition::new(StaticMode::TopOfLibraryCastPermission {
        library: crate::types::ability::ControllerRef::You,
        mana_spend_permission: None,
        play_mode,
        frequency,
        alt_cost,
        enters_modifications,
    })
    .affected(filter)
    .description(text.to_string());
    if let Some(condition) = parse_top_of_library_permission_condition(trailing) {
        def = def.condition(condition);
    }
    Some(def)
}

/// CR 611.3a: The trailing shapes the direct-object top-of-library permission
/// accepts after its "the top card of your library" anchor. One variant per
/// accepted shape (a gate may additionally carry a CR 118.9 rider), so every
/// accepted spelling has exactly one constructor and unsupported combinations
/// cannot be produced by accident.
enum ObjectFormTrailing {
    /// Nothing beyond a closing sentence period.
    Bare,
    /// " as long as <condition>" — a fully-typed CR 611.3a gate, optionally
    /// followed by a supported alt-cost rider (both components preserved).
    Gated {
        condition: StaticCondition,
        alt_cost: Option<AbilityCost>,
    },
    /// CR 118.9 alt-cost rider ("If you cast a spell this way, pay … rather
    /// than pay its mana cost.") with no gate.
    AltCost(AbilityCost),
}

impl ObjectFormTrailing {
    /// Flatten to the `(condition, alt_cost)` pair `StaticDefinition` carries.
    fn into_parts(self) -> (Option<StaticCondition>, Option<AbilityCost>) {
        match self {
            Self::Bare => (None, None),
            Self::Gated {
                condition,
                alt_cost,
            } => (Some(condition), alt_cost),
            Self::AltCost(cost) => (None, Some(cost)),
        }
    }
}

/// CR 611.3a: Validate the text following the direct-object anchor of
/// [`try_parse_top_of_library_cast_permission`]. Fail-closed: only the accepted
/// shapes are taken, and every other trailing — in particular a
/// " as long as " gate whose condition does not type — returns `None` so the
/// caller emits no permission at all. The line then keeps its prior handling
/// (a modeless conditional static that is reported as a coverage gap) instead
/// of becoming an unconditional grant.
///
/// Accepted shapes: a bare sentence end; a typed " as long as <condition>"
/// gate, optionally followed by a supported CR 118.9 rider (both components
/// preserved and assigned independently); or a rider alone. The rider must
/// open the tail and be its LAST sentence, so a dropped gate or a following
/// sentence can never be laundered through it (within the rider sentence the
/// cost recognizer is still a scan — see the DEFER below).
///
/// DEFER: the three perimeter siblings in
/// [`try_parse_top_of_library_cast_permission`] (compound, disjunctive,
/// filtered) keep the class's pre-existing looser policy — they attach a
/// typed gate when one parses and otherwise ignore the trailing text, whether
/// that trailing is an untypeable " as long as " gate, unmodeled text after a
/// recognized rider (the class's rider recognizer, `parse_top_of_library_alt_cost_rider`,
/// is a scan predicate that consumes nothing and returns no remainder), or any
/// other trailing restriction (Cemetery Illuminator's "…if it shares a card
/// type with a card exiled with this creature" currently parses with
/// `condition: null`). No printed card exercises those shapes today, so this
/// change stays scoped to the object form rather than widening the guard
/// class-wide.
fn parse_top_of_library_object_form_trailing(trailing: &str) -> Option<ObjectFormTrailing> {
    // Bare sentence end: "" | "." | ". ".
    if is_bare_sentence_end(trailing) {
        return Some(ObjectFormTrailing::Bare);
    }

    // CR 611.3a: a typed gate at the head; a supported rider sentence may
    // follow it, in which case both components are preserved. Anything else
    // after a typed gate declines (fail-closed).
    if let Some((after_gate, condition)) =
        parse_top_of_library_permission_condition_and_rest(trailing)
    {
        if is_bare_sentence_end(after_gate) {
            return Some(ObjectFormTrailing::Gated {
                condition,
                alt_cost: None,
            });
        }
        return object_form_rider(after_gate).map(move |alt_cost| ObjectFormTrailing::Gated {
            condition,
            alt_cost: Some(alt_cost),
        });
    }

    // CR 611.3a: a gate that did not type must decline BEFORE the rider
    // branch. The rider recognizer scans for its phrases anywhere, so a
    // trailing that stacks a rider and an untyped gate — in either order —
    // would otherwise be accepted with the gate silently dropped. The needle is
    // space-terminated because `scan_contains` tries position 0 and trimmed
    // word starts only: a space-ledged needle would miss a gate sitting
    // mid-trailing after the rider sentence. Keep the marker in lockstep with
    // `parse_top_of_library_permission_condition_and_rest` (grammar.rs), whose
    // tag is the typed-gate authority's spelling of the same phrase.
    if nom_primitives::scan_contains(trailing, "as long as ") {
        return None;
    }

    // CR 118.9: rider-only trailing.
    object_form_rider(trailing).map(ObjectFormTrailing::AltCost)
}

/// CR 611.3a: True when `text` is nothing but an optional sentence period and
/// spaces — the "no further clause" shape.
fn is_bare_sentence_end(text: &str) -> bool {
    all_consuming(terminated(opt(tag::<_, _, OracleError<'_>>(".")), space0))
        .parse(text)
        .is_ok()
}

/// CR 611.3d + CR 400.7h: the "If you cast a <quality> spell this way, it gains …"
/// rider at the head of a top-of-library permission's trailing text
/// (Thundermane Dragon). Empty when absent or not fully consumed (the line
/// keeps today's lowering). All rider grammar — the printed quality gate, the
/// modifications and the stated duration — is the shared
/// `oracle_effect::parse_cast_this_way_gains_rider` authority's; this helper
/// only peels the leading sentence period and requires the rider to end the
/// line.
fn top_of_library_gains_rider(trailing: &str) -> crate::types::ability::PendingEntersModifications {
    opt(terminated(tag::<_, _, OracleError<'_>>("."), space0))
        .parse(trailing)
        .ok()
        .and_then(|(body, _)| super::oracle_effect::parse_cast_this_way_gains_rider(body))
        .filter(|(rest, _)| is_bare_sentence_end(rest))
        .map(|(_, rider)| rider)
        .unwrap_or_default()
}

/// CR 118.9: Parse the alt-cost rider tail — "if you cast a spell this way,
/// <cost>" — at the head of `trailing` (an optional sentence period may lead).
/// The rider must also be the tail's LAST sentence, because the class's cost
/// recognizer is a scan predicate that consumes nothing: a further sentence
/// would be silently dropped. Pinning the opening at the head keeps untypable
/// text (e.g. a dropped gate) from being skipped over into this branch.
fn object_form_rider(trailing: &str) -> Option<AbilityCost> {
    let body = opt(terminated(tag::<_, _, OracleError<'_>>("."), space0))
        .parse(trailing)
        .ok()
        .map(|(rest, _)| rest)?;
    let mut rider_anchor = alt((
        tag::<_, _, OracleError<'_>>("if you cast a spell this way"),
        tag("if you cast it this way"),
    ));
    if rider_anchor.parse(body).is_err() {
        return None;
    }
    let body = body.trim();
    if !is_terminal_sentence(body) {
        return None;
    }
    super::oracle_effect::try_parse_alt_cost_rider(body)
}

/// CR 118.9: True when `text` is exactly one sentence — no period except an
/// optional final one. The riders the class recognizes are single sentences,
/// so a second sentence here is unmodeled text the scan-based cost recognizer
/// would drop.
fn is_terminal_sentence(text: &str) -> bool {
    all_consuming(terminated(
        take_while1::<_, _, OracleError<'_>>(|c| c != '.'),
        opt(tag::<_, _, OracleError<'_>>(".")),
    ))
    .parse(text)
    .is_ok()
}

/// CR 702.170f: Parse "You may plot [filter] cards from the top of your library"
/// — the plot-from-library PERMISSION line (Fblthp, Lost on the Range L4). This
/// is the CR 702.170f effect that allows the plot ability to function in a zone
/// other than hand and authorizes taking the special action there; it emits
/// [`StaticMode::TopOfLibraryPlotPermission`], the permission role — DISTINCT
/// from [`StaticMode::TopOfLibraryHasPlot`] (the L3 grant that the top card
/// *has* plot). The runtime requires both. (Both are also categorically
/// distinct from the cast-permission family: plot is a CR 702.170 special action
/// — Library → Exile, then a later Exile → Stack free cast — not a CR 601.2a
/// Library → Stack cast.)
///
/// Structurally a clone of [`try_parse_top_of_library_cast_permission`], anchored
/// on the plot verb ("you may plot "). The eligibility filter ("nonland") rides
/// `StaticDefinition.affected`, exactly as the cast-permission sibling carries
/// its eligibility. Built for the class: any type/subtype phrase the cast arm
/// accepts is accepted here, so future "you may plot <type> cards from the top
/// of your library" printings slot in without parser changes.
pub(crate) fn try_parse_top_of_library_plot_permission(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    // "you may plot <filter> from the top of your library"
    let rest = nom_tag_lower(lower, lower, "you may plot ")?;

    // Anchor on " from the top of your library"; the filter text precedes it.
    let (filter_text, _trailing) =
        nom_primitives::split_once_on(rest, " from the top of your library")
            .ok()
            .map(|(_, pair)| pair)?;

    // Strip a leading article so `parse_type_phrase_folding` sees the bare noun.
    let filter_text = nom_tag_lower(filter_text, filter_text, "a ")
        .or_else(|| nom_tag_lower(filter_text, filter_text, "an "))
        .unwrap_or(filter_text);

    // Drop trailing " cards"/" card" so `parse_type_phrase_folding` sees the bare
    // type/subtype phrase ("nonland cards" → "nonland"). Mirrors the
    // " spells"/" spell" replacen idiom of the cast-permission arm; plot
    // operates on cards (it exiles a card), so the noun is "card(s)".
    let cleaned: Cow<str> = if nom_primitives::scan_contains(filter_text, "cards") {
        Cow::Owned(filter_text.replacen(" cards", "", 1))
    } else if nom_primitives::scan_contains(filter_text, "card") {
        Cow::Owned(filter_text.replacen(" card", "", 1))
    } else {
        Cow::Borrowed(filter_text)
    };

    let (filter, _) = parse_type_phrase_folding(&cleaned);

    Some(
        StaticDefinition::new(StaticMode::TopOfLibraryPlotPermission)
            .affected(filter)
            .description(text.to_string()),
    )
}

/// CR 702.170a + CR 702.170f: Parse "The top card of your library has plot[. The
/// plot cost is equal to its mana cost]" — the GRANT line that gives the top
/// library card the plot ability (Fblthp, Lost on the Range L3). Emits
/// [`StaticMode::TopOfLibraryHasPlot`] (the grant role) with `affected =
/// TargetFilter::Any`; the *permission* to actually plot from the library (and
/// its nonland scope) is the companion L4 `TopOfLibraryPlotPermission` — the
/// runtime requires both.
///
/// The optional second sentence is consumed (no capture) so the full line
/// classifies: the plot cost is the card's own mana cost (CR 702.170a),
/// computed at activation synthesis from the live top card, not data carried on
/// the static. The remainder must be empty after consuming the known sentences
/// so an unexpected longer line is not silently swallowed.
pub(crate) fn try_parse_top_of_library_has_plot(
    text: &str,
    lower: &str,
) -> Option<StaticDefinition> {
    let rest = nom_tag_lower(lower, lower, "the top card of your library has plot")?;

    // CR 702.170a: optional intrinsic cost sentence — consumed, never captured.
    let rest =
        nom_tag_lower(rest, rest, ". the plot cost is equal to its mana cost").unwrap_or(rest);

    // Allow a trailing sentence period after either sentence.
    let rest = nom_tag_lower(rest, rest, ".").unwrap_or(rest);

    if !rest.trim().is_empty() {
        return None;
    }

    Some(
        StaticDefinition::new(StaticMode::TopOfLibraryHasPlot)
            .affected(TargetFilter::Any)
            .description(text.to_string()),
    )
}

/// CR 305.1 + CR 601.2a + CR 700.6: Parse the disjunctive filtered top-of-
/// library play/cast permission — "You may play <land-filter> and cast
/// <spell-filter> from the top of your library." — into a single
/// `TopOfLibraryCastPermission { play_mode: Play }` whose `affected` filter is
/// the union of the two branch filters. The `frequency` is supplied by the
/// caller (hoisted once-per-turn prefix), so the disjunctive form covers both
/// the unlimited (Crystal Skull) and once-per-turn (The Fourth Doctor) classes.
///
/// Accepts both "and cast" (Crystal Skull) and "or cast" (The Fourth Doctor,
/// mirroring the graveyard disjunctive connector) before the shared library-top
/// anchor.
fn try_parse_disjunctive_top_of_library_cast_permission(
    text: &str,
    lower: &str,
    frequency: CastFrequency,
) -> Option<StaticDefinition> {
    let rest = nom_tag_lower(lower, lower, "you may play ")?;

    // CR 305.1 + CR 601.2a: Split the land-play branch from the spell-cast
    // branch. Prefer " and cast " (Crystal Skull) but accept " or cast "
    // for the same structural class.
    let (land_branch, spell_branch) = nom_primitives::split_once_on(rest, " and cast ")
        .ok()
        .map(|(_, pair)| pair)
        .or_else(|| {
            nom_primitives::split_once_on(rest, " or cast ")
                .ok()
                .map(|(_, pair)| pair)
        })?;

    let (spell_filter_text, trailing) =
        nom_primitives::split_once_on(spell_branch, " from the top of your library")
            .ok()
            .map(|(_, pair)| pair)?;

    let land_filter = parse_graveyard_branch_filter(land_branch.trim())?;
    let spell_filter = parse_graveyard_branch_filter(spell_filter_text.trim())?;

    // CR 700.6: when both branches resolve to the same filter, collapse the
    // union rather than emitting a redundant `Or`.
    let affected = if land_filter == spell_filter {
        land_filter
    } else {
        TargetFilter::Or {
            filters: vec![land_filter, spell_filter],
        }
    };

    let alt_cost = parse_top_of_library_alt_cost_rider(trailing, text);
    let enters_modifications = top_of_library_gains_rider(trailing);

    let mut def = StaticDefinition::new(StaticMode::TopOfLibraryCastPermission {
        library: crate::types::ability::ControllerRef::You,
        mana_spend_permission: None,
        play_mode: CardPlayMode::Play,
        frequency,
        alt_cost,
        enters_modifications,
    })
    .affected(affected)
    .description(text.to_string());
    if let Some(condition) = parse_top_of_library_permission_condition(trailing) {
        def = def.condition(condition);
    }
    Some(def)
}

/// CR 601.2b + CR 118.9a: Parse Omniscience-class restricted free-cast static
/// abilities — "you may cast [filter] [from your hand]? without paying [its|their]
/// mana cost[s]?" — covering Omniscience and the Tamiyo, Field Researcher emblem
/// (no filter, hand qualifier), Zaffai-and-the-Tempests (typed filter, hand
/// qualifier, once-per-turn frequency), and Dracogenesis (subtype filter, no
/// zone qualifier, so it can replace the mana cost from built-in cast zones like
/// hand and command). Continuous static — not a one-shot effect.
pub(crate) fn try_parse_cast_free_permission(text: &str, lower: &str) -> Option<StaticDefinition> {
    // CR 601.2b: Prefix determines frequency. `OncePerTurn` (Zaffai) is the
    // explicit-choice path; `Unlimited` (Omniscience, Dracogenesis) runs silently.
    let (rest, frequency, condition) = if let Some(r) = nom_tag_lower(
        lower,
        lower,
        "once during each of your turns, you may cast ",
    ) {
        // CR 109.5: "Your turns" refers to the static ability source's controller.
        (
            r,
            CastFrequency::OncePerTurn,
            Some(StaticCondition::DuringYourTurn),
        )
    } else {
        (
            nom_tag_lower(lower, lower, "you may cast ")?,
            CastFrequency::Unlimited,
            None,
        )
    };

    // The zone qualifier "from your hand" is optional. When omitted, the static
    // only replaces the mana cost for spells in the controller's built-in cast
    // zones (runtime scope: hand plus command-zone commanders/signature spells,
    // per `cast_free_origin_admits_object`); it does not create an independent
    // cast-from-anywhere permission.
    //
    // Both branches must terminate at " without paying" — that token is the
    // single anchor for the static. The qualified branch keeps a permissive
    // type-parse (warns on unconsumed remainder) for established Omniscience /
    // Zaffai / Expertise-cycle shapes; the unqualified branch is strict (rejects
    // unconsumed remainder) so complex filters like Fires of Invention's
    // "spells with mana value less than or equal to the number of lands you
    // control" decline cleanly instead of misparsing as `TargetFilter::Any`.
    let (filter_text, origin) = if let Ok((_, (before, hand_rest))) =
        nom_primitives::split_once_on(rest, " from your hand")
    {
        // "without paying" must follow "from your hand" — reject unusual word orders
        if !nom_primitives::scan_contains(hand_rest, "without paying") {
            return None;
        }
        (before, CastFreeOrigin::Hand)
    } else {
        let (_, (before, _)) = nom_primitives::split_once_on(rest, " without paying").ok()?;
        (before, CastFreeOrigin::DefaultCastPermission)
    };

    let mut def = StaticDefinition::new(StaticMode::CastFromHandFree { frequency, origin })
        .description(text.to_string());
    if let Some(condition) = condition {
        def = def.condition(condition);
    }

    // Intentional: "spells" with no qualifier → Any filter (Omniscience) — no warning needed.
    if filter_text == "spells" {
        return Some(def.affected(TargetFilter::Any));
    }

    // Strip "a "/"an " article and " spell"/" spells" suffix for type parsing
    let filter_text = nom_tag_lower(filter_text, filter_text, "a ")
        .or_else(|| nom_tag_lower(filter_text, filter_text, "an "))
        .unwrap_or(filter_text);

    let cleaned: Cow<str> = if nom_primitives::scan_contains(filter_text, "spells") {
        Cow::Owned(filter_text.replacen(" spells", "", 1))
    } else if nom_primitives::scan_contains(filter_text, "spell") {
        Cow::Owned(filter_text.replacen(" spell", "", 1))
    } else {
        Cow::Borrowed(filter_text)
    };

    let (filter, remainder) = parse_type_phrase_folding(&cleaned);
    if !remainder.trim().is_empty() && matches!(origin, CastFreeOrigin::DefaultCastPermission) {
        // Unqualified branch is strict: an unconsumed remainder signals a
        // complex filter we don't yet model (e.g. Fires of Invention's
        // dynamic mana-value bound). Decline rather than emit a partial
        // `Any` filter that would be wrong in a different way.
        return None;
    }

    Some(def.affected(filter))
}

#[cfg(test)]
mod spend_any_color_to_activate_abilities_tests {
    use super::*;
    use crate::types::ability::{ControllerRef, TargetFilter, TypeFilter};

    /// CR 609.4b: Agatha's Soul Cauldron / Joiner Adept — activation-source-scoped
    /// any-color spend must lower to `activation_source_filter: Some(creatures you
    /// control)`, not the board-wide form.
    #[test]
    fn parses_creatures_you_control_activation_scope() {
        let text = "You may spend mana as though it were mana of any color to activate abilities of creatures you control.";
        let lower = text.to_ascii_lowercase();
        let tp = TextPair::new(text, &lower);
        let def = try_parse_spend_any_color_to_activate_abilities(text, &tp)
            .expect("activation-source-scoped spend line must parse");

        assert_eq!(def.affected, Some(TargetFilter::Player));

        match def.mode {
            StaticMode::SpendManaAsAnyColor {
                spell_filter: None,
                activation_source_filter: Some(TargetFilter::Typed(typed)),
                input_type: None,
                concession: crate::types::ability::ManaSpendPermission::AnyColor,
            } => {
                assert!(typed.type_filters.contains(&TypeFilter::Creature));
                assert_eq!(typed.controller, Some(ControllerRef::You));
            }
            other => panic!(
                "expected SpendManaAsAnyColor {{ activation_source_filter: Some(creatures you control) }}, got {other:?}"
            ),
        }
    }

    #[test]
    fn quicksilver_elemental_parses_filtered_self_activation_scope() {
        for source in ["this creature", "Quicksilver Elemental"] {
            let text = format!(
                "You may spend blue mana as though it were mana of any color to pay the activation costs of {source}'s abilities."
            );
            let parsed = crate::parser::oracle::parse_oracle_text(
                &text,
                "Quicksilver Elemental",
                &[],
                &["Creature".into()],
                &["Elemental".into()],
            );
            assert!(matches!(
                parsed.statics.as_slice(),
                [StaticDefinition {
                    mode: StaticMode::SpendManaAsAnyColor {
                        spell_filter: None,
                        activation_source_filter: Some(TargetFilter::SelfRef),
                        input_type: Some(ManaType::Blue),
                        concession: crate::types::ability::ManaSpendPermission::AnyColor,
                    },
                    affected: Some(TargetFilter::Player),
                    ..
                }]
            ));
        }
    }

    #[test]
    fn parses_self_activation_cost_scope() {
        // The production static router normalizes Manascape Refractor's
        // "this artifact" self-reference to `~` before static parsing.
        let text = "You may spend mana as though it were mana of any color to pay the activation costs of ~'s abilities.";
        let def = crate::parser::oracle_static::parse_static_line(text)
            .expect("self-scoped activation-cost spend line must parse as a static");

        assert_eq!(def.affected, Some(TargetFilter::Player));
        assert!(matches!(
            def.mode,
            StaticMode::SpendManaAsAnyColor {
                spell_filter: None,
                activation_source_filter: Some(TargetFilter::SelfRef),
                input_type: None,
                concession: crate::types::ability::ManaSpendPermission::AnyColor,
            }
        ));
    }
}

#[cfg(test)]
mod per_player_conditional_prohibition_tests {
    use super::*;

    fn parse(text: &str) -> StaticDefinition {
        let lower = text.to_ascii_lowercase();
        let tp = TextPair::new(text, &lower);
        parse_per_player_conditional_prohibition(&tp, text)
            .unwrap_or_else(|| panic!("line must lower to a per-player prohibition static: {text}"))
    }

    /// Helper: the count of `type_filter` permanents controlled by `ctrl`.
    fn object_count(type_filter: TypeFilter, ctrl: ControllerRef) -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter::new(type_filter).controller(ctrl)),
            },
        }
    }

    /// CR 101.2 + CR 109.4 + CR 115.10: Ward of Bones' first line lowers to THREE
    /// INDEPENDENT `CantBeCast { Opponents }` statics — one per type
    /// (creature/artifact/enchantment) — each `affected` by only THAT type's spells
    /// and each gated on ITS OWN "controls more <that type> than you" count.
    /// Modeling all three under a single creature count is rules-incorrect (the
    /// card's 2008-08-01 ruling): an opponent with more artifacts but not more
    /// creatures could still cast artifact spells.
    #[test]
    fn parses_ward_of_bones_first_line_as_independent_per_type_prohibitions() {
        let defs = parse_relative_count_typed_cast_prohibitions(
            "Each opponent who controls more creatures than you can't cast creature spells. \
             The same is true for artifacts and enchantments.",
        )
        .expect("Ward of Bones must lower to per-type prohibitions");

        // One static per type, in written order — NOT one Or-of-three under a
        // shared creature count.
        let expected = [
            TypeFilter::Creature,
            TypeFilter::Artifact,
            TypeFilter::Enchantment,
        ];
        assert_eq!(
            defs.len(),
            expected.len(),
            "one independent prohibition per type: {defs:?}"
        );
        for (def, tf) in defs.iter().zip(expected) {
            assert_eq!(
                def.mode,
                StaticMode::CantBeCast {
                    who: ProhibitionScope::Opponents
                }
            );
            // Affected = ONLY this type's spells.
            assert_eq!(
                def.affected,
                Some(TargetFilter::Typed(TypedFilter::new(tf.clone())))
            );
            // Gate = THIS type's own count (candidate `ScopedPlayer` GT `You`),
            // not a shared creature count.
            assert_eq!(
                def.per_player_condition,
                Some(ParsedCondition::QuantityComparison {
                    lhs: object_count(tf.clone(), ControllerRef::ScopedPlayer),
                    comparator: Comparator::GT,
                    rhs: object_count(tf, ControllerRef::You),
                })
            );
        }
    }

    /// The single-type shape (no "the same is true" continuation) yields exactly
    /// one prohibition, gated on that type's own count.
    #[test]
    fn parses_single_type_without_continuation() {
        let defs = parse_relative_count_typed_cast_prohibitions(
            "Each opponent who controls more creatures than you can't cast creature spells.",
        )
        .expect("single-type relative-count prohibition must parse");
        assert_eq!(defs.len(), 1, "exactly one prohibition: {defs:?}");
        assert_eq!(
            defs[0].affected,
            Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)))
        );
        assert_eq!(
            defs[0].per_player_condition,
            Some(ParsedCondition::QuantityComparison {
                lhs: object_count(TypeFilter::Creature, ControllerRef::ScopedPlayer),
                comparator: Comparator::GT,
                rhs: object_count(TypeFilter::Creature, ControllerRef::You),
            })
        );
    }

    /// Regression: the bare (untyped) "can't cast spells" Angelic Arbiter path is
    /// unchanged by the new typed arm — no `affected` filter, and the turn-activity
    /// predicate is preserved verbatim. Revert either the bare-arm ordering or the
    /// turn-activity alt and this flips.
    #[test]
    fn bare_cast_spells_path_unchanged() {
        let def = parse("Each opponent who attacked with a creature this turn can't cast spells.");
        assert_eq!(
            def.mode,
            StaticMode::CantBeCast {
                who: ProhibitionScope::Opponents
            }
        );
        assert_eq!(def.affected, None);
        assert_eq!(
            def.per_player_condition,
            Some(ParsedCondition::YouAttackedThisTurn)
        );
    }

    #[test]
    fn parses_leading_if_attack_restriction_for_controller() {
        let def = parse("If you cast a spell this turn, you can't attack with creatures.");
        assert_eq!(def.mode, StaticMode::CantAttack);
        assert_eq!(
            def.affected,
            Some(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You)
            ))
        );
        assert_eq!(
            def.per_player_condition,
            Some(ParsedCondition::YouCastSpellThisTurn { filter: None })
        );
        assert_eq!(def.condition, None);
    }

    #[test]
    fn parses_leading_if_cast_restriction_for_controller() {
        let def = parse("If you attacked with creatures this turn, you can't cast spells.");
        assert_eq!(
            def.mode,
            StaticMode::CantBeCast {
                who: ProhibitionScope::Controller
            }
        );
        assert_eq!(def.affected, None);
        assert_eq!(
            def.per_player_condition,
            Some(ParsedCondition::YouAttackedThisTurn)
        );
        assert_eq!(def.condition, None);
    }

    // Synthetic boundary case: no printed card has this exact paid-tail shape;
    // Prahv is the nearest printed witness. This checks parser ownership and
    // fail-closed rejection, not support for a card's semantics.
    #[test]
    fn leading_if_unsupported_attack_tail_declines() {
        let text =
            "If you cast a spell this turn, you can't attack with creatures unless you pay {1}.";
        let lower = text.to_ascii_lowercase();
        let tp = TextPair::new(text, &lower);
        assert!(parse_per_player_conditional_prohibition(&tp, text).is_none());
    }

    #[test]
    fn leading_if_non_controller_subjects_decline() {
        // Synthetic boundary cases: no printed card has these exact subject
        // permutations; Prahv is the nearest printed leading-if witness. These
        // strings test parser ownership/rejection, not card support, and keep
        // non-controller clauses from being weakened into unconditional rules.
        // Positive reach guard: the Prahv-shaped controller subject still
        // reaches this parser and lowers successfully.
        let supported = "If you cast a spell this turn, you can't cast spells.";
        let supported_lower = supported.to_ascii_lowercase();
        let supported_tp = TextPair::new(supported, &supported_lower);
        assert!(parse_per_player_conditional_prohibition(&supported_tp, supported).is_some());

        for text in [
            "If you cast a spell this turn, each opponent can't cast spells.",
            "If you cast a spell this turn, each player can't cast spells.",
            "If you cast a spell this turn, enchanted player can't cast spells.",
        ] {
            let lower = text.to_ascii_lowercase();
            let tp = TextPair::new(text, &lower);
            assert!(
                parse_per_player_conditional_prohibition(&tp, text).is_none(),
                "leading-if non-controller subject must fail closed: {text}"
            );
        }
    }

    /// The relative-count parser must DECLINE a bare (untyped) Angelic Arbiter
    /// cast-lock — it carries no "controls more <type> than you" frame — so the
    /// single-def per-player path claims it instead (proven by
    /// `bare_cast_spells_path_unchanged` above). Guards against the multi-def arm
    /// greedily swallowing every "Each opponent who … can't cast …" line.
    #[test]
    fn relative_count_parser_declines_bare_cast_spells() {
        assert!(parse_relative_count_typed_cast_prohibitions(
            "Each opponent who attacked with a creature this turn can't cast spells."
        )
        .is_none());
    }

    /// The count-type and the primary spell-type must name the SAME type. A
    /// mismatched frame ("more creatures … can't cast artifact spells") is not a
    /// printed card and must be declined, not silently mis-modeled.
    #[test]
    fn relative_count_parser_declines_type_mismatch() {
        assert!(parse_relative_count_typed_cast_prohibitions(
            "Each opponent who controls more creatures than you can't cast artifact spells."
        )
        .is_none());
    }

    /// CR 305.1 + CR 109.4 + CR 115.10 (Ward of Bones line 2): "Each opponent who
    /// controls more lands than you can't play lands" lowers to a single
    /// player-scoped `CantPlayLand` `Other` static — opponent-scoped via the
    /// `affected` filter (the mode has no `who` field) and gated on the
    /// per-affected-player "controls more lands than you" count. Revert either the
    /// relative-count condition arm or the "play lands" verb branch and this parse
    /// returns `None`, panicking the `parse` helper.
    #[test]
    fn parses_ward_of_bones_land_clause_as_conditional_cant_play_land() {
        let def = parse("Each opponent who controls more lands than you can't play lands.");
        assert_eq!(def.mode, StaticMode::Other("CantPlayLand".to_string()));
        // Opponent scope rides on the affected filter (Other mode has no `who`).
        assert_eq!(
            def.affected,
            Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::Opponent)
            ))
        );
        // Gate = "this opponent controls more lands than you" (ScopedPlayer GT You).
        assert_eq!(
            def.per_player_condition,
            Some(ParsedCondition::QuantityComparison {
                lhs: object_count(TypeFilter::Land, ControllerRef::ScopedPlayer),
                comparator: Comparator::GT,
                rhs: object_count(TypeFilter::Land, ControllerRef::You),
            })
        );
    }

    /// Regression: the UNCONDITIONAL "<subject> can't play lands" cards (Rock
    /// Jockey, Limited Resources, plain "You can't play lands") carry no "who
    /// controls more <type> than you" relative-clause frame, so the per-player
    /// conditional parser must DECLINE them and let the generic `CantPlayLand`
    /// dispatch in `dispatch.rs` claim them (unchanged). Revert the `who` /
    /// relative-clause gates and the conditional parser would greedily swallow
    /// every "can't play lands" line, dropping their unconditional enforcement.
    #[test]
    fn per_player_parser_declines_unconditional_cant_play_lands() {
        for text in [
            "You can't play lands.",
            "Players can't play lands.",
            "Each opponent can't play lands.",
        ] {
            let lower = text.to_ascii_lowercase();
            let tp = TextPair::new(text, &lower);
            assert!(
                parse_per_player_conditional_prohibition(&tp, text).is_none(),
                "unconditional line must not be claimed by the per-player parser: {text}"
            );
        }
    }
}

#[cfg(test)]
mod filtered_spend_any_type_tests {
    use super::*;

    /// CR 609.4b: the building block must lower a recognised spell class to a
    /// spell-class-FILTERED `SpendManaAsAnyColor { spell_filter: Some(Typed) }`,
    /// scoped to the source's controller. Drives the helper directly (the
    /// building block, not a single card) so the class — not just Vizier — is
    /// covered.
    #[test]
    fn parses_creature_spell_class_to_filtered_static() {
        let text = "You can spend mana of any type to cast creature spells.";
        let lower = text.to_ascii_lowercase();
        let def = try_parse_filtered_spend_any_type_to_cast(text, &lower)
            .expect("recognised spell class must lower to a filtered static");

        // The concession is "you may" — scoped to the source's controller.
        assert_eq!(def.affected, Some(TargetFilter::Controller));

        match def.mode {
            StaticMode::SpendManaAsAnyColor {
                spell_filter: Some(TargetFilter::Typed(typed)),
                activation_source_filter: None,
                input_type: None,
                concession: crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
            } => assert!(
                typed.type_filters.contains(&TypeFilter::Creature),
                "spell filter must scope to creature spells; got {typed:?}"
            ),
            other => {
                panic!("expected SpendManaAsAnyColor {{ Some(Typed(creature)) }}, got {other:?}")
            }
        }
    }

    /// The "you may" surface must also parse (building block covers both modal
    /// surfaces, not just Vizier's "you can").
    #[test]
    fn parses_you_may_surface() {
        let text = "You may spend mana of any type to cast artifact spells.";
        let lower = text.to_ascii_lowercase();
        assert!(
            try_parse_filtered_spend_any_type_to_cast(text, &lower).is_some(),
            "the \"you may\" surface must parse the same as \"you can\""
        );
    }

    /// CR 609.4b: a degenerate input whose spell class is empty (here a double
    /// space before "spells", so `cleaned` is "") reaches the empty-`Typed`
    /// path in `parse_type_phrase_folding` — a filter that would match EVERY spell, i.e.
    /// the board-wide concession. The empty-filter guard must decline it.
    ///
    /// Non-vacuity: this is the exact input the guard exists for. Remove the
    /// empty-filter guard and this assertion flips (the helper returns
    /// `Some(SpendManaAsAnyColor { Some(Typed{}) })`, an over-match), proving the
    /// guard is load-bearing. The dead `SelfRef` guard the WIP shipped never
    /// fired on this input because `parse_type_phrase_folding` does not yield `SelfRef`.
    #[test]
    fn declines_degenerate_empty_spell_class() {
        let text = "You can spend mana of any type to cast  spells.";
        let lower = text.to_ascii_lowercase();
        assert!(
            try_parse_filtered_spend_any_type_to_cast(text, &lower).is_none(),
            "an empty spell class (matches every spell) must NOT lower to a filtered static"
        );
    }

    /// An unrecognised spell class leaves a non-empty unconsumed tail — the
    /// strict tail guard declines so the line stays an honest defer rather than
    /// over-matching on a partial parse.
    #[test]
    fn declines_unrecognised_spell_class() {
        let text = "You can spend mana of any type to cast wibble spells.";
        let lower = text.to_ascii_lowercase();
        assert!(
            try_parse_filtered_spend_any_type_to_cast(text, &lower).is_none(),
            "an unrecognised spell class must stay an honest defer"
        );
    }
}

#[cfg(test)]
mod draw_from_bottom_tests {
    use super::*;

    /// CR 121.1 + CR 613.11: River Song's exact "Meet in Reverse" line (after
    /// ability-word stripping) lowers to `DrawFromBottom { Controller }`.
    #[test]
    fn parses_controller_draw_from_bottom() {
        let text = "You draw cards from the bottom of your library rather than the top.";
        let lower = text.to_ascii_lowercase();
        let def = parse_draw_from_bottom(&lower, text)
            .expect("River Song's draw-redirect line must lower to a static");
        assert_eq!(
            def.mode,
            StaticMode::DrawFromBottom {
                who: ProhibitionScope::Controller
            }
        );
    }

    /// The subject axis composes with the shared `strip_casting_prohibition_subject`
    /// building block — "each opponent" scopes to `Opponents`, and "instead of"
    /// is an accepted connector variant. Covers the class, not just River Song.
    #[test]
    fn parses_opponents_scope_and_instead_of_connector() {
        let text = "Each opponent draws cards from the bottom of their library instead of the top.";
        let lower = text.to_ascii_lowercase();
        let def = parse_draw_from_bottom(&lower, text)
            .expect("opponent-scoped draw-redirect must lower to a static");
        assert_eq!(
            def.mode,
            StaticMode::DrawFromBottom {
                who: ProhibitionScope::Opponents
            }
        );
    }

    /// The static dispatch chain (`parse_static_line_multi`) must route the
    /// stripped body to `parse_draw_from_bottom` — guards against a future
    /// dispatch-registration regression.
    #[test]
    fn static_line_multi_routes_to_draw_from_bottom() {
        let defs = crate::parser::oracle_static::parse_static_line_multi(
            "You draw cards from the bottom of your library rather than the top.",
        );
        assert_eq!(
            defs.iter().map(|d| &d.mode).collect::<Vec<_>>(),
            vec![&StaticMode::DrawFromBottom {
                who: ProhibitionScope::Controller
            }],
            "static dispatch must lower to a single DrawFromBottom(controller)"
        );
    }

    /// STRICT: a trailing clause must NOT be silently dropped — the redirect has
    /// to be the whole sentence, else the line stays an honest defer.
    #[test]
    fn declines_trailing_clause() {
        let text =
            "You draw cards from the bottom of your library rather than the top and you lose 1 life.";
        let lower = text.to_ascii_lowercase();
        assert!(
            parse_draw_from_bottom(&lower, text).is_none(),
            "a silently-dropped trailing clause must NOT parse"
        );
    }
}

#[cfg(test)]
mod cast_permission_enter_tapped_tests {
    use super::*;
    use crate::types::zones::EtbTapState;

    /// CR 113.6f + CR 601.3 (C6): the exclusivity clause ("…, but not from
    /// anywhere else", Haakon) accounts only for a rider-free own permission. A
    /// permission carrying the enters-tapped rider is refused, while the same
    /// permission without it is accepted (positive control).
    #[test]
    fn exclusive_own_permission_refuses_an_enters_tapped_rider() {
        let own = |enter_tapped: EtbTapState| {
            StaticDefinition::new(StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                graveyard_destination_replacement: None,
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped,
                required_cast_keyword: None,
                pool: GraveyardPermissionPool::OwnGraveyard,
                cast_limit: PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            })
            .affected(TargetFilter::SelfRef)
            .active_zones(vec![Zone::Graveyard])
        };
        assert!(
            own(EtbTapState::Unspecified)
                .own_unlimited_cast_permission_zones()
                .is_some(),
            "reach guard: the rider-free own permission is accepted"
        );
        assert!(own(EtbTapState::Tapped)
            .own_unlimited_cast_permission_zones()
            .is_none());
    }
}
