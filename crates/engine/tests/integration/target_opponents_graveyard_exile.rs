//! "Exile target opponent's graveyard" targets one opponent (CR 115.1) and takes
//! only that player's graveyard. Release to Memory, Hedonist's Trove, Trash
//! Panda, Elspeth's Nightmare III, Disciple of Perdition, Assimilation Assessor.

use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_coverage;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const RELEASE_TO_MEMORY: &str = "Exile target opponent's graveyard. For each creature card exiled this way, create a 1/1 colorless Spirit creature token.";

const ASSESSOR: &str = "When this creature enters, exile target opponent's graveyard.\nWhenever this creature attacks, assimilate a creature card exiled with it. (Put it onto the battlefield under your control with a +1/+1 counter. It's a Borg artifact creature and loses all other creature types.)";

const DISCIPLE_OF_PERDITION: &str = "When this creature dies, choose one. If you have exactly 13 life, you may choose both instead.\n• You draw a card and you lose 1 life.\n• Exile target opponent's graveyard. That player loses 1 life.";

#[test]
fn release_to_memory_takes_only_the_targeted_graveyard() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let taken: Vec<_> = ["First", "Second"]
        .iter()
        .map(|name| scenario.add_creature_to_graveyard(P2, name, 1, 1).id())
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Release to Memory", true, RELEASE_TO_MEMORY)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_player(P2).resolve();

    outcome.assert_zone(&[spared], Zone::Graveyard);
    outcome.assert_zone(&taken, Zone::Exile);
    // One Spirit for each creature card taken, and none for the spared one.
    assert_eq!(outcome.state().battlefield.len(), 2);
}

/// Murder `disciple`, answer its trigger with `modes` and `target`, and resolve.
/// Returns the chooser and the players offered.
fn disciple_dies(
    runner: &mut GameRunner,
    disciple: ObjectId,
    murder: ObjectId,
    modes: &[usize],
    target: PlayerId,
) -> (PlayerId, Vec<TargetRef>) {
    runner.cast(murder).target_object(disciple).commit();
    let mut asked = None;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes {
                        indices: modes.to_vec(),
                    })
                    .expect("choose the modes");
            }
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => {
                let legal = target_slots[selection.current_slot].legal_targets.clone();
                asked = Some((player, legal));
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(target)),
                    })
                    .expect("target the opponent");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.pass_holding_team().expect("pass priority");
            }
            _ => break,
        }
    }
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    asked.expect("the mode must ask for an opponent")
}

/// P0's Disciple of Perdition and a Murder to kill it with.
fn add_disciple_and_murder(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let disciple = scenario
        .add_creature(P0, "Disciple of Perdition", 1, 3)
        .from_oracle_text(DISCIPLE_OF_PERDITION)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    (disciple, murder)
}

#[test]
fn disciple_of_perdition_trigger_hits_only_the_targeted_opponent() {
    let (mut scenario, spared, taken) = three_players_with_graveyards();
    let (disciple, murder) = add_disciple_and_murder(&mut scenario);
    let mut runner = scenario.build();

    let (chooser, offered) = disciple_dies(&mut runner, disciple, murder, &[1], P2);

    assert_eq!(chooser, P0);
    assert_eq!(offered, vec![TargetRef::Player(P1), TargetRef::Player(P2)]);
    let state = runner.state();
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
    assert_eq!(state.objects[&taken].zone, Zone::Exile);
    assert_eq!(state.players[1].life, 20);
    assert_eq!(state.players[2].life, 19);
}

/// The player is targeted even with nothing to exile, so "that player" still
/// names them (CR 608.2c).
#[test]
fn an_empty_targeted_graveyard_still_costs_that_player_the_life() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let (disciple, murder) = add_disciple_and_murder(&mut scenario);
    let mut runner = scenario.build();

    disciple_dies(&mut runner, disciple, murder, &[1], P2);

    let state = runner.state();
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
    assert_eq!(state.players[1].life, 20);
    assert_eq!(state.players[2].life, 19);
}

