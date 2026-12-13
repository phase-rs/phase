//! Integration tests for issue #9134: Greasefang, Okiba Boss begin-combat
//! Vehicle reanimation, step-entry targeted trigger prompting, delayed trigger
//! preservation across trigger-construction pauses, and Kindred/Vehicle
//! Changeling vocabulary filtering.

use engine::database::synthesis::synthesize_all;
use engine::game::deck_loading::{load_deck_into_state, DeckEntry, DeckPayload, PlayerDeckPayload};
use engine::game::printed_cards::apply_card_face_to_object;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::trigger_source_context_for_latch;
use engine::game::turns;
use engine::game::zones::{create_object, move_to_zone};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    DelayedTriggerCondition, DelayedTriggerLifetime, DelayedTriggerPlayerBinding, Effect, PtValue,
    QuantityExpr, ResolvedAbility, TargetFilter, TargetRef, TriggerDefinition, TurnGate,
};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::game_state::{DelayedTrigger, GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

// Verbatim MTGJSON Oracle texts (AtomicCards.json)
const GREASEFANG_ORACLE: &str = "At the beginning of combat on your turn, return target Vehicle card from your graveyard to the battlefield. It gains haste. Return it to its owner's hand at the beginning of your next end step.";

const PARHELION_II_ORACLE: &str = "Flying, first strike, vigilance\nWhenever Parhelion II attacks, create two 4/4 white Angel creature tokens with flying and vigilance that are attacking.\nCrew 4 (Tap any number of creatures you control with total power 4 or more: This Vehicle becomes an artifact creature until end of turn.)";

const SMUGGLERS_COPTER_ORACLE: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";

const SENTINEL_OF_THE_ETERNAL_WATCH_ORACLE: &str = "Vigilance (Attacking doesn't cause this creature to tap.)\nAt the beginning of combat on each opponent's turn, tap target creature that player controls.";

const RAZORMANE_MASTICORE_ORACLE: &str = "First strike (This creature deals combat damage before creatures without first strike.)\nAt the beginning of your upkeep, sacrifice this creature unless you discard a card.\nAt the beginning of your draw step, you may have this creature deal 3 damage to target creature.";

const THE_WIZARDLY_BARGE_ORACLE: &str = "Other Wizards you control get +1/+1.\nWhenever the Wizardly Barge attacks, create a token that's a copy of a random tournament-legal Wizard creature. (I'd suggest looking them all up online and choosing one at random.)\nCrew 1";

const UNIVERSAL_AUTOMATON_ORACLE: &str = "Changeling (This card is every creature type.)";

const MURDER_ORACLE: &str = "Destroy target creature.";

fn build_real_face(
    name: &str,
    mana_cost: ManaCost,
    card_type: CardType,
    pt: Option<(i32, i32)>,
    keyword_hints: &[&str],
    oracle_text: &str,
) -> CardFace {
    let type_strings: Vec<String> = card_type
        .core_types
        .iter()
        .map(ToString::to_string)
        .collect();
    let kw_strings: Vec<String> = keyword_hints.iter().map(|s| (*s).to_string()).collect();
    let parsed = parse_oracle_text(
        oracle_text,
        name,
        &kw_strings,
        &type_strings,
        &card_type.subtypes,
    );
    let mut keywords: Vec<Keyword> = keyword_hints
        .iter()
        .filter_map(|s| {
            let kw: Keyword = s.parse().unwrap();
            (!matches!(kw, Keyword::Unknown(_))).then_some(kw)
        })
        .collect();
    for kw in parsed.extracted_keywords {
        if !keywords.contains(&kw) {
            keywords.push(kw);
        }
    }
    let mut face = CardFace {
        name: name.to_string(),
        mana_cost,
        card_type,
        power: pt.map(|(p, _)| PtValue::Fixed(p)),
        toughness: pt.map(|(_, t)| PtValue::Fixed(t)),
        oracle_text: Some(oracle_text.to_string()),
        keywords,
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        modal: parsed.modal,
        ..Default::default()
    };
    synthesize_all(&mut face);
    face
}

fn greasefang_face() -> CardFace {
    build_real_face(
        "Greasefang, Okiba Boss",
        ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::Black],
            generic: 1,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Rat".to_string(), "Pilot".to_string()],
        },
        Some((4, 3)),
        &[],
        GREASEFANG_ORACLE,
    )
}

