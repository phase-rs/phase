/// Snapshot tests locking current static parser output before/after the IR split.
/// These verify behavioral parity: identical snapshots before and after the
/// `parse_static_line_ir` / `lower_static_ir` refactor.
use crate::parser::oracle::parse_oracle_text;
use crate::types::ability::Effect;

use super::prelude::*;
use super::support::*;
use super::type_change::*;
use super::*;

#[test]
fn static_continuous_buff() {
    let def = parse_static_line("Creatures you control get +1/+1.").unwrap();
    insta::assert_json_snapshot!(def);
}

#[test]
fn static_cda_power_hand_size() {
    let def = parse_static_line("~'s power is equal to the number of cards in your hand.").unwrap();
    insta::assert_json_snapshot!(def);
}

#[test]
fn static_conditional_as_long_as() {
    let def = parse_static_line("~ gets +2/+2 as long as you control another creature.").unwrap();
    insta::assert_json_snapshot!(def);
}

#[test]
fn elenda_life_threshold_static() {
    let def = parse_static_line(
        "Elenda gets an additional +5/+5 as long as your life total is at least 10 greater than your starting life total.",
    )
    .expect("Elenda's life-threshold static must parse");
    insta::assert_json_snapshot!("elenda_life_threshold_static", &def);
}

#[test]
fn static_granted_keyword() {
    let def = parse_static_line("Creatures you control have flying.").unwrap();
    insta::assert_json_snapshot!(def);
}

#[test]
fn static_extra_blockers_group_grant() {
    let def = parse_static_line(
        "Each creature you control can block an additional creature each combat.",
    )
    .unwrap();
    insta::assert_json_snapshot!("static_extra_blockers_group_grant", &def);
}

#[test]
fn static_tiered_enters_with_additional_counters() {
    let defs = parse_static_line_multi(
        "Each other Vehicle and creature you control enters with an additional +1/+1 counter on it if its mana value is 4 or less. Otherwise, it enters with three additional +1/+1 counters on it.",
    );
    insta::assert_json_snapshot!("static_tiered_enters_with_additional_counters", &defs);
}

#[test]
fn havi_historic_graveyard_gate() {
    let def = parse_static_line(
        "Havi has indestructible as long as there are four or more historic cards in your graveyard. (Artifacts, legendaries, and Sagas are historic.)",
    )
    .expect("Havi's historic threshold static must parse");
    insta::assert_json_snapshot!("havi_historic_graveyard_gate", &def);
}

/// Issue #327: "of that color" anaphor (post-Choose) is the equivalent of
/// "of the chosen color" and must lower to a filter with IsChosenColor.
#[test]
fn parse_chosen_qualifier_subject_recognizes_that_color_anaphor() {
    let lower = "creatures of that color".to_string();
    let tp = TextPair::new("creatures of that color", &lower);
    let filter = parse_chosen_qualifier_subject(&tp).expect("anaphor form should parse");
    match filter {
        TargetFilter::Typed(tf) => {
            assert!(
                tf.properties
                    .iter()
                    .any(|p| matches!(p, FilterProp::IsChosenColor { .. })),
                "expected IsChosenColor in properties, got {:?}",
                tf.properties
            );
        }
        other => panic!("expected Typed creature filter, got {other:?}"),
    }
}

/// Issue #327: "of the chosen color" (explicit form) must still produce
/// the same IsChosenColor filter so the two grammatical forms unify.
#[test]
fn parse_chosen_qualifier_subject_recognizes_chosen_color_explicit() {
    let lower = "creatures of the chosen color".to_string();
    let tp = TextPair::new("creatures of the chosen color", &lower);
    let filter = parse_chosen_qualifier_subject(&tp).expect("explicit form should parse");
    match filter {
        TargetFilter::Typed(tf) => {
            assert!(
                tf.properties
                    .iter()
                    .any(|p| matches!(p, FilterProp::IsChosenColor { .. })),
                "expected IsChosenColor in properties, got {:?}",
                tf.properties
            );
        }
        other => panic!("expected Typed creature filter, got {other:?}"),
    }
}

/// CR 613.1d + CR 613.1g: `parse_pronoun_becomes_type_static` on the
/// canonical effect clause must emit AddType for each type and dynamic
/// set-P/T scoped to the object's mana value (Recipient scope).
#[test]
fn pronoun_becomes_type_static_dynamic_pt_by_mana_value() {
    let text = "it's an artifact creature with power and toughness each equal to its mana value";
    let lower = text.to_lowercase();
    let tp = TextPair::new(text, &lower);
    let def = parse_pronoun_becomes_type_static(&tp, text).expect("expected a become-type static");
    let mods = &def.modifications;
    assert!(
        mods.contains(&ContinuousModification::AddType {
            core_type: CoreType::Artifact
        }),
        "expected AddType(Artifact) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddType {
            core_type: CoreType::Creature
        }),
        "expected AddType(Creature) in {mods:?}"
    );
    let mv_ref = QuantityExpr::Ref {
        qty: QuantityRef::ObjectManaValue {
            scope: ObjectScope::Recipient,
        },
    };
    assert!(
        mods.contains(&ContinuousModification::SetPowerDynamic {
            value: mv_ref.clone()
        }),
        "expected SetPowerDynamic(ObjectManaValue Recipient) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::SetToughnessDynamic { value: mv_ref }),
        "expected SetToughnessDynamic(ObjectManaValue Recipient) in {mods:?}"
    );
    assert!(matches!(def.affected, Some(TargetFilter::SelfRef)));
}

/// CR 205.2 + CR 613.1d + CR 613.4b: March of the Machines (global,
/// no controller scope) — every noncreature artifact becomes an
/// artifact creature with dynamic mana-value P/T.
#[test]
fn parses_march_of_the_machines_static() {
    let text = "Each noncreature artifact is an artifact creature with power and \
                    toughness each equal to its mana value.";
    let def = parse_static_line(text).expect("March of the Machines must parse");

    // Membership-style assertions throughout (S3) to hedge against TypedFilter normalization.
    let TargetFilter::Typed(ref tf) = def.affected.as_ref().expect("affected must be set") else {
        panic!("expected TargetFilter::Typed, got {:?}", def.affected);
    };

    assert!(
        tf.type_filters
            .iter()
            .any(|f| matches!(f, TypeFilter::Artifact)),
        "expected Artifact in type_filters; got {:?}",
        tf.type_filters
    );
    assert!(
        tf.type_filters.iter().any(|f| matches!(
            f,
            TypeFilter::Non(inner) if matches!(inner.as_ref(), TypeFilter::Creature)
        )),
        "expected Non(Creature) in type_filters; got {:?}",
        tf.type_filters
    );
    assert!(
        tf.controller.is_none(),
        "global — no controller scope expected for March"
    );

    let mods = &def.modifications;
    assert!(
        mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddType {
                core_type: CoreType::Creature
            }
        )),
        "expected AddType(Creature); got {:?}",
        mods
    );
    let expected_mv = QuantityExpr::Ref {
        qty: QuantityRef::ObjectManaValue {
            scope: ObjectScope::Recipient,
        },
    };
    assert!(
        mods.iter().any(|m| matches!(
            m,
            ContinuousModification::SetPowerDynamic { value } if value == &expected_mv
        )),
        "expected SetPowerDynamic with ObjectManaValue(Recipient); got {:?}",
        mods
    );
    assert!(
        mods.iter().any(|m| matches!(
            m,
            ContinuousModification::SetToughnessDynamic { value } if value == &expected_mv
        )),
        "expected SetToughnessDynamic with ObjectManaValue(Recipient); got {:?}",
        mods
    );
}

