//! Controls for the controller-phrase grammar and binder: an anaphoric
//! controller phrase keeps binding to the player its ability introduced.
//!
//! - Balefire Dragon: "that player" is the damaged player (trigger path).
//! - Reservoir Kraken: "they" is the accepting opponent, not the caster's
//!   opponent set evaluated from the accepting player's frame.
//! - Temporal Distortion: "that player" is the upkeep player, bound through
//!   the counter-target fallback that reads the caller's player antecedents.
//! - Counter-placement watchers: "they" in "another creature they control" /
//!   "one or more creatures they control" is the opponent who placed the
//!   counters, bound through every subject arm that reads the actor scope.
//! - Declared damage recipients (Anathemancer, Price of Progress): "that player"
//!   in the amount is the target player, or each player in turn.
//! - Subject antecedents: "that player" / "they" in a predicate is the subject's
//!   target player (Imperial Edict and its family, Shadrix Silverquill, Break
//!   Under Pressure, Consume) or the controller of the subject's target object
//!   (Alpha Brawl, Dong Zhou).
//! - Siren's Call: "that player" in the delayed paragraph is the active player
//!   the coerce paragraph names (one spell ability, CR 113.3a).
//! - Accepting-player bodies ("any opponent may …"): "they" binds to the
//!   accepting player only in a direct operand chosen on resolution; anaphors
//!   anywhere else keep their unseeded reading.

use engine::game::object_reads::Reader;
use std::sync::Arc;

use engine::database::card_db::CardDatabase;
use engine::game::effects::attach::attach_to;
use engine::game::engine::apply;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, ControllerRef, Effect, OpponentMayScope, TargetChoiceTiming, TargetFilter,
    TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use engine::types::StaticDefinition;

use super::rules::AttackTarget;
use crate::support::shared_card_db;

const BALEFIRE_DRAGON: &str = "Flying\nWhenever this creature deals combat damage to a player, it deals that much damage to each creature that player controls.";

const TEMPORAL_DISTORTION: &str = "Whenever a creature or land becomes tapped, put an hourglass counter on it.\nEach permanent with an hourglass counter on it doesn't untap during its controller's untap step.\nAt the beginning of each player's upkeep, remove all hourglass counters from permanents that player controls.";

const SIGARDA_HOST_OF_HERONS: &str = "Flying, hexproof\nSpells and abilities your opponents control can't cause you to sacrifice permanents.";

const ARGOTHIAN_WURM: &str = "Trample\nWhen this creature enters, any player may sacrifice a land of their choice. If a player does, put this creature on top of its owner's library.";

const PROWLING_PANGOLIN: &str = "When this creature enters, any player may sacrifice two creatures of their choice. If a player does, sacrifice this creature.";

const RESERVOIR_KRAKEN: &str = "Trample, ward {2}\nAt the beginning of each combat, if this creature is untapped, any opponent may tap an untapped creature they control. If they do, tap this creature and create a 1/1 blue Fish creature token with \"This token can't be blocked.\"";

/// Pass the declare-attackers priority window and declare no blockers, leaving
/// the runner ready for `combat_damage`.
fn declare_no_blockers(runner: &mut GameRunner) {
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
                return;
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::DeclareAttackers => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => return,
        }
    }
}

/// CR 510.2 + CR 603.2 + CR 608.2c: Balefire Dragon's trigger names the damaged
/// player, so "each creature that player controls" is that player's creatures
/// and never the attacker's controller's.
#[test]
fn balefire_dragon_damages_only_the_damaged_players_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario
        .add_creature_from_oracle(P0, "Balefire Dragon", 6, 6, BALEFIRE_DRAGON)
        .id();
    let own_bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let their_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let their_giant = scenario.add_creature(P1, "P1 Giant", 5, 5).id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(dragon, AttackTarget::Player(P1))])
        .expect("declare Balefire Dragon");
    declare_no_blockers(&mut runner);
    let outcome = runner.combat_damage();

    // Reach guard: the dragon dealt its 6 combat damage and its trigger resolved.
    assert_eq!(outcome.life_delta(P1), -6, "P1 takes 6 combat damage");
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved { source_id, .. } if *source_id == dragon
        )),
        "Balefire Dragon's trigger must resolve; events={:?}",
        outcome.events()
    );

    assert_eq!(outcome.zone_of(their_bear), Zone::Graveyard);
    assert_eq!(outcome.zone_of(their_giant), Zone::Graveyard);
    assert_eq!(
        outcome.zone_of(own_bear),
        Zone::Battlefield,
        "the attacker's controller's creature is not the damaged player's"
    );
}

/// CR 608.2c: in "any opponent may tap an untapped creature they control",
/// "they" is the opponent who accepts, so the choice is among that opponent's
/// creatures.
#[test]
fn reservoir_kraken_accepting_opponent_taps_their_own_creature() {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let kraken = scenario
        .add_creature_from_oracle(P0, "Reservoir Kraken", 6, 6, RESERVOIR_KRAKEN)
        .id();
    let own_bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let their_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();

    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    let mut prompted = None;
    let mut legal_for_acceptor = None;
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OpponentMayChoice { player, .. } => {
                prompted = Some(player);
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept");
            }
            WaitingFor::MultiTargetSelection {
                player,
                legal_targets,
                ..
            } => {
                legal_for_acceptor = Some((player, legal_targets.clone()));
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![their_bear],
                    })
                    .expect("pick P1's creature");
            }
            // CR 115.10a + CR 608.2d: the accepting body calls its creature no
            // "target", so the accepting player chooses it on resolution.
            WaitingFor::TriggerTargetSelection { .. } => panic!(
                "the accepting body declares no target, so no stack-time target prompt: {:?}",
                runner.state().waiting_for
            ),
            WaitingFor::Priority { .. } if runner.state().phase == Phase::BeginCombat => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => break,
        }
    }

    // Reach guard: the accepting opponent was asked.
    assert_eq!(prompted, Some(P1), "P1 must be offered the choice");
    assert_eq!(
        legal_for_acceptor,
        Some((P1, vec![their_bear])),
        "the accepting opponent chooses among their own creatures"
    );
    let state = runner.state();
    assert!(state.objects[&their_bear].tapped, "P1's creature is tapped");
    assert!(state.objects[&kraken].tapped, "Reservoir Kraken is tapped");
    assert!(
        !state.objects[&own_bear].tapped,
        "P0's creature is not the accepting opponent's"
    );
}

/// CR 608.2c + CR 608.2d: Desecration Demon's accepting opponent sacrifices a
/// creature of their own choice, and "if a player does" then taps the Demon and
/// puts a +1/+1 counter on it. Declining sacrifices nothing and changes nothing.
fn desecration_demon_run(accept: bool) -> (GameRunner, ObjectId, ObjectId, ObjectId, bool) {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
        .id();
    let p0_bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let p1_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    let mut prompted = false;
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OpponentMayChoice { player, .. } => {
                assert_eq!(player, P1);
                prompted = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("decide");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(cards.contains(&p1_bear) && !cards.contains(&p0_bear));
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![p1_bear],
                    })
                    .expect("sacrifice P1's creature");
            }
            WaitingFor::MultiTargetSelection { legal_targets, .. } => {
                assert_eq!(legal_targets, vec![p1_bear]);
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![p1_bear],
                    })
                    .expect("sacrifice P1's creature");
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::BeginCombat => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    (runner, demon, p0_bear, p1_bear, prompted)
}

#[test]
fn desecration_demon_accepted_sacrifice_taps_and_grows_the_demon() {
    let (runner, demon, p0_bear, p1_bear, prompted) = desecration_demon_run(true);
    assert!(prompted, "P1 must be offered the choice");
    let state = runner.state();
    assert!(
        !state.battlefield.contains(&p1_bear),
        "P1's creature was sacrificed"
    );
    assert!(state.battlefield.contains(&p0_bear));
    assert!(state.objects[&demon].tapped, "the Demon is tapped");
    assert_eq!(
        state.objects[&demon]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "the Demon gets a +1/+1 counter"
    );
}

#[test]
fn desecration_demon_declined_sacrifice_changes_nothing() {
    let (runner, demon, _p0_bear, p1_bear, prompted) = desecration_demon_run(false);
    assert!(prompted, "P1 must be offered the choice");
    let state = runner.state();
    assert!(state.battlefield.contains(&p1_bear));
    assert!(!state.objects[&demon].tapped);
    assert!(state.objects[&demon].counters(Reader::Outside).is_empty());
}

/// The players prompted and the selection pools offered while the stack settles.
/// `accepts` answers each may prompt; `picks` names the permanents to choose.
fn settle_sacrifice_offers(
    runner: &mut GameRunner,
    accepts: impl Fn(PlayerId) -> bool,
    picks: &[ObjectId],
) -> (Vec<PlayerId>, Vec<(Vec<ObjectId>, usize)>) {
    let (mut prompted, mut offers) = (Vec::new(), Vec::new());
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OpponentMayChoice { player, .. } => {
                prompted.push(player);
                runner
                    .act(GameAction::DecideOptionalEffect {
                        accept: accepts(player),
                    })
                    .expect("decide");
            }
            WaitingFor::MultiTargetSelection {
                legal_targets,
                min_targets,
                ..
            } => {
                let cards: Vec<ObjectId> = picks
                    .iter()
                    .copied()
                    .filter(|id| legal_targets.contains(id))
                    .collect();
                offers.push((legal_targets, min_targets));
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("select the permanents to sacrifice");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::Priority { .. } => return (prompted, offers),
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("the stack did not settle");
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn make_unsacrificeable(runner: &mut GameRunner, id: ObjectId) {
    let object = runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("object exists");
    Arc::make_mut(&mut object.base_static_definitions).push(
        StaticDefinition::new(StaticMode::Other("CantBeSacrificed".to_string()))
            .affected(TargetFilter::SelfRef),
    );
    evaluate_layers(runner.state_mut());
}

/// CR 701.21a + CR 609.3 + CR 608.2d: Sigarda's ruling names this card: a
/// protected player "can't take that option", so it is not offered, and the Demon
/// stays put unless the next opponent, who can take it, does (P2 reaches the
/// prompt either way, and its acceptance proves the trigger resolved live).
#[test]
fn sigarda_holder_cannot_take_desecration_demons_option() {
    for p2_accepts in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let demon = scenario
            .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
            .id();
        let sigarda = scenario
            .add_creature_from_oracle(P1, "Sigarda, Host of Herons", 5, 5, SIGARDA_HOST_OF_HERONS)
            .id();
        let p1_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
        let p2_bear = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
        let mut runner = scenario.build();
        runner.advance_to_phase(Phase::BeginCombat);

        let (prompted, offers) =
            settle_sacrifice_offers(&mut runner, |p| p == P1 || p2_accepts, &[p1_bear, p2_bear]);

        assert_eq!(
            prompted,
            vec![P2],
            "CR 608.2d: the protected player can't take the option, so it is not offered"
        );
        assert_eq!(
            offers,
            if p2_accepts {
                vec![(vec![p2_bear], 1)]
            } else {
                vec![]
            },
            "the protected player is offered nothing"
        );
        let state = runner.state();
        assert!(state.battlefield.contains(&sigarda));
        assert!(state.battlefield.contains(&p1_bear));
        assert_eq!(state.battlefield.contains(&p2_bear), !p2_accepts);
        assert_eq!(state.objects[&demon].tapped, p2_accepts);
        assert_eq!(plus_one_counters(&runner, demon), u32::from(p2_accepts));
    }
}

/// CR 701.21a: a creature that can't be sacrificed is not an option, so the
/// offer is only what the sacrifice can actually take.
#[test]
fn accepted_sacrifice_offer_omits_a_creature_that_cant_be_sacrificed() {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
        .id();
    let suited = scenario.add_creature(P1, "Suited Bear", 2, 2).id();
    let bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let mut runner = scenario.build();
    make_unsacrificeable(&mut runner, suited);
    runner.advance_to_phase(Phase::BeginCombat);

    let (_, offers) = settle_sacrifice_offers(&mut runner, |_| true, &[bear]);

    assert_eq!(offers, vec![(vec![bear], 1)]);
    assert!(!runner.state().battlefield.contains(&bear));
    assert!(runner.state().objects[&demon].tapped);
}

/// CR 608.2c + CR 118.12: "if a player does" reads the instruction. When the
/// selected creature turns out not to be sacrificed, the printed tail stays off.
#[test]
fn accepted_sacrifice_that_sacrifices_nothing_keeps_the_consequence_off() {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
        .id();
    let bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    for _ in 0..20 {
        match runner.state().waiting_for {
            WaitingFor::OpponentMayChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept");
            }
            WaitingFor::MultiTargetSelection { .. } => break,
            _ => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::MultiTargetSelection { .. }
        ),
        "the accepted offer reaches its selection prompt"
    );
    make_unsacrificeable(&mut runner, bear);
    let result = runner
        .act(GameAction::SelectCards { cards: vec![bear] })
        .expect("select the creature");

    assert!(!result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::PermanentSacrificed { .. })));
    let state = runner.state();
    assert!(state.stack.is_empty(), "the trigger finished resolving");
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.active_ability_continuation().is_none());
    assert!(state.battlefield.contains(&bear));
    assert!(!state.objects[&demon].tapped);
    assert_eq!(plus_one_counters(&runner, demon), 0);
}

