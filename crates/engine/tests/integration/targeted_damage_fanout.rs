//! Runtime coverage for fixed-amount targeted fan-out damage.
//!
//! CR 115.1a + CR 115.10a: only the first creature is a declared target;
//! "each other" is a resolution-time population. CR 608.2f + CR 120.3: the
//! chosen creature and the matching population are two portions of one damage
//! instruction, dealt simultaneously.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);

use crate::support::shared_card_db;

const IZZET_STATICASTER_ORACLE: &str =
    "Flash (You may cast this spell any time you could cast an instant.)\nHaste\n{T}: This creature deals 1 damage to target creature and each other creature with the same name as that creature.";
const HOMING_LIGHTNING_ORACLE: &str =
    "Homing Lightning deals 4 damage to target creature and each other creature with the same name as that creature.";
const DRALNU_ORACLE: &str =
    "If damage would be dealt to Dralnu, sacrifice that many permanents instead.\n{T}: Target instant or sorcery card in your graveyard gains flashback until end of turn. The flashback cost is equal to its mana cost. (You may cast that card from your graveyard for its flashback cost. Then exile it.)";
const AWE_STRIKE_ORACLE: &str =
    "The next time target creature would deal damage this turn, prevent that damage. You gain life equal to the damage prevented this way.";
const REFLECT_DAMAGE_ORACLE: &str =
    "The next time a source of your choice would deal damage this turn, that damage is dealt to that source's controller instead.";
const GISELA_ORACLE: &str =
    "Flying, first strike\nIf a source would deal damage to an opponent or a permanent an opponent controls, that source deals double that damage to that player or permanent instead.\nIf a source would deal damage to you or a permanent you control, prevent half that damage, rounded up.";
const FURNACE_ORACLE: &str =
    "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const DICTATE_ORACLE: &str =
    "Flash\nIf a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const BASILISK_COLLAR_ORACLE: &str =
    "Equipped creature has deathtouch and lifelink. (Any amount of damage it deals to a creature is enough to destroy it. Damage dealt by this creature also causes you to gain that much life.)\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)";
const CLERIC_CLASS_ORACLE: &str =
    "(Gain the next level as a sorcery to add its ability.)\nIf you would gain life, you gain that much life plus 1 instead.\n{3}{W}: Level 2\nWhenever you gain life, put a +1/+1 counter on target creature you control.\n{4}{W}: Level 3\nWhen this Class becomes level 3, return target creature card from your graveyard to the battlefield. You gain life equal to that creature's toughness.";

fn red_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

fn target_board(scenario: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId, ObjectId) {
    let target = scenario
        .add_creature(P1, "Target Bear", 1, 10)
        .with_subtypes(vec!["Bear"])
        .id();
    let same_name = scenario
        .add_creature(P1, "Target Bear", 1, 10)
        .with_subtypes(vec!["Elf"])
        .id();
    let same_type = scenario
        .add_creature(P1, "Other Bear", 1, 10)
        .with_subtypes(vec!["Bear"])
        .id();
    let unrelated = scenario
        .add_creature(P1, "Unrelated Elf", 1, 10)
        .with_subtypes(vec!["Elf"])
        .id();
    (target, same_name, same_type, unrelated)
}

#[test]
fn homing_lightning_damages_target_and_only_same_name_creatures() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let spell = scenario.add_real_card(P0, "Homing Lightning", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(4));

    let outcome = scenario.build().cast(spell).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 4);
    assert_eq!(outcome.damage_marked(same_name), 4);
    assert_eq!(outcome.damage_marked(same_type), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
}

#[test]
fn killer_damages_target_and_only_creatures_sharing_a_type() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let spell = scenario.add_real_card(P0, "Coward", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(4));

    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Bear".into(), "Elf".into()];
    let outcome = runner
        .cast(spell)
        .modal_back_face(true)
        .target_object(target)
        .resolve();

    assert_eq!(outcome.damage_marked(target), 3);
    assert_eq!(outcome.damage_marked(same_name), 0);
    assert_eq!(outcome.damage_marked(same_type), 3);
    assert_eq!(outcome.damage_marked(unrelated), 0);
}

