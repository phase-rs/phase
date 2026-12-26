//! Spend-restriction cluster: face-down casts and turn-face-up / door-unlock
//! special actions on produced mana.
//!
//! Cards in the cluster:
//!   - Creeping Peeper — "{T}: Add {U}. Spend this mana only to cast an
//!     enchantment spell, unlock a door, or turn a permanent face up."
//!   - Overgrown Zealot — "{T}: Add two mana of any one color. Spend this mana
//!     only to turn permanents face up."
//!   - Tin Street Gossip — "{T}: Add {R}{G}. Spend this mana only to cast
//!     face-down spells or to turn creatures face up."
//!
//! CR 106.6 (restricted mana spend) + CR 708.4 (face-down spell) + CR 116.2b /
//! CR 702.37e (turn-face-up special action) + CR 116.2m / CR 709.5e (door
//! unlock).
//!
//! These tests drive the mana-payment route — `ManaPool::spend_for` with a
//! `PaymentContext` — proving the produced unit is CONSUMED for a legal spend
//! and WITHHELD for an illegal one.
//!
//! All four restriction halves are now LIVE on a production payment path:
//!
//! - The spell-type half (`OnlyForSpellType`, Creeping Peeper's enchantment
//!   branch), the door-unlock half (`OnlyForSpecialAction(UnlockDoor)`), and the
//!   turn-face-up half (`OnlyForSpecialAction(TurnFaceUp)`, Overgrown Zealot) all
//!   reach `spend_for` through real production sites — `can_pay_for_spell` /
//!   `pay_cost_*` for casts, and `pay_special_action_mana_cost_with_resume` for
//!   both door unlock (CR 116.2m) and turn-face-up (CR 116.2b, emitted by the
//!   `GameAction::TurnFaceUp` handler after `game::morph::turn_face_up_prepare`
//!   derives the morph/disguise/manifest cost) — so the `spend_for` assertion
//!   exercises the same `ManaRestriction::allows` decision a full `apply()`
//!   cast / unlock / turn-up makes.
//!
//! - The face-down-cast half (`OnlyForFaceDownSpell`, Tin Street Gossip) went
//!   live with morph/disguise face-down spell casting (CR 708.4 / CR 702.37c):
//!   `GameAction::CastSpell` on a Morph/Megamorph/Disguise card offers a face-down
//!   cast (`AlternativeCastKeyword::FaceDown`), and `build_spell_meta` derives
//!   `SpellMeta.is_face_down = obj.face_down && obj.back_face.is_some()` — true
//!   only for the blank 2/2 that `continue_cast_face_down` produced. The gate now
//!   CONSUMES the produced unit for a real face-down cast (end-to-end coverage:
//!   `engine_tests::tin_street_gossip_restricted_mana_funds_face_down_cast`) while
//!   still correctly REJECTING a normal face-up cast and an exile-concealment cast
//!   (foretell/hideaway, whose `obj.face_down = true` but which are cast face up,
//!   CR 702.143c, so they carry no `back_face` and report `is_face_down = false`).
//!
//! Revert-proof: each assertion flips if the corresponding gate is reverted —
//! see the per-test notes.

use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    CostXSymbol, ManaPool, ManaRestriction, ManaType, ManaUnit, PaymentContext, SpecialAction,
    SpellMeta,
};

fn spell(types: &[&str], is_face_down: bool) -> SpellMeta {
    SpellMeta {
        types: types.iter().map(|s| s.to_string()).collect(),
        is_face_down,
        ..SpellMeta::default()
    }
}

