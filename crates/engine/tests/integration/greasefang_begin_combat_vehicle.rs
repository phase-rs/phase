//! Integration tests for issue #9134: Greasefang, Okiba Boss begin-combat
//! Vehicle reanimation, step-entry targeted trigger prompting, delayed trigger
//! preservation across trigger-construction pauses, and Kindred/Vehicle
//! Changeling vocabulary filtering.

use engine::database::card_db::CardDatabase;
use engine::database::synthesis::{merge_extracted_keywords, synthesize_all};
use engine::game::deck_loading::{load_deck_into_state, DeckEntry, DeckPayload, PlayerDeckPayload};
use engine::game::printed_cards::apply_card_face_to_object;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::turns;
use engine::game::zones::{create_object, move_to_zone};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{DelayedTriggerCondition, PtValue, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::attack_target::AttackTarget;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// Verbatim MTGJSON Oracle texts (AtomicCards.json)
const GREASEFANG_ORACLE: &str = "At the beginning of combat on your turn, return target Vehicle card from your graveyard to the battlefield. It gains haste. Return it to its owner's hand at the beginning of your next end step.";

const PARHELION_II_ORACLE: &str = "Flying, first strike, vigilance\nWhenever Parhelion II attacks, create two 4/4 white Angel creature tokens with flying and vigilance that are attacking.\nCrew 4 (Tap any number of creatures you control with total power 4 or more: This Vehicle becomes an artifact creature until end of turn.)";

const SMUGGLERS_COPTER_ORACLE: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";

const SENTINEL_OF_THE_ETERNAL_WATCH_ORACLE: &str = "Vigilance (Attacking doesn't cause this creature to tap.)\nAt the beginning of combat on each opponent's turn, tap target creature that player controls.";

const HALANA_AND_ALENA_ORACLE: &str = "Reach (This creature can block creatures with flying.)\nFirst strike (This creature deals combat damage before creatures without first strike.)\nAt the beginning of combat on your turn, put X +1/+1 counters on another target creature you control, where X is Halana and Alena's power. That creature gains haste until end of turn.";

const ANGELIC_CUB_ORACLE: &str = "Whenever this creature becomes the target of a spell or ability for the first time each turn, put a +1/+1 counter on it.\nAs long as this creature has three or more +1/+1 counters on it, it has flying.";

const THE_PANDORICA_ORACLE: &str = "You may choose not to untap The Pandorica during your untap step.\n{1}{W}, {T}: Untap another target nonland permanent, then it phases out. It can't phase in for as long as The Pandorica remains tapped. When The Pandorica becomes untapped or leaves the battlefield, that permanent phases in. Activate only as a sorcery.";

const HAG_OF_INNER_WEAKNESS_ORACLE: &str = "At the beginning of your upkeep, target creature an opponent controls gets -2/-1 until your next turn.";

const VIZKOPA_GUILDMAGE_ORACLE: &str = "{1}{W}{B}: Target creature gains lifelink until end of turn.\n{1}{W}{B}: Whenever you gain life this turn, each opponent loses that much life.";

const AJANIS_PRIDEMATE_ORACLE: &str =
    "Whenever you gain life, put a +1/+1 counter on this creature.";

const CHAPLAINS_BLESSING_ORACLE: &str = "You gain 5 life.";

const THE_WIZARDLY_BARGE_ORACLE: &str = "Other Wizards you control get +1/+1.\nWhenever the Wizardly Barge attacks, create a token that's a copy of a random tournament-legal Wizard creature. (I'd suggest looking them all up online and choosing one at random.)\nCrew 1";

const UNIVERSAL_AUTOMATON_ORACLE: &str = "Changeling (This card is every creature type.)";

const MURDER_ORACLE: &str = "Destroy target creature.";

const YURLOK_ORACLE: &str = "Vigilance\nA player losing unspent mana causes that player to lose that much life.\n{1}, {T}: Each player adds {B}{R}{G}.";

const INTERMEDIATE_CHIROGRAPHY_ORACLE: &str = "(Gain the next level as a sorcery to add its ability.)\nWhen this Class enters, create a 2/1 white and black Inkling creature token with flying.\n{1}{B}: Level 2\nWhenever you lose life for the first time each turn, put a +1/+1 counter on target creature you control.\n{2}{B}: Level 3\nAt the beginning of each end step, if a modified creature died under your control this turn, create a 2/1 white and black Inkling creature token with flying. (Equipment, Auras you control, and counters are modifications.)";

const HORIZON_STONE_ORACLE: &str =
    "If you would lose unspent mana, that mana becomes colorless instead.";

const OMNATH_LOCUS_OF_ALL_ORACLE: &str = "If you would lose unspent mana, that mana becomes black instead.\nAt the beginning of your first main phase, look at the top card of your library. You may reveal that card if it has three or more colored mana symbols in its mana cost. If you do, add three mana in any combination of its colors and put it into your hand. If you don't reveal it, put it into your hand.";

const SCROLL_THIEF_ORACLE: &str =
    "Whenever this creature deals combat damage to a player, draw a card.";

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
    merge_extracted_keywords(&mut keywords, parsed.extracted_keywords);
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
    assert_eq!(
        p1_runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a: active player P0 must receive priority after non-active Sentinel target selection finishes"
    );
    assert_eq!(p1_runner.state().priority_player, P0);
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

/// Integration coverage moved from `card_db::tests`: `CardDatabase::from_json_str`
/// builds `creature_type_vocabulary()` by excluding CR 205.3g-k / 205.3q fixed
/// non-creature subtypes (such as `Vehicle` and `Forest`) and observed
/// non-creature subtypes case-insensitively while preserving canonical casing.
#[test]
fn card_database_creature_type_vocabulary_excludes_canonical_noncreature_subtypes() {
    let faces = [
        build_real_face(
            "The Wizardly Barge",
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            },
            CardType {
                supertypes: vec![Supertype::Legendary],
                core_types: vec![CoreType::Kindred, CoreType::Artifact],
                subtypes: vec!["Wizard".to_string(), "Vehicle".to_string()],
            },
            Some((3, 3)),
            &["Crew"],
            THE_WIZARDLY_BARGE_ORACLE,
        ),
        build_real_face(
            "Dryad Arbor",
            ManaCost::NoCost,
            CardType {
                supertypes: Vec::new(),
                core_types: vec![CoreType::Land, CoreType::Creature],
                subtypes: vec!["Forest".to_string(), "Dryad".to_string()],
            },
            Some((1, 1)),
            &[],
            "",
        ),
        build_real_face(
            "Lowercase Vehicle Kindred",
            ManaCost::Cost {
                shards: Vec::new(),
                generic: 2,
            },
            CardType {
                supertypes: Vec::new(),
                core_types: vec![CoreType::Kindred, CoreType::Artifact],
                subtypes: vec!["vehicle".to_string(), "Pilot".to_string()],
            },
            None,
            &[],
            "",
        ),
        build_real_face(
            "Observed Noncreature",
            ManaCost::Cost {
                shards: Vec::new(),
                generic: 1,
            },
            CardType {
                supertypes: Vec::new(),
                core_types: vec![CoreType::Artifact],
                subtypes: vec!["CustomGadget".to_string()],
            },
            None,
            &[],
            "",
        ),
        build_real_face(
            "Mixed Observed Creature",
            ManaCost::Cost {
                shards: Vec::new(),
                generic: 2,
            },
            CardType {
                supertypes: Vec::new(),
                core_types: vec![CoreType::Artifact, CoreType::Creature],
                subtypes: vec!["customgadget".to_string(), "Rat".to_string()],
            },
            Some((2, 2)),
            &[],
            "",
        ),
    ];

    let mut entries = serde_json::Map::new();
    for face in faces {
        let key = face.name.to_lowercase();
        let value = serde_json::to_value(face).expect("CardFace serializes for CardDatabase");
        entries.insert(key, value);
    }
    let db = CardDatabase::from_json_str(&serde_json::Value::Object(entries).to_string())
        .expect("CardDatabase loads test faces");
    assert_eq!(
        db.creature_type_vocabulary(),
        &["Dryad", "Pilot", "Rat", "Wizard"]
    );
}

