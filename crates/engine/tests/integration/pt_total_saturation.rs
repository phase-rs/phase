//! CR 107.1: totals of power and/or toughness never overflow. i32 readers
//! (thresholds, comparisons, P/T, crew and saddle totals) saturate at the i32
//! limits. The life an effect makes a player lose (CR 119.3: Phthisis, Genesis
//! of the Daleks) and the charge counters one Station activation places
//! (CR 702.184a + CR 702.184c) receive the exact amount, up to u32::MAX. Every
//! test reaches its numbers with printed cards: Beacon of Immortality ("Double
//! target player's life total. Shuffle Beacon of Immortality into its owner's
//! library.") doubles a 20 life total 26 times to 1,342,177,280, and Serra
//! Avatar ("Serra Avatar's power and toughness are each equal to your life
//! total. …") is then 1,342,177,280/1,342,177,280, so its power plus its
//! toughness, or the power of two of them, is 2,684,354,560 > i32::MAX. The
//! Station test reaches past i32::MAX with Bristly Bill's doubling.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::casting::legal_target_slots_for_castable_spell;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, preview_interaction,
};
use engine::game::keywords::has_keyword;
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::mana_sources::activatable_mana_options;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::object_crew_power_contribution;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::visibility::filter_state_for_viewer;
use engine::game::EngineError;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, CounterCostChoice, CounterRemovalResponse, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionOpportunityResponse, InteractionPreviewRequest, InteractionPreviewStatus,
    InteractionReasonCode, InteractionResponse, InteractionResponseSpec, InteractionSessionId,
    PreviewRequestId,
};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::CrewAction;
use engine::types::zones::Zone;

/// 20 * 2^26.
const HUGE_LIFE: i32 = 1_342_177_280;

/// Stoic Star-Captain ({1}{W}, Creature — Human Pilot, 2/3), verbatim Oracle
/// text. It is not in the committed fixture, so it is built from this text.
const STOIC_STAR_CAPTAIN: &str = "Each creature you control crews Vehicles and stations permanents as though its power were 2 greater.\nExhaust — {1}{W}: Seek a Spacecraft card.";

fn db() -> &'static CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture")
}

fn mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(color, ObjectId(0), false, vec![])
}

/// A main-phase game with P0 at `life`, `doublings` Beacons of Immortality in
/// hand and exactly the white mana to cast them ({5}{W} each).
fn scenario_with_beacons(life: i32, doublings: usize) -> (GameScenario, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_life(P0, life)
        .with_mana_pool(
            P0,
            (0..doublings * 6).map(|_| mana(ManaType::White)).collect(),
        );
    let beacons = (0..doublings)
        .map(|_| scenario.add_real_card(P0, "Beacon of Immortality", Zone::Hand, db()))
        .collect();
    (scenario, beacons)
}

/// Cast and resolve every Beacon on P0, then re-evaluate layers so every
/// characteristic-defining P/T reads the new life total.
fn double_life(runner: &mut GameRunner, beacons: &[ObjectId], expected: i32) {
    for &beacon in beacons {
        runner.cast(beacon).target_player(P0).resolve();
    }
    assert_eq!(
        runner.life(P0),
        expected,
        "reach guard: the doubled life total"
    );
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
}

