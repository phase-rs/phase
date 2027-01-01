//! CR 733.2a: each resource class with a committed four-player dump is offered to its proposer
//! when every other seat passes, and a response cast into the period withholds the offer.

use std::path::{Path, PathBuf};

use engine::analysis::resource::{CounterClass, ObjectClass, ResourceAxis};
use engine::game::engine::apply;
use engine::game::scenario::GameRunner;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::player::PlayerId;

use crate::committed_dump_walk::restore_committed;
use crate::kilo_live_offer_from_real_dump::{drive_one_live_cycle, FIXTURE_IDS};
use crate::loop_shortcut_drain_boards::drive_one_beat;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Beats a board is driven before its offer must have appeared.
const BEAT_BUDGET: usize = 40;

fn restored(name: &str) -> GameState {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    restore_committed(&path).unwrap_or_else(|error| panic!("restore {name}: {error}"))
}

/// P0's play at its own priority; `true` when it acted.
type Play = fn(&mut GameState) -> bool;

fn passes(_: &mut GameState) -> bool {
    false
}

/// The axes of the loop offered once P0 plays with `play` and every other frame is one
/// [`drive_one_beat`] aimed at `aim`.
fn offered_axes(mut state: GameState, aim: Option<PlayerId>, play: Play) -> Vec<ResourceAxis> {
    let mut aimed = aim;
    for _ in 0..BEAT_BUDGET {
        if let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for {
            return certificate.unbounded.clone();
        }
        let p0_priority =
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0);
        if !(p0_priority && play(&mut state)) {
            drive_one_beat(&mut state, &mut aimed);
        }
    }
    panic!(
        "no offer within {BEAT_BUDGET} beats: {:?}",
        state.waiting_for
    );
}

fn in_hand(state: &GameState, player: PlayerId, name: &str) -> Option<ObjectId> {
    state.players[player.0 as usize]
        .hand
        .iter()
        .copied()
        .find(|id| state.objects[id].name == name)
}

fn untapped_saprolings(state: &GameState) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.card_types.subtypes.iter().any(|s| s == "Saproling")
                && object.controller == P0
                && !object.tapped
        })
        .collect()
}

/// CR 702.27a: P0 casts Sprout Swarm from its hand with buyback, convoking `fodder`.
fn cast_sprout(state: &mut GameState, fodder: ObjectId) -> bool {
    let Some(sprout) = in_hand(state, P0, "Sprout Swarm") else {
        return false;
    };
    *state = GameRunner::from_state(state.clone())
        .cast(sprout)
        .accept_optional()
        .convoke_with(&[fodder])
        .commit()
        .state()
        .clone();
    true
}

/// The Sprout Swarm upkeep dump with P0's Sprout Swarm on the stack.
fn sprout_cast() -> GameState {
    let mut state = restored("sprout_swarm_upkeep_turn20_4p.json.gz");
    let fodder = untapped_saprolings(&state)
        .into_iter()
        .min()
        .expect("fodder");
    assert!(
        cast_sprout(&mut state, fodder),
        "Sprout Swarm is in P0's hand"
    );
    state
}

/// Dina, Soul Steeper's "Whenever you gain life, each opponent loses 1 life" feeding Bloodthirsty
/// Conqueror's "Whenever an opponent loses life, you gain that much life".
#[test]
fn drain_class_is_offered_on_the_dina_dump() {
    let axes = offered_axes(restored("dina_conqueror_4p.json.gz"), None, passes);
    assert!(
        axes.iter()
            .any(|axis| matches!(axis, ResourceAxis::Life(seat) if *seat != P0)),
        "{axes:?}"
    );
}

/// Niv-Mizzet, Parun's "Whenever you draw a card, Niv-Mizzet deals 1 damage to any target" and
/// Curiosity's "Whenever enchanted creature deals damage to an opponent, you may draw a card".
#[test]
fn draw_damage_class_is_offered_on_the_niv_dump() {
    let axes = offered_axes(
        restored("niv_parun_curiosity_turn44_4p.json.gz"),
        Some(P1),
        passes,
    );
    assert!(axes.contains(&ResourceAxis::Life(P1)), "{axes:?}");
}

/// Kilo, Apogee Mind's "Whenever Kilo becomes tapped, proliferate" on Pentad Prism's charge
/// counters.
#[test]
fn counters_class_is_offered_on_the_kilo_dump() {
    let mut state = restored("kilo_freed_relic_pentad_4p.json.gz");
    drive_one_live_cycle(&mut state, &FIXTURE_IDS);
    let axes = offered_axes(state, None, passes);
    assert!(
        axes.contains(&ResourceAxis::Counter(
            CounterClass::Other,
            ObjectClass::Other
        )),
        "{axes:?}"
    );
}