/// Production-path step-entry target-lock & CR 117.3a priority regression
/// (CR 117.3a + CR 603.3b + CR 603.3d):
/// Entering `BeginCombat` via `PassPriority` with **Halana and Alena, Partners**
/// and **Angelic Cub** on P0's side and **Sentinel of the Eternal Watch** on P1's
/// side puts Halana and Alena's trigger on the stack first (auto-targeting the
/// sole other P0 creature, Angelic Cub, emitting `BecomesTarget`), then pauses on
/// `WaitingFor::TriggerTargetSelection` for P1's Sentinel (two legal targets on
/// P0).
///
/// While Sentinel's target selection is open, Angelic Cub's `BecomesTarget`
/// ordinary trigger must park in `deferred_triggers` instead of pushing onto the
/// stack mid-construction. Once P1 chooses Halana and Alena, Sentinel's trigger is
/// placed above Halana and Alena, and Angelic Cub's parked trigger drains ABOVE
/// both placed triggers before normal priority, resolving once.
#[test]
fn begin_combat_halana_targets_angelic_cub_while_sentinel_pauses_and_resolves_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let halana = scenario
        .add_creature_from_oracle(
            P0,
            "Halana and Alena, Partners",
            2,
            3,
            HALANA_AND_ALENA_ORACLE,
        )
        .with_subtypes(vec!["Human", "Ranger"])
        .id();
    let cub = scenario
        .add_creature_from_oracle(P0, "Angelic Cub", 1, 1, ANGELIC_CUB_ORACLE)
        .with_subtypes(vec!["Cat", "Angel"])
        .id();
    let sentinel = scenario
        .add_creature_from_oracle(
            P1,
            "Sentinel of the Eternal Watch",
            4,
            6,
            SENTINEL_OF_THE_ETERNAL_WATCH_ORACLE,
        )
        .with_subtypes(vec!["Giant", "Soldier"])
        .id();

    let mut runner = scenario.build();

    // Advance PreCombatMain -> BeginCombat through production PassPriority.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);

    // Sentinel has 2 legal targets on P0 (Halana and Alena, Angelic Cub) -> pauses.
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P1);
            assert_eq!(target_slots.len(), 1);
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(halana)));
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(cub)));
        }
        other => panic!("expected Sentinel TriggerTargetSelection for P1, got {other:?}"),
    }

    // Target-lock parking invariant during pause: the stack holds Halana and Alena's placed
    // trigger plus Sentinel's in-construction trigger entry (2 entries); Angelic
    // Cub's BecomesTarget trigger is parked in deferred_triggers rather than
    // pushed onto the stack mid-construction above Sentinel's pending entry.
    assert_eq!(
        runner.state().stack.len(),
        2,
        "stack must hold only Halana and Alena plus Sentinel's in-construction entry while Sentinel awaits target selection"
    );
    assert_eq!(runner.state().stack[0].source_id, halana);
    assert_eq!(runner.state().stack[1].source_id, sentinel);
    assert_eq!(
        runner.state().deferred_triggers.len(),
        1,
        "Angelic Cub's BecomesTarget trigger must be parked in deferred_triggers while Sentinel pauses"
    );
    assert_eq!(runner.state().deferred_triggers[0].pending.source_id, cub);

    // P1 chooses Halana and Alena as Sentinel's target.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(halana)),
        })
        .expect("P1 chooses Halana and Alena for Sentinel");

    // CR 603.3b: Sentinel's trigger is placed above Halana and Alena, and Angelic
    // Cub's parked trigger drains ABOVE both placed abilities before normal priority.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "normal priority resumes for active player P0 after all triggers are placed"
    );
    assert!(
        runner.state().deferred_triggers.is_empty(),
        "Angelic Cub's parked trigger must have drained onto the stack"
    );
    assert_eq!(
        runner.state().stack.len(),
        3,
        "stack must hold [Halana, Sentinel, Angelic Cub] bottom-to-top"
    );
    assert_eq!(runner.state().stack[0].source_id, halana);
    assert_eq!(runner.state().stack[1].source_id, sentinel);
    assert_eq!(runner.state().stack[2].source_id, cub);

    // 1. Angelic Cub's trigger resolves once: +1/+1 counter (1 total).
    pass_both(&mut runner);
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(
        runner.state().objects[&cub]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "Angelic Cub must observe one targeting event and resolve once for 1 +1/+1 counter"
    );

    // 2. Sentinel's trigger resolves: taps Halana and Alena.
    pass_both(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(
        runner.state().objects[&halana].tapped,
        "Sentinel's trigger must tap Halana and Alena"
    );

    // 3. Halana and Alena's trigger resolves: puts 2 +1/+1 counters on Angelic Cub (3 total).
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&cub]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        3,
        "Angelic Cub must finish with 1 (own trigger) + 2 (Halana and Alena) = 3 +1/+1 counters"
    );
    assert!(
        runner.state().objects[&cub].has_keyword(&Keyword::Flying),
        "with 3 +1/+1 counters, Angelic Cub's static ability grants flying"
    );
}

/// Drive a `GameRunner` forward through priority passes and empty attacker
/// declarations until `WaitingFor::UntapChoice` is reached for `expected_player`.
fn advance_to_untap_choice(runner: &mut GameRunner, expected_player: PlayerId) {
    for _ in 0..80 {
        match runner.state().waiting_for.clone() {
            WaitingFor::UntapChoice { player, .. } if player == expected_player => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while advancing to next untap choice");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: Vec::new(),
                        bands: Vec::new(),
                    })
                    .expect("declare no attackers while advancing to next untap choice");
            }
            other => panic!("unexpected waiting state while advancing to UntapChoice: {other:?}"),
        }
    }
    panic!("did not reach UntapChoice for {expected_player:?} within step budget");
}

/// Production-path delayed-trigger + step-entry target-selection regression
/// (CR 502.3 + CR 502.4 + CR 503.1a + CR 603.3b + CR 603.7a):
/// **The Pandorica** legally creates a persistent `WhenNextEvent(Untaps | LeavesBattlefield)`
/// delayed trigger when activated to phase out P1's **Grizzly Bears**.
///
/// On P0's next Untap step, choosing `untap: true` untaps The Pandorica (its
/// delayed trigger is held with the Untap TBA batch by `hold_turn_based_action_triggers`,
/// CR 502.4) and advances into Upkeep, where **Hag of Inner Weakness** also
/// triggers. Both P0 triggers enter one CR 603.3b `OrderTriggers` batch:
/// - **Order A (Hag first, Pandorica second)**: Hag pauses on
///   `TriggerTargetSelection` (leaving Pandorica's delayed trigger parked in
///   `deferred_triggers`), and after P0 picks Hill Giant, Pandorica's delayed
///   trigger drains onto the stack above Hag and resolves once to phase Grizzly
///   Bears back in.
/// - **Order B (Pandorica first, Hag second)**: Pandorica's delayed trigger is
///   placed on the stack first, Hag then pauses on `TriggerTargetSelection`, and
///   both resolve once (Hag debuffs Hill Giant; Pandorica phases Grizzly Bears
///   back in).
#[test]
fn untap_pandorica_delayed_trigger_joins_upkeep_batch_across_target_pause_and_resolves_once() {
    for hag_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let pandorica = scenario
            .add_artifact_from_oracle(P0, "The Pandorica", THE_PANDORICA_ORACLE)
            .id();
        let hag = scenario
            .add_creature_from_oracle(
                P0,
                "Hag of Inner Weakness",
                2,
                2,
                HAG_OF_INNER_WEAKNESS_ORACLE,
            )
            .with_subtypes(vec!["Hag", "Warlock"])
            .id();
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::White, pandorica, false, Vec::new()),
                ManaUnit::new(ManaType::White, pandorica, false, Vec::new()),
            ],
        );
        let phased_bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let hill_giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        let runeclaw = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
        for _ in 0..4 {
            scenario.add_card_to_library_top(P0, "Plains");
            scenario.add_card_to_library_top(P1, "Forest");
        }

        let mut runner = scenario.build();

        // Turn 1 PreCombatMain: activate The Pandorica targeting P1's Grizzly Bears.
        runner
            .act(GameAction::ActivateAbility {
                source_id: pandorica,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate The Pandorica");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(phased_bear)),
            })
            .expect("choose Grizzly Bears for The Pandorica");
        pass_both(&mut runner);

        // CR 603.7a: Grizzly Bears is phased out and The Pandorica legally created 1 delayed trigger.
        assert!(runner.state().objects[&phased_bear].is_phased_out());
        assert!(runner.state().objects[&pandorica].tapped);
        assert_eq!(runner.state().delayed_triggers.len(), 1);

        // Advance through Turn 1 (P0) and Turn 2 (P1) to Turn 3 Untap for P0.
        advance_to_untap_choice(&mut runner, P0);
        assert!(
            runner.state().objects[&phased_bear].is_phased_out(),
            "Grizzly Bears must remain phased out while The Pandorica stays tapped across P1's turn"
        );

        // Untap The Pandorica -> Untap TBA collects The Pandorica's delayed trigger into
        // the step-entry batch, which combines with Hag of Inner Weakness at Upkeep (CR 502.4 + CR 603.3b).
        runner
            .act(GameAction::ChooseUntap {
                object_id: pandorica,
                untap: true,
            })
            .expect("choose to untap The Pandorica");
        assert_eq!(runner.state().phase, Phase::Upkeep);
        assert!(!runner.state().objects[&pandorica].tapped);
        assert!(
            runner.state().delayed_triggers.is_empty(),
            "one-shot WhenNextEvent(Untaps) watcher must be consumed once"
        );

        let WaitingFor::OrderTriggers {
            player,
            ref triggers,
        } = runner.state().waiting_for
        else {
            panic!(
                "expected OrderTriggers for Hag + The Pandorica, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0);
        assert_eq!(triggers.len(), 2);
        let hag_idx = triggers
            .iter()
            .position(|t| t.source_id == hag)
            .expect("Hag of Inner Weakness in OrderTriggers");
        let pandorica_idx = triggers
            .iter()
            .position(|t| t.source_id == pandorica)
            .expect("The Pandorica in OrderTriggers");

        let order = if hag_first {
            vec![hag_idx, pandorica_idx]
        } else {
            vec![pandorica_idx, hag_idx]
        };
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order Upkeep triggers");

        // Hag of Inner Weakness has 2 legal opponent targets -> TriggerTargetSelection.
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { player: P0, .. }
            ),
            "expected Hag TriggerTargetSelection for P0, got {:?}",
            runner.state().waiting_for
        );
        if hag_first {
            // Pandorica's delayed trigger is parked in deferred_triggers behind Hag's target prompt.
            assert_eq!(runner.state().deferred_triggers.len(), 1);
            assert_eq!(
                runner.state().deferred_triggers[0].pending.source_id,
                pandorica
            );
        } else {
            // Pandorica's delayed trigger is already placed on the stack beneath Hag's in-construction entry.
            assert!(runner.state().deferred_triggers.is_empty());
            assert_eq!(runner.state().stack[0].source_id, pandorica);
        }

        // Choose Hill Giant for Hag -> both triggers sit on the stack in the chosen order.
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(hill_giant)),
            })
            .expect("choose Hill Giant for Hag of Inner Weakness");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        assert!(runner.state().deferred_triggers.is_empty());
        assert_eq!(runner.state().stack.len(), 2);
        if hag_first {
            assert_eq!(runner.state().stack[0].source_id, hag);
            assert_eq!(runner.state().stack[1].source_id, pandorica);
        } else {
            assert_eq!(runner.state().stack[0].source_id, pandorica);
            assert_eq!(runner.state().stack[1].source_id, hag);
        }

        // Resolve both triggers cleanly.
        pass_both(&mut runner);
        pass_both(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(
            !runner.state().objects[&phased_bear].is_phased_out(),
            "The Pandorica's delayed trigger must resolve once and phase Grizzly Bears back in"
        );
        assert_eq!(runner.state().objects[&hill_giant].power, Some(1));
        assert_eq!(runner.state().objects[&hill_giant].toughness, Some(2));
        assert_eq!(runner.state().objects[&runeclaw].power, Some(2));
    }
}

