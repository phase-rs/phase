//! One instruction naming several independent targets.
//!
//! "Destroy up to one target artifact, up to one target creature, and up to one
//! target land." / "Choose up to one target artifact, up to one target creature,
//! and up to one target land." / "Return up to one target A card and up to one target B card
//! from your graveyard to your hand." Each conjunct is its own announced target
//! slot, so the instruction is lowered as one clause per slot: the first stays
//! on the primary effect and the rest chain as `sub_ability` links, each with
//! its own filter and `multi_target` cardinality — the same representation the
//! bare-`and` splitter (`try_split_targeted_compound`) produces.

use nom::branch::alt;
use nom::bytes::complete::tag;
use nom::character::complete::{one_of, space0, space1};
use nom::combinator::{fail, opt, peek, value};
use nom::sequence::{preceded, terminated};
use nom::Parser;

use crate::parser::oracle_ir::ast::ParsedEffectClause;
use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use crate::parser::oracle_nom::primitives as nom_primitives;
use crate::parser::oracle_target::{parse_target_with_ctx, parse_zone_suffix};
use crate::types::ability::{
    AbilityDefinition, AbilityKind, Effect, InstructionJoin, MultiTargetSpec, TargetFilter,
};

use super::{parse_effect_clause_inner, ParseContext};

/// The start of a target-led conjunct: "up to one target …" or "target …".
fn slot_start(i: &str) -> OracleResult<'_, ()> {
    value((), alt((tag("up to one target "), tag("target ")))).parse(i)
}

/// The list connector before the next slot: ", and/or ", ", and ", ", ",
/// "and/or " or "and ". A target parser may or may not have consumed the space
/// (or the comma) before the connector, so leading whitespace and the connector
/// itself are optional; what must follow is a further target-led conjunct.
fn slot_separator(i: &str) -> OracleResult<'_, ()> {
    value(
        (),
        preceded(
            space0,
            (
                opt(alt((
                    tag(", and/or "),
                    tag(", and "),
                    tag(", "),
                    tag("and/or "),
                    tag("and "),
                ))),
                peek(slot_start),
            ),
        ),
    )
    .parse(i)
}

/// The "card(s)" noun the target parser leaves behind when a type phrase such
/// as "instant card" is followed by a list comma ("… instant card, up to one …").
fn leftover_card_noun(rem: &str) -> &str {
    let lower = rem.to_ascii_lowercase();
    let mut noun = preceded(
        space1::<_, OracleError<'_>>,
        terminated(alt((tag("cards"), tag("card"))), peek(one_of(",. "))),
    );
    match noun.parse(lower.as_str()) {
        Ok((after, _)) => &rem[rem.len() - after.len()..],
        Err(_) => rem,
    }
}

/// A trailing conjunction ("... and it gains flying") that is not another target.
fn starts_conjunction(i: &str) -> OracleResult<'_, ()> {
    value((), alt((tag(","), tag("and "), tag("and/or "), tag("or ")))).parse(i)
}

/// A zone phrase ("from your graveyard") running to the end of the slot text.
fn trailing_zone_phrase(i: &str) -> OracleResult<'_, ()> {
    tag("from ").parse(i)?;
    match parse_zone_suffix(i) {
        // allow-noncombinator: structural end-of-text check after the zone combinator consumed its phrase.
        Some((_, _, consumed)) if i[consumed..].trim_matches(['.', ' ']).is_empty() => Ok(("", ())),
        _ => fail().parse(i),
    }
}

/// Joins two clause fragments with a single space unless `b` is punctuation.
fn join(a: &str, b: &str) -> String {
    let (a, b) = (a.trim_end(), b.trim());
    if b.is_empty() || tag::<_, _, OracleError<'_>>(".").parse(b).is_ok() {
        format!("{a}{b}")
    } else {
        format!("{a} {b}")
    }
}