/// Basalt Monolith's "{T}: Add {C}{C}{C}" against its "{3}: Untap this artifact", which Power
/// Artifact's "Enchanted artifact's activated abilities cost {2} less to activate" takes to {1}.
fn basalt_play(state: &mut GameState) -> bool {
    let Some(id) = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Basalt Monolith")
    else {
        return false;
    };
    let monolith = &state.objects[&id];
    let mana = |wanted: bool| {
        monolith
            .abilities
            .iter()
            .position(|ability| engine::game::mana_abilities::is_mana_ability(ability) == wanted)
    };
    let ability_index = match (monolith.tapped, state.stack.is_empty()) {
        (false, _) => mana(true),
        (true, true) => mana(false),
        (true, false) => None,
    };
    let Some(ability_index) = ability_index else {
        return false;
    };
    let action = GameAction::ActivateAbility {
        source_id: id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    };
    apply(state, P0, action).expect("the Monolith's ability applies");
    true
}

#[test]
fn mana_class_is_offered_on_the_basalt_dump() {
    let axes = offered_axes(
        restored("basalt_power_artifact_infinite_colorless.json.gz"),
        None,
        basalt_play,
    );
    assert!(
        axes.contains(&ResourceAxis::Mana(P0, ManaType::Colorless)),
        "{axes:?}"
    );
}

/// Human Torch, Johnny Storm's "Whenever you draw a card, if you control another Hero, Human Torch
/// deals 1 damage to target opponent", The Thing, Ben Grimm's "Whenever one or more Heroes you
/// control deal damage to a player, put two +1/+1 counters on The Thing", Invisible Woman, Sue
/// Storm's "Whenever you put one or more +1/+1 counters on one or more other Heroes you control,
/// you may create a 0/4 colorless Wall creature token with defender" and Mister Fantastic, Reed
/// Richards' "Whenever one or more tokens you control enter, you may draw a card": four kinds of
/// axis.
#[test]
fn engine_class_is_offered_on_the_fantastic_four_dump() {
    let axes = offered_axes(
        restored("fantastic_four_bounded_loop_4p.json.gz"),
        None,
        passes,
    );
    let kinds: [fn(&ResourceAxis) -> bool; 4] = [
        |axis| matches!(axis, ResourceAxis::LibraryDelta(_)),
        |axis| matches!(axis, ResourceAxis::Counter(..)),
        |axis| matches!(axis, ResourceAxis::TokensCreated),
        |axis| matches!(axis, ResourceAxis::Life(_)),
    ];
    assert!(kinds.iter().all(|kind| axes.iter().any(kind)), "{axes:?}");
}

/// Sprout Swarm's "Create a 1/1 green Saproling creature token", cast with buyback and convoked by
/// a Saproling, makes the Saproling that convokes the next cast.
#[test]
fn tokens_class_is_offered_on_the_sprout_dump() {
    let axes = offered_axes(sprout_cast(), None, passes);
    assert!(axes.contains(&ResourceAxis::TokensCreated), "{axes:?}");
}

/// Altar of the Brood's "Whenever another permanent you control enters, each opponent mills a card"
/// on each Saproling Sprout Swarm makes.
#[test]
fn mill_class_is_offered_on_the_altar_dump() {
    let axes = offered_axes(
        restored("mill_loop_sprout_altar_4p.json.gz"),
        None,
        |state| {
            let fodder = untapped_saprolings(state).into_iter().max();
            state.stack.is_empty() && fodder.is_some_and(|fodder| cast_sprout(state, fodder))
        },
    );
    assert!(axes.contains(&ResourceAxis::LibraryDelta(P3)), "{axes:?}");
}

/// CR 117.7: P2 casts Prophetic Bolt ("Prophetic Bolt deals 4 damage to any target.") at P0 over
/// P0's Sprout Swarm, and when P0 next holds priority on an empty stack no loop is offered.
#[test]
fn tokens_class_response_withholds_the_offer_on_the_sprout_dump() {
    let mut state = sprout_cast();
    let life = state.players[0].life;
    let mut aimed = None;
    for _ in 0..BEAT_BUDGET {
        if matches!(state.waiting_for, WaitingFor::Priority { player } if player == P2) {
            break;
        }
        drive_one_beat(&mut state, &mut aimed);
    }
    assert!(
        !state.stack.is_empty(),
        "Sprout Swarm is still on the stack"
    );
    let bolt = in_hand(&state, P2, "Prophetic Bolt").expect("P2 holds Prophetic Bolt");
    let cast = GameAction::CastSpell {
        object_id: bolt,
        card_id: state.objects[&bolt].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    apply(&mut state, P2, cast).expect("P2 casts Prophetic Bolt");
    if matches!(state.waiting_for, WaitingFor::TargetSelection { .. }) {
        let at_p0 = GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        };
        apply(&mut state, P2, at_p0).expect("Prophetic Bolt targets P0");
    }
    for _ in 0..BEAT_BUDGET {
        assert!(
            !matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
            "offered after the response"
        );
        if state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        drive_one_beat(&mut state, &mut aimed);
    }
    assert!(
        state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 holds priority on an empty stack: {:?}",
        state.waiting_for
    );
    assert!(
        state.players[2]
            .graveyard
            .iter()
            .any(|id| state.objects[id].name == "Prophetic Bolt"),
        "reach-guard: Prophetic Bolt resolved"
    );
    assert_eq!(state.players[0].life, life - 4, "reach-guard: P0 took 4");
}