/// Production-path persistent delayed-trigger ordering regression (CR 603.2c + CR 603.3b + CR 603.7):
/// **Vizkopa Guildmage**'s second ability legally creates a persistent
/// `WheneverEvent(LifeGained)` delayed trigger. Casting **Chaplain's Blessing**
/// while controlling **Ajani's Pridemate** triggers both Ajani's Pridemate
/// (ordinary) and Vizkopa Guildmage (delayed) in the same `place_priority_batch`
/// pass, which pauses on `WaitingFor::OrderTriggers` (`pending_trigger_order.is_some()`).
///
/// While `OrderTriggers` is open, Vizkopa Guildmage's persistent watcher must
/// NOT be double-collected into `deferred_triggers`. After ordering
/// and resolving both triggers, P1 loses 5 life (not 10) and Ajani's Pridemate
/// gains 1 +1/+1 counter.
#[test]
fn place_priority_batch_order_pause_does_not_double_collect_persistent_delayed_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let guildmage = scenario
        .add_creature_from_oracle(P0, "Vizkopa Guildmage", 2, 2, VIZKOPA_GUILDMAGE_ORACLE)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let pridemate = scenario
        .add_creature_from_oracle(P0, "Ajani's Pridemate", 2, 2, AJANIS_PRIDEMATE_ORACLE)
        .with_subtypes(vec!["Cat", "Soldier"])
        .id();
    let blessing = scenario
        .add_spell_to_hand_from_oracle(P0, "Chaplain's Blessing", false, CHAPLAINS_BLESSING_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        })
        .id();
    // {1}{W}{B} for Vizkopa Guildmage's 2nd ability + {W} for Chaplain's Blessing.
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::White, guildmage, false, Vec::new()),
            ManaUnit::new(ManaType::White, guildmage, false, Vec::new()),
            ManaUnit::new(ManaType::Black, guildmage, false, Vec::new()),
            ManaUnit::new(ManaType::White, guildmage, false, Vec::new()),
        ],
    );

    let mut runner = scenario.build();
    let p0_life_before = runner.state().players[P0.0 as usize].life;
    let p1_life_before = runner.state().players[P1.0 as usize].life;

    // Activate Vizkopa Guildmage's second ability ({1}{W}{B}: Whenever you gain life...).
    runner
        .act(GameAction::ActivateAbility {
            source_id: guildmage,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Vizkopa Guildmage's delayed life-gain trigger");
    pass_both(&mut runner);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "Vizkopa Guildmage must legally create one persistent WheneverEvent(LifeGained) watcher"
    );

    // Cast and resolve Chaplain's Blessing (P0 gains 5 life).
    let blessing_card_id = runner.state().objects[&blessing].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: blessing,
            card_id: blessing_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Chaplain's Blessing");
    pass_both(&mut runner);

    // Both Ajani's Pridemate and Vizkopa Guildmage's delayed trigger fired from the
    // same LifeGained event -> place_priority_batch pauses on OrderTriggers.
    let WaitingFor::OrderTriggers {
        player,
        ref triggers,
    } = runner.state().waiting_for
    else {
        panic!(
            "expected OrderTriggers for Pridemate + Vizkopa Guildmage, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(triggers.len(), 2);

    // Single-collection invariant: the already-scanned LifeGained event must NOT
    // be re-collected into deferred_triggers while OrderTriggers is open.
    assert!(
        runner.state().deferred_triggers.is_empty(),
        "Vizkopa Guildmage's persistent watcher must NOT be double-collected into deferred_triggers"
    );

    // Order and resolve both triggers.
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("order life-gain triggers");
    assert_eq!(
        runner.state().stack.len(),
        2,
        "exactly 2 triggers (Pridemate + single Vizkopa delayed trigger) must be on the stack"
    );
    pass_both(&mut runner);
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());

    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        p0_life_before + 5
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before - 5,
        "Vizkopa Guildmage's delayed trigger must resolve exactly once for 5 life loss (not 10)"
    );
    assert_eq!(
        runner.state().objects[&pridemate]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "Ajani's Pridemate must get 1 +1/+1 counter"
    );
}

fn yurlok_face() -> CardFace {
    build_real_face(
        "Yurlok of Scorch Thrash",
        ManaCost::Cost {
            shards: vec![
                ManaCostShard::Black,
                ManaCostShard::Red,
                ManaCostShard::Green,
            ],
            generic: 1,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Lizard".to_string(), "Shaman".to_string()],
        },
        Some((4, 4)),
        &["Vigilance"],
        YURLOK_ORACLE,
    )
}

fn intermediate_chirography_face() -> CardFace {
    build_real_face(
        "Intermediate Chirography",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 1,
        },
        CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Class".to_string()],
        },
        None,
        &[],
        INTERMEDIATE_CHIROGRAPHY_ORACLE,
    )
}

fn horizon_stone_face() -> CardFace {
    build_real_face(
        "Horizon Stone",
        ManaCost::Cost {
            shards: vec![],
            generic: 5,
        },
        CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Artifact],
            subtypes: vec![],
        },
        None,
        &[],
        HORIZON_STONE_ORACLE,
    )
}

fn omnath_locus_of_all_face() -> CardFace {
    build_real_face(
        "Omnath, Locus of All",
        ManaCost::Cost {
            shards: vec![
                ManaCostShard::White,
                ManaCostShard::Blue,
                ManaCostShard::PhyrexianBlack,
                ManaCostShard::Red,
                ManaCostShard::Green,
            ],
            generic: 0,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Phyrexian".to_string(), "Elemental".to_string()],
        },
        Some((4, 4)),
        &[],
        OMNATH_LOCUS_OF_ALL_ORACLE,
    )
}

fn add_face_object(
    state: &mut GameState,
    owner: PlayerId,
    zone: Zone,
    face: &CardFace,
) -> ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, face.name.clone(), zone);
    apply_card_face_to_object(state.objects.get_mut(&obj_id).unwrap(), face);
    obj_id
}

fn tap_land_for_mana(runner: &mut GameRunner, player: PlayerId, land: ObjectId) {
    let action = engine::game::mana_sources::activatable_mana_actions_for_player(
        runner.state(),
        player,
    )
    .into_iter()
    .find(|action| matches!(action, GameAction::TapLandForMana { selection } if selection.source.object_id == land))
    .unwrap_or_else(|| panic!("expected TapLandForMana action for {land:?}"));
    runner.act(action).expect("tap land for mana");
}

fn setup_yurlok_chirography_board(
    with_sentinel: bool,
    with_p1_mana_replacements: bool,
) -> (
    GameRunner,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    Option<ObjectId>,
    Option<ObjectId>,
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let swamp1 = scenario.add_basic_land(P0, ManaColor::Black);
    let swamp2 = scenario.add_basic_land(P0, ManaColor::Black);
    let swamp3 = scenario.add_basic_land(P0, ManaColor::Black);
    let swamp4 = scenario.add_basic_land(P0, ManaColor::Black);
    let extra_forest = scenario.add_basic_land(P0, ManaColor::Green);
    let p1_plains =
        with_p1_mana_replacements.then(|| scenario.add_basic_land(P1, ManaColor::White));
    let sentinel = with_sentinel.then(|| {
        scenario
            .add_creature_from_oracle(
                P1,
                "Sentinel of the Eternal Watch",
                4,
                6,
                SENTINEL_OF_THE_ETERNAL_WATCH_ORACLE,
            )
            .with_subtypes(vec!["Giant", "Soldier"])
            .id()
    });
    let mut runner = scenario.build();
    let yurlok = add_face_object(runner.state_mut(), P0, Zone::Battlefield, &yurlok_face());
    let chirography = add_face_object(
        runner.state_mut(),
        P0,
        Zone::Hand,
        &intermediate_chirography_face(),
    );
    if with_p1_mana_replacements {
        add_face_object(
            runner.state_mut(),
            P1,
            Zone::Battlefield,
            &horizon_stone_face(),
        );
        add_face_object(
            runner.state_mut(),
            P1,
            Zone::Battlefield,
            &omnath_locus_of_all_face(),
        );
    }

    // Tap two Swamps explicitly so auto-pay does not invoke Yurlok's {1},{T} mana ability.
    tap_land_for_mana(&mut runner, P0, swamp1);
    tap_land_for_mana(&mut runner, P0, swamp2);
    // Cast Intermediate Chirography and resolve it + its ETB Inkling token trigger.
    let card_id = runner.state().objects[&chirography].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: chirography,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Intermediate Chirography");
    pass_both(&mut runner);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Intermediate Chirography ETB token trigger should be on the stack"
    );
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());

    let inkling =
        runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|id| {
                runner.state().objects.get(id).is_some_and(|obj| {
                    obj.controller == P0 && obj.is_token && obj.name == "Inkling"
                })
            })
            .expect("Intermediate Chirography ETB must create a 2/1 Inkling token");

    // Tap the other two Swamps and level Intermediate Chirography to Level 2.
    tap_land_for_mana(&mut runner, P0, swamp3);
    tap_land_for_mana(&mut runner, P0, swamp4);
    runner
        .act(GameAction::ActivateAbility {
            source_id: chirography,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Intermediate Chirography Level 2");
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&chirography].class_level,
        Some(2),
        "Intermediate Chirography must be level 2"
    );
    assert_eq!(runner.state().players[P0.0 as usize].mana_pool.total(), 0);

    (
        runner,
        yurlok,
        chirography,
        inkling,
        extra_forest,
        sentinel,
        p1_plains,
    )
}