/// At exactly 13 life both modes resolve: P0 draws and loses 1, and "that
/// player" in the second mode is still the targeted opponent.
#[test]
fn choosing_both_modes_keeps_that_player_on_the_targeted_opponent() {
    let (mut scenario, spared, taken) = three_players_with_graveyards();
    scenario.with_life(P0, 13);
    scenario.with_library_top(P0, &["Forest"]);
    let (disciple, murder) = add_disciple_and_murder(&mut scenario);
    let mut runner = scenario.build();

    disciple_dies(&mut runner, disciple, murder, &[0, 1], P2);

    let state = runner.state();
    assert!(state.players[0].library.is_empty(), "P0 drew");
    assert_eq!(state.players[0].life, 12);
    assert_eq!(state.players[1].life, 20);
    assert_eq!(state.players[2].life, 19);
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
    assert_eq!(state.objects[&taken].zone, Zone::Exile);
}

fn pass_until_stack_is_empty(runner: &mut GameRunner) {
    for _ in 0..20 {
        if runner.state().stack.is_empty() {
            return;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

/// CR 607.2a: the attack trigger reads only the cards the enters trigger exiled,
/// so it can't reach a creature card in another opponent's graveyard.
#[test]
fn assimilation_assessor_exiles_and_assimilates_from_one_opponent() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let taken = scenario.add_creature_to_graveyard(P2, "Taken", 1, 1).id();
    let assessor = scenario
        .add_creature_to_hand_from_oracle(P0, "Assimilation Assessor", 5, 5, ASSESSOR)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(assessor).target_players(&[P2]).resolve();
    pass_until_stack_is_empty(&mut runner);
    assert_eq!(runner.state().objects[&spared].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&taken].zone, Zone::Exile);

    let turn = runner.state().turn_number;
    let attacker = runner.state_mut().objects.get_mut(&assessor).unwrap();
    attacker.summoning_sick = false;
    attacker.entered_battlefield_turn = Some(turn.saturating_sub(1));
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(assessor, AttackTarget::Player(P1))])
        .expect("declare the attacker");
    pass_until_stack_is_empty(&mut runner);

    let state = runner.state();
    assert_eq!(state.objects[&taken].zone, Zone::Battlefield);
    assert_eq!(state.objects[&taken].controller, P0);
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
}

/// One creature card in each of the two opponents' graveyards: `(P1's, P2's)`.
fn three_players_with_graveyards() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spared = scenario.add_creature_to_graveyard(P1, "Spared", 1, 1).id();
    let taken = scenario.add_creature_to_graveyard(P2, "Taken", 1, 1).id();
    (scenario, spared, taken)
}

/// Start casting `spell` and return the targets offered at its prompt.
fn cast_and_read_offer(runner: &mut GameRunner, spell: ObjectId) -> Vec<TargetRef> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
    offered_targets(runner)
}

fn offered_targets(runner: &GameRunner) -> Vec<TargetRef> {
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a target prompt: {:?}", runner.state().waiting_for);
    };
    target_slots[selection.current_slot].legal_targets.clone()
}

/// CR 115.1 + CR 102.3: a teammate is not an opponent, so only the other team's
/// players are offered, and only the chosen one's graveyard moves.
#[test]
fn two_headed_giant_offers_only_the_other_team() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let [teammate, other, chosen] = [P1, P2, P3].map(|player| {
        scenario
            .add_creature_to_graveyard(player, "Buried", 1, 1)
            .id()
    });
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Release to Memory", true, RELEASE_TO_MEMORY)
        .id();
    let mut runner = scenario.build();

    assert_eq!(
        cast_and_read_offer(&mut runner, spell),
        vec![TargetRef::Player(P2), TargetRef::Player(P3)]
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P3)),
        })
        .expect("target an opponent");
    pass_until_stack_is_empty(&mut runner);

    let state = runner.state();
    assert_eq!(state.objects[&teammate].zone, Zone::Graveyard);
    assert_eq!(state.objects[&other].zone, Zone::Graveyard);
    assert_eq!(state.objects[&chosen].zone, Zone::Exile);
}