#[test]
fn izzet_staticaster_activation_targets_and_resolves_same_name_fanout() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Izzet Staticaster", Zone::Battlefield, db);
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let mut runner = scenario.build();

    let outcome = runner.activate(source, 0).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 1);
    assert_eq!(outcome.damage_marked(same_name), 1);
    assert_eq!(outcome.damage_marked(same_type), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
}

#[test]
fn oracle_text_joined_damage_aggregates_lifelink_before_cleric_class() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let collar = scenario
        .add_artifact_from_oracle(P0, "Basilisk Collar", BASILISK_COLLAR_ORACLE)
        .with_subtypes(vec!["Equipment"])
        .id();
    scenario.add_enchantment_from_oracle(P0, "Cleric Class", CLERIC_CLASS_ORACLE);
    let (target, same_name, _, _) = target_board(&mut scenario);
    scenario.with_mana_pool(P0, red_mana(2));

    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: collar,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("the printed Equip {2} ability must be activatable");
    runner.resolve_top();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![engine::types::ability::TargetRef::Object(source)],
            })
            .expect("Equip must accept its target through the public action API");
        runner.resolve_top();
    }
    assert_eq!(
        runner.state().objects[&collar].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(source)),
        "the public Equip action must attach Basilisk Collar to Staticaster"
    );
    let outcome = runner.activate(source, 0).target_object(target).resolve();

    let life_changes: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } => Some((*player_id, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        life_changes,
        vec![(P0, 3)],
        "waiting={:?} events={:?}",
        runner.state().waiting_for,
        outcome.events()
    );
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            target: engine::types::ability::TargetRef::Object(object),
            amount: 1,
            ..
        } if *object == target
    )));
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            target: engine::types::ability::TargetRef::Object(object),
            amount: 1,
            ..
        } if *object == same_name
    )));
}

#[test]
fn oracle_text_joined_damage_shares_one_shot_prevention_across_fanout() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let (target, same_name, same_type, unrelated) = target_board(&mut scenario);
    let awe_strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(2));

    let mut runner = scenario.build();
    let life_before = runner.life(P0);
    runner.cast(awe_strike).target_object(source).resolve();
    let outcome = runner.activate(source, 0).target_object(target).resolve();

    assert_eq!(outcome.damage_marked(target), 0);
    assert_eq!(outcome.damage_marked(same_name), 0);
    assert_eq!(outcome.damage_marked(same_type), 0);
    assert_eq!(outcome.damage_marked(unrelated), 0);
    assert_eq!(runner.life(P0), life_before + 2);

    runner.state_mut().objects.get_mut(&source).unwrap().tapped = false;
    let second = runner.activate(source, 0).target_object(target).resolve();
    assert_eq!(second.damage_marked(target), 1);
    assert_eq!(second.damage_marked(same_name), 1);
    assert_eq!(runner.life(P0), life_before + 2);
}

/// CR 608.2f + CR 614.5 + CR 614.9: a one-opportunity redirection chosen for
/// the source covers the whole simultaneous Staticaster instruction, so both
/// portions are redirected before the shield is consumed. A later instruction
/// gets a fresh, unredirected result.
#[test]
fn oracle_text_joined_damage_shares_reflect_damage_across_fanout() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let reflect = scenario
        .add_spell_to_hand_from_oracle(P1, "Reflect Damage", true, REFLECT_DAMAGE_ORACLE)
        .id();
    let (target, same_name, _, _) = target_board(&mut scenario);
    scenario.with_mana_pool(P1, red_mana(2));

    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("Staticaster activation must be legal");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![engine::types::ability::TargetRef::Object(target)],
        })
        .expect("Staticaster must accept its target through the public action API");
    runner
        .act(GameAction::PassPriority)
        .expect("the activating player must be able to pass priority to P1");

    let cast = runner.cast(reflect).resolve();
    let WaitingFor::DamageSourceChoice { options, .. } = cast.final_waiting_for() else {
        panic!(
            "Reflect Damage must stop at its source choice, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert!(options.contains(&source));
    runner
        .act(GameAction::ChooseDamageSource { source })
        .expect("the selected Staticaster must bind Reflect Damage");

    let stack_len = runner.state().stack.len();
    for _ in 0..24 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.len() < stack_len => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority must advance while Reflect Damage resolves");
            }
            ref other => panic!("unexpected wait state resolving Reflect Damage: {other:?}"),
        }
    }

    for _ in 0..24 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority must advance while Staticaster resolves");
    }
    assert_eq!(runner.life(P0), p0_before - 2);
    assert_eq!(runner.state().objects[&target].damage_marked, 0);
    assert_eq!(runner.state().objects[&same_name].damage_marked, 0);

    runner.state_mut().objects.get_mut(&source).unwrap().tapped = false;
    let later = runner.activate(source, 0).target_object(target).resolve();
    assert_eq!(later.damage_marked(target), 1);
    assert_eq!(later.damage_marked(same_name), 1);
}

