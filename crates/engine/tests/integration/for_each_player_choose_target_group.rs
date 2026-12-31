use engine::ai_support::legal_actions_for_viewer;
use engine::game::ability_utils::{declared_targets_in_chain, validate_targets_in_chain};
use engine::game::derived_views::ClientGameStateRef;
use engine::game::game_object::{AttachTarget, GameObject, ObjectIncarnationRefExt};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::token_presets::known_token_preset_by_id;
use engine::game::visibility::HIDDEN_CARD_NAME;
use engine::types::ability::{
    AbilityCost, AbilityProvenance, Effect, EffectKind, ManaProduction, ResolvedAbility,
    SacrificeCost, TargetFilter, TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::{CoreType, Supertype};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, ConvokeMode, GameState, ManaChoice, ShardChoice,
    TargetSelectionSlot, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{install_synthetic_card_db, shared_card_db};

const P2: PlayerId = PlayerId(2);
const AFTERLIFE: &str = "Afterlife from the Loam";
const KITESAIL: &str = "Kitesail Larcenist";

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("printed card fixture");
    scenario.add_real_card(player, name, zone, db)
}

fn table(players: u8, phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(phase);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .flat_map(|kind| std::iter::repeat_n(kind, 8))
        .map(|kind| ManaUnit::new(kind, ObjectId(9900), false, vec![]))
        .collect(),
    );
    scenario
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast printed spell");
}

fn choose_afterlife(runner: &mut GameRunner, picks: &[(PlayerId, Option<ObjectId>)]) {
    choose_seats(runner, picks);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment {
            player: P0,
            convoke_mode: Some(ConvokeMode::Delve),
            ..
        }
    ));
    // Pay completely from the pool; the graveyard creatures stay eligible.
    pass(runner);
}

fn pass(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority")
        .events
}

fn complete(runner: &mut GameRunner) -> Vec<GameEvent> {
    resolve_to_stack_depth(runner, 0)
}

fn resolve_to_stack_depth(runner: &mut GameRunner, depth: usize) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..32 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        if runner.state().stack.len() == depth {
            return events;
        }
        events.extend(pass(runner));
    }
    panic!("stack did not resolve down to depth {depth}");
}

fn slots(runner: &GameRunner) -> &[TargetSelectionSlot] {
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        }
        | WaitingFor::TargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P0, "the ability controller chooses every slot");
            target_slots
        }
        other => panic!("expected per-player target selection, got {other:?}"),
    }
}

fn assert_slots(runner: &GameRunner, expected: &[(PlayerId, &[ObjectId])]) {
    let offered = slots(runner);
    assert_eq!(
        offered.len(),
        expected.len() * 2,
        "one optional object slot per eligible seat"
    );
    for (pair, (seat, objects)) in offered.as_chunks::<2>().0.iter().zip(expected) {
        assert!(!pair[0].optional);
        assert_eq!(pair[0].legal_targets, [TargetRef::Player(*seat)]);
        assert!(pair[1].optional);
        assert_eq!(pair[1].legal_targets.len(), objects.len());
        assert!(objects
            .iter()
            .all(|id| pair[1].legal_targets.contains(&TargetRef::Object(*id))));
    }
}

fn choose(runner: &mut GameRunner, target: Option<TargetRef>) {
    runner
        .act(GameAction::ChooseTarget { target })
        .expect("choose target");
}

fn choose_seats(runner: &mut GameRunner, picks: &[(PlayerId, Option<ObjectId>)]) {
    for (seat, target) in picks {
        let (offered, selection) = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => (target_slots, selection),
            other => panic!("expected an object choice for {seat:?}, got {other:?}"),
        };
        assert!(
            selection.current_slot % 2 == 1,
            "player headers are automatic"
        );
        assert_eq!(
            offered[selection.current_slot - 1].legal_targets,
            [TargetRef::Player(*seat)]
        );
        choose(runner, target.map(TargetRef::Object));
    }
}

fn announce_trigger(runner: &mut GameRunner) {
    for _ in 0..16 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            return;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "expected an ETB or chapter trigger"
        );
        pass(runner);
    }
    panic!("trigger did not announce targets");
}

fn targets(runner: &GameRunner, source: ObjectId) -> (ObjectId, Vec<TargetRef>) {
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == source)
        .expect("ability on stack");
    (
        entry.id,
        declared_targets_in_chain(entry.ability().expect("resolved ability payload")),
    )
}