/// Mana added after the Beacons, so their generic cost cannot spend it.
fn add_mana(runner: &mut GameRunner, color: ManaType, count: usize) {
    for _ in 0..count {
        runner
            .state_mut()
            .add_mana_to_pool(P0, mana(color))
            .expect("add mana to P0's pool");
    }
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_pt(runner: &GameRunner, id: ObjectId, value: i32) {
    let object = &runner.state().objects[&id];
    assert_eq!((object.power, object.toughness), (Some(value), Some(value)));
}

fn has_kw(runner: &mut GameRunner, id: ObjectId, keyword: &Keyword) -> bool {
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    has_keyword(&runner.state().objects[&id], keyword)
}

/// Previews a response that selects every candidate of the prompt's Select
/// opportunity, on a clone of the state so the runner's own state stays
/// unbound.
fn preview_selecting_everything(runner: &GameRunner, tag: &str) -> InteractionPreviewStatus {
    let mut probe = runner.state().clone();
    bind_interaction_authority(&mut probe, InteractionSessionId(tag.to_string()))
        .expect("valid interaction authority binding");
    let view = derive_viewer_interaction(&probe, &filter_state_for_viewer(&probe, P0), P0);
    let (interaction_id, choice_ids) = view
        .opportunities
        .iter()
        .find_map(|opportunity| match &opportunity.response {
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Select { .. },
                candidates,
            } => Some((
                opportunity.interaction_id.clone(),
                candidates
                    .iter()
                    .map(|candidate| candidate.id.clone())
                    .collect::<Vec<_>>(),
            )),
            _ => None,
        })
        .expect("the prompt publishes a Select opportunity");
    preview_interaction(
        &probe,
        P0,
        &InteractionPreviewRequest {
            request_id: PreviewRequestId(tag.to_string()),
            interaction_id,
            response: InteractionResponse::Select { choice_ids },
        },
    )
    .status
}

/// Cut Down: "Destroy target creature with total power and toughness 5 or less."
#[test]
fn cut_down_cannot_target_a_total_past_i32() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let seeker = scenario.add_real_card(P1, "Glory Seeker", Zone::Battlefield, db());
    let first = scenario.add_real_card(P0, "Cut Down", Zone::Hand, db());
    let second = scenario.add_real_card(P0, "Cut Down", Zone::Hand, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    assert_pt(&runner, avatar, HUGE_LIFE);
    add_mana(&mut runner, ManaType::Black, 2);

    // CR 601.2c: 2 + 2 is 5 or less; 1,342,177,280 + 1,342,177,280 is not.
    let slots = legal_target_slots_for_castable_spell(runner.state(), first);
    assert_eq!(
        slots.len(),
        1,
        "reach guard: Cut Down is castable and has one target slot"
    );
    assert_eq!(slots[0].legal_targets, [TargetRef::Object(seeker)]);

    runner.cast(first).target_object(seeker).resolve();
    assert_eq!(zone(&runner, seeker), Zone::Graveyard);

    // The Avatar is the only creature left, and it is not a legal target.
    let card_id = runner.state().objects[&second].card_id;
    let result = runner.act(GameAction::CastSpell {
        object_id: second,
        card_id,
        targets: Vec::new(),
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(&result, Err(EngineError::ActionNotAllowed(reason))
            if reason == "No legal targets available"),
        "got {result:?}"
    );
    assert_eq!(zone(&runner, avatar), Zone::Battlefield);
}

/// Wild Pair: "Whenever a creature enters, if you cast it from your hand, you
/// may search your library for a creature card with the same total power and
/// toughness, put it onto the battlefield, then shuffle."
///
/// This checks only that a total past i32::MAX does not overflow the
/// comparison. Two equal library totals past i32::MAX are not claimed: the
/// layer projection does not apply a characteristic-defining ability (CR 604.3)
/// to a card in the library, which is pre-existing.
#[test]
fn wild_pair_compares_a_total_past_i32_without_overflow() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    scenario.add_real_card(P0, "Wild Pair", Zone::Battlefield, db());
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Hand, db());
    let seeker = scenario.add_real_card(P0, "Glory Seeker", Zone::Hand, db());
    let bears = scenario.add_real_card(P0, "Balduvian Bears", Zone::Library, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    add_mana(&mut runner, ManaType::White, 7 + 2);

    // 2,684,354,560 is not 4: nothing in the library matches the Avatar.
    runner
        .cast(avatar)
        .accept_optional()
        .search_first_legal()
        .resolve();
    assert_eq!(zone(&runner, avatar), Zone::Battlefield);
    assert_pt(&runner, avatar, HUGE_LIFE);
    assert_eq!(zone(&runner, bears), Zone::Library);

    // Reach guard: the same driver finds the 2/2 for a 2/2 (total 4).
    runner
        .cast(seeker)
        .accept_optional()
        .search_first_legal()
        .resolve();
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
}