fn parhelion_ii_face() -> CardFace {
    build_real_face(
        "Parhelion II",
        ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::White],
            generic: 6,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Artifact],
            subtypes: vec!["Vehicle".to_string()],
        },
        Some((5, 5)),
        &["Flying", "First strike", "Vigilance", "Crew"],
        PARHELION_II_ORACLE,
    )
}

fn smugglers_copter_face() -> CardFace {
    build_real_face(
        "Smuggler's Copter",
        ManaCost::Cost {
            shards: Vec::new(),
            generic: 2,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Artifact],
            subtypes: vec!["Vehicle".to_string()],
        },
        Some((3, 3)),
        &["Flying", "Crew"],
        SMUGGLERS_COPTER_ORACLE,
    )
}

fn the_wizardly_barge_face() -> CardFace {
    build_real_face(
        "The Wizardly Barge",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
            generic: 2,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Kindred, CoreType::Artifact],
            subtypes: vec!["Wizard".to_string(), "Vehicle".to_string()],
        },
        Some((3, 5)),
        &["Crew"],
        THE_WIZARDLY_BARGE_ORACLE,
    )
}

fn universal_automaton_face() -> CardFace {
    build_real_face(
        "Universal Automaton",
        ManaCost::Cost {
            shards: Vec::new(),
            generic: 1,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Artifact, CoreType::Creature],
            subtypes: vec!["Shapeshifter".to_string()],
        },
        Some((1, 1)),
        &["Changeling"],
        UNIVERSAL_AUTOMATON_ORACLE,
    )
}

fn add_greasefang(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    let mut b = scenario.add_creature_from_oracle(
        player,
        "Greasefang, Okiba Boss",
        4,
        3,
        GREASEFANG_ORACLE,
    );
    b.with_subtypes(vec!["Rat", "Pilot"]);
    b.id()
}

fn add_vehicle_in_zone(
    state: &mut GameState,
    player: PlayerId,
    face: &CardFace,
    zone: Zone,
) -> ObjectId {
    let card_id = CardId(state.next_object_id);
    let id = create_object(state, card_id, player, face.name.clone(), zone);
    let obj = state.objects.get_mut(&id).unwrap();
    apply_card_face_to_object(obj, face);
    if zone == Zone::Battlefield {
        engine::game::trigger_index::reindex_object_triggers(state, id);
    }
    id
}

fn pass_both(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("first player pass priority");
    runner
        .act(GameAction::PassPriority)
        .expect("second player pass priority");
}

