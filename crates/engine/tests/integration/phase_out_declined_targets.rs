//! Issue #7147: a phase-out effect that lets its controller choose zero targets
//! must phase out nothing when none are chosen.
//!
//! https://github.com/phase-rs/phase/issues/7147
//!
//! CR 115.6 lets such an ability have zero targets, and CR 115.1 makes its
//! targets the objects it affects. An empty selection is therefore an empty
//! set, never "every permanent the target filter would accept".

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const TALON_GATES_OF_MADARA: &str = "When this land enters, up to one target creature phases out.\n{T}: Add {C}.\n{1}, {T}: Add one mana of any color.\n{4}: Put this card from your hand onto the battlefield.";
const MARCH_OF_SWIRLING_MIST: &str = "As an additional cost to cast this spell, you may exile any number of blue cards from your hand. This spell costs {2} less to cast for each card exiled this way.\nUp to X target creatures phase out. (While they're phased out, they're treated as though they don't exist. Each one phases in before its controller untaps during their next untap step.)";
const VRONOS_MASKED_INQUISITOR: &str = "[+1]: Up to two other target planeswalkers you control phase out at the beginning of the next end step. (Treat them and anything attached to them as though they don't exist until your next turn.)\n[−2]: For each opponent, return up to one target nonland permanent that player controls to its owner's hand.\n[−7]: Target artifact you control becomes a 9/9 Construct artifact creature and gains vigilance, indestructible, and \"This creature can't be blocked.\"";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";
const GARRUK_WILDSPEAKER: &str = "[+1]: Untap two target lands.\n[−1]: Create a 3/3 green Beast creature token.\n[−4]: Creatures you control get +3/+3 and gain trample until end of turn.";
const RENEGADE_SILENT: &str = "At the beginning of your end step, goad up to one target creature you don't control and put a +1/+1 counter on this creature. This creature phases out. (Treat it and anything attached to it as though they don't exist until your next turn.)";

/// What [`play_until`] did on the way to its stopping point.
#[derive(Default)]
struct Played {
    events: Vec<GameEvent>,
    declined: usize,
    /// Each permanent that phased out, with the phase or step it happened in.
    phased_out_in: Vec<(Phase, ObjectId)>,
}

/// Pass priority until `phase` is reached with an empty stack. Each target slot
/// is answered with the first unused `wanted` object that is legal for it, and
/// is declined when there is none. Any other prompt fails the test.
fn play_until(runner: &mut GameRunner, phase: Phase, wanted: &[ObjectId]) -> Played {
    let mut played = Played::default();
    let mut current = runner.state().phase;
    let mut wanted = wanted.to_vec();
    for _ in 0..64 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. }
                if runner.state().phase == phase && runner.state().stack.is_empty() =>
            {
                assert!(wanted.is_empty(), "never offered as targets: {wanted:?}");
                return played;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let slot = &target_slots[selection.current_slot];
                let pick = wanted
                    .iter()
                    .position(|id| slot.legal_targets.contains(&TargetRef::Object(*id)));
                if pick.is_none() {
                    assert!(slot.optional, "only an optional slot may be declined");
                    played.declined += 1;
                }
                GameAction::ChooseTarget {
                    target: pick.map(|index| TargetRef::Object(wanted.remove(index))),
                }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        let result = runner.act(action).expect("a legal action");
        for event in &result.events {
            match event {
                GameEvent::PhaseChanged { phase } => current = *phase,
                GameEvent::PermanentPhasedOut { object_id, .. } => {
                    played.phased_out_in.push((current, *object_id));
                }
                _ => {}
            }
        }
        played.events.extend(result.events);
    }
    panic!("never reached {phase:?} with an empty stack");
}

/// Reach guard: `source`'s phase-out instruction resolved.
fn assert_phase_out_resolved(events: &[GameEvent], source: ObjectId) {
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved { kind: EffectKind::PhaseOut, source_id, .. }
                if *source_id == source
        )),
        "the phase-out instruction must resolve"
    );
}

/// The permanents that phased out, in event order.
fn phased_out(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PermanentPhasedOut { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect()
}

/// CR 702.26d: a phased-out permanent stays on the battlefield.
fn assert_phased_out(runner: &GameRunner, id: ObjectId) {
    let object = &runner.state().objects[&id];
    assert!(object.is_phased_out(), "{} must phase out", object.name);
    assert_eq!(object.zone, Zone::Battlefield, "{}", object.name);
}

fn assert_phased_in(runner: &GameRunner, ids: &[ObjectId]) {
    for id in ids {
        let object = &runner.state().objects[id];
        assert!(object.is_phased_in(), "{} must stay phased in", object.name);
        assert_eq!(object.zone, Zone::Battlefield, "{}", object.name);
    }
}

/// Two creatures for each player: P0's, then P1's.
fn add_two_creatures_each(scenario: &mut GameScenario) -> [ObjectId; 4] {
    [
        scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P0, "Hill Giant", 3, 3).id(),
        scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id(),
        scenario.add_creature(P1, "Savannah Lions", 2, 1).id(),
    ]
}

