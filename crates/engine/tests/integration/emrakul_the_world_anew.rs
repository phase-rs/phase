//! Emrakul, the World Anew: the madness cost printed as a count, the cast trigger's "target
//! player" and the leaves-the-battlefield sacrifice, driven through `apply()`.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

// Verbatim Oracle text; the committed card fixture lacks both cards.
const EMRAKUL: &str = "When you cast this spell, gain control of all creatures target player controls.\nFlying, protection from spells and from permanents that were cast this turn\nWhen Emrakul leaves the battlefield, sacrifice all creatures you control.\nMadness\u{2014}Pay six {C}.";
const VISCERA_SEER: &str = "Sacrifice a creature: Scry 1.";

const PRIORITY: WaitingFor = WaitingFor::Priority { player: P0 };

fn add_emrakul_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Emrakul, the World Anew", 12, 12)
        .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(12))
        .id()
}

fn add(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    let db = shared_card_db().expect("the committed fixture holds this card");
    scenario.add_real_card(player, name, Zone::Battlefield, db)
}

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn madness_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Colorless; 6],
        generic: 0,
    }
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn controller_of(runner: &GameRunner, id: ObjectId) -> PlayerId {
    runner.state().objects[&id].controller
}

fn resolve_stack(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "stuck at {:?}",
        runner.state().waiting_for
    );
}

/// The cast trigger must be asking P0 for its "target player"; choose `player`.
#[track_caller]
fn choose_cast_trigger_target(runner: &mut GameRunner, player: PlayerId) {
    let WaitingFor::TriggerTargetSelection {
        player: chooser,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the cast trigger's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*chooser, P0);
    assert_eq!(target_slots.len(), 1);
    let legal = &target_slots[selection.current_slot].legal_targets;
    assert_eq!(legal.len(), 2, "{legal:?}");
    assert!(legal.contains(&TargetRef::Player(P0)), "{legal:?}");
    assert!(legal.contains(&TargetRef::Player(P1)), "{legal:?}");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        })
        .expect("a player is a legal target");
}

/// P0 hard casts Emrakul with one Grizzly Bears of their own; P1 has two.
fn hard_cast() -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add(&mut scenario, P0, "Grizzly Bears");
    let theirs = [
        add(&mut scenario, P1, "Grizzly Bears"),
        add(&mut scenario, P1, "Grizzly Bears"),
    ];
    let emrakul = add_emrakul_to_hand(&mut scenario);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 12));
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&emrakul].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: emrakul,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Emrakul");
    (runner, emrakul, theirs)
}

/// CR 115.1d + CR 603.3d: the chosen player is the one who loses their creatures.
#[test]
fn cast_trigger_takes_the_chosen_players_creatures() {
    let (mut runner, emrakul, theirs) = hard_cast();
    choose_cast_trigger_target(&mut runner, P1);
    resolve_stack(&mut runner);
    assert_eq!(zone_of(&runner, emrakul), Zone::Battlefield);
    for bears in theirs {
        assert_eq!(controller_of(&runner, bears), P0);
    }

    // The control change has no duration: it outlasts P0's turn.
    runner.advance_to_upkeep();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[])
        .expect("attacking is optional");
    runner.advance_to_upkeep();
    let state = runner.state();
    assert_eq!(
        (state.turn_number, state.phase, state.active_player),
        (3, Phase::Upkeep, P1)
    );
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
    for bears in theirs {
        assert_eq!(controller_of(&runner, bears), P0);
    }
}

#[test]
fn cast_trigger_choosing_yourself_leaves_opponents_creatures() {
    let (mut runner, emrakul, theirs) = hard_cast();
    choose_cast_trigger_target(&mut runner, P0);
    resolve_stack(&mut runner);
    assert_eq!(zone_of(&runner, emrakul), Zone::Battlefield);
    for bears in theirs {
        assert_eq!(controller_of(&runner, bears), P1);
    }
}