/// CR 601.2c + CR 608.2c: Split "<verb> <slot>, <slot>, and <slot> <shared tail>"
/// into one clause per target slot, each carrying the shared verb head and the
/// shared tail (destination / zone phrase). Returns `None` unless the text has
/// two or more target-led conjuncts and every rebuilt clause parses cleanly
/// with no rider of its own, so a shape this splitter does not understand keeps
/// falling through to the single-clause path.
pub(super) fn try_split_multi_target_list(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<ParsedEffectClause> {
    let lower = text.to_ascii_lowercase();
    let (head_lower, _) = nom_primitives::scan_split_at_phrase(&lower, slot_start)?;
    if head_lower.is_empty() {
        return None;
    }
    let is_choose = tag::<_, _, OracleError<'_>>("choose ")
        .parse(head_lower)
        .is_ok();
    let head = &text[..head_lower.len()];

    // Probe pass on a throwaway context: collect each slot's source text.
    let mut probe_ctx = ctx.clone_throwaway();
    let mut slots: Vec<&str> = Vec::new();
    let mut cursor = &text[head.len()..];
    let tail = loop {
        let (filter, rem) = parse_target_with_ctx(cursor, &mut probe_ctx);
        if matches!(filter, TargetFilter::Any) {
            return None;
        }
        let rem = leftover_card_noun(rem);
        // allow-noncombinator: punctuation trim of a slot span already delimited by parse_target.
        slots.push(cursor[..cursor.len() - rem.len()].trim_end_matches([' ', ',']));
        let rem_lower = rem.to_ascii_lowercase();
        match slot_separator(&rem_lower) {
            Ok((after, ())) => cursor = &rem[rem.len() - after.len()..],
            Err(_) => break rem,
        }
    };
    if slots.len() < 2 {
        return None;
    }
    // Two-target choose clauses have a dedicated parser because the second
    // slot may be relative to the first choice ("target creature they
    // control"). Keep that binding authority intact; this splitter owns the
    // independent three-or-more-slot list shape, including Teferi's
    // "up to one target artifact, up to one target creature, and up to one
    // target land".
    if is_choose && slots.len() < 3 {
        return None;
    }
    if starts_conjunction(&tail.trim_start().to_ascii_lowercase()).is_ok() {
        return None;
    }

    // The final slot's own zone phrase ("from your graveyard") scopes every slot.
    let last = slots.last()?;
    let last_lower = last.to_ascii_lowercase();
    let zone_phrase = nom_primitives::scan_split_at_phrase(&last_lower, trailing_zone_phrase)
        .map(|(_, zone)| &last[last.len() - zone.len()..]);

    let last_index = slots.len() - 1;
    let bodies: Vec<String> = slots
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let slot_has_zone = nom_primitives::scan_split_at_phrase(
                &slot.to_ascii_lowercase(),
                trailing_zone_phrase,
            )
            .is_some();
            let mut body = join(head, slot);
            if index != last_index && !slot_has_zone {
                if let Some(zone) = zone_phrase {
                    body = join(&body, zone);
                }
            }
            join(&body, tail)
        })
        .collect();

    // CR 601.2c: each later slot's announcer override travels with its own
    // link. Links parse on throwaway contexts so a rejected split leaves the
    // enclosing context untouched for the single-clause fallback.
    let mut links = Vec::with_capacity(last_index);
    for body in &bodies[1..] {
        let mut link_ctx = ctx.clone_throwaway();
        link_ctx.target_chooser = None;
        let clause = parse_effect_clause_inner(body, &mut link_ctx);
        if matches!(clause.effect, Effect::Unimplemented { .. })
            || clause.sub_ability.is_some()
            || clause.duration.is_some()
            || clause.distribute.is_some()
            || clause.condition.is_some()
            || clause.optional
            || clause.unless_pay.is_some()
            || clause.unlowered_guard.is_some()
        {
            return None;
        }
        // The probe only proves the slot phrase parses as a target; an effect
        // that lowers it to the untyped `Any` filter (a cast clause that drops
        // the slot's type) would copy a broken slot into the chain.
        if clause.effect.target_filter() == Some(&TargetFilter::Any) {
            return None;
        }
        links.push((clause, link_ctx.target_chooser));
    }

    // The primary parses last, on a context inheriting the enclosing one; it
    // replaces the enclosing context only once the split is accepted, so its
    // clause snapshot keeps the announcer override and a rejected split leaves
    // the enclosing context untouched for the single-clause fallback.
    let mut tentative = ctx.clone();
    tentative.target_chooser = None;
    let mut primary = parse_effect_clause_inner(&bodies[0], &mut tentative);
    if matches!(primary.effect, Effect::Unimplemented { .. })
        || primary.sub_ability.is_some()
        || primary.effect.target_filter() == Some(&TargetFilter::Any)
    {
        return None;
    }
    *ctx = tentative;
    if is_choose {
        // CR 601.2c: all target occurrences in one choose instruction are
        // independent announced slots. Publish the complete declaration to
        // the enclosing chain so later slot-qualified anaphors see the same
        // ordered set as the targeting driver.
        let mut declared_slots = Vec::with_capacity(1 + links.len());
        declared_slots.push(primary.effect.target_filter()?.clone());
        for (clause, _) in &links {
            declared_slots.push(clause.effect.target_filter()?.clone());
        }
        ctx.declared_target_slots = declared_slots;
    }
    primary.sub_ability = links
        .into_iter()
        .rev()
        .fold(None, |chain, (clause, chooser)| {
            let mut def = AbilityDefinition::new(AbilityKind::Spell, clause.effect);
            def.multi_target = clause.multi_target;
            def.target_chooser = chooser;
            // CR 608.2c: each later slot is part of the one instruction the
            // list's verb names, not an instruction of its own.
            def.instruction_join = InstructionJoin::ListSlot;
            def.sub_ability = chain;
            Some(Box::new(def))
        });
    Some(primary)
}