/// CR 205.2 + CR 613.1d + CR 613.4b + CR 109.5: Karn-shape, controller-scoped
/// (`you control`). The `controller` field on the typed filter must be set.
#[test]
fn parses_karn_each_noncreature_artifact_you_control_static() {
    let text = "Each noncreature artifact you control is an artifact creature with \
                    power and toughness each equal to its mana value.";
    let def = parse_static_line(text).expect("Karn-shape must parse");

    let TargetFilter::Typed(ref tf) = def.affected.as_ref().expect("affected must be set") else {
        panic!("expected TargetFilter::Typed, got {:?}", def.affected);
    };

    assert!(
        tf.type_filters
            .iter()
            .any(|f| matches!(f, TypeFilter::Artifact)),
        "expected Artifact; got {:?}",
        tf.type_filters
    );
    assert!(
        tf.type_filters.iter().any(|f| matches!(
            f,
            TypeFilter::Non(inner) if matches!(inner.as_ref(), TypeFilter::Creature)
        )),
        "expected Non(Creature); got {:?}",
        tf.type_filters
    );
    assert_eq!(
        tf.controller,
        Some(ControllerRef::You),
        "Karn restricts to You-controlled"
    );
}

/// Sibling subject "each artifact" (no "noncreature ") is out of scope for
/// this arm — the parser must NOT capture it.
#[test]
fn rejects_each_artifact_without_noncreature_prefix() {
    let text = "Each artifact you control is a creature with power and toughness each \
                    equal to its mana value.";
    let lower = text.to_ascii_lowercase();
    let tp = TextPair::new(text, &lower);
    assert!(
        parse_each_noncreature_subject_is_creature_with_pt_mv(&tp, text).is_none(),
        "the each-noncreature arm must not capture 'each artifact' subjects"
    );
}

/// Bludgeon Brawl shape: the comma after "noncreature" defeats the
/// "each noncreature " prefix strip — the subject is "noncreature, non-Equipment
/// artifact", not "noncreature artifact". This arm must NOT capture it.
#[test]
fn rejects_bludgeon_brawl_shape() {
    let text = "Each noncreature, non-Equipment artifact is an Equipment with equip {X} \
                    and \"Equipped creature gets +X/+0,\" where X is that artifact's mana value.";
    let lower = text.to_ascii_lowercase();
    let tp = TextPair::new(text, &lower);
    assert!(
        parse_each_noncreature_subject_is_creature_with_pt_mv(&tp, text).is_none(),
        "the each-noncreature arm must not capture the Bludgeon Brawl shape \
             (comma after 'noncreature')"
    );
}

/// "Each noncreature land" — `Land` is not in the `Artifact | Enchantment`
/// whitelist at STEP C.2; this arm must NOT capture it.
#[test]
fn rejects_each_noncreature_land() {
    let text = "Each noncreature land is a creature with power and toughness each equal to its \
             mana value.";
    let lower = text.to_ascii_lowercase();
    let tp = TextPair::new(text, &lower);
    assert!(
        parse_each_noncreature_subject_is_creature_with_pt_mv(&tp, text).is_none(),
        "the each-noncreature arm must reject 'land' as affirmative type"
    );
}

/// "Each noncreature spell" — `parse_type_filter_word` maps "spell" to
/// `TypeFilter::Card` (CR 112.1), which is not in the `Artifact | Enchantment`
/// whitelist; this arm must NOT capture it.
#[test]
fn rejects_each_noncreature_spell() {
    let text = "Each noncreature spell costs {2} more to cast.";
    let lower = text.to_ascii_lowercase();
    let tp = TextPair::new(text, &lower);
    assert!(
        parse_each_noncreature_subject_is_creature_with_pt_mv(&tp, text).is_none(),
        "the each-noncreature arm must reject 'spell' as affirmative type"
    );
}

/// Synthetic Enchantment-class sibling of March of the Machines (no real
/// printed card uses this exact shape, but the parser must compose for it
/// because Enchantment is in the C.2 whitelist alongside Artifact). Asserts
/// affirmative type, Non(Creature), You-controller, and the dynamic-P/T mods.
#[test]
fn accepts_each_noncreature_enchantment_synthetic() {
    let text = "Each noncreature enchantment you control is an enchantment creature with \
                    power and toughness each equal to its mana value.";
    let def = parse_static_line(text).expect("synthetic enchantment shape must parse");

    let TargetFilter::Typed(ref tf) = def.affected.as_ref().expect("affected must be set") else {
        panic!("expected TargetFilter::Typed, got {:?}", def.affected);
    };

    assert!(
        tf.type_filters
            .iter()
            .any(|f| matches!(f, TypeFilter::Enchantment)),
        "expected Enchantment in type_filters; got {:?}",
        tf.type_filters
    );
    assert!(
        tf.type_filters.iter().any(|f| matches!(
            f,
            TypeFilter::Non(inner) if matches!(inner.as_ref(), TypeFilter::Creature)
        )),
        "expected Non(Creature) in type_filters; got {:?}",
        tf.type_filters
    );
    assert_eq!(
        tf.controller,
        Some(ControllerRef::You),
        "synthetic Enchantment shape uses 'you control'"
    );

    let mods = &def.modifications;
    assert!(
        mods.iter().any(|m| matches!(
            m,
            ContinuousModification::AddType {
                core_type: CoreType::Creature
            }
        )),
        "expected AddType(Creature); got {:?}",
        mods
    );
    let expected_mv = QuantityExpr::Ref {
        qty: QuantityRef::ObjectManaValue {
            scope: ObjectScope::Recipient,
        },
    };
    assert!(
        mods.iter().any(|m| matches!(
            m,
            ContinuousModification::SetPowerDynamic { value } if value == &expected_mv
        )),
        "expected SetPowerDynamic(ObjectManaValue Recipient); got {:?}",
        mods
    );
    assert!(
        mods.iter().any(|m| matches!(
            m,
            ContinuousModification::SetToughnessDynamic { value } if value == &expected_mv
        )),
        "expected SetToughnessDynamic(ObjectManaValue Recipient); got {:?}",
        mods
    );
}

/// S1 regression: CR 611.3a — a trailing " as long as <condition>" clause
/// must be peeled before the subject/effect parse and re-attached to the
/// resulting `StaticDefinition`. Without STEP A, the condition would leak
/// into the dynamic-P/T tail and `def.condition` would be `None`.
#[test]
fn condition_clause_preserved_in_each_noncreature_static() {
    let text = "Each noncreature artifact is an artifact creature with power and \
                    toughness each equal to its mana value as long as you control a creature.";
    let def = parse_static_line(text).expect("conditional March-shape must parse");
    assert!(
        def.condition.is_some(),
        "expected condition to be attached; got None on def {:?}",
        def
    );
}