#[test]
fn oracle_text_joined_damage_preserves_prevention_through_replacement_pause() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let gisela = scenario
        .add_creature_from_oracle(P0, "Gisela, Blade of Goldnight", 5, 5, GISELA_ORACLE)
        .id();
    let (target, same_name, _, _) = target_board(&mut scenario);
    let awe_strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE_ORACLE)
        .id();

    let mut runner = scenario.build();
    let life_before = runner.life(P0);
    runner.cast(awe_strike).target_object(source).resolve();
    runner.activate(source, 0).target_object(target).resolve();

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    let first_pending = runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("the first replacement choice must be retained");
    let delivery_owner = first_pending
        .damage_delivery_owner
        .expect("the joined fan-out must have a delivery owner");
    assert_eq!(
        runner.state().objects[&awe_strike].name,
        "Awe Strike",
        "the captured replacement must come from the real Awe Strike object"
    );
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        unreachable!("the waiting-for assertion above guarantees a replacement choice");
    };
    let gisela_index = candidates
        .iter()
        .position(|candidate| candidate.source_id == gisela)
        .expect("Gisela's pending replacement must be offered");
    // An effect-created shield has a virtual replacement source; its public
    // description is the stable candidate identity, while `awe_strike` above
    // proves the shield came from the real Oracle-created card in this setup.
    let awe_index = candidates
        .iter()
        .position(|candidate| candidate.description == "Prevent damage")
        .expect("Awe Strike's replacement must be offered");
    assert_ne!(gisela_index, awe_index);
    runner
        .act(GameAction::ChooseReplacement {
            index: gisela_index,
        })
        .expect("choose Gisela before Awe Strike");
    let second_pending = runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("the second replacement choice must be retained");
    assert_eq!(second_pending.damage_delivery_owner, Some(delivery_owner));
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        unreachable!("the resumed fan-out must ask for the remaining replacement");
    };
    let next_awe_index = candidates
        .iter()
        .position(|candidate| candidate.description == "Prevent damage")
        .expect("Awe Strike must remain eligible for the joined source run");
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == gisela));
    runner
        .act(GameAction::ChooseReplacement {
            index: next_awe_index,
        })
        .expect("choose Awe Strike for the remaining fan-out portion");

    assert_eq!(runner.state().objects[&target].damage_marked, 0);
    assert_eq!(runner.state().objects[&same_name].damage_marked, 0);
    assert_eq!(runner.life(P0), life_before + 3);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Staticaster's damage did not settle after the replacement choices: {:?}",
        runner.state().waiting_for
    );
}