/// Regression for PR #12110 review F1 (CR 500.5 + CR 603.3b + CR 603.3d + CR 117.3a):
/// When P0 loses life from Yurlok of Scorch Thrash as the precombat main phase
/// ends with unspent mana, Intermediate Chirography's life-loss trigger must be
/// collected and claimed at the phase-transition boundary so it joins BeginCombat's
/// first CR 603.3b APNAP batch ahead of P1's Sentinel of the Eternal Watch —
/// prompting P0 for the Class target first, then P1 for Sentinel's target, then
/// returning priority to P0, with each effect resolving once on its chosen target.
#[test]
fn yurlok_pre_entry_mana_loss_joins_begin_combat_apnap_batch_before_sentinel() {
    let (mut runner, yurlok, chirography, inkling, extra_forest, sentinel, _) =
        setup_yurlok_chirography_board(true, false);
    let sentinel = sentinel.unwrap();

    // Tap the remaining Forest in PreCombatMain and leave {G} unspent.
    let p0_life_before = runner.state().players[P0.0 as usize].life;
    tap_land_for_mana(&mut runner, P0, extra_forest);
    assert_eq!(runner.state().players[P0.0 as usize].mana_pool.total(), 1);

    // Both players pass priority with an empty stack -> PreCombatMain ends,
    // Yurlok causes P0 to lose 1 life, and BeginCombat begins.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    let transition = runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        p0_life_before - 1,
        "Yurlok must cause P0 to lose 1 life as unspent mana empties"
    );
    assert!(
        transition.events.iter().any(|event| matches!(
            event,
            GameEvent::LifeChanged {
                player_id,
                amount: -1,
                ..
            } if *player_id == P0
        )),
        "transition events must observe P0's 1 life loss, got {:?}",
        transition.events
    );

    // CR 603.3b (APNAP): P0's Intermediate Chirography trigger goes on the stack
    // FIRST and prompts P0 for its target (NOT P1's Sentinel).
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(
                *player, P0,
                "APNAP requires active player P0 to choose Intermediate Chirography's target first"
            );
            assert_eq!(target_slots.len(), 1);
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(yurlok)));
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(inkling)));
        }
        other => {
            panic!("expected P0 TriggerTargetSelection for Intermediate Chirography, got {other:?}")
        }
    }
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography),
        "first target prompt must be backed by Intermediate Chirography"
    );

    // P0 targets the Inkling with Intermediate Chirography's +1/+1 counter trigger.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P0 chooses Inkling for Intermediate Chirography");

    // CR 603.3b (APNAP): P1's Sentinel of the Eternal Watch trigger prompts SECOND.
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(
                *player, P1,
                "non-active player P1 must choose Sentinel's target second"
            );
            assert_eq!(target_slots.len(), 1);
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(yurlok)));
            assert!(target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(inkling)));
        }
        other => panic!("expected P1 TriggerTargetSelection for Sentinel, got {other:?}"),
    }
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(sentinel),
        "second target prompt must be backed by Sentinel of the Eternal Watch"
    );

    // P1 targets Yurlok with Sentinel's tap trigger.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(yurlok)),
        })
        .expect("P1 chooses Yurlok for Sentinel");

    // CR 117.3a: Priority returns to active player P0 with both triggers on the stack
    // ([Intermediate Chirography, Sentinel] bottom-to-top).
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "priority must return to active player P0 after both target choices"
    );
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().stack[0].source_id, chirography);
    assert_eq!(runner.state().stack[1].source_id, sentinel);

    // Resolve Sentinel (top): taps Yurlok; Inkling stays untapped.
    pass_both(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&yurlok].tapped);
    assert!(!runner.state().objects[&inkling].tapped);

    // Resolve Intermediate Chirography: puts exactly one +1/+1 counter on Inkling.
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "Inkling must receive exactly one +1/+1 counter"
    );
    assert_eq!(
        runner.state().objects[&yurlok]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        0,
        "Yurlok must not receive a +1/+1 counter"
    );
}

/// Sibling path (CR 500.5 + CR 616.1 + CR 603.3b): When a phase-transition mana
/// drain pauses mid-drain on another player's CR 616.1 unspent-mana replacement
/// choice (Horizon Stone + Omnath, Locus of All), P0's pre-pause Yurlok life-loss
/// trigger is preserved across the pause and still joins BeginCombat's first APNAP
/// batch ahead of P1's Sentinel of the Eternal Watch.
#[test]
fn yurlok_pre_entry_mana_loss_survives_paused_mana_replacement_into_begin_combat_apnap_batch() {
    let (mut runner, yurlok, chirography, inkling, extra_forest, sentinel, p1_plains) =
        setup_yurlok_chirography_board(true, true);
    let sentinel = sentinel.unwrap();

    let p0_life_before = runner.state().players[P0.0 as usize].life;
    tap_land_for_mana(&mut runner, P0, extra_forest);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    tap_land_for_mana(&mut runner, P1, p1_plains.unwrap());
    runner.act(GameAction::PassPriority).expect("P1 passes");

    // P0 already lost 1 life to Yurlok, and P1 pauses on Horizon Stone vs Omnath.
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        p0_life_before - 1
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P1
        ),
        "expected P1 ReplacementChoice for Horizon Stone vs Omnath, got {:?}",
        runner.state().waiting_for
    );

    // P1 answers the replacement choice -> BeginCombat finishes entering and
    // places P0's preserved Class trigger ahead of P1's Sentinel.
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P1 orders unspent-mana replacement");

    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P0
        ),
        "expected P0 TriggerTargetSelection for Intermediate Chirography after resumed drain, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P0 chooses Inkling");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P1
        ),
        "expected P1 TriggerTargetSelection for Sentinel second, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(sentinel)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(yurlok)),
        })
        .expect("P1 chooses Yurlok");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    pass_both(&mut runner);
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().objects[&yurlok].tapped);
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1
    );
}

fn scroll_thief_face() -> CardFace {
    build_real_face(
        "Scroll Thief",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        },
        CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Merfolk".to_string(), "Rogue".to_string()],
        },
        Some((1, 3)),
        &[],
        SCROLL_THIEF_ORACLE,
    )
}

/// Sibling path (CR 500.5 + CR 508.1 + CR 603.3b): When Yurlok empties unspent
/// mana leaving BeginCombat into DeclareAttackers (a step whose first priority
/// batch is assembled by declaration settlement rather than `process_phase_triggers`),
/// Intermediate Chirography waits behind DeclareAttackers and joins P0's attack
/// trigger (Smuggler's Copter) in ONE CR 603.3b `OrderTriggers` batch.
#[test]
fn yurlok_pre_entry_mana_loss_joins_declare_attackers_batch() {
    let (mut runner, _yurlok, chirography, inkling, extra_forest, _, _) =
        setup_yurlok_chirography_board(false, false);

    // Stage Smuggler's Copter (controlled since turn 0) and a card in P0's library.
    let copter = add_face_object(
        runner.state_mut(),
        P0,
        Zone::Battlefield,
        &smugglers_copter_face(),
    );
    runner
        .state_mut()
        .objects
        .get_mut(&copter)
        .unwrap()
        .entered_battlefield_turn = Some(0);
    let _lib = create_object(
        runner.state_mut(),
        CardId(9901),
        P0,
        "Forest".to_string(),
        Zone::Library,
    );

    // Enter BeginCombat with empty mana pools, crew Smuggler's Copter with Inkling,
    // float {G}, and pass into DeclareAttackers.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![],
        })
        .expect("open CrewVehicle selection");
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![inkling],
        })
        .expect("crew Smuggler's Copter with Inkling");
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());

    let p0_life_before = runner.state().players[P0.0 as usize].life;
    tap_land_for_mana(&mut runner, P0, extra_forest);
    pass_both(&mut runner);

    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        p0_life_before - 1
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "CR 508.1: DeclareAttackers turn-based action precedes trigger placement, got {:?}",
        runner.state().waiting_for
    );

    // Attack P1 with Smuggler's Copter -> Intermediate Chirography (held from
    // BeginCombat -> DeclareAttackers mana drain) and Smuggler's Copter's attack
    // trigger join ONE CR 603.3b ordering batch for P0.
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(copter, engine::game::combat::AttackTarget::Player(P1))],
            bands: Vec::new(),
        })
        .expect("attack with Smuggler's Copter");
    let WaitingFor::OrderTriggers {
        player,
        ref triggers,
    } = runner.state().waiting_for
    else {
        panic!(
            "CR 603.3b: expected OrderTriggers combining Intermediate Chirography and Smuggler's Copter in one batch, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(
        triggers.len(),
        2,
        "held mana-drain trigger and attack trigger must be ordered in one batch"
    );

    // Order the triggers -> Intermediate Chirography prompts P0 for its target.
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("order DeclareAttackers batch");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P0
        ),
        "expected P0 TriggerTargetSelection for Intermediate Chirography, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P0 chooses Inkling");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().stack.len(), 2);

    // Resolve both triggers (decline Smuggler's Copter optional loot if prompted).
    for _ in 0..10 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline optional loot");
            }
            other => {
                panic!("unexpected waiting state while resolving DeclareAttackers batch: {other:?}")
            }
        }
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1
    );
}

/// Sibling path (CR 500.5 + CR 510.2 + CR 603.3b): When Yurlok empties unspent
/// mana leaving DeclareBlockers into CombatDamage (a step whose first priority
/// batch is assembled by `combat_damage::process_combat_damage_triggers`),
/// Intermediate Chirography joins P0's combat-damage trigger (Scroll Thief) in
/// ONE CR 603.3b `OrderTriggers` batch.
#[test]
fn yurlok_pre_entry_mana_loss_joins_combat_damage_batch() {
    let (mut runner, _yurlok, chirography, inkling, extra_forest, _, _) =
        setup_yurlok_chirography_board(false, false);

    let thief = add_face_object(
        runner.state_mut(),
        P0,
        Zone::Battlefield,
        &scroll_thief_face(),
    );
    runner
        .state_mut()
        .objects
        .get_mut(&thief)
        .unwrap()
        .entered_battlefield_turn = Some(0);
    let _lib = create_object(
        runner.state_mut(),
        CardId(9902),
        P0,
        "Forest".to_string(),
        Zone::Library,
    );

    // PreCombatMain -> BeginCombat -> DeclareAttackers (no unspent mana yet).
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);

    // Attack unblocked with Scroll Thief -> DeclareBlockers.
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(thief, engine::game::combat::AttackTarget::Player(P1))],
            bands: Vec::new(),
        })
        .expect("attack with Scroll Thief");
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner
            .act(GameAction::DeclareBlockers {
                assignments: Vec::new(),
            })
            .expect("P1 declares no blockers");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    // Float {G} in DeclareBlockers and pass into CombatDamage.
    let p0_life_before = runner.state().players[P0.0 as usize].life;
    let p0_hand_before = runner.state().players[P0.0 as usize].hand.len();
    tap_land_for_mana(&mut runner, P0, extra_forest);
    pass_both(&mut runner);

    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        p0_life_before - 1
    );

    // CR 603.3b: Intermediate Chirography (held from DeclareBlockers -> CombatDamage
    // mana drain) and Scroll Thief's combat-damage trigger join ONE ordering batch.
    let WaitingFor::OrderTriggers {
        player,
        ref triggers,
    } = runner.state().waiting_for
    else {
        panic!(
            "CR 603.3b: expected OrderTriggers combining Intermediate Chirography and Scroll Thief in one batch, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(
        triggers.len(),
        2,
        "held mana-drain trigger and combat-damage trigger must be ordered in one batch"
    );

    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("order CombatDamage batch");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P0
        ),
        "expected P0 TriggerTargetSelection for Intermediate Chirography, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P0 chooses Inkling");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().stack.len(), 2);

    pass_both(&mut runner);
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        p0_hand_before + 1,
        "Scroll Thief must draw 1 card"
    );
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "Intermediate Chirography must put exactly 1 +1/+1 counter on Inkling"
    );
}