fn resolved(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(
        |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == id),
    )
}

fn effect_ran(events: &[GameEvent], source: ObjectId, expected: EffectKind) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind,
                source_id,
                ..
            } if *source_id == source && *kind == expected
        )
    })
}

fn chosen_group_reader(ability: &ResolvedAbility) -> &ResolvedAbility {
    let group = ability.declares_chosen_group.expect("declared group");
    std::iter::successors(ability.sub_ability.as_deref(), |node| {
        node.sub_ability.as_deref()
    })
    .find(|node| node.reads_chosen_group == Some(group))
    .expect("chosen-group reader")
}

fn graveyard_creature(scenario: &mut GameScenario, seat: PlayerId) -> ObjectId {
    printed(scenario, seat, "Grizzly Bears", Zone::Graveyard)
}

#[test]
fn afterlife_announces_and_moves_one_creature_per_seat() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, AFTERLIFE, Zone::Hand);
    let [own, first, second] = [P0, P1, P2].map(|seat| graveyard_creature(&mut scenario, seat));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P0, &[own]), (P1, &[first]), (P2, &[second])]);
    assert!(runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(first)),
        })
        .is_err());
    choose_afterlife(
        &mut runner,
        &[(P0, Some(own)), (P1, Some(first)), (P2, Some(second))],
    );
    let (entry, picks) = targets(&runner, spell);
    assert_eq!(picks, [own, first, second].map(TargetRef::Object));
    assert!(resolved(&complete(&mut runner), entry));
    for id in [own, first, second] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&id].controller, P0);
    }
}

#[test]
fn afterlife_moves_the_later_pick_after_a_decline_and_empty_seat() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, AFTERLIFE, Zone::Hand);
    let own = graveyard_creature(&mut scenario, P0);
    let later = graveyard_creature(&mut scenario, P2);
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P0, &[own]), (P2, &[later])]);
    choose_afterlife(&mut runner, &[(P0, None), (P2, Some(later))]);
    let (entry, picks) = targets(&runner, spell);
    assert_eq!(picks, [TargetRef::Object(later)]);
    assert!(resolved(&complete(&mut runner), entry));
    assert_eq!(runner.state().objects[&own].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&later].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&later].controller, P0);
}

fn afterlife_departure_witness(choose_survivor: bool, return_departed: bool) {
    let mut scenario = table(2, Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, AFTERLIFE, Zone::Hand);
    let survivor = graveyard_creature(&mut scenario, P0);
    let departed = graveyard_creature(&mut scenario, P1);
    let revival = printed(&mut scenario, P0, "Noxious Revival", Zone::Hand);
    let scour = printed(&mut scenario, P0, "Thought Scour", Zone::Hand);
    printed(&mut scenario, P0, "Island", Zone::Library);
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P0, &[survivor]), (P1, &[departed])]);
    choose_afterlife(
        &mut runner,
        &[
            (P0, choose_survivor.then_some(survivor)),
            (P1, Some(departed)),
        ],
    );
    let (entry, _) = targets(&runner, spell);
    cast(&mut runner, revival);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    choose(&mut runner, Some(TargetRef::Object(departed)));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PhyrexianPayment { player: P0, .. }
    ));
    runner
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        })
        .expect("pay the Phyrexian shard");
    for _ in 0..12 {
        if runner.state().objects[&departed].zone == Zone::Library {
            break;
        }
        pass(&mut runner);
    }
    assert_eq!(runner.state().objects[&departed].zone, Zone::Library);
    if return_departed {
        runner.cast(scour).target_player(P1).commit();
        for _ in 0..12 {
            if runner.state().objects[&departed].zone == Zone::Graveyard {
                break;
            }
            pass(&mut runner);
        }
        assert_eq!(runner.state().objects[&departed].zone, Zone::Graveyard);
    }
    if choose_survivor {
        let state = runner.state();
        let ability = state
            .stack
            .iter()
            .find(|item| item.id == entry)
            .and_then(|item| item.ability())
            .expect("Afterlife still on stack");
        let validated = validate_targets_in_chain(state, ability);
        // CR 608.2b: the mover receives only the validated part of the group.
        // Its origin-zone check also excludes the departed card, so inspect
        // the validated reader itself to isolate this binding.
        assert_eq!(
            chosen_group_reader(&validated).targets,
            [TargetRef::Object(survivor)]
        );
    }
    let events = complete(&mut runner);
    assert!(resolved(&events, entry));
    assert_eq!(
        effect_ran(&events, spell, EffectKind::ChangeZoneAll),
        choose_survivor
    );
    assert_eq!(
        runner.state().objects[&survivor].zone,
        if choose_survivor {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        }
    );
    assert_eq!(
        runner.state().objects[&departed].zone,
        if return_departed {
            Zone::Graveyard
        } else {
            Zone::Library
        }
    );
}