/// CR 101.4 + CR 608.2f + CR 614.6: Homing Lightning's two same-name
/// recipients are one damage instruction even when Dralnu replaces each hit
/// with a controller choice. The active player chooses first, then the next
/// player in turn order; neither Dralnu is dealt damage.
#[test]
fn oracle_text_homing_lightning_orders_dralnu_replacements_apnap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p0_dralnu = scenario
        .add_creature_from_oracle(P0, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p1_dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p0_lands: Vec<_> = (0..8)
        .map(|_| scenario.add_basic_land(P0, engine::types::mana::ManaColor::Red))
        .collect();
    let p1_lands: Vec<_> = (0..8)
        .map(|_| scenario.add_basic_land(P1, engine::types::mana::ManaColor::Blue))
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Homing Lightning", true, HOMING_LIGHTNING_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(4));

    let mut runner = scenario.build();
    runner.cast(spell).target_object(p1_dralnu).resolve();

    let WaitingFor::EffectZoneChoice {
        player,
        count,
        min_count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Homing Lightning must pause for the active player's Dralnu replacement choice first, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 4);
    assert_eq!(*min_count, 0);
    assert!(!*up_to);
    runner
        .act(GameAction::SelectCards {
            cards: p0_lands[..4].to_vec(),
        })
        .expect("P0 must choose four permanents before P1's Dralnu choice");

    let WaitingFor::EffectZoneChoice {
        player,
        count,
        min_count,
        up_to,
        prior_choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Homing Lightning must pause for P1's Dralnu replacement choice after P0 answers, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(*count, 4);
    assert_eq!(*min_count, 0);
    assert!(!*up_to);
    assert!(
        !prior_choices.is_empty(),
        "P1's public prompt must carry P0's public selection ledger"
    );
    let canonical_history = serde_json::to_value(prior_choices).expect("public history serializes");
    let p1_view = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
    let observer_view = engine::game::visibility::filter_state_for_unseated_viewer(runner.state());
    for view in [&p1_view, &observer_view] {
        let WaitingFor::EffectZoneChoice { prior_choices, .. } = &view.waiting_for else {
            panic!("viewer projection must retain the public sacrifice prompt");
        };
        assert_eq!(
            serde_json::to_value(prior_choices).expect("projected history serializes"),
            canonical_history,
            "all viewers must see the same prior public selections"
        );
    }
    let reconnected_waiting: WaitingFor = serde_json::from_value(
        serde_json::to_value(&p1_view.waiting_for).expect("reconnect prompt serializes"),
    )
    .expect("reconnect prompt restores its public history");
    let WaitingFor::EffectZoneChoice { prior_choices, .. } = reconnected_waiting else {
        panic!("reconnect must preserve the sacrifice prompt");
    };
    assert_eq!(
        serde_json::to_value(prior_choices).expect("restored history serializes"),
        canonical_history
    );
    for id in p0_lands.iter().chain(std::iter::once(&p0_dralnu)) {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Battlefield,
            "P0's selected permanents must remain on the battlefield until the shared sacrifice resolves"
        );
    }
    runner
        .act(GameAction::SelectCards {
            cards: p1_lands[..4].to_vec(),
        })
        .expect("P1 must choose four permanents after P0 answers");
    runner.advance_until_stack_empty();

    let selected: Vec<_> = p0_lands[..4]
        .iter()
        .chain(p1_lands[..4].iter())
        .copied()
        .collect();
    for id in &selected {
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }
    for id in p0_lands[4..]
        .iter()
        .chain(p1_lands[4..].iter())
        .chain(std::iter::once(&p0_dralnu))
        .chain(std::iter::once(&p1_dralnu))
    {
        assert_eq!(runner.state().objects[id].zone, Zone::Battlefield);
    }
    assert_eq!(runner.state().objects[&p0_dralnu].damage_marked, 0);
    assert_eq!(runner.state().objects[&p1_dralnu].damage_marked, 0);
    for id in &selected {
        let record = runner
            .state()
            .zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == *id && record.from_zone == Some(Zone::Battlefield))
            .expect("each selected permanent must have one battlefield departure record");
        assert_eq!(
            record.co_departed.len(),
            selected.len() - 1,
            "all eight selected permanents must share one departure group"
        );
        assert!(
            record.co_departed.iter().any(|other| {
                runner.state().objects[other].owner != runner.state().objects[id].owner
            }),
            "the departure group must cross player boundaries"
        );
    }
}