/// Animate Artifact: the full inverted-form line must parse to a single
/// animation static (AddType + dynamic P/T) with a non-null condition —
/// NOT a `RemoveType { Creature }` driven by the condition body.
#[test]
fn animate_artifact_inverted_form_animates_not_removes_type() {
    let def = parse_static_line(
        "As long as enchanted artifact isn't a creature, it's an artifact creature \
             with power and toughness each equal to its mana value.",
    )
    .expect("expected a static for Animate Artifact");
    let mods = &def.modifications;
    assert!(
        mods.iter()
            .all(|m| !matches!(m, ContinuousModification::RemoveType { .. })),
        "Animate Artifact must not remove a type, got {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddType {
            core_type: CoreType::Creature
        }),
        "expected AddType(Creature) in {mods:?}"
    );
    assert!(
        mods.iter()
            .any(|m| matches!(m, ContinuousModification::SetPowerDynamic { .. })),
        "expected dynamic P/T in {mods:?}"
    );
    assert!(
        def.condition.is_some(),
        "expected a non-null condition (clears Condition_AsLongAs warning)"
    );
}

/// Regression: the layer-4 `isn't a` type-removal path must still fire
/// when `isn't a creature` IS the effect (the 26-God class, e.g. Erebos),
/// producing `RemoveType { Creature }` plus the devotion condition.
#[test]
fn isnt_a_creature_as_effect_still_removes_type() {
    let def = parse_static_line(
        "As long as your devotion to black is less than five, \
             Erebos, God of the Dead isn't a creature.",
    )
    .expect("expected a static for the Erebos-class line");
    assert!(
        def.modifications
            .contains(&ContinuousModification::RemoveType {
                core_type: CoreType::Creature
            }),
        "expected RemoveType(Creature) in {:?}",
        def.modifications
    );
    assert!(
        def.condition.is_some(),
        "expected the devotion condition attached"
    );
}

/// CR 107.4f (Phyrexian shape) + K'rrik 2024-06-07 ruling: K'rrik's
/// granted permission "For each {B} in a cost, you may pay 2 life
/// rather than pay that mana" must lower to `PayLifeAsColoredMana`
/// targeting the correct color. Guards the parser regression that the
/// runtime tests in `casting.rs` cannot catch (they synthesize the
/// `StaticDefinition` directly, bypassing this combinator).
#[test]
fn parse_pay_life_as_colored_mana_for_krrik() {
    let def =
        parse_static_line("For each {B} in a cost, you may pay 2 life rather than pay that mana.")
            .expect("K'rrik line must parse to a StaticDefinition");
    assert_eq!(
        def.mode,
        StaticMode::PayLifeAsColoredMana {
            color: crate::types::mana::ManaColor::Black,
        },
    );
    assert!(matches!(def.affected, Some(TargetFilter::Controller)));
}

/// The combinator must reject other colors only by routing the wrong
/// `ManaColor`, not by silently dropping. Verifies the {R} variant
/// lowers symmetrically — guards against the `alt(...)` branch order
/// regressing color identification.
#[test]
fn parse_pay_life_as_colored_mana_red_variant() {
    let def =
        parse_static_line("For each {R} in a cost, you may pay 2 life rather than pay that mana.")
            .expect("Red-variant line must parse to a StaticDefinition");
    assert_eq!(
        def.mode,
        StaticMode::PayLifeAsColoredMana {
            color: crate::types::mana::ManaColor::Red,
        },
    );
}

/// CR 107.4f: only the 2-life Phyrexian shape exists in print today.
/// Other life values must fall through to `Unimplemented` (return
/// `None`) so coverage surfaces the gap rather than silently casting
/// the substitution at a wrong rate.
#[test]
fn parse_pay_life_as_colored_mana_rejects_non_two_life() {
    assert!(
        parse_static_line("For each {B} in a cost, you may pay 3 life rather than pay that mana.")
            .is_none(),
        "non-2-life variants must not bind to PayLifeAsColoredMana"
    );
}

// === CR 117.1a + CR 102.1 + CR 109.5: "only during X turn(s)" parser tests ===

/// CR 109.5: Fires of Invention emits the source-relative binding
/// (`NotDuringYourTurn`) and does NOT emit a CantActivateDuring static.
/// Regression guard — parser rewrite must preserve bit-for-bit behavior.
#[test]
fn parses_fires_of_invention_cast_only_during_your_turn() {
    let defs = parse_static_line_multi("You can cast spells only during your turn.");
    let cast = defs
        .iter()
        .find(|d| matches!(&d.mode, StaticMode::CantCastDuring { .. }))
        .expect("expected CantCastDuring");
    match &cast.mode {
        StaticMode::CantCastDuring { who, when } => {
            assert_eq!(*who, ProhibitionScope::Controller);
            assert_eq!(*when, CastingProhibitionCondition::NotDuringYourTurn);
        }
        _ => unreachable!(),
    }
    assert!(
        !defs
            .iter()
            .any(|d| matches!(&d.mode, StaticMode::CantActivateDuring { .. })),
        "Fires of Invention does NOT emit an activate-during static"
    );
}

/// CR 102.1: Dosan emits `CantCastDuring(AllPlayers, NotDuringAffectedPlayersTurn)`
/// and per its 2004-12-01 ruling does NOT emit a CantActivateDuring static.
#[test]
fn parses_dosan_cast_only_during_their_own_turns() {
    let defs = parse_static_line_multi("Players can cast spells only during their own turns.");
    assert_eq!(defs.len(), 1, "expected exactly one static, got {defs:?}");
    let cast = &defs[0];
    match &cast.mode {
        StaticMode::CantCastDuring { who, when } => {
            assert_eq!(*who, ProhibitionScope::AllPlayers);
            assert_eq!(
                *when,
                CastingProhibitionCondition::NotDuringAffectedPlayersTurn
            );
        }
        other => panic!(
            "expected CantCastDuring(AllPlayers, NotDuringAffectedPlayersTurn), got {other:?}"
        ),
    }
    // Per Dosan's 2004-12-01 ruling: "doesn't stop activated or triggered abilities".
    assert!(
        !defs
            .iter()
            .any(|d| matches!(&d.mode, StaticMode::CantActivateDuring { .. })),
        "Dosan must NOT emit an activate-during static"
    );
}

/// CR 601.2 + CR 602.5: City of Solitude emits BOTH halves (cast + activate)
/// with `NotDuringAffectedPlayersTurn`, and the activate-half has
/// `ActivationExemption::None` per its 2009-10-01 ruling.
#[test]
fn parses_city_of_solitude_cast_and_activate_only_during_their_own_turns() {
    let oracle = "Players can cast spells and activate abilities only during their own turns.";
    let defs = parse_static_line_multi(oracle);
    assert_eq!(
        defs.len(),
        2,
        "City of Solitude must emit cast-half + activate-half, got {defs:?}"
    );
    let cast = defs
        .iter()
        .find(|d| matches!(&d.mode, StaticMode::CantCastDuring { .. }))
        .expect("cast-half");
    let activate = defs
        .iter()
        .find(|d| matches!(&d.mode, StaticMode::CantActivateDuring { .. }))
        .expect("activate-half");
    match &cast.mode {
        StaticMode::CantCastDuring { who, when } => {
            assert_eq!(*who, ProhibitionScope::AllPlayers);
            assert_eq!(
                *when,
                CastingProhibitionCondition::NotDuringAffectedPlayersTurn
            );
        }
        _ => unreachable!(),
    }
    match &activate.mode {
        StaticMode::CantActivateDuring {
            who,
            when,
            exemption,
        } => {
            assert_eq!(*who, ProhibitionScope::AllPlayers);
            assert_eq!(
                *when,
                CastingProhibitionCondition::NotDuringAffectedPlayersTurn
            );
            // CR 605.1a: City of Solitude does NOT exempt mana abilities (2009-10-01 ruling).
            assert_eq!(*exemption, ActivationExemption::None);
        }
        _ => unreachable!(),
    }
    // Both emitted statics carry the full Oracle text on `description`.
    assert_eq!(cast.description.as_deref(), Some(oracle));
    assert_eq!(activate.description.as_deref(), Some(oracle));
}