/// Advance from the current priority window through turns until `target_player`
/// holds priority in `Phase::PreCombatMain` on their own turn (submitting empty
/// attacker declarations whenever prompted).
fn advance_to_precombat_main(runner: &mut GameRunner, target_player: PlayerId) {
    let start_turn = runner.state().turn_number;
    for _ in 0..80 {
        if runner.state().active_player == target_player
            && runner.state().phase == Phase::PreCombatMain
            && runner.state().turn_number > start_turn
            && runner.state().waiting_for
                == (WaitingFor::Priority {
                    player: target_player,
                })
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: Vec::new(),
                        bands: Vec::new(),
                    })
                    .expect("declare no attackers");
            }
            other => panic!("unexpected prompt while advancing to PreCombatMain: {other:?}"),
        }
    }
    panic!("failed to reach {target_player:?}'s PreCombatMain");
}

/// Build a two-player game at P0's `PreCombatMain` where P0 controls an
/// attack-ready `Scroll Thief` and P1 (the non-active defending player)
/// controls `Yurlok of Scorch Thrash`, a Level-2 `Intermediate Chirography`
/// (cast and leveled through public actions on P1's own turn), the `Inkling`
/// token its ETB created, and an untapped basic Forest ready to float mana.
fn setup_p1_yurlok_chirography_on_p0_turn() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId)
{
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p1_swamp1 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp2 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp3 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp4 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_forest = scenario.add_basic_land(P1, ManaColor::Green);
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "Forest");
        scenario.add_card_to_library_top(P1, "Forest");
    }
    let mut runner = scenario.build();

    let thief = add_face_object(
        runner.state_mut(),
        P0,
        Zone::Battlefield,
        &scroll_thief_face(),
    );
    let _yurlok = add_face_object(runner.state_mut(), P1, Zone::Battlefield, &yurlok_face());
    let chirography = add_face_object(
        runner.state_mut(),
        P1,
        Zone::Hand,
        &intermediate_chirography_face(),
    );

    // Advance to P1's PreCombatMain so P1 casts Intermediate Chirography and
    // levels it to Level 2 through public sorcery-speed actions.
    advance_to_precombat_main(&mut runner, P1);

    tap_land_for_mana(&mut runner, P1, p1_swamp1);
    tap_land_for_mana(&mut runner, P1, p1_swamp2);
    let card_id = runner.state().objects[&chirography].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: chirography,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Intermediate Chirography");
    pass_both(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());

    let inkling =
        runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|id| {
                runner.state().objects.get(id).is_some_and(|obj| {
                    obj.controller == P1 && obj.is_token && obj.name == "Inkling"
                })
            })
            .expect("Intermediate Chirography ETB must create a 2/1 Inkling token for P1");

    tap_land_for_mana(&mut runner, P1, p1_swamp3);
    tap_land_for_mana(&mut runner, P1, p1_swamp4);
    runner
        .act(GameAction::ActivateAbility {
            source_id: chirography,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 levels Intermediate Chirography to Level 2");
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&chirography].class_level, Some(2));

    // Advance back to P0's PreCombatMain so Scroll Thief is free of summoning
    // sickness and all of P1's lands are untapped.
    advance_to_precombat_main(&mut runner, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().players[P1.0 as usize].mana_pool.total(), 0);

    (runner, thief, chirography, inkling, p1_forest)
}

/// Regression for PR #12110 review F1 (CR 117.3a + CR 509.2 + CR 603.3b + CR 603.3d):
/// P0 attacks with Scroll Thief while P1 controls Yurlok and a level-2
/// Intermediate Chirography with its Inkling. During DeclareAttackers priority,
/// P1 floats mana and leaves it unspent so P1 loses life as the step ends.
/// After P1 declares no blockers, P1 chooses the Inkling for Intermediate
/// Chirography's joined trigger, and P0 (the active player) must receive the
/// first ordinary priority in DeclareBlockers before the trigger resolves once.
#[test]
fn non_active_yurlok_mana_loss_in_declare_blockers_returns_priority_to_active_player() {
    let (mut runner, thief, chirography, inkling, p1_forest) =
        setup_p1_yurlok_chirography_on_p0_turn();

    // PreCombatMain -> BeginCombat -> DeclareAttackers.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);

    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(thief, engine::game::combat::AttackTarget::Player(P1))],
            bands: Vec::new(),
        })
        .expect("P0 attacks with Scroll Thief");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    // P0 passes in DeclareAttackers; P1 taps a basic land and leaves {G} unspent.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    let p1_life_before = runner.state().players[P1.0 as usize].life;
    tap_land_for_mana(&mut runner, P1, p1_forest);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before - 1,
        "Yurlok must cause P1 to lose 1 life as DeclareAttackers ends"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P1
        ),
        "CR 509.1: P1 must declare blockers first, got {:?}",
        runner.state().waiting_for
    );

    // P1 declares no blockers -> held Intermediate Chirography prompts P1 for target.
    runner
        .act(GameAction::DeclareBlockers {
            assignments: Vec::new(),
        })
        .expect("P1 declares no blockers");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P1
        ),
        "expected P1 TriggerTargetSelection for Intermediate Chirography, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P1 chooses Inkling");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 509.2: active player P0 must receive first ordinary priority in DeclareBlockers"
    );
    assert_eq!(runner.state().stack.len(), 1);

    // Resolve Intermediate Chirography once.
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "Intermediate Chirography must put exactly 1 +1/+1 counter on P1's Inkling"
    );
}

/// Regression for PR #12110 review F1 (CR 117.3a + CR 510.3 + CR 603.3b + CR 603.3d):
/// P0 attacks unblocked with Scroll Thief while P1 controls Yurlok and a level-2
/// Intermediate Chirography with its Inkling. During DeclareBlockers priority,
/// P1 floats mana and leaves it unspent so P1 loses life as the step ends.
/// In CombatDamage, Scroll Thief deals damage (placing its draw trigger) and
/// Intermediate Chirography prompts P1 for a target. After P1 chooses Inkling,
/// P0 (the active player) must receive the first ordinary priority in
/// CombatDamage, and both the Class trigger and Scroll Thief's draw resolve once.
#[test]
fn non_active_yurlok_mana_loss_in_combat_damage_returns_priority_to_active_player() {
    let (mut runner, thief, chirography, inkling, p1_forest) =
        setup_p1_yurlok_chirography_on_p0_turn();

    // PreCombatMain -> BeginCombat -> DeclareAttackers -> DeclareBlockers.
    pass_both(&mut runner);
    pass_both(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(thief, engine::game::combat::AttackTarget::Player(P1))],
            bands: Vec::new(),
        })
        .expect("P0 attacks with Scroll Thief");
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: Vec::new(),
        })
        .expect("P1 declares no blockers");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    // P0 passes in DeclareBlockers; P1 floats {G} and passes into CombatDamage.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    let p1_life_before = runner.state().players[P1.0 as usize].life;
    let p0_hand_before = runner.state().players[P0.0 as usize].hand.len();
    tap_land_for_mana(&mut runner, P1, p1_forest);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.state().phase, Phase::CombatDamage);
    // P1 lost 1 life to Yurlok as DeclareBlockers ended and 1 combat damage to Scroll Thief.
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before - 2
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P1
        ),
        "expected P1 TriggerTargetSelection for Intermediate Chirography in CombatDamage, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );
    // CR 603.3b + CR 603.3d: Scroll Thief (APNAP bottom) and Intermediate Chirography's
    // pending entry (top, awaiting target selection) are both on the stack.
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().stack[0].source_id, thief);
    assert_eq!(runner.state().stack[1].source_id, chirography);

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P1 chooses Inkling");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 510.3: active player P0 must receive first ordinary priority in CombatDamage"
    );
    assert_eq!(runner.state().stack.len(), 2);

    // Resolve Intermediate Chirography (top) then Scroll Thief (bottom).
    pass_both(&mut runner);
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "Intermediate Chirography must put exactly 1 +1/+1 counter on P1's Inkling"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        p0_hand_before + 1,
        "Scroll Thief must draw exactly 1 card for P0"
    );
}

/// Sibling path (CR 117.3a + CR 508.2 + CR 603.3b + CR 603.3d):
/// P1 floats mana during BeginCombat so Yurlok causes P1's first life loss as
/// BeginCombat ends into DeclareAttackers. After P0 declares Scroll Thief as
/// an attacker, Intermediate Chirography prompts P1 for a target, and P0 must
/// receive first ordinary priority in DeclareAttackers.
#[test]
fn non_active_yurlok_mana_loss_in_declare_attackers_returns_priority_to_active_player() {
    let (mut runner, thief, chirography, inkling, p1_forest) =
        setup_p1_yurlok_chirography_on_p0_turn();

    // PreCombatMain -> BeginCombat.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);

    // P0 passes in BeginCombat; P1 floats {G} and passes into DeclareAttackers.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    let p1_life_before = runner.state().players[P1.0 as usize].life;
    tap_land_for_mana(&mut runner, P1, p1_forest);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before - 1
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "CR 508.1: P0 must declare attackers first, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(thief, engine::game::combat::AttackTarget::Player(P1))],
            bands: Vec::new(),
        })
        .expect("P0 attacks with Scroll Thief");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P1
        ),
        "expected P1 TriggerTargetSelection for Intermediate Chirography, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P1 chooses Inkling");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 508.2: active player P0 must receive first ordinary priority in DeclareAttackers"
    );
    assert_eq!(runner.state().stack.len(), 1);

    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1
    );
}