/// Matrix Row 1 + Hostiles 1a & 1b + 2022-02-18 ruling + Greasefang dies before End:
/// Single Vehicle in P0's graveyard auto-returns at P0's BeginCombat with haste,
/// cannot attack uncrewed (2022-02-18 ruling), CAN attack after Crew 4 despite
/// entering this turn, and bounces to P0's hand at P0's End step even if
/// Greasefang leaves the battlefield beforehand.
#[test]
fn greasefang_single_vehicle_auto_returns_crews_and_bounces_at_end_step() {
    // --- Positive path: auto-return, crew, attack with haste, Greasefang dies, delayed bounce ---
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let greasefang = add_greasefang(&mut scenario, P0);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 1,
        })
        .id();
    scenario.add_basic_land(P1, ManaColor::Black);
    scenario.add_basic_land(P1, ManaColor::Black);
    scenario.add_basic_land(P1, ManaColor::Black);
    let mut runner = scenario.build();
    let parhelion = add_vehicle_in_zone(
        runner.state_mut(),
        P0,
        &parhelion_ii_face(),
        Zone::Graveyard,
    );

    // Advance PreCombatMain -> BeginCombat via real priority passes.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Greasefang's BeginCombat trigger must auto-select the sole Vehicle and go on the stack"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    // Resolve Greasefang's trigger.
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    let returned = &runner.state().objects[&parhelion];
    assert_eq!(
        returned.zone,
        Zone::Battlefield,
        "Parhelion II must return to the battlefield"
    );
    assert_eq!(returned.controller, P0);
    assert!(
        returned.keywords.contains(&Keyword::Haste),
        "returned Vehicle must gain haste"
    );
    assert!(
        !returned.card_types.core_types.contains(&CoreType::Creature),
        "2022-02-18 ruling: returned Vehicle is not yet a creature before being crewed"
    );
    assert!(
        runner.state().delayed_triggers.iter().any(|dt| matches!(
            dt.condition,
            DelayedTriggerCondition::AtNextPhaseForPlayer {
                phase: Phase::End,
                player: P0,
                ..
            }
        )),
        "Greasefang must arm the end-step delayed bounce trigger"
    );

    // Crew Parhelion II (Crew 4) using Greasefang (power 4) during BeginCombat.
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: parhelion,
            creature_ids: vec![],
        })
        .expect("open CrewVehicle selection");
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: parhelion,
            creature_ids: vec![greasefang],
        })
        .expect("tap Greasefang (power 4) to pay Crew 4");
    pass_both(&mut runner);
    assert!(
        runner.state().objects[&parhelion]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "crewed Parhelion II must become an artifact creature"
    );

    // Advance BeginCombat -> DeclareAttackers and attack with crewed Parhelion II (haste).
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, ref valid_attacker_ids, .. }
                if valid_attacker_ids.contains(&parhelion)
        ),
        "crewed Parhelion II with haste must be a legal attacker on the turn it entered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[(parhelion, engine::game::combat::AttackTarget::Player(P1))])
        .expect("declare crewed Parhelion II as attacker");

    // Resolve Parhelion II's attack trigger (two attacking Angel tokens) and step to PostCombatMain.
    while runner.state().phase != Phase::PostCombatMain {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt advancing to PostCombatMain: {other:?}"),
        }
    }

    // Kill Greasefang before P0's End step using Murder to prove the delayed trigger
    // still bounces Parhelion II after Greasefang has left the battlefield (CR 603.7).
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority in PostCombatMain");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    runner.cast(murder).target_object(greasefang).resolve();
    assert_eq!(
        runner.state().objects[&greasefang].zone,
        Zone::Graveyard,
        "reach-guard: Greasefang must be in the graveyard before End step"
    );

    // Advance PostCombatMain -> End step.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "delayed bounce trigger must fire at P0's End step even after Greasefang died"
    );
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&parhelion].zone,
        Zone::Hand,
        "Parhelion II must return to P0's hand at the beginning of P0's End step"
    );

    // --- 2022-02-18 ruling negative check: uncrewed Vehicle with haste cannot attack ---
    let mut uncrewed_scenario = GameScenario::new();
    uncrewed_scenario.at_phase(Phase::PreCombatMain);
    let uncrewed_greasefang = add_greasefang(&mut uncrewed_scenario, P0);
    let mut uncrewed_runner = uncrewed_scenario.build();
    let uncrewed_parhelion = add_vehicle_in_zone(
        uncrewed_runner.state_mut(),
        P0,
        &parhelion_ii_face(),
        Zone::Graveyard,
    );
    pass_both(&mut uncrewed_runner); // PreCombatMain -> BeginCombat
    pass_both(&mut uncrewed_runner); // Resolve Greasefang trigger
    assert_eq!(
        uncrewed_runner.state().objects[&uncrewed_parhelion].zone,
        Zone::Battlefield
    );
    pass_both(&mut uncrewed_runner); // BeginCombat -> DeclareAttackers without crewing
    assert_eq!(uncrewed_runner.state().phase, Phase::DeclareAttackers);
    match &uncrewed_runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            valid_attacker_ids,
            ..
        } => {
            assert_eq!(*player, P0);
            assert!(
                valid_attacker_ids.contains(&uncrewed_greasefang),
                "reach-guard: Greasefang itself must be a valid attacker"
            );
            assert!(
                !valid_attacker_ids.contains(&uncrewed_parhelion),
                "2022-02-18 ruling: uncrewed Parhelion II must NOT be a legal attacker even with haste"
            );
        }
        other => panic!("expected DeclareAttackers, got {other:?}"),
    }

    // --- Hostile 1a: opponent's BeginCombat must NOT fire Greasefang ---
    let mut hostile_opp = GameScenario::new();
    hostile_opp.at_phase(Phase::PreCombatMain);
    add_greasefang(&mut hostile_opp, P0);
    let mut hostile_opp_runner = hostile_opp.build();
    let opp_turn_parhelion = add_vehicle_in_zone(
        hostile_opp_runner.state_mut(),
        P0,
        &parhelion_ii_face(),
        Zone::Graveyard,
    );
    hostile_opp_runner.state_mut().active_player = P1;
    hostile_opp_runner.state_mut().priority_player = P1;
    hostile_opp_runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    pass_both(&mut hostile_opp_runner);
    assert_eq!(hostile_opp_runner.state().phase, Phase::BeginCombat);
    assert!(
        hostile_opp_runner.state().stack.is_empty(),
        "Greasefang must not trigger on an opponent's BeginCombat"
    );
    assert_eq!(
        hostile_opp_runner.state().objects[&opp_turn_parhelion].zone,
        Zone::Graveyard
    );

    // --- Hostile 1b: 0 Vehicles in P0's graveyard (only non-Vehicle + opponent GY Vehicle) ---
    let mut hostile_empty = GameScenario::new();
    hostile_empty.at_phase(Phase::PreCombatMain);
    add_greasefang(&mut hostile_empty, P0);
    let p0_bear_gy = hostile_empty
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let mut hostile_empty_runner = hostile_empty.build();
    let p1_parhelion_gy = add_vehicle_in_zone(
        hostile_empty_runner.state_mut(),
        P1,
        &parhelion_ii_face(),
        Zone::Graveyard,
    );
    pass_both(&mut hostile_empty_runner);
    assert_eq!(hostile_empty_runner.state().phase, Phase::BeginCombat);
    assert!(
        hostile_empty_runner.state().stack.is_empty(),
        "Greasefang trigger with 0 legal targets must be removed on placement"
    );
    assert_eq!(
        hostile_empty_runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        hostile_empty_runner.state().objects[&p0_bear_gy].zone,
        Zone::Graveyard
    );
    assert_eq!(
        hostile_empty_runner.state().objects[&p1_parhelion_gy].zone,
        Zone::Graveyard
    );
}