/// CR 117.1: Teferi-class regression — "only any time they could cast a sorcery"
/// remains a `NotSorcerySpeed` condition; the parser rewrite must not regress it.
#[test]
fn parses_teferi_cast_only_at_sorcery_speed_regression() {
    let defs = parse_static_line_multi(
        "Each opponent can cast spells only any time they could cast a sorcery.",
    );
    let s = defs
        .iter()
        .find(|d| matches!(&d.mode, StaticMode::CantCastDuring { .. }))
        .expect("expected CantCastDuring for Teferi");
    match &s.mode {
        StaticMode::CantCastDuring { who, when } => {
            assert_eq!(*who, ProhibitionScope::Opponents);
            assert_eq!(*when, CastingProhibitionCondition::NotSorcerySpeed);
        }
        _ => unreachable!(),
    }
}

/// CR 603.2d + CR 604.1: "triggers while <condition>, that ability triggers an
/// additional time" attaches the parsed condition to the doubler; the same text
/// without the "while" clause stays unconditional.
#[test]
fn double_triggers_while_condition_is_attached() {
    for text in [
        "If a triggered ability of another Shrine you control triggers while you control six or more Shrines, that ability triggers an additional time.",
        "If a triggered ability of a creature you control triggers while you control three or more creatures, that ability triggers an additional time.",
    ] {
        let def = parse_static_line(text).expect("expected DoubleTriggers static");
        assert!(matches!(def.mode, StaticMode::DoubleTriggers { .. }));
        assert!(
            matches!(
                def.condition,
                Some(StaticCondition::QuantityComparison { .. })
            ),
            "condition must be a typed quantity gate for {text:?}, got {:?}",
            def.condition
        );
    }
    let unconditional = parse_static_line(
        "If a triggered ability of a creature you control triggers, that ability triggers an additional time.",
    )
    .expect("expected DoubleTriggers static");
    assert_eq!(unconditional.condition, None);
    // An unparseable gate declines instead of doubling unconditionally.
    assert!(parse_static_line(
        "If a triggered ability of a creature you control triggers while the moon is full, that ability triggers an additional time.",
    )
    .is_none());
    // A gate whose continuation is not ", that ability trigger…" (Roaming
    // Throne's "it triggers an additional time") cannot be anchored; it declines
    // instead of dropping the printed "while" clause into an unconditional
    // doubler. The ungated "it triggers" spelling stays a paired positive.
    assert!(parse_static_line(
        "If a triggered ability of a creature you control triggers while you control three or more creatures, it triggers an additional time.",
    )
    .is_none());
    assert!(parse_static_line(
        "If a triggered ability of a creature you control triggers, it triggers an additional time.",
    )
    .is_some());
    // The gate runs up to the doubler's own continuation, so a condition that
    // contains a comma is not truncated at its first ", " into a weaker gate:
    // the whole text is judged, and an unparseable whole declines.
    assert!(parse_static_line(
        "If a triggered ability of a creature you control triggers while you control three or more creatures, and the moon is full, that ability triggers an additional time.",
    )
    .is_none());
}

/// CR 603.2d: Damage-caused trigger doubler (Wayta, Trainer Prodigy).
#[test]
fn parses_wayta_damage_caused_doubler() {
    let def = parse_static_line(
        "If a creature you control being dealt damage causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
    )
    .expect("expected DoubleTriggers static for Wayta");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::ControlledCreature {
                event: ControlledCreatureEvent::DealtDamage,
            }
        }
    );
    let Some(TargetFilter::Typed(filter)) = def.affected.as_ref() else {
        panic!(
            "bare 'a permanent you control' must preserve its permanent source scope, got {:?}",
            def.affected
        );
    };
    assert_eq!(filter.type_filters, [TypeFilter::Permanent]);
    assert_eq!(filter.controller, Some(ControllerRef::You));
}

/// CR 603.2d + CR 601.2 + CR 707.10: Cast-or-copy-caused trigger doubler
/// (Veyran, Voice of Duality). "If you casting or copying an instant or
/// sorcery spell causes ..." must produce a `ControllerCastOrCopiedSpell`
/// cause narrowed to instants and sorceries — never the unrestricted `Any`
/// fallback, which wrongly doubled attack/ETB triggers (issue #5291).
#[test]
fn parses_veyran_cast_or_copy_caused_doubler() {
    let def = parse_static_line(
        "If you casting or copying an instant or sorcery spell causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
    )
    .expect("expected DoubleTriggers static for Veyran");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::ControllerCastOrCopiedSpell {
                core_types: vec![CoreType::Instant, CoreType::Sorcery]
            }
        }
    );
    let Some(TargetFilter::Typed(filter)) = def.affected.as_ref() else {
        panic!(
            "Veyran must preserve its permanent source scope, got {:?}",
            def.affected
        );
    };
    assert_eq!(filter.type_filters, [TypeFilter::Permanent]);
    assert_eq!(filter.controller, Some(ControllerRef::You));
}

/// CR 603.2d: Source-restricted trigger doubler (Splinter, Radical Rat).
/// "If a triggered ability of a Ninja creature you control triggers, that
/// ability triggers an additional time." The cause is unrestricted (`Any`),
/// but the doubler's `affected` filter MUST narrow to Ninja creatures the
/// controller controls — otherwise every controlled permanent's triggers
/// double, not just Ninjas'.
#[test]
fn parses_splinter_source_restricted_doubler() {
    let def = parse_static_line(
            "If a triggered ability of a Ninja creature you control triggers, that ability triggers an additional time.",
        )
        .expect("expected DoubleTriggers static for Splinter");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::Any
        }
    );
    let affected = def
        .affected
        .as_ref()
        .expect("source-restricted doubler must carry an `affected` filter");
    match affected {
        TargetFilter::Typed(tf) => {
            assert_eq!(tf.controller, Some(ControllerRef::You));
            assert!(
                tf.type_filters
                    .contains(&TypeFilter::Subtype("Ninja".to_string())),
                "expected Ninja subtype constraint, got {:?}",
                tf.type_filters
            );
        }
        other => panic!("expected Typed filter, got {other:?}"),
    }
}