/// Play Talon Gates of Madara up to its enters trigger's target prompt.
fn play_talon_gates() -> (GameRunner, ObjectId, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creatures = add_two_creatures_each(&mut scenario);
    let gates = scenario
        .add_land_to_hand(P0, "Talon Gates of Madara")
        .from_oracle_text(TALON_GATES_OF_MADARA)
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&gates].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: gates,
            card_id,
        })
        .expect("Talon Gates of Madara can be played");

    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the enters trigger must ask for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(target_slots[0].optional, "\"up to one\" may be declined");
    assert_eq!(target_slots[0].legal_targets.len(), creatures.len());
    for id in creatures {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(id)));
    }
    (runner, gates, creatures)
}

/// CR 115.6: the issue's report. Choosing no target phases out no creature.
#[test]
fn talon_gates_with_no_target_phases_out_nothing() {
    let (mut runner, gates, creatures) = play_talon_gates();
    let played = play_until(&mut runner, Phase::PreCombatMain, &[]);

    assert_eq!(played.declined, 1);
    assert_phase_out_resolved(&played.events, gates);
    assert_eq!(phased_out(&played.events), vec![]);
    assert_phased_in(&runner, &creatures);
}

/// CR 115.1: one chosen target is the only creature affected.
#[test]
fn talon_gates_with_one_target_phases_out_only_that_creature() {
    let (mut runner, gates, [mine, also_mine, chosen, other]) = play_talon_gates();
    let played = play_until(&mut runner, Phase::PreCombatMain, &[chosen]);

    assert_eq!(played.declined, 0);
    assert_phase_out_resolved(&played.events, gates);
    assert_eq!(phased_out(&played.events), vec![chosen]);
    assert_phased_out(&runner, chosen);
    assert_phased_in(&runner, &[mine, also_mine, other]);
}

/// CR 601.2c: "up to X target creatures" with X = 2 announces from zero to two
/// targets, and exactly the announced ones phase out.
#[test]
fn march_of_swirling_mist_phases_out_exactly_its_announced_targets() {
    for chosen_count in [0, 2] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let creatures = add_two_creatures_each(&mut scenario);
        let march = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "March of Swirling Mist",
                true,
                MARCH_OF_SWIRLING_MIST,
            )
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Blue],
                generic: 0,
            })
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 3],
        );
        let mut runner = scenario.build();

        // One creature of each player, so neither side is swept or spared whole.
        let [first, spared, second, also_spared] = creatures;
        let chosen = &[first, second][..chosen_count];
        let outcome = runner
            .cast(march)
            .x(2)
            .decline_optional()
            .target_objects(chosen)
            .resolve();

        assert_eq!(outcome.zone_of(march), Zone::Graveyard);
        assert!(outcome.state().stack.is_empty());
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
        assert_phase_out_resolved(outcome.events(), march);
        assert_eq!(phased_out(outcome.events()), chosen);
        for id in chosen {
            assert_phased_out(&runner, *id);
        }
        assert_phased_in(&runner, &[spared, also_spared]);
        if chosen.is_empty() {
            assert_phased_in(&runner, &creatures);
        }
    }
}

/// CR 603.7 + CR 115.6: the zero-target choice also holds when the phase-out is
/// the body of a delayed triggered ability.
#[test]
fn vronos_phases_out_exactly_the_chosen_planeswalkers() {
    for chosen_count in [0, 1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        let vronos = scenario
            .add_planeswalker_from_oracle(
                P0,
                "Vronos, Masked Inquisitor",
                "Vronos",
                5,
                VRONOS_MASKED_INQUISITOR,
            )
            .id();
        let jace = scenario
            .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, JACE_BELEREN)
            .id();
        let garruk = scenario
            .add_planeswalker_from_oracle(P0, "Garruk Wildspeaker", "Garruk", 3, GARRUK_WILDSPEAKER)
            .id();
        let mut runner = scenario.build();
        let activation = runner
            .act(GameAction::ActivateAbility {
                source_id: vronos,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Vronos's [+1] can be activated");

        let chosen = &[jace][..chosen_count];
        let played = play_until(&mut runner, Phase::End, chosen);

        assert!(played.declined > 0, "at least one target is declined");
        assert_eq!(phased_out(&activation.events), vec![]);
        assert_phase_out_resolved(&played.events, vronos);
        // "At the beginning of the next end step": not when the [+1] resolves.
        let expected: Vec<_> = chosen.iter().map(|id| (Phase::End, *id)).collect();
        assert_eq!(played.phased_out_in, expected);
        assert_phased_in(&runner, &[vronos, garruk]);
        if chosen.is_empty() {
            assert_phased_in(&runner, &[jace]);
        } else {
            assert_phased_out(&runner, jace);
        }
    }
}

/// CR 608.2c: the declined target belongs to the goad instruction. "This
/// creature phases out" has no target, so it still happens.
#[test]
fn renegade_silent_phases_itself_out_when_its_goad_target_is_declined() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let silent = scenario
        .add_creature_from_oracle(P0, "Renegade Silent", 3, 3, RENEGADE_SILENT)
        .id();
    let mine = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let theirs = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();

    let played = play_until(&mut runner, Phase::End, &[]);

    assert_eq!(
        played.declined, 1,
        "the goad target is offered and declined"
    );
    assert_phase_out_resolved(&played.events, silent);
    assert_eq!(played.phased_out_in, vec![(Phase::End, silent)]);
    assert_phased_out(&runner, silent);
    assert_phased_in(&runner, &[mine, theirs]);
    assert!(runner.state().objects[&theirs].goaded_by.is_empty());
    assert_eq!(
        runner.state().objects[&silent]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
}