/// CR 701.21a + CR 608.2c: "any player may sacrifice a land of their choice" is
/// performed by whichever player accepts, including one who doesn't control the
/// ability, and only then is the Wurm put on top of its owner's library.
#[test]
fn argothian_wurm_acceptor_sacrifices_their_own_land() {
    for acceptor in [P0, P1] {
        let mut scenario = main_phase_scenario(2);
        let wurm = scenario
            .add_creature_to_hand_from_oracle(P0, "Argothian Wurm", 6, 6, ARGOTHIAN_WURM)
            .id();
        let p0_land = scenario.add_basic_land(P0, ManaColor::Green);
        let p1_land = scenario.add_basic_land(P1, ManaColor::Green);
        let mut runner = scenario.build();
        cast_free(&mut runner, wurm);

        let (prompted, offers) =
            settle_sacrifice_offers(&mut runner, |p| p == acceptor, &[p0_land, p1_land]);

        assert!(prompted.contains(&acceptor), "{acceptor:?} was prompted");
        let (kept, sacrificed) = if acceptor == P0 {
            (p1_land, p0_land)
        } else {
            (p0_land, p1_land)
        };
        assert_eq!(offers, vec![(vec![sacrificed], 1)]);
        let state = runner.state();
        assert!(!state.battlefield.contains(&sacrificed));
        assert!(state.battlefield.contains(&kept));
        assert_eq!(state.objects[&wurm].zone, Zone::Library);
    }
}

/// CR 608.2d: "sacrifice two creatures" is exact. Two are chosen and sacrificed
/// before "if a player does" applies; a player with fewer than two creatures
/// can't take that option, so it is not offered (P0 controls only the Pangolin).
#[test]
fn prowling_pangolin_acceptor_must_sacrifice_exactly_two_creatures() {
    for creatures in [3, 1] {
        let mut scenario = main_phase_scenario(2);
        let pangolin = scenario
            .add_creature_to_hand_from_oracle(P0, "Prowling Pangolin", 6, 5, PROWLING_PANGOLIN)
            .id();
        let bears: Vec<ObjectId> = (0..creatures)
            .map(|n| {
                scenario
                    .add_creature(P1, &format!("P1 Bear {n}"), 2, 2)
                    .id()
            })
            .collect();
        let mut runner = scenario.build();
        cast_free(&mut runner, pangolin);
        // Reach guard: the Pangolin resolves and its enters trigger goes on the stack.
        for _ in 0..8 {
            if runner.state().objects[&pangolin].zone == Zone::Battlefield {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        assert!(
            runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.source_id == pangolin),
            "the Pangolin's enters trigger is on the stack"
        );

        let (prompted, offers) =
            settle_sacrifice_offers(&mut runner, |p| p == P1, &bears[..bears.len().min(2)]);

        let state = runner.state();
        if creatures == 3 {
            assert_eq!(
                prompted,
                vec![P1],
                "CR 608.2d: P0 controls only the Pangolin, so only P1 is offered"
            );
            assert_eq!(offers.len(), 1);
            assert_eq!(offers[0].1, 2, "exactly two creatures");
            assert!(!state.battlefield.contains(&bears[0]));
            assert!(!state.battlefield.contains(&bears[1]));
            assert!(state.battlefield.contains(&bears[2]));
            assert_eq!(state.objects[&pangolin].zone, Zone::Graveyard);
        } else {
            assert!(
                prompted.is_empty(),
                "CR 608.2d: no player controls two creatures to sacrifice, so no one is offered"
            );
            assert!(offers.is_empty(), "one creature can't take the option");
            assert!(state.battlefield.contains(&bears[0]));
            assert!(state.battlefield.contains(&pangolin));
        }
    }
}

/// Drives `upkeep_player`'s upkeep until that player's draw step is reached.
/// Panics if Temporal Distortion's trigger ever asks for a target (#9899).
fn drive_temporal_distortion_upkeep(runner: &mut GameRunner, upkeep_player: PlayerId) {
    // Advance once: re-calling `advance_to_phase` during the upkeep restarts the
    // step and fires the upkeep trigger again. Settle with `act` only.
    runner.advance_to_phase(Phase::Draw);
    for _ in 0..40 {
        let state = runner.state();
        if state.phase == Phase::Draw && state.active_player == upkeep_player {
            return;
        }
        match state.waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::TriggerTargetSelection { .. } => panic!(
                "#9899: Temporal Distortion's mass removal must not ask for a target; \
                 waiting_for={:?}",
                state.waiting_for
            ),
            other => panic!("unexpected waiting_for during the upkeep: {other:?}"),
        }
    }
    let state = runner.state();
    panic!(
        "the drive must reach the upkeep player's draw step; phase={:?} active={:?} \
         waiting_for={:?}",
        state.phase, state.active_player, state.waiting_for
    );
}

/// CR 608.2c + CR 122.1 + CR 115.10a: in Temporal Distortion's "at the
/// beginning of each player's upkeep, remove all hourglass counters from
/// permanents that player controls", "that player" is the upkeep player and the
/// bare plural names every one of that player's permanents, with no target. So
/// each of the upkeep player's permanents (creatures and non-creatures alike)
/// loses its hourglass counters, and the other player's permanents keep theirs.
#[test]
fn temporal_distortion_removes_counters_from_the_upkeep_players_permanents() {
    let hourglass = || CounterType::Generic("hourglass".to_string());
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.with_library_top(P0, &["P0 Top A", "P0 Top B", "P0 Top C"]);
    scenario.with_library_top(P1, &["P1 Top A", "P1 Top B", "P1 Top C"]);
    scenario.at_phase(Phase::End);
    scenario.add_enchantment_from_oracle(P0, "Temporal Distortion", TEMPORAL_DISTORTION);
    let c0 = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let c1a = scenario.add_creature(P1, "P1 Bear A", 2, 2).id();
    let c1b = scenario.add_creature(P1, "P1 Bear B", 2, 2).id();
    // A non-creature permanent: the population is "permanents", not creatures.
    let a1 = scenario.add_artifact_from_oracle(P1, "P1 Relic", "").id();
    for permanent in [c0, c1a, c1b, a1] {
        scenario.with_counter(permanent, hourglass(), 1);
    }
    let mut runner = scenario.build();
    let counters = |runner: &GameRunner, id| {
        runner.state().objects[&id]
            .counters(Reader::Outside)
            .get(&hourglass())
            .copied()
            .unwrap_or(0)
    };
    // Reach guard: every permanent starts with its counter.
    for permanent in [c0, c1a, c1b, a1] {
        assert_eq!(counters(&runner, permanent), 1);
    }

    drive_temporal_distortion_upkeep(&mut runner, P1);

    assert_eq!(
        counters(&runner, c0),
        1,
        "the source controller's creature is not the upkeep player's"
    );
    for permanent in [c1a, c1b, a1] {
        assert_eq!(
            counters(&runner, permanent),
            0,
            "every permanent the upkeep player controls loses its hourglass counter"
        );
    }
}

/// The scoped player flips with the upkeep: on the source controller's own
/// upkeep only that player's permanents lose their hourglass counters.
#[test]
fn temporal_distortion_on_its_controllers_upkeep_spares_the_opponent() {
    let hourglass = || CounterType::Generic("hourglass".to_string());
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.with_library_top(P0, &["P0 Top A", "P0 Top B", "P0 Top C"]);
    scenario.with_library_top(P1, &["P1 Top A", "P1 Top B", "P1 Top C"]);
    scenario.at_phase(Phase::End);
    scenario.add_enchantment_from_oracle(P0, "Temporal Distortion", TEMPORAL_DISTORTION);
    let c0 = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let l0 = scenario.add_basic_land(P0, ManaColor::Green);
    let c1 = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    for permanent in [c0, l0, c1] {
        scenario.with_counter(permanent, hourglass(), 1);
    }
    let mut runner = scenario.build();
    // Start in P1's end step so the next upkeep is P0's.
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    let counters = |runner: &GameRunner, id| {
        runner.state().objects[&id]
            .counters(Reader::Outside)
            .get(&hourglass())
            .copied()
            .unwrap_or(0)
    };
    for permanent in [c0, l0, c1] {
        assert_eq!(counters(&runner, permanent), 1, "reach guard");
    }

    drive_temporal_distortion_upkeep(&mut runner, P0);

    assert_eq!(counters(&runner, c0), 0, "P0's creature loses its counter");
    assert_eq!(counters(&runner, l0), 0, "P0's land loses its counter");
    assert_eq!(counters(&runner, c1), 1, "P1's creature keeps its counter");
}