/// CR 603.2d: A disjunctive source ("a Shaman or another Wizard
/// you control", Harmonic Prodigy) is a top-level type union sharing one
/// trailing controller scope. The doubler `affected` filter MUST be the
/// controller-scoped `Or` of both disjuncts — doubling triggers from a Shaman
/// *or* a Wizard you control, and nothing else.
///
/// Discriminating: the prior single-clause model dropped "or Wizard" AND the
/// "you control" scope, so a naive parse yielded a controller-less
/// `Subtype(Shaman)`; the conservative guard then suppressed the filter
/// entirely (`affected == None`), which over-doubles *every* controlled
/// permanent's triggers. Both wrong outcomes fail the assertions below.
#[test]
fn harmonic_prodigy_disjunctive_source_doubles_shaman_or_wizard() {
    let def = parse_static_line(
            "If a triggered ability of a Shaman or another Wizard you control triggers, that ability triggers an additional time.",
        )
        .expect("expected DoubleTriggers static for Harmonic Prodigy");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::Any
        }
    );
    let Some(TargetFilter::Or { filters }) = def.affected.as_ref() else {
        panic!(
            "disjunctive source must produce a controller-scoped `Or` of both \
             disjuncts, got {:?}",
            def.affected
        );
    };
    assert_eq!(filters.len(), 2, "expected two disjuncts, got {filters:?}");

    // Every branch must be a `Typed` clause scoped to the doubler's controller —
    // the shared "you control" suffix is distributed to both, so the doubler
    // never doubles an opponent's Shaman or Wizard.
    let mut subtypes = Vec::new();
    let mut wizard_is_another = false;
    let mut shaman_is_plain = false;
    for branch in filters {
        let TargetFilter::Typed(tf) = branch else {
            panic!("expected Typed disjunct, got {branch:?}");
        };
        assert_eq!(
            tf.controller,
            Some(ControllerRef::You),
            "each disjunct must keep the shared `you control` scope, got {tf:?}"
        );
        for type_filter in &tf.type_filters {
            if let TypeFilter::Subtype(name) = type_filter {
                subtypes.push(name.clone());
                let is_another = tf.properties.contains(&FilterProp::Another);
                // The "another Wizard" designation carries FilterProp::Another,
                // excluding the doubler itself from its own Wizard clause...
                if name == "Wizard" && is_another {
                    wizard_is_another = true;
                }
                // ...but "a Shaman" has no such designation. Pin the asymmetry:
                // disjuncts are parsed independently and only the controller is
                // distributed across the union, so a leg-local "another" must NOT
                // leak onto the Shaman branch. Guards a future refactor that might
                // route the union through property distribution.
                if name == "Shaman" && !is_another {
                    shaman_is_plain = true;
                }
            }
        }
    }
    subtypes.sort();
    assert_eq!(
        subtypes,
        vec!["Shaman".to_string(), "Wizard".to_string()],
        "expected a Shaman branch and a Wizard branch"
    );
    assert!(
        wizard_is_another,
        "the Wizard branch must carry the `another` designation"
    );
    assert!(
        shaman_is_plain,
        "the Shaman branch must NOT carry the `another` designation"
    );
}

/// CR 603.6a: Panharmonicon's source is "a permanent you control". Preserve
/// that permanent-domain restriction so its controller check cannot admit a
/// spell-source trigger.
#[test]
fn panharmonicon_doubler_preserves_permanent_source_filter() {
    let def = parse_static_line(
            "If an artifact or creature entering causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
        )
        .expect("expected DoubleTriggers static for Panharmonicon");
    assert!(
        matches!(
            def.mode,
            StaticMode::DoubleTriggers {
                cause: TriggerCause::EntersBattlefield { .. }
            }
        ),
        "expected EntersBattlefield cause, got {:?}",
        def.mode
    );
    let Some(TargetFilter::Typed(filter)) = def.affected.as_ref() else {
        panic!(
            "bare 'permanent you control' source must preserve its scope, got {:?}",
            def.affected
        );
    };
    assert_eq!(filter.type_filters, [TypeFilter::Permanent]);
    assert_eq!(filter.controller, Some(ControllerRef::You));
}

/// CR 603.2d + CR 603.6a + CR 603.6c: Gandalf the White — legendary OR
/// artifact entering/leaving doubles controlled triggers (issue #5332).
#[test]
fn gandalf_the_white_doubler_static() {
    let def = parse_static_line(
        "If a legendary permanent or an artifact entering or leaving the battlefield causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
    )
    .expect("expected DoubleTriggers static for Gandalf the White");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::BattlefieldTransition {
                enter: true,
                leave: true,
                qualifiers: vec![
                    ZoneChangeQualifier::Supertype(Supertype::Legendary),
                    ZoneChangeQualifier::CoreType(CoreType::Artifact),
                ],
            }
        },
        "Gandalf must parse as legendary-or-artifact battlefield transition doubling"
    );
    let Some(TargetFilter::Typed(filter)) = def.affected.as_ref() else {
        panic!(
            "Gandalf's permanent source must preserve its scope, got {:?}",
            def.affected
        );
    };
    assert_eq!(filter.type_filters, [TypeFilter::Permanent]);
    assert_eq!(filter.controller, Some(ControllerRef::You));
}

/// CR 603.2d: a creature you control becoming the target (Valiant Emberkin,
/// CR 115.1) or dealing combat damage to a player (Felix Five-Boots, CR 510.2)
/// is a typed cause, not `Any`.
#[test]
fn controlled_creature_event_doubler_causes() {
    for (text, event) in [
        (
            "If a creature you control becoming the target of a spell or ability causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
            ControlledCreatureEvent::BecameTarget,
        ),
        (
            "If a creature you control dealing combat damage to a player causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
            ControlledCreatureEvent::DealsCombatDamageToPlayer,
        ),
    ] {
        let def = parse_static_line(text).expect("expected DoubleTriggers static");
        assert_eq!(
            def.mode,
            StaticMode::DoubleTriggers {
                cause: TriggerCause::ControlledCreature { event }
            },
            "{text}"
        );
    }
}

/// CR 603.2d + CR 119.3 + CR 121.1 + CR 116.2b: a doubler whose cause is a
/// player's action or turning a permanent face up keeps that cause, instead of
/// the unrestricted `Any` (Dr. Beverly Crusher, Krang, the All-Powerful,
/// Panoptic Projektor).
#[test]
fn player_action_and_face_up_doubler_causes() {
    for (text, cause) in [
        (
            "If you gaining life causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
            TriggerCause::PlayerAction {
                player: PlayerRelation::Controller,
                action: PlayerCauseAction::GainedLife,
            },
        ),
        (
            "If a player drawing a card causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
            TriggerCause::PlayerAction {
                player: PlayerRelation::All,
                action: PlayerCauseAction::DrewCard,
            },
        ),
        (
            "If turning a face-down permanent face up causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
            TriggerCause::TurnedFaceUp,
        ),
    ] {
        let def = parse_static_line(text).expect("expected DoubleTriggers static");
        assert_eq!(def.mode, StaticMode::DoubleTriggers { cause }, "{text}");
    }
}

/// CR 603.2d: a cause clause the parser can't type declines rather than
/// becoming the unrestricted `Any` cause.
#[test]
fn untyped_doubler_cause_clause_declines() {
    let text = "If a player sacrificing a permanent causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.";
    assert!(
        !matches!(
            parse_static_line(text).map(|def| def.mode),
            Some(StaticMode::DoubleTriggers { .. })
        ),
        "an untyped cause must not lower to a doubler"
    );
}