/// CR 702.11c: a player with hexproof can't be targeted, so their graveyard is
/// safe.
#[test]
fn a_hexproof_opponent_keeps_their_graveyard() {
    let (mut scenario, spared, taken) = three_players_with_graveyards();
    scenario.add_enchantment_from_oracle(P1, "Leyline of Sanctity", "You have hexproof.");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Release to Memory", true, RELEASE_TO_MEMORY)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();

    outcome.assert_zone(&[spared], Zone::Graveyard);
    outcome.assert_zone(&[taken], Zone::Exile);
}

/// CR 603.3d: with no legal target the enters trigger is removed, and nothing is
/// exiled. The same board without the hexproof does exile.
#[test]
fn a_lone_hexproof_opponent_leaves_the_enters_trigger_without_a_target() {
    for (hexproof, expected) in [(false, Zone::Exile), (true, Zone::Graveyard)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let buried = scenario.add_creature_to_graveyard(P1, "Buried", 1, 1).id();
        if hexproof {
            scenario.add_enchantment_from_oracle(P1, "Leyline of Sanctity", "You have hexproof.");
        }
        let assessor = scenario
            .add_creature_to_hand_from_oracle(P0, "Assimilation Assessor", 5, 5, ASSESSOR)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();

        runner.cast(assessor).resolve();
        pass_until_stack_is_empty(&mut runner);

        assert_eq!(runner.state().objects[&assessor].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&buried].zone,
            expected,
            "hexproof: {hexproof}"
        );
    }
}

#[test]
fn assimilation_assessor_is_supported() {
    let face = CardDatabase::from_integration_fixture_cached()
        .expect("integration fixture loads")
        .get_face_by_name("Assimilation Assessor")
        .expect("Assimilation Assessor is in the integration fixture")
        .clone();
    assert!(card_face_coverage(&face).is_supported());
}

/// CR 608.2b: the targeted player leaving makes the spell's only target illegal.
/// Nothing is exiled from anyone else.
#[test]
fn the_targeted_player_conceding_spares_the_other_graveyard() {
    let (mut scenario, spared, _) = three_players_with_graveyards();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Release to Memory", true, RELEASE_TO_MEMORY)
        .id();
    let mut runner = scenario.build();

    runner.cast(spell).target_player(P2).commit();
    assert!(!runner.state().stack.is_empty(), "reach: on the stack");
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("concede");
    pass_until_stack_is_empty(&mut runner);

    let state = runner.state();
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.battlefield.is_empty(), "no Spirit tokens");
}

/// CR 800.4a: the same while the spell's target is being chosen.
#[test]
fn conceding_at_the_spell_target_prompt_leaves_the_other_opponent() {
    let (mut scenario, spared, _) = three_players_with_graveyards();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Release to Memory", true, RELEASE_TO_MEMORY)
        .id();
    let mut runner = scenario.build();

    assert_eq!(
        cast_and_read_offer(&mut runner, spell),
        vec![TargetRef::Player(P1), TargetRef::Player(P2)]
    );
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("concede");
    assert_eq!(offered_targets(&runner), vec![TargetRef::Player(P1)]);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target the remaining opponent");
    pass_until_stack_is_empty(&mut runner);

    assert_eq!(runner.state().objects[&spared].zone, Zone::Exile);
}

/// CR 800.4a: an opponent leaving while the trigger's target is being chosen
/// leaves the remaining opponent as the only choice.
#[test]
fn conceding_at_the_trigger_target_prompt_leaves_the_other_opponent() {
    let (mut scenario, spared, _) = three_players_with_graveyards();
    let disciple = scenario
        .add_creature(P0, "Disciple of Perdition", 1, 3)
        .from_oracle_text(DISCIPLE_OF_PERDITION)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = scenario.build();

    runner.cast(murder).target_object(disciple).commit();
    let mut conceded = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![1] })
                    .expect("choose the graveyard mode");
            }
            WaitingFor::TriggerTargetSelection { .. } if !conceded => {
                conceded = true;
                runner
                    .act(GameAction::Concede { player_id: P2 })
                    .expect("concede");
            }
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                assert_eq!(
                    target_slots[selection.current_slot].legal_targets,
                    vec![TargetRef::Player(P1)]
                );
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("target the remaining opponent");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.pass_holding_team().expect("pass priority");
            }
            _ => break,
        }
    }

    assert!(conceded, "reach: the target prompt appeared");
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&spared].zone, Zone::Exile);
    assert_eq!(runner.state().players[1].life, 19);
}