/// An opponent (P1) casts "Put a +1/+1 counter on target creature" at a
/// creature controlled by `recipient_controller` while P0's watcher, built from
/// `watcher_oracle`, looks on. Returns how many of the watcher's effects
/// resolved and P0's life change.
fn watcher_response_to_opponent_counter(
    watcher_oracle: &str,
    recipient_controller: PlayerId,
) -> (usize, i32) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let watcher = scenario
        .add_creature_from_oracle(P0, "Counter Watcher", 2, 2, watcher_oracle)
        .id();
    let recipient = scenario
        .add_creature(recipient_controller, "Recipient Bear", 2, 2)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Opp Bolster",
            true,
            "Put a +1/+1 counter on target creature.",
        )
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    let outcome = runner.cast(spell).target_objects(&[recipient]).resolve();

    // Reach guard: the opponent's counter landed.
    outcome.assert_counters(recipient, CounterType::Plus1Plus1, 1);
    let firings = outcome
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved { source_id, .. } if *source_id == watcher
            )
        })
        .count();
    (firings, outcome.life_delta(P0))
}

/// CR 608.2c + CR 603.2: in "whenever an opponent puts one or more counters
/// on another creature they control" and "… on one or more creatures they
/// control", "they" is the opponent who placed the counters (the trigger's
/// actor), not the watcher's controller, so only a placement on that
/// opponent's creature matches the trigger event. The two forms reach the
/// "another " and "one or more " subject arms, which must read the actor scope
/// like the "a "/"an " arm (Bold Plagiarist).
///
/// Per form: a counter on the placing opponent's creature fires once (CR
/// 603.2c: 1 firing, +1 life); a counter on the watcher controller's creature
/// does not (the actor gate still passes, so only the "they control" recipient
/// gate suppresses it).
#[test]
fn counter_placement_subject_binds_they_control_to_the_placing_opponent() {
    let forms = [
        "Whenever an opponent puts one or more counters on another creature they control, you gain 1 life.",
        "Whenever an opponent puts one or more counters on one or more creatures they control, you gain 1 life.",
    ];
    let observed: Vec<_> = forms
        .iter()
        .map(|form| {
            (
                *form,
                watcher_response_to_opponent_counter(form, P1),
                watcher_response_to_opponent_counter(form, P0),
            )
        })
        .collect();
    let expected: Vec<_> = forms.iter().map(|form| (*form, (1, 1), (0, 0))).collect();
    assert_eq!(
        observed, expected,
        "(form, on the opponent's creature, on your creature) as (firings, P0 life change)"
    );
}

const P2: PlayerId = PlayerId(2);

const ANATHEMANCER: &str = "When this creature enters, it deals damage to target player equal to the number of nonbasic lands that player controls.\nUnearth {5}{B}{R} ({5}{B}{R}: Return this card from your graveyard to the battlefield. It gains haste. Exile it at the beginning of the next end step or if it would leave the battlefield. Unearth only as a sorcery.)";
const ALPHA_BRAWL: &str = "Target creature an opponent controls deals damage equal to its power to each other creature that player controls, then each of those creatures deals damage equal to its power to that creature.";
const IMPERIAL_EDICT: &str =
    "Target opponent chooses a creature they control. Destroy that creature.";
const EUNUCHS_INTRIGUES: &str = "Target opponent chooses a creature they control. Other creatures they control can't block this turn.";
const WEI_ASSASSINS: &str = "When this creature enters, target opponent chooses a creature they control. Destroy that creature.";
const ORACLE_EN_VEC: &str = "{T}: Target opponent chooses any number of creatures they control. During that player's next turn, the chosen creatures attack if able, and other creatures can't attack. At the beginning of that turn's end step, destroy each of the chosen creatures that didn't attack this turn. Activate only during your turn.";
const DONG_ZHOU: &str = "When Dong Zhou enters, target creature an opponent controls deals damage equal to its power to that player.";
const PRICE_OF_PROGRESS: &str = "Price of Progress deals damage to each player equal to twice the number of nonbasic lands that player controls.";
const ACIDIC_SOIL: &str =
    "Acidic Soil deals damage to each player equal to the number of lands they control.";
const SHADRIX_SILVERQUILL: &str = "Flying, double strike\nAt the beginning of combat on your turn, you may choose two. Each mode must target a different player.\n• Target player creates a 2/1 white and black Inkling creature token with flying.\n• Target player draws a card and loses 1 life.\n• Target player puts a +1/+1 counter on each creature they control.";
const BREAK_UNDER_PRESSURE: &str = "Target opponent sacrifices a creature or planeswalker with the greatest mana value among creatures and planeswalkers they control. You gain 2 life.";
/// The Consume half of Consecrate // Consume.
const CONSUME: &str = "Target player sacrifices a creature with the greatest power among creatures they control. You gain life equal to its power.";

/// A non-basic land for P-relative land counts.
const COLORLESS_LAND: &str = "{T}: Add {C}.";

pub(super) fn main_phase_scenario(players: u8) -> GameScenario {
    let mut scenario = if players == 2 {
        GameScenario::new()
    } else {
        GameScenario::new_n_player(players, 7)
    };
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// The legal set a target prompt currently offers: the live per-choice set when
/// published, else the slot's static set.
fn offered_targets(waiting: &WaitingFor) -> Option<(Vec<TargetRef>, bool)> {
    match waiting {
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
            let slot = target_slots.get(selection.current_slot);
            let legal = if selection.current_legal_targets.is_empty() {
                slot.map(|slot| slot.legal_targets.clone())
                    .unwrap_or_default()
            } else {
                selection.current_legal_targets.clone()
            };
            Some((legal, slot.is_some_and(|slot| slot.optional)))
        }
        _ => None,
    }
}