/// Sibling path (CR 117.3a + CR 514.3a + CR 603.3b + CR 603.3d):
/// P1 floats mana during P0's End step so Yurlok causes P1's first life loss as
/// End ends into Cleanup. Cleanup's settlement prompts P1 for Intermediate
/// Chirography's target, and P0 (the active player) must receive first ordinary
/// priority in Cleanup.
#[test]
fn non_active_yurlok_mana_loss_in_cleanup_returns_priority_to_active_player() {
    let (mut runner, _thief, chirography, inkling, p1_forest) =
        setup_p1_yurlok_chirography_on_p0_turn();

    // Advance P0's turn to Phase::End without declaring attackers.
    pass_both(&mut runner); // BeginCombat
    pass_both(&mut runner); // DeclareAttackers
    runner
        .act(GameAction::DeclareAttackers {
            attacks: Vec::new(),
            bands: Vec::new(),
        })
        .expect("no attackers");
    pass_both(&mut runner); // EndCombat -> PostCombatMain
    pass_both(&mut runner); // PostCombatMain -> End
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    // P0 passes in End; P1 floats {G} and passes into Cleanup.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    let p1_life_before = runner.state().players[P1.0 as usize].life;
    tap_land_for_mana(&mut runner, P1, p1_forest);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before - 1
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P1
        ),
        "expected P1 TriggerTargetSelection for Intermediate Chirography in Cleanup, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P1 chooses Inkling");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 514.3a: active player P0 must receive first ordinary priority in Cleanup"
    );
    assert_eq!(runner.state().stack.len(), 1);

    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1
    );
}

/// Sibling path (CR 117.3a + CR 117.5 + CR 514.2 + CR 514.3a + CR 704.5f +
/// CR 903.9a): When a Cleanup SBA pause (`CommanderZoneChoice` after `Giant
/// Growth` expires on P1's `Blight Rot`-weakened 1/2 commander `Adun
/// Oakenshield`) precedes a non-active player's held `Intermediate
/// Chirography` trigger from Yurlok's End-step mana drain, `settle_cleanup`
/// must preserve the active player's priority seat across BOTH the SBA pause
/// and the subsequent `TriggerTargetSelection` so P0 receives first ordinary
/// priority in Cleanup.
#[test]
fn non_active_yurlok_mana_loss_behind_cleanup_commander_sba_returns_priority_to_active_player() {
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 2, 0x9134);
    scenario.at_phase(Phase::PreCombatMain);
    let p0_forest = scenario.add_basic_land(P0, ManaColor::Green);
    let p0_swamp1 = scenario.add_basic_land(P0, ManaColor::Black);
    let p0_swamp2 = scenario.add_basic_land(P0, ManaColor::Black);
    let p0_swamp3 = scenario.add_basic_land(P0, ManaColor::Black);
    let p1_swamp1 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp2 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp3 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp4 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_forest = scenario.add_basic_land(P1, ManaColor::Green);
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "Forest");
        scenario.add_card_to_library_top(P1, "Forest");
    }
    let mut runner = scenario.build();

    let vhati_face = build_real_face(
        "Vhati il-Dal",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Green],
            generic: 2,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Human".to_string(), "Warrior".to_string()],
        },
        Some((3, 3)),
        &[],
        "{T}: Until end of turn, target creature has base power 1 or base toughness 1.",
    );
    let adun_face = build_real_face(
        "Adun Oakenshield",
        ManaCost::Cost {
            shards: vec![
                ManaCostShard::Black,
                ManaCostShard::Red,
                ManaCostShard::Green,
            ],
            generic: 0,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Human".to_string(), "Knight".to_string()],
        },
        Some((1, 2)),
        &[],
        "{B}{R}{G}, {T}: Return target creature card from your graveyard to your hand.",
    );
    let giant_growth_face = build_real_face(
        "Giant Growth",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Instant],
            subtypes: Vec::new(),
        },
        None,
        &[],
        "Target creature gets +3/+3 until end of turn.",
    );
    let blight_rot_face = build_real_face(
        "Blight Rot",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Instant],
            subtypes: Vec::new(),
        },
        None,
        &[],
        "Put four -1/-1 counters on target creature.",
    );

    let vhati = add_face_object(runner.state_mut(), P0, Zone::Command, &vhati_face);
    runner
        .state_mut()
        .objects
        .get_mut(&vhati)
        .unwrap()
        .is_commander = true;
    let adun = add_face_object(runner.state_mut(), P1, Zone::Battlefield, &adun_face);
    runner
        .state_mut()
        .objects
        .get_mut(&adun)
        .unwrap()
        .is_commander = true;
    let _yurlok = add_face_object(runner.state_mut(), P1, Zone::Battlefield, &yurlok_face());
    let chirography = add_face_object(
        runner.state_mut(),
        P1,
        Zone::Hand,
        &intermediate_chirography_face(),
    );
    let growth = add_face_object(runner.state_mut(), P0, Zone::Hand, &giant_growth_face);
    let blight_rot = add_face_object(runner.state_mut(), P0, Zone::Hand, &blight_rot_face);
    assert_commander_fixture_legal(runner.state());

    // Advance to P1's PreCombatMain so P1 casts Intermediate Chirography and levels it to 2.
    advance_to_precombat_main(&mut runner, P1);
    tap_land_for_mana(&mut runner, P1, p1_swamp1);
    tap_land_for_mana(&mut runner, P1, p1_swamp2);
    let card_id = runner.state().objects[&chirography].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: chirography,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Intermediate Chirography");
    pass_both(&mut runner);
    pass_both(&mut runner);
    let inkling =
        runner
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|id| {
                runner.state().objects.get(id).is_some_and(|obj| {
                    obj.controller == P1 && obj.is_token && obj.name == "Inkling"
                })
            })
            .expect("Intermediate Chirography ETB must create P1's Inkling token");
    tap_land_for_mana(&mut runner, P1, p1_swamp3);
    tap_land_for_mana(&mut runner, P1, p1_swamp4);
    runner
        .act(GameAction::ActivateAbility {
            source_id: chirography,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 levels Intermediate Chirography to Level 2");
    pass_both(&mut runner);
    assert_eq!(runner.state().objects[&chirography].class_level, Some(2));

    // Advance to P0's PreCombatMain. P0 pumps P1's commander Adun Oakenshield with Giant Growth
    // (+3/+3 until EOT -> 4/5) and puts four -1/-1 counters on it with Blight Rot (0/1 until EOT,
    // becoming -3/-2 when Giant Growth expires in Cleanup).
    advance_to_precombat_main(&mut runner, P0);

    for (lands, spell) in [
        (vec![p0_forest], growth),
        (vec![p0_swamp1, p0_swamp2, p0_swamp3], blight_rot),
    ] {
        for land in lands {
            tap_land_for_mana(&mut runner, P0, land);
        }
        let spell_card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id: spell_card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P0 casts targeted instant");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(adun)),
            })
            .expect("P0 targets Adun Oakenshield");
        pass_both(&mut runner);
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&adun].zone, Zone::Battlefield);

    // Advance to P0's End step.
    for _ in 0..20 {
        if runner.state().phase == Phase::End
            && runner.state().waiting_for == (WaitingFor::Priority { player: P0 })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: Vec::new(),
                        bands: Vec::new(),
                    })
                    .expect("no attackers");
            }
            other => panic!("unexpected prompt while advancing to End step: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::End);

    // P0 passes in End; P1 floats {G} and passes into Cleanup.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    tap_land_for_mana(&mut runner, P1, p1_forest);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.state().phase, Phase::Cleanup);
    // CR 514.2 + CR 704.5f + CR 903.9a: Giant Growth expired, Adun Oakenshield died with
    // toughness 0 or less, opening P1's CommanderZoneChoice ahead of Intermediate Chirography.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                ..
            } if player == P1 && commander_id == adun
        ),
        "expected CommanderZoneChoice for P1's Adun Oakenshield in Cleanup, got {:?}",
        runner.state().waiting_for
    );

    // P1 leaves Adun Oakenshield in the graveyard -> held Intermediate Chirography opens P1's target prompt.
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P1 answers CommanderZoneChoice");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P1
        ),
        "expected P1 TriggerTargetSelection for Intermediate Chirography after SBA answer, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(chirography)
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(inkling)),
        })
        .expect("P1 chooses Inkling");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 514.3a: active player P0 must receive first ordinary priority in Cleanup after SBA + trigger target selection"
    );
    assert_eq!(runner.state().stack.len(), 1);

    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&inkling]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1
    );
}

fn ragavan_face() -> CardFace {
    build_real_face(
        "Ragavan, Nimble Pilferer",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Monkey".to_string(), "Pirate".to_string()],
        },
        Some((2, 1)),
        &[],
        "Whenever Ragavan deals combat damage to a player, create a Treasure token and exile the top card of that player's library. Until end of turn, you may cast that card.\nDash {1}{R} (You may cast this spell for its dash cost. If you do, it gains haste, and it's returned from the battlefield to its owner's hand at the beginning of the next end step.)",
    )
}

fn stalking_vengeance_face() -> CardFace {
    build_real_face(
        "Stalking Vengeance",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 5,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Avatar".to_string()],
        },
        Some((5, 5)),
        &["Haste"],
        "Haste\nWhenever another creature you control dies, it deals damage equal to its power to target player or planeswalker.",
    )
}

fn isamaru_face() -> CardFace {
    build_real_face(
        "Isamaru, Hound of Konda",
        ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Dog".to_string()],
        },
        Some((2, 2)),
        &[],
        "",
    )
}

fn blood_artist_face() -> CardFace {
    build_real_face(
        "Blood Artist",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 1,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Vampire".to_string()],
        },
        Some((0, 1)),
        &[],
        "Whenever this creature or another creature dies, target player loses 1 life and you gain 1 life.",
    )
}

fn youthful_knight_face() -> CardFace {
    build_real_face(
        "Youthful Knight",
        ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Human".to_string(), "Knight".to_string()],
        },
        Some((2, 1)),
        &["FirstStrike"],
        "First strike",
    )
}

fn savannah_lions_face() -> CardFace {
    build_real_face(
        "Savannah Lions",
        ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Cat".to_string()],
        },
        Some((2, 1)),
        &[],
        "",
    )
}

fn grizzly_bears_face() -> CardFace {
    build_real_face(
        "Grizzly Bears",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Bear".to_string()],
        },
        Some((2, 2)),
        &[],
        "",
    )
}

fn hunters_insight_face() -> CardFace {
    build_real_face(
        "Hunter's Insight",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        },
        CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Instant],
            subtypes: Vec::new(),
        },
        None,
        &[],
        "Choose target creature you control. Whenever that creature deals combat damage to a player or planeswalker this turn, draw that many cards.",
    )
}

fn kalakscion_face() -> CardFace {
    build_real_face(
        "Kalakscion, Hunger Tyrant",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 1,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Crocodile".to_string()],
        },
        Some((7, 2)),
        &[],
        "",
    )
}