/// Matrix Row 2 + Hostile 2a:
/// Two Vehicles in P0's graveyard prompt `WaitingFor::TriggerTargetSelection`
/// when entering `BeginCombat` via `PassPriority`; opponent graveyard Vehicle,
/// battlefield Vehicle, and non-Vehicle graveyard cards are excluded from
/// `legal_targets`.
#[test]
fn greasefang_two_vehicles_prompts_target_selection_via_pass_priority() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_greasefang(&mut scenario, P0);
    let p0_bear_gy = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let mut runner = scenario.build();
    let parhelion_gy = add_vehicle_in_zone(
        runner.state_mut(),
        P0,
        &parhelion_ii_face(),
        Zone::Graveyard,
    );
    let copter_gy = add_vehicle_in_zone(
        runner.state_mut(),
        P0,
        &smugglers_copter_face(),
        Zone::Graveyard,
    );
    // Hostile 2a distractors: opponent's GY Vehicle, P0's battlefield Vehicle, P0's GY non-Vehicle.
    let p1_copter_gy = add_vehicle_in_zone(
        runner.state_mut(),
        P1,
        &smugglers_copter_face(),
        Zone::Graveyard,
    );
    let p0_bf_parhelion = add_vehicle_in_zone(
        runner.state_mut(),
        P0,
        &parhelion_ii_face(),
        Zone::Battlefield,
    );

    // Advance PreCombatMain -> BeginCombat through real priority passes.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(
        runner.state().priority_player,
        P0,
        "priority_player must match the trigger controller choosing targets"
    );
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(target_slots.len(), 1);
            let legal = &target_slots[0].legal_targets;
            assert_eq!(
                legal.len(),
                2,
                "only P0's two graveyard Vehicles should be legal targets, got {legal:?}"
            );
            assert!(legal.contains(&TargetRef::Object(parhelion_gy)));
            assert!(legal.contains(&TargetRef::Object(copter_gy)));
            assert!(!legal.contains(&TargetRef::Object(p1_copter_gy)));
            assert!(!legal.contains(&TargetRef::Object(p0_bf_parhelion)));
            assert!(!legal.contains(&TargetRef::Object(p0_bear_gy)));
        }
        other => panic!(
            "expected WaitingFor::TriggerTargetSelection for 2 Vehicles in P0 GY, got {other:?}"
        ),
    }

    // Choose Smuggler's Copter and complete trigger placement + resolution.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(copter_gy)),
        })
        .expect("choose Smuggler's Copter as Greasefang target");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "after target selection, active player must receive priority with trigger on stack"
    );
    assert_eq!(runner.state().stack.len(), 1);

    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&copter_gy].zone,
        Zone::Battlefield,
        "chosen Vehicle must return to battlefield"
    );
    assert!(runner.state().objects[&copter_gy]
        .keywords
        .contains(&Keyword::Haste));
    assert_eq!(
        runner.state().objects[&parhelion_gy].zone,
        Zone::Graveyard,
        "unchosen Vehicle must remain in P0's graveyard"
    );
}

