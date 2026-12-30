use engine::ai_support::legal_actions;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::casting::{
    spell_cost_projections, spell_has_legal_targets_with_probe, PriorityCastProbe,
};
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::keywords::has_keyword;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ContinuousModification, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind, KeywordMatch};
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

fn offer_projections(state: &GameState, spell: ObjectId) -> usize {
    let probe = PriorityCastProbe::new(state, P0);
    let before = spell_cost_projections();
    let offered = spell_has_legal_targets_with_probe(probe.state(), spell, P0, Some(&probe));
    let projections = spell_cost_projections() - before;
    assert!(offered, "expected a legal target in the cast offer");
    projections
}

fn assert_cast_offered(state: &GameState, spell: ObjectId) {
    assert!(legal_actions(state).iter().any(|action| matches!(
        action,
        GameAction::CastSpell { object_id, .. } if *object_id == spell
    )));
}

fn announce_spear(runner: &mut GameRunner, spear: ObjectId, target: TargetRef) {
    assert_cast_offered(runner.state(), spear);
    runner
        .act(GameAction::CastSpell {
            object_id: spear,
            card_id: runner.state().objects[&spear].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announce Searing Spear");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(target_slots[0].legal_targets.contains(&target));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("choose Spear target");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
}

#[test]
fn sink_stack_candidate_needs_no_projection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sink = scenario.add_real_card(P0, "Sink into Stupor", Zone::Hand, db);
    let ritual = scenario.add_real_card(P1, "Dark Ritual", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Black);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).expect("pass to P1");
    let mut committed = runner.cast(ritual).commit();
    if matches!(
        committed.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ) {
        committed.act(GameAction::PassPriority).expect("pass to P0");
    }
    assert!(matches!(
        committed.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(committed.state().stack.back().unwrap().id, ritual);
    assert!(committed.state().transient_continuous_effects.is_empty());
    assert_eq!(offer_projections(committed.state(), sink), 0);
    assert_cast_offered(committed.state(), sink);

    // The sole legal target is elected automatically during announcement.
    let card_id = committed.state().objects[&sink].card_id;
    committed
        .act(GameAction::CastSpell {
            object_id: sink,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announce Sink into Stupor");
    assert!(matches!(
        committed.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let pending = committed
        .state()
        .pending_cast
        .as_ref()
        .expect("pending Sink");
    assert_eq!(pending.object_id, sink);
    assert_eq!(
        declared_targets_in_chain(&pending.ability),
        [TargetRef::Object(ritual)]
    );
}

fn resolve_saga_chapter_one(runner: &mut GameRunner, saga: ObjectId) {
    runner
        .act(GameAction::PlayLand {
            object_id: saga,
            card_id: runner.state().objects[&saga].card_id,
        })
        .expect("play Saga");
    assert_eq!(
        runner
            .state()
            .stack
            .back()
            .expect("chapter I trigger")
            .source_id,
        saga
    );
    runner
        .act(GameAction::PassPriority)
        .expect("pass to opponent");
    runner
        .act(GameAction::PassPriority)
        .expect("resolve chapter I");
    assert!(runner.state().stack.is_empty());
    assert!(runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| {
            effect.source_id == saga
                && effect.affected == TargetFilter::SpecificObject { id: saga }
                && matches!(
                    &effect.modifications[..],
                    [ContinuousModification::GrantAbility { .. }]
                )
        }));
}

#[test]
fn saga_activated_grant_needs_no_projection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let saga = scenario.add_real_card(P0, "Urza's Saga", Zone::Hand, db);
    let spear = scenario.add_real_card(P0, "Searing Spear", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();

    resolve_saga_chapter_one(&mut runner, saga);
    assert_eq!(offer_projections(runner.state(), spear), 0);
    announce_spear(&mut runner, spear, TargetRef::Player(P1));
}

#[test]
fn shadowspear_keyword_removal_needs_no_projection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shadowspear = scenario.add_real_card(P0, "Shadowspear", Zone::Battlefield, db);
    let bogle = scenario.add_real_card(P1, "Slippery Bogle", Zone::Battlefield, db);
    let spear = scenario.add_real_card(P0, "Searing Spear", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();

    assert!(has_keyword(
        &runner.state().objects[&bogle],
        &Keyword::Hexproof
    ));
    runner.activate(shadowspear, 0).resolve();
    assert!(runner.state().stack.is_empty());
    assert!(!has_keyword(
        &runner.state().objects[&bogle],
        &Keyword::Hexproof
    ));
    assert!(runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| {
            effect.source_id == shadowspear
                && effect
                    .affected_recipient
                    .is_some_and(|recipient| recipient.object_id == bogle)
        }));
    assert_eq!(offer_projections(runner.state(), spear), 0);
    announce_spear(&mut runner, spear, TargetRef::Object(bogle));
}

#[test]
fn skullcrack_player_rule_needs_no_projection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skullcrack = scenario.add_real_card(P0, "Skullcrack", Zone::Hand, db);
    let spear = scenario.add_real_card(P0, "Searing Spear", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();

    let outcome = runner.cast(skullcrack).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -3);
    assert!(runner.state().stack.is_empty());
    for id in [P0, P1] {
        assert!(runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|effect| {
                effect.affected == TargetFilter::SpecificPlayer { id }
                    && matches!(
                        &effect.modifications[..],
                        [ContinuousModification::AddStaticMode {
                            mode: StaticMode::CantGainLife,
                        }]
                    )
            }));
    }
    assert_eq!(offer_projections(runner.state(), spear), 0);
    announce_spear(&mut runner, spear, TargetRef::Player(P1));
}

#[test]
fn soul_sculptor_effect_keeps_projection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario.add_real_card(P0, "Soul Sculptor", Zone::Battlefield, db);
    let bogle = scenario.add_real_card(P1, "Slippery Bogle", Zone::Battlefield, db);
    let spear = scenario.add_real_card(P0, "Searing Spear", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::White);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();

    assert_eq!(offer_projections(runner.state(), spear), 0);
    // The opponent's Bogle cannot be targeted by the Sculptor. Use the
    // Sculptor itself to resolve the type- and ability-changing effect.
    runner
        .activate(sculptor, 0)
        .target_object(sculptor)
        .resolve();
    assert!(runner.state().stack.is_empty());
    let effect_id = runner
        .state()
        .transient_continuous_effects
        .iter()
        .find(|effect| effect.source_id == sculptor)
        .expect("Sculptor effect resolved")
        .id;

    assert!(
        offer_projections(runner.state(), spear) > 0,
        "expected a detached projection"
    );
    assert!(has_keyword(
        &runner.state().objects[&bogle],
        &Keyword::Hexproof
    ));
    announce_spear(&mut runner, spear, TargetRef::Player(P1));
    assert!(runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| effect.id == effect_id));
}