fn ezuri_renegade_leader_face() -> CardFace {
    build_real_face(
        "Ezuri, Renegade Leader",
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            generic: 1,
        },
        CardType {
            supertypes: vec![Supertype::Legendary],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Elf".to_string(), "Warrior".to_string()],
        },
        Some((2, 2)),
        &[],
        "{G}: Regenerate another target Elf.
{2}{G}{G}{G}: Elf creatures you control get +3/+3 and gain trample until end of turn.",
    )
}

/// Verifies that a Commander regression fixture starts with legal two-player
/// card pools under CR 903.3 (each player has a legendary creature commander),
/// CR 903.5b (singleton except basic lands), CR 903.5c (every card's color
/// identity is within its owner's commander's color identity), and CR 903.5d
/// (every basic land type's mana color is within the commander's color
/// identity).
fn assert_commander_fixture_legal(state: &GameState) {
    fn basic_land_color(name_or_subtype: &str) -> Option<ManaColor> {
        match name_or_subtype {
            "Plains" => Some(ManaColor::White),
            "Island" => Some(ManaColor::Blue),
            "Swamp" => Some(ManaColor::Black),
            "Mountain" => Some(ManaColor::Red),
            "Forest" => Some(ManaColor::Green),
            _ => None,
        }
    }

    for player in &state.players {
        let owned: Vec<_> = state
            .objects
            .values()
            .filter(|obj| obj.owner == player.id)
            .collect();
        let commanders: Vec<_> = owned.iter().filter(|obj| obj.is_commander).collect();
        assert!(
            !commanders.is_empty(),
            "CR 903.3: {:?} must have a designated commander in a Commander fixture",
            player.id
        );
        for cmd in &commanders {
            assert!(
                cmd.base_card_types
                    .supertypes
                    .contains(&Supertype::Legendary)
                    && cmd.base_card_types.core_types.contains(&CoreType::Creature),
                "CR 903.3: {:?}'s commander '{}' must be a legendary creature",
                player.id,
                cmd.name
            );
        }
        let identity = engine::game::commander::defined_commander_color_identity(state, player.id)
            .expect("commander color identity must be defined");

        let mut seen_nonbasics = std::collections::HashSet::new();
        for obj in &owned {
            if basic_land_color(&obj.name).is_none() {
                assert!(
                    seen_nonbasics.insert(obj.name.as_str()),
                    "CR 903.5b: {:?} has duplicate non-basic card '{}' in Commander fixture",
                    player.id,
                    obj.name
                );
            }

            // CR 903.5c: card color and mana cost shards must fit the commander's identity.
            for &color in &obj.base_color {
                assert!(
                    identity.contains(&color),
                    "CR 903.5c: {:?}'s '{}' has color {:?} outside commander identity {:?}",
                    player.id,
                    obj.name,
                    color,
                    identity
                );
            }
            if let ManaCost::Cost { shards, .. } = &obj.base_mana_cost {
                for shard in shards {
                    for color in ManaColor::ALL {
                        if shard.contributes_to(color) {
                            assert!(
                                identity.contains(&color),
                                "CR 903.5c: {:?}'s '{}' has mana cost color {:?} outside commander identity {:?}",
                                player.id,
                                obj.name,
                                color,
                                identity
                            );
                        }
                    }
                }
            }

            // CR 903.5d: basic land types (and basic land names in library) must fit identity.
            for subtype in &obj.base_card_types.subtypes {
                if let Some(color) = basic_land_color(subtype) {
                    assert!(
                        identity.contains(&color),
                        "CR 903.5d: {:?}'s '{}' has basic land subtype '{}' ({:?}) outside commander identity {:?}",
                        player.id,
                        obj.name,
                        subtype,
                        color,
                        identity
                    );
                }
            }
            if let Some(color) = basic_land_color(&obj.name) {
                assert!(
                    identity.contains(&color),
                    "CR 903.5d: {:?}'s basic land '{}' ({:?}) is outside commander identity {:?}",
                    player.id,
                    obj.name,
                    color,
                    identity
                );
            }
        }
    }
}

fn cast_and_resolve_creature(runner: &mut GameRunner, object_id: ObjectId) {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast creature spell");
    if let WaitingFor::CastingVariantChoice { options, .. } = runner.state().waiting_for.clone() {
        let normal_index = options
            .iter()
            .position(|opt| {
                matches!(
                    opt.variant,
                    engine::types::game_state::CastingVariant::Normal
                )
            })
            .unwrap_or(0);
        runner
            .act(GameAction::ChooseCastingVariant {
                index: normal_index,
            })
            .expect("choose normal casting variant");
    }
    pass_both(runner);
    assert!(
        runner.state().stack.is_empty(),
        "creature spell should have resolved"
    );
}

/// CR 117.5 + CR 510.3 + CR 704.3 + CR 903.9a: when combat damage kills both
/// commanders (`Ragavan, Nimble Pilferer` and `Isamaru, Hound of Konda`) while
/// `Stalking Vengeance` triggers with two legal targets (P0 and P1), both
/// `CommanderZoneChoice` SBA prompts must be presented and answered BEFORE
/// `TriggerTargetSelection` opens, then P0 receives first ordinary priority and
/// Stalking Vengeance's trigger resolves once.
#[test]
fn combat_damage_commander_sba_precedes_death_trigger_target_selection() {
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 2, 0x9134);
    scenario.at_phase(Phase::PreCombatMain);
    let p0_mountains: Vec<ObjectId> = (0..8)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Red))
        .collect();
    let p1_plains = scenario.add_basic_land(P1, ManaColor::White);
    for _ in 0..6 {
        scenario.add_card_to_library_top(P0, "Mountain");
        scenario.add_card_to_library_top(P1, "Plains");
    }
    let mut runner = scenario.build();

    let ragavan = add_face_object(runner.state_mut(), P0, Zone::Command, &ragavan_face());
    runner
        .state_mut()
        .objects
        .get_mut(&ragavan)
        .unwrap()
        .is_commander = true;
    let stalking_vengeance = add_face_object(
        runner.state_mut(),
        P0,
        Zone::Hand,
        &stalking_vengeance_face(),
    );
    let isamaru = add_face_object(runner.state_mut(), P1, Zone::Command, &isamaru_face());
    runner
        .state_mut()
        .objects
        .get_mut(&isamaru)
        .unwrap()
        .is_commander = true;
    assert_commander_fixture_legal(runner.state());

    // P0 casts Ragavan from the command zone and Stalking Vengeance from hand on P0's first main.
    tap_land_for_mana(&mut runner, P0, p0_mountains[0]);
    cast_and_resolve_creature(&mut runner, ragavan);
    for &mountain in &p0_mountains[1..8] {
        tap_land_for_mana(&mut runner, P0, mountain);
    }
    cast_and_resolve_creature(&mut runner, stalking_vengeance);
    assert_eq!(runner.state().objects[&ragavan].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&stalking_vengeance].zone,
        Zone::Battlefield
    );

    // Advance to P1's main phase so P1 casts Isamaru from the command zone.
    advance_to_precombat_main(&mut runner, P1);
    tap_land_for_mana(&mut runner, P1, p1_plains);
    cast_and_resolve_creature(&mut runner, isamaru);
    assert_eq!(runner.state().objects[&isamaru].zone, Zone::Battlefield);

    // Advance back to P0's main phase so Ragavan has no summoning sickness.
    advance_to_precombat_main(&mut runner, P0);
    // Pass PreCombatMain -> BeginCombat -> DeclareAttackers.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    pass_both(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { player, .. } if player == P0
    ));

    // P0 attacks with Ragavan; P1 blocks with Isamaru.
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(ragavan, AttackTarget::Player(P1))],
            bands: Vec::new(),
        })
        .expect("P0 declares Ragavan as attacker");
    pass_both(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player, .. } if player == P1
    ));
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(isamaru, ragavan)],
        })
        .expect("P1 blocks Ragavan with Isamaru");

    // Both players pass DeclareBlockers -> CombatDamage.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::CombatDamage);

    // CR 117.5 + CR 704.3 + CR 903.9a: both commanders died in SBAs, so both
    // CommanderZoneChoice prompts MUST come before Stalking Vengeance's target prompt.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                current_zone: Zone::Graveyard,
            } if player == P0 && commander_id == ragavan
        ),
        "expected P0 CommanderZoneChoice for Ragavan before trigger target selection, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "death trigger must not be on stack while SBAs are pending"
    );

    // P0 returns Ragavan to the command zone -> P1's CommanderZoneChoice for Isamaru opens next.
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 returns Ragavan to command zone");
    assert_eq!(runner.state().objects[&ragavan].zone, Zone::Command);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                current_zone: Zone::Graveyard,
            } if player == P1 && commander_id == isamaru
        ),
        "expected P1 CommanderZoneChoice for Isamaru before trigger target selection, got {:?}",
        runner.state().waiting_for
    );

    // P1 returns Isamaru to the command zone -> Stalking Vengeance's target prompt opens now.
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns Isamaru to command zone");
    assert_eq!(runner.state().objects[&isamaru].zone, Zone::Command);
    let legal_targets = match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } if *player == P0 => target_slots[0].legal_targets.clone(),
        other => panic!(
            "expected P0 TriggerTargetSelection for Stalking Vengeance after both SBA choices, got {other:?}"
        ),
    };
    assert!(
        legal_targets.contains(&TargetRef::Player(P0))
            && legal_targets.contains(&TargetRef::Player(P1)),
        "both players must remain legal targets, got {legal_targets:?}"
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(stalking_vengeance)
    );

    // P0 targets P1 -> P0 receives first ordinary priority and the trigger is on the stack once.
    let p1_life_before = runner.state().players[1].life;
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 targets P1 with Stalking Vengeance");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 510.3: active player P0 must receive first ordinary priority"
    );
    assert_eq!(runner.state().stack.len(), 1);

    // Trigger resolves once, dealing Ragavan's power (2) to P1.
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().players[1].life,
        p1_life_before - 2,
        "Stalking Vengeance must resolve once for Ragavan's power (2)"
    );
}