/// Matrix Row 3 + Hostile 3a:
/// Direct `turns::auto_advance` surfaces `WaitingFor::TriggerTargetSelection`
/// and syncs `state.priority_player` to the trigger controller — both for the
/// active player (Greasefang) and for a non-active player (Sentinel of the
/// Eternal Watch). With 0 legal targets, `auto_advance` grants active-player
/// priority cleanly.
#[test]
fn step_entry_targeted_trigger_surfaces_prompt_and_syncs_priority_player() {
    // --- Subcase A: Active player P0 (Greasefang with 2 Vehicles in GY) ---
    let mut p0_scenario = GameScenario::new();
    p0_scenario.at_phase(Phase::BeginCombat);
    add_greasefang(&mut p0_scenario, P0);
    let mut p0_runner = p0_scenario.build();
    let v1 = add_vehicle_in_zone(
        p0_runner.state_mut(),
        P0,
        &parhelion_ii_face(),
        Zone::Graveyard,
    );
    let v2 = add_vehicle_in_zone(
        p0_runner.state_mut(),
        P0,
        &smugglers_copter_face(),
        Zone::Graveyard,
    );
    let mut events = Vec::new();
    let wf = turns::auto_advance(p0_runner.state_mut(), &mut events);
    assert!(
        matches!(
            wf,
            WaitingFor::TriggerTargetSelection { player: P0, ref target_slots, .. }
                if target_slots.len() == 1
                    && target_slots[0].legal_targets.contains(&TargetRef::Object(v1))
                    && target_slots[0].legal_targets.contains(&TargetRef::Object(v2))
        ),
        "auto_advance must return TriggerTargetSelection for active player Greasefang, got {wf:?}"
    );
    assert_eq!(p0_runner.state().waiting_for, wf);
    assert_eq!(p0_runner.state().priority_player, P0);

    // --- Subcase B: Non-active player P1 (Sentinel of the Eternal Watch) ---
    let mut p1_scenario = GameScenario::new();
    p1_scenario.at_phase(Phase::BeginCombat);
    let sentinel = p1_scenario
        .add_creature_from_oracle(
            P1,
            "Sentinel of the Eternal Watch",
            4,
            6,
            SENTINEL_OF_THE_ETERNAL_WATCH_ORACLE,
        )
        .with_subtypes(vec!["Giant", "Soldier"])
        .id();
    let bear_1 = p1_scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bear_2 = p1_scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut p1_runner = p1_scenario.build();
    assert_eq!(p1_runner.state().active_player, P0);
    assert_eq!(p1_runner.state().priority_player, P0);

    let mut events_p1 = Vec::new();
    let wf_p1 = turns::auto_advance(p1_runner.state_mut(), &mut events_p1);
    match &wf_p1 {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(
                *player, P1,
                "Sentinel of the Eternal Watch's controller P1 must choose the target"
            );
            assert_eq!(target_slots.len(), 1);
            let legal = &target_slots[0].legal_targets;
            assert_eq!(legal.len(), 2, "only P0's two creatures are legal targets");
            assert!(legal.contains(&TargetRef::Object(bear_1)));
            assert!(legal.contains(&TargetRef::Object(bear_2)));
            assert!(!legal.contains(&TargetRef::Object(sentinel)));
        }
        other => panic!(
            "expected TriggerTargetSelection for non-active Sentinel controller P1, got {other:?}"
        ),
    }
    assert_eq!(p1_runner.state().waiting_for, wf_p1);
    assert_eq!(
        p1_runner.state().priority_player,
        P1,
        "sync_waiting_for must sync priority_player to non-active trigger controller P1"
    );

    // Complete target choice and resolve Sentinel's trigger.
    p1_runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear_2)),
        })
        .expect("P1 chooses bear_2 to tap");
    assert_eq!(p1_runner.state().stack.len(), 1);
    pass_both(&mut p1_runner);
    assert!(p1_runner.state().stack.is_empty());
    assert!(
        p1_runner.state().objects[&bear_2].tapped,
        "chosen creature bear_2 must be tapped"
    );
    assert!(
        !p1_runner.state().objects[&bear_1].tapped,
        "unchosen creature bear_1 must remain untapped"
    );

    // --- Hostile 3a: Sentinel with 0 legal targets on P0's battlefield ---
    let mut hostile_zero = GameScenario::new();
    hostile_zero.at_phase(Phase::BeginCombat);
    hostile_zero
        .add_creature_from_oracle(
            P1,
            "Sentinel of the Eternal Watch",
            4,
            6,
            SENTINEL_OF_THE_ETERNAL_WATCH_ORACLE,
        )
        .with_subtypes(vec!["Giant", "Soldier"]);
    let mut hostile_runner = hostile_zero.build();
    let mut hostile_events = Vec::new();
    let hostile_wf = turns::auto_advance(hostile_runner.state_mut(), &mut hostile_events);
    assert_eq!(hostile_wf, WaitingFor::Priority { player: P0 });
    assert_eq!(hostile_runner.state().priority_player, P0);
    assert!(hostile_runner.state().stack.is_empty());
}

