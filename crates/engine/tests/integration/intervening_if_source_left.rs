//! CR 603.4 + CR 608.2h: an intervening "if" is checked again as the ability
//! resolves. A source that has left the battlefield by then has its recorded
//! last known information (tap status, characteristics, counters) read as it
//! left, not as it was when the ability triggered. "You" stays the ability's
//! controller (CR 603.3a).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

// Oracle text of Burst of Energy, Shatter, Planar Incision, Reach Through Mists,
// Ray of Command and Murder, all instants.
const BURST_OF_ENERGY: &str = "Untap target permanent.";
const SHATTER: &str = "Destroy target artifact.";
const PLANAR_INCISION: &str = "Exile target artifact or creature, then return it to the \
     battlefield under its owner's control with a +1/+1 counter on it.";
const REACH_THROUGH_MISTS: &str = "Draw a card.";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const MURDER: &str = "Destroy target creature.";
// Oracle text of Simic Ascendancy, Vampire Hexmage and Disenchant.
const SIMIC_ASCENDANCY: &str = "{1}{G}{U}: Put a +1/+1 counter on target creature you control.\n\
     Whenever one or more +1/+1 counters are put on a creature you control, put that many growth \
     counters on this enchantment.\n\
     At the beginning of your upkeep, if this enchantment has twenty or more growth counters on \
     it, you win the game.";
const HEXMAGE: &str =
    "First strike\nSacrifice this creature: Remove all counters from target permanent.";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";

/// Passes priority, declines Mana Vault's untap payment and accepts Kederekt
/// Parasite's "may", until `stop` holds at a priority window.
fn drive_until(runner: &mut GameRunner, stop: impl Fn(&GameRunner) -> bool) {
    for _ in 0..200 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if stop(runner) => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => GameAction::DecideOptionalEffect {
                accept: runner.state().phase != Phase::Upkeep,
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("drive");
    }
    panic!("never reached the stop condition");
}

/// P0's tapped Mana Vault has triggered in P0's draw step. P0 holds Burst of
/// Energy and Shatter.
fn triggered_vault() -> Option<(GameRunner, ObjectId, ObjectId, ObjectId, ObjectId)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vault = scenario.add_real_card(P0, "Mana Vault", Zone::Battlefield, db);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island", "Island", "Island"]);
    }
    let burst = scenario
        .add_spell_to_hand_from_oracle(P0, "Burst of Energy", true, BURST_OF_ENERGY)
        .id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter", true, SHATTER)
        .id();
    let incision = scenario
        .add_spell_to_hand_from_oracle(P0, "Planar Incision", true, PLANAR_INCISION)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner.activate(vault, 0).resolve();
    assert!(runner.state().objects[&vault].tapped);
    drive_until(&mut runner, |runner| {
        let state = runner.state();
        state.phase == Phase::Draw && state.active_player == P0 && !state.stack.is_empty()
    });
    Some((runner, vault, burst, shatter, incision))
}

#[test]
fn a_vault_untapped_before_it_left_deals_no_damage() {
    let Some((mut runner, vault, burst, shatter, _)) = triggered_vault() else {
        return;
    };
    let life = runner.life(P0);
    runner.cast(burst).target_object(vault).commit();
    runner.resolve_top();
    assert!(!runner.state().objects[&vault].tapped);
    runner.cast(shatter).target_object(vault).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&vault].zone, Zone::Graveyard);

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.life(P0), life);
}

#[test]
fn a_vault_that_left_while_tapped_still_deals_damage() {
    let Some((mut runner, vault, _, shatter, _)) = triggered_vault() else {
        return;
    };
    let life = runner.life(P0);
    runner.cast(shatter).target_object(vault).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&vault].zone, Zone::Graveyard);

    runner.resolve_top();
    assert_eq!(runner.life(P0), life - 1);
}

/// The Vault that comes back is a new object (CR 400.7), so the one that
/// triggered answers: it left tapped.
#[test]
fn a_returned_vault_does_not_answer_for_the_one_that_left_tapped() {
    let Some((mut runner, vault, _, _, incision)) = triggered_vault() else {
        return;
    };
    let life = runner.life(P0);
    runner.cast(incision).target_object(vault).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&vault].zone, Zone::Battlefield);
    assert!(!runner.state().objects[&vault].tapped);

    runner.resolve_top();
    assert_eq!(runner.life(P0), life - 1);
}