/// CR 117.3a + CR 117.5 + CR 510.3 + CR 510.4 + CR 903.9a: sibling first-strike
/// combat damage sub-step with a non-active controller's targeted death trigger
/// (`Blood Artist`). When first-strike damage kills P1's mono-black commander
/// (`Kalakscion, Hunger Tyrant`, 7/2), P1 must answer `CommanderZoneChoice`
/// before choosing `Blood Artist`'s target, active player P0 (not P1) must
/// receive first ordinary priority in the first-strike step, and after the
/// trigger resolves the mandatory regular combat damage sub-step must still
/// deal unblocked `Savannah Lions`'s damage.
#[test]
fn combat_damage_commander_sba_first_strike_preserves_active_priority_and_regular_step() {
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 2, 0x9134);
    scenario.at_phase(Phase::PreCombatMain);
    let p0_plains1 = scenario.add_basic_land(P0, ManaColor::White);
    let p0_plains2 = scenario.add_basic_land(P0, ManaColor::White);
    let p0_plains3 = scenario.add_basic_land(P0, ManaColor::White);
    let p1_swamp1 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp2 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp3 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp4 = scenario.add_basic_land(P1, ManaColor::Black);
    let p1_swamp5 = scenario.add_basic_land(P1, ManaColor::Black);
    for _ in 0..6 {
        scenario.add_card_to_library_top(P0, "Plains");
        scenario.add_card_to_library_top(P1, "Swamp");
    }
    let mut runner = scenario.build();

    let p0_isamaru = add_face_object(runner.state_mut(), P0, Zone::Command, &isamaru_face());
    runner
        .state_mut()
        .objects
        .get_mut(&p0_isamaru)
        .unwrap()
        .is_commander = true;
    let knight = add_face_object(runner.state_mut(), P0, Zone::Hand, &youthful_knight_face());
    let lions = add_face_object(runner.state_mut(), P0, Zone::Hand, &savannah_lions_face());
    let kalakscion = add_face_object(runner.state_mut(), P1, Zone::Command, &kalakscion_face());
    runner
        .state_mut()
        .objects
        .get_mut(&kalakscion)
        .unwrap()
        .is_commander = true;
    let blood_artist = add_face_object(runner.state_mut(), P1, Zone::Hand, &blood_artist_face());
    assert_commander_fixture_legal(runner.state());

    // P0 casts Youthful Knight (2/1 first strike) and Savannah Lions (2/1).
    tap_land_for_mana(&mut runner, P0, p0_plains1);
    tap_land_for_mana(&mut runner, P0, p0_plains2);
    cast_and_resolve_creature(&mut runner, knight);
    tap_land_for_mana(&mut runner, P0, p0_plains3);
    cast_and_resolve_creature(&mut runner, lions);

    // P1 casts Kalakscion, Hunger Tyrant ({1}{B}{B}) from command zone and Blood Artist ({1}{B}) from hand.
    advance_to_precombat_main(&mut runner, P1);
    tap_land_for_mana(&mut runner, P1, p1_swamp1);
    tap_land_for_mana(&mut runner, P1, p1_swamp2);
    tap_land_for_mana(&mut runner, P1, p1_swamp3);
    cast_and_resolve_creature(&mut runner, kalakscion);
    tap_land_for_mana(&mut runner, P1, p1_swamp4);
    tap_land_for_mana(&mut runner, P1, p1_swamp5);
    cast_and_resolve_creature(&mut runner, blood_artist);

    // Advance to P0's turn and attack with Youthful Knight + Savannah Lions.
    advance_to_precombat_main(&mut runner, P0);
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    pass_both(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![
                (knight, AttackTarget::Player(P1)),
                (lions, AttackTarget::Player(P1)),
            ],
            bands: Vec::new(),
        })
        .expect("P0 attacks with Youthful Knight and Savannah Lions");
    pass_both(&mut runner);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(kalakscion, knight)],
        })
        .expect("P1 blocks Youthful Knight with Kalakscion, Hunger Tyrant");

    let p0_life_before = runner.state().players[0].life;
    let p1_life_before = runner.state().players[1].life;

    // Enter first-strike combat damage: Youthful Knight (2/1 first strike) kills Kalakscion (7/2).
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                current_zone: Zone::Graveyard,
            } if player == P1 && commander_id == kalakscion
        ),
        "expected P1 CommanderZoneChoice in first-strike sub-step before Blood Artist target prompt, got {:?}",
        runner.state().waiting_for
    );
    // Regular damage from unblocked Savannah Lions must NOT have been dealt yet.
    assert_eq!(runner.state().players[1].life, p1_life_before);

    // P1 returns Kalakscion to command zone -> P1's Blood Artist target prompt opens.
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns Kalakscion, Hunger Tyrant to command zone");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P1
        ),
        "expected P1 TriggerTargetSelection for Blood Artist after SBA answer, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .map(|pending| pending.source_id),
        Some(blood_artist)
    );

    // P1 targets P0 -> active player P0 (not P1!) gets first ordinary priority in first-strike step.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P1 targets P0 with Blood Artist");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 510.3 + CR 510.4: active player P0 must receive first ordinary priority after non-active Blood Artist prompt"
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().players[1].life, p1_life_before);

    // Resolve Blood Artist in the first-strike step: P0 loses 1, P1 gains 1.
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[0].life, p0_life_before - 1);
    assert_eq!(runner.state().players[1].life, p1_life_before + 1);

    // Both pass with empty stack -> mandatory regular combat damage sub-step runs (CR 510.4):
    // unblocked Savannah Lions deals 2 combat damage to P1.
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_eq!(runner.state().players[1].life, p1_life_before + 1 - 2);
}

/// CR 117.5 + CR 510.3a + CR 603.7a + CR 903.9a: a persistent delayed combat-damage
/// trigger (`Hunter's Insight` on unblocked `Grizzly Bears`) must park behind
/// combat-damage `CommanderZoneChoice` SBA prompts (when `Ezuri, Renegade Leader`
/// and `Isamaru, Hound of Konda` trade) and then go on the stack and resolve
/// exactly once — never placed ahead of the SBA prompts and never double-collected
/// by the paused-exit pipeline scan.
#[test]
fn combat_damage_commander_sba_parks_delayed_combat_trigger_and_resolves_once() {
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 2, 0x9134);
    scenario.at_phase(Phase::PreCombatMain);
    let p0_forest1 = scenario.add_basic_land(P0, ManaColor::Green);
    let p0_forest2 = scenario.add_basic_land(P0, ManaColor::Green);
    let p0_forest3 = scenario.add_basic_land(P0, ManaColor::Green);
    let p0_forest4 = scenario.add_basic_land(P0, ManaColor::Green);
    let p0_forest5 = scenario.add_basic_land(P0, ManaColor::Green);
    let p1_plains = scenario.add_basic_land(P1, ManaColor::White);
    for _ in 0..8 {
        scenario.add_card_to_library_top(P0, "Forest");
        scenario.add_card_to_library_top(P1, "Plains");
    }
    let mut runner = scenario.build();

    let ezuri = add_face_object(
        runner.state_mut(),
        P0,
        Zone::Command,
        &ezuri_renegade_leader_face(),
    );
    runner
        .state_mut()
        .objects
        .get_mut(&ezuri)
        .unwrap()
        .is_commander = true;
    let bears = add_face_object(runner.state_mut(), P0, Zone::Hand, &grizzly_bears_face());
    let insight = add_face_object(runner.state_mut(), P0, Zone::Hand, &hunters_insight_face());
    let isamaru = add_face_object(runner.state_mut(), P1, Zone::Command, &isamaru_face());
    runner
        .state_mut()
        .objects
        .get_mut(&isamaru)
        .unwrap()
        .is_commander = true;
    assert_commander_fixture_legal(runner.state());

    // P0 casts Ezuri, Renegade Leader ({1}{G}{G}) and Grizzly Bears ({1}{G}).
    tap_land_for_mana(&mut runner, P0, p0_forest1);
    tap_land_for_mana(&mut runner, P0, p0_forest2);
    tap_land_for_mana(&mut runner, P0, p0_forest3);
    cast_and_resolve_creature(&mut runner, ezuri);
    tap_land_for_mana(&mut runner, P0, p0_forest4);
    tap_land_for_mana(&mut runner, P0, p0_forest5);
    cast_and_resolve_creature(&mut runner, bears);

    // P1 casts Isamaru.
    advance_to_precombat_main(&mut runner, P1);
    tap_land_for_mana(&mut runner, P1, p1_plains);
    cast_and_resolve_creature(&mut runner, isamaru);

    // Advance to P0's turn and attack with Ezuri, Renegade Leader + Grizzly Bears.
    advance_to_precombat_main(&mut runner, P0);
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    pass_both(&mut runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![
                (ezuri, AttackTarget::Player(P1)),
                (bears, AttackTarget::Player(P1)),
            ],
            bands: Vec::new(),
        })
        .expect("P0 attacks with Ezuri, Renegade Leader and Grizzly Bears");
    pass_both(&mut runner);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(isamaru, ezuri)],
        })
        .expect("P1 blocks Ezuri, Renegade Leader with Isamaru");

    // In DeclareBlockers priority, P0 casts Hunter's Insight targeting unblocked Grizzly Bears.
    tap_land_for_mana(&mut runner, P0, p0_forest3);
    tap_land_for_mana(&mut runner, P0, p0_forest4);
    tap_land_for_mana(&mut runner, P0, p0_forest5);
    let insight_card_id = runner.state().objects[&insight].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: insight,
            card_id: insight_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts Hunter's Insight");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("P0 targets Grizzly Bears with Hunter's Insight");
    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());

    let p0_hand_before = runner.state().players[0].hand.len();

    // Enter CombatDamage: Ezuri, Renegade Leader and Isamaru trade (2 CommanderZoneChoices);
    // Grizzly Bears deals 2 combat damage to P1 (triggering Hunter's Insight).
    pass_both(&mut runner);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                current_zone: Zone::Graveyard,
            } if player == P0 && commander_id == ezuri
        ),
        "expected P0 CommanderZoneChoice first, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "delayed combat-damage trigger must not be placed before SBA choices complete"
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 returns Ezuri, Renegade Leader");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                current_zone: Zone::Graveyard,
            } if player == P1 && commander_id == isamaru
        ),
        "expected P1 CommanderZoneChoice second, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "delayed combat-damage trigger must stay parked across second SBA choice"
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 returns Isamaru");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a + CR 510.3: P0 must receive first ordinary priority once SBA choices finish"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Hunter's Insight delayed trigger must be placed on the stack exactly once (no double collection)"
    );

    pass_both(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().players[0].hand.len(),
        p0_hand_before + 2,
        "Hunter's Insight must resolve once and draw exactly 2 cards for Grizzly Bears's combat damage"
    );
}
