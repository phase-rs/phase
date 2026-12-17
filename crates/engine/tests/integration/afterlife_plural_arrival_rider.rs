use engine::game::object_reads::Reader;
use std::sync::Arc;

use engine::game::layers::flush_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, ContinuousEffectOnset, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::parse_counter_type;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    CastPaymentMode, ConvokeMode, WaitingFor, ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const AFTERLIFE: &str = "Afterlife from the Loam";
const SERVANT: &str = "Wayward Servant";
const GRIMOIRE: &str = "Grimoire of the Dead";
const GHOULS: &str = "Ghouls' Night Out";
const AYARA: &str = "Ayara, First of Locthwain";

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed card fixture"),
    )
}

fn board(names: [&str; 2], priest: bool) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
    let (mut scenario, servant, cards) = arrival_scenario(names, priest);
    let spell = printed(&mut scenario, P0, AFTERLIFE, Zone::Hand);
    let mut runner = scenario.build();
    // Grist's intrinsic ability makes it a creature card in the graveyard.
    runner.state_mut().layers_dirty.mark_full();
    flush_layers(runner.state_mut());
    (runner, spell, servant, cards)
}

fn arrival_scenario(names: [&str; 2], priest: bool) -> (GameScenario, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..8)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(9900), false, vec![]))
            .collect(),
    );
    let servant = printed(&mut scenario, P0, SERVANT, Zone::Battlefield);
    let cards = [
        printed(&mut scenario, P0, names[0], Zone::Graveyard),
        printed(&mut scenario, P1, names[1], Zone::Graveyard),
    ];
    if priest {
        printed(&mut scenario, P1, "Containment Priest", Zone::Battlefield);
    }
    (scenario, servant, cards)
}

fn cast_afterlife(
    runner: &mut GameRunner,
    spell: ObjectId,
    cards: [ObjectId; 2],
    first_pick: Option<ObjectId>,
) -> ObjectId {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Afterlife");
    for (seat, card, pick) in [(P0, cards[0], first_pick), (P1, cards[1], Some(cards[1]))] {
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Afterlife target selection, got {:?}",
                runner.state().waiting_for
            );
        };
        let index = selection.current_slot;
        assert_eq!(
            target_slots[index - 1].legal_targets,
            [TargetRef::Player(seat)]
        );
        assert!(target_slots[index].optional);
        assert_eq!(target_slots[index].legal_targets, [TargetRef::Object(card)]);
        runner
            .act(GameAction::ChooseTarget {
                target: pick.map(TargetRef::Object),
            })
            .expect("choose Afterlife's optional object target");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment {
            player: P0,
            convoke_mode: Some(ConvokeMode::Delve),
            ..
        }
    ));
    pass(runner);
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, spell);
    entry.id
}

fn pass(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority")
        .events
}

fn finish(runner: &mut GameRunner, events: &mut Vec<GameEvent>, servant: ObjectId) -> usize {
    let mut trigger_count = 0;
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                let Some(top) = runner.state().stack.last() else {
                    return trigger_count;
                };
                let (entry, source) = (top.id, top.source_id);
                let step_events = pass(runner);
                if source == servant && resolved(&step_events, entry) {
                    trigger_count += 1;
                }
                events.extend(step_events);
            }
            WaitingFor::OrderTriggers {
                player: P0,
                triggers,
            } => {
                assert!(triggers.len() >= 2);
                events.extend(
                    runner
                        .act(GameAction::OrderTriggers {
                            order: (0..triggers.len()).collect(),
                        })
                        .expect("order entry triggers")
                        .events,
                );
            }
            other => panic!("unexpected resolution prompt {other:?}"),
        }
    }
    panic!("the source and its triggers did not finish");
}

fn resolved(events: &[GameEvent], entry: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::Resolved,
            } if *object_id == entry
        )
    })
}

fn assert_resolution(events: &[GameEvent], entry: ObjectId, triggers: usize, expected: usize) {
    assert!(resolved(events, entry), "the source finished resolving");
    // CR 603.2c + CR 603.6a: each eligible entrant causes its own Servant trigger.
    assert_eq!(triggers, expected, "resolved Wayward Servant triggers");
}

fn assert_zombie(runner: &GameRunner, card: ObjectId, original_type: &str) {
    let object = &runner.state().objects[&card];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.controller, P0);
    assert!(object.card_types.core_types.contains(&CoreType::Creature));
    // CR 205.1b: "in addition to their other types" retains the printed subtype.
    for subtype in [original_type, "Zombie"] {
        assert!(
            object.card_types.subtypes.iter().any(|ty| ty == subtype),
            "{} should be a {subtype}: {:?}",
            object.name,
            object.card_types,
        );
    }
}

