//! Printed-card runtime witnesses for the `wrong_zone` census rows released with this change:
//! Trickster's Stratagem and Wan Shi Tong, All-Knowing only. Every card is the exported
//! `CardDatabase` face loaded through `add_real_card` and then driven through public `GameRunner`
//! actions; the only synthetic setup is a mana pool, named textless filler cards, and re-seating
//! the active player between sorcery-speed casts.
//!
//! - Trickster's Stratagem: the OWNER of the opposing creature chooses (CR 608.2d), the printed
//!   "second from the top" branch is the slot under the former top card, and the connive half
//!   draws, discards, and grows the caster's own creature (CR 701.50a).
//! - Wan Shi Tong, All-Knowing: the same owner choice, and the library-arrival trigger creates two
//!   1/1 colorless Spirit tokens for the controller (CR 111.2 + CR 111.3).
//! - Gifts Given is NOT released: the reviewers disagree whether "the rest into your hand"
//!   resolves to the caster's hand or the owner's hand. CR 400.3 sends a card to its OWNER's hand,
//!   and the engine routes to the owner, which an existing test
//!   (`gifts_given_opponent_partition.rs`) asserts; its census row stays pending an owner decision.
//! - Gifts Ungiven was NOT released here: "Target opponent chooses" then parsed as an untargeted
//!   Opponent chooser (CR 115.1a, CR 601.2c). The targeted chooser is now announced at cast time
//!   and bound to the choice; `gifts_given_opponent_partition.rs` holds its witnesses.
//! - Peer Through Depths is NOT released: Peer Through Depths' ordinary DigChoice continuation
//!   does not offer an order choice for the rest pile, so "in any order" is ignored. Its census
//!   row stays.

use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{LibraryPosition, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

// CR 106.4: seed a pool sufficient for the printed cost before the cast.
fn fund(scenario: &mut GameScenario, player: PlayerId, mana: &[ManaType]) {
    scenario.with_mana_pool(
        player,
        mana.iter()
            .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn library(runner: &GameRunner, seat: PlayerId) -> Vec<ObjectId> {
    runner.state().library_of(seat).iter().copied().collect()
}

// CR 117.4: pass priority until the owned trigger asks its target. CR 603.3d: a triggered ability
// announces its targets as it is put on the stack, so the target prompt follows the enters
// trigger. Fail loudly on any other interactive state instead of silently answering it.
fn pass_until_trigger_target(runner: &mut GameRunner) {
    for _ in 0..16 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            return;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner
                .pass_holding_team()
                .expect("pass priority toward the enters trigger");
        } else {
            panic!(
                "expected the enters trigger's target prompt, got {:?}",
                runner.state().waiting_for
            );
        }
    }
    panic!("the enters trigger never asked for a target");
}

fn pass_until_top_or_bottom(runner: &mut GameRunner) {
    for _ in 0..16 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TopOrBottomChoice { .. }
        ) {
            return;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority toward the library placement choice");
        } else {
            panic!(
                "expected TopOrBottomChoice, got {:?}",
                runner.state().waiting_for
            );
        }
    }
    panic!("the library placement choice was never offered");
}

fn drain_to_priority(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority while draining the resolution");
        } else {
            panic!(
                "unexpected prompt while draining, got {:?}",
                runner.state().waiting_for
            );
        }
    }
    panic!("the stack never drained");
}

// Seat `seat` as the active player with priority so the next sorcery-speed cast has a legal
// window. Control Magic and the witness spell themselves are still announced, targeted, and
// resolved through the public `GameRunner` cast pipeline.
fn give_turn(runner: &mut GameRunner, seat: PlayerId) {
    let state = runner.state_mut();
    state.active_player = seat;
    state.priority_player = seat;
    state.waiting_for = WaitingFor::Priority { player: seat };
}

struct TricksterChoice {
    runner: GameRunner,
    victim: ObjectId,
    own: ObjectId,
    fillers: Vec<ObjectId>,
    caster_filler: ObjectId,
}

/// CR 608.2d: cast the printed card at P1's creature and P0's own creature, then stop when the
/// target creature's owner must choose its library position.
fn cast_tricksters_until_choice() -> TricksterChoice {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Filler A", "Filler B", "Filler C"]);
    let victim = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let own = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    // CR 701.50a: the connive half draws from the caster's library.
    let caster_filler = scenario.add_card_to_library_top(P0, "Caster Filler");
    fund(
        &mut scenario,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
        ],
    );
    let spell = card(&mut scenario, P0, "Trickster's Stratagem", Zone::Hand);
    let mut runner = scenario.build();
    let fillers = library(&runner, P1);
    runner.cast(spell).target_objects(&[victim, own]).commit();
    pass_until_top_or_bottom(&mut runner);
    TricksterChoice {
        runner,
        victim,
        own,
        fillers,
        caster_filler,
    }
}