#[test]
fn shadowspear_removal_ends_when_the_permanent_blinks() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shadowspear = scenario.add_real_card(P0, "Shadowspear", Zone::Battlefield, db);
    let bogle = scenario.add_real_card(P1, "Slippery Bogle", Zone::Battlefield, db);
    let flicker = scenario.add_real_card(P0, "Flicker of Fate", Zone::Hand, db);
    let spear = scenario.add_real_card(P0, "Searing Spear", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let mut runner = scenario.build();

    runner.activate(shadowspear, 0).resolve();
    assert!(!has_keyword(
        &runner.state().objects[&bogle],
        &Keyword::Hexproof
    ));

    // CR 400.7: the blinked Bogle is a new object, so Shadowspear's removal,
    // bound to the old one, no longer applies to it.
    runner.cast(flicker).target_object(bogle).resolve();
    assert!(runner.state().stack.is_empty());
    let returned = runner
        .state()
        .battlefield_phased_in_ids()
        .into_iter()
        .find(|id| runner.state().objects[id].name == "Slippery Bogle")
        .expect("Bogle returns to the battlefield");
    assert!(has_keyword(
        &runner.state().objects[&returned],
        &Keyword::Hexproof
    ));
    // CR 702.11b: a hexproof permanent can't be the target of its opponent's spell.
    runner
        .act(GameAction::CastSpell {
            object_id: spear,
            card_id: runner.state().objects[&spear].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announce Searing Spear");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Player(P1)));
    assert!(!target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(returned)));
}

#[test]
fn split_spell_uses_elected_half_against_mana_value_protection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let saga = scenario.add_real_card(P0, "Urza's Saga", Zone::Hand, db);
    let dead = scenario.add_real_card(P0, "Dead", Zone::Hand, db);
    let skulk = scenario.add_real_card(P1, "Mistmeadow Skulk", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();
    resolve_saga_chapter_one(&mut runner, saga);

    // CR 709.4b: The split card has combined mana value 4 in hand.
    assert_eq!(runner.state().objects[&dead].effective_mana_value(), 4);
    assert_cast_offered(runner.state(), dead);
    runner
        .act(GameAction::CastSpell {
            object_id: dead,
            card_id: runner.state().objects[&dead].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Dead // Gone");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModalFaceChoice { player: P0, object_id, .. } if object_id == dead
    ));
    // CR 709.3a + CR 702.16b: Dead (MV 1) can target Skulk. Gone (MV 3) cannot.
    let faces: Vec<_> = legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseModalFace { back_face } => Some(back_face),
            _ => None,
        })
        .collect();
    assert_eq!(faces, [false]);
    runner
        .act(GameAction::ChooseModalFace { back_face: false })
        .expect("elect Dead");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let spell = runner.state().stack.back().expect("Dead on the stack");
    assert_eq!(spell.id, dead);
    assert_eq!(
        declared_targets_in_chain(spell.ability().expect("Dead's spell ability")),
        [TargetRef::Object(skulk)]
    );
}