/// CR 603.2d: "another permanent entering" (The Fish Brewer) excludes the
/// doubler's own entering; "a permanent entering" (Yarok) does not.
#[test]
fn another_permanent_entering_doubler_cause_excludes_the_doubler() {
    for (text, entrant) in [
        (
            "If another permanent entering the battlefield causes a triggered ability of a permanent you control to trigger, tap any number of Fish you control. That ability triggers an additional time for each Fish tapped this way.",
            CausingObject::OtherThanDoubler,
        ),
        (
            "If a permanent entering causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
            CausingObject::Any,
        ),
    ] {
        let def = parse_static_line(text).expect("expected DoubleTriggers static");
        assert_eq!(
            def.mode,
            StaticMode::DoubleTriggers {
                cause: TriggerCause::EntersBattlefield {
                    core_types: vec![],
                    subtypes: Vec::new(),
                    entrant,
                    entrant_controller: crate::types::ability::PlayerRelation::All,
                }
            },
            "{text}"
        );
    }
}

#[test]
fn hama_pashar_room_ability_doubler_static() {
    let def = parse_static_line("Room abilities of dungeons you own trigger an additional time.")
        .expect("expected DoubleTriggers static for Hama Pashar");
    assert!(matches!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::RoomEntered
        }
    ));
}

/// CR 603.2d: Echoes of Eternity — a second real disjunctive doubler beyond
/// Harmonic Prodigy. "a colorless spell you control or another colorless
/// permanent you control" must produce a controller-scoped two-branch `Or`, with
/// the trailing "another ... permanent" disjunct carrying FilterProp::Another.
/// Discriminating: the prior single-clause-or-bail behavior left `affected` None
/// here too, over-doubling every controlled trigger.
#[test]
fn echoes_of_eternity_colorless_disjunctive_doubler() {
    let def = parse_static_line(
            "If a triggered ability of a colorless spell you control or another colorless permanent you control triggers, that ability triggers an additional time.",
        )
        .expect("expected DoubleTriggers static for Echoes of Eternity");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::Any
        }
    );
    let Some(TargetFilter::Or { filters }) = def.affected.as_ref() else {
        panic!(
            "disjunctive source must produce a controller-scoped `Or`, got {:?}",
            def.affected
        );
    };
    assert_eq!(filters.len(), 2, "expected two disjuncts, got {filters:?}");
    // CR 112.1: the "colorless spell" disjunct is scoped to the stack, so it
    // never matches a colorless permanent (Echoes itself included).
    let TargetFilter::And { filters: spell } = &filters[0] else {
        panic!(
            "the spell disjunct must be stack-scoped, got {:?}",
            filters[0]
        );
    };
    assert_eq!(spell[0], TargetFilter::StackSpell);
    let TargetFilter::Typed(spell_tf) = &spell[1] else {
        panic!(
            "expected the spell's typed characteristics, got {:?}",
            spell[1]
        );
    };
    let TargetFilter::Typed(permanent_tf) = &filters[1] else {
        panic!("expected Typed permanent disjunct, got {:?}", filters[1]);
    };
    for tf in [spell_tf, permanent_tf] {
        assert_eq!(
            tf.controller,
            Some(ControllerRef::You),
            "each disjunct must keep the shared `you control` scope, got {tf:?}"
        );
    }
    assert!(
        permanent_tf.properties.contains(&FilterProp::Another),
        "the `another colorless permanent` branch must carry FilterProp::Another"
    );
}

/// CR 603.2d: Delney, Streetwise Lookout — the doubler source "a creature you
/// control with power 2 or less" embeds "or" inside a power suffix, NOT a type
/// disjunction. The fix must keep it a single restrictive clause (Creature +
/// you control + the power restriction), never mistaking the suffix "or" for a
/// disjunct connector. Discriminating: the prior `scan_contains(.., "or ")`
/// guard matched the suffix "or" and bailed to `None`, over-doubling every
/// controlled trigger; a buggy connector split would instead yield an `Or`.
#[test]
fn delney_power_suffix_or_is_not_a_disjunction() {
    let def = parse_static_line(
            "If a triggered ability of a creature you control with power 2 or less triggers, that ability triggers an additional time.",
        )
        .expect("expected DoubleTriggers static for Delney");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::Any
        }
    );
    let Some(TargetFilter::Typed(tf)) = def.affected.as_ref() else {
        panic!(
            "`power N or less` must stay one typed clause, not None or Or; got {:?}",
            def.affected
        );
    };
    assert_eq!(tf.controller, Some(ControllerRef::You));
    assert!(
        tf.type_filters.contains(&TypeFilter::Creature),
        "expected a Creature restriction, got {:?}",
        tf.type_filters
    );
    assert!(
        !tf.properties.is_empty(),
        "expected the `power 2 or less` restriction to be parsed, got no properties"
    );
}

/// CR 603.2d + CR 301.5a: Cloud, Midgar Mercenary — an inverted "As long as ~
/// is equipped, if a triggered ability of ~ or an Equipment attached to it
/// triggers, that ability triggers an additional time." BOTH the affected SCOPE
/// (self + attached Equipment) and the equipped CONDITION must survive the
/// inverted-as-long-as split.
///
/// Discriminating: before the fix the DoubleTriggers branch dropped `affected`
/// (SelfRef was rejected as non-restrictive, and "an Equipment attached to it"
/// had no dedicated arm) AND the split condition was never re-attached
/// (`condition: None`) — so the doubler over-fired on every trigger and never
/// gated on being equipped. Both assertions below flip to failure on revert.
#[test]
fn cloud_midgar_mercenary_self_and_equipment_doubler_gated_on_equipped() {
    let def = parse_static_line(
        "As long as ~ is equipped, if a triggered ability of ~ or an Equipment attached to it triggers, that ability triggers an additional time.",
    )
    .expect("expected DoubleTriggers static for Cloud");
    assert_eq!(
        def.mode,
        StaticMode::DoubleTriggers {
            cause: TriggerCause::Any
        }
    );
    // Gate: the "as long as ~ is equipped" clause must re-attach as the condition.
    assert_eq!(
        def.condition,
        Some(StaticCondition::SourceIsEquipped),
        "equipped gate must survive the inverted-as-long-as split"
    );
    // Scope: Or[SelfRef, Typed(Equipment, AttachedToSource)].
    let Some(TargetFilter::Or { filters }) = def.affected.as_ref() else {
        panic!(
            "affected must be an Or of self + attached Equipment, got {:?}",
            def.affected
        );
    };
    assert_eq!(filters.len(), 2, "expected two disjuncts, got {filters:?}");
    assert!(
        filters.contains(&TargetFilter::SelfRef),
        "self-reference disjunct (`~`) missing: {filters:?}"
    );
    let equip = filters
        .iter()
        .find_map(|f| match f {
            TargetFilter::Typed(tf) => Some(tf),
            _ => None,
        })
        .expect("attached-Equipment disjunct missing");
    assert!(
        equip
            .type_filters
            .contains(&TypeFilter::Subtype("Equipment".to_string())),
        "expected Equipment subtype, got {:?}",
        equip.type_filters
    );
    assert!(
        equip.properties.contains(&FilterProp::AttachedTo {
            to: crate::types::ability::AttachmentReferent::Source
        }),
        "expected AttachedToSource property, got {:?}",
        equip.properties
    );
}