/// Phthisis: "Destroy target creature. Its controller loses life equal to its
/// power plus its toughness. …"
#[test]
fn phthisis_life_loss_is_the_exact_total() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let phthisis = scenario.add_real_card(P0, "Phthisis", Zone::Hand, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    assert_pt(&runner, avatar, HUGE_LIFE);
    add_mana(&mut runner, ManaType::Black, 7);
    let before = runner.state().players[0].life_lost_this_turn;

    runner.cast(phthisis).target_object(avatar).resolve();
    // CR 119.3 + CR 107.1: P0 loses the exact total, 1,342,177,280 +
    // 1,342,177,280 = 2,684,354,560 life.
    // 1,342,177,280 − 2,684,354,560:
    assert_eq!(runner.life(P0), -1_342_177_280);
    assert_eq!(
        runner.state().players[0].life_lost_this_turn - before,
        2_684_354_560u32
    );
    assert_ne!(zone(&runner, avatar), Zone::Battlefield);
    // CR 704.5a: P0 is then below 0.
    assert_eq!(runner.waiting_for_kind(), "GameOver");
}

/// Genesis of the Daleks ({4}{B}{B}, Enchantment — Saga), verbatim Oracle
/// text. It is not in the committed fixture, so it is built from this text.
const GENESIS_OF_THE_DALEKS: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after IV.)\nI, II, III \u{2014} Create a 3/3 black Dalek artifact creature token with menace for each lore counter on Genesis of the Daleks.\nIV \u{2014} Target opponent faces a villainous choice \u{2014} Destroy all Dalek creatures and each of your opponents loses life equal to the total power of Daleks that died this turn, or destroy all non-Dalek creatures.";