fn assert_connive_finished(choice: &TricksterChoice, own: ObjectId) {
    let runner = &choice.runner;
    // CR 701.50a: one card was drawn and discarded; the filler is the nonland card, so the
    // conniving creature keeps a +1/+1 counter.
    assert_eq!(
        runner.state().objects[&choice.caster_filler].zone,
        Zone::Graveyard
    );
    assert!(runner.state().players[P0.0 as usize].hand.is_empty());
    assert_eq!(
        runner.state().objects[&own]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(runner.state().stack.is_empty());
}

#[test]
fn tricksters_stratagem_real_card_top_branch_is_second_from_the_top_and_connives() {
    let mut choice = cast_tricksters_until_choice();
    let WaitingFor::TopOrBottomChoice {
        player,
        object_id,
        top_position,
    } = choice.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected TopOrBottomChoice, got {:?}",
            choice.runner.state().waiting_for
        );
    };
    // CR 608.2d: the target creature's owner, not the caster, chooses.
    assert_eq!(player, P1);
    assert_eq!(object_id, choice.victim);
    assert_eq!(top_position, LibraryPosition::NthFromTop { n: 2 });

    choice
        .runner
        .act(GameAction::ChooseTopOrBottom { top: true })
        .expect("the owner picks second from the top");
    drain_to_priority(&mut choice.runner);
    assert_eq!(
        library(&choice.runner, P1),
        vec![
            choice.fillers[0],
            choice.victim,
            choice.fillers[1],
            choice.fillers[2],
        ],
        "the printed \"second from the top\" branch is the slot under the former top card"
    );
    assert_connive_finished(&choice, choice.own);
}

#[test]
fn tricksters_stratagem_real_card_bottom_branch_is_the_bottom() {
    let mut choice = cast_tricksters_until_choice();
    choice
        .runner
        .act(GameAction::ChooseTopOrBottom { top: false })
        .expect("the owner picks the bottom");
    drain_to_priority(&mut choice.runner);
    assert_eq!(
        library(&choice.runner, P1),
        vec![
            choice.fillers[0],
            choice.fillers[1],
            choice.fillers[2],
            choice.victim,
        ]
    );
    assert_connive_finished(&choice, choice.own);
}

