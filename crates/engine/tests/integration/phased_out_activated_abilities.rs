//! CR 702.26b: a phased-out permanent is treated as though it does not exist, so its activated
//! abilities are neither offered nor accepted until it phases in again.

use engine::ai_support::legal_actions;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BLAZING_ROOTWALLA: &str = "{R}: This creature gets +2/+0 until end of turn. Activate only once each turn.\nMadness {0} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";
const TALON_GATES_OF_MADARA: &str = "When this land enters, up to one target creature phases out.\n{T}: Add {C}.\n{1}, {T}: Add one mana of any color.\n{4}: Put this card from your hand onto the battlefield.";
const GARRUK_WILDSPEAKER: &str = "[+1]: Untap two target lands.\n[−1]: Create a 3/3 green Beast creature token.\n[−4]: Creatures you control get +3/+3 and gain trample until end of turn.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";

/// Blazing Rootwalla's "{R}: This creature gets +2/+0 until end of turn."
const PUMP: usize = 0;
/// Garruk Wildspeaker's "[−1]: Create a 3/3 green Beast creature token."
const MAKE_BEAST: usize = 1;
/// Jace Beleren's "[+2]: Each player draws a card."
const EACH_PLAYER_DRAWS: usize = 0;

/// A main phase for P0, with enough cards in each library for the draws of two turns.
fn main_phase_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island"; 5]);
    }
    scenario
}

fn offered(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index, .. }
                if *source_id == source && *ability_index == index
        )
    })
}

fn activation(source: ObjectId, index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id: source,
        ability_index: index,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// `player` has priority in their own precombat main phase and the stack is empty.
fn in_own_main_phase(runner: &GameRunner, player: PlayerId) -> bool {
    let state = runner.state();
    state.active_player == player
        && state.phase == Phase::PreCombatMain
        && state.stack.is_empty()
        && matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player)
}

/// Pass priority, attacking with nothing, until `player`'s precombat main phase.
fn advance_to_main(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..64 {
        if in_own_main_phase(runner, player) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("a legal action");
    }
    panic!("never reached {player:?}'s precombat main phase");
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn loyalty(runner: &GameRunner, id: ObjectId) -> Option<u32> {
    runner.state().objects[&id].loyalty(Reader::Outside)
}

fn beasts(runner: &GameRunner) -> usize {
    let names = runner.battlefield_names();
    names.iter().filter(|name| *name == "Beast Token").count()
}

#[test]
fn phased_out_creature_ability_is_neither_offered_nor_accepted() {
    let mut scenario = main_phase_scenario();
    let [phasing, staying] = [(); 2].map(|()| {
        scenario
            .add_creature_from_oracle(P0, "Blazing Rootwalla", 1, 1, BLAZING_ROOTWALLA)
            .id()
    });
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let gates = scenario
        .add_land_to_hand(P0, "Talon Gates of Madara")
        .from_oracle_text(TALON_GATES_OF_MADARA)
        .id();
    let mut runner = scenario.build();
    assert!(offered(&runner, phasing, PUMP));
    assert!(offered(&runner, staying, PUMP));

    let card_id = runner.state().objects[&gates].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: gates,
            card_id,
        })
        .expect("Talon Gates of Madara can be played");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(phasing)),
        })
        .expect("the Rootwalla is a legal target");
    advance_to_main(&mut runner, P0);
    assert!(runner.state().objects[&phasing].is_phased_out_permanent());
    assert!(runner.state().objects[&staying].is_phased_in_permanent());

    assert!(!offered(&runner, phasing, PUMP));
    assert!(offered(&runner, staying, PUMP));

    let refused = runner.act(activation(phasing, PUMP));
    assert!(
        matches!(refused, Err(EngineError::ActionNotAllowed(_))),
        "a phased-out creature's ability was accepted: {refused:?}"
    );
    assert!(!runner.state().objects[&mountain].tapped);
    assert!(!runner.state().objects[&gates].tapped);
    assert_eq!(runner.state().players[P0.0 as usize].mana_pool.total(), 0);
    assert!(in_own_main_phase(&runner, P0));

    // The same cost is payable for the Rootwalla that stayed.
    let outcome = runner.activate(staying, PUMP).resolve();
    outcome.assert_power_toughness(staying, 3, 1);
    outcome.assert_tapped(mountain, true);

    // CR 702.26a: it phases in during its controller's next untap step.
    advance_to_main(&mut runner, P1);
    advance_to_main(&mut runner, P0);
    assert!(runner.state().objects[&phasing].is_phased_in_permanent());
    assert!(offered(&runner, phasing, PUMP));
    assert_eq!(power_toughness(&runner, phasing), (Some(1), Some(1)));
    let outcome = runner.activate(phasing, PUMP).resolve();
    outcome.assert_power_toughness(phasing, 3, 1);
}

#[test]
fn phased_out_planeswalker_ability_is_neither_offered_nor_accepted() {
    let db = shared_card_db().expect("the integration card fixture loads");
    let mut scenario = main_phase_scenario();
    let garruk = scenario
        .add_planeswalker_from_oracle(P0, "Garruk Wildspeaker", "Garruk", 3, GARRUK_WILDSPEAKER)
        .id();
    let jace = scenario
        .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .id();
    let protection = scenario.add_real_card(P0, "Teferi's Protection", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 3],
    );
    let mut runner = scenario.build();
    assert!(offered(&runner, garruk, MAKE_BEAST));

    runner.cast(protection).resolve();
    assert!(runner.state().objects[&garruk].is_phased_out_permanent());
    assert!(runner.state().objects[&jace].is_phased_in_permanent());
    assert!(in_own_main_phase(&runner, P0));

    assert!(!offered(&runner, garruk, MAKE_BEAST));

    let refused = runner.act(activation(garruk, MAKE_BEAST));
    assert!(
        matches!(refused, Err(EngineError::ActionNotAllowed(_))),
        "a phased-out planeswalker's ability was accepted: {refused:?}"
    );
    assert_eq!(loyalty(&runner, garruk), Some(3));
    let activations = runner.state().objects[&garruk].loyalty_activations_this_turn;
    assert_eq!(activations, 0);
    assert_eq!(beasts(&runner), 0);
    assert!(in_own_main_phase(&runner, P0));

    // Teferi's Protection phased out only P0's permanents: P1's planeswalker works.
    advance_to_main(&mut runner, P1);
    assert!(runner.state().objects[&garruk].is_phased_out_permanent());
    assert!(offered(&runner, jace, EACH_PLAYER_DRAWS));
    runner.activate(jace, EACH_PLAYER_DRAWS).resolve();
    assert_eq!(loyalty(&runner, jace), Some(5));

    // CR 702.26a: it phases in during its controller's next untap step.
    advance_to_main(&mut runner, P0);
    assert!(runner.state().objects[&garruk].is_phased_in_permanent());
    assert!(offered(&runner, garruk, MAKE_BEAST));
    runner.activate(garruk, MAKE_BEAST).resolve();
    assert_eq!(loyalty(&runner, garruk), Some(2));
    assert_eq!(beasts(&runner), 1);
}