/// CR 603.2d: A three-way Oxford-comma type union exercises the `, or ` and bare
/// `, ` connector arms of `doubler_disjunct_connector`. No live card uses them
/// yet, but they share the union path with the two-way "or" form — this locks
/// them so a future simplification dropping those arms is caught. Each of the
/// three disjuncts must become its own controller-scoped branch.
#[test]
fn three_way_oxford_disjunctive_doubler_source() {
    let def = parse_static_line(
            "If a triggered ability of a Shaman, a Wizard, or a Cleric you control triggers, that ability triggers an additional time.",
        )
        .expect("expected DoubleTriggers static");
    let Some(TargetFilter::Or { filters }) = def.affected.as_ref() else {
        panic!("expected a three-branch `Or`, got {:?}", def.affected);
    };
    assert_eq!(
        filters.len(),
        3,
        "expected three disjuncts, got {filters:?}"
    );
    let mut subtypes = Vec::new();
    for branch in filters {
        let TargetFilter::Typed(tf) = branch else {
            panic!("expected Typed disjunct, got {branch:?}");
        };
        assert_eq!(
            tf.controller,
            Some(ControllerRef::You),
            "every disjunct must keep the shared `you control` scope, got {tf:?}"
        );
        for type_filter in &tf.type_filters {
            if let TypeFilter::Subtype(name) = type_filter {
                subtypes.push(name.clone());
            }
        }
    }
    subtypes.sort();
    assert_eq!(
        subtypes,
        vec![
            "Cleric".to_string(),
            "Shaman".to_string(),
            "Wizard".to_string()
        ]
    );
}

/// CR 613.1d + CR 613.4b + CR 613.1f (issue #2363): Grand Master of Flowers —
/// "As long as ~ has seven or more loyalty counters on him, he's a 7/7 Dragon
/// God creature with flying and indestructible."
/// The parser must emit SetPower(7), SetToughness(7), SetCardTypes([Creature]),
/// AddSubtype(Dragon), AddSubtype(God), AddKeyword(Flying),
/// AddKeyword(Indestructible), plus a non-null HasCounters condition.
#[test]
fn grand_master_of_flowers_becomes_777_dragon_god_creature() {
    let text = "As long as ~ has seven or more loyalty counters on him, \
                he's a 7/7 Dragon God creature with flying and indestructible.";
    let def = parse_static_line(text)
        .unwrap_or_else(|| panic!("Grand Master animation static must parse; text = {text:?}"));
    let mods = &def.modifications;

    assert!(
        mods.contains(&ContinuousModification::SetPower { value: 7 }),
        "expected SetPower(7) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::SetToughness { value: 7 }),
        "expected SetToughness(7) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::SetCardTypes {
            core_types: vec![CoreType::Creature]
        }),
        "expected SetCardTypes([Creature]) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddSubtype {
            subtype: "Dragon".to_string()
        }),
        "expected AddSubtype(Dragon) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddSubtype {
            subtype: "God".to_string()
        }),
        "expected AddSubtype(God) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddKeyword {
            keyword: Keyword::Flying
        }),
        "expected AddKeyword(Flying) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddKeyword {
            keyword: Keyword::Indestructible
        }),
        "expected AddKeyword(Indestructible) in {mods:?}"
    );
    assert!(
        def.condition.is_some(),
        "expected a HasCounters condition (loyalty counter threshold); got None"
    );
}

#[test]
fn goddric_celebration_grants_complete_dragon_characteristics() {
    let text = "Celebration — As long as two or more nonland permanents entered the battlefield under your control this turn, ~ is a Dragon with base power and toughness 4/4, flying, and \"{R}: Dragons you control get +1/+0 until end of turn.\" (It loses all other creature types.)";
    let def = parse_static_line(text).expect("Goddric Celebration static must parse");
    let mods = &def.modifications;
    assert!(mods.contains(&ContinuousModification::RemoveAllSubtypes {
        set: SubtypeSet::Creature
    }));
    assert!(mods.contains(&ContinuousModification::AddSubtype {
        subtype: "Dragon".to_string()
    }));
    assert!(mods.contains(&ContinuousModification::SetPower { value: 4 }));
    assert!(mods.contains(&ContinuousModification::SetToughness { value: 4 }));
    assert!(mods.contains(&ContinuousModification::AddKeyword {
        keyword: Keyword::Flying
    }));
    assert!(mods.iter().any(|modification| matches!(
        modification,
        ContinuousModification::GrantAbility { definition }
            if definition.kind == AbilityKind::Activated
    )));
    assert!(!mods.contains(&ContinuousModification::AddPower { value: 1 }));
    assert!(def.condition.is_some());
}

/// CR 613.1d + CR 613.4b + CR 613.1f (issue #2363): "she's a" gendered pronoun
/// variant — confirms the parser accepts feminine pronouns on cards like future
/// Planeswalkers that become creatures.
#[test]
fn gendered_pronoun_she_becomes_creature_static() {
    let text = "As long as ~ has three or more loyalty counters on her, \
                she's a 3/3 Warrior creature with first strike.";
    let def = parse_static_line(text)
        .unwrap_or_else(|| panic!("gendered she's-a animation static must parse; text = {text:?}"));
    let mods = &def.modifications;

    assert!(
        mods.contains(&ContinuousModification::SetPower { value: 3 }),
        "expected SetPower(3) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::SetToughness { value: 3 }),
        "expected SetToughness(3) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::SetCardTypes {
            core_types: vec![CoreType::Creature]
        }),
        "expected SetCardTypes([Creature]) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddSubtype {
            subtype: "Warrior".to_string()
        }),
        "expected AddSubtype(Warrior) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddKeyword {
            keyword: Keyword::FirstStrike
        }),
        "expected AddKeyword(FirstStrike) in {mods:?}"
    );
    assert!(
        def.condition.is_some(),
        "expected a HasCounters condition; got None"
    );
}

/// CR 613.1d + CR 613.4b + CR 613.1f: neutral-plural "they're a" pronoun
/// variant stays on the same composable animation path as he/she/it forms.
#[test]
fn neutral_plural_pronoun_they_becomes_creature_static() {
    let text = "they're a 4/4 Angel creature with vigilance.";
    let def = parse_static_line(text).unwrap_or_else(|| {
        panic!("neutral-plural they're-a animation static must parse; text = {text:?}")
    });
    let mods = &def.modifications;

    assert!(
        mods.contains(&ContinuousModification::SetPower { value: 4 }),
        "expected SetPower(4) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::SetToughness { value: 4 }),
        "expected SetToughness(4) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::SetCardTypes {
            core_types: vec![CoreType::Creature]
        }),
        "expected SetCardTypes([Creature]) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddSubtype {
            subtype: "Angel".to_string()
        }),
        "expected AddSubtype(Angel) in {mods:?}"
    );
    assert!(
        mods.contains(&ContinuousModification::AddKeyword {
            keyword: Keyword::Vigilance
        }),
        "expected AddKeyword(Vigilance) in {mods:?}"
    );
}