/// CR 603.3a: "opponent" is judged for whoever controlled Disciple as it died,
/// so a stolen Disciple can exile its owner's graveyard.
#[test]
fn a_stolen_disciple_targets_its_new_controllers_opponents() {
    let (mut scenario, spared, _) = three_players_with_graveyards();
    let (disciple, murder) = add_disciple_and_murder(&mut scenario);
    let steal = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Ray of Command",
            true,
            "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.",
        )
        .id();
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(steal).target_object(disciple).resolve();
    assert_eq!(runner.state().objects[&disciple].controller, P1);

    let (chooser, offered) = disciple_dies(&mut runner, disciple, murder, &[1], P0);

    assert_eq!(chooser, P1);
    assert_eq!(offered, vec![TargetRef::Player(P0), TargetRef::Player(P2)]);
    let state = runner.state();
    assert_eq!(state.objects[&disciple].zone, Zone::Exile);
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
    assert_eq!(state.players[0].life, 19);
}

#[test]
fn hedonists_trove_takes_only_the_targeted_graveyard() {
    let (mut scenario, spared, taken) = three_players_with_graveyards();
    let trove = scenario
        .add_enchantment_to_hand_from_oracle(
            P0,
            "Hedonist's Trove",
            "When this enchantment enters, exile target opponent's graveyard.\nYou may play lands from among cards exiled with this enchantment.\nYou may cast spells from among cards exiled with this enchantment. You can't cast more than one spell this way each turn.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(trove).target_players(&[P2]).resolve();
    pass_until_stack_is_empty(&mut runner);

    assert_eq!(runner.state().objects[&spared].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&taken].zone, Zone::Exile);
}

#[test]
fn trash_panda_counts_only_the_targeted_graveyard() {
    let (mut scenario, spared, taken) = three_players_with_graveyards();
    let panda = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Trash Panda",
            5,
            5,
            "When Trash Panda enters the battlefield, exile target opponent's graveyard. Create a Food token for each creature card exiled this way.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(panda).target_players(&[P2]).resolve();
    pass_until_stack_is_empty(&mut runner);

    let state = runner.state();
    assert_eq!(state.objects[&spared].zone, Zone::Graveyard);
    assert_eq!(state.objects[&taken].zone, Zone::Exile);
    let food = state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == "Food")
        .count();
    assert_eq!(food, 1);
}

#[test]
fn elspeths_nightmare_chapter_three_takes_only_the_targeted_graveyard() {
    let (mut scenario, spared, taken) = three_players_with_graveyards();
    scenario.with_library_top(P0, &["Forest", "Forest"]);
    let saga = scenario
        .add_creature(P0, "Elspeth's Nightmare", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(
            "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — Destroy target creature an opponent controls with power 2 or less.\nII — Target opponent reveals their hand. You choose a noncreature, nonland card from it. That player discards that card.\nIII — Exile target opponent's graveyard.",
        )
        .id();
    scenario.with_counter(saga, CounterType::Lore, 2);
    let mut runner = scenario.build();
    assert!(!runner.state().objects[&saga]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    // Park at the end of the previous player's turn, so P0's next precombat
    // main adds the third lore counter.
    let state = runner.state_mut();
    state.active_player = P2;
    state.phase = Phase::End;
    state.priority_player = P2;
    state.waiting_for = WaitingFor::Priority { player: P2 };

    runner.advance_to_phase(Phase::PreCombatMain);
    let mut targeted = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { .. } => {
                targeted = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P2)),
                    })
                    .expect("target the opponent");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.pass_holding_team().expect("pass priority");
            }
            _ => break,
        }
    }

    assert!(targeted, "reach: chapter III asked for an opponent");
    assert_eq!(runner.state().objects[&spared].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&taken].zone, Zone::Exile);
}