/// Guard: the leaves-the-battlefield trigger sacrifices its controller's creatures only.
#[test]
fn leaves_battlefield_trigger_sacrifices_your_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = scenario
        .add_creature(P0, "Emrakul, the World Anew", 12, 12)
        .from_oracle_text_with_keywords(&["Flying", "Protection", "Madness"], EMRAKUL)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(12))
        .id();
    let mut yours: Vec<ObjectId> = (0..3)
        .map(|_| add(&mut scenario, P0, "Grizzly Bears"))
        .collect();
    let theirs = add(&mut scenario, P1, "Grizzly Bears");
    let seer = scenario
        .add_creature_from_oracle(P0, "Viscera Seer", 1, 1, VISCERA_SEER)
        .id();
    yours.push(seer);
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Viscera Seer");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![emrakul],
        })
        .expect("sacrifice Emrakul");
    resolve_stack(&mut runner);

    assert_eq!(runner.state().waiting_for, PRIORITY);
    assert_eq!(zone_of(&runner, emrakul), Zone::Graveyard);
    for creature in yours {
        assert_eq!(zone_of(&runner, creature), Zone::Graveyard);
    }
    assert_eq!(zone_of(&runner, theirs), Zone::Battlefield);
}

/// P0 discards Emrakul to Merfolk Looter with `pool` floating, up to the madness offer.
fn madness_offer(pool: Vec<ManaUnit>) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let looter = add(&mut scenario, P0, "Merfolk Looter");
    let theirs = add(&mut scenario, P1, "Grizzly Bears");
    let emrakul = add_emrakul_to_hand(&mut scenario);
    scenario.with_library_top(P0, &["Grizzly Bears"]);
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: looter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Merfolk Looter");
    for _ in 0..20 {
        let action = match &runner.state().waiting_for {
            WaitingFor::CastOffer { .. } => break,
            WaitingFor::Priority { .. } if zone_of(&runner, emrakul) == Zone::Graveyard => {
                panic!("Emrakul went to the graveyard with no madness offer")
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DiscardChoice { .. } => GameAction::SelectCards {
                cards: vec![emrakul],
            },
            prompt => panic!("no offer, but {prompt:?}"),
        };
        runner.act(action).expect("advance to the offer");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::Madness {
                object_id: emrakul,
                cost: madness_cost(),
            },
        }
    );
    assert_eq!(zone_of(&runner, emrakul), Zone::Exile);
    (runner, emrakul, theirs)
}

fn cast_as_madness(runner: &GameRunner, emrakul: ObjectId) -> GameAction {
    GameAction::CastSpellAsMadness {
        object_id: emrakul,
        card_id: runner.state().objects[&emrakul].card_id,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// CR 702.35a + CR 107.4c: six colorless mana pays the madness cost, and the cast trigger
/// still fires.
#[test]
fn madness_cast_for_six_colorless() {
    let (mut runner, emrakul, theirs) = madness_offer(mana(ManaType::Colorless, 6));
    let madness_keywords = runner.state().objects[&emrakul]
        .keywords
        .iter()
        .filter(|keyword| matches!(keyword, Keyword::Madness(_)))
        .count();
    assert_eq!(madness_keywords, 1);

    let cast = cast_as_madness(&runner, emrakul);
    runner.act(cast).expect("six {C} pays the madness cost");
    choose_cast_trigger_target(&mut runner, P1);
    resolve_stack(&mut runner);

    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert_eq!(zone_of(&runner, emrakul), Zone::Battlefield);
    assert_eq!(controller_of(&runner, theirs), P0);
}

/// CR 107.4c: {C} can be paid only with colorless mana.
#[test]
fn madness_cost_needs_six_colorless() {
    let mut five_and_green = mana(ManaType::Colorless, 5);
    five_and_green.extend(mana(ManaType::Green, 1));
    for pool in [mana(ManaType::Green, 6), five_and_green] {
        let (mut runner, emrakul, _) = madness_offer(pool);
        let offer = runner.state().waiting_for.clone();
        let cast = cast_as_madness(&runner, emrakul);
        let refused = runner.act(cast);
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(runner.state().waiting_for, offer);
        assert_eq!(zone_of(&runner, emrakul), Zone::Exile);
        assert_eq!(runner.state().players[0].mana_pool.total(), 6);
    }
}

#[test]
fn madness_decline_puts_emrakul_in_graveyard() {
    let (mut runner, emrakul, _) = madness_offer(mana(ManaType::Colorless, 6));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the madness cast");
    assert_eq!(runner.state().waiting_for, PRIORITY);
    assert_eq!(zone_of(&runner, emrakul), Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[0].mana_pool.total(), 6);
}