/// Genesis of the Daleks chapter IV with two Serra Avatars that are Daleks
/// under Maskwood Nexus ("Creatures you control are every creature type. The
/// same is true for creature spells you control and creature cards you own
/// that aren't on the battlefield."). The opponent chooses the branch that
/// destroys all Daleks, and then loses life equal to their total power.
#[test]
fn genesis_of_the_daleks_opponent_loses_the_exact_total_power() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    scenario.with_life(P1, HUGE_LIFE);
    scenario.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db());
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let genesis = scenario
        .add_creature(P0, "Genesis of the Daleks", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(GENESIS_OF_THE_DALEKS)
        .id();
    let mut runner = scenario.build();
    // Reach note: in a real game, card loading
    // (`deck_loading::hydrate_loaded_game_from_card_db`) seeds the creature-type
    // vocabulary that "every creature type" ranges over (CR 205.3m).
    // GameScenario leaves it empty, so the test seeds the two types it reads.
    runner.state_mut().all_creature_types = vec!["Avatar".into(), "Dalek".into()];
    double_life(&mut runner, &beacons, HUGE_LIFE);

    for avatar in [first, second] {
        assert_pt(&runner, avatar, HUGE_LIFE);
        assert!(
            runner.state().objects[&avatar]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Dalek"),
            "reach guard: Maskwood Nexus makes each Avatar a Dalek"
        );
    }
    let triggers = &runner.state().objects[&genesis].trigger_definitions;
    assert_eq!(
        triggers.len(),
        4,
        "reach guard: Genesis has its four chapter triggers"
    );
    assert!(
        triggers.iter_all().all(|trigger| trigger
            .definition()
            .execute
            .as_ref()
            .is_some_and(|execute| !matches!(*execute.effect, Effect::Unimplemented { .. }))),
        "reach guard: every chapter parsed"
    );

    // CR 714.3c + CR 714.2b: after P0's draw step, the fourth lore counter
    // triggers chapter IV.
    runner
        .state_mut()
        .objects
        .get_mut(&genesis)
        .unwrap()
        .counters
        .insert(CounterType::Lore, 3);
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(counter_count(&runner, genesis, &CounterType::Lore), 4);

    let mut villainous_choice_seen = false;
    for _ in 0..50 {
        match runner.state().waiting_for.clone() {
            WaitingFor::GameOver { .. } => break,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("the opponent is chapter IV's target");
            }
            WaitingFor::ChooseOneOfBranch {
                player, branches, ..
            } => {
                // CR 701.55a: the target opponent makes the villainous choice.
                assert_eq!(player, P1);
                let index = branches
                    .iter()
                    .position(|branch| {
                        matches!(*branch.effect, Effect::DestroyAll { .. })
                            && branch
                                .sub_ability
                                .as_ref()
                                .is_some_and(|sub| matches!(*sub.effect, Effect::LoseLife { .. }))
                    })
                    .expect("one branch destroys all Daleks and makes opponents lose life");
                runner
                    .act(GameAction::ChooseBranch { index })
                    .expect("choose the Dalek branch");
                villainous_choice_seen = true;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => panic!(
                "unexpected prompt while resolving chapter IV: {}",
                runner.waiting_for_kind()
            ),
        }
    }

    assert!(villainous_choice_seen, "the villainous choice was offered");
    // CR 119.3 + CR 107.1: P1 loses the exact total power,
    // 1,342,177,280 + 1,342,177,280 = 2,684,354,560.
    // 1,342,177,280 − 2,684,354,560:
    assert_eq!(runner.life(P1), -1_342_177_280);
    assert_eq!(runner.state().players[1].life_lost_this_turn, 2_684_354_560);
    assert_eq!(runner.life(P0), HUGE_LIFE);
    // Not asserted to be in the graveyard: each Avatar's own trigger may
    // shuffle it into its owner's library.
    for avatar in [first, second] {
        assert_ne!(zone(&runner, avatar), Zone::Battlefield);
    }
    // CR 704.5a: P1 is then below 0.
    assert_eq!(runner.waiting_for_kind(), "GameOver");
}

/// Sky Skiff: "Crew 1 (Tap any number of creatures you control with total
/// power 1 or more: This Vehicle becomes an artifact creature until end of turn.)"
#[test]
fn crew_accepts_total_power_past_i32() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    let skiff = scenario.add_real_card(P0, "Sky Skiff", Zone::Battlefield, db());
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    assert_pt(&runner, first, HUGE_LIFE);
    assert_pt(&runner, second, HUGE_LIFE);

    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: skiff,
            creature_ids: vec![],
        })
        .expect("CR 702.122a: 2,684,354,560 total power is 1 or greater");
    assert_eq!(runner.waiting_for_kind(), "CrewVehicle");
    assert!(
        legal_actions(runner.state()).iter().any(|action| matches!(
            action,
            GameAction::CrewVehicle { creature_ids, .. } if !creature_ids.is_empty()
        )),
        "the enumerator offers a crew payment"
    );
    assert_eq!(
        preview_selecting_everything(&runner, "crew"),
        InteractionPreviewStatus::Confirmable
    );

    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: skiff,
            creature_ids: vec![first, second],
        })
        .expect("a player may tap more creatures than necessary");
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert!(state.objects[&skiff]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert!(state.objects[&first].tapped && state.objects[&second].tapped);
}

/// Trained Arynx: "… Saddle 2 (Tap any number of other creatures you control
/// with total power 2 or more: This Mount becomes saddled until end of turn.
/// Saddle only as a sorcery.)"
#[test]
fn saddle_accepts_total_power_past_i32() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    let arynx = scenario.add_real_card(P0, "Trained Arynx", Zone::Battlefield, db());
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    assert_pt(&runner, first, HUGE_LIFE);
    assert_pt(&runner, second, HUGE_LIFE);

    runner
        .act(GameAction::SaddleMount {
            mount_id: arynx,
            creature_ids: vec![],
        })
        .expect("CR 702.171a: 2,684,354,560 total power is 2 or greater");
    assert_eq!(runner.waiting_for_kind(), "SaddleMount");

    runner
        .act(GameAction::SaddleMount {
            mount_id: arynx,
            creature_ids: vec![first, second],
        })
        .expect("a player may tap more creatures than necessary");
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert!(state.objects[&arynx].is_saddled);
    assert!(state.objects[&first].tapped && state.objects[&second].tapped);
}