/// Drive every prompt until the stack is empty, recording each target
/// prompt's offer. A target prompt takes the first preference it offers (each
/// preference is used once); an optional prompt offering none is declined.
/// Modal prompts select `modes`; a "you may" prompt is accepted.
pub(super) fn settle_recording_offers(
    runner: &mut GameRunner,
    prefs: &[TargetRef],
    modes: &[usize],
) -> Vec<Vec<TargetRef>> {
    let mut prefs = prefs.to_vec();
    let mut offers = Vec::new();
    for _ in 0..120 {
        let waiting = runner.state().waiting_for.clone();
        if let Some((legal, optional)) = offered_targets(&waiting) {
            let target = match prefs.iter().position(|pref| legal.contains(pref)) {
                Some(index) => Some(prefs.remove(index)),
                None if optional => None,
                None => panic!("required target prompt offers no preference: {legal:?}"),
            };
            offers.push(legal);
            runner
                .act(GameAction::ChooseTarget { target })
                .expect("choose target");
            continue;
        }
        let action = match waiting {
            WaitingFor::ModeChoice { .. } | WaitingFor::AbilityModeChoice { .. } => {
                GameAction::SelectModes {
                    indices: modes.to_vec(),
                }
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return offers,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("answer prompt");
    }
    panic!("the stack did not settle; offers so far: {offers:?}");
}

pub(super) fn cast_free(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
}

/// The object offers among `offers` (the player declarations excluded).
fn object_offers(offers: &[Vec<TargetRef>]) -> Vec<Vec<TargetRef>> {
    offers
        .iter()
        .filter(|offer| {
            offer
                .iter()
                .any(|target| matches!(target, TargetRef::Object(_)))
        })
        .cloned()
        .collect()
}

/// The object is on the battlefield with no counters and no damage.
fn assert_untouched(runner: &GameRunner, id: ObjectId, label: &str) {
    let object = &runner.state().objects[&id];
    assert_eq!(
        object.zone,
        Zone::Battlefield,
        "{label} stays on the battlefield"
    );
    assert!(
        object.counters(Reader::Outside).is_empty(),
        "{label} gets no counters"
    );
    assert_eq!(
        object.damage_marked(Reader::Outside),
        0,
        "{label} is dealt no damage"
    );
}

/// CR 115.1 + CR 608.2c: Anathemancer's "that player" is the target player, so
/// the damage counts the target player's nonbasic lands, never the caster's.
#[test]
fn anathemancer_counts_the_target_players_nonbasic_lands() {
    let mut scenario = main_phase_scenario(2);
    scenario.add_land_from_oracle(P0, "P0 Nonbasic", COLORLESS_LAND);
    scenario.add_land_from_oracle(P1, "P1 Nonbasic A", COLORLESS_LAND);
    scenario.add_land_from_oracle(P1, "P1 Nonbasic B", COLORLESS_LAND);
    let anathemancer = scenario
        .add_creature_to_hand_from_oracle(P0, "Anathemancer", 2, 2, ANATHEMANCER)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(anathemancer).target_player(P1).resolve();

    assert_eq!(
        outcome.life_delta(P1),
        -2,
        "P1 controls two nonbasic lands; P0's one is not counted"
    );
    assert_eq!(outcome.life_delta(P0), 0);
    assert!(
        !matches!(
            outcome.final_waiting_for(),
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        ),
        "the declared player is the only target: {:?}",
        outcome.final_waiting_for()
    );
}

/// CR 608.2c + CR 120.3a: Price of Progress's "that player" is each player in
/// turn, so each player is dealt twice their own nonbasic-land count.
#[test]
fn price_of_progress_doubles_each_players_own_nonbasic_lands() {
    let mut scenario = main_phase_scenario(2);
    scenario.add_land_from_oracle(P0, "P0 Nonbasic", COLORLESS_LAND);
    scenario.add_land_from_oracle(P1, "P1 Nonbasic A", COLORLESS_LAND);
    scenario.add_land_from_oracle(P1, "P1 Nonbasic B", COLORLESS_LAND);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Price of Progress", true, PRICE_OF_PROGRESS)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();

    assert_eq!(outcome.life_delta(P1), -4, "twice P1's two nonbasic lands");
    assert_eq!(outcome.life_delta(P0), -2, "twice P0's one nonbasic land");
}

/// Sibling of the Price of Progress row without the composite amount: Acidic
/// Soil deals each player damage equal to that player's own land count.
#[test]
fn acidic_soil_counts_each_players_own_lands() {
    let mut scenario = main_phase_scenario(2);
    scenario.add_land_from_oracle(P0, "P0 Nonbasic", COLORLESS_LAND);
    scenario.add_land_from_oracle(P1, "P1 Nonbasic A", COLORLESS_LAND);
    scenario.add_land_from_oracle(P1, "P1 Nonbasic B", COLORLESS_LAND);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Acidic Soil", false, ACIDIC_SOIL)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();

    assert_eq!(outcome.life_delta(P1), -2, "P1's two lands");
    assert_eq!(outcome.life_delta(P0), -1, "P0's one land");
}

// ---------------------------------------------------------------------------
// CR 107.3c: the per-player antecedent class, reached through a where-X clause.
//
// The rows above pin a controller anaphor sitting in a DIRECT amount — the
// per-player class (Acidic Soil, Price of Progress) and the declared-target
// class (Anathemancer). The row below is the per-player one's `", where X is …"`
// sibling: the anaphor sits inside a count the where-clause DEFINES rather than
// in the amount itself, so it reaches the binder down a separate lowering path
// (`WhereXBinding`) that supplied no antecedents at all before issue #6508.
//
// SCOPE, stated honestly: the DECLARED-TARGET half of the where-X row is NOT
// covered here. Measurement showed it splits further — a target declared by a
// PRIOR clause (Curious Herd) and one declared by the clause's OWN subject
// (Jovial Evil; the chained sibling of Pact of the Serpent) — and the latter is
// resolved inside the ctx-free `oracle_nom::quantity` combinator layer, which
// binds the anaphor to `You` with no antecedent reachable and discards it, so it
// cannot be rebound downstream. Covering it means threading antecedents through
// that pure-combinator layer; tracked separately, not attempted here. The
// pronoun is NOT the discriminator in any of these — both halves print both
// "they" and "that player" — so no hard-coded scope is right for the set.
// ---------------------------------------------------------------------------

const CITADEL_OF_PAIN: &str = "At the beginning of each player's end step, this enchantment deals X damage to that player, where X is the number of untapped lands they control.";
const PSYCHIC_ALLERGY: &str = "As this enchantment enters, choose a color.\nAt the beginning of each opponent's upkeep, this enchantment deals X damage to that player, where X is the number of nontoken permanents of the chosen color they control.\nAt the beginning of your upkeep, destroy this enchantment unless you sacrifice two Islands.";

/// CR 107.3 + CR 608.2c: Citadel of Pain's where-X count says "they control"
/// of the player whose end step it is, so each player is dealt damage equal to
/// THEIR OWN untapped lands. The per-player sibling of the Curious Herd row —
/// same grammar, different antecedent.
///
/// The board gives the two players different untapped-land counts, so the
/// opponent's end step separates the three readings: the correct one (the
/// opponent takes their own count), a count bound to the enchantment's
/// controller (the opponent takes the controller's count), and a trigger that
/// fires only on the controller's own end step (the opponent takes nothing).
#[test]
fn citadel_of_pain_hits_each_player_for_their_own_untapped_lands() {
    const CONTROLLER_LANDS: i32 = 5;
    const OPPONENT_LANDS: i32 = 2;

    let mut scenario = main_phase_scenario(2);
    for &player in &[P0, P1] {
        scenario.with_library_top(player, &["Lib A", "Lib B", "Lib C", "Lib D"]);
    }
    let citadel = scenario
        .add_enchantment_from_oracle(P0, "Citadel of Pain", CITADEL_OF_PAIN)
        .id();
    for _ in 0..CONTROLLER_LANDS {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    for _ in 0..OPPONENT_LANDS {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let mut runner = scenario.build();

    // CR 603.2: reach-guard — the end-step trigger must exist at all, so a
    // "takes nothing" assertion below cannot pass by the card not parsing.
    assert!(
        runner.state().objects[&citadel]
            .trigger_definitions
            .iter_unchecked()
            .any(|entry| {
                entry.definition.mode == TriggerMode::Phase
                    && entry.definition.phase == Some(Phase::End)
            }),
        "reach-guard: Citadel of Pain's Oracle text must provide its end-step trigger"
    );
    let (p0_start, p1_start) = (life(&runner, P0), life(&runner, P1));

    runner.advance_to_end_step();
    assert!(
        runner.state().active_player == P0 && runner.state().phase == Phase::End,
        "must reach P0's end step; stopped at {:?} of {:?}'s turn on {:?}",
        runner.state().phase,
        runner.state().active_player,
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        life(&runner, P0),
        p0_start - CONTROLLER_LANDS,
        "on P0's end step, P0 takes damage equal to the untapped lands P0 controls"
    );
    assert_eq!(
        life(&runner, P1),
        p1_start,
        "P1 takes nothing on P0's end step"
    );

    pass_priority_into_end_step_of(&mut runner, P1);
    // CR 603.2: it fires again on the opponent's end step. The ability is
    // controlled by P0, but "that player" and "they" are the end-step player.
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == citadel && entry.controller == P0),
        "Citadel's P0-controlled trigger must be on the stack at P1's end step; stack={:?}",
        runner.state().stack
    );
    runner.advance_until_stack_empty();

    // CR 120.3a: damage to a player causes that much life loss.
    assert_eq!(
        life(&runner, P1),
        p1_start - OPPONENT_LANDS,
        "on P1's end step, P1 takes damage equal to the untapped lands P1 controls \
         ({OPPONENT_LANDS}), not the lands its controller controls ({CONTROLLER_LANDS})"
    );
    assert_eq!(
        life(&runner, P0),
        p0_start - CONTROLLER_LANDS,
        "the controller takes nothing more on the opponent's end step"
    );
}

/// A player's current life total.
fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

/// Pass priority on the real action path until `player`'s end step has begun.
///
/// `GameRunner::advance_to_phase` re-enters the turn interpreter for the step it
/// is already in, which re-runs that step's beginning-of-step triggers when it
/// is called with priority open. Walking with `PassPriority` is what a client
/// does, so each end step fires Citadel of Pain exactly once.
fn pass_priority_into_end_step_of(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..60 {
        let state = runner.state();
        if state.active_player == player && state.phase == Phase::End {
            return;
        }
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt while advancing: {:?}",
            state.waiting_for
        );
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority must be accepted");
    }
    panic!(
        "did not reach {player:?}'s end step; stopped at {:?} of {:?}'s turn",
        runner.state().phase,
        runner.state().active_player
    );
}

/// Coverage honesty (CR 107.3c): Psychic Allergy's where-X count is the same
/// per-player anaphor as Citadel of Pain's, but its filter reads the colour
/// chosen as the enchantment entered — which the engine cannot represent. The
/// antecedent threading must NOT flip that count to falsely-supported; the
/// clause stays an honest `where_x_binding` gap.
///
/// This is the row that keeps the fix from buying coverage it did not earn.
#[test]
fn psychic_allergy_where_x_chosen_colour_count_stays_an_honest_gap() {
    let parsed = parse_oracle_text(
        PSYCHIC_ALLERGY,
        "Psychic Allergy",
        &[],
        &["Enchantment".to_string()],
        &[],
    );
    // Both of this card's triggers are `Phase::Upkeep` ("each opponent's" and
    // "your"), so picking one by phase alone would be ambiguous. Assert over the
    // whole parse instead: the damage clause must be absent and the gap present.
    let upkeep_triggers: Vec<_> = parsed
        .triggers
        .iter()
        .filter(|trigger| {
            trigger.mode == TriggerMode::Phase && trigger.phase == Some(Phase::Upkeep)
        })
        .collect();
    assert_eq!(
        upkeep_triggers.len(),
        2,
        "reach-guard: both upkeep triggers must parse, so the assertions below \
         cannot pass by the card failing to parse at all: {parsed:?}"
    );
    let effects: Vec<&Effect> = parsed
        .triggers
        .iter()
        .filter_map(|trigger| trigger.execute.as_deref())
        .map(|ability| ability.effect.as_ref())
        .collect();
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Unimplemented { name, .. } if name == "where_x_binding"
        )),
        "the chosen-colour count has no typed home, so the clause must stay an \
         honest where_x_binding gap: {effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::DealDamage { .. })),
        "a lowered DealDamage here would mean the chosen-colour count was bound \
         anyway and silently resolves to 0 while reading as supported: {effects:?}"
    );
}