/// Matrix Row 4 + Hostile 4a:
/// Transitioning `Upkeep -> Draw` via `PassPriority` executes the CR 504.1 draw
/// TBA and then pauses on `Razormane Masticore`'s draw-step
/// `TriggerTargetSelection`. An armed `WhenNextEvent(Drawn)` delayed trigger
/// must be preserved in `deferred_triggers` (not dropped when the action event
/// buffer is discarded) and resolve after target selection, while a future
/// `AtNextPhaseForPlayer { End }` delayed trigger stays unfired in
/// `delayed_triggers`.
#[test]
fn draw_step_targeted_trigger_preserves_tba_delayed_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    let masticore = scenario
        .add_creature_from_oracle(P0, "Razormane Masticore", 5, 5, RAZORMANE_MASTICORE_ORACLE)
        .with_subtypes(vec!["Masticore"])
        .id();
    let bear_1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bear_2 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Plains");

    let mut runner = scenario.build();
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    let p0_life_before = runner.state().players[P0.0 as usize].life;
    let p1_life_before = runner.state().players[P1.0 as usize].life;

    // Positive delayed trigger (controlled by P1) watching the CR 504.1 Draw-step TBA draw.
    // Because P0 controls Razormane Masticore and P1 controls the draw delayed trigger,
    // APNAP order dispatches Masticore first (pausing directly on TriggerTargetSelection)
    // and preserves P1's draw-TBA delayed trigger in `deferred_triggers`.
    let mut draw_delayed_ability = ResolvedAbility::new(
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 3 },
            player: TargetFilter::Controller,
        },
        Vec::new(),
        bear_1,
        P1,
    );
    draw_delayed_ability.trigger_source = Some(trigger_source_context_for_latch(
        runner.state(),
        runner.state().objects.get(&bear_1).unwrap(),
    ));
    let draw_delayed = DelayedTrigger::new(
        DelayedTriggerCondition::WhenNextEvent {
            trigger: Box::new(TriggerDefinition::new(TriggerMode::Drawn)),
            or_trigger: None,
            lifetime: DelayedTriggerLifetime::ThisTurn,
        },
        Box::new(draw_delayed_ability),
        P1,
        bear_1,
        true,
    );
    // Hostile 4a: future End-step delayed trigger must NOT fire during Upkeep -> Draw.
    let end_delayed = DelayedTrigger::new(
        DelayedTriggerCondition::AtNextPhaseForPlayer {
            phase: Phase::End,
            player: P0,
            gate: TurnGate::None,
            binding: DelayedTriggerPlayerBinding::Controller,
        },
        Box::new(ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 7 },
                player: TargetFilter::Controller,
            },
            Vec::new(),
            masticore,
            P0,
        )),
        P0,
        masticore,
        true,
    );
    runner.state_mut().delayed_triggers.push(draw_delayed);
    runner.state_mut().delayed_triggers.push(end_delayed);

    // Pass priority twice to transition Upkeep -> Draw.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before + 1,
        "reach-guard: CR 504.1 draw TBA must have drawn a card for P0"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "Razormane Masticore's draw-step trigger must pause on TriggerTargetSelection, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().deferred_triggers.len(),
        1,
        "WhenNextEvent(Drawn) delayed trigger must be preserved in deferred_triggers across the TriggerTargetSelection pause"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "Hostile 4a: only the future End-step delayed trigger must remain armed in delayed_triggers"
    );
    assert!(matches!(
        runner.state().delayed_triggers[0].condition,
        DelayedTriggerCondition::AtNextPhaseForPlayer {
            phase: Phase::End,
            player: P0,
            ..
        }
    ));

    // Answer Razormane Masticore's target selection -> both triggers should place and resolve.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear_1)),
        })
        .expect("choose bear_1 for Razormane Masticore");

    // Drive any ordering / optional choice / priority passes until Draw-step stack is empty.
    let mut safety = 0;
    while !runner.state().stack.is_empty()
        || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    {
        safety += 1;
        assert!(
            safety < 20,
            "stuck resolving draw-step triggers: {:?}",
            runner.state().waiting_for
        );
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order draw-step triggers");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Razormane Masticore 3-damage optional effect");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt during draw-step resolution: {other:?}"),
        }
    }

    assert_eq!(
        runner.state().objects[&bear_1].zone,
        Zone::Graveyard,
        "Razormane Masticore's 3 damage must destroy bear_1"
    );
    assert_eq!(
        runner.state().objects[&bear_2].zone,
        Zone::Battlefield,
        "unchosen bear_2 must remain on the battlefield"
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before + 3,
        "preserved WhenNextEvent(Drawn) delayed trigger must resolve and grant P1 +3 life"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        p0_life_before,
        "Hostile 4a: future End-step delayed trigger must NOT have fired during Upkeep -> Draw"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "Hostile 4a: future End-step delayed trigger must still be armed"
    );
}