#[test]
fn afterlife_moves_only_the_surviving_target() {
    afterlife_departure_witness(true, false);
}

#[test]
fn afterlife_does_not_resolve_with_all_announced_targets_gone() {
    afterlife_departure_witness(false, false);
}

#[test]
fn afterlife_cannot_move_a_card_that_left_and_returned() {
    afterlife_departure_witness(true, true);
}

#[test]
fn afterlife_resolves_when_every_seat_declines() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, AFTERLIFE, Zone::Hand);
    let [own, other] = [P0, P1].map(|seat| graveyard_creature(&mut scenario, seat));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P0, &[own]), (P1, &[other])]);
    choose_afterlife(&mut runner, &[(P0, None), (P1, None)]);
    let (entry, picks) = targets(&runner, spell);
    assert!(picks.is_empty());
    let events = complete(&mut runner);
    assert!(resolved(&events, entry));
    assert!(effect_ran(&events, spell, EffectKind::ChangeZoneAll));
    assert_eq!(
        [own, other].map(|id| runner.state().objects[&id].zone),
        [Zone::Graveyard; 2]
    );
}

fn kitesail_rider_witness(remove_source: bool, decline: bool, change_controller: bool) {
    let mut scenario = table(3, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let own = printed(&mut scenario, P0, "Sol Ring", Zone::Battlefield);
    let other = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let spare = printed(&mut scenario, P1, "Walking Corpse", Zone::Battlefield);
    let third = printed(&mut scenario, P2, "Grizzly Bears", Zone::Battlefield);
    let bolt = printed(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let ray = printed(&mut scenario, P0, "Ray of Command", Zone::Hand);
    let mut runner = scenario.build();
    cast(&mut runner, kitesail);
    announce_trigger(&mut runner);
    assert_slots(
        &runner,
        &[(P0, &[own]), (P1, &[other, spare]), (P2, &[third])],
    );
    choose_seats(
        &mut runner,
        &[
            (P0, (!decline).then_some(own)),
            (P1, (!decline).then_some(other)),
            (P2, None),
        ],
    );
    let (entry, picks) = targets(&runner, kitesail);
    assert_eq!(
        picks,
        if decline {
            vec![]
        } else {
            vec![TargetRef::Object(own), TargetRef::Object(other)]
        }
    );
    if remove_source {
        runner.cast(bolt).target_object(kitesail).commit();
    }
    if change_controller {
        runner.cast(ray).target_object(other).commit();
    }
    let events = complete(&mut runner);
    assert!(resolved(&events, entry));
    assert!(effect_ran(&events, kitesail, EffectKind::GenericEffect));
    let source_in_play = runner.state().objects[&kitesail].zone == Zone::Battlefield;
    assert_eq!(source_in_play, !remove_source);
    if change_controller {
        assert_eq!(runner.state().objects[&other].controller, P0);
    }
    for (id, affected) in [
        (own, !remove_source && !decline),
        (other, !remove_source && !decline && !change_controller),
        (spare, false),
        (third, false),
    ] {
        let object = &runner.state().objects[&id];
        if affected {
            assert_treasure_rider(object);
        } else {
            assert_eq!(object.card_types, object.base_card_types);
            assert_eq!(object.abilities, object.base_abilities);
        }
        assert_eq!(runner.state().transient_continuous_effects.iter().any(|effect| {
            effect.source_id == kitesail && matches!(effect.affected, TargetFilter::SpecificObject { id: target } if target == id)
        }), affected, "rider population for {id:?}");
    }
}

fn assert_treasure_rider(chosen: &GameObject) {
    assert_eq!(chosen.card_types.core_types, [CoreType::Artifact]);
    assert_eq!(chosen.card_types.subtypes, ["Treasure"]);
    let [ability] = chosen.abilities.as_slice() else {
        panic!("expected exactly one Treasure mana ability");
    };
    assert!(matches!(
        ability.effect.as_ref(),
        Effect::Mana {
            produced: ManaProduction::AnyOneColor { .. },
            ..
        }
    ));
    assert_eq!(
        ability.cost,
        Some(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        })
    );
}

const TREASURE_TEXT: &str = "{T}, Sacrifice ~: Add one mana of any color";

fn resolve_kitesail(
    runner: &mut GameRunner,
    kitesail: ObjectId,
    eligible: &[ObjectId],
    chosen: ObjectId,
) {
    cast(runner, kitesail);
    announce_trigger(runner);
    assert_slots(runner, &[(P0, eligible)]);
    choose_seats(runner, &[(P0, Some(chosen))]);
    let (entry, picks) = targets(runner, kitesail);
    assert_eq!(picks, [TargetRef::Object(chosen)]);
    assert!(resolved(&complete(runner), entry));
    // CR 113.10 + CR 613.1f: the single remaining activation is a grant.
    let obj = &runner.state().objects[&chosen];
    assert_treasure_rider(obj);
    assert_eq!(
        obj.activated_ability_provenance(0),
        AbilityProvenance::Granted
    );
    assert_eq!(obj.abilities[0].description.as_deref(), Some(TREASURE_TEXT));
}

fn mana_preview(state: &GameState, id: ObjectId) -> serde_json::Value {
    assert!(state.stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    let actions = legal_actions_for_viewer(state, P0).2;
    assert!(
        actions[&id].iter().any(|action| matches!(action,
            GameAction::ActivateAbility { source_id, ability_index: 0, .. } if *source_id == id
        )),
        "expected an offered mana activation on {id:?}"
    );
    let wire = serde_json::to_value(ClientGameStateRef::wrap(state, Some(P0))).unwrap();
    wire["derived"]["activation_preview_text"][id.0.to_string()].clone()
}

#[test]
fn activation_preview_kitesail_bonesplitter_shows_granted_equip_matching_print() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        std::iter::repeat_n(ManaType::Colorless, 6)
            .chain([ManaType::Blue, ManaType::Red])
            .map(|kind| ManaUnit::new(kind, ObjectId(9900), false, vec![]))
            .collect(),
    );
    let axe = printed(&mut scenario, P0, "Bonesplitter", Zone::Hand);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let brawl = printed(&mut scenario, P0, "Bludgeon Brawl", Zone::Hand);
    let mut runner = scenario.build();
    let db = shared_card_db().unwrap();
    let faces = ["Bonesplitter", KITESAIL, "Bludgeon Brawl"]
        .map(|name| db.get_face_by_name(name).unwrap().clone());
    install_synthetic_card_db(runner.state_mut(), &faces);
    let image = runner.state().objects[&axe].printed_ref.clone().unwrap();

    runner.cast(axe).resolve();
    resolve_kitesail(&mut runner, kitesail, &[axe], axe);
    assert_eq!(
        mana_preview(runner.state(), axe),
        serde_json::json!({"0": TREASURE_TEXT})
    );
    assert!(!legal_actions_for_viewer(runner.state(), P0).2[&axe]
        .iter()
        .any(|action| {
            matches!(
                action,
                GameAction::ActivateAbility {
                    ability_index: 1,
                    ..
                }
            )
        }));

    // CR 613.1f + CR 613.7: Brawl grants Equip after Kitesail removed the printed ability.
    runner.cast(brawl).resolve();
    let state = runner.state();
    assert_eq!(state.players[0].mana_pool.total(), 1);
    let view = ClientGameStateRef::wrap(state, Some(P0));
    let visible = &view.state().objects[&axe];
    assert!(visible.display_visible_to_viewer);
    assert_eq!(visible.printed_ref.as_ref(), Some(&image));
    assert_eq!(visible.abilities.len(), 1);
    assert!(
        legal_actions_for_viewer(state, P0).2[&axe].contains(&GameAction::ActivateAbility {
            source_id: axe,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
    );
    // CR 202.3 + CR 702.6a: the new Equip costs the same {1} shown on the image.
    assert_eq!(
        mana_preview(state, axe),
        serde_json::json!({"0": TREASURE_TEXT, "1": "Equip {1}"})
    );

    runner.activate(axe, 1).target_object(kitesail).resolve();
    assert!(runner.state().players[0].mana_pool.is_empty());
    assert_eq!(
        runner.state().objects[&axe].attached_to,
        Some(AttachTarget::Object(kitesail))
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn activation_preview_explains_only_the_chosen_doll_while_kitesail_remains() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let spare = printed(&mut scenario, P0, "Twitching Doll", Zone::Battlefield);
    let chosen = printed(&mut scenario, P0, "Twitching Doll", Zone::Battlefield);
    let bolt = printed(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let mut runner = scenario.build();
    let db = shared_card_db().unwrap();
    let faces = [KITESAIL, "Twitching Doll", "Lightning Bolt"]
        .map(|name| db.get_face_by_name(name).unwrap().clone());
    install_synthetic_card_db(runner.state_mut(), &faces);
    let image = runner.state().objects[&chosen].printed_ref.clone().unwrap();
    let printed = faces[1].abilities.as_slice();
    assert_eq!(printed.len(), 2);
    assert!(mana_preview(runner.state(), chosen).is_null());

    resolve_kitesail(&mut runner, kitesail, &[spare, chosen], chosen);
    for id in [chosen, spare] {
        assert_eq!(
            runner.state().objects[&id].printed_ref.as_ref(),
            Some(&image)
        );
    }
    assert_eq!(runner.state().objects[&spare].abilities.as_slice(), printed);
    assert!(mana_preview(runner.state(), spare).is_null());
    assert_eq!(
        mana_preview(runner.state(), chosen),
        serde_json::json!({"0": TREASURE_TEXT})
    );

    // CR 704.5g + CR 611.2a: lethal damage removes the source and ends the grant.
    runner.cast(bolt).target_object(kitesail).resolve();
    assert_eq!(runner.state().objects[&kitesail].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&chosen].abilities.as_slice(),
        printed
    );
    assert!(mana_preview(runner.state(), chosen).is_null());
}

#[test]
fn activation_preview_shows_only_the_public_grant_on_a_face_down_permanent() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let machine = printed(&mut scenario, P0, "Proteus Machine", Zone::Hand);
    let mut runner = scenario.build();
    let db = shared_card_db().unwrap();
    let faces =
        [KITESAIL, "Proteus Machine"].map(|name| db.get_face_by_name(name).unwrap().clone());
    install_synthetic_card_db(runner.state_mut(), &faces);

    // CR 702.37c: morph resolves as a face-down creature with no text.
    runner
        .cast(machine)
        .casting_variant(CastingVariant::FaceDown)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    assert!(runner.state().objects[&machine].face_down);
    let before = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(P1))).unwrap();
    assert!(before["derived"]["activation_preview_text"][machine.0.to_string()].is_null());

    resolve_kitesail(&mut runner, kitesail, &[machine], machine);
    let state = runner.state();
    let preview = mana_preview(state, machine);
    // CR 708.5 + CR 613.1f: the opponent sees the granted ability while the card stays hidden.
    let opponent = ClientGameStateRef::wrap(state, Some(P1));
    let hidden = &opponent.state().objects[&machine];
    assert!(hidden.face_down);
    assert_eq!(hidden.name, HIDDEN_CARD_NAME);
    assert!(hidden.printed_ref.is_none());
    assert!(hidden.back_face.is_none());
    let wire = serde_json::to_value(opponent).unwrap();
    assert_eq!(preview, serde_json::json!({"0": TREASURE_TEXT}));
    assert_eq!(
        wire["derived"]["activation_preview_text"][machine.0.to_string()],
        preview
    );
}