/// CR 109.4 + CR 608.2c + CR 704.3: Alpha Brawl's "that player" is the
/// controller of the target creature, so its other creatures are dealt damage
/// and then each of those creatures (even B after lethal Clause 1 damage)
/// deals damage equal to its power back to A, killing A.
#[test]
fn alpha_brawl_damages_the_target_creatures_controllers_other_creatures() {
    let mut scenario = main_phase_scenario(2);
    let a = scenario.add_creature(P1, "P1 Brawler A", 3, 3).id();
    let b = scenario.add_creature(P1, "P1 Bystander B", 2, 2).id();
    let c = scenario.add_creature(P1, "P1 Bystander C", 4, 4).id();
    let d = scenario.add_creature(P0, "P0 Bystander D", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Alpha Brawl", false, ALPHA_BRAWL)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_object(a).resolve();

    assert_eq!(
        outcome.zone_of(a),
        Zone::Graveyard,
        "B (2) + C (4) = 6 damage back to A (3/3) kills A"
    );
    assert_eq!(
        outcome.zone_of(b),
        Zone::Graveyard,
        "A deals 3 damage to P1's 2/2"
    );
    assert_eq!(outcome.zone_of(c), Zone::Battlefield, "P1's 4/4 survives 3");
    assert_eq!(
        outcome.zone_of(d),
        Zone::Battlefield,
        "the caster's creature is not the target creature's controller's"
    );
}

/// CR 109.4 + CR 608.2c: Dong Zhou's "that player" is the target creature's
/// controller, who is dealt damage equal to its power.
#[test]
fn dong_zhou_damages_the_target_creatures_controller() {
    let mut scenario = main_phase_scenario(2);
    let brute = scenario.add_creature(P1, "P1 Brute", 3, 3).id();
    let dong_zhou = scenario
        .add_creature_to_hand_from_oracle(P0, "Dong Zhou, the Tyrant", 3, 3, DONG_ZHOU)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(dong_zhou).target_object(brute).resolve();

    assert_eq!(outcome.life_delta(P1), -3, "P1 controls the 3-power target");
    assert_eq!(outcome.life_delta(P0), 0, "the trigger's controller is not");
}

/// CR 608.2c: Imperial Edict's "they" is the target opponent, so the creature
/// it destroys is that opponent's. This pins the binding only: who makes the
/// choice, and when, is issue #9915.
#[test]
fn imperial_edict_destroys_a_creature_the_target_opponent_controls() {
    let mut scenario = main_phase_scenario(2);
    let theirs = scenario.add_creature(P1, "P1 Beast", 2, 2).id();
    let mine = scenario.add_creature(P0, "P0 Beast", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Imperial Edict", false, IMPERIAL_EDICT)
        .id();
    let mut runner = scenario.build();

    // The caster's creature is listed first: a creature choice that admits it
    // takes it.
    let outcome = runner
        .cast(spell)
        .target_player(P1)
        .target_objects(&[mine, theirs])
        .resolve();

    assert_eq!(outcome.zone_of(theirs), Zone::Graveyard);
    assert_eq!(outcome.zone_of(mine), Zone::Battlefield);
}

/// The three-player X/Y/Z board: P1 controls X, P2 controls Y, P0 controls Z.
struct TargetOpponentBoard {
    x: ObjectId,
    y: ObjectId,
    z: ObjectId,
}

fn target_opponent_board(scenario: &mut GameScenario) -> TargetOpponentBoard {
    TargetOpponentBoard {
        x: scenario.add_creature(P1, "P1 X", 2, 2).id(),
        y: scenario.add_creature(P2, "P2 Y", 2, 2).id(),
        z: scenario.add_creature(P0, "P0 Z", 2, 2).id(),
    }
}

/// CR 608.2c: in the Imperial Edict family, "a creature they control" is a
/// creature the target opponent controls: with P1 declared, every creature
/// offer is exactly P1's X, never P2's Y or the caster's Z. The binding level
/// only (#9915 tracks who makes the choice).
#[test]
fn target_opponent_family_offers_only_the_target_opponents_creatures() {
    // (name, Oracle text, X's zone after resolution)
    for (name, text, x_zone) in [
        ("Imperial Edict", IMPERIAL_EDICT, Zone::Graveyard),
        ("Eunuchs' Intrigues", EUNUCHS_INTRIGUES, Zone::Battlefield),
    ] {
        let mut scenario = main_phase_scenario(3);
        let board = target_opponent_board(&mut scenario);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, false, text)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        cast_free(&mut runner, spell);
        let offers = settle_recording_offers(
            &mut runner,
            &[
                TargetRef::Player(P1),
                TargetRef::Object(board.z),
                TargetRef::Object(board.y),
                TargetRef::Object(board.x),
            ],
            &[],
        );
        assert_eq!(
            object_offers(&offers),
            vec![vec![TargetRef::Object(board.x)]],
            "{name}: offers {offers:?}"
        );
        assert_eq!(runner.state().objects[&board.x].zone, x_zone, "{name}");
        assert_untouched(&runner, board.y, &format!("{name}: P2's Y"));
        assert_untouched(&runner, board.z, &format!("{name}: P0's Z"));
    }

    // Triggered: Wei Assassins' enters trigger.
    let mut scenario = main_phase_scenario(3);
    let board = target_opponent_board(&mut scenario);
    let assassins = scenario
        .add_creature_to_hand_from_oracle(P0, "Wei Assassins", 3, 2, WEI_ASSASSINS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    cast_free(&mut runner, assassins);
    let offers = settle_recording_offers(
        &mut runner,
        &[
            TargetRef::Player(P1),
            TargetRef::Object(board.z),
            TargetRef::Object(assassins),
            TargetRef::Object(board.y),
            TargetRef::Object(board.x),
        ],
        &[],
    );
    assert_eq!(
        object_offers(&offers),
        vec![vec![TargetRef::Object(board.x)]],
        "Wei Assassins: offers {offers:?}"
    );
    assert_eq!(runner.state().objects[&board.x].zone, Zone::Graveyard);
    assert_untouched(&runner, board.y, "Wei Assassins: P2's Y");
    assert_untouched(&runner, board.z, "Wei Assassins: P0's Z");

    // Activated: Oracle en-Vec.
    let mut scenario = main_phase_scenario(3);
    let board = target_opponent_board(&mut scenario);
    let en_vec = scenario
        .add_creature_from_oracle(P0, "Oracle en-Vec", 1, 1, ORACLE_EN_VEC)
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: en_vec,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate Oracle en-Vec");
    let offers = settle_recording_offers(
        &mut runner,
        &[
            TargetRef::Player(P1),
            TargetRef::Object(board.z),
            TargetRef::Object(en_vec),
            TargetRef::Object(board.y),
            TargetRef::Object(board.x),
        ],
        &[],
    );
    assert_eq!(
        object_offers(&offers),
        vec![vec![TargetRef::Object(board.x)]],
        "Oracle en-Vec: offers {offers:?}"
    );
    assert_untouched(&runner, board.y, "Oracle en-Vec: P2's Y");
    assert_untouched(&runner, board.z, "Oracle en-Vec: P0's Z");
}

/// CR 608.2c + CR 115.1: in a modal trigger whose modes must target different
/// players, "each creature they control" is the player that mode targets.
#[test]
fn shadrix_silverquill_counter_mode_reads_its_own_target_player() {
    // (mode 2's player, mode 3's player)
    for (draws, counters) in [(P0, P1), (P1, P0)] {
        let mut scenario = main_phase_scenario(2);
        let shadrix = scenario
            .add_creature_from_oracle(P0, "Shadrix Silverquill", 2, 5, SHADRIX_SILVERQUILL)
            .id();
        let p0_bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
        let p1_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
        scenario.with_library_top(P0, &["P0 Card A", "P0 Card B"]);
        scenario.with_library_top(P1, &["P1 Card A", "P1 Card B"]);
        let mut runner = scenario.build();
        let hand_before = |runner: &GameRunner, player: PlayerId| {
            runner.state().players[player.0 as usize].hand.len()
        };
        let hands = (hand_before(&runner, P0), hand_before(&runner, P1));

        // Advance once: re-calling `advance_to_phase` mid-step re-fires the
        // beginning-of-combat trigger.
        runner.advance_to_phase(Phase::BeginCombat);
        settle_recording_offers(
            &mut runner,
            &[TargetRef::Player(draws), TargetRef::Player(counters)],
            &[1, 2],
        );

        let state = runner.state();
        let plus_one = |id: ObjectId| {
            state.objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        };
        // Reach guard: mode 2 resolved for its player.
        let drawer_hand_before = if draws == P0 { hands.0 } else { hands.1 };
        assert_eq!(
            state.players[draws.0 as usize].hand.len(),
            drawer_hand_before + 1,
            "mode 2's player draws a card"
        );
        assert_eq!(state.players[draws.0 as usize].life, 19);

        let (counted, uncounted): (Vec<ObjectId>, Vec<ObjectId>) = if counters == P1 {
            (vec![p1_bear], vec![p0_bear, shadrix])
        } else {
            (vec![p0_bear, shadrix], vec![p1_bear])
        };
        for id in counted {
            assert_eq!(plus_one(id), 1, "mode 3's player's creature gets a counter");
        }
        for id in uncounted {
            assert_eq!(plus_one(id), 0, "mode 2's player's creature gets none");
        }
    }
}

/// The mana-value board: P1 controls X1 (creature, MV 2, 2/2), X2 (creature,
/// MV `x2_mana_value`, 3/3) and XP (planeswalker, MV 4); P2 controls Y
/// (creature, MV 5); P0 controls Z (creature, MV 6), Z2 (creature, MV 1) and ZP
/// (planeswalker, MV 3). Shared with `strategic_betrayal_6505.rs`.
pub(super) struct ManaValueBoard {
    pub(super) x1: ObjectId,
    pub(super) x2: ObjectId,
    pub(super) xp: ObjectId,
    pub(super) y: ObjectId,
    pub(super) z: ObjectId,
    pub(super) z2: ObjectId,
    pub(super) zp: ObjectId,
}

pub(super) fn mana_value_board(scenario: &mut GameScenario, x2_mana_value: u32) -> ManaValueBoard {
    ManaValueBoard {
        x1: scenario
            .add_creature(P1, "P1 X1", 2, 2)
            .with_mana_cost(ManaCost::generic(2))
            .id(),
        x2: scenario
            .add_creature(P1, "P1 X2", 3, 3)
            .with_mana_cost(ManaCost::generic(x2_mana_value))
            .id(),
        xp: scenario
            .add_creature(P1, "P1 XP", 0, 0)
            .as_planeswalker_with_loyalty("Jace", 3)
            .with_mana_cost(ManaCost::generic(4))
            .id(),
        y: scenario
            .add_creature(P2, "P2 Y", 2, 2)
            .with_mana_cost(ManaCost::generic(5))
            .id(),
        z: scenario
            .add_creature(P0, "P0 Z", 2, 2)
            .with_mana_cost(ManaCost::generic(6))
            .id(),
        z2: scenario
            .add_creature(P0, "P0 Z2", 1, 1)
            .with_mana_cost(ManaCost::generic(1))
            .id(),
        zp: scenario
            .add_creature(P0, "P0 ZP", 0, 0)
            .as_planeswalker_with_loyalty("Chandra", 3)
            .with_mana_cost(ManaCost::generic(3))
            .id(),
    }
}

/// CR 608.2c + CR 202.3: Break Under Pressure's greatest mana value is taken
/// over the target opponent's creatures and planeswalkers as one group, and
/// that opponent chooses among the tied ones as the spell resolves.
#[test]
fn break_under_pressure_sacrifices_the_target_opponents_greatest_mana_value() {
    // Tie: X2 and XP are P1's greatest (MV 4); P2's Y (MV 5) and P0's Z (MV 6)
    // are higher but not P1's.
    let mut scenario = main_phase_scenario(3);
    let board = mana_value_board(&mut scenario, 4);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Break Under Pressure", true, BREAK_UNDER_PRESSURE)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_player(P1).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::EffectZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P1, "the target opponent sacrifices");
            let mut offered = cards.clone();
            offered.sort();
            let mut expected = vec![board.x2, board.xp];
            expected.sort();
            assert_eq!(offered, expected, "P1's tied greatest mana values");
        }
        other => panic!("expected P1's sacrifice choice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![board.x2],
        })
        .expect("P1 sacrifices X2");
    let state = runner.state();
    assert_eq!(state.objects[&board.x2].zone, Zone::Graveyard);
    for (id, label) in [
        (board.x1, "X1"),
        (board.xp, "XP"),
        (board.y, "Y"),
        (board.z, "Z"),
        (board.z2, "Z2"),
        (board.zp, "ZP"),
    ] {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield, "{label}");
    }

    // XP alone is P1's greatest: it is sacrificed with no choice.
    let mut scenario = main_phase_scenario(3);
    let board = mana_value_board(&mut scenario, 1);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Break Under Pressure", true, BREAK_UNDER_PRESSURE)
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_player(P1).resolve();
    assert_eq!(outcome.zone_of(board.xp), Zone::Graveyard);
    for id in [board.x1, board.x2, board.y, board.z, board.z2, board.zp] {
        assert_eq!(outcome.zone_of(id), Zone::Battlefield);
    }
}

/// CR 608.2c: Consume's greatest power is taken over the target player's
/// creatures.
#[test]
fn consume_sacrifices_the_target_players_greatest_power() {
    let mut scenario = main_phase_scenario(3);
    let board = mana_value_board(&mut scenario, 4);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Consume", false, CONSUME)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_player(P1).resolve();

    assert_eq!(outcome.zone_of(board.x2), Zone::Graveyard, "P1's 3/3");
    assert_eq!(outcome.zone_of(board.x1), Zone::Battlefield, "P1's 2/2");
    for id in [board.y, board.z, board.z2] {
        assert_eq!(outcome.zone_of(id), Zone::Battlefield);
    }
}

// ---- Phase-4 frames: the punisher document antecedent, the accepting player ----

const SIRENS_CALL: &str = "Cast this spell only during an opponent's turn, before attackers are declared.\nCreatures the active player controls attack this turn if able.\nAt the beginning of the next end step, destroy all non-Wall creatures that player controls that didn't attack this turn. Ignore this effect for each creature the player didn't control continuously since the beginning of the turn.";