/// Matrix Row 6 + Hostile 6a:
/// Loading decks with `The Wizardly Barge` (`Kindred Artifact — Wizard Vehicle`)
/// via `load_deck_into_state` (no `CardDatabase`) excludes `"Vehicle"` from
/// `state.all_creature_types` while retaining `"Wizard"`. Consequently,
/// `Universal Automaton` (Changeling) in P0's graveyard is NOT targetable as a
/// Vehicle by `Greasefang, Okiba Boss` (while `Parhelion II` IS).
#[test]
fn changeling_in_graveyard_is_not_targetable_as_vehicle_with_kindred_vehicle_in_deck() {
    let make_deck_state = |include_parhelion_in_deck: bool| {
        let mut main_deck = vec![
            DeckEntry {
                card: the_wizardly_barge_face(),
                count: 1,
            },
            DeckEntry {
                card: universal_automaton_face(),
                count: 1,
            },
            DeckEntry {
                card: greasefang_face(),
                count: 1,
            },
        ];
        if include_parhelion_in_deck {
            main_deck.push(DeckEntry {
                card: parhelion_ii_face(),
                count: 1,
            });
        }
        let payload = DeckPayload {
            booster_pack_pool: None,
            player: PlayerDeckPayload {
                main_deck,
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: universal_automaton_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            ai_decks: Vec::new(),
            ai_difficulties: Vec::new(),
        };
        let mut state = GameState::new_two_player(9134);
        load_deck_into_state(&mut state, &payload);
        state
    };

    // --- Positive + negative vocabulary & targeting with Parhelion II + Universal Automaton ---
    let mut state = make_deck_state(true);
    assert!(
        state.all_creature_types.iter().any(|t| t == "Wizard"),
        "reach-guard: Wizard from The Wizardly Barge must be in all_creature_types"
    );
    assert!(
        !state
            .all_creature_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("Vehicle")),
        "Vehicle from Kindred Artifact — Wizard Vehicle must be excluded from all_creature_types"
    );

    let find_p0 = |s: &GameState, name: &str| {
        s.objects
            .values()
            .find(|o| o.owner == P0 && o.name == name)
            .map(|o| o.id)
            .unwrap_or_else(|| panic!("missing P0 card {name}"))
    };
    let greasefang = find_p0(&state, "Greasefang, Okiba Boss");
    let automaton = find_p0(&state, "Universal Automaton");
    let parhelion = find_p0(&state, "Parhelion II");

    let mut setup_events = Vec::new();
    move_to_zone(&mut state, greasefang, Zone::Battlefield, &mut setup_events);
    move_to_zone(&mut state, automaton, Zone::Graveyard, &mut setup_events);
    move_to_zone(&mut state, parhelion, Zone::Graveyard, &mut setup_events);
    engine::game::layers::evaluate_layers(&mut state);

    let wizard_in_gy = TargetFilter::Typed(
        engine::types::ability::TypedFilter::creature()
            .subtype("Wizard".to_string())
            .properties(vec![engine::types::ability::FilterProp::InZone {
                zone: Zone::Graveyard,
            }]),
    );
    let vehicle_in_gy = TargetFilter::Typed(
        engine::types::ability::TypedFilter::new(engine::types::ability::TypeFilter::Subtype(
            "Vehicle".to_string(),
        ))
        .properties(vec![engine::types::ability::FilterProp::InZone {
            zone: Zone::Graveyard,
        }]),
    );
    let ctx = engine::game::filter::FilterContext::from_source(&state, greasefang);
    assert!(
        engine::game::filter::matches_target_filter(&state, automaton, &wizard_in_gy, &ctx),
        "reach-guard: Changeling Universal Automaton in graveyard must match Wizard via CR 702.73a"
    );
    assert!(
        !engine::game::filter::matches_target_filter(&state, automaton, &vehicle_in_gy, &ctx),
        "Universal Automaton in graveyard must NOT match Vehicle"
    );
    assert!(
        engine::game::filter::matches_target_filter(&state, parhelion, &vehicle_in_gy, &ctx),
        "reach-guard: Parhelion II in graveyard must match Vehicle"
    );

    state.phase = Phase::PreCombatMain;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    let mut runner = GameRunner::from_state(state);

    // PreCombatMain -> BeginCombat: only Parhelion II is a legal Vehicle target, so Greasefang
    // auto-selects it without offering Universal Automaton.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "with only Parhelion II as a legal Vehicle target, Greasefang must auto-target instead of prompting for Universal Automaton"
    );
    assert_eq!(runner.state().stack.len(), 1);

    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&parhelion].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&automaton].zone,
        Zone::Graveyard,
        "Universal Automaton must remain in P0's graveyard"
    );

    // --- Hostile 6a: NO real Vehicle in deck/graveyard — only The Wizardly Barge + Universal Automaton ---
    let mut hostile_state = make_deck_state(false);
    assert!(
        !hostile_state
            .all_creature_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("Vehicle")),
        "even without any pure non-creature Vehicle in the decks, Vehicle must be excluded"
    );
    assert!(hostile_state
        .all_creature_types
        .iter()
        .any(|t| t == "Wizard"));
    let h_greasefang = find_p0(&hostile_state, "Greasefang, Okiba Boss");
    let h_automaton = find_p0(&hostile_state, "Universal Automaton");
    let mut h_events = Vec::new();
    move_to_zone(
        &mut hostile_state,
        h_greasefang,
        Zone::Battlefield,
        &mut h_events,
    );
    move_to_zone(
        &mut hostile_state,
        h_automaton,
        Zone::Graveyard,
        &mut h_events,
    );
    hostile_state.phase = Phase::PreCombatMain;
    hostile_state.active_player = P0;
    hostile_state.priority_player = P0;
    hostile_state.waiting_for = WaitingFor::Priority { player: P0 };
    let mut hostile_runner = GameRunner::from_state(hostile_state);
    pass_both(&mut hostile_runner);
    assert_eq!(hostile_runner.state().phase, Phase::BeginCombat);
    assert!(
        hostile_runner.state().stack.is_empty(),
        "Greasefang must NOT target Universal Automaton in graveyard"
    );
    assert_eq!(
        hostile_runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        hostile_runner.state().objects[&h_automaton].zone,
        Zone::Graveyard
    );
}