/// True when `clause` is a multi-slot target list: a primary slot plus
/// `sub_ability` links that each carry their own `multi_target` cardinality —
/// the representation both this splitter and `try_split_targeted_compound`
/// produce. Evaluated on the clause as parsed, before later sentences chain on.
/// The head's cardinality lives on the chunk (`head_multi_target`) or, before
/// it is lifted there, on the clause itself. A "choose target A and target B"
/// declaration list (`Effect::TargetOnly` slots) is excluded: its following
/// instruction consumes every declared target at once ("Each of those creatures
/// deals damage … to the other"), so no per-link `ParentTarget` binding arises.
pub(super) fn is_multi_slot_list(
    head_multi_target: Option<&MultiTargetSpec>,
    clause: &ParsedEffectClause,
) -> bool {
    fn every_link_is_a_slot(link: &AbilityDefinition) -> bool {
        link.multi_target.is_some() && link.sub_ability.as_deref().is_none_or(every_link_is_a_slot)
    }
    !matches!(clause.effect, Effect::TargetOnly { .. })
        && (head_multi_target.is_some() || clause.multi_target.is_some())
        && clause
            .sub_ability
            .as_deref()
            .is_some_and(every_link_is_a_slot)
}

/// CR 608.2g: true when every slot of the multi-slot list `clause` is a free
/// resolution cast ("you may cast up to one target instant card and/or up to
/// one target sorcery card … without paying their mana costs" — Finale of
/// Promise). The resolver folds such a list into ONE cast window over the
/// chosen targets (`cast_from_zone::cast_slot_group`), where the player casts
/// any of them in either order or none. That window's decline is the shared
/// "you may", so the list neither fails closed nor asks again before it.
pub(super) fn is_free_cast_slot_list(clause: &ParsedEffectClause) -> bool {
    fn is_free_cast(effect: &Effect) -> bool {
        matches!(
            effect,
            Effect::CastFromZone {
                without_paying_mana_cost: true,
                alt_ability_cost: None,
                duration: None,
                ..
            }
        )
    }
    fn every_link_casts(link: &AbilityDefinition) -> bool {
        is_free_cast(&link.effect) && link.sub_ability.as_deref().is_none_or(every_link_casts)
    }
    is_free_cast(&clause.effect) && clause.sub_ability.as_deref().is_some_and(every_link_casts)
}