#[test]
fn activation_preview_compares_the_grant_only_with_a_visible_manifested_card() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let summons = printed(&mut scenario, P0, "Soul Summons", Zone::Hand);
    let petal = printed(&mut scenario, P0, "Lotus Petal", Zone::Library);
    let mut runner = scenario.build();
    let db = shared_card_db().unwrap();
    let faces = [KITESAIL, "Soul Summons", "Lotus Petal"]
        .map(|name| db.get_face_by_name(name).unwrap().clone());
    install_synthetic_card_db(runner.state_mut(), &faces);
    let image = runner.state().objects[&petal].printed_ref.clone().unwrap();

    // CR 701.40a: manifest puts the top card onto the battlefield face down.
    runner.cast(summons).resolve();
    let manifested = &runner.state().objects[&petal];
    assert_eq!(manifested.zone, Zone::Battlefield);
    assert!(manifested.face_down);
    assert!(manifested.abilities.is_empty());

    resolve_kitesail(&mut runner, kitesail, &[petal], petal);
    let state = runner.state();
    // CR 708.5: only the controller can see Lotus Petal's printed mana ability here.
    let controller = ClientGameStateRef::wrap(state, Some(P0));
    let visible = &controller.state().objects[&petal];
    assert!(visible.face_down && visible.display_visible_to_viewer);
    assert_eq!(visible.printed_ref.as_ref(), Some(&image));

    let opponent = ClientGameStateRef::wrap(state, Some(P1));
    let hidden = &opponent.state().objects[&petal];
    assert!(hidden.face_down && !hidden.display_visible_to_viewer);
    assert_eq!(hidden.name, HIDDEN_CARD_NAME);
    assert!(hidden.printed_ref.is_none());
    let wire = serde_json::to_value(opponent).unwrap();
    assert_eq!(
        wire["derived"]["activation_preview_text"][petal.0.to_string()],
        serde_json::json!({"0": TREASURE_TEXT})
    );
    assert_eq!(mana_preview(state, petal), serde_json::Value::Null);
}