#[test]
fn oracle_text_gisela_replacements_offer_the_affected_player_a_real_order() {
    let run = |choose_double_first: bool| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let p0_gisela = scenario
            .add_creature_from_oracle(P0, "Gisela, Blade of Goldnight", 5, 5, GISELA_ORACLE)
            .id();
        let p1_gisela = scenario
            .add_creature_from_oracle(P1, "Gisela, Blade of Goldnight", 5, 5, GISELA_ORACLE)
            .id();
        let source = scenario
            .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
            .id();
        let mut runner = scenario.build();

        runner
            .activate(source, 0)
            .target_object(p1_gisela)
            .resolve();
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!("Gisela's noncommuting replacements must open an order prompt");
        };
        assert_eq!(*player, P0);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == p0_gisela));
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == p1_gisela));

        let first_source = if choose_double_first {
            p1_gisela
        } else {
            p0_gisela
        };
        let first = candidates
            .iter()
            .position(|candidate| candidate.source_id == first_source)
            .expect("the requested first Gisela replacement must be offered");
        runner
            .act(GameAction::ChooseReplacement { index: first })
            .expect("the affected player chooses the first Gisela replacement");
        let second_source = if first_source == p0_gisela {
            p1_gisela
        } else {
            p0_gisela
        };
        let second = runner
            .state()
            .pending_replacement
            .as_ref()
            .and_then(|pending| {
                pending
                    .candidates
                    .iter()
                    .position(|candidate| candidate.source == second_source)
            })
            .expect("the other Gisela replacement must remain eligible");
        let WaitingFor::ReplacementChoice { player, .. } = &runner.state().waiting_for else {
            panic!("the second Gisela replacement must remain a live choice");
        };
        assert_eq!(
            *player, P1,
            "the affected player must choose the second Gisela replacement"
        );
        runner
            .act(GameAction::ChooseReplacement { index: second })
            .expect("the affected player chooses the second Gisela replacement");
        runner.advance_until_stack_empty();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        (
            runner.state().objects[&p0_gisela].damage_marked,
            runner.state().objects[&p1_gisela].damage_marked,
        )
    };

    assert_eq!(run(false), (0, 0));
    assert_eq!(run(true), (1, 1));
}

/// CR 101.4 + CR 608.2f + CR 614.6: in a three-player game, two automatic
/// Dralnu substitutions are still one collected sacrifice instruction.  The
/// P1/P2 selections are made without a prompt, depart together, and leave both
/// Dralnus with no damage marked before the resolving spell returns priority.
#[test]
fn oracle_text_homing_lightning_collects_automatic_three_player_dralnu_riders() {
    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let p1_dralnu = scenario
        .add_creature_from_oracle(P1, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p2_dralnu = scenario
        .add_creature_from_oracle(P2, "Dralnu, Lich Lord", 3, 3, DRALNU_ORACLE)
        .id();
    let p1_lands: Vec<_> = (0..3)
        .map(|_| scenario.add_basic_land(P1, engine::types::mana::ManaColor::Blue))
        .collect();
    let p2_lands: Vec<_> = (0..3)
        .map(|_| scenario.add_basic_land(P2, engine::types::mana::ManaColor::Green))
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Homing Lightning", true, HOMING_LIGHTNING_ORACLE)
        .id();
    scenario.with_mana_pool(P0, red_mana(4));

    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_object(p1_dralnu).resolve();

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "automatic Dralnu collection did not settle: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&p1_dralnu].damage_marked, 0);
    assert_eq!(runner.state().objects[&p2_dralnu].damage_marked, 0);
    let selected: Vec<_> = p1_lands
        .iter()
        .chain(std::iter::once(&p1_dralnu))
        .chain(p2_lands.iter())
        .chain(std::iter::once(&p2_dralnu))
        .copied()
        .collect();
    for id in &selected {
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }
    for id in &selected {
        let record = runner
            .state()
            .zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == *id && record.from_zone == Some(Zone::Battlefield))
            .expect("each automatic selection must have one battlefield departure record");
        assert_eq!(record.co_departed.len(), selected.len() - 1);
        assert!(record.co_departed.iter().any(|other| {
            runner.state().objects[other].owner != runner.state().objects[id].owner
        }));
    }
    assert!(outcome
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::EffectResolved { .. })));
}

#[test]
fn oracle_text_furnace_and_dictate_commute_without_an_order_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Furnace of Rath", FURNACE_ORACLE);
    scenario.add_enchantment_from_oracle(P0, "Dictate of the Twin Gods", DICTATE_ORACLE);
    let source = scenario
        .add_creature_from_oracle(P0, "Izzet Staticaster", 0, 3, IZZET_STATICASTER_ORACLE)
        .id();
    let (target, same_name, _, _) = target_board(&mut scenario);
    let mut runner = scenario.build();
    runner.activate(source, 0).target_object(target).resolve();
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(runner.state().objects[&target].damage_marked, 4);
    assert_eq!(runner.state().objects[&same_name].damage_marked, 4);
}