/// CR 608.2d: a "you may" printed before the list is one choice over the whole
/// instruction. Per-link `optional` would let a player accept one slot and
/// decline another, and the head alone cannot gate its links, so an optional
/// list has no faithful lowering and fails closed.
pub(super) fn fail_closed_optional_list(clause: &mut ParsedEffectClause, text: &str) {
    clause.effect = Effect::unimplemented("multi_slot_list_optional", text);
    clause.sub_ability = None;
}

#[cfg(test)]
mod instruction_join_tests {
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, Effect, EffectKind, InstructionJoin, MultiTargetSpec,
    };

    use super::super::parse_effect_chain;

    /// The chain's nodes in resolution order: (effect kind, instruction join).
    fn chain_shape(text: &str) -> Vec<(EffectKind, InstructionJoin)> {
        let def = parse_effect_chain(text, AbilityKind::Spell);
        let mut shape = Vec::new();
        let mut node: Option<&AbilityDefinition> = Some(&def);
        while let Some(current) = node {
            shape.push((EffectKind::from(&*current.effect), current.instruction_join));
            node = current.sub_ability.as_deref();
        }
        shape
    }

    /// CR 608.2c: one verb over a list of target slots is one instruction.
    /// Every list form (comma list, "up to one" list, bare "and", a "~" slot)
    /// lowers to one node per slot of the same verb, and every node after the
    /// first is a `ListSlot`. Effect text verbatim from the printed cards (self
    /// references as `~`): Decimate, Boom, Boom Box, Convert to Slime,
    /// Fumarole / Spiteful Blow / Goblin Grenadiers, Hull Breach / Stomp and
    /// Howl, Loyal Sentry, Plague Spores, Reign of Chaos, Relic Crush, Sword of
    /// Sinew and Steel, Urgent Necropsy, Volcanic Offering, Wall of Vipers, All
    /// Shall Smolder in My Wake, Fight to the Death, In Garruk's Wake.
    #[test]
    fn every_later_slot_of_a_target_list_is_a_list_slot() {
        let lists: &[(&str, EffectKind, usize)] = &[
            (
                "Destroy target artifact, target creature, target enchantment, and target land.",
                EffectKind::Destroy,
                4,
            ),
            (
                "Destroy target land you control and target land you don't control.",
                EffectKind::Destroy,
                2,
            ),
            (
                "Destroy up to one target artifact, up to one target creature, and up to one target land.",
                EffectKind::Destroy,
                3,
            ),
            (
                "Destroy up to one target artifact, up to one target creature, and up to one target enchantment.",
                EffectKind::Destroy,
                3,
            ),
            ("Destroy target creature and target land.", EffectKind::Destroy, 2),
            ("Destroy target artifact and target enchantment.", EffectKind::Destroy, 2),
            ("Destroy that creature and ~.", EffectKind::Destroy, 2),
            (
                "Destroy target nonblack creature and target land. They can't be regenerated.",
                EffectKind::Destroy,
                2,
            ),
            ("Destroy target Plains and target white creature.", EffectKind::Destroy, 2),
            (
                "Destroy target artifact or enchantment and up to one other target artifact or enchantment.",
                EffectKind::Destroy,
                2,
            ),
            (
                "Destroy up to one target planeswalker and up to one target artifact.",
                EffectKind::Destroy,
                2,
            ),
            (
                "Destroy up to one target artifact, up to one target creature, up to one target enchantment, and up to one target planeswalker.",
                EffectKind::Destroy,
                4,
            ),
            (
                "Destroy target nonbasic land you don't control and target nonbasic land of an opponent's choice you don't control.",
                EffectKind::Destroy,
                2,
            ),
            ("Destroy ~ and target creature it's blocking.", EffectKind::Destroy, 2),
            (
                "Destroy up to one target artifact, up to one target enchantment, and up to one target nonbasic land.",
                EffectKind::Destroy,
                3,
            ),
            (
                "Destroy all blocking creatures and all blocked creatures.",
                EffectKind::DestroyAll,
                2,
            ),
            (
                "Destroy all creatures you don't control and all planeswalkers you don't control.",
                EffectKind::DestroyAll,
                2,
            ),
            (
                "Return up to one target creature card and up to one target land card from your graveyard to your hand.",
                EffectKind::ChangeZone,
                2,
            ),
            (
                "Choose up to one target artifact, up to one target creature, and up to one target land.",
                EffectKind::TargetOnly,
                3,
            ),
        ];
        for &(text, kind, slots) in lists {
            let shape = chain_shape(text);
            assert_eq!(
                shape.len(),
                slots,
                "reach: {text:?} lowers one node per slot: {shape:?}"
            );
            assert_eq!(
                shape[0],
                (kind, InstructionJoin::Own),
                "{text:?}: the head is Own"
            );
            for node in &shape[1..] {
                assert_eq!(
                    *node,
                    (kind, InstructionJoin::ListSlot),
                    "{text:?}: {shape:?}"
                );
            }
        }
    }

    /// CR 608.2c: one verb over a list of counter kinds is one instruction, so
    /// every later kind is a `ListSlot` (Unexpected Fangs, Gift of the Viper,
    /// and the fixed conjunct inside each branch of Elspeth Resplendent's +1).
    /// Pins beside them: two sentences (Common Bond) and a "then" chain
    /// (Lifecrafter's Gift) stay separate instructions; Ich-Tekik's list over the
    /// single and mass form of the verb is already one. Effect text verbatim
    /// from the printed cards (self references as `~`).
    #[test]
    fn every_later_kind_of_a_counter_list_is_a_list_slot() {
        let put = EffectKind::PutCounter;
        let rows: &[(&str, &[(EffectKind, InstructionJoin)])] = &[
            (
                "Put a +1/+1 counter and a lifelink counter on target creature.",
                &[(put, InstructionJoin::Own), (put, InstructionJoin::ListSlot)],
            ),
            (
                "Put a +1/+1 counter, a reach counter, and a deathtouch counter on target creature. Untap it.",
                &[
                    (put, InstructionJoin::Own),
                    (put, InstructionJoin::ListSlot),
                    (put, InstructionJoin::ListSlot),
                    (EffectKind::Untap, InstructionJoin::Own),
                ],
            ),
            (
                "Put a +1/+1 counter on target creature.\nPut a +1/+1 counter on target creature.",
                &[(put, InstructionJoin::Own), (put, InstructionJoin::Own)],
            ),
            (
                "Put a +1/+1 counter on ~ and a +1/+1 counter on each Golem you control.",
                &[
                    (put, InstructionJoin::Own),
                    (EffectKind::PutCounterAll, InstructionJoin::ListSlot),
                ],
            ),
            (
                "Put a +1/+1 counter on target creature, then put a +1/+1 counter on each creature you control with a +1/+1 counter on it.",
                &[
                    (put, InstructionJoin::Own),
                    (EffectKind::PutCounterAll, InstructionJoin::Own),
                ],
            ),
        ];
        for &(text, expected) in rows {
            let def = parse_effect_chain(text, AbilityKind::Spell);
            let mut node: Option<&AbilityDefinition> = Some(&def);
            while let Some(current) = node {
                assert!(
                    !matches!(&*current.effect, Effect::Unimplemented { .. }),
                    "reach: {text:?} parses without an unimplemented node: {:?}",
                    current.effect
                );
                node = current.sub_ability.as_deref();
            }
            assert_eq!(chain_shape(text), expected, "{text:?}");
        }

        // Elspeth Resplendent +1: the choice sits above both placements; each
        // branch is the chosen kind (`Own`) with the fixed +1/+1 counter as its
        // `ListSlot` child.
        let elspeth = parse_effect_chain(
            "Put a +1/+1 counter and a counter from among flying, first strike, lifelink, or vigilance on it.",
            AbilityKind::Spell,
        );
        let choice = elspeth
            .sub_ability
            .as_deref()
            .expect("reach: the choice is chained under the shared target");
        let Effect::ChooseOneOf { branches, .. } = &*choice.effect else {
            panic!("reach: expected ChooseOneOf, got {:?}", choice.effect);
        };
        assert_eq!(branches.len(), 4, "reach: four printed kinds");
        for branch in branches {
            assert_eq!(
                (EffectKind::from(&*branch.effect), branch.instruction_join),
                (put, InstructionJoin::Own)
            );
            let fixed = branch
                .sub_ability
                .as_deref()
                .expect("reach: the branch carries the fixed +1/+1 counter");
            assert_eq!(
                (EffectKind::from(&*fixed.effect), fixed.instruction_join),
                (put, InstructionJoin::ListSlot)
            );
        }
    }

    /// CR 115.1c + CR 115.6: Teferi's three independent "up to one target"
    /// occurrences must remain three announced slots, each independently
    /// declinable. This is the real parser path that previously retained only
    /// the first artifact slot.
    #[test]
    fn choose_three_target_slots_preserves_each_optional_slot() {
        let def = parse_effect_chain(
            "Choose up to one target artifact, up to one target creature, and up to one target land.",
            AbilityKind::Spell,
        );
        let nodes: Vec<&AbilityDefinition> =
            std::iter::successors(Some(&def), |node| node.sub_ability.as_deref()).collect();
        assert_eq!(nodes.len(), 3, "all three target slots must be retained");
        assert!(nodes
            .iter()
            .all(|node| matches!(*node.effect, Effect::TargetOnly { .. })));
        assert!(nodes
            .iter()
            .all(|node| node.multi_target == Some(MultiTargetSpec::fixed(0, 1))));
    }

    /// CR 608.2c: "then" joins separate instructions in order, and a conjunct
    /// with its own verb is its own instruction: no node is a `ListSlot`.
    /// Effect text verbatim: Diaochan, Artful Beauty; Death Cloud; Smallpox;
    /// Pox; Vile Mutilator; Din of the Fireherd; and a "tap ... and put a
    /// counter on it" compound.
    #[test]
    fn then_chains_and_own_verb_conjuncts_are_separate_instructions() {
        let separate = [
            "Destroy target creature of your choice, then destroy target creature of an opponent's choice.",
            "Each player loses X life, discards X cards, sacrifices X creatures of their choice, then sacrifices X lands of their choice.",
            "Each player loses 1 life, discards a card, sacrifices a creature of their choice, then sacrifices a land of their choice.",
            "Each player loses a third of their life, then discards a third of the cards in their hand, then sacrifices a third of the creatures they control of their choice, then sacrifices a third of the lands they control of their choice. Round up each time.",
            "Each opponent sacrifices a nontoken enchantment of their choice, then sacrifices a nontoken creature of their choice.",
            "Target opponent sacrifices a creature of their choice for each black creature you control, then sacrifices a land of their choice for each red creature you control.",
            "Tap target creature and put a stun counter on it.",
        ];
        for text in separate {
            let shape = chain_shape(text);
            assert!(shape.len() >= 2, "reach: {text:?} is a chain: {shape:?}");
            assert!(
                shape.iter().all(|(_, join)| *join == InstructionJoin::Own),
                "{text:?}: {shape:?}"
            );
        }
    }
}