/// The one that triggered left untapped. Tapping the returned Vault, and then
/// destroying it, changes nothing.
#[test]
fn a_returned_vault_tapped_and_destroyed_does_not_answer_either() {
    let Some((mut runner, vault, burst, shatter, incision)) = triggered_vault() else {
        return;
    };
    let life = runner.life(P0);
    runner.cast(burst).target_object(vault).commit();
    runner.resolve_top();
    runner.cast(incision).target_object(vault).commit();
    runner.resolve_top();
    runner
        .act(GameAction::ActivateAbility {
            source_id: vault,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the returned Vault");
    assert!(runner.state().objects[&vault].tapped);
    runner.cast(shatter).target_object(vault).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&vault].zone, Zone::Graveyard);

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.life(P0), life);
}

/// Kederekt Parasite's "if you control a red permanent" still asks its trigger's
/// controller after an opponent takes the Parasite and it dies under them.
#[test]
fn a_stolen_and_destroyed_source_still_asks_the_ability_controller() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let parasite = scenario.add_real_card(P0, "Kederekt Parasite", Zone::Battlefield, db);
    scenario
        .add_creature(P0, "Red Creature", 1, 1)
        .with_color(vec![ManaColor::Red]);
    scenario.with_library_top(P1, &["Island"]);
    let mists = scenario
        .add_spell_to_hand_from_oracle(P1, "Reach Through Mists", true, REACH_THROUGH_MISTS)
        .id();
    let ray = scenario
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY_OF_COMMAND)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(mists).commit();
    drive_until(&mut runner, |runner| {
        runner.state().objects[&mists].zone == Zone::Graveyard
    });
    assert_eq!(runner.state().stack.len(), 1, "the Parasite triggered");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(ray).target_object(parasite).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&parasite].controller, P1);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(murder).target_object(parasite).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&parasite].zone, Zone::Graveyard);

    let life = runner.life(P1);
    drive_until(&mut runner, |runner| runner.state().stack.is_empty());
    assert_eq!(runner.life(P1), life - 1);
}

/// Simic Ascendancy's ruling: one that left is read with the counters it had
/// immediately before it left, not those it had as the ability triggered.
#[test]
fn a_departed_ascendancy_answers_with_the_counters_it_left_with() {
    for remove_counters in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ascendancy = scenario
            .add_enchantment_from_oracle(P0, "Simic Ascendancy", SIMIC_ASCENDANCY)
            .id();
        scenario.with_counter(ascendancy, CounterType::Generic("growth".into()), 20);
        let hexmage = scenario
            .add_creature_from_oracle(P0, "Vampire Hexmage", 2, 1, HEXMAGE)
            .id();
        for player in [P0, P1] {
            scenario.with_library_top(player, &["Island", "Island", "Island"]);
        }
        let disenchant = scenario
            .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT)
            .id();
        let mut runner = scenario.build();
        drive_until(&mut runner, |runner| {
            let state = runner.state();
            state.phase == Phase::Upkeep && state.active_player == P0 && !state.stack.is_empty()
        });

        if remove_counters {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: hexmage,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("sacrifice Hexmage");
            let WaitingFor::TargetSelection {
                player,
                target_slots,
                ..
            } = &runner.state().waiting_for
            else {
                panic!("expected a target prompt: {:?}", runner.state().waiting_for);
            };
            assert_eq!(*player, P0);
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(ascendancy)));
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(ascendancy)),
                })
                .expect("target Ascendancy");
            runner.resolve_top();
            assert_eq!(runner.state().objects[&hexmage].zone, Zone::Graveyard);
            assert_eq!(
                runner.state().objects[&ascendancy]
                    .counters(Reader::Outside)
                    .get(&CounterType::Generic("growth".into()))
                    .copied()
                    .unwrap_or(0),
                0
            );
        }
        runner.cast(disenchant).target_object(ascendancy).commit();
        runner.resolve_top();
        assert_eq!(runner.state().objects[&ascendancy].zone, Zone::Graveyard);
        assert_eq!(runner.state().stack.len(), 1, "the win trigger waits");

        runner.resolve_top();
        if remove_counters {
            // The trigger finished and play goes on.
            assert!(runner.state().stack.is_empty());
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "{:?}",
                runner.state().waiting_for
            );
        } else {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::GameOver { winner: Some(P0) }
                ),
                "{:?}",
                runner.state().waiting_for
            );
        }
    }
}