/// Tin Street Gossip: "spend this mana only to cast face-down spells" — the
/// `OnlyForFaceDownSpell` half. `SpellMeta.is_face_down` is derived by
/// `build_spell_meta` as `obj.face_down && obj.back_face.is_some()` — true only
/// for the blank 2/2 that a morph/disguise face-down cast produced (CR 708.4 /
/// CR 702.37c), false for a normal face-up cast and for an exile-concealment cast
/// (foretell/hideaway, whose `obj.face_down = true` but which is cast face up,
/// CR 702.143c, so it carries no `back_face`). This is the restriction-level unit
/// check: the gate REJECTS every non-face-down production payment context
/// (face-up cast, door unlock, ability activation) and ACCEPTS a face-down cast.
/// The full production payment path (`GameAction::CastSpell` → face-down offer →
/// funded by Tin Street's restricted mana) is covered end-to-end by
/// `engine_tests::tin_street_gossip_restricted_mana_funds_face_down_cast`.
///
/// Revert-proof: if `allows_spell` for `OnlyForFaceDownSpell` were changed to
/// ignore `meta.is_face_down` (e.g. return `true`), the face-up `Spell`
/// rejection (A1) would flip — the unit would be wrongly consumed.
#[test]
fn face_down_spell_mana_rejects_every_production_context() {
    let source = ObjectId(1);
    let make_pool = || {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit::new(
            ManaType::Red,
            source,
            false,
            vec![ManaRestriction::OnlyForFaceDownSpell],
        ));
        pool
    };

    // ILLEGAL (A1): a normal face-up creature cast — its `Spell` context carries
    // `is_face_down = false`, so the unit is withheld.
    let face_up = spell(&["Creature"], false);
    let mut pool = make_pool();
    assert!(
        pool.spend_for(ManaType::Red, &PaymentContext::Spell(&face_up))
            .is_none(),
        "face-down-only mana must not pay a normal face-up cast"
    );
    assert_eq!(pool.total(), 1, "the unit must remain unspent");

    // ILLEGAL: an unrelated door-unlock special action — the unit is withheld.
    let mut pool = make_pool();
    assert!(
        pool.spend_for(
            ManaType::Red,
            &PaymentContext::SpecialAction {
                action: SpecialAction::UnlockDoor,
                cost_x: CostXSymbol::Absent
            }
        )
        .is_none(),
        "face-down-only mana must not pay a door-unlock special action"
    );
    assert_eq!(pool.total(), 1);

    // ILLEGAL: an ability activation — the unit is withheld.
    let mut pool = make_pool();
    assert!(
        pool.spend_for(
            ManaType::Red,
            &PaymentContext::Activation {
                source_types: &["Creature".to_string()],
                source_subtypes: &[],
                ability_tag: None,
                granted_mana_spending: None,
                mana_color_constraint:
                    engine::types::mana::ActivationManaColorConstraint::Unrestricted,
            }
        )
        .is_none(),
        "face-down-only mana must not pay an ability activation"
    );
    assert_eq!(pool.total(), 1);

    // The genuine face-down CAST (CR 708.4 / CR 702.37c) is the only legal
    // context; confirm the gate accepts it at the restriction level. The
    // production path that reaches this with `is_face_down = true` is a
    // morph/disguise face-down cast (`build_spell_meta` sets it for the blank
    // 2/2), exercised end-to-end in
    // `engine_tests::tin_street_gossip_restricted_mana_funds_face_down_cast`.
    assert!(ManaRestriction::OnlyForFaceDownSpell
        .allows(&PaymentContext::Spell(&spell(&["Creature"], true))));
}

/// Creeping Peeper: "spend this mana only to cast an enchantment spell, unlock a
/// door, or turn a permanent face up" — the runtime
/// `Any([SpellType("Enchantment"), OnlyForSpecialAction(UnlockDoor),
/// OnlyForSpecialAction(TurnFaceUp)])`. Drives `spend_for`: an enchantment cast
/// consumes the {U}; a non-enchantment cast withholds it.
///
/// Revert-proof: if the `SpellType("Enchantment")` branch were dropped from the
/// disjunction, the enchantment cast would no longer be payable and its
/// assertion would flip.
#[test]
fn creeping_peeper_mana_consumes_for_enchantment_not_creature() {
    let source = ObjectId(2);
    let restriction = ManaRestriction::OnlyForAny(vec![
        ManaRestriction::OnlyForSpellType("Enchantment".to_string()),
        ManaRestriction::OnlyForSpecialAction(SpecialAction::UnlockDoor),
        ManaRestriction::OnlyForSpecialAction(SpecialAction::TurnFaceUp),
    ]);
    let make_pool = || {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit::new(
            ManaType::Blue,
            source,
            false,
            vec![restriction.clone()],
        ));
        pool
    };

    // LEGAL: an enchantment cast — the {U} is consumed.
    let enchantment = spell(&["Enchantment"], false);
    let mut pool = make_pool();
    let spent = pool.spend_for(ManaType::Blue, &PaymentContext::Spell(&enchantment));
    assert!(
        spent.is_some(),
        "Creeping Peeper's {{U}} must pay an enchantment spell"
    );
    assert_eq!(pool.total(), 0, "the {{U}} must be consumed");

    // ILLEGAL: a (non-enchantment) creature cast — the {U} is withheld.
    let creature = spell(&["Creature"], false);
    let mut pool = make_pool();
    let spent = pool.spend_for(ManaType::Blue, &PaymentContext::Spell(&creature));
    assert!(
        spent.is_none(),
        "Creeping Peeper's {{U}} must not pay a non-enchantment spell"
    );
    assert_eq!(pool.total(), 1, "the {{U}} must remain unspent");
}