#[test]
fn activation_preview_keeps_the_grant_compact_on_a_treasure_image() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let rich = printed(&mut scenario, P0, "Strike It Rich", Zone::Hand);
    let mut runner = scenario.build();
    let db = shared_card_db().unwrap();
    let faces = [KITESAIL, "Strike It Rich"].map(|name| db.get_face_by_name(name).unwrap().clone());
    install_synthetic_card_db(runner.state_mut(), &faces);

    runner.cast(rich).resolve();
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.battlefield.len(), 1);
    let treasure = state.battlefield[0];
    let token = &state.objects[&treasure];
    assert!(token.is_token && !token.tapped);
    let image = token.token_image_ref.clone().unwrap();
    let preset = known_token_preset_by_id(&image.preset_id).unwrap();
    assert_eq!(preset.token_image_ref.as_ref(), Some(&image));
    // CR 111.10a: the Treasure's image already describes this mana ability.
    assert_eq!(
        preset.rules_text.as_deref(),
        Some("{T}, Sacrifice this token: Add one mana of any color.")
    );
    resolve_kitesail(&mut runner, kitesail, &[treasure], treasure);
    assert_eq!(
        runner.state().objects[&treasure].token_image_ref.as_ref(),
        Some(&image)
    );
    assert!(mana_preview(runner.state(), treasure).is_null());

    let mut no_image = runner.state().clone();
    no_image.objects.get_mut(&treasure).unwrap().token_image_ref = None;
    assert_eq!(
        mana_preview(&no_image, treasure),
        serde_json::json!({"0": TREASURE_TEXT})
    );
}