/// Stoic Star-Captain: "Each creature you control crews Vehicles and stations
/// permanents as though its power were 2 greater." Serra Avatar at
/// `i32::MAX` crews as though its power were 2 greater.
///
/// Stoic Star-Captain is an Arena-only card; it is used here because its
/// group-wide modifier applies to the Avatar. The paper analogue for the same
/// Crew contribution arithmetic is Hotshot Mechanic ("This creature crews
/// Vehicles as though its power were 2 greater."), a self-only modifier.
#[test]
fn crew_contribution_delta_saturates() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 27);
    let skiff = scenario.add_real_card(P0, "Sky Skiff", Zone::Battlefield, db());
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let captain = scenario
        .add_creature_from_oracle(P0, "Stoic Star-Captain", 2, 3, STOIC_STAR_CAPTAIN)
        .id();
    let mut runner = scenario.build();
    // CR 701.10d: the 27th doubling asks for 2,684,354,560 life, which the
    // engine's life total saturates at i32::MAX.
    double_life(&mut runner, &beacons, i32::MAX);
    assert_pt(&runner, avatar, i32::MAX);

    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: skiff,
            creature_ids: vec![],
        })
        .expect("CR 702.122a: the Avatar alone has power 1 or greater");
    let (avatar_contribution, captain_contribution) = {
        let WaitingFor::CrewVehicle {
            eligible_creatures,
            contributions,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected the crew prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        let contribution_of = |id: ObjectId| {
            eligible_creatures
                .iter()
                .zip(contributions)
                .find(|(creature, _)| **creature == id)
                .map(|(_, contribution)| *contribution)
        };
        (contribution_of(avatar), contribution_of(captain))
    };
    assert_eq!(
        captain_contribution,
        Some(4),
        "reach guard: the granted static adds 2 to the Star-Captain's power of 2"
    );
    assert_eq!(avatar_contribution, Some(i32::MAX));

    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: skiff,
            creature_ids: vec![avatar],
        })
        .expect("the Avatar alone crews Sky Skiff");
    runner.advance_until_stack_empty();
    assert!(runner.state().objects[&skiff]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
}

fn counter_count(runner: &GameRunner, id: ObjectId, counter: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters
        .get(counter)
        .copied()
        .unwrap_or(0)
}

/// Station a Spacecraft with `creature` through the public actions and
/// resolve the Station ability.
fn station_with(runner: &mut GameRunner, spacecraft: ObjectId, creature: ObjectId) {
    runner
        .act(GameAction::ActivateStation {
            spacecraft_id: spacecraft,
            creature_id: None,
        })
        .expect("CR 702.184a: Station is activatable as a sorcery");
    assert_eq!(runner.waiting_for_kind(), "StationTarget");
    runner
        .act(GameAction::ActivateStation {
            spacecraft_id: spacecraft,
            creature_id: Some(creature),
        })
        .expect("tap the chosen creature to station");
    runner.advance_until_stack_empty();
}