/// CR 101.2 + CR 109.2 + CR 601.3 + CR 602.5 + CR 605.1a: Verbatim full-card
/// parse verification for all 4 cards in the temporal-prefix cast+activate
/// prohibition class: Yuriko, Blade of the Mighty; Hand to Hand; Grand Abolisher;
/// and Myrel, Shield of Argive. Verifies exact paired `CantCastDuring` +
/// `CantActivateDuring` AST shapes, `affected` filters (including CR 109.2
/// `InZone(Battlefield)`), `ActivationExemption`, zero `Unimplemented` effects,
/// and zero `parse_warnings` (`swallow_check`).
#[test]
fn parses_temporal_prefix_cast_activate_class_verbatim() {
    // 1. Yuriko, Blade of the Mighty
    let yuriko_oracle = "During combat, players can't cast spells or activate abilities that aren't mana abilities.\nWhenever a creature you control attacks a player alone, it gains double strike until end of turn.";
    let yuriko = parse_oracle_text(
        yuriko_oracle,
        "Yuriko, Blade of the Mighty",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Samurai".to_string()],
    );
    assert!(
        yuriko.parse_warnings.is_empty(),
        "Yuriko must emit zero parse_warnings, got {:?}",
        yuriko.parse_warnings
    );
    assert_eq!(
        yuriko.statics.len(),
        2,
        "Yuriko must emit 2 statics (CantCastDuring + CantActivateDuring), got {:?}",
        yuriko.statics
    );
    assert_eq!(
        yuriko.statics[0].mode,
        StaticMode::CantCastDuring {
            who: ProhibitionScope::AllPlayers,
            when: CastingProhibitionCondition::DuringCombat,
        }
    );
    assert_eq!(yuriko.statics[0].affected, None);
    assert_eq!(
        yuriko.statics[1].mode,
        StaticMode::CantActivateDuring {
            who: ProhibitionScope::AllPlayers,
            when: CastingProhibitionCondition::DuringCombat,
            exemption: ActivationExemption::ManaAbilities,
        }
    );
    assert_eq!(yuriko.statics[1].affected, None);
    assert_eq!(
        yuriko.triggers.len(),
        1,
        "Yuriko must also parse her attack-alone trigger"
    );
    let yuriko_exec = yuriko.triggers[0]
        .execute
        .as_deref()
        .expect("Yuriko's attack-alone trigger must carry an execute body");
    match &*yuriko_exec.effect {
        Effect::GenericEffect {
            static_abilities, ..
        } => assert!(
            static_abilities.iter().any(|def| {
                def.modifications
                    .contains(&ContinuousModification::AddKeyword {
                        keyword: Keyword::DoubleStrike,
                    })
            }),
            "Yuriko's attack-alone trigger must grant DoubleStrike, got {:?}",
            static_abilities
        ),
        other => panic!(
            "expected Effect::GenericEffect granting DoubleStrike for Yuriko's trigger, got {other:?}"
        ),
    }

    // 2. Hand to Hand
    let hth_oracle = "During combat, players can't cast instant spells or activate abilities that aren't mana abilities.";
    let hth = parse_oracle_text(
        hth_oracle,
        "Hand to Hand",
        &[],
        &["Enchantment".to_string()],
        &[],
    );
    assert!(
        hth.parse_warnings.is_empty(),
        "Hand to Hand must emit zero parse_warnings, got {:?}",
        hth.parse_warnings
    );
    assert_eq!(hth.statics.len(), 2, "Hand to Hand must emit 2 statics");
    assert_eq!(
        hth.statics[0].mode,
        StaticMode::CantCastDuring {
            who: ProhibitionScope::AllPlayers,
            when: CastingProhibitionCondition::DuringCombat,
        }
    );
    assert_eq!(
        hth.statics[0].affected,
        Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)))
    );
    assert_eq!(
        hth.statics[1].mode,
        StaticMode::CantActivateDuring {
            who: ProhibitionScope::AllPlayers,
            when: CastingProhibitionCondition::DuringCombat,
            exemption: ActivationExemption::ManaAbilities,
        }
    );
    assert_eq!(hth.statics[1].affected, None);

    // 3. Grand Abolisher & 4. Myrel, Shield of Argive
    let expected_bf_types = TargetFilter::Or {
        filters: vec![
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact).properties(vec![
                FilterProp::InZone {
                    zone: Zone::Battlefield,
                },
            ])),
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature).properties(vec![
                FilterProp::InZone {
                    zone: Zone::Battlefield,
                },
            ])),
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Enchantment).properties(vec![
                FilterProp::InZone {
                    zone: Zone::Battlefield,
                },
            ])),
        ],
    };

    let abolisher_oracle = "During your turn, your opponents can't cast spells or activate abilities of artifacts, creatures, or enchantments.";
    let abolisher = parse_oracle_text(
        abolisher_oracle,
        "Grand Abolisher",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Cleric".to_string()],
    );
    assert!(
        abolisher.parse_warnings.is_empty(),
        "Grand Abolisher must emit zero parse_warnings, got {:?}",
        abolisher.parse_warnings
    );
    assert_eq!(
        abolisher.statics.len(),
        2,
        "Grand Abolisher must emit 2 statics"
    );
    assert_eq!(
        abolisher.statics[0].mode,
        StaticMode::CantCastDuring {
            who: ProhibitionScope::Opponents,
            when: CastingProhibitionCondition::DuringYourTurn,
        }
    );
    assert_eq!(abolisher.statics[0].affected, None);
    assert_eq!(
        abolisher.statics[1].mode,
        StaticMode::CantActivateDuring {
            who: ProhibitionScope::Opponents,
            when: CastingProhibitionCondition::DuringYourTurn,
            exemption: ActivationExemption::None,
        }
    );
    assert_eq!(
        abolisher.statics[1].affected,
        Some(expected_bf_types.clone())
    );

    let myrel_oracle = "During your turn, your opponents can't cast spells or activate abilities of artifacts, creatures, or enchantments.\nWhenever Myrel attacks, create X 1/1 colorless Soldier artifact creature tokens, where X is the number of Soldiers you control.";
    let myrel = parse_oracle_text(
        myrel_oracle,
        "Myrel, Shield of Argive",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Soldier".to_string()],
    );
    assert!(
        myrel.parse_warnings.is_empty(),
        "Myrel must emit zero parse_warnings, got {:?}",
        myrel.parse_warnings
    );
    assert_eq!(myrel.statics.len(), 2, "Myrel must emit 2 statics");
    assert_eq!(
        myrel.statics[0].mode,
        StaticMode::CantCastDuring {
            who: ProhibitionScope::Opponents,
            when: CastingProhibitionCondition::DuringYourTurn,
        }
    );
    assert_eq!(
        myrel.statics[1].mode,
        StaticMode::CantActivateDuring {
            who: ProhibitionScope::Opponents,
            when: CastingProhibitionCondition::DuringYourTurn,
            exemption: ActivationExemption::None,
        }
    );
    assert_eq!(myrel.statics[1].affected, Some(expected_bf_types));
    assert_eq!(
        myrel.triggers.len(),
        1,
        "Myrel must parse her Soldier-token attack trigger"
    );
    let myrel_exec = myrel.triggers[0]
        .execute
        .as_deref()
        .expect("Myrel's attack trigger must carry an execute body");
    match &*myrel_exec.effect {
        Effect::Token {
            name, types, count, ..
        } => {
            assert_eq!(name, "Soldier");
            assert!(types.iter().any(|ty| ty == "Artifact"));
            assert!(types.iter().any(|ty| ty == "Creature"));
            assert!(types.iter().any(|ty| ty == "Soldier"));
            assert!(
                !matches!(count, QuantityExpr::Fixed { .. }),
                "Myrel's token count must be dynamic (X Soldiers you control), got {count:?}"
            );
        }
        other => panic!("expected Effect::Token for Myrel's attack trigger, got {other:?}"),
    }
}