#[test]
fn kitesail_replaces_card_types_and_dinas_controller_can_use_the_rider() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let dina = printed(&mut scenario, P1, "Dina, Soul Steeper", Zone::Battlefield);
    let pick = printed(&mut scenario, P2, "Goldvein Pick", Zone::Battlefield);
    let mut runner = scenario.build();
    cast(&mut runner, kitesail);
    announce_trigger(&mut runner);
    assert_eq!(runner.state().objects[&kitesail].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&dina].card_types.core_types,
        [CoreType::Creature]
    );
    assert_eq!(
        runner.state().objects[&pick].card_types.subtypes,
        ["Equipment"]
    );
    assert_slots(&runner, &[(P1, &[dina]), (P2, &[pick])]);
    choose_seats(&mut runner, &[(P1, Some(dina)), (P2, Some(pick))]);
    let (entry, picks) = targets(&runner, kitesail);
    assert_eq!(picks, [dina, pick].map(TargetRef::Object));
    let events = complete(&mut runner);
    assert!(resolved(&events, entry));
    assert!(effect_ran(&events, kitesail, EffectKind::GenericEffect));
    let dina_object = &runner.state().objects[&dina];
    assert_eq!(dina_object.controller, P1);
    assert_treasure_rider(dina_object);
    assert_eq!(dina_object.card_types.supertypes, [Supertype::Legendary]);
    assert_treasure_rider(&runner.state().objects[&pick]);

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ));
    pass(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1, .. }
    ));
    runner
        .act(GameAction::ActivateAbility {
            source_id: dina,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Dina's controller activates her Treasure mana ability");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P1, .. }
    ));
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        })
        .expect("choose green mana");
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&dina].zone, Zone::Graveyard);
    let mana: Vec<_> = runner.state().players[1].mana_pool.units().collect();
    assert_eq!(mana.len(), 1);
    assert_eq!((mana[0].color, mana[0].source_id), (ManaType::Green, dina));
}