/// Bristly Bill, Spine Sower: "Landfall — Whenever a land you control enters,
/// put a +1/+1 counter on target creature.\n{3}{G}{G}: Double the number of
/// +1/+1 counters on each creature you control." Heartless Act: "Choose one
/// —\n• Destroy target creature with no counters on it.\n• Remove up to three
/// counters from target creature." Dawnsire, Sunstar Dreadnought: "Station
/// (Tap another creature you control: Put charge counters equal to its power
/// on this Spacecraft. Station only as a sorcery. It's an artifact creature at
/// 20+.) …" Under Stoic Star-Captain, Bill at power i32::MAX stations as
/// though its power were i32::MAX + 2.
#[test]
fn station_places_the_exact_adjusted_contribution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bill = scenario.add_real_card(P0, "Bristly Bill, Spine Sower", Zone::Battlefield, db());
    let dawnsire =
        scenario.add_real_card(P0, "Dawnsire, Sunstar Dreadnought", Zone::Battlefield, db());
    let captain = scenario
        .add_creature_from_oracle(P0, "Stoic Star-Captain", 2, 3, STOIC_STAR_CAPTAIN)
        .id();
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db());
    let heartless_act = scenario.add_real_card(P0, "Heartless Act", Zone::Hand, db());
    let mut runner = scenario.build();
    let p1p1 = CounterType::Plus1Plus1;
    let charge = CounterType::Generic("charge".to_string());

    // Landfall: one +1/+1 counter on Bill.
    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("play the Forest");
    assert_eq!(runner.waiting_for_kind(), "TriggerTargetSelection");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bill)),
        })
        .expect("Bill is a legal landfall target");
    runner.advance_until_stack_empty();
    assert_eq!(counter_count(&runner, bill, &p1p1), 1);

    // 31 doublings: 2^31 counters.
    for _ in 0..31 {
        add_mana(&mut runner, ManaType::Green, 5);
        runner.activate(bill, 0).resolve();
    }
    assert_eq!(counter_count(&runner, bill, &p1p1), 2_147_483_648);
    assert_eq!(
        counter_count(&runner, captain, &p1p1),
        0,
        "0 doubled stays 0"
    );

    // Heartless Act removes three: 2 + 2,147,483,645 is exactly i32::MAX.
    add_mana(&mut runner, ManaType::Black, 2);
    runner
        .cast(heartless_act)
        .modes(&[1])
        .target_object(bill)
        .resolve();
    assert_eq!(runner.waiting_for_kind(), "RemoveCountersChoice");
    runner
        .act(GameAction::ChooseCountersToRemove {
            response: CounterRemovalResponse::Remove(vec![CounterCostChoice {
                object_id: bill,
                counter_type: p1p1.clone(),
                count: 3,
            }]),
        })
        .expect("remove three +1/+1 counters from Bill");
    runner.advance_until_stack_empty();
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    assert_eq!(counter_count(&runner, bill, &p1p1), 2_147_483_645);
    assert_eq!(
        runner.state().objects[&bill].power,
        Some(i32::MAX),
        "reach guard: Bill's power is exactly i32::MAX"
    );
    assert_eq!(
        object_crew_power_contribution(runner.state(), bill, CrewAction::Station),
        i32::MAX,
        "the i32 reading of Bill's contribution saturates"
    );

    // CR 702.184c: the Captain's +2 applies to Station, so 2 + 2.
    station_with(&mut runner, dawnsire, captain);
    assert_eq!(counter_count(&runner, dawnsire, &charge), 4);

    // CR 702.184a + CR 702.184c: Bill adds i32::MAX + 2, exactly.
    station_with(&mut runner, dawnsire, bill);
    assert_eq!(counter_count(&runner, dawnsire, &charge), 4 + 2_147_483_649);

    // CR 721.2b: at 20+ charge counters Dawnsire is an artifact creature.
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    assert!(runner.state().objects[&dawnsire]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
}