const BROWBEAT: &str = "Any player may have Browbeat deal 5 damage to them. If no one does, target player draws three cards.";

const DESECRATION_DEMON: &str = "Flying\nAt the beginning of each combat, any opponent may sacrifice a creature of their choice. If a player does, tap this creature and put a +1/+1 counter on it.";

/// Drive priority until the stack is empty, answering no other prompt.
fn pass_until_stack_empty(runner: &mut GameRunner) {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => return,
        }
    }
}

/// CR 113.3a + CR 608.2c + CR 302.6: Siren's Call's third paragraph is part of
/// the same spell ability as its coerce paragraph, so "that player" is the
/// active player. At the end step the active player's non-attacking creatures
/// are destroyed; an attacker, another opponent's creature and the caster's
/// creature survive.
#[test]
fn sirens_call_destroys_only_the_active_players_creatures_that_did_not_attack() {
    let mut scenario = main_phase_scenario(3);
    let attacker = scenario.add_creature(P1, "P1 Attacker A", 2, 2).id();
    let tapped = scenario.add_creature(P1, "P1 Tapped B", 2, 2).id();
    let bystander = scenario.add_creature(P2, "P2 Bystander C", 2, 2).id();
    let casters = scenario.add_creature(P0, "P0 Bystander D", 2, 2).id();
    let sirens_call = scenario
        .add_spell_to_hand_from_oracle(P0, "Siren's Call", true, SIRENS_CALL)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.objects.get_mut(&tapped).expect("B").tapped = true;
    }
    cast_free(&mut runner, sirens_call);
    pass_until_stack_empty(&mut runner);
    assert_eq!(
        runner.state().objects[&sirens_call].zone,
        Zone::Graveyard,
        "reach-guard: Siren's Call resolved"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .expect("P1 declares its untapped creature, which must attack");
    declare_no_blockers(&mut runner);
    runner.combat_damage();
    runner.advance_to_end_step();
    pass_until_stack_empty(&mut runner);

    let zone = |id: ObjectId| runner.state().objects[&id].zone;
    assert_eq!(
        zone(tapped),
        Zone::Graveyard,
        "the active player's creature that didn't attack is destroyed"
    );
    assert_eq!(zone(attacker), Zone::Battlefield, "the attacker survives");
    assert_eq!(
        zone(bystander),
        Zone::Battlefield,
        "a non-active opponent's creature is not the active player's"
    );
    assert_eq!(
        zone(casters),
        Zone::Battlefield,
        "the caster's creature is not the active player's"
    );
}

/// Reservoir Kraken with one 2/2 per player; P1's may be tapped or hexproof.
struct KrakenBoard {
    kraken: ObjectId,
    p0_bear: ObjectId,
    p1_bear: ObjectId,
    p2_bear: Option<ObjectId>,
}

/// What the accepting-player frame asked during one beginning-of-combat
/// trigger: the players offered, in order, and each resolution-time creature
/// choice with its selector and legal set.
struct KrakenDrive {
    offered: Vec<PlayerId>,
    choices: Vec<(PlayerId, Vec<ObjectId>)>,
}

fn kraken_board(
    players: u8,
    active: PlayerId,
    p1_bear_tapped: bool,
    p1_bear_hexproof: bool,
) -> (GameRunner, KrakenBoard) {
    let mut scenario = GameScenario::new_n_player(players, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let kraken = scenario
        .add_creature_from_oracle(P0, "Reservoir Kraken", 6, 6, RESERVOIR_KRAKEN)
        .id();
    let p0_bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let p1_bear = if p1_bear_hexproof {
        scenario.add_creature(P1, "P1 Bear", 2, 2).hexproof().id()
    } else {
        scenario.add_creature(P1, "P1 Bear", 2, 2).id()
    };
    let p2_bear = (players > 2).then(|| scenario.add_creature(P2, "P2 Bear", 2, 2).id());
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = active;
        state.priority_player = active;
        state.waiting_for = WaitingFor::Priority { player: active };
        state.objects.get_mut(&p1_bear).expect("P1 Bear").tapped = p1_bear_tapped;
    }
    (
        runner,
        KrakenBoard {
            kraken,
            p0_bear,
            p1_bear,
            p2_bear,
        },
    )
}

/// Advance once to the beginning of combat and drive Reservoir Kraken's
/// trigger: every offer is accepted and each choice takes its first legal
/// creature.
fn drive_kraken_trigger(runner: &mut GameRunner) -> KrakenDrive {
    // Advance once: re-calling `advance_to_phase` mid-step re-fires the
    // beginning-of-combat trigger.
    runner.advance_to_phase(Phase::BeginCombat);
    let mut drive = KrakenDrive {
        offered: Vec::new(),
        choices: Vec::new(),
    };
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OpponentMayChoice { player, .. } => {
                drive.offered.push(player);
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept");
            }
            WaitingFor::MultiTargetSelection {
                player,
                legal_targets,
                ..
            } => {
                let cards = legal_targets.first().copied().into_iter().collect();
                drive.choices.push((player, legal_targets));
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("choose a creature");
            }
            // CR 115.10a + CR 608.2d: the accepting body calls its creature no
            // "target", so the accepting player chooses it on resolution.
            WaitingFor::TriggerTargetSelection { .. } => panic!(
                "the accepting body declares no target, so no stack-time target prompt: {:?}",
                runner.state().waiting_for
            ),
            WaitingFor::Priority { .. } if runner.state().phase == Phase::BeginCombat => {
                if runner.state().stack.is_empty() {
                    return drive;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => return drive,
        }
    }
    panic!("the beginning-of-combat trigger did not settle");
}

fn fish_tokens(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name.contains("Fish"))
        .count()
}

/// CR 608.2c + CR 608.2d: on the opponent's own combat, the opponent who
/// accepts still chooses among their own creatures, on resolution.
#[test]
fn reservoir_kraken_on_the_opponents_combat_offers_the_opponents_creatures() {
    let (mut runner, board) = kraken_board(2, P1, false, false);
    let drive = drive_kraken_trigger(&mut runner);

    assert_eq!(drive.offered, vec![P1], "reach-guard: P1 is offered");
    assert_eq!(drive.choices, vec![(P1, vec![board.p1_bear])]);
    let state = runner.state();
    assert!(state.objects[&board.p1_bear].tapped);
    assert!(state.objects[&board.kraken].tapped);
    assert!(!state.objects[&board.p0_bear].tapped);
    assert_eq!(fish_tokens(&runner), 1);
}

/// CR 608.2c + CR 608.2d + CR 101.4 + CR 701.26a, hostile multi-authority board:
/// three players, P1's combat, P1's only creature already tapped. P1 can't tap an
/// untapped creature, so it isn't offered (CR 608.2d); the accepting player
/// chooses among their own untapped creatures, so P2, who can, taps P2's creature.
#[test]
fn reservoir_kraken_three_players_each_acceptor_chooses_among_their_own_creatures() {
    let (mut runner, board) = kraken_board(3, P1, true, false);
    let p2_bear = board.p2_bear.expect("P2 Bear");
    let drive = drive_kraken_trigger(&mut runner);

    assert_eq!(
        drive.offered,
        vec![P2],
        "CR 608.2d: P1 can't tap an untapped creature, so only P2 is offered"
    );
    assert!(
        drive.choices.contains(&(P2, vec![p2_bear])),
        "P2 chooses among P2's untapped creatures; choices={:?}",
        drive.choices
    );
    assert!(
        drive
            .choices
            .iter()
            .all(|(_, legal)| !legal.contains(&board.p0_bear)),
        "the Kraken's controller's creature is never an acceptor's choice; choices={:?}",
        drive.choices
    );
    let state = runner.state();
    assert!(state.objects[&p2_bear].tapped);
    assert!(state.objects[&board.kraken].tapped);
    assert!(!state.objects[&board.p0_bear].tapped);
    assert_eq!(fish_tokens(&runner), 1);
}

/// CR 608.2c + CR 608.2d: three players on the Kraken controller's own combat,
/// so the accepting player is not the active player.
#[test]
fn reservoir_kraken_three_players_on_its_controllers_combat() {
    let (mut runner, board) = kraken_board(3, P0, true, false);
    let p2_bear = board.p2_bear.expect("P2 Bear");
    let drive = drive_kraken_trigger(&mut runner);

    assert!(
        drive.offered.contains(&P2),
        "reach-guard: P2 is offered; offered={:?}",
        drive.offered
    );
    assert!(
        drive.choices.contains(&(P2, vec![p2_bear])),
        "P2 chooses among P2's untapped creatures; choices={:?}",
        drive.choices
    );
    let state = runner.state();
    assert!(state.objects[&p2_bear].tapped);
    assert!(state.objects[&board.kraken].tapped);
    assert!(!state.objects[&board.p0_bear].tapped);
    assert_eq!(fish_tokens(&runner), 1);
}

/// CR 115.10a + CR 702.11b: the accepting player's creature is chosen, not
/// targeted, so hexproof does not stop its own controller from tapping it.
#[test]
fn reservoir_kraken_acceptor_may_choose_their_hexproof_creature() {
    let (mut runner, board) = kraken_board(2, P1, false, true);
    let drive = drive_kraken_trigger(&mut runner);

    assert_eq!(drive.offered, vec![P1], "reach-guard: P1 is offered");
    assert_eq!(drive.choices, vec![(P1, vec![board.p1_bear])]);
    let state = runner.state();
    assert!(state.objects[&board.p1_bear].tapped);
    assert!(state.objects[&board.kraken].tapped);
    assert_eq!(fish_tokens(&runner), 1);
}

// ---- CR 608.2d: an any-player optional is offered only to a seat that can take it ----

const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";

const INNOCENT_TRAVELER: &str = "Innocent Traveler";

const INNOCENT_TRAVELER_ORACLE: &str = "At the beginning of your upkeep, any opponent may sacrifice a creature of their choice. If no one does, transform this creature.";

const MALICIOUS_INVADER: &str = "Malicious Invader";

const MALICIOUS_INVADER_ORACLE: &str =
    "Flying\nThis creature gets +2/+0 as long as an opponent controls a Human.";

/// Asserts the fixture card's Oracle text is `oracle`, so the board is the card
/// quoted in the test's doc.
fn assert_oracle(db: &CardDatabase, name: &str, oracle: &str) {
    assert_eq!(
        db.get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the fixture"))
            .oracle_text
            .as_deref(),
        Some(oracle)
    );
}

/// The current `OpponentMayChoice` prompt's seat and queued seats.
fn offered_seat(runner: &GameRunner) -> (PlayerId, Vec<PlayerId>) {
    match &runner.state().waiting_for {
        WaitingFor::OpponentMayChoice {
            player, remaining, ..
        } => (*player, remaining.clone()),
        other => panic!("expected an OpponentMayChoice prompt, got {other:?}"),
    }
}