/// Creeping Peeper's {U} pays the door-unlock special action (CR 116.2m), the
/// branch a Room's unlock cost routes through
/// (`PaymentContext::SpecialAction(UnlockDoor)`).
///
/// Revert-proof: if the `OnlyForSpecialAction(UnlockDoor)` branch were dropped,
/// this assertion would flip — the unit would no longer pay an unlock.
#[test]
fn creeping_peeper_mana_pays_door_unlock_special_action() {
    let source = ObjectId(3);
    let mut pool = ManaPool::default();
    pool.add(ManaUnit::new(
        ManaType::Blue,
        source,
        false,
        vec![ManaRestriction::OnlyForAny(vec![
            ManaRestriction::OnlyForSpellType("Enchantment".to_string()),
            ManaRestriction::OnlyForSpecialAction(SpecialAction::UnlockDoor),
            ManaRestriction::OnlyForSpecialAction(SpecialAction::TurnFaceUp),
        ])],
    ));
    let spent = pool.spend_for(
        ManaType::Blue,
        &PaymentContext::SpecialAction {
            action: SpecialAction::UnlockDoor,
            cost_x: CostXSymbol::Absent,
        },
    );
    assert!(
        spent.is_some(),
        "Creeping Peeper's {{U}} must pay a door-unlock special action"
    );
    assert_eq!(pool.total(), 0, "the {{U}} must be consumed");
}

/// Overgrown Zealot: "spend this mana only to turn permanents face up" — the
/// `OnlyForSpecialAction(TurnFaceUp)` gate. The `GameAction::TurnFaceUp` handler
/// now charges the morph/disguise/manifest cost through
/// `PaymentContext::SpecialAction(TurnFaceUp)` (CR 116.2b, after
/// `game::morph::turn_face_up_prepare` derives it), so this mana is SPENDABLE on
/// a turn-face-up and correctly WITHHELD for every other production context
/// (spell / activation / door-unlock).
///
/// Revert-proof: the negative arms flip if `allows` for
/// `OnlyForSpecialAction(TurnFaceUp)` started accepting the wrong context; the
/// positive arm flips (unit no longer consumed) if the matching `TurnFaceUp`
/// context were dropped from the gate.
#[test]
fn overgrown_zealot_turn_face_up_mana_rejects_every_live_context() {
    let source = ObjectId(4);
    let make_pool = || {
        let mut pool = ManaPool::default();
        // Overgrown Zealot adds two mana of any one color.
        pool.add(ManaUnit::new(
            ManaType::Green,
            source,
            false,
            vec![ManaRestriction::OnlyForSpecialAction(
                SpecialAction::TurnFaceUp,
            )],
        ));
        pool
    };

    // ILLEGAL: a spell cast (even a face-down one) — the unit is withheld.
    let face_down = spell(&["Creature"], true);
    let mut pool = make_pool();
    assert!(
        pool.spend_for(ManaType::Green, &PaymentContext::Spell(&face_down))
            .is_none(),
        "turn-face-up mana must not pay a spell cast"
    );
    assert_eq!(pool.total(), 1);

    // ILLEGAL: an unrelated door-unlock special action — the unit is withheld.
    let mut pool = make_pool();
    assert!(
        pool.spend_for(
            ManaType::Green,
            &PaymentContext::SpecialAction {
                action: SpecialAction::UnlockDoor,
                cost_x: CostXSymbol::Absent
            }
        )
        .is_none(),
        "turn-face-up mana must not pay a door unlock"
    );
    assert_eq!(pool.total(), 1);

    // LEGAL (CR 116.2b): the matching turn-face-up special action — the unit is
    // consumed. This is a real production payment context now that the
    // `GameAction::TurnFaceUp` handler emits it.
    let mut pool = make_pool();
    let spent = pool.spend_for(
        ManaType::Green,
        &PaymentContext::SpecialAction {
            action: SpecialAction::TurnFaceUp,
            cost_x: CostXSymbol::Absent,
        },
    );
    assert!(
        spent.is_some(),
        "turn-face-up mana must pay a turn-face-up special action"
    );
    assert_eq!(pool.total(), 0, "the unit must be consumed");

    // The gate also accepts the matching context at the restriction level.
    assert!(
        ManaRestriction::OnlyForSpecialAction(SpecialAction::TurnFaceUp).allows(
            &PaymentContext::SpecialAction {
                action: SpecialAction::TurnFaceUp,
                cost_x: CostXSymbol::Absent
            }
        )
    );
}