#[test]
fn kitesail_rider_ends_when_its_source_leaves_after_resolution() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let creature = printed(&mut scenario, P1, "Dina, Soul Steeper", Zone::Battlefield);
    let bolt = printed(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let mut runner = scenario.build();
    let printed_types = runner.state().objects[&creature].card_types.clone();
    let printed_abilities = runner.state().objects[&creature].abilities.clone();
    assert!(!printed_abilities.is_empty());

    cast(&mut runner, kitesail);
    announce_trigger(&mut runner);
    assert_slots(&runner, &[(P1, &[creature])]);
    choose_seats(&mut runner, &[(P1, Some(creature))]);
    let (entry, picks) = targets(&runner, kitesail);
    assert_eq!(picks, [TargetRef::Object(creature)]);
    let events = complete(&mut runner);
    assert!(resolved(&events, entry));
    assert_treasure_rider(&runner.state().objects[&creature]);

    runner.cast(bolt).target_object(kitesail).commit();
    complete(&mut runner);
    assert_eq!(runner.state().objects[&kitesail].zone, Zone::Graveyard);
    let creature = &runner.state().objects[&creature];
    assert_eq!(creature.zone, Zone::Battlefield);
    assert_eq!(creature.card_types, printed_types);
    assert_eq!(creature.abilities, printed_abilities);
}

#[test]
fn kitesail_affects_only_its_chosen_permanents() {
    kitesail_rider_witness(false, false, false);
}

#[test]
fn kitesail_applies_no_rider_after_its_source_leaves() {
    kitesail_rider_witness(true, false, false);
}

#[test]
fn kitesail_original_trigger_applies_no_rider_after_cloudshift() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let kitesail = printed(&mut scenario, P0, KITESAIL, Zone::Hand);
    let ring = printed(&mut scenario, P1, "Sol Ring", Zone::Battlefield);
    let cloudshift = printed(&mut scenario, P0, "Cloudshift", Zone::Hand);
    let mut runner = scenario.build();
    cast(&mut runner, kitesail);
    announce_trigger(&mut runner);
    assert_slots(&runner, &[(P1, &[ring])]);
    choose_seats(&mut runner, &[(P1, Some(ring))]);
    let (original, picks) = targets(&runner, kitesail);
    assert_eq!(picks, [TargetRef::Object(ring)]);
    let original_incarnation = runner.state().objects[&kitesail].incarnation;
    let ring_types = runner.state().objects[&ring].card_types.clone();
    let ring_abilities = runner.state().objects[&ring].abilities.clone();

    runner.cast(cloudshift).target_object(kitesail).commit();
    announce_trigger(&mut runner);
    assert_eq!(runner.state().objects[&cloudshift].zone, Zone::Graveyard);
    let returned = &runner.state().objects[&kitesail];
    assert_eq!(returned.zone, Zone::Battlefield);
    // CR 400.7: Cloudshift returns a new incarnation at the same storage ID.
    assert_ne!(returned.incarnation, original_incarnation);
    assert_slots(&runner, &[(P1, &[ring])]);
    choose_seats(&mut runner, &[(P1, None)]);
    let returned_trigger = runner
        .state()
        .stack
        .last()
        .expect("returned Kitesail's trigger");
    assert_eq!(returned_trigger.source_id, kitesail);
    assert_ne!(returned_trigger.id, original);
    assert!(declared_targets_in_chain(returned_trigger.ability().unwrap()).is_empty());
    let returned_id = returned_trigger.id;
    assert_eq!(runner.state().stack.len(), 2);
    let returned_events = resolve_to_stack_depth(&mut runner, 1);
    assert!(resolved(&returned_events, returned_id));
    assert!(!resolved(&returned_events, original));

    let state = runner.state();
    let original_entry = state.stack.last().expect("original trigger still on stack");
    assert_eq!(original_entry.id, original);
    let validated = validate_targets_in_chain(state, original_entry.ability().unwrap());
    assert_eq!(
        chosen_group_reader(&validated).targets,
        [TargetRef::Object(ring)]
    );
    let next_effect_id = state.next_continuous_effect_id;
    let events = complete(&mut runner);
    assert!(resolved(&events, original));
    assert!(effect_ran(&events, kitesail, EffectKind::GenericEffect));
    // CR 400.7 + CR 611.2b: the original source is gone, so the rider never starts.
    assert_eq!(runner.state().next_continuous_effect_id, next_effect_id);
    assert!(
        !runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|effect| {
                effect.source_id == kitesail
                    && matches!(effect.affected, TargetFilter::SpecificObject { id } if id == ring)
            }),
        "the original trigger must leave Sol Ring unchanged"
    );
    assert_eq!(runner.state().objects[&ring].card_types, ring_types);
    assert_eq!(runner.state().objects[&ring].abilities, ring_abilities);
}