/// The game is back at priority with nothing left to resolve.
fn assert_priority_settled(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "stack: {:?}", state.stack);
    assert!(state.active_ability_continuation().is_none());
}

/// CR 608.2d + CR 701.21a + CR 101.4: Desecration Demon's "any opponent may
/// sacrifice a creature of their choice" is judged for each opponent when it is
/// offered. P1 controls no creature, so it can't choose the option and isn't
/// asked; P2, next in APNAP order, is asked and sacrifices its Bear.
#[test]
fn desecration_demon_is_offered_only_to_an_opponent_with_a_creature() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
        .id();
    let p2_bear = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    let (prompted, offers) = settle_sacrifice_offers(&mut runner, |_| true, &[p2_bear]);

    assert_eq!(
        prompted,
        vec![P2],
        "CR 608.2d: P1 controls no creature, so only P2 is offered"
    );
    assert_eq!(offers, vec![(vec![p2_bear], 1)], "P2 chooses its own Bear");
    let state = runner.state();
    assert!(
        !state.battlefield.contains(&p2_bear),
        "P2's Bear is sacrificed"
    );
    assert!(state.objects[&demon].tapped, "the Demon is tapped");
    assert_eq!(plus_one_counters(&runner, demon), 1);
}

/// CR 608.2d + CR 701.21a + CR 118.12: with no opponent controlling a creature,
/// no opponent can take Desecration Demon's option, so no one is asked and no
/// player does: the Demon stays untapped without a counter. The controller's own
/// Bear does not make an opponent able.
#[test]
fn desecration_demon_with_no_opponent_creature_offers_no_one() {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
        .id();
    let p0_bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == demon),
        "reach-guard: the Demon's beginning-of-combat trigger is on the stack"
    );

    let (prompted, offers) = settle_sacrifice_offers(&mut runner, |_| true, &[p0_bear]);

    assert!(
        prompted.is_empty(),
        "CR 608.2d: P1 controls no creature, so no one is offered; prompted={prompted:?}"
    );
    assert!(offers.is_empty());
    assert_priority_settled(&runner);
    let state = runner.state();
    assert!(state.battlefield.contains(&p0_bear));
    assert!(!state.objects[&demon].tapped, "no player sacrificed");
    assert_eq!(plus_one_counters(&runner, demon), 0);
}

/// Four players: P0 controls Desecration Demon, P1 owns a Bear that P3 controls
/// through Control Magic ("Enchant creature / You control enchanted creature.",
/// P3's own), and P2 controls a Bear. Advances to the beginning of combat, with
/// P2's offer showing.
fn demon_with_a_borrowed_creature() -> (GameRunner, ObjectId, ObjectId) {
    let p3 = PlayerId(3);
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
        .id();
    let p1_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    scenario.add_creature(P2, "P2 Bear", 2, 2);
    let aura = scenario
        .add_enchantment_from_oracle(p3, "Control Magic", CONTROL_MAGIC)
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TypedFilter::creature().into()))
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, p1_bear);
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&p1_bear].controller,
        p3,
        "reach-guard: P3 controls P1's Bear"
    );

    runner.advance_to_phase(Phase::BeginCombat);
    pass_until_stack_empty(&mut runner);
    assert_eq!(
        offered_seat(&runner),
        (P2, vec![p3]),
        "CR 608.2d: P1 controls no creature, so P2 is offered first, with P3 queued"
    );
    (runner, demon, p1_bear)
}

/// CR 104.3a + CR 800.4a: P1 concedes; its Bear leaves the game with it.
fn p1_concedes(runner: &mut GameRunner, p1_bear: ObjectId) {
    let before = runner.state().waiting_for.clone();
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("P1 may concede while another seat decides");
    let state = runner.state();
    assert!(
        state.players.iter().any(|p| p.id == P1 && p.is_eliminated),
        "P1 has left the game"
    );
    assert!(
        !state.battlefield.contains(&p1_bear),
        "CR 800.4a: P1's Bear left the game with its owner"
    );
    assert_eq!(
        state.waiting_for, before,
        "the deciding seat's prompt is unchanged"
    );
}

/// CR 608.2d + CR 701.21a + CR 104.3a + CR 800.4a: a seat whose only creature
/// left the game with its owner while another seat decided can't sacrifice one,
/// so it can't choose Desecration Demon's option. It is judged when its turn to
/// be offered comes (leg 1) and again when it accepts (leg 2), and either way no
/// player does: the Demon stays untapped without a counter.
#[test]
fn desecration_demon_is_not_offered_to_an_opponent_whose_creature_left_with_its_owner() {
    let p3 = PlayerId(3);

    // Leg 1: P1 concedes during P2's prompt; P2 declines; P3 is never asked.
    let (mut runner, demon, p1_bear) = demon_with_a_borrowed_creature();
    p1_concedes(&mut runner, p1_bear);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P2 declines");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OpponentMayChoice { player, .. } if player == p3
        ),
        "CR 608.2d: P3 controls no creature now, so it is not offered"
    );
    assert_priority_settled(&runner);
    assert!(!runner.state().objects[&demon].tapped);
    assert_eq!(plus_one_counters(&runner, demon), 0);

    // Leg 2: P2 declines; P1 concedes during P3's prompt; P3's acceptance is judged again.
    let (mut runner, demon, p1_bear) = demon_with_a_borrowed_creature();
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P2 declines");
    assert_eq!(
        offered_seat(&runner),
        (p3, vec![]),
        "P3 controls a creature, so it is offered"
    );
    p1_concedes(&mut runner, p1_bear);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P3 accepts");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::MultiTargetSelection { .. }
        ),
        "CR 608.2d: P3 has no creature to sacrifice, so it can't take the option"
    );
    assert_priority_settled(&runner);
    assert!(!runner.state().objects[&demon].tapped);
    assert_eq!(plus_one_counters(&runner, demon), 0);
}

/// CR 102.1 + CR 104.3a + CR 800.4a + CR 608.2d: a player who has left the game
/// is no longer a player, so "any player may" is not offered to them.
///
/// Leg 1, Browbeat ("Any player may have Browbeat deal 5 damage to them. If no
/// one does, target player draws three cards."), whose damage head has no
/// seat-bound judgment: P1 concedes during P0's prompt, P0 declines, and only P2
/// is asked next. No one takes the damage, so P0, the target player, draws three.
///
/// Leg 2, Desecration Demon on P2's turn (APNAP order P2, then P1): P1 concedes
/// during P2's prompt and P2 declines; P1 is never asked.
#[test]
fn browbeat_is_not_offered_to_a_player_who_left_the_game() {
    let db = shared_card_db().expect("integration card fixture must load");
    assert_oracle(db, "Browbeat", BROWBEAT);

    // Leg 1: Browbeat.
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 Top A", "P0 Top B", "P0 Top C", "P0 Top D"]);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let browbeat = scenario.add_real_card(P0, "Browbeat", Zone::Hand, db);
    let mut runner = scenario.build();
    let library_before = runner.state().players[0].library.len();
    runner.cast(browbeat).target_player(P0).commit();
    pass_until_stack_empty(&mut runner);
    assert_eq!(
        offered_seat(&runner),
        (P0, vec![P1, P2]),
        "reach-guard: P0 is offered first, with P1 and P2 queued"
    );
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("P1 may concede while P0 decides");
    assert!(runner
        .state()
        .players
        .iter()
        .any(|p| p.id == P1 && p.is_eliminated));
    assert_eq!(offered_seat(&runner), (P0, vec![P1, P2]));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P0 declines");
    assert_eq!(
        offered_seat(&runner),
        (P2, vec![]),
        "CR 102.1: P1 has left the game, so P2 is offered next"
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P2 declines");
    assert_priority_settled(&runner);
    assert_eq!(
        runner.state().players[0].library.len(),
        library_before - 3,
        "CR 608.2d: no one took the damage, so P0, the target player, draws three"
    );
    assert!(
        runner.state().players.iter().all(|p| p.life == 20),
        "no player took Browbeat's damage"
    );

    // Leg 2: Desecration Demon on P2's turn.
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, DESECRATION_DEMON)
        .id();
    let p1_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    scenario.add_creature(P2, "P2 Bear", 2, 2);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P2;
        state.priority_player = P2;
        state.waiting_for = WaitingFor::Priority { player: P2 };
    }
    runner.advance_to_phase(Phase::BeginCombat);
    pass_until_stack_empty(&mut runner);
    assert_eq!(
        offered_seat(&runner),
        (P2, vec![P1]),
        "reach-guard: P2 is offered first on its own turn, with P1 queued"
    );
    p1_concedes(&mut runner, p1_bear);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P2 declines");
    assert_priority_settled(&runner);
    assert!(!runner.state().objects[&demon].tapped);
    assert_eq!(plus_one_counters(&runner, demon), 0);
}

/// CR 608.2d + CR 701.21a + CR 118.12 + CR 701.27a: Innocent Traveler // Malicious
/// Invader. "At the beginning of your upkeep, any opponent may sacrifice a creature
/// of their choice. If no one does, transform this creature." With no opponent
/// controlling a creature, no opponent can take the option, so no one is asked,
/// no one does, and it transforms. Control: an opponent with Grizzly Bears is
/// asked, declines, and it transforms through the same "If no one does" branch.
#[test]
fn innocent_traveler_transforms_when_no_opponent_can_sacrifice() {
    let db = shared_card_db().expect("integration card fixture must load");
    assert_oracle(db, INNOCENT_TRAVELER, INNOCENT_TRAVELER_ORACLE);
    assert_oracle(db, MALICIOUS_INVADER, MALICIOUS_INVADER_ORACLE);

    for p1_has_bears in [false, true] {
        let mut scenario = GameScenario::new_n_player(2, 7);
        scenario.at_phase(Phase::End);
        scenario.with_library_top(P0, &["P0 Top A", "P0 Top B"]);
        scenario.with_library_top(P1, &["P1 Top A", "P1 Top B"]);
        let traveler = scenario.add_real_card(P0, INNOCENT_TRAVELER, Zone::Battlefield, db);
        if p1_has_bears {
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        {
            // P1's end step, so the next upkeep is P0's.
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P1;
            state.waiting_for = WaitingFor::Priority { player: P1 };
        }
        runner.advance_to_phase(Phase::Upkeep);
        assert_eq!(
            (runner.state().active_player, runner.state().phase),
            (P0, Phase::Upkeep),
            "P0's upkeep; waiting={:?} stack={:?}",
            runner.state().waiting_for,
            runner.state().stack
        );
        assert!(
            runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.source_id == traveler),
            "reach-guard: Innocent Traveler's upkeep trigger is on the stack"
        );

        let (prompted, offers) = settle_sacrifice_offers(&mut runner, |_| false, &[]);

        if p1_has_bears {
            assert_eq!(
                prompted,
                vec![P1],
                "P1 controls a creature, so P1 is offered"
            );
        } else {
            assert!(
                prompted.is_empty(),
                "CR 608.2d: P1 controls no creature, so no one is offered; prompted={prompted:?}"
            );
        }
        assert!(offers.is_empty());
        assert_priority_settled(&runner);
        let obj = &runner.state().objects[&traveler];
        assert_eq!(
            obj.name, MALICIOUS_INVADER,
            "CR 701.27a: no one sacrificed, so it transforms"
        );
        assert!(obj.transformed);
    }
}