fn assert_black_at_entry(runner: &GameRunner, card: ObjectId) {
    let observation = runner
        .state()
        .battlefield_entry_observations
        .values()
        .find(|observation| observation.identity.reference.object_id == card)
        .expect("the arrival has an entry-time observation");
    // CR 611.2e: the same observation used by entry triggers already sees black.
    assert!(observation.lki.colors.contains(&ManaColor::Black));
}

fn assert_grant_recipients(
    runner: &GameRunner,
    events: &[GameEvent],
    spell: ObjectId,
    expected: &[ObjectId],
) {
    let state = runner.state();
    // Every grant on these boards comes from the rider. Read them all, so one
    // bound to a diverted card under another source is also caught.
    let mut actual: Vec<_> = state
        .transient_continuous_effects
        .iter()
        .map(|effect| {
            assert_eq!(effect.source_id, spell, "{effect:?}");
            match effect.affected {
                TargetFilter::SpecificObject { id } => id,
                ref other => panic!("unexpected arrival rider recipient filter {other:?}"),
            }
        })
        .collect();
    actual.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(
        actual, expected,
        "the rider grants to exactly the live arrivals"
    );
    // CR 400.7: each installed grant points to the object from this arrival.
    for id in actual {
        let live = &state.objects[&id];
        assert_eq!(live.zone, Zone::Battlefield);
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, record, .. }
                    if *object_id == id && record.entered_incarnation == Some(live.incarnation)
            )),
            "expected the battlefield arrival of {id:?}"
        );
    }
}

fn two_arrival_timing(onset: ContinuousEffectOnset, expected_triggers: usize) {
    let (mut runner, spell, servant, cards) = board(["Grizzly Bears", "Savannah Lions"], false);
    for card in cards {
        assert!(!runner.state().objects[&card]
            .card_types
            .subtypes
            .iter()
            .any(|ty| ty == "Zombie"));
    }
    if onset == ContinuousEffectOnset::WhenFollowed {
        let spell = runner.state_mut().objects.get_mut(&spell).unwrap();
        let [definition] = Arc::make_mut(&mut spell.base_abilities).as_mut_slice() else {
            panic!("expected one printed spell definition");
        };
        let rider = definition
            .sub_ability
            .as_deref_mut()
            .unwrap()
            .sub_ability
            .as_deref_mut()
            .unwrap();
        assert_eq!(rider.entry_onset, ContinuousEffectOnset::WithEntry);
        rider.entry_onset = onset;
        spell.abilities = Arc::clone(&spell.base_abilities);
    }
    let entry = cast_afterlife(&mut runner, spell, cards, Some(cards[0]));
    let mut events = Vec::new();
    let triggers = finish(&mut runner, &mut events, servant);
    match onset {
        ContinuousEffectOnset::WithEntry => {
            assert_zombie(&runner, cards[0], "Bear");
            assert_zombie(&runner, cards[1], "Cat");
            assert_grant_recipients(&runner, &events, spell, &cards);
        }
        ContinuousEffectOnset::WhenFollowed => {
            // The rider still applies after the move, but too late for entry triggers.
            assert_zombie(&runner, cards[0], "Bear");
            assert_zombie(&runner, cards[1], "Cat");
        }
    }
    // CR 611.2e: only the printed onset makes the subtype visible during entry.
    assert_resolution(&events, entry, triggers, expected_triggers);
}

#[test]
fn both_arrivals_enter_as_zombies() {
    two_arrival_timing(ContinuousEffectOnset::WithEntry, 2);
}

#[test]
fn both_arrivals_become_zombies_after_entry_in_the_timing_control() {
    two_arrival_timing(ContinuousEffectOnset::WhenFollowed, 0);
}

#[test]
fn the_remaining_arrival_enters_as_a_zombie_after_one_seat_declines() {
    let (mut runner, spell, servant, cards) = board(["Grizzly Bears", "Savannah Lions"], false);
    let entry = cast_afterlife(&mut runner, spell, cards, None);
    let mut events = Vec::new();
    let triggers = finish(&mut runner, &mut events, servant);
    assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Graveyard);
    assert_zombie(&runner, cards[1], "Cat");
    assert_grant_recipients(&runner, &events, spell, &cards[1..]);
    assert_resolution(&events, entry, triggers, 1);
}