/// CR 613.1b: P1's Control Magic changes the creature's controller in layer 2 without changing
/// its owner. Trickster's Stratagem then targets a creature an opponent (P1) controls whose owner
/// (P0) is the caster.
#[test]
fn tricksters_stratagem_control_magic_target_owner_chooses_owners_library() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Owner Filler A", "Owner Filler B", "Owner Filler C"]);
    let victim = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let own = card(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    // CR 701.50a: the connive half draws from the caster's library.
    let caster_filler = scenario.add_card_to_library_top(P0, "Caster Filler");
    // Control Magic is {2}{U}{U} and Trickster's Stratagem is {3}{U}. Each seat keeps surplus
    // mana so auto-payment cannot strand the second cast.
    fund(
        &mut scenario,
        P1,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let control = card(&mut scenario, P1, "Control Magic", Zone::Hand);
    fund(
        &mut scenario,
        P0,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let spell = card(&mut scenario, P0, "Trickster's Stratagem", Zone::Hand);
    let mut runner = scenario.build();
    let fillers = library(&runner, P0);

    give_turn(&mut runner, P1);
    runner.cast(control).target_object(victim).resolve();
    {
        let bear = &runner.state().objects[&victim];
        assert_eq!(bear.owner, P0, "the layer-2 control change keeps ownership");
        assert_eq!(bear.controller, P1, "Control Magic took control");
    }

    give_turn(&mut runner, P0);
    runner.cast(spell).target_objects(&[victim, own]).commit();
    pass_until_top_or_bottom(&mut runner);
    let WaitingFor::TopOrBottomChoice {
        player,
        object_id,
        top_position,
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected TopOrBottomChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    // CR 608.2d: the Oracle text gives the choice to the target's OWNER (P0), not to its
    // controller (P1) and not to the spell's controller by default.
    assert_eq!(player, P0);
    assert_eq!(object_id, victim);
    assert_eq!(top_position, LibraryPosition::NthFromTop { n: 2 });

    assert!(
        apply(
            runner.state_mut(),
            P1,
            GameAction::ChooseTopOrBottom { top: true },
        )
        .is_err(),
        "the controller must not answer the owner's placement choice"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TopOrBottomChoice { .. }
    ));

    runner
        .act(GameAction::ChooseTopOrBottom { top: true })
        .expect("the owner picks second from the top");
    drain_to_priority(&mut runner);
    // CR 400.3: the card is put into its OWNER's library, not the controller's. The printed
    // "second from the top" branch is the slot under the former top card, which the connive's
    // draw then takes.
    assert_eq!(
        library(&runner, P0),
        vec![victim, fillers[1], fillers[2], fillers[3]]
    );
    assert_eq!(runner.state().objects[&victim].zone, Zone::Library);
    let choice = TricksterChoice {
        runner,
        victim,
        own,
        fillers,
        caster_filler,
    };
    assert_connive_finished(&choice, own);
}

struct WanChoice {
    runner: GameRunner,
    wan: ObjectId,
    victim: ObjectId,
    fillers: Vec<ObjectId>,
}

/// Cast the printed card, target P1's nonland permanent, and stop when its owner must choose.
fn cast_wan_until_choice() -> WanChoice {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Owner Filler A", "Owner Filler B", "Owner Filler C"]);
    let victim = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    fund(
        &mut scenario,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ],
    );
    let wan = card(&mut scenario, P0, "Wan Shi Tong, All-Knowing", Zone::Hand);
    let mut runner = scenario.build();
    let fillers = library(&runner, P1);
    runner.cast(wan).commit();
    pass_until_trigger_target(&mut runner);

    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the enters trigger's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert!(
        target_slots
            .iter()
            .any(|slot| slot.legal_targets.contains(&TargetRef::Object(victim))),
        "the opposing nonland permanent is a legal target"
    );
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(victim)],
        })
        .expect("target the opposing nonland permanent");
    pass_until_top_or_bottom(&mut runner);
    WanChoice {
        runner,
        wan,
        victim,
        fillers,
    }
}

fn assert_spirit_trigger(choice: &mut WanChoice) {
    drain_to_priority(&mut choice.runner);
    let spirits: Vec<ObjectId> = choice
        .runner
        .state()
        .objects
        .iter()
        .filter(|(_, object)| {
            object.zone == Zone::Battlefield && object.is_token && object.name == "Spirit Token"
        })
        .map(|(&id, _)| id)
        .collect();
    // CR 111.2 + CR 111.3: the library-arrival trigger creates two 1/1 colorless Spirit tokens
    // for the trigger's controller (P0), not for the card's owner (P1).
    assert_eq!(spirits.len(), 2, "two Spirits were created");
    for id in spirits {
        let spirit = &choice.runner.state().objects[&id];
        assert_eq!((spirit.owner, spirit.controller), (P0, P0));
        assert_eq!(
            (
                spirit.power(Reader::Outside),
                spirit.toughness(Reader::Outside)
            ),
            (Some(1), Some(1))
        );
        assert_eq!(spirit.card_types.core_types, [CoreType::Creature]);
        assert_eq!(spirit.card_types.subtypes, ["Spirit"]);
        assert!(spirit.color.is_empty(), "the Spirit token is colorless");
    }
}

fn assert_owner_not_controller(action: &WaitingFor, owner: PlayerId) {
    // CR 608.2d: the target's owner is the chooser named by the Oracle text, so the controller
    // cannot submit the placement action.
    assert!(matches!(
        action,
        WaitingFor::TopOrBottomChoice { player, .. } if *player == owner
    ));
}

