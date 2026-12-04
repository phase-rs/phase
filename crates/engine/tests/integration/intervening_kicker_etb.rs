//! Payment belongs to the entering object, including during a later recheck.
use std::collections::HashSet;

use crate::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{KickerVariant, TargetRef, TriggerCondition};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const JOSU: &str = "Josu Vess, Lich Knight";
const VERIX: &str = "Verix Bladewing";

fn cast(runner: &mut GameRunner, card: ObjectId) {
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id: runner.state().objects[&card].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
}

fn pass_or_order(waiting: &WaitingFor) -> GameAction {
    match waiting {
        WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        other => panic!("unexpected {}", other.variant_name()),
    }
}

fn token_run(name: &str, paid: bool, doubled: bool, blink: bool) {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let card = scenario.add_real_card(P0, name, Zone::Hand, db);
    let (land, cost) = if name == JOSU {
        ("Swamp", 10)
    } else {
        ("Mountain", 7)
    };
    for _ in 0..10 {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    if doubled {
        scenario.add_real_card(P0, "Panharmonicon", Zone::Battlefield, db);
    }
    let shift = blink.then(|| {
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db)
    });
    let mut runner = scenario.build();
    cast(&mut runner, card);
    let mut elections = 0;
    let mut seen = HashSet::new();
    let mut original = None;
    let mut returned = false;
    for _ in 0..80 {
        let state = runner.state();
        let source = &state.objects[&card];
        for entry in &state.stack {
            if entry.source_id == card
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
            {
                seen.insert(entry.id);
                let identity = &entry
                    .ability()
                    .unwrap()
                    .trigger_source
                    .as_ref()
                    .unwrap()
                    .identity
                    .reference;
                assert_eq!(identity.object_id, card);
                if let Some((id, incarnation)) = original {
                    assert_eq!((entry.id, identity.incarnation), (id, incarnation));
                } else {
                    assert_eq!(identity.incarnation, source.incarnation);
                }
            }
        }
        if let Some((id, incarnation)) = original {
            if source.zone == Zone::Battlefield && source.incarnation != incarnation && !returned {
                assert!(source.kickers_paid.is_empty());
                assert_eq!(state.stack.len(), 1);
                assert_eq!(state.stack[0].id, id);
                assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
                returned = true;
            }
        }
        if source.zone == Zone::Battlefield
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            assert_eq!(elections, 1);
            assert_eq!(returned, blink);
            let expected = usize::from(paid) * if doubled { 2 } else { 1 };
            assert_eq!(seen.len(), expected);
            let tokens: Vec<_> = state
                .objects
                .values()
                .filter(|o| o.zone == Zone::Battlefield && o.is_token)
                .collect();
            assert_eq!(tokens.len(), expected * if name == JOSU { 8 } else { 1 });
            for token in tokens {
                assert_eq!(token.controller, P0);
                if name == JOSU {
                    assert_eq!((token.power, token.toughness), (Some(2), Some(2)));
                    assert_eq!(token.color, [ManaColor::Black]);
                    assert!(["Zombie", "Knight"].iter().all(|ty| token
                        .card_types
                        .subtypes
                        .iter()
                        .any(|s| s == *ty)));
                    assert!(token.has_keyword(&Keyword::Menace));
                } else {
                    assert_eq!(token.name, "Karox Bladewing");
                    assert_eq!((token.power, token.toughness), (Some(4), Some(4)));
                    assert!(token.has_keyword(&Keyword::Flying));
                }
            }
            assert_eq!(
                state
                    .objects
                    .values()
                    .filter(|o| o.name == land && o.tapped)
                    .count(),
                if paid { cost } else { 4 }
            );
            return;
        }
        if let (Some(shift), WaitingFor::Priority { player: P0 }) = (shift, &state.waiting_for) {
            if original.is_none() && seen.len() == 1 {
                original = Some((*seen.iter().next().unwrap(), source.incarnation));
                cast(&mut runner, shift);
                continue;
            }
        }
        let action = match &state.waiting_for {
            WaitingFor::OptionalCostChoice { .. } => {
                elections += 1;
                GameAction::DecideOptionalCost {
                    index: if paid { 0 } else { 1 },
                }
            }
            WaitingFor::TargetSelection { .. } if original.is_some() => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            },
            waiting => pass_or_order(waiting),
        };
        runner.act(action).unwrap();
    }
    panic!("failed to settle {name}");
}

#[test]
fn josu_and_verix_create_only_paid_entry_triggers() {
    for paid in [false, true] {
        token_run(JOSU, paid, false, false);
        token_run(JOSU, paid, true, false);
        token_run(VERIX, paid, false, false);
    }
}

#[test]
fn paid_entry_triggers_keep_their_source_across_cloudshift() {
    token_run(VERIX, true, false, true);
    token_run(JOSU, true, false, true);
}

#[test]
fn battlemage_payment_selects_only_its_own_targets_and_effects() {
    for first in [false, true] {
        for second in [false, true] {
            run_ana([first, second]);
        }
    }
}