#[test]
fn grist_is_a_recipient_and_priest_diverts_the_bears() {
    let (mut runner, spell, servant, cards) =
        board(["Grist, the Hunger Tide", "Grizzly Bears"], true);
    let [grist, bears] = cards;
    assert!(runner.state().objects[&grist]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    let entry = cast_afterlife(&mut runner, spell, cards, Some(grist));
    let mut events = Vec::new();
    finish(&mut runner, &mut events, servant);
    assert!(resolved(&events, entry), "Afterlife finished resolving");
    let grist_object = &runner.state().objects[&grist];
    assert_eq!(grist_object.zone, Zone::Battlefield);
    assert_eq!(grist_object.controller, P0);
    // CR 614.12: Grist enters as a planeswalker.
    assert_eq!(grist_object.card_types.core_types, [CoreType::Planeswalker]);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_grant_recipients(&runner, &events, spell, &[grist]);
    // Grist's subtype is covered by the CR 205.3d follow-up.
}

#[test]
fn priest_diverts_both_arrivals_and_the_rider_has_no_recipient() {
    let (mut runner, spell, servant, cards) = board(["Grizzly Bears", "Savannah Lions"], true);
    let entry = cast_afterlife(&mut runner, spell, cards, Some(cards[0]));
    let mut events = Vec::new();
    let triggers = finish(&mut runner, &mut events, servant);
    assert_resolution(&events, entry, triggers, 0);
    for card in cards {
        assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
    }
    assert_grant_recipients(&runner, &events, spell, &[]);
    // The observer is itself a printed Zombie. Neither exile nor any other
    // zone should contain a Zombie created by this resolution.
    let new_zombies: Vec<_> = runner
        .state()
        .objects
        .iter()
        .filter(|(id, object)| {
            **id != servant && object.card_types.subtypes.iter().any(|ty| ty == "Zombie")
        })
        .map(|(_, object)| (&object.name, object.zone))
        .collect();
    assert!(
        new_zombies.is_empty(),
        "unexpected new Zombies: {new_zombies:?}"
    );
}

/// Resolves Afterlife up to Metallic Mimic's as-enters choice.
fn pass_to_mimic_choice(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        events.extend(pass(runner));
    }
    let state = runner.state();
    // CR 614.12a: make the choice while every entry is still pending.
    let WaitingFor::NamedChoice {
        player: P0,
        choice_type: ChoiceType::CreatureType { .. },
        options,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected Metallic Mimic's creature-type choice, got {:?}",
            state.waiting_for
        );
    };
    assert!(options.iter().any(|option| option == "Wizard"));
    assert!(
        state.pending_replacement.is_some(),
        "Mimic's entry proposal is parked"
    );
    events
}

fn name_wizard(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::ChooseOption {
            choice: "Wizard".to_owned(),
        })
        .expect("Mimic names Wizard")
        .events
}

#[test]
fn the_parked_mimic_choice_preserves_both_arrivals_for_the_rider() {
    let (mut runner, spell, servant, cards) = board(["Metallic Mimic", "Grizzly Bears"], false);
    let entry = cast_afterlife(&mut runner, spell, cards, Some(cards[0]));
    let mut events = pass_to_mimic_choice(&mut runner);
    let state = runner.state();
    let marker = state
        .ability_continuation_at_top_or_parent()
        .and_then(|frame| {
            frame
                .pending
                .chain
                .context
                .pending_forwarded_zone_result
                .as_ref()
        })
        .expect("the rider is parked with the forwarded-zone marker");
    assert_eq!(marker.producer, spell);
    assert!(
        marker.group.is_some(),
        "the marker names the parked arrival group"
    );
    for card in cards {
        assert_eq!(state.objects[&card].zone, Zone::Graveyard);
    }
    events.extend(name_wizard(&mut runner));
    let triggers = finish(&mut runner, &mut events, servant);
    assert_zombie(&runner, cards[0], "Shapeshifter");
    assert_zombie(&runner, cards[1], "Bear");
    assert_grant_recipients(&runner, &events, spell, &cards);
    assert_resolution(&events, entry, triggers, 2);
}

#[test]
fn a_single_parked_mimic_enters_as_a_zombie() {
    let (mut runner, spell, servant, cards) = board(["Grizzly Bears", "Metallic Mimic"], false);
    let entry = cast_afterlife(&mut runner, spell, cards, None);
    let mut events = pass_to_mimic_choice(&mut runner);
    assert_eq!(runner.state().objects[&cards[1]].zone, Zone::Graveyard);
    events.extend(name_wizard(&mut runner));
    let triggers = finish(&mut runner, &mut events, servant);
    assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Graveyard);
    assert_zombie(&runner, cards[1], "Shapeshifter");
    assert_grant_recipients(&runner, &events, spell, &cards[1..]);
    assert_resolution(&events, entry, triggers, 1);
}