/// Team Tactics: "Teamwork 1 (As an additional cost to cast this spell, you
/// may tap any number of creatures you control with total power 1 or more.)
/// Target creature gains double strike until end of turn. If this spell was
/// cast using teamwork, that creature also gains trample until end of turn."
#[test]
fn teamwork_accepts_total_power_past_i32() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let tactics = scenario.add_real_card(P0, "Team Tactics", Zone::Hand, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    add_mana(&mut runner, ManaType::Red, 2);

    let card_id = runner.state().objects[&tactics].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: tactics,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Team Tactics");
    let mut preview = None;
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::OptionalCostChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("paying teamwork is offered");
            }
            WaitingFor::PayCost { .. } => {
                preview = Some(preview_selecting_everything(&runner, "teamwork"));
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![first, second],
                    })
                    .expect("CR 601.2h: 2,684,354,560 total power is 1 or more");
            }
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(first)),
                    })
                    .expect("the Avatar is a legal target");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay {1}{R} from the pool");
            }
            _ => break,
        }
    }
    assert_eq!(preview, Some(InteractionPreviewStatus::Confirmable));
    runner.advance_until_stack_empty();

    assert!(runner.state().objects[&first].tapped && runner.state().objects[&second].tapped);
    assert!(has_kw(&mut runner, first, &Keyword::DoubleStrike));
    assert!(
        has_kw(&mut runner, first, &Keyword::Trample),
        "trample only on the teamwork path"
    );
}

/// Phyrexian Dreadnought: "Trample\nWhen this creature enters, sacrifice it
/// unless you sacrifice any number of creatures with total power 12 or greater."
#[test]
fn dreadnought_accepts_sacrificed_power_past_i32() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let dreadnought = scenario.add_real_card(P0, "Phyrexian Dreadnought", Zone::Hand, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    add_mana(&mut runner, ManaType::White, 1);

    let card_id = runner.state().objects[&dreadnought].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: dreadnought,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Phyrexian Dreadnought");
    for _ in 0..24 {
        match &runner.state().waiting_for {
            WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).expect("pay mana");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected pre-resolution prompt: {other:?}"),
        }
    }
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ),
        "the enters trigger offers the sacrifice, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::PayUnlessCost { pay: true })
        .expect("CR 701.21a: 2,684,354,560 total power is 12 or greater");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::WardSacrificeChoice { .. }
        ),
        "paying asks which creatures to sacrifice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![first, second],
        })
        .expect("sacrifice two Avatars with total power past i32::MAX");
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, dreadnought), Zone::Battlefield);
    assert_ne!(zone(&runner, first), Zone::Battlefield);
    assert_ne!(zone(&runner, second), Zone::Battlefield);
}

/// Slaughter the Strong: "Each player chooses any number of creatures they
/// control with total power 4 or less, then sacrifices all other creatures
/// they control."
#[test]
fn slaughter_the_strong_rejects_a_kept_total_past_i32() {
    let (mut scenario, beacons) = scenario_with_beacons(20, 27);
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let seeker = scenario.add_real_card(P0, "Glory Seeker", Zone::Battlefield, db());
    let slaughter = scenario.add_real_card(P0, "Slaughter the Strong", Zone::Hand, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, i32::MAX);
    add_mana(&mut runner, ManaType::White, 3);

    let card_id = runner.state().objects[&slaughter].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: slaughter,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Slaughter the Strong");
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::KeepWithinTotalPowerChoice {
                player: P0,
                cap: 4,
                ..
            }
        ),
        "P0 chooses what to keep, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        legal_actions(runner.state())
            .iter()
            .any(|action| matches!(action, GameAction::ChooseKeptCreatures { .. })),
        "the enumerator offers a kept subset"
    );
    assert_eq!(
        preview_selecting_everything(&runner, "keep"),
        InteractionPreviewStatus::Rejected {
            reason: InteractionReasonCode::ConstraintUnsatisfied
        },
        "keeping everything is not 4 or less"
    );

    // CR 107.1: i32::MAX + i32::MAX is not 4 or less.
    assert!(runner
        .act(GameAction::ChooseKeptCreatures {
            kept: vec![first, second],
        })
        .is_err());
    runner
        .act(GameAction::ChooseKeptCreatures { kept: vec![seeker] })
        .expect("keeping the 2/2 is 4 or less");
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, seeker), Zone::Battlefield);
    assert_ne!(zone(&runner, first), Zone::Battlefield);
    assert_ne!(zone(&runner, second), Zone::Battlefield);
}