/// Tin Street Gossip: "spend this mana only to cast face-down spells or to turn
/// creatures face up" — the card's EXACT lowered restriction,
/// `OnlyForAny([OnlyForFaceDownSpell, OnlyForSpecialAction(TurnFaceUp)])`: a DEAD
/// face-down-cast leaf sitting beside a LIVE turn-face-up leaf. The leaf-level
/// tests above pin each half in isolation; this drives `spend_for` at TSG's
/// whole disjunction to prove it cannot over-permit an unrelated face-up cast:
///
///   - the {R} is CONSUMED for the turn-face-up special action — the turn-up leaf
///     makes TSG's mana genuinely usable at runtime for that special action, and
///   - the {R} is WITHHELD for a normal face-up creature cast — neither leaf
///     accepts it: the `FaceDownSpell` leaf takes only a face-down cast
///     (`is_face_down = true`), so the disjunction is not widened into permitting
///     an arbitrary face-up cast (no over-permit).
///
/// Combined with `face_down_spell_mana_rejects_every_production_context` (the
/// `FaceDownSpell` leaf accepts a face-down cast but rejects every other payment
/// context), this is the runtime proof for the lowered OR gate. Both leaves are
/// now production-live, so parser coverage for TSG is green (see
/// `oracle_tests::tin_street_gossip_face_down_or_turn_face_up_is_coverage_supported`).
/// CR 106.6 + CR 708.4 + CR 116.2b + CR 702.37e.
///
/// Revert-proof: drop the `TurnFaceUp` leaf and the disjunction is all-dead — the
/// turn-face-up spend (A) no longer consumes, so its assert flips; make the
/// disjunction wrongly accept a normal cast and the withhold (B) flips.
#[test]
fn tin_street_gossip_disjunction_consumes_for_turn_face_up_not_cast() {
    let source = ObjectId(5);
    let restriction = ManaRestriction::OnlyForAny(vec![
        ManaRestriction::OnlyForFaceDownSpell,
        ManaRestriction::OnlyForSpecialAction(SpecialAction::TurnFaceUp),
    ]);
    // Tin Street Gossip adds {R}{G}; the restriction rides each produced unit.
    // Drive the {R} unit — the {G} carries the identical restriction.
    let make_pool = || {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit::new(
            ManaType::Red,
            source,
            false,
            vec![restriction.clone()],
        ));
        pool
    };

    // LEGAL (A, CR 116.2b): the live turn-face-up special action — the {R} is
    // consumed. The dead `FaceDownSpell` leaf does not interfere with the live
    // special-action branch at runtime.
    let mut pool = make_pool();
    let spent = pool.spend_for(
        ManaType::Red,
        &PaymentContext::SpecialAction {
            action: SpecialAction::TurnFaceUp,
            cost_x: CostXSymbol::Absent,
        },
    );
    assert!(
        spent.is_some(),
        "Tin Street Gossip's {{R}} must pay a turn-face-up special action (live branch)"
    );
    assert_eq!(pool.total(), 0, "the {{R}} must be consumed");

    // ILLEGAL (B): a normal face-up creature cast — the disjunction withholds the
    // {R}. The dead `FaceDownSpell` leaf does not widen the restriction into
    // permitting arbitrary casts (no over-permit).
    let face_up = spell(&["Creature"], false);
    let mut pool = make_pool();
    assert!(
        pool.spend_for(ManaType::Red, &PaymentContext::Spell(&face_up))
            .is_none(),
        "Tin Street Gossip's {{R}} must not pay a normal face-up cast"
    );
    assert_eq!(pool.total(), 1, "the {{R}} must remain unspent");
}