fn run_ana(paid: [bool; 2]) {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ana = scenario.add_real_card(P0, "Ana Battlemage", Zone::Hand, db);
    for land in ["Forest", "Island", "Swamp"] {
        for _ in 0..4 {
            scenario.add_real_card(P0, land, Zone::Battlefield, db);
        }
    }
    let target = scenario.add_creature(P1, "Damage source", 3, 4).id();
    let hand: Vec<_> = (0..4)
        .map(|_| scenario.add_real_card(P1, "Forest", Zone::Hand, db))
        .collect();
    let mut runner = scenario.build();
    let starting_life = runner.life(P1);
    cast(&mut runner, ana);
    let mut election = paid.into_iter();
    let mut selections = [0, 0];
    let mut seen = HashSet::new();
    for _ in 0..80 {
        let state = runner.state();
        for entry in &state.stack {
            if entry.source_id == ana {
                if let StackEntryKind::TriggeredAbility { condition, .. } = &entry.kind {
                    let Some(TriggerCondition::AdditionalCostPaid {
                        variant: Some(variant),
                        ..
                    }) = condition
                    else {
                        panic!("unbound kicker {condition:?}")
                    };
                    let slot = match variant {
                        KickerVariant::First => 0,
                        KickerVariant::Second => 1,
                    };
                    assert!(paid[slot]);
                    seen.insert((entry.id, slot));
                }
            }
        }
        if state.objects[&ana].zone == Zone::Battlefield
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            assert_eq!(election.next(), None);
            assert_eq!(selections, paid.map(usize::from));
            assert_eq!(seen.len(), paid.into_iter().filter(|&p| p).count());
            assert_eq!(
                hand.iter()
                    .filter(|id| state.objects[*id].zone == Zone::Graveyard)
                    .count(),
                if paid[0] { 3 } else { 0 }
            );
            assert_eq!(state.objects[&target].tapped, paid[1]);
            assert_eq!(runner.life(P1), starting_life - if paid[1] { 3 } else { 0 });
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost {
                index: if election.next().expect("two kicker offers") {
                    0
                } else {
                    1
                },
            },
            WaitingFor::TriggerTargetSelection {
                source_id,
                target_slots,
                ..
            } => {
                assert_eq!(*source_id, Some(ana));
                let player = TargetRef::Player(P1);
                let (slot, choice) = if target_slots[0].legal_targets.contains(&player) {
                    (0, player)
                } else {
                    (1, TargetRef::Object(target))
                };
                assert!(paid[slot]);
                assert!(target_slots[0].legal_targets.contains(&choice));
                selections[slot] += 1;
                GameAction::SelectTargets {
                    targets: vec![choice],
                }
            }
            WaitingFor::DiscardChoice {
                cards,
                count,
                player,
                ..
            } => {
                assert_eq!(*player, P1);
                GameAction::SelectCards {
                    cards: cards.iter().copied().take(*count).collect(),
                }
            }
            waiting => pass_or_order(waiting),
        };
        runner.act(action).unwrap();
    }
    panic!("failed to settle Ana {paid:?}");
}

#[test]
fn battlemage_faces_bind_both_printed_costs_in_order() {
    let db = shared_card_db().expect("card fixture");
    for name in [
        "Ana Battlemage",
        "Nightscape Battlemage",
        "Stormscape Battlemage",
        "Sunscape Battlemage",
        "Thornscape Battlemage",
        "Thunderscape Battlemage",
    ] {
        let face = db.get_face_by_name(name).unwrap();
        assert_eq!(face.triggers.len(), 2, "{name}");
        for (trigger, expected) in face
            .triggers
            .iter()
            .zip([KickerVariant::First, KickerVariant::Second])
        {
            assert!(
                matches!(trigger.condition,Some(TriggerCondition::AdditionalCostPaid {variant:Some(v),kicker_cost:None,min_count:1,..}) if v==expected),
                "{name}"
            );
            assert!(
                trigger.execute.as_ref().unwrap().condition.is_none(),
                "{name}"
            );
        }
    }
}

#[test]
fn desolation_angel_tail_condition_leaves_both_entry_triggers_unconditional() {
    let db = shared_card_db().expect("card fixture");
    for paid in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let angel = scenario.add_real_card(P0, "Desolation Angel", Zone::Hand, db);
        let mut lands = Vec::new();
        for name in [
            "Swamp", "Swamp", "Swamp", "Swamp", "Swamp", "Plains", "Plains",
        ] {
            lands.push(scenario.add_real_card(P0, name, Zone::Battlefield, db));
        }
        let opposing = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
        let mut runner = scenario.build();
        cast(&mut runner, angel);
        let mut seen = HashSet::new();
        let mut elections = 0;
        for _ in 0..60 {
            let state = runner.state();
            for entry in &state.stack {
                if entry.source_id == angel
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                {
                    seen.insert(entry.id);
                }
            }
            if state.objects[&angel].zone == Zone::Battlefield
                && state.stack.is_empty()
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
            {
                break;
            }
            let action = match &state.waiting_for {
                WaitingFor::OptionalCostChoice { .. } => {
                    elections += 1;
                    GameAction::DecideOptionalCost {
                        index: if paid { 0 } else { 1 },
                    }
                }
                waiting => pass_or_order(waiting),
            };
            runner.act(action).unwrap();
        }
        assert_eq!(elections, 1);
        assert_eq!(seen.len(), 1);
        let state = runner.state();
        assert!(state.stack.is_empty());
        assert!(lands
            .iter()
            .all(|id| state.objects[id].zone == Zone::Graveyard));
        assert_eq!(
            state.objects[&opposing].zone,
            if paid {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
    }
}