#[test]
fn wan_shi_tong_real_card_owner_chooses_second_from_top_and_spirit_trigger_fires() {
    let mut choice = cast_wan_until_choice();
    assert_eq!(choice.runner.state().objects[&choice.wan].controller, P0);
    let waiting = choice.runner.state().waiting_for.clone();
    assert_owner_not_controller(&waiting, P1);
    let WaitingFor::TopOrBottomChoice {
        player,
        object_id,
        top_position,
    } = waiting
    else {
        panic!("expected TopOrBottomChoice");
    };
    assert_eq!(player, P1);
    assert_eq!(object_id, choice.victim);
    assert_eq!(top_position, LibraryPosition::NthFromTop { n: 2 });

    // CR 608.2d: P0 controls the trigger but does not own the target, so P0's action is rejected
    // and nothing moves.
    assert!(
        apply(
            choice.runner.state_mut(),
            P0,
            GameAction::ChooseTopOrBottom { top: true },
        )
        .is_err(),
        "the controller must not answer the owner's placement choice"
    );
    assert!(matches!(
        choice.runner.state().waiting_for,
        WaitingFor::TopOrBottomChoice { .. }
    ));
    assert_eq!(
        choice.runner.state().objects[&choice.victim].zone,
        Zone::Battlefield
    );

    choice
        .runner
        .act(GameAction::ChooseTopOrBottom { top: true })
        .expect("the owner picks second from the top");
    assert_eq!(
        library(&choice.runner, P1),
        vec![
            choice.fillers[0],
            choice.victim,
            choice.fillers[1],
            choice.fillers[2],
        ]
    );
    assert_spirit_trigger(&mut choice);
}

#[test]
fn wan_shi_tong_real_card_bottom_branch_is_the_last_card() {
    let mut choice = cast_wan_until_choice();
    choice
        .runner
        .act(GameAction::ChooseTopOrBottom { top: false })
        .expect("the owner picks the bottom");
    assert_eq!(
        library(&choice.runner, P1),
        vec![
            choice.fillers[0],
            choice.fillers[1],
            choice.fillers[2],
            choice.victim,
        ]
    );
    assert_spirit_trigger(&mut choice);
}

/// CR 613.1b: P0's Control Magic changes the controller of P1's creature in layer 2 and leaves
/// ownership alone, so Wan Shi Tong's target is owned by P1 and controlled by P0.
#[test]
fn wan_shi_tong_control_magic_target_owner_chooses_owners_library() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Owner Filler A", "Owner Filler B", "Owner Filler C"]);
    let victim = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    // Control Magic is {2}{U}{U} and Wan Shi Tong is {3}{U}{U}; both are cast from this main
    // phase out of one seeded pool (CR 106.4). The surplus keeps auto-payment from stranding the
    // second cast.
    fund(
        &mut scenario,
        P0,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let control = card(&mut scenario, P0, "Control Magic", Zone::Hand);
    let wan = card(&mut scenario, P0, "Wan Shi Tong, All-Knowing", Zone::Hand);
    let mut runner = scenario.build();
    let fillers = library(&runner, P1);
    runner.cast(control).target_object(victim).resolve();
    {
        let bear = &runner.state().objects[&victim];
        assert_eq!(bear.owner, P1, "the layer-2 control change keeps ownership");
        assert_eq!(bear.controller, P0, "Control Magic took control");
    }

    runner.cast(wan).commit();
    pass_until_trigger_target(&mut runner);
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the enters trigger's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert!(
        target_slots
            .iter()
            .any(|slot| slot.legal_targets.contains(&TargetRef::Object(victim))),
        "the controlled nonland permanent is a legal target"
    );
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(victim)],
        })
        .expect("target the controlled nonland permanent");
    pass_until_top_or_bottom(&mut runner);

    let waiting = runner.state().waiting_for.clone();
    assert_owner_not_controller(&waiting, P1);
    let WaitingFor::TopOrBottomChoice {
        player,
        object_id,
        top_position,
    } = waiting
    else {
        panic!("expected TopOrBottomChoice");
    };
    assert_eq!(player, P1);
    assert_eq!(object_id, victim);
    assert_eq!(top_position, LibraryPosition::NthFromTop { n: 2 });

    // CR 608.2d: P0 controls the target but does not own it, so P0's action is rejected and the
    // permanent stays on the battlefield.
    assert!(
        apply(
            runner.state_mut(),
            P0,
            GameAction::ChooseTopOrBottom { top: true },
        )
        .is_err(),
        "the controller must not answer the owner's placement choice"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TopOrBottomChoice { .. }
    ));
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);

    // CR 400.3: the card is put into its OWNER's library, not the controller's. The printed
    // "second from the top" branch is the slot under the former top card.
    runner
        .act(GameAction::ChooseTopOrBottom { top: true })
        .expect("the owner picks second from the top");
    assert_eq!(
        library(&runner, P1),
        vec![fillers[0], victim, fillers[1], fillers[2]]
    );
    assert_eq!(runner.state().objects[&victim].zone, Zone::Library);
    assert_spirit_trigger(&mut WanChoice {
        runner,
        wan,
        victim,
        fillers,
    });
}