/// Circle of Elders: "Vigilance\nFormidable — {T}: Add {C}{C}{C}. Activate
/// only if creatures you control have total power 8 or greater." Ghalta,
/// Primal Hunger ("This spell costs {X} less to cast, where X is the total
/// power of creatures you control.") reads its total through the same site
/// but is not driven by a test here.
#[test]
fn formidable_reads_a_total_past_i32() {
    // CR 602.1b + CR 602.5: alone, the Circle's power of 2 is below 8, so its
    // ability can't be activated.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lone = scenario.add_real_card(P0, "Circle of Elders", Zone::Battlefield, db());
    let mut runner = scenario.build();
    assert!(
        activatable_mana_options(runner.state(), lone, P0).is_empty(),
        "total power 2 is not 8 or greater"
    );
    assert!(runner
        .act(GameAction::ActivateAbility {
            source_id: lone,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
    assert!(!runner.state().objects[&lone].tapped);

    let (mut scenario, beacons) = scenario_with_beacons(20, 26);
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db());
    let circle = scenario.add_real_card(P0, "Circle of Elders", Zone::Battlefield, db());
    let mut runner = scenario.build();
    double_life(&mut runner, &beacons, HUGE_LIFE);
    assert_pt(&runner, first, HUGE_LIFE);
    assert_pt(&runner, second, HUGE_LIFE);
    assert!(
        !runner.state().objects[&circle].tapped,
        "reach guard: the Beacons were paid from the pool"
    );

    // CR 107.1: 1,342,177,280 + 1,342,177,280 + 2 clamps at i32::MAX, which
    // is 8 or greater.
    assert!(
        !activatable_mana_options(runner.state(), circle, P0).is_empty(),
        "the Formidable ability is offered"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: circle,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CR 602.5: the activation condition holds");
    // CR 605.3b: the mana ability resolves immediately.
    assert_eq!(
        runner.state().players[P0.0 as usize]
            .mana_pool
            .count_color(ManaType::Colorless),
        3
    );
    assert!(runner.state().objects[&circle].tapped);
}

/// Reunion of the House: "Return any number of target creature cards with
/// total power 10 or less from your graveyard to the battlefield. Exile
/// Reunion of the House."
#[test]
fn reunion_rechecks_a_total_past_i32() {
    let (mut scenario, beacons) = scenario_with_beacons(5, 28);
    scenario.with_mana_pool(P0, (0..7).map(|_| mana(ManaType::White)).collect());
    let first = scenario.add_real_card(P0, "Serra Avatar", Zone::Graveyard, db());
    let second = scenario.add_real_card(P0, "Serra Avatar", Zone::Graveyard, db());
    let reunion = scenario.add_real_card(P0, "Reunion of the House", Zone::Hand, db());
    let mut runner = scenario.build();
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    // CR 208.2a + CR 604.3: the characteristic-defining ability functions in
    // the graveyard, so each Avatar is 5/5 and the two total 10.
    for id in [first, second] {
        assert_eq!(runner.state().objects[&id].power, Some(5));
    }

    runner
        .cast(reunion)
        .target_objects(&[first, second])
        .commit();
    assert_eq!(runner.state().stack.len(), 1);
    for &beacon in &beacons {
        runner.cast(beacon).target_player(P0).commit();
        runner.resolve_top();
    }
    assert_eq!(runner.life(P0), HUGE_LIFE);
    assert_eq!(runner.state().stack.len(), 1);
    for id in [first, second] {
        assert_eq!(runner.state().objects[&id].power, Some(HUGE_LIFE));
    }

    // CR 608.2b: the total is now past i32::MAX, not 10 or less, so both
    // targets are illegal together and Reunion doesn't resolve.
    runner.resolve_top();
    for id in [first, second, reunion] {
        assert_eq!(zone(&runner, id), Zone::Graveyard);
    }
}