#[test]
fn shay_cormac_mixed_keyword_removal_keeps_projection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shay = scenario.add_real_card(P0, "Shay Cormac", Zone::Battlefield, db);
    let bogle = scenario.add_real_card(P1, "Slippery Bogle", Zone::Battlefield, db);
    let spear = scenario.add_real_card(P0, "Searing Spear", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();

    assert_eq!(offer_projections(runner.state(), spear), 0);
    runner.activate(shay, 0).resolve();
    assert!(runner.state().stack.is_empty());
    assert!(!has_keyword(
        &runner.state().objects[&bogle],
        &Keyword::Hexproof
    ));

    // CR 611.2c: Shay's resolved effect is bound to the affected permanent.
    let effects = &runner.state().transient_continuous_effects;
    assert_eq!(
        effects.len(),
        1,
        "expected a single installed Shay Cormac effect"
    );
    let effect = &effects[0];
    assert_eq!(effect.source_id, shay);
    assert_eq!(effect.affected, TargetFilter::SpecificObject { id: bogle });
    assert!(effect.affected_recipient.is_some_and(
        |recipient| recipient.object_id == bogle && recipient.is_current(runner.state())
    ));
    for keyword in [
        KeywordMatch::Concrete(Keyword::Hexproof),
        KeywordMatch::Concrete(Keyword::Indestructible),
        KeywordMatch::Kind(KeywordKind::Protection),
        KeywordMatch::Concrete(Keyword::Shroud),
        KeywordMatch::Kind(KeywordKind::Ward),
    ] {
        assert!(effect
            .modifications
            .contains(&ContinuousModification::RemoveKeyword { keyword }));
    }
    assert!(
        offer_projections(runner.state(), spear) > 0,
        "an unadmitted removal in the mixed effect requires projection"
    );
    announce_spear(&mut runner, spear, TargetRef::Object(bogle));
}

#[test]
fn archmages_charm_offer_needs_no_projection_and_cannot_counter_itself() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for opposing_spell in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let charm = scenario.add_real_card(P0, "Archmage's Charm", Zone::Hand, db);
        let ritual = scenario.add_real_card(P1, "Dark Ritual", Zone::Hand, db);
        scenario.add_basic_land(P1, ManaColor::Black);
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Blue);
        }
        let mut runner = scenario.build();
        if opposing_spell {
            runner.act(GameAction::PassPriority).expect("pass to P1");
            let mut committed = runner.cast(ritual).commit();
            if matches!(
                committed.state().waiting_for,
                WaitingFor::Priority { player: P1 }
            ) {
                committed.act(GameAction::PassPriority).expect("pass to P0");
            }
            assert_eq!(committed.state().stack.back().unwrap().id, ritual);
        } else {
            assert!(runner.state().stack.is_empty());
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(
            offer_projections(runner.state(), charm),
            0,
            "opposing spell: {opposing_spell}"
        );
        assert_cast_offered(runner.state(), charm);

        runner
            .act(GameAction::CastSpell {
                object_id: charm,
                card_id: runner.state().objects[&charm].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            })
            .expect("announce Archmage's Charm");
        assert_eq!(runner.state().stack.back().unwrap().id, charm);
        let WaitingFor::ModeChoice {
            player,
            pending_cast,
            unavailable_modes,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Charm's mode prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(pending_cast.object_id, charm);
        // CR 115.5 + CR 700.2a: Only Ritual can enable the counter mode.
        assert_eq!(
            unavailable_modes
                .contains(&engine::types::game_state::UnavailableMode::no_legal_target(0)),
            !opposing_spell,
            "counter mode"
        );
        assert!(
            !engine::types::game_state::UnavailableMode::contains_index(unavailable_modes, 1),
            "draw mode"
        );
    }
}

#[test]
fn split_spell_uses_elected_half_against_color_protection() {
    let db = crate::support::shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let assault = scenario.add_real_card(P0, "Assault", Zone::Hand, db);
    let crusader = scenario.add_real_card(P1, "Mirran Crusader", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();

    runner
        .act(GameAction::CastSpell {
            object_id: assault,
            card_id: runner.state().objects[&assault].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Assault // Battery");
    runner
        .act(GameAction::ChooseModalFace { back_face: false })
        .expect("elect Assault");
    // CR 709.3b + CR 702.16b: only red Assault exists on the stack, so
    // Battery's green doesn't stop it from targeting the Crusader.
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(crusader)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(crusader)),
        })
        .expect("target Mirran Crusader");
    let spell = runner.state().stack.back().expect("Assault on the stack");
    assert_eq!(spell.id, assault);
    assert_eq!(
        declared_targets_in_chain(spell.ability().expect("Assault's spell ability")),
        [TargetRef::Object(crusader)]
    );
}