fn activate_grimoire(priest: bool) -> (GameRunner, ObjectId, ObjectId, ObjectId, [ObjectId; 2]) {
    let (mut scenario, servant, cards) =
        arrival_scenario(["Grizzly Bears", "Phyrexian Walker"], priest);
    let source = printed(&mut scenario, P0, GRIMOIRE, Zone::Battlefield);
    printed(&mut scenario, P0, AYARA, Zone::Battlefield);
    let mut runner = scenario.build();
    let study = parse_counter_type("study");
    runner
        .state_mut()
        .objects
        .get_mut(&source)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(study, 3);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Grimoire's second ability");
    // CR 602.2b + CR 601.2h: Grimoire was sacrificed as part of the activation.
    assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, source);
    let entry = entry.id;
    (runner, source, entry, servant, cards)
}

#[test]
fn grimoire_returns_black_zombies_from_both_graveyards() {
    let (mut runner, source, entry, servant, cards) = activate_grimoire(false);
    let opponent_life = runner.state().players[P1.0 as usize].life;
    let mut events = Vec::new();
    let triggers = finish(&mut runner, &mut events, servant);
    // CR 611.2e: Servant sees both cards enter as Zombies, and Ayara sees
    // both enter as black creatures. Each of the four triggers drains one.
    assert_resolution(&events, entry, triggers, 2);
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        opponent_life - 4
    );
    assert_zombie(&runner, cards[0], "Bear");
    assert_zombie(&runner, cards[1], "Construct");
    assert!(runner.state().objects[&cards[1]]
        .card_types
        .core_types
        .contains(&CoreType::Artifact));
    // CR 105.3: retain existing colors when adding black.
    for (card, colors) in [
        (cards[0], &[ManaColor::Green, ManaColor::Black][..]),
        (cards[1], &[ManaColor::Black][..]),
    ] {
        let actual = &runner.state().objects[&card].color;
        assert_eq!(actual.len(), colors.len());
        assert!(colors.iter().all(|color| actual.contains(color)));
    }
    assert_grant_recipients(&runner, &events, source, &cards);
}

#[test]
fn priest_exiles_both_grimoire_cards_without_applying_the_rider() {
    let (mut runner, source, entry, servant, cards) = activate_grimoire(true);
    let mut events = Vec::new();
    let triggers = finish(&mut runner, &mut events, servant);
    assert_resolution(&events, entry, triggers, 0);
    // CR 614.6: Priest replaces both arrivals, leaving the rider no recipients.
    for card in cards {
        let object = &runner.state().objects[&card];
        assert_eq!(object.zone, Zone::Exile);
        assert!(!object.card_types.subtypes.iter().any(|ty| ty == "Zombie"));
        assert!(!object.color.contains(&ManaColor::Black));
    }
    assert_grant_recipients(&runner, &events, source, &[]);
}

#[test]
fn ghouls_night_out_returns_one_black_zombie_with_decayed_per_graveyard() {
    let (mut scenario, servant, cards) =
        arrival_scenario(["Grizzly Bears", "Savannah Lions"], false);
    let spell = printed(&mut scenario, P0, GHOULS, Zone::Hand);
    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Ghouls' Night Out");
    assert_eq!(runner.state().stack.len(), 1);
    let entry = runner.state().stack[0].id;
    let mut events = Vec::new();
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        events.extend(pass(&mut runner));
    }
    // CR 101.4c + CR 608.2d: the caster chooses the order and makes both picks.
    let WaitingFor::ChooseFromZoneOpponentChooser {
        player: P0,
        candidates,
        purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a graveyard order choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates, &[P0, P1]);
    events.extend(
        runner
            .act(GameAction::ChooseZoneOpponentChooser { opponent: P1 })
            .expect("choose from the opponent's graveyard first")
            .events,
    );
    for card in [cards[1], cards[0]] {
        let WaitingFor::ChooseFromZoneChoice {
            player: P0,
            cards,
            count: 1,
            up_to: false,
            source_id,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected a mandatory creature choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*source_id, spell);
        assert_eq!(cards, &[card]);
        events.extend(
            runner
                .act(GameAction::SelectCards { cards: vec![card] })
                .expect("choose the creature from this graveyard")
                .events,
        );
    }
    let triggers = finish(&mut runner, &mut events, servant);
    // CR 611.2e + CR 702.147a: Zombies on entry, with decayed gained afterward.
    assert_resolution(&events, entry, triggers, 2);
    for (card, subtype) in [(cards[0], "Bear"), (cards[1], "Cat")] {
        assert_zombie(&runner, card, subtype);
        assert_black_at_entry(&runner, card);
        let object = &runner.state().objects[&card];
        assert!(object.color.contains(&ManaColor::Black));
        assert!(engine::game::keywords::has_keyword(
            object,
            &Keyword::Decayed
        ));
    }
}