/// CR 106.6 + CR 702.37e: a prohibition on casting a nonartifact spell
/// permits a morph payment, while a permission limited to casts or activations
/// excludes it. Both real mana abilities produce the same blue pip.
#[test]
fn negative_spell_restriction_pays_willbender_while_positive_restriction_does_not() {
    use crate::support::shared_card_db;
    use engine::ai_support::{legal_actions, legal_actions_full};
    use engine::game::engine::EngineError;
    use engine::game::scenario::{GameScenario, P0};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::actions::{AlternativeCastDecision, GameAction};
    use engine::types::events::GameEvent;
    use engine::types::game_state::{CastingVariant, WaitingFor};
    use engine::types::mana::ManaColor;
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    for (name, oracle, toughness, can_turn_up) in [
        (
            "Guidelight Optimizer",
            "{T}: Add {U}. Spend this mana only to cast an artifact spell or activate an ability.",
            1,
            false,
        ),
        (
            "Hydraulic Helper",
            "Defender
{T}: Add {U}. This mana can't be spent to cast a nonartifact spell.",
            3,
            true,
        ),
    ] {
        let db = shared_card_db().expect("integration card fixture");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        let willbender = scenario.add_real_card(P0, "Willbender", Zone::Hand, db);
        let producer = scenario
            .add_creature_from_oracle(P0, name, 2, toughness, oracle)
            .as_artifact_creature()
            .with_subtypes(vec!["Robot"])
            .id();
        let mountain = scenario.add_basic_land(P0, ManaColor::Red);
        scenario.with_mana_pool(
            P0,
            (0..3)
                .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();

        runner
            .cast(willbender)
            .casting_variant(CastingVariant::FaceDown)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .resolve();
        let card = &runner.state().objects[&willbender];
        assert_eq!(card.zone, Zone::Battlefield);
        assert!(
            card.face_down,
            "Willbender must resolve as a face-down creature"
        );
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().players[0].mana_pool.total(), 0);

        for source in [producer, mountain] {
            let (_, _, grouped) = legal_actions_full(runner.state());
            let mana_action = grouped[&source]
                .iter()
                .find(|action| match action {
                    GameAction::TapLandForMana { selection, .. }
                    | GameAction::ActivateManaSource { selection } => {
                        selection.source.object_id == source
                    }
                    GameAction::ActivateAbility {
                        source_id,
                        ability_index,
                        ..
                    } => {
                        *source_id == source
                            && engine::types::ability::is_mana_ability(
                                &runner.state().objects[&source].abilities[*ability_index],
                            )
                    }
                    _ => false,
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{name} fixture needs a mana action from {source:?}: {:?}",
                        grouped[&source]
                    )
                })
                .clone();
            runner.act(mana_action).expect("float that source's mana");
        }
        assert!(runner.state().objects[&producer].tapped);
        let pool = &runner.state().players[0].mana_pool;
        assert_eq!(pool.total(), 2);
        assert!(
            pool.units().any(|unit| {
                unit.source_id == producer
                    && unit.color == ManaType::Blue
                    && !unit.restrictions.is_empty()
            }),
            "{name} must produce the only blue pip, and it must be restricted"
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));

        let offered = legal_actions(runner.state()).iter().any(|action| {
            matches!(action, GameAction::TurnFaceUp { object_id, x: Some(0) } if *object_id == willbender)
        });
        let result = runner.act(GameAction::TurnFaceUp {
            object_id: willbender,
            x: Some(0),
        });
        assert_eq!(
            (offered, result.is_ok()),
            (can_turn_up, can_turn_up),
            "{name}: expected turn-face-up offer and payment to agree: {result:?}",
        );

        if can_turn_up {
            let result = result.expect("Hydraulic Helper pays Willbender's blue pip");
            assert!(result.events.iter().any(|event| {
                matches!(event, GameEvent::TurnedFaceUp { object_id, .. } if *object_id == willbender)
            }));
            assert_eq!(runner.state().objects[&willbender].name, "Willbender");
            assert_eq!(runner.state().players[0].mana_pool.total(), 0);
        } else {
            assert!(matches!(result, Err(EngineError::ActionNotAllowed(ref why))
                if why.contains("Cannot pay mana cost")));
            assert_eq!(runner.state().players[0].mana_pool.total(), 2);
        }
        assert_eq!(runner.state().objects[&willbender].face_down, !can_turn_up);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(runner.state().stack.is_empty());
    }
}