#[test]
fn kitesail_applies_no_rider_when_every_seat_declines() {
    kitesail_rider_witness(false, true, false);
}

#[test]
fn kitesail_excludes_a_chosen_permanent_that_changed_controller() {
    kitesail_rider_witness(false, false, true);
}

/// "For each player, choose up to one target creature card in that player's graveyard. Put those
/// cards onto the battlefield under your control." P0 chooses only P1's Grizzly Bears, and Deflecting
/// Swat changes that target to the creature card of `seat`. The final set holds at most one card for
/// each player either way (CR 115.7e), and the instruction that puts "those cards" onto the
/// battlefield reads the new target.
fn afterlife_retarget_restamps_the_reader(seat: PlayerId) {
    use engine::types::identifiers::ObjectIncarnationRef;

    let mut scenario = table(2, Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, AFTERLIFE, Zone::Hand);
    let swat = printed(&mut scenario, P0, "Deflecting Swat", Zone::Hand);
    let own = graveyard_creature(&mut scenario, P0);
    let original = graveyard_creature(&mut scenario, P1);
    let replacement = printed(&mut scenario, P1, "Walking Corpse", Zone::Graveyard);
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P0, &[own]), (P1, &[original, replacement])]);
    choose_afterlife(&mut runner, &[(P0, None), (P1, Some(original))]);
    let (entry, _) = targets(&runner, spell);
    runner.cast(swat).target_object(entry).commit();
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                pass(&mut runner);
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .unwrap();
            }
            WaitingFor::RetargetChoice { .. } => break,
            ref other => panic!("unexpected Swat state {other:?}"),
        }
    }
    let WaitingFor::RetargetChoice {
        current_targets,
        slot_pools,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Swat must ask for new targets");
    };
    assert_eq!(current_targets, &[TargetRef::Object(original)]);
    for offered in [own, replacement] {
        assert!(slot_pools[0].contains(&TargetRef::Object(offered)));
    }
    let chosen = if seat == P0 { own } else { replacement };
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Object(chosen))],
        })
        .expect("one creature card in one player's graveyard");
    let ability = runner
        .state()
        .stack
        .iter()
        .find(|item| item.id == entry)
        .and_then(|item| item.ability())
        .expect("Afterlife still on stack for reader inspection");
    let reader = chosen_group_reader(ability);
    assert_eq!(reader.targets, [TargetRef::Object(chosen)]);
    assert_eq!(
        reader.target_pin_at(0),
        Some(ObjectIncarnationRef::from_object(
            &runner.state().objects[&chosen]
        ))
    );
    assert!(resolved(&complete(&mut runner), entry));
    for card in [own, original, replacement] {
        let zone = if card == chosen {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(runner.state().objects[&card].zone, zone, "{card:?}");
    }
}

#[test]
fn afterlife_retarget_restamps_the_reader_with_the_same_seat_replacement() {
    afterlife_retarget_restamps_the_reader(P1);
}

#[test]
fn afterlife_retarget_restamps_the_reader_with_another_seats_replacement() {
    afterlife_retarget_restamps_the_reader(P0);
}