/// The trigger body whose head carries an "any opponent / any player may"
/// scope.
fn accepting_trigger_body(name: &str, text: &str) -> AbilityDefinition {
    let parsed = parse_oracle_text(text, name, &[], &["Creature".to_string()], &[]);
    parsed
        .triggers
        .iter()
        .filter_map(|trigger| trigger.execute.as_deref())
        .find(|execute| execute.optional_for.is_some())
        .cloned()
        .unwrap_or_else(|| panic!("{name}: no accepting-player trigger body in {parsed:?}"))
}

/// Every `ScopedPlayer` player reference anywhere in a definition (filters,
/// amounts, conditions, nested chains and branches), read from its serialized
/// form.
fn scoped_player_refs(definition: &AbilityDefinition) -> usize {
    serde_json::to_string(definition)
        .expect("a definition serializes")
        .matches("\"ScopedPlayer\"")
        .count()
}

fn typed_controller(filter: &TargetFilter) -> Option<ControllerRef> {
    match filter {
        TargetFilter::Typed(typed) => typed.controller.clone(),
        other => panic!("expected a typed filter, got {other:?}"),
    }
}

/// The accepting head and its sub node, each with its operand's controller and
/// its timing.
fn head_and_sub(
    body: &AbilityDefinition,
) -> (
    (Option<ControllerRef>, TargetChoiceTiming),
    (Option<ControllerRef>, TargetChoiceTiming),
) {
    let sub = body.sub_ability.as_deref().expect("a sub node");
    let operand = |def: &AbilityDefinition| {
        typed_controller(def.effect.target_filter().expect("a direct operand"))
    };
    (
        (operand(body), body.target_choice_timing),
        (operand(sub), sub.target_choice_timing),
    )
}

/// CR 608.2c + CR 608.2d + CR 115.10a: Reservoir Kraken's accepting body binds
/// "they" to the accepting player and chooses its creature on resolution. A
/// player recipient (Browbeat) is neither re-timed nor seeded; a body with no
/// anaphor (Desecration Demon) is re-timed only.
#[test]
fn accepting_player_body_binds_they_and_resolves_its_described_object() {
    let kraken = accepting_trigger_body("Reservoir Kraken", RESERVOIR_KRAKEN);
    assert_eq!(kraken.optional_for, Some(OpponentMayScope::AnyOpponent));
    let Effect::SetTapState { target, .. } = kraken.effect.as_ref() else {
        panic!("expected the SetTapState head, got {:?}", kraken.effect);
    };
    assert_eq!(typed_controller(target), Some(ControllerRef::ScopedPlayer));
    assert_eq!(kraken.target_choice_timing, TargetChoiceTiming::Resolution);

    let browbeat = parse_oracle_text(BROWBEAT, "Browbeat", &[], &["Sorcery".to_string()], &[]);
    let head = &browbeat.abilities[0];
    assert_eq!(head.optional_for, Some(OpponentMayScope::AnyPlayer));
    assert!(
        matches!(
            head.effect.as_ref(),
            Effect::DealDamage {
                target: TargetFilter::Player,
                ..
            }
        ),
        "{:?}",
        head.effect
    );
    assert_eq!(head.target_choice_timing, TargetChoiceTiming::Stack);
    assert_eq!(scoped_player_refs(head), 0);

    let demon = accepting_trigger_body("Desecration Demon", DESECRATION_DEMON);
    let Effect::Sacrifice { target, .. } = demon.effect.as_ref() else {
        panic!("expected the Sacrifice head, got {:?}", demon.effect);
    };
    assert_ne!(
        typed_controller(target),
        Some(ControllerRef::ScopedPlayer),
        "Desecration Demon is stamp-only: the accepting-player seed binds no anaphor in its body"
    );
    assert_eq!(demon.target_choice_timing, TargetChoiceTiming::Resolution);
}

/// CR 608.2c + CR 608.2d + CR 115.10a: a `try_split_targeted_compound`
/// continuation of an accepting body binds "they" and resolves its described
/// object, like the head.
#[test]
fn accepting_body_continuation_binds_and_resolves_with_its_head() {
    let body = accepting_trigger_body(
        "Probe",
        "At the beginning of each combat, any opponent may tap an untapped creature they control and goad an untapped creature they control.",
    );
    assert_eq!(body.optional_for, Some(OpponentMayScope::AnyOpponent));
    assert!(matches!(body.effect.as_ref(), Effect::SetTapState { .. }));
    assert!(matches!(
        body.sub_ability.as_deref().map(|sub| sub.effect.as_ref()),
        Some(Effect::Goad { .. })
    ));
    let resolved = (
        Some(ControllerRef::ScopedPlayer),
        TargetChoiceTiming::Resolution,
    );
    assert_eq!(head_and_sub(&body), (resolved.clone(), resolved));
}

/// CR 608.2c + CR 608.2d + CR 115.10a: "tap and goad <one object>" shares one
/// described object between the head and its `Goad` sub node; both bind
/// "they" and resolve.
#[test]
fn accepting_body_tap_and_goad_binds_and_resolves_both_nodes() {
    let body = accepting_trigger_body(
        "Probe",
        "At the beginning of each combat, any opponent may tap and goad an untapped creature they control.",
    );
    assert_eq!(body.optional_for, Some(OpponentMayScope::AnyOpponent));
    assert!(matches!(body.effect.as_ref(), Effect::SetTapState { .. }));
    assert!(matches!(
        body.sub_ability.as_deref().map(|sub| sub.effect.as_ref()),
        Some(Effect::Goad { .. })
    ));
    let resolved = (
        Some(ControllerRef::ScopedPlayer),
        TargetChoiceTiming::Resolution,
    );
    assert_eq!(head_and_sub(&body), (resolved.clone(), resolved));
}

/// CR 115.10a: an accepting body that prints "target" keeps its stack-time
/// targets, so the accepting-player binding is withheld from every node.
#[test]
fn accepting_body_that_prints_target_is_not_seeded() {
    let body = accepting_trigger_body(
        "Probe",
        "At the beginning of each combat, any opponent may tap target creature and goad an untapped creature they control.",
    );
    assert_eq!(body.optional_for, Some(OpponentMayScope::AnyOpponent));
    assert!(matches!(body.effect.as_ref(), Effect::SetTapState { .. }));
    assert!(matches!(
        body.sub_ability.as_deref().map(|sub| sub.effect.as_ref()),
        Some(Effect::Goad {
            target: TargetFilter::Typed(_)
        })
    ));
    assert_eq!(scoped_player_refs(&body), 0, "{body:?}");
}

/// CR 608.2c: a relative scope the trigger supplies ("that player", the damaged
/// player) is the continuation's antecedent; the accepting-player seed does not
/// replace it.
#[test]
fn accepting_body_keeps_a_trigger_supplied_that_player() {
    let body = accepting_trigger_body(
        "Probe",
        "Whenever this creature deals combat damage to a player, any opponent may tap target creature and goad a creature that player controls.",
    );
    assert_eq!(body.optional_for, Some(OpponentMayScope::AnyOpponent));
    assert!(matches!(body.effect.as_ref(), Effect::SetTapState { .. }));
    let Some(Effect::Goad { target }) = body.sub_ability.as_deref().map(|sub| sub.effect.as_ref())
    else {
        panic!("expected the Goad continuation, got {:?}", body.sub_ability);
    };
    assert_eq!(
        typed_controller(target),
        Some(ControllerRef::TriggeringPlayer)
    );
    assert_eq!(scoped_player_refs(&body), 0, "{body:?}");
}

/// The accepting-player seed reaches the emitted definition only in a direct
/// operand of a resolution-timed node of the accepting body's own chain. Each
/// of these bodies has its anaphor elsewhere (a delayed payload, a
/// `ChooseOneOf` branch, an amount), so none carries `ScopedPlayer`.
#[test]
fn accepting_body_anaphors_outside_its_own_operands_are_not_seeded() {
    // A delayed payload: the accepting body is wrapped by its trailing delayed
    // condition, so the accepting frame sits inside the payload, not on the
    // chain the seed was probed for.
    let parsed = parse_oracle_text(
        "At the beginning of each combat, any opponent may tap an untapped creature they control at the beginning of the next end step.",
        "Probe",
        &[],
        &["Creature".to_string()],
        &[],
    );
    let execute = parsed
        .triggers
        .iter()
        .find_map(|trigger| trigger.execute.as_deref())
        .expect("reach-guard: the combat trigger has a body");
    let Effect::CreateDelayedTrigger { effect, .. } = execute.effect.as_ref() else {
        panic!(
            "reach-guard: expected a delayed trigger, got {:?}",
            execute.effect
        );
    };
    assert_eq!(effect.optional_for, Some(OpponentMayScope::AnyOpponent));
    assert!(
        matches!(
            effect.effect.as_ref(),
            Effect::SetTapState {
                target: TargetFilter::Typed(_),
                ..
            }
        ),
        "reach-guard: {:?}",
        effect.effect
    );
    assert_eq!(scoped_player_refs(execute), 0, "{execute:?}");

    // `ChooseOneOf` branches: a put-counter choice, an inline "A or B" choice
    // and "have <subject> <keyword choice>".
    for text in [
        "At the beginning of each combat, any opponent may put your choice of a +1/+1 counter or a -1/-1 counter on a creature they control.",
        "At the beginning of each combat, any opponent may sacrifice a creature they control or discard a card.",
        "At the beginning of each combat, any opponent may have creatures they control gain your choice of flying or haste until end of turn.",
    ] {
        let body = accepting_trigger_body("Probe", text);
        assert_eq!(body.optional_for, Some(OpponentMayScope::AnyOpponent), "{text}");
        let Effect::ChooseOneOf { branches, .. } = body.effect.as_ref() else {
            panic!("reach-guard: expected a ChooseOneOf head for {text:?}, got {:?}", body.effect);
        };
        assert_eq!(branches.len(), 2, "reach-guard: {text}");
        assert_eq!(scoped_player_refs(&body), 0, "{text}: {body:?}");
    }

    // The head's amount.
    let body = accepting_trigger_body(
        "Probe",
        "At the beginning of each combat, any opponent may lose life equal to the number of creatures they control.",
    );
    assert_eq!(body.optional_for, Some(OpponentMayScope::AnyOpponent));
    assert!(
        matches!(body.effect.as_ref(), Effect::LoseLife { .. }),
        "reach-guard: {:?}",
        body.effect
    );
    assert_eq!(scoped_player_refs(&body), 0, "{body:?}");
}
