//! Optional prompts as delivered to each seat, including the suspended resolution.
use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::engine::apply;
use engine::game::interaction::bind_interaction_authority;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::authorized_submitters;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{
    AbilityCost, ControllerRef, Effect, StaticDefinition, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::display_only::rules_projection;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{
    ActivePlayerControl, AutoMayChoice, CastPaymentMode, GameState, MayTriggerAutoChoiceScope,
    PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;
use serde_json::{json, Value};

fn card(s: &mut GameScenario, p: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(p, name, zone, shared_card_db().unwrap())
}
fn mana(s: &mut GameScenario, color: ManaType, n: usize) {
    s.with_mana_pool(
        P0,
        (0..n)
            .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
}
fn hydrate(state: &mut GameState) {
    let db = shared_card_db().unwrap();
    engine::game::rehydrate_game_from_card_db(state, db);
    let names = state.objects.values().map(|o| o.name.clone()).collect();
    let subset =
        engine::database::card_db::CardDatabase::from_json_str(&db.export_subset_json(&names))
            .unwrap();
    engine::game::install_card_db(state, std::sync::Arc::new(subset));
}

fn build(s: GameScenario) -> GameRunner {
    let mut r = s.build();
    hydrate(r.state_mut());
    r
}
fn wire(state: &GameState, viewer: Option<PlayerId>) -> Value {
    let envelope = serde_json::to_value(ClientGameStateRef::wrap(state, viewer)).unwrap();
    assert!(envelope["state"]
        .get("arranged_libraries_this_resolution")
        .is_none());
    assert!(!envelope.to_string().contains("printed_clause"));
    let filtered = envelope["state"].to_string();
    for key in ["pending_look", "predecessor_look", "completed_look"] {
        assert!(!filtered.contains(key), "leaked {key}");
    }
    envelope
}

fn steps(view: &Value, look: Option<(Value, u32)>, draw: Option<Value>) {
    let done: Vec<_> = look
        .into_iter()
        .map(|(library, count)| json!({"type":"LookAtTop","library":library,"count":count}))
        .collect();
    let later: Vec<_> = draw
        .into_iter()
        .map(|player| json!({"type":"Draw","player":player,"count":1}))
        .collect();
    assert_eq!(view["done_steps"], json!(done));
    assert_eq!(view["later_steps"], json!(later));
}
fn own_steps(view: &Value, count: u32) {
    let you = json!({"type":"You"});
    steps(view, (count > 0).then(|| (you.clone(), count)), Some(you));
}
fn choice(r: &GameRunner, seat: PlayerId) -> Value {
    let state = r.state();
    for viewer in std::iter::once(None).chain(
        state
            .players
            .iter()
            .map(|p| p.id)
            .filter(|&p| p != seat)
            .map(Some),
    ) {
        assert!(wire(state, viewer)["derived"]
            .get("choice_presentation")
            .is_none());
    }
    let envelope = wire(state, Some(seat));
    let view = &envelope["derived"]["choice_presentation"];
    assert!(
        view.is_object(),
        "expected presentation for {seat:?} at {:?}",
        state.waiting_for
    );
    if !matches!(
        view["question"]["type"].as_str(),
        Some("ShuffleLibrary" | "DrawCards")
    ) {
        assert!(view.get("rules_text").is_none());
    }
    view.clone()
}
fn generic(r: &GameRunner, seat: PlayerId) {
    let view = choice(r, seat);
    steps(&view, None, None);
    let description = match &r.state().waiting_for {
        WaitingFor::OptionalEffectChoice { description, .. }
        | WaitingFor::OpponentMayChoice { description, .. } => description,
        other => panic!("expected optional prompt, got {other:?}"),
    };
    assert_eq!(
        view["question"],
        json!({"type":"Generic","description":description})
    );
    assert_eq!(view.get("default_answer"), Some(&Value::Null));
    assert_eq!(view["outcomes"][0]["label"]["type"], "Accept");
    assert_eq!(view["outcomes"][1]["label"]["type"], "Decline");
}
fn decide(r: &mut GameRunner, accept: bool) -> Vec<GameEvent> {
    r.act(GameAction::DecideOptionalEffect { accept })
        .unwrap()
        .events
}
fn arrange(r: &mut GameRunner) -> Vec<ObjectId> {
    let WaitingFor::DigChoice { cards, .. } = &r.state().waiting_for else {
        panic!("{:?}", r.state().waiting_for)
    };
    let mut cards = cards.clone();
    cards.reverse();
    r.act(GameAction::SelectCards {
        cards: cards.clone(),
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ));
    cards
}
fn ponder(n: usize, suppressed: bool) -> (GameRunner, Vec<ObjectId>) {
    ponder_with_graveyard(n, suppressed, &[])
}
fn ponder_with_graveyard(
    n: usize,
    suppressed: bool,
    graveyard: &[&str],
) -> (GameRunner, Vec<ObjectId>) {
    let mut s = GameScenario::new();
    for name in graveyard {
        card(&mut s, P0, name, Zone::Graveyard);
    }
    s.at_phase(Phase::PreCombatMain);
    let spell = card(&mut s, P0, "Ponder", Zone::Hand);
    for name in ["Forest", "Island", "Mountain", "Plains"]
        .into_iter()
        .take(n)
    {
        card(&mut s, P0, name, Zone::Library);
    }
    if suppressed {
        // No printed fixture has this static. Install it on a permanent before casting.
        s.add_creature(P0, "Shuffle prohibition", 1, 1)
            .with_static_definition(
                StaticDefinition::new(StaticMode::Other("CantShuffle".into())).affected(
                    TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
                ),
            );
    }
    mana(&mut s, ManaType::Blue, 1);
    let mut r = build(s);
    r.cast(spell).commit();
    r.advance_until_stack_empty();
    let cards = arrange(&mut r);
    (r, cards)
}
fn shuffle(view: &Value, library: Value, tones: [&str; 2]) {
    assert_eq!(
        view["question"],
        json!({"type":"ShuffleLibrary","library":library})
    );
    assert_eq!(view["default_answer"], json!({"type":"Decline"}));
    assert_eq!(
        view["outcomes"],
        json!([
            {"answer":{"type":"Decline"},"label":{"type":"KeepLibraryOrder"},"tone":tones[0],"remembered_label":null},
            {"answer":{"type":"Accept"},"label":{"type":"ShuffleLibrary","library":library},"tone":tones[1],"remembered_label":null}
        ])
    );
}
#[test]
fn ponder_decline_preserves_the_selected_order() {
    let (mut r, cards) = ponder(4, false);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("ponder".into())).unwrap();
    let view = choice(&r, P0);
    own_steps(&view, 3);
    assert_eq!(view["source"]["name"], "Ponder");
    assert_eq!(view["rules_text"]["highlighted"], "You may shuffle.");
    assert!(view["interaction_id"].is_string());
    assert_eq!(view, choice(&r, P0));
    shuffle(&view, json!({"type":"You"}), ["safe", "discards"]);
    decide(&mut r, false);
    assert!(r.state().players[0].hand.contains(&cards[0]));
    assert_eq!(
        r.state()
            .library_of(P0)
            .iter()
            .take(2)
            .copied()
            .collect::<Vec<_>>(),
        cards[1..]
    );
    assert!(r.state().arranged_libraries_this_resolution.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}
#[test]
fn arranged_library_survives_save_but_never_changes_rules_identity() {
    let (r, _) = ponder(4, false);
    let state = r.state();
    assert!(state.arranged_libraries_this_resolution.get().contains(&P0));
    let mut restored: GameState =
        serde_json::from_slice(&serde_json::to_vec(state).unwrap()).unwrap();
    assert!(restored
        .arranged_libraries_this_resolution
        .get()
        .contains(&P0));
    let mut plain = state.clone();
    plain.arranged_libraries_this_resolution = Default::default();
    assert_eq!(state, &plain);
    assert_eq!(
        state.loop_fingerprint_for_test(),
        plain.loop_fingerprint_for_test()
    );
    assert_eq!(
        rules_projection(state).unwrap(),
        rules_projection(&plain).unwrap()
    );
    engine::game::rehydrate_game_from_card_db(&mut restored, shared_card_db().unwrap());
    let mut resumed = GameRunner::from_state(restored);
    shuffle(
        &choice(&resumed, P0),
        json!({"type":"You"}),
        ["safe", "discards"],
    );
    let events = decide(&mut resumed, true);
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::PlayerPerformedAction {
            action: PlayerActionKind::ShuffledLibrary,
            player_id: P0,
            ..
        }
    )));
    assert!(resumed
        .state()
        .arranged_libraries_this_resolution
        .is_empty());
}
#[test]
fn short_and_suppressed_libraries_are_neutral() {
    for (n, suppressed) in [(1, false), (4, true)] {
        let (mut r, cards) = ponder(n, suppressed);
        shuffle(&choice(&r, P0), json!({"type":"You"}), ["neutral"; 2]);
        assert_eq!(
            r.state()
                .arranged_libraries_this_resolution
                .get()
                .contains(&P0),
            suppressed
        );
        own_steps(&choice(&r, P0), n.min(3) as u32);
        if suppressed {
            let events = decide(&mut r, true);
            assert!(!events.iter().any(|e| matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )));
            assert!(r.state().players[0].hand.contains(&cards[0]));
        }
    }
}
#[test]
fn targeted_order_expires_before_the_next_look_only_spell() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let order = card(&mut s, P0, "Natural Selection", Zone::Hand);
    let look = card(&mut s, P0, "Visions", Zone::Hand);
    s.with_library_top(P1, &["Forest", "Island", "Mountain", "Swamp", "Plains"]);
    mana(&mut s, ManaType::Green, 1);
    mana(&mut s, ManaType::White, 5);
    let mut r = build(s);
    r.cast(order).target_player(P1).commit();
    r.advance_until_stack_empty();
    arrange(&mut r);
    let library = json!({"type":"Player","id":1});
    steps(&choice(&r, P0), Some((library.clone(), 3)), None);
    shuffle(&choice(&r, P0), library.clone(), ["safe", "discards"]);
    decide(&mut r, false);
    assert!(r.state().arranged_libraries_this_resolution.is_empty());
    r.cast(look).target_player(P1).commit();
    r.advance_until_stack_empty();
    steps(&choice(&r, P0), Some((library.clone(), 5)), None);
    shuffle(&choice(&r, P0), library, ["neutral"; 2]);
    assert!(r.state().arranged_libraries_this_resolution.is_empty());
}
fn control_turn(r: &mut GameRunner) {
    let state = r.state_mut();
    state.turn_decision_controller = Some(P1);
    state.turn_decision_control_timestamp = Some(1);
    state.active_full_turn_control = Some(ActivePlayerControl {
        controller: P1,
        timestamp: 1,
    });
}
#[test]
fn turn_control_names_the_library_relative_to_the_submitter() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P1, &["Plains", "Forest", "Mountain", "Swamp", "Island"]);
    let slaver = card(&mut s, P0, "Mindslaver", Zone::Battlefield);
    mana(&mut s, ManaType::Colorless, 4);
    card(&mut s, P1, "Island", Zone::Battlefield);
    let spell = card(&mut s, P1, "Ponder", Zone::Hand);
    let mut r = build(s);
    r.activate(slaver, 0)
        .target_player(P1)
        .pay_with(&[slaver])
        .resolve();
    for _ in 0..64 {
        if r.state().active_player == P1 && r.state().phase == Phase::PreCombatMain {
            break;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(
        (r.state().active_player, r.state().phase),
        (P1, Phase::PreCombatMain)
    );
    assert_eq!(r.state().turn_decision_controller, Some(P0));

    // CR 724.4 + CR 724.5: P0 sees P1's private look and makes P1's decisions.
    let card_id = r.state().objects[&spell].card_id;
    apply(
        r.state_mut(),
        P0,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    r.advance_until_stack_empty();
    assert_eq!(authorized_submitters(r.state()), [P0]);
    let visible = filter_state_for_viewer(r.state(), P0);
    let WaitingFor::DigChoice {
        player: P1,
        mut cards,
        ..
    } = visible.waiting_for
    else {
        panic!("expected P1's DigChoice in P0's view");
    };
    assert_eq!(
        cards
            .iter()
            .map(|id| visible.objects[id].name.as_str())
            .collect::<Vec<_>>(),
        ["Forest", "Mountain", "Swamp"]
    );
    cards.reverse();
    apply(
        r.state_mut(),
        P0,
        GameAction::SelectCards {
            cards: cards.clone(),
        },
    )
    .unwrap();
    assert!(r.state().library_of(P1).iter().take(3).eq(&cards));
    assert_eq!(authorized_submitters(r.state()), [P0]);
    let view = choice(&r, P0);
    let seat = json!({"type":"Player","id":1});
    steps(&view, Some((seat.clone(), 3)), Some(seat.clone()));
    shuffle(&view, seat, ["safe", "discards"]);
    assert_rules(&view, "Ponder", "You may shuffle.");
    assert_private(r.state());
    apply(
        r.state_mut(),
        P0,
        GameAction::DecideOptionalEffect { accept: false },
    )
    .unwrap();
    assert!(r.state().players[1].hand.contains(&cards[0]));
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}
#[test]
fn phelddagrif_target_is_the_drawer_and_cannot_see_the_returned_source() {
    for accept in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P1, &["Island"]);
        let source = card(&mut s, P0, "Phelddagrif", Zone::Battlefield);
        mana(&mut s, ManaType::Blue, 1);
        let mut r = build(s);
        r.activate(source, 2)
            .target_player(P1)
            .stop_at_optional()
            .resolve();
        let view = draw_prompt(&r, P1, P1, 1, None);
        assert_eq!(
            view["question"],
            json!({"type":"DrawCards","player":{"type":"You"},"count":1})
        );
        assert!(r.state().players[0].hand.contains(&source));
        assert!(
            wire(r.state(), Some(P1))["state"]["waiting_for"]["data"]["source_display_name"]
                .is_null()
        );
        assert!(view["source"].is_null());
        answer_draw(&mut r, P1, accept);
        finish_draw(&mut r);
        assert!(r.state().players[0].hand.contains(&source));
    }
}

fn combat_hit(source: Option<&str>, amount: u32) -> Value {
    json!({"type":"DamageDealt","data":{
        "source":source,"recipient":{"type":"Player"},"kind":"Combat","amount":amount
    }})
}

fn arrival(card: Value) -> Value {
    json!({"type":"ZoneChanged","data":{"card":card,"from":"Stack","to":"Battlefield"}})
}

fn resolve_targeted_trigger(r: &mut GameRunner, target: ObjectId) {
    if matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .unwrap();
    }
    r.advance_until_stack_empty();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
}

fn assert_arrival(r: &GameRunner, id: ObjectId, name: &str) {
    let event = arrival(json!({"type":"Named","data":name}));
    assert_eq!(
        choice(r, P0)["trigger_events"],
        json!([{"event":event,"player":P0,"object_id":id}])
    );
}

#[test]
fn soul_of_the_harvest_shows_the_cast_creature_arriving() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    card(&mut s, P0, "Soul of the Harvest", Zone::Battlefield);
    let creature = card(&mut s, P0, "Memnite", Zone::Hand);
    let draw = card(&mut s, P0, "Island", Zone::Library);
    let mut r = build(s);
    r.cast(creature).commit();
    r.advance_until_stack_empty();
    assert_arrival(&r, creature, "Memnite");
    decide(&mut r, true);
    assert!(r.state().players[0].hand.contains(&draw));
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn eternal_witness_shows_its_own_arrival() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let witness = card(&mut s, P0, "Eternal Witness", Zone::Hand);
    let target = card(&mut s, P0, "Island", Zone::Graveyard);
    mana(&mut s, ManaType::Green, 3);
    let mut r = build(s);
    r.cast(witness).commit();
    r.pass_both_players();
    resolve_targeted_trigger(&mut r, target);
    assert_arrival(&r, witness, "Eternal Witness");
    decide(&mut r, true);
    assert!(r.state().players[0].hand.contains(&target));
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn ink_eyes_shows_the_player_dealt_combat_damage() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let name = "Ink-Eyes, Servant of Oni";
    let attacker = card(&mut s, P0, name, Zone::Battlefield);
    let target = card(&mut s, P1, "Memnite", Zone::Graveyard);
    let mut r = build(s);
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    r.advance_to_phase(Phase::DeclareBlockers);
    if matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. }) {
        r.declare_blockers(&[]).unwrap();
    }
    r.combat_damage();
    resolve_targeted_trigger(&mut r, target);
    assert_eq!(
        choice(&r, P0)["trigger_events"],
        json!([{
            "event":combat_hit(Some(name), 5),"object_id":attacker,"player":P1
        }])
    );
    decide(&mut r, true);
    assert_eq!(r.state().objects[&target].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&target].controller, P0);
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

fn bident() -> GameRunner {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Forest", "Plains"]);
    card(&mut s, P0, "Bident of Thassa", Zone::Battlefield);
    let a = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let b = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let mut r = build(s);
    r.advance_to_combat();
    r.declare_attackers(&[(a, AttackTarget::Player(P1)), (b, AttackTarget::Player(P1))])
        .unwrap();
    r.advance_to_phase(Phase::DeclareBlockers);
    if matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. }) {
        r.declare_blockers(&[]).unwrap();
    }
    r.combat_damage();
    r.advance_until_stack_empty();
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                may_trigger_key: Some(_),
                ..
            }
        ),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(r.state().stack.len(), 1);
    r
}

#[test]
fn bident_draw_prompt_does_not_link_a_blinked_damage_source() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island"]);
    card(&mut s, P0, "Bident of Thassa", Zone::Battlefield);
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
    blink_bident_attacker(&mut build(s), bears, blink, None);
}

fn choose_clone_donor(r: &mut GameRunner, donor: ObjectId) {
    crate::support::assert_legacy_replacement(
        r.state(),
        engine::types::game_state::ReplacementChoiceKind::OptionalBranch,
    );
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::CopyTargetChoice { .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(donor)),
    })
    .unwrap();
}

#[test]
fn bident_draw_prompt_does_not_credit_a_blinked_clone_returning_as_memnite() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island"])
        .with_library_top(P1, &["Mountain"]);
    card(&mut s, P0, "Bident of Thassa", Zone::Battlefield);
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let memnite = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let clone = card(&mut s, P0, "Clone", Zone::Hand);
    let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
    mana(&mut s, ManaType::Blue, 4);
    let mut r = build(s);
    r.cast(clone).commit();
    r.pass_both_players();
    choose_clone_donor(&mut r, bears);
    advance_to_next_p0_turn(&mut r);
    assert_eq!(r.state().objects[&clone].name, "Grizzly Bears");
    blink_bident_attacker(&mut r, clone, blink, Some(memnite));
}

fn advance_to_end_without_attacks(r: &mut GameRunner) {
    r.advance_to_end_step();
    if matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. }) {
        r.declare_attackers(&[]).unwrap();
        r.advance_to_end_step();
    }
}

// CR 302.6: A creature must have been controlled since the turn began
// to attack or activate an ability with a tap symbol.
fn advance_to_next_p0_turn(r: &mut GameRunner) {
    for _ in 0..2 {
        advance_to_end_without_attacks(r);
        r.advance_to_phase(Phase::PreCombatMain);
    }
    assert_eq!(r.state().active_player, P0);
}

#[test]
fn armasaur_does_not_credit_a_blinked_activation_source() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Forest"])
        .with_library_top(P1, &["Mountain", "Forest"]);
    card(&mut s, P1, "Runic Armasaur", Zone::Battlefield);
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let donor = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
    let memnite = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let clone = card(&mut s, P0, "Clone", Zone::Hand);
    let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
    mana(&mut s, ManaType::Blue, 4);
    let mut r = build(s);
    r.cast(clone).commit();
    r.pass_both_players();
    choose_clone_donor(&mut r, donor);
    advance_to_next_p0_turn(&mut r);
    assert_eq!(r.state().objects[&clone].name, "Prodigal Sorcerer");
    let original = r.state().objects[&clone].incarnation;
    r.act(GameAction::ActivateAbility {
        source_id: clone,
        ability_index: 0,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P1)),
    })
    .unwrap();
    assert_eq!(r.state().stack.len(), 2);
    let trigger = r.state().stack.back().unwrap().id.0.to_string();
    let before = wire(r.state(), Some(P1));
    let live = &before["derived"]["stack_entry_details"][trigger]["trigger_context"][0];
    assert_eq!(live["object_id"], json!(clone));
    assert_eq!(live["player"], json!(P0));
    assert_eq!(
        live["event"],
        json!({"type":"AbilityActivated","data":{"source":"Prodigal Sorcerer"}})
    );
    r.cast(blink).target_object(clone).commit();
    r.pass_both_players();
    choose_clone_donor(&mut r, memnite);
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&clone].name, "Memnite");
    assert!(r.state().objects[&clone].incarnation > original);
    let view = choice(&r, P1);
    assert_eq!(view["source"]["name"], "Runic Armasaur");
    assert_eq!(view["question"]["type"], "DrawCards");
    let event = &view["trigger_events"][0];
    assert_eq!(event["player"], json!(P0));
    assert_eq!(
        event["event"],
        json!({"type":"AbilityActivated","data":{"source":null}})
    );
    assert!(event["object_id"].is_null(), "{event}");
    let top = r.state().library_of(P1)[0];
    decide(&mut r, true);
    r.advance_until_stack_empty();
    assert!(r.state().players[1].hand.contains(&top));
    assert!(r.state().stack.is_empty());
}

fn attack_until_bident_triggers(r: &mut GameRunner, attacker: ObjectId) {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    // CR 510.3: respond to Bident after combat damage, before its draw decision.
    for _ in 0..12 {
        if r.state().phase == Phase::CombatDamage {
            break;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => r.act(GameAction::PassPriority).unwrap(),
            WaitingFor::DeclareBlockers { .. } => r.declare_blockers(&[]).unwrap(),
            ref other => panic!("unexpected prompt before combat damage: {other:?}"),
        };
    }
    assert_eq!(r.state().phase, Phase::CombatDamage);
    assert_eq!(r.state().stack.len(), 1, "{:?}", r.state().waiting_for);
}

// CR 708.5: only its controller may look at a face-down permanent.
#[test]
fn face_down_attacker_is_named_only_to_its_controller() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Forest"])
        .with_library_top(P1, &["Mountain", "Forest"]);
    card(&mut s, P0, BIDENT, Zone::Battlefield);
    let ambusher = card(&mut s, P0, "Culvert Ambusher", Zone::Hand);
    mana(&mut s, ManaType::Green, 3);
    let mut r = build(s);
    r.act(GameAction::PlayFaceDown {
        object_id: ambusher,
        card_id: r.state().objects[&ambusher].card_id,
    })
    .unwrap();
    r.advance_until_stack_empty();
    assert!(r.state().objects[&ambusher].face_down);
    advance_to_next_p0_turn(&mut r);
    attack_until_bident_triggers(&mut r, ambusher);
    let trigger = r.state().stack.back().unwrap().id.0.to_string();
    for (viewer, name) in [
        (Some(P0), Some("Culvert Ambusher")),
        (Some(P1), None),
        (None, None),
    ] {
        assert_eq!(
            wire(r.state(), viewer)["derived"]["stack_entry_details"][&trigger]["trigger_context"],
            json!([{"event":combat_hit(name, 2),"object_id":ambusher,"player":P1}]),
            "{viewer:?}"
        );
    }
}

#[test]
fn bident_offers_a_draw_only_with_spirit_allowance_remaining() {
    for (start, drawn) in [(Phase::PreCombatMain, 0), (Phase::Upkeep, 1)] {
        let mut s = GameScenario::new();
        s.at_phase(start)
            .with_library_top(P0, &["Island", "Forest"]);
        card(&mut s, P0, "Spirit of the Labyrinth", Zone::Battlefield);
        card(&mut s, P0, "Bident of Thassa", Zone::Battlefield);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let mut r = build(s);
        attack_until_bident_triggers(&mut r, bears);
        assert_eq!(r.state().players[0].cards_drawn_this_turn, drawn);
        let hand = r.state().players[0].hand.clone();
        let library = r.state().library_of(P0).clone();
        r.advance_until_stack_empty();
        if drawn == 0 {
            let view = draw_prompt(&r, P0, P0, 1, Some((BIDENT, DRAW)));
            assert_eq!(
                view["question"],
                json!({"type":"DrawCards","player":{"type":"You"},"count":1})
            );
            assert_eq!(view["default_answer"], json!({"type":"Accept"}));
            decide(&mut r, true);
            assert!(r.state().players[0].hand.contains(&library[0]));
        } else {
            // CR 121.3: a prohibited draw cannot be chosen.
            let derived = &wire(r.state(), Some(P0))["derived"];
            assert!(
                derived.get("choice_presentation").is_none(),
                "{:?}",
                derived.get("choice_presentation")
            );
            assert_eq!(r.state().players[0].hand, hand);
            assert_eq!(r.state().library_of(P0), &library);
        }
        assert_eq!(r.state().players[0].cards_drawn_this_turn, 1);
        assert!(r.state().stack.is_empty());
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    }
}

#[test]
fn fetid_gargantua_requires_allowance_for_both_optional_draws() {
    for restricted in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P1, &["Island", "Forest"])
            .with_mana_pool(
                P1,
                vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 3],
            );
        if restricted {
            card(&mut s, P0, "Spirit of the Labyrinth", Zone::Battlefield);
        }
        let gargantua = card(&mut s, P1, "Fetid Gargantua", Zone::Battlefield);
        let mut r = build(s);
        r.act(GameAction::PassPriority).unwrap();
        assert_eq!(r.state().active_player, P0);
        r.act(GameAction::ActivateAbility {
            source_id: gargantua,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .unwrap();
        r.act(GameAction::PassPriority).unwrap();
        r.act(GameAction::PassPriority).unwrap();
        assert_eq!(r.state().stack.len(), 1, "{:?}", r.state().waiting_for);
        let trigger = &r.state().stack[0];
        assert_eq!(trigger.source_id, gargantua);
        assert!(matches!(
            trigger.kind,
            engine::types::game_state::StackEntryKind::TriggeredAbility { .. }
        ));
        assert_eq!(r.state().players[1].cards_drawn_this_turn, 0);
        let life = r.life(P1);
        let hand = r.state().players[1].hand.clone();
        let library = r.state().library_of(P1).clone();
        r.advance_until_stack_empty();
        if restricted {
            // CR 121.2b: one remaining draw cannot cover an optional two-card draw.
            assert!(
                matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
                "unexpected prompt with one draw remaining: {:?}",
                r.state().waiting_for
            );
            assert_eq!(r.state().players[1].cards_drawn_this_turn, 0);
            assert_eq!(r.state().players[1].hand, hand);
            assert_eq!(r.state().library_of(P1), &library);
            assert_eq!(r.life(P1), life);
        } else {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == gargantua
            ));
            decide(&mut r, true);
            assert_eq!(r.state().players[1].cards_drawn_this_turn, 2);
            assert_eq!(r.state().players[1].hand.len(), hand.len() + 2);
            assert_eq!(r.life(P1), life - 2);
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        }
        assert!(r.state().stack.is_empty());
    }
}

#[test]
fn bident_rechecks_the_draw_allowance_after_concession() {
    const P2: PlayerId = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::Upkeep)
        .with_library_top(P0, &["Island", "Forest"]);
    card(&mut s, P1, "Spirit of the Labyrinth", Zone::Battlefield);
    let dress = card(&mut s, P2, "Dress Down", Zone::Battlefield);
    card(&mut s, P0, "Bident of Thassa", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let mut r = build(s);
    attack_until_bident_triggers(&mut r, bears);
    assert_eq!(r.state().players[0].cards_drawn_this_turn, 1);
    let hand = r.state().players[0].hand.clone();
    r.advance_until_stack_empty();
    assert_eq!(choice(&r, P0)["question"]["type"], "DrawCards");
    assert!(r.state().battlefield.contains(&dress));
    r.act(GameAction::Concede { player_id: P2 }).unwrap();
    assert!(!r.state().battlefield.contains(&dress));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    decide(&mut r, true);
    assert!(!r
        .state()
        .player_actions_this_way
        .contains(&(P0, PlayerActionKind::AcceptedOptionalEffect)));
    assert_eq!(r.state().players[0].hand, hand);
    assert_eq!(r.state().players[0].cards_drawn_this_turn, 1);
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn rhystic_study_keeps_the_payment_when_the_draw_is_prohibited() {
    for pay in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::Upkeep)
            .with_library_top(P0, &["Island", "Forest"]);
        card(&mut s, P0, "Spirit of the Labyrinth", Zone::Battlefield);
        card(&mut s, P0, "Rhystic Study", Zone::Battlefield);
        let lands = [0, 1].map(|_| card(&mut s, P1, "Mountain", Zone::Battlefield));
        let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
        let mut r = build(s);
        r.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(r.state().players[0].cards_drawn_this_turn, 1);
        let hand = r.state().players[0].hand.clone();
        r.act(GameAction::PassPriority).unwrap();
        r.cast(bolt).target_player(P0).commit();
        assert_eq!(r.state().stack.len(), 2);
        r.pass_both_players();
        if matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ) {
            decide(&mut r, true);
        }
        assert!(
            matches!(
                &r.state().waiting_for,
                WaitingFor::UnlessPayment { player: P1, cost: AbilityCost::Mana { cost }, .. }
                    if *cost == ManaCost::generic(1)
            ),
            "{:?}",
            r.state().waiting_for
        );
        r.act(GameAction::PayUnlessCost { pay }).unwrap();
        r.advance_until_stack_empty();
        assert!(r.state().stack.is_empty());
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(r.life(P0), 17);
        assert_eq!(lands.iter().all(|id| r.state().objects[id].tapped), pay);
        assert_eq!(r.state().players[0].hand, hand);
        assert_eq!(r.state().players[0].cards_drawn_this_turn, 1);
    }
}

fn blink_bident_attacker(
    r: &mut GameRunner,
    attacker: ObjectId,
    blink: ObjectId,
    copy_on_return: Option<ObjectId>,
) {
    attack_until_bident_triggers(r, attacker);
    let original = r.state().objects[&attacker].incarnation;
    r.cast(blink).target_object(attacker).commit();
    if let Some(donor) = copy_on_return {
        r.pass_both_players();
        choose_clone_donor(r, donor);
        assert_eq!(r.state().objects[&attacker].name, "Memnite");
    }
    r.advance_until_stack_empty();
    // CR 400.7: the returned creature is a new object at the same storage ID.
    assert_eq!(r.state().objects[&attacker].zone, Zone::Battlefield);
    assert!(r.state().objects[&attacker].incarnation > original);
    let view = draw_prompt(r, P0, P0, 1, Some((BIDENT, DRAW)));
    assert_eq!(view["question"]["type"], "DrawCards");
    let event = &view["trigger_events"][0];
    assert_eq!(event["player"], 1);
    assert!(event["object_id"].is_null(), "{event}");
    assert_eq!(event["event"], combat_hit(None, 2));
    let hand = r.state().players[0].hand.len();
    decide(r, true);
    assert_eq!(r.state().players[0].hand.len(), hand + 1);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn bident_damage_and_remembered_answers_apply_to_the_next_firing() {
    for (answer, scope, drawn) in [
        (
            AutoMayChoice::Decline,
            MayTriggerAutoChoiceScope::ExactInstance,
            0,
        ),
        (
            AutoMayChoice::Accept,
            MayTriggerAutoChoiceScope::SameCard,
            2,
        ),
    ] {
        let mut r = bident();
        let view = draw_prompt(&r, P0, P0, 1, Some((BIDENT, DRAW)));
        assert_eq!(
            view["question"],
            json!({"type":"DrawCards","player":{"type":"You"},"count":1})
        );
        assert_eq!(view["default_answer"], json!({"type":"Accept"}));
        assert_eq!(view["trigger_events"].as_array().unwrap().len(), 1);
        let event = &view["trigger_events"][0];
        assert_eq!(event["player"], 1);
        let source: ObjectId = serde_json::from_value(event["object_id"].clone()).unwrap();
        let name = &r.state().objects[&source].name;
        let amount = match name.as_str() {
            "Grizzly Bears" => 2,
            "Memnite" => 1,
            _ => panic!("unexpected attacker {name}"),
        };
        assert_eq!(event["event"], combat_hit(Some(name), amount));
        assert_eq!(
            view["outcomes"][0]["remembered_label"],
            json!({"type":"AlwaysDraw","player":{"type":"You"},"count":1})
        );
        assert_eq!(view["outcomes"][1]["remembered_label"]["type"], "NeverDraw");
        assert!(view["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["tone"] == "neutral"));
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                same_card_may_trigger_choice_available: true,
                ..
            }
        ));
        r.act(GameAction::DecideOptionalEffectAndRemember {
            choice: answer,
            scope,
        })
        .unwrap();
        r.advance_until_stack_empty();
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert!(r.state().stack.is_empty());
        assert_eq!(r.state().players[0].hand.len(), drawn);
    }
}
#[test]
fn controlled_draw_names_the_actual_drawer() {
    for accept in [false, true] {
        let mut r = single_bident();
        control_turn(&mut r);
        let view = draw_prompt(&r, P1, P0, 1, Some((BIDENT, DRAW)));
        assert_eq!(
            view["question"],
            json!({"type":"DrawCards","player":{"type":"Player","id":0},"count":1})
        );
        assert_eq!(view["outcomes"][0]["label"], view["question"]);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        assert!(apply(
            &mut r.state().clone(),
            P0,
            GameAction::DecideOptionalEffect { accept }
        )
        .is_err());
        answer_draw(&mut r, P0, accept);
        finish_draw(&mut r);
    }
}

#[test]
fn child_unless_and_up_to_draws_keep_the_prompt_description() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::Upkeep)
        .with_library_top(P0, &["Forest", "Island", "Mountain", "Plains"]);
    card(&mut s, P0, "Sylvan Library", Zone::Battlefield);
    let mut r = build(s);
    r.advance_to_phase(Phase::Draw);
    r.advance_until_stack_empty();
    generic(&r, P0);
    assert_eq!(r.state().players[0].hand.len(), 1);
    decide(&mut r, false);
    finish_draw(&mut r);
    assert_eq!(r.state().players[0].hand.len(), 1);
    for pay in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P1, &["Plains"]);
        card(&mut s, P1, "Rhystic Study", Zone::Battlefield);
        mana(&mut s, ManaType::Colorless, 1);
        let spell = card(&mut s, P0, "Memnite", Zone::Hand);
        let mut r = build(s);
        r.cast(spell).commit();
        r.advance_until_stack_empty();
        // Observe the current early generic question without prescribing payment timing.
        let early = matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        );
        if early {
            generic(&r, P1);
            decide(&mut r, true);
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ));
        for viewer in [Some(P0), Some(P1), None] {
            let envelope = wire(r.state(), viewer);
            assert!(
                envelope["derived"]["choice_presentation"]
                    .get("rules_text")
                    .is_none(),
                "payment highlight for {viewer:?} before pay={pay}"
            );
        }
        r.act(GameAction::PayUnlessCost { pay }).unwrap();
        let late = matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        );
        assert!(pay || early || late);
        if late {
            assert!(!pay);
            generic(&r, P1);
            decide(&mut r, true);
        }
        finish_draw(&mut r);
        assert_eq!(r.state().players[1].hand.len(), usize::from(!pay));
        assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield);
    }

    let mut s = GameScenario::new();
    s.at_phase(Phase::End)
        .with_library_top(P0, &["Forest", "Island", "Plains", "Mountain"]);
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    let denial = card(&mut s, P0, "Arcane Denial", Zone::Hand);
    mana(&mut s, ManaType::Blue, 2);
    mana(&mut s, ManaType::Red, 1);
    let mut r = build(s);
    r.cast(bolt).target_player(P1).commit();
    let target = r.state().stack.back().unwrap().id;
    r.cast(denial).target_object(target).commit();
    r.advance_until_stack_empty();
    r.advance_to_upkeep();
    r.advance_until_stack_empty();
    generic(&r, P0);
    decide(&mut r, false);
    finish_draw(&mut r);
    assert_eq!(r.state().players[0].hand.len(), 1);
}
#[test]
fn repeated_payment_has_no_ordinary_owner() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let hawkeye = card(&mut s, P0, "Hawkeye, Master Marksman", Zone::Battlefield);
    card(&mut s, P0, "Island", Zone::Battlefield);
    let mut r = build(s);
    r.advance_to_combat();
    r.declare_attackers(&[(hawkeye, AttackTarget::Player(P1))])
        .unwrap();
    r.advance_until_stack_empty();
    assert!(r.state().active_repeated_optional_payment_frame().is_some());
    generic(&r, P0);
    assert_eq!(
        choice(&r, P0)["source"],
        json!({"name":"Hawkeye, Master Marksman","object_id":hawkeye})
    );
}

#[test]
fn repeated_payment_keeps_the_departed_clones_trigger_identity() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island"])
        .with_library_top(P1, &["Mountain"]);
    let hawkeye = card(&mut s, P1, "Hawkeye, Master Marksman", Zone::Battlefield);
    let clone = card(&mut s, P0, "Clone", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    for _ in 0..4 {
        card(&mut s, P0, "Swamp", Zone::Battlefield);
    }
    mana(&mut s, ManaType::Blue, 4);
    let mut r = build(s);
    r.cast(clone).commit();
    r.pass_both_players();
    choose_clone_donor(&mut r, hawkeye);
    advance_to_next_p0_turn(&mut r);
    r.advance_to_combat();
    r.declare_attackers(&[(clone, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(r.state().stack.back().unwrap().source_id, clone);
    r.cast(murder).target_object(clone).commit();
    r.advance_until_stack_empty();
    // CR 113.7a + CR 400.7: the trigger survives, but the graveyard Clone is a new object.
    assert_eq!(r.state().objects[&clone].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&clone].name, "Clone");
    assert!(r.state().active_repeated_optional_payment_frame().is_some());
    generic(&r, P0);
    assert_eq!(
        choice(&r, P0)["source"],
        json!({"name":"Hawkeye, Master Marksman","object_id":null})
    );
}
#[test]
fn optional_modal_trigger_precedes_mode_selection() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    card(&mut s, P0, "Shadrix Silverquill", Zone::Battlefield);
    let mut r = build(s);
    r.advance_to_combat();
    assert!(r.state().pending_trigger.is_some());
    generic(&r, P0);
    decide(&mut r, false);
    finish_draw(&mut r);
}
#[test]
fn optional_scoped_search_moves_to_the_next_participant() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = card(&mut s, P0, "Natural Balance", Zone::Hand);
    for p in [P0, P1] {
        card(&mut s, p, "Forest", Zone::Library);
    }
    mana(&mut s, ManaType::Green, 4);
    let mut r = build(s);
    r.cast(spell).commit();
    r.advance_until_stack_empty();
    assert!(r.state().pending_scoped_library_search.is_some());
    generic(&r, P0);
    decide(&mut r, false);
    generic(&r, P1);
    decide(&mut r, false);
    finish_draw(&mut r);
}
#[test]
fn opponent_poll_reoffer_changes_the_only_authorized_viewer() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = card(&mut s, P0, "Temporal Extortion", Zone::Hand);
    mana(&mut s, ManaType::Black, 4);
    let mut r = build(s);
    r.cast(spell).commit();
    r.advance_until_stack_empty();
    for seat in [P0, P1] {
        assert!(
            matches!(r.state().waiting_for,WaitingFor::OpponentMayChoice{player,..} if player==seat)
        );
        generic(&r, seat);
        decide(&mut r, false);
    }
}
#[test]
fn departed_token_retains_its_captured_source_name() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island"]);
    let solemn = card(&mut s, P0, "Solemn Simulacrum", Zone::Battlefield);
    let copy = card(&mut s, P0, "Cackling Counterpart", Zone::Hand);
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    mana(&mut s, ManaType::Blue, 3);
    mana(&mut s, ManaType::Red, 1);
    let mut r = build(s);
    r.cast(copy)
        .target_object(solemn)
        .decline_optional()
        .resolve();
    let token = *r
        .state()
        .battlefield
        .iter()
        .find(|&&id| id != solemn)
        .unwrap();
    r.cast(bolt).target_object(token).commit();
    r.advance_until_stack_empty();
    assert!(!r.state().objects.contains_key(&token));
    let view = choice(&r, P0);
    assert_eq!(
        view["source"],
        json!({"name":"Solemn Simulacrum","object_id":null})
    );
    assert_eq!(
        view["source"]["name"],
        wire(r.state(), Some(P0))["state"]["waiting_for"]["data"]["source_display_name"]
    );
}
#[test]
fn suspended_batch_does_not_borrow_another_firing_from_the_same_source() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island"]);
    let ajani = card(&mut s, P0, "Ajani, Nacatl Pariah", Zone::Battlefield);
    let cats = ["First Cat", "Second Cat", "Third Cat"].map(|name| {
        s.add_creature(P0, name, 1, 1)
            .with_subtypes(vec!["Cat"])
            .id()
    });
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    let shake = card(&mut s, P0, "Shake the Foundations", Zone::Hand);
    mana(&mut s, ManaType::Red, 4);
    let mut r = build(s);
    r.cast(bolt).target_object(cats[0]).commit();
    for _ in 0..8 {
        if r.state().stack.iter().any(|e| e.source_id == ajani) {
            break;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    assert!(r.state().stack.iter().any(|e| e.source_id == ajani));
    r.cast(shake).commit();
    r.advance_until_stack_empty();
    let view = choice(&r, P0);
    assert!(r.state().stack.iter().any(|e| e.source_id == ajani));
    let mut ids: Vec<ObjectId> = view["trigger_events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| serde_json::from_value(e["object_id"].clone()).unwrap())
        .collect();
    ids.sort();
    assert_eq!(ids, cats[1..]);
}

#[test]
fn shared_library_uses_storage_for_evidence_but_names_the_target() {
    let mut s = GameScenario::new_with_format(engine::types::format::FormatConfig::dandan(), 2, 42);
    s.at_phase(Phase::PreCombatMain);
    let order = card(&mut s, P0, "Natural Selection", Zone::Hand);
    for name in ["Forest", "Island", "Mountain"] {
        card(&mut s, P0, name, Zone::Library);
    }
    mana(&mut s, ManaType::Green, 1);
    let mut r = build(s);
    r.cast(order).target_player(P1).commit();
    r.advance_until_stack_empty();
    arrange(&mut r);
    let evidence = r.state().arranged_libraries_this_resolution.get();
    assert!(evidence.contains(&P0));
    assert!(!evidence.contains(&P1));
    steps(
        &choice(&r, P0),
        Some((json!({"type":"Player","id":1}), 3)),
        None,
    );
    shuffle(
        &choice(&r, P0),
        json!({"type":"Player","id":1}),
        ["safe", "discards"],
    );
}

#[test]
fn abandoning_the_resolution_retires_the_arrangement() {
    let (mut r, _) = ponder(4, false);
    shuffle(&choice(&r, P0), json!({"type":"You"}), ["safe", "discards"]);
    assert!(has_look(r.state(), "completed_look"));
    r.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(!has_look(r.state(), "completed_look"));
    assert!(r.state().game_end.is_some());
    assert!(r.state().arranged_libraries_this_resolution.is_empty());
    assert!(wire(r.state(), Some(P0))["derived"]
        .get("choice_presentation")
        .is_none());
}

#[test]
fn identical_consecutive_draw_decisions_have_distinct_interactions() {
    let mut r = bident();
    bind_interaction_authority(r.state_mut(), InteractionSessionId("bident".into())).unwrap();
    let first = choice(&r, P0);
    steps(&first, None, None);
    answer_draw(&mut r, P0, false);
    r.advance_until_stack_empty();
    let second = choice(&r, P0);
    assert_eq!(first["question"], second["question"]);
    assert!(first["interaction_id"].is_string() && second["interaction_id"].is_string());
    assert_ne!(first["interaction_id"], second["interaction_id"]);
    for v in [&first, &second] {
        assert_rules(v, BIDENT, DRAW);
    }
    answer_draw(&mut r, P0, true);
    finish_draw(&mut r);
}

#[test]
fn shuffle_invalidates_only_on_execution_before_the_draw_decision() {
    for suppressed in [false, true] {
        // CR 702.52a: Dakmor Salvage offers dredge 2 in place of Ponder's draw.
        let (mut r, _) = ponder_with_graveyard(4, suppressed, &["Dakmor Salvage"]);
        assert!(r
            .state()
            .arranged_libraries_this_resolution
            .get()
            .contains(&P0));
        let events = decide(&mut r, true);
        assert_eq!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id: P0,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )),
            !suppressed
        );
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!(
                "expected dredge before Ponder finishes: {:?}",
                r.state().waiting_for
            );
        };
        assert_eq!(candidates.len(), 2);
        assert!(
            candidates.iter().all(|c| c.source_name == "Dakmor Salvage"),
            "{candidates:?}"
        );
        assert_eq!(
            r.state()
                .arranged_libraries_this_resolution
                .get()
                .contains(&P0),
            suppressed
        );
    }
}

#[test]
fn dire_undercurrents_does_not_credit_a_blinked_clone_returning_as_memnite() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    card(&mut s, P0, "Dire Undercurrents", Zone::Battlefield);
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let merfolk = card(
        &mut s,
        P0,
        "Merfolk of the Pearl Trident",
        Zone::Battlefield,
    );
    let memnite = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let clone = card(&mut s, P0, "Clone", Zone::Hand);
    let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let forest = card(&mut s, P1, "Forest", Zone::Library);
    mana(&mut s, ManaType::Blue, 4);
    let mut r = build(s);
    r.cast(clone).commit();
    r.pass_both_players();
    choose_clone_donor(&mut r, merfolk);
    assert_eq!(
        r.state().objects[&clone].name,
        "Merfolk of the Pearl Trident"
    );
    let original = r.state().objects[&clone].incarnation;
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P1)),
    })
    .unwrap();
    assert_eq!(r.state().stack.len(), 1);
    r.cast(blink).target_object(clone).commit();
    r.pass_both_players();
    choose_clone_donor(&mut r, memnite);
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&clone].name, "Memnite");
    assert!(r.state().objects[&clone].incarnation > original);
    let view = choice(&r, P0);
    assert_eq!(view["source"]["name"], "Dire Undercurrents");
    assert_eq!(
        view["question"],
        json!({"type":"DrawCards","player":{"type":"Player","id":1},"count":1})
    );
    let event = &view["trigger_events"][0];
    assert_eq!(event["event"], arrival(json!({"type":"Unknown"})));
    assert_eq!(event["player"], json!(P0));
    assert!(event["object_id"].is_null(), "{event}");
    decide(&mut r, true);
    assert!(r.state().players[1].hand.contains(&forest));
    assert!(r.state().stack.is_empty());
}

#[test]
fn spiritdancer_draw_links_only_the_aura_still_on_the_stack() {
    for countered in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let dancer = card(&mut s, P0, "Kor Spiritdancer", Zone::Battlefield);
        let aura = card(&mut s, P0, "Curiosity", Zone::Hand);
        let counter = card(&mut s, P0, "Counterspell", Zone::Hand);
        let island = card(&mut s, P0, "Island", Zone::Library);
        mana(&mut s, ManaType::Blue, 3);
        let mut r = build(s);
        r.cast(aura).target_object(dancer).commit();
        assert_eq!(r.state().stack.len(), 2);
        if countered {
            r.cast(counter).target_object(aura).commit();
        }
        r.advance_until_stack_empty();
        let view = choice(&r, P0);
        assert_eq!(view["question"]["type"], "DrawCards");
        let event = &view["trigger_events"][0];
        assert_eq!(event["player"], json!(P0));
        if countered {
            assert_eq!(r.state().objects[&aura].zone, Zone::Graveyard);
            assert_eq!(
                event["event"],
                json!({"type":"SpellCast","data":{"spell":null}})
            );
            assert!(event["object_id"].is_null(), "{event}");
        } else {
            assert_eq!(r.state().objects[&aura].zone, Zone::Stack);
            assert_eq!(
                event["event"],
                json!({"type":"SpellCast","data":{"spell":"Curiosity"}})
            );
            assert_eq!(event["object_id"], json!(aura));
        }
        decide(&mut r, true);
        assert!(r.state().players[0].hand.contains(&island));
        r.advance_until_stack_empty();
        assert!(r.state().stack.is_empty());
    }
}

#[test]
fn targeted_draw_names_the_recipient_without_offering_to_remember() {
    use engine::types::TargetRef;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    card(&mut s, P0, "Dire Undercurrents", Zone::Battlefield);
    let first = card(&mut s, P0, "Merfolk of the Pearl Trident", Zone::Hand);
    let second = card(&mut s, P0, "Merfolk of the Pearl Trident", Zone::Hand);
    let island = card(&mut s, P0, "Island", Zone::Library);
    let forest = card(&mut s, P1, "Forest", Zone::Library);
    mana(&mut s, ManaType::Blue, 2);
    let mut r = build(s);
    for (spell, target, player, drawn) in [
        (first, P1, json!({"type":"Player","id":1}), forest),
        (second, P0, json!({"type":"You"}), island),
    ] {
        r.cast(spell).commit();
        r.advance_until_stack_empty();
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ),
            "{:?}",
            r.state().waiting_for
        );
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(target)),
        })
        .unwrap();
        r.advance_until_stack_empty();
        // The modal offers remember controls only when the prompt has a key.
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                may_trigger_key: None,
                ..
            }
        ));
        let view = draw_prompt(
            &r,
            P0,
            target,
            1,
            Some((
                "Dire Undercurrents",
                "you may have target player draw a card.",
            )),
        );
        assert_eq!(
            view["question"],
            json!({"type":"DrawCards","player":player,"count":1})
        );
        assert_eq!(
            view["outcomes"],
            json!([
                {"answer":{"type":"Accept"},"label":view["question"],"tone":"neutral","remembered_label":null},
                {"answer":{"type":"Decline"},"label":{"type":"DontDraw"},"tone":"neutral","remembered_label":null}
            ])
        );
        decide(&mut r, true);
        assert!(r.state().players[target.0 as usize].hand.contains(&drawn));
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert!(r.state().stack.is_empty());
    }
}

#[test]
fn minamo_offers_the_draw_to_the_nonactive_caster() {
    let mut s =
        GameScenario::new_with_format(engine::types::format::FormatConfig::planechase(), 2, 42);
    s.at_phase(Phase::PreCombatMain);
    let minamo = card(&mut s, P0, "Minamo", Zone::Command);
    let fog = card(&mut s, P1, "Fog", Zone::Hand);
    let forest = card(&mut s, P1, "Forest", Zone::Library);
    s.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let mut r = build(s);
    // CR 311.5: The active player normally controls the face-up plane.
    r.state_mut().planar_controller = Some(P0);
    assert_eq!(
        engine::game::planechase::active_plane(r.state()),
        Some(minamo)
    );
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(r.state().active_player, P0);
    r.cast(fog).commit();
    r.advance_until_stack_empty();
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(
        draw_prompt(
            &r,
            P1,
            P1,
            1,
            Some(("Minamo", "that player may draw a card."))
        )["question"],
        json!({"type":"DrawCards","player":{"type":"You"},"count":1})
    );
    // CR 121.1: The top card moves to the caster's hand while Fog is still on the stack.
    let before = r.state().players[1].hand.len();
    decide(&mut r, true);
    assert_eq!(r.state().players[1].hand.len(), before + 1);
    assert!(r.state().players[1].hand.contains(&forest));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack.back().unwrap().source_id, fog);
    finish_draw(&mut r);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn selvala_uses_generic_remembered_answers_for_the_entering_creatures_controller() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    card(&mut s, P1, "Selvala, Heart of the Wilds", Zone::Battlefield);
    let tusker = card(&mut s, P0, "Kalonian Tusker", Zone::Hand);
    let forest = card(&mut s, P0, "Forest", Zone::Library);
    mana(&mut s, ManaType::Green, 2);
    let mut r = build(s);
    r.cast(tusker).commit();
    r.advance_until_stack_empty();
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: P0,
                may_trigger_key: Some(_),
                ..
            }
        ),
        "{:?}",
        r.state().waiting_for
    );
    let view = draw_prompt(&r, P0, P0, 1, None);
    assert_eq!(
        view["question"],
        json!({"type":"DrawCards","player":{"type":"You"},"count":1})
    );
    assert_eq!(
        view["outcomes"][0]["remembered_label"],
        json!({"type":"AlwaysAccept"})
    );
    assert_eq!(
        view["outcomes"][1]["remembered_label"],
        json!({"type":"AlwaysDecline"})
    );
    decide(&mut r, true);
    assert!(r.state().players[0].hand.contains(&forest));
    assert!(r.state().stack.is_empty());
}

#[test]
fn partially_redacted_reveal_preserves_the_public_count() {
    let mut r = bident();
    let hidden = r.state().library_of(P0)[0];
    let visible = r.state().battlefield[0];
    let frame = r.state_mut().active_optional_effect_frame_mut().unwrap();
    // The reveal matcher currently emits EffectResolved. Exercise the display
    // boundary with a mixed batch on a real suspended trigger.
    frame.trigger_events = vec![
        frame.trigger_event.clone().unwrap(),
        GameEvent::CardsRevealed {
            player: P0,
            card_ids: vec![hidden, visible],
            card_names: vec!["Island".into(), "Bident of Thassa".into()],
            occurrences: vec![],
        },
    ];
    let view = choice(&r, P0);
    let events = view["trigger_events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["player"], json!(P0));
    assert_eq!(
        events[1]["event"],
        json!({"type":"CardsRevealed","data":{"cards":{"type":"Count","data":2}}})
    );
    assert_eq!(events[1]["object_id"], json!(visible));
    let incarnation = r.state().objects[&visible].incarnation;
    for (stamp, expected) in [
        (incarnation, json!(visible)),
        (incarnation + 1, Value::Null),
    ] {
        let frame = r.state_mut().active_optional_effect_frame_mut().unwrap();
        let GameEvent::CardsRevealed { occurrences, .. } = &mut frame.trigger_events[1] else {
            unreachable!()
        };
        *occurrences = vec![ObjectIncarnationRef::of(visible, stamp)];
        let view = choice(&r, P0);
        let reveal = &view["trigger_events"][1];
        assert_eq!(reveal["event"], events[1]["event"]);
        assert_eq!(reveal["object_id"], expected);
    }
}

#[test]
fn empty_ponder_previews_the_instruction_even_without_a_look() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = card(&mut s, P0, "Ponder", Zone::Hand);
    mana(&mut s, ManaType::Blue, 1);
    let mut r = build(s);
    r.cast(spell).commit();
    r.advance_until_stack_empty();
    assert!(r.state().library_of(P0).is_empty());
    let view = choice(&r, P0);
    shuffle(&view, json!({"type":"You"}), ["neutral"; 2]);
    own_steps(&view, 0);
}

#[test]
fn short_visions_looks_without_reordering_or_drawing() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P1, &["Forest", "Island"]);
    let spell = card(&mut s, P0, "Visions", Zone::Hand);
    mana(&mut s, ManaType::White, 5);
    let mut r = build(s);
    let before = r.state().library_of(P1).to_owned();
    r.cast(spell).target_player(P1).commit();
    r.advance_until_stack_empty();
    let view = choice(&r, P0);
    let seat = json!({"type":"Player","id":1});
    shuffle(&view, seat.clone(), ["neutral"; 2]);
    steps(&view, Some((seat, 2)), None);
    decide(&mut r, false);
    assert_eq!(r.state().library_of(P1), &before);
    assert!(r.state().players[0].hand.is_empty());
}

#[test]
fn reorder_then_optional_shuffle_then_draw_on_either_answer() {
    for name in ["Ponder", "Omen", "Pondering Mage"] {
        for accept in [false, true] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain)
                .with_library_top(P0, &["Forest", "Island", "Mountain"]);
            let mage = name == "Pondering Mage";
            let spell = card(&mut s, P0, name, Zone::Hand);
            mana(&mut s, ManaType::Blue, 5);
            let mut r = build(s);
            r.cast(spell).commit();
            r.advance_until_stack_empty();
            let cards = arrange(&mut r);
            let view = choice(&r, P0);
            assert_eq!(
                view["question"],
                json!({"type":"ShuffleLibrary","library":{"type":"You"}})
            );
            own_steps(&view, 3);
            assert_rules(&view, name, "You may shuffle.");
            assert_eq!(
                view["trigger_events"].as_array().unwrap().len(),
                usize::from(mage),
                "{name}"
            );
            let events = decide(&mut r, accept);
            assert_eq!(
                events.iter().any(|e| matches!(
                    e,
                    GameEvent::PlayerPerformedAction {
                        action: PlayerActionKind::ShuffledLibrary,
                        player_id: P0,
                        ..
                    }
                )),
                accept
            );
            let hand = &r.state().players[0].hand;
            assert_eq!(hand.len(), 1);
            if accept {
                let mut shuffles = r
                    .state()
                    .resolved_rules_journal
                    .entries()
                    .iter()
                    .filter_map(|entry| match &entry.command {
                        Some(ResolvedRulesCommand::LibraryShuffle(command)) => Some(command),
                        _ => None,
                    });
                let shuffle = shuffles.next().expect("accepted shuffle is journaled");
                assert!(shuffles.next().is_none(), "{name}");
                // CR 701.24a + CR 121.1: shuffle the whole library, then draw its new top.
                assert_eq!(shuffle.player, P0, "{name}");
                assert_eq!(shuffle.precondition_order, cards, "{name}");
                assert!(shuffle.excluded.is_empty(), "{name}");
                assert_eq!(shuffle.resulting_order.len(), cards.len(), "{name}");
                assert!(
                    cards.iter().all(|id| shuffle.resulting_order.contains(id)),
                    "{name}"
                );
                let (drawn, rest) = shuffle.resulting_order.split_first().unwrap();
                assert_eq!(hand[0], *drawn, "{name}");
                assert!(r.state().library_of(P0).iter().eq(rest), "{name}");
            } else {
                assert_eq!(hand[0], cards[0]);
                assert!(r.state().library_of(P0).iter().eq(&cards[1..]));
            }
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        }
    }
}

fn has_look(state: &GameState, key: &str) -> bool {
    serde_json::to_string(state)
        .unwrap()
        .contains(&format!("\"{key}\":"))
}

fn cast_ponder() -> GameRunner {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island", "Mountain", "Swamp"]);
    let spell = card(&mut s, P0, "Ponder", Zone::Hand);
    mana(&mut s, ManaType::Blue, 1);
    let mut r = build(s);
    r.cast(spell).commit();
    r
}

fn checkpoint(state: &GameState) -> Value {
    let mut state = state.clone();
    state.capture_rng_word_pos();
    serde_json::to_value(PersistedGameState::capture(state)).unwrap()
}

fn restore(checkpoint: Value) -> GameRunner {
    let restored = serde_json::from_value::<PersistedGameState>(checkpoint)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            hydrate(state);
            Ok(())
        })
        .unwrap();
    GameRunner::from_state(restored)
}

fn assert_neutral(state: &GameState, plain: &GameState) {
    assert_ne!(
        serde_json::to_value(state).unwrap(),
        serde_json::to_value(plain).unwrap()
    );
    assert_eq!(state, plain);
    assert_eq!(
        rules_projection(state).unwrap(),
        rules_projection(plain).unwrap()
    );
    assert_eq!(
        state.loop_fingerprint_for_test(),
        plain.loop_fingerprint_for_test()
    );
    assert!(engine::analysis::repetition_delta::repetition_states_equal(
        state, plain
    ));
}

#[test]
fn fresh_pending_and_bound_saves_keep_one_look_and_legacy_saves_keep_only_draw() {
    let mut r = restore(checkpoint(cast_ponder().state()));
    assert!(!has_look(r.state(), "pending_look"));
    r.advance_until_stack_empty();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::DigChoice { .. }
    ));
    assert!(has_look(r.state(), "pending_look"));
    for viewer in [None, Some(P0), Some(P1)] {
        assert!(wire(r.state(), viewer)["derived"]
            .get("choice_presentation")
            .is_none());
    }
    let current = checkpoint(r.state());
    let mut legacy = current.clone();
    let pending = legacy["state"]["resolution_frames"]["frames"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|frame| frame["type"] == "AbilityContinuation")
        .unwrap();
    pending["data"]["pending"]
        .as_object_mut()
        .unwrap()
        .remove("pending_look")
        .unwrap();
    let mut settled = restore(current);
    let mut legacy_dig = restore(legacy);
    let legacy = legacy_dig.state();
    let restored_dig = settled.state().clone();
    let cards = arrange(&mut settled);
    own_steps(&choice(&settled, P0), 3);
    assert!(has_look(settled.state(), "completed_look"));

    assert_neutral(&restored_dig, legacy);
    let mut promoted = legacy.clone();
    promoted
        .active_ability_continuation_frame_mut()
        .unwrap()
        .pending
        .predecessor_look = r
        .state()
        .active_ability_continuation()
        .unwrap()
        .pending_look;
    assert_neutral(&promoted, legacy);
    let legacy_cards = arrange(&mut legacy_dig);
    own_steps(&choice(&legacy_dig, P0), 0);

    decide(&mut legacy_dig, false);
    assert!(legacy_dig.state().players[0]
        .hand
        .iter()
        .eq(&legacy_cards[..1]));
    assert!(legacy_dig.state().stack.is_empty());
    assert!(matches!(
        legacy_dig.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    let mut legacy = settled.state().clone();
    legacy
        .active_optional_effect_frame_mut()
        .unwrap()
        .completed_look = Default::default();
    assert_neutral(settled.state(), &legacy);
    own_steps(&choice(&restore(checkpoint(&legacy)), P0), 0);
    let mut resumed = restore(checkpoint(settled.state()));
    own_steps(&choice(&resumed, P0), 3);
    decide(&mut resumed, false);
    assert_eq!(resumed.state().players[0].hand.len(), 1);
    assert!(resumed.state().players[0].hand.contains(&cards[0]));
    assert!(!has_look(resumed.state(), "completed_look"));
    assert!(matches!(
        resumed.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn intervening_instruction_consumes_the_handoff_and_optional_draw_is_not_previewed() {
    // No printed member inserts another instruction or makes the Draw optional.
    // Edit the cast Ponder chain before resolution, retaining its actual bindings.
    for intervening in [false, true] {
        let mut r = cast_ponder();
        let root = r
            .state_mut()
            .stack
            .back_mut()
            .unwrap()
            .ability_mut()
            .unwrap();
        let mut shuffle_node = root.sub_ability.take().unwrap();
        if intervening {
            let mut draw = shuffle_node.sub_ability.take().unwrap();
            draw.sub_ability = Some(shuffle_node);
            root.sub_ability = Some(draw);
        } else {
            shuffle_node.sub_ability.as_mut().unwrap().optional = true;
            root.sub_ability = Some(shuffle_node);
        }
        r.advance_until_stack_empty();
        assert!(has_look(r.state(), "pending_look"));
        let cards = arrange(&mut r);
        let view = choice(&r, P0);
        assert_eq!(view["question"]["type"], "ShuffleLibrary");
        assert_eq!(r.state().players[0].hand.contains(&cards[0]), intervening);
        steps(
            &view,
            (!intervening).then(|| (json!({"type":"You"}), 3)),
            None,
        );
        decide(&mut r, false);
        if !intervening {
            draw_prompt(&r, P0, P0, 1, None);
            decide(&mut r, true);
            assert!(r.state().players[0].hand.contains(&cards[0]));
        }
    }
}

#[test]
fn enclosed_dig_does_not_mark_the_enclosing_shuffle() {
    use engine::types::game_state::PendingContinuation;
    // No printed member queues a second identical offer outside the Dig.
    let cast = cast_ponder();
    let root = cast
        .state()
        .stack
        .back()
        .unwrap()
        .ability()
        .unwrap()
        .clone();
    let outer = root.sub_ability.clone().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island", "Mountain", "Swamp"]);
    let mut r = s.build();
    let pending = PendingContinuation::new(outer, r.state());
    r.state_mut().park_ability_continuation(pending);
    engine::game::effects::resolve_ability_chain(r.state_mut(), &root, &mut Vec::new(), 1).unwrap();
    assert!(has_look(r.state(), "pending_look"));
    assert_eq!(r.state().resolution_stack.len(), 2);
    arrange(&mut r);
    own_steps(&choice(&r, P0), 3);
    decide(&mut r, false);
    assert_eq!(r.state().players[0].hand.len(), 1);
    let second = choice(&r, P0);
    assert_eq!(second["question"]["type"], "ShuffleLibrary");
    own_steps(&second, 0);
    decide(&mut r, false);
    assert_eq!(r.state().players[0].hand.len(), 2);
}

#[test]
fn consecutive_resolutions_publish_only_their_own_actual_look() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island", "Mountain"]);
    let spells = ["Ponder", "Omen"].map(|name| card(&mut s, P0, name, Zone::Hand));
    mana(&mut s, ManaType::Blue, 3);
    let mut r = build(s);
    for (spell, count) in spells.into_iter().zip([3, 2]) {
        r.cast(spell).commit();
        assert!(!has_look(r.state(), "completed_look"));
        r.advance_until_stack_empty();
        arrange(&mut r);
        own_steps(&choice(&r, P0), count);
        assert!(has_look(r.state(), "completed_look"));
        decide(&mut r, false);
        assert!(!has_look(r.state(), "completed_look"));
    }
}

#[test]
fn typed_shuffle_poll_does_not_publish_ordinary_steps() {
    let (mut r, _) = ponder(4, false);
    own_steps(&choice(&r, P0), 3);
    let WaitingFor::OptionalEffectChoice {
        player,
        decision_subject_id,
        source_id,
        source_display_name,
        description,
        ..
    } = r.state().waiting_for.clone()
    else {
        unreachable!()
    };
    // No printed poll offers the Ponder chain. Keep the populated frame and
    // change just the prompt family to exercise the publication gate.
    r.state_mut()
        .set_waiting_for(WaitingFor::OpponentMayChoice {
            player,
            decision_subject_id,
            source_id,
            source_display_name,
            description,
            remaining: vec![],
        });
    let view = choice(&r, P0);
    assert_eq!(view["question"]["type"], "ShuffleLibrary");
    steps(&view, None, None);
}

fn twincast_ponder(library: &[&str]) -> GameRunner {
    // CR 707.10: the copy makes its own resolution choices before the original.
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, library);
    let ponder = card(&mut s, P0, "Ponder", Zone::Hand);
    let twincast = card(&mut s, P0, "Twincast", Zone::Hand);
    mana(&mut s, ManaType::Blue, 3);
    let mut r = build(s);
    r.cast(ponder).commit();
    r.cast(twincast).target_object(ponder).commit();
    r.advance_until_stack_empty();
    assert_eq!(r.state().stack.back().unwrap().source_id, ponder);
    r
}

#[test]
fn copy_and_original_look_independently() {
    let mut r = twincast_ponder(&["Forest", "Island", "Mountain"]);
    arrange(&mut r);
    own_steps(&choice(&r, P0), 3);
    assert!(choice(&r, P0).get("rules_text").is_none());
    assert!(has_look(r.state(), "completed_look"));
    decide(&mut r, false);
    assert!(!has_look(r.state(), "completed_look"));
    assert!(!has_look(r.state(), "pending_look"));
    r.advance_until_stack_empty();
    arrange(&mut r);
    own_steps(&choice(&r, P0), 2);
    assert_rules(&choice(&r, P0), "Ponder", "You may shuffle.");
    decide(&mut r, false);
    assert_eq!(r.state().players[0].hand.len(), 2);
    assert!(r.state().stack.is_empty());
}

#[test]
fn empty_original_does_not_inherit_look_from_copy() {
    // CR 707.10 + CR 609.3: the original resolves independently with nothing left to look at.
    let mut r = twincast_ponder(&["Forest"]);
    let cards = arrange(&mut r);
    assert_eq!(cards.len(), 1);
    let copy = choice(&r, P0);
    assert_eq!(copy["question"]["type"], "ShuffleLibrary");
    own_steps(&copy, 1);
    decide(&mut r, false);
    assert!(r.state().players[0].hand.contains(&cards[0]));
    assert!(r.state().library_of(P0).is_empty());

    r.advance_until_stack_empty();
    assert!(r.state().stack.is_empty());
    let original = choice(&r, P0);
    shuffle(&original, json!({"type":"You"}), ["neutral"; 2]);
    own_steps(&original, 0);
}

#[test]
fn constructed_chain_does_not_preview_a_context_dependent_draw() {
    // Constructed chain: an unbound scoped player falls back to the controller.
    let (mut r, _) = ponder(3, false);
    own_steps(&choice(&r, P0), 3);
    let frame = r.state_mut().active_optional_effect_frame_mut().unwrap();
    let Effect::Draw { target, .. } = &mut frame.ability.sub_ability.as_mut().unwrap().effect
    else {
        panic!("expected a Draw after Shuffle");
    };
    *target = TargetFilter::ScopedPlayer;
    let view = choice(&r, P0);
    assert_eq!(view["question"]["type"], "ShuffleLibrary");
    steps(&view, Some((json!({"type":"You"}), 3)), None);
}

#[test]
fn evidence_requires_the_same_library_and_a_matching_frame() {
    use engine::types::{display_only::DisplayOnly, resolution::LookEvidence};
    let (mut r, _) = ponder(4, false);
    own_steps(&choice(&r, P0), 3);
    r.state_mut()
        .active_optional_effect_frame_mut()
        .unwrap()
        .completed_look = DisplayOnly::new(Some(LookEvidence {
        library: P1,
        count: 3,
    }));
    own_steps(&choice(&r, P0), 0);
    r.state_mut()
        .active_optional_effect_frame_mut()
        .unwrap()
        .ability
        .source_id = ObjectId(999);
    generic(&r, P0);
}

fn assert_rules(view: &Value, name: &str, clause: &str) {
    let face = shared_card_db().unwrap().get_face_by_name(name).unwrap();
    let text = face.oracle_text.as_deref().unwrap();
    assert_eq!(text.matches(clause).count(), 1);
    let (before, after) = text.split_once(clause).unwrap();
    assert_eq!(
        view["rules_text"],
        json!({"before":before,"highlighted":clause,"after":after}),
        "{name}"
    );
}

fn assert_private(state: &GameState) {
    assert!(serde_json::to_string(state)
        .unwrap()
        .contains("printed_clause"));
    for viewer in std::iter::once(None).chain(state.players.iter().map(|p| Some(p.id))) {
        let filtered = match viewer {
            Some(id) => filter_state_for_viewer(state, id),
            None => engine::game::visibility::filter_state_for_unseated_viewer(state),
        };
        assert!(!serde_json::to_string(&filtered)
            .unwrap()
            .contains("printed_clause"));
        wire(state, viewer);
    }
}

#[test]
fn targeted_printed_shuffles_preserve_the_look_and_both_answers() {
    for (name, color, count, clause) in [
        (
            "Portent",
            ManaType::Blue,
            3,
            "You may have that player shuffle.",
        ),
        (
            "Natural Selection",
            ManaType::Green,
            3,
            "You may have that player shuffle.",
        ),
        (
            "Visions",
            ManaType::White,
            5,
            "You may then have that player shuffle that library.",
        ),
    ] {
        for accept in [false, true] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain)
                .with_library_top(P0, &["Swamp", "Island"])
                .with_library_top(P1, &["Forest", "Island", "Mountain", "Swamp", "Plains"]);
            let spell = card(&mut s, P0, name, Zone::Hand);
            mana(&mut s, color, 5);
            let mut r = build(s);
            let initial = r.state().library_of(P1).clone();
            r.cast(spell).target_player(P1).commit();
            r.advance_until_stack_empty();
            if name == "Visions" {
                assert_eq!(r.state().library_of(P1), &initial);
            } else {
                assert_eq!(arrange(&mut r).len(), 3);
            }
            let ordered = r.state().library_of(P1).clone();
            let view = choice(&r, P0);
            steps(&view, Some((json!({"type":"Player","id":1}), count)), None);
            assert_rules(&view, name, clause);
            let events = decide(&mut r, accept);
            assert_eq!(
                events.iter().any(|e| matches!(
                    e,
                    GameEvent::PlayerPerformedAction {
                        player_id: P1,
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    }
                )),
                accept,
                "{name}"
            );
            if !accept {
                assert_eq!(r.state().library_of(P1), &ordered);
            }
            assert!(r.state().players[0].hand.is_empty());
            assert!(r.state().stack.is_empty());
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            let next = r.state().library_of(P0)[0];
            r.advance_to_upkeep();
            assert_eq!(r.state().phase, Phase::Upkeep);
            finish_draw(&mut r);
            assert_eq!(r.state().players[0].hand.contains(&next), name == "Portent");
        }
    }
}

#[test]
fn printed_clause_survives_checked_restore_but_is_never_inferred() {
    let mut r = cast_ponder();
    r.advance_until_stack_empty();
    for reorder in [true, false] {
        assert_private(r.state());
        let mut current = restore(checkpoint(r.state()));
        let old = engine::types::ability::without_printed_clauses(|| checkpoint(r.state()));
        assert!(!old.to_string().contains("printed_clause"));
        let mut legacy = restore(old);
        assert_neutral(current.state(), legacy.state());
        if reorder {
            arrange(&mut current);
            arrange(&mut legacy);
            arrange(&mut r);
        }
        let mut view = choice(&current, P0);
        assert_rules(&view, "Ponder", "You may shuffle.");
        view.as_object_mut().unwrap().remove("rules_text");
        assert_eq!(choice(&legacy, P0), view);
        for runner in [&mut current, &mut legacy] {
            decide(runner, false);
            assert_eq!(runner.state().players[0].hand.len(), 1);
        }
    }
}

fn mage_trigger() -> (GameRunner, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island", "Mountain", "Swamp"]);
    let mage = card(&mut s, P0, "Pondering Mage", Zone::Hand);
    let resonator = card(&mut s, P0, "Strionic Resonator", Zone::Battlefield);
    mana(&mut s, ManaType::Blue, 8);
    card(&mut s, P0, "Cloudshift", Zone::Hand);
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let mut r = build(s);
    r.cast(mage).commit();
    for _ in 0..2 {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack.back().unwrap().source_id, mage);
    assert_eq!(r.state().objects[&mage].zone, Zone::Battlefield);
    (r, mage, resonator)
}

fn assert_only_highlight_lost(
    mut r: GameRunner,
    name: &str,
    invalidate: impl FnOnce(&mut GameState),
) {
    let mut expected = choice(&r, P0);
    assert_eq!(expected["question"]["type"], "ShuffleLibrary");
    assert_rules(&expected, name, "You may shuffle.");
    expected.as_object_mut().unwrap().remove("rules_text");
    let binding = |state: &GameState| {
        let ability = &state.active_optional_effect_frame().unwrap().ability;
        ability
            .printed_clause
            .get()
            .clone()
            .expect("resolved shuffle binding")
    };
    let original = binding(r.state());
    invalidate(r.state_mut());
    assert_eq!(binding(r.state()), original);
    assert_eq!(choice(&r, P0), expected);
}

#[test]
fn printed_shuffle_requires_current_cast_journal_entry() {
    let (r, _) = ponder(4, false);
    assert_only_highlight_lost(r, "Ponder", |state| {
        let ability = &state.active_optional_effect_frame().unwrap().ability;
        let cast = ability.cast_occurrence.unwrap();
        let source = ability.source_id;
        let journal = state
            .spells_cast_this_turn_by_player
            .get_mut(&cast.caster)
            .unwrap();
        let record = &mut journal[cast.turn_journal_index as usize];
        assert_eq!(record.spell_object_id.take(), Some(source));
    });
}

#[test]
fn printed_shuffle_requires_matching_source_cast_occurrence() {
    let (r, _) = ponder(4, false);
    assert_only_highlight_lost(r, "Ponder", |state| {
        let source = state
            .active_optional_effect_frame()
            .unwrap()
            .ability
            .source_id;
        state.objects.get_mut(&source).unwrap().cast_occurrence = None;
    });
}

#[test]
fn printed_shuffle_requires_current_trigger_definition() {
    use engine::types::ability::TriggerDefinitionOccurrenceRef;
    let (mut r, _, _) = mage_trigger();
    r.advance_until_stack_empty();
    arrange(&mut r);
    assert_only_highlight_lost(r, "Pondering Mage", |state| {
        let ability = &mut state.active_optional_effect_frame_mut().unwrap().ability;
        let reference = ability.trigger_definition_ref.as_mut().unwrap();
        let TriggerDefinitionOccurrenceRef::Printed { base_set, .. } = &mut reference.occurrence
        else {
            panic!("expected a printed trigger");
        };
        base_set.0 += 1;
    });
}

#[test]
fn printed_shuffle_requires_authoritative_face_binding() {
    let (mut r, _) = ponder(4, false);
    // Exercise the registry lookup with the intact face before changing only its binding.
    let face = shared_card_db()
        .unwrap()
        .get_face_by_name("Ponder")
        .unwrap()
        .clone();
    let state = r.state_mut();
    state.card_db = None;
    std::sync::Arc::make_mut(&mut state.card_face_registry).insert("ponder".into(), face);
    assert_only_highlight_lost(r, "Ponder", |state| {
        let faces = std::sync::Arc::make_mut(&mut state.card_face_registry);
        let root = &mut faces.get_mut("ponder").unwrap().abilities[0];
        let shuffle = root.sub_ability.as_deref_mut().unwrap();
        assert!(!shuffle.printed_clause.is_none());
        shuffle.printed_clause = Default::default();
    });
}

#[test]
fn resonator_copy_does_not_borrow_the_original_trigger_clause() {
    let (mut r, _, resonator) = mage_trigger();
    let original = r.state().stack.back().unwrap().id;
    r.act(GameAction::ActivateAbility {
        source_id: resonator,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert_eq!(
        r.state().stack.back().unwrap().ability().unwrap().targets,
        [TargetRef::Object(original)]
    );
    for _ in 0..2 {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().stack.len(), 2);
    assert_ne!(r.state().stack.back().unwrap().id, original);
    r.advance_until_stack_empty();
    assert_eq!(r.state().stack.back().unwrap().id, original);
    arrange(&mut r);
    let copy = choice(&r, P0);
    own_steps(&copy, 3);
    assert!(copy.get("rules_text").is_none());
    decide(&mut r, false);
    r.advance_until_stack_empty();
    arrange(&mut r);
    assert_rules(&choice(&r, P0), "Pondering Mage", "You may shuffle.");
    decide(&mut r, false);
    assert_eq!(r.state().players[0].hand.len(), 3);
}

#[test]
fn blinking_the_actual_source_only_authorizes_the_new_mage_trigger() {
    let (mut r, mage, _) = mage_trigger();
    let old = r.state().objects[&mage].incarnation;
    let blink = r.state().players[0].hand[0];
    r.cast(blink).target_object(mage).commit();
    r.advance_until_stack_empty();
    assert!(r.state().objects[&mage].incarnation > old);
    arrange(&mut r);
    assert_rules(&choice(&r, P0), "Pondering Mage", "You may shuffle.");
    decide(&mut r, false);
    r.advance_until_stack_empty();
    arrange(&mut r);
    assert_private(r.state());
    assert!(choice(&r, P0).get("rules_text").is_none());
    decide(&mut r, false);
    assert_eq!(r.state().players[0].hand.len(), 2);
}

#[test]
fn changed_or_concealed_trigger_source_cannot_authorize_a_clause() {
    let (mut r, mage, _) = mage_trigger();
    r.advance_until_stack_empty();
    arrange(&mut r);
    assert_rules(&choice(&r, P0), "Pondering Mage", "You may shuffle.");
    for change in 0..3 {
        let mut state = r.state().clone();
        let obj = state.objects.get_mut(&mage).unwrap();
        match change {
            0 => obj.face_down = true,
            1 => obj.incarnation += 1,
            _ => obj.printed_ref.as_mut().unwrap().face_name = "Changed".into(),
        }
        assert_private(&state);
        let view = choice(&GameRunner::from_state(state), P0);
        assert!(view.get("rules_text").is_none());
    }
}

/// Refresh all three consumers together, from the same production game path.
#[test]
#[ignore = "writes the browser and transport fixtures"]
fn capture_printed_shuffle_fixtures() {
    use engine::types::game_state::TrustedGameStateEnvelope;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../client");
    let (mut r, _) = ponder(4, false);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("ponder".into())).unwrap();
    let view = choice(&r, P0);
    assert_rules(&view, "Ponder", "You may shuffle.");
    std::fs::write(
        root.join("src/adapter/__tests__/ponder-choice.json"),
        format!("{}\n", serde_json::to_string_pretty(&view).unwrap()),
    )
    .unwrap();
    let (mut r, cards) = ponder(3, false);
    assert_eq!(
        cards
            .iter()
            .map(|id| r.state().objects[id].name.as_str())
            .collect::<Vec<_>>(),
        ["Mountain", "Island", "Forest"]
    );
    r.state_mut().capture_rng_word_pos();
    let names = r.state().objects.values().map(|o| o.name.clone()).collect();
    let db = shared_card_db().unwrap().export_subset_json(&names);
    let state = TrustedGameStateEnvelope::capture(r.state().clone());
    std::fs::write(
        root.join("e2e/ponderKeepOrder.state.json"),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("e2e/ponderKeepOrder.cards.json"), db).unwrap();
}

mod entry_payment {
    use super::*;
    use engine::types::actions::ReplacementAutoChoice;
    use engine::types::game_state::ReplacementChoiceKind;

    fn play(r: &mut GameRunner, object_id: ObjectId) {
        let card_id = r.state().objects[&object_id].card_id;
        r.act(GameAction::PlayLand { object_id, card_id }).unwrap();
    }

    fn prompt(r: &mut GameRunner, id: ObjectId) -> Value {
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ReplacementChoice {
            player: P0, kind: ReplacementChoiceKind::OptionalBranch, candidates, remember_identity: None, ..
        } if candidates.len()==2 && candidates.iter().all(|c|c.source_id==id)),
            "{:?}",
            r.state().waiting_for
        );
        assert_eq!(
            engine::ai_support::legal_actions(r.state()),
            vec![
                GameAction::ChooseReplacement { index: 0 },
                GameAction::ChooseReplacement { index: 1 }
            ]
        );
        for index in [0, 1] {
            assert!(r
                .act(GameAction::ChooseReplacementAndRemember {
                    choice: ReplacementAutoChoice::Optional { index }
                })
                .is_err());
            assert!(r.state().replacement_auto_choices.is_empty());
        }
        let view = choice(r, P0);
        assert_eq!(view["outcomes"][0]["answer"]["type"], "Accept");
        assert_eq!(view["outcomes"][1]["answer"]["type"], "Decline");
        view
    }

    fn complete(r: &GameRunner) {
        assert!(r.state().stack.is_empty());
        assert!(
            matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
            "{:?}",
            r.state().waiting_for
        );
    }

    #[test]
    fn ordinary_land_payments() {
        for (name, amount) in [
            ("Steam Vents", 2),
            ("Watery Grave", 2),
            ("The Black Gate", 3),
        ] {
            for index in [0, 1] {
                let mut s = GameScenario::new();
                s.at_phase(Phase::PreCombatMain);
                let id = card(&mut s, P0, name, Zone::Hand);
                let mut r = build(s);
                play(&mut r, id);
                let v = prompt(&mut r, id);
                assert_eq!(v["source"], json!({"object_id":id,"name":name}));
                assert_eq!(
                    v["question"],
                    json!({"type":"PayLifeForEntry","amount":amount,"entry":"Untapped"})
                );
                assert!(v["default_answer"].is_null());
                for (i, entry, total) in [(0, "Untapped", 20 - amount), (1, "Tapped", 20)] {
                    assert_eq!(v["outcomes"][i]["tone"], "neutral");
                    assert_eq!(
                        v["outcomes"][i]["label"],
                        json!({"type":"PayLifeForEntry","amount":amount,"entry":entry,"life":{"before":20,"after":total}})
                    );
                }
                r.act(GameAction::ChooseReplacement { index }).unwrap();
                complete(&r);
                assert_eq!(
                    r.state().players[0].life,
                    if index == 0 { 20 - amount } else { 20 }
                );
                assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
                assert_eq!(r.state().objects[&id].tapped, index == 1);
            }
        }
    }

    #[test]
    fn discard_entry_and_replaced_destination() {
        for (accept, rip) in [(true, false), (false, false), (false, true)] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let id = card(&mut s, P0, "Mox Diamond", Zone::Hand);
            let a = card(&mut s, P0, "Forest", Zone::Hand);
            let b = card(&mut s, P0, "Island", Zone::Hand);
            let c = card(&mut s, P0, "Ponder", Zone::Hand);
            if rip {
                card(&mut s, P1, "Rest in Peace", Zone::Battlefield);
            }
            let mut r = build(s);
            r.cast(id).resolve();
            let v = prompt(&mut r, id);
            assert_eq!(v["question"]["type"], "DiscardLandForEntry");
            assert_eq!(
                v["outcomes"][0]["label"],
                json!({"type":"DiscardLandForEntry","destination":null})
            );
            assert_eq!(v["default_answer"]["type"], "Accept");
            assert_eq!(v["outcomes"][0]["tone"], "safe");
            assert_eq!(v["outcomes"][1]["tone"], "discards");
            assert_eq!(
                v["outcomes"][1]["label"]["destination"],
                if rip { Value::Null } else { json!("Graveyard") }
            );
            assert!(
                v["question"]["destination"].is_null(),
                "a selection remains"
            );
            let mut events = r
                .act(GameAction::ChooseReplacement {
                    index: usize::from(!accept),
                })
                .unwrap()
                .events;
            if accept {
                assert!(
                    matches!(&r.state().waiting_for,WaitingFor::DiscardChoice{player:P0,count:1,cards,..} if cards.len()==2 && cards.contains(&a) && cards.contains(&b))
                );
                assert_ne!(r.state().objects[&id].zone, Zone::Battlefield);
                events.extend(
                    r.act(GameAction::SelectCards { cards: vec![b] })
                        .unwrap()
                        .events,
                );
            }
            complete(&r);
            let moves = |card, zone| {
                events.iter().filter(|event| matches!(event,GameEvent::ZoneChanged{object_id,to,..} if *object_id==card && *to==zone)).count()
            };
            assert_eq!(moves(id, Zone::Battlefield), usize::from(accept));
            assert_eq!(moves(b, Zone::Graveyard), usize::from(accept));
            assert_eq!(
                r.state().objects[&id].zone,
                if accept {
                    Zone::Battlefield
                } else if rip {
                    Zone::Exile
                } else {
                    Zone::Graveyard
                }
            );
            assert_eq!(
                r.state().objects[&b].zone,
                if accept { Zone::Graveyard } else { Zone::Hand }
            );
            for card in [a, c] {
                assert_eq!(r.state().objects[&card].zone, Zone::Hand);
            }
        }
    }

    fn land(life: i32, other: Option<(PlayerId, &str)>) -> (GameRunner, ObjectId) {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain).with_life(P0, life);
        if let Some((seat, name)) = other {
            card(&mut s, seat, name, Zone::Battlefield);
        }
        let id = card(&mut s, P0, "Steam Vents", Zone::Hand);
        let mut r = build(s);
        play(&mut r, id);
        (r, id)
    }

    #[test]
    fn payment_limits() {
        for (life, other) in [(1, None), (20, Some((P0, "Platinum Emperion")))] {
            let (r, id) = land(life, other);
            complete(&r);
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
            assert!(r.state().objects[&id].tapped);
            assert_eq!(r.life(P0), life);
            assert!(r.state().pending_replacement.is_none());
        }
        let (mut r, id) = land(2, None);
        assert_eq!(
            prompt(&mut r, id)["outcomes"][0]["label"]["life"],
            json!({"before":2,"after":0})
        );
        r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
        assert_eq!(r.life(P0), 0);
        assert!(matches!(r.state().waiting_for, WaitingFor::GameOver { .. }));
    }

    #[test]
    fn single_land_payment_proves_entry_without_mutating_the_hand() {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let id = card(&mut s, P0, "Mox Diamond", Zone::Hand);
        let land = card(&mut s, P0, "Island", Zone::Hand);
        let mut r = build(s);
        r.cast(id).resolve();
        bind_interaction_authority(r.state_mut(), InteractionSessionId("mox".into())).unwrap();
        let before = serde_json::to_value(r.state()).unwrap();
        let v = choice(&r, P0);
        assert_eq!(v["default_answer"], json!({"type":"Accept"}));
        assert_eq!(v["outcomes"][0]["tone"], "safe");
        assert_eq!(v["question"]["destination"], "Battlefield");
        assert_eq!(
            v["outcomes"][0]["label"],
            json!({"type":"DiscardLandForEntry","destination":"Battlefield"})
        );
        assert!(v["interaction_id"].is_string());
        assert_eq!(v, choice(&r, P0));
        assert_eq!(serde_json::to_value(r.state()).unwrap(), before);
        r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
        complete(&r);
        assert_eq!(r.state().objects[&land].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }

    #[test]
    fn reclamation_discard_entry_respects_weathered_runestone() {
        for (blocker, lands, destination, final_zone) in [
            (Some("Weathered Runestone"), 1, Value::Null, Zone::Graveyard),
            (None, 1, json!("Battlefield"), Zone::Battlefield),
            (Some("Weathered Runestone"), 2, Value::Null, Zone::Graveyard),
            (None, 2, Value::Null, Zone::Battlefield),
        ] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            mana(&mut s, ManaType::White, 3);
            let spell = card(&mut s, P0, "Sevinne's Reclamation", Zone::Hand);
            let land = card(&mut s, P0, "Island", Zone::Hand);
            let other = (lands == 2).then(|| card(&mut s, P0, "Island", Zone::Hand));
            let mox = card(&mut s, P0, "Mox Diamond", Zone::Graveyard);
            if let Some(name) = blocker {
                card(&mut s, P1, name, Zone::Battlefield);
            }
            let mut r = build(s);
            r.cast(spell).target_object(mox).resolve();
            let v = prompt(&mut r, mox);
            assert_eq!(v["question"]["type"], "DiscardLandForEntry");
            assert_eq!(v["question"].get("destination"), Some(&destination));
            assert_eq!(
                v["outcomes"][0]["label"],
                json!({"type":"DiscardLandForEntry","destination":destination})
            );
            let (default, tone) = if blocker.is_some() {
                (Value::Null, "discards")
            } else {
                (json!({"type":"Accept"}), "safe")
            };
            assert_eq!(
                (v.get("default_answer"), &v["outcomes"][0]["tone"]),
                (Some(&default), &json!(tone)),
                "{lands} land(s), blocker = {blocker:?}"
            );
            r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
            if let Some(other) = other {
                assert!(matches!(
                    &r.state().waiting_for,
                    WaitingFor::DiscardChoice { player: P0, count: 1, cards, .. }
                        if cards.len() == 2 && cards.contains(&land) && cards.contains(&other)
                ));
                r.act(GameAction::SelectCards { cards: vec![land] })
                    .unwrap();
                assert_eq!(r.state().objects[&other].zone, Zone::Hand);
            }
            complete(&r);
            assert_eq!(r.state().objects[&mox].zone, final_zone);
            assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
            // The blocked board still takes the discard; that offer predates this
            // presentation and is left unpinned here.
            if blocker.is_none() {
                assert_eq!(r.state().objects[&land].zone, Zone::Graveyard);
            }
        }
    }

    #[test]
    fn reclamation_life_payment_respects_soulless_jailer() {
        for blocked in [true, false] {
            for index in [0, 1] {
                let mut s = GameScenario::new();
                s.at_phase(Phase::PreCombatMain);
                mana(&mut s, ManaType::White, 3);
                let spell = card(&mut s, P0, "Sevinne's Reclamation", Zone::Hand);
                let land = card(&mut s, P0, "Steam Vents", Zone::Graveyard);
                if blocked {
                    s.add_creature_from_oracle(
                        P1,
                        "Soulless Jailer",
                        0,
                        4,
                        "Permanent cards in graveyards can't enter the battlefield.\nPlayers can't cast noncreature spells from graveyards or exile.",
                    )
                    .as_artifact_creature()
                    .with_subtypes(vec!["Phyrexian", "Golem"]);
                }
                let mut r = build(s);
                r.cast(spell).target_object(land).resolve();
                let v = prompt(&mut r, land);
                let paid = (!blocked).then_some("Untapped");
                let declined = (!blocked).then_some("Tapped");
                assert_eq!(v["question"]["type"], "PayLifeForEntry");
                assert_eq!(v["question"]["entry"], json!(paid));
                assert_eq!(v["outcomes"][0]["label"]["entry"], json!(paid));
                assert_eq!(v["outcomes"][1]["label"]["entry"], json!(declined));
                r.act(GameAction::ChooseReplacement { index }).unwrap();
                complete(&r);
                if blocked {
                    // The offer itself predates this presentation; only the
                    // refused entry is pinned.
                    assert_eq!(r.state().objects[&land].zone, Zone::Graveyard);
                } else {
                    assert_eq!(r.life(P0), if index == 0 { 18 } else { 20 });
                    assert_eq!(r.state().objects[&land].zone, Zone::Battlefield);
                    assert_eq!(r.state().objects[&land].tapped, index == 1);
                }
            }
        }
    }

    #[test]
    fn no_discardable_land_never_offers_payment() {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let id = card(&mut s, P0, "Mox Diamond", Zone::Hand);
        let spell = card(&mut s, P0, "Ponder", Zone::Hand);
        let mut r = build(s);
        r.cast(id).resolve();
        complete(&r);
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        assert!(r.state().players[0].graveyard.contains(&id));
        assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
        assert!(r.state().replacement_auto_choices.is_empty());
        assert!(r.state().pending_replacement.is_none());
    }

    #[test]
    fn modal_land_face() {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let id = card(&mut s, P0, "Agadeem's Awakening", Zone::Hand);
        let mut r = build(s);
        play(&mut r, id);
        let v = prompt(&mut r, id);
        assert_eq!(v["source"]["name"], "Agadeem, the Undercrypt");
        assert_eq!(v["question"]["amount"], 3);
        assert_eq!(v["outcomes"][0]["label"]["life"]["after"], 17);
        r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
        complete(&r);
        assert_eq!(r.life(P0), 17);
        assert!(r.state().objects[&id].modal_back_face);
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }

    fn order(r: &mut GameRunner, first: ObjectId) {
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(candidates.len(), 2);
        let index = candidates
            .iter()
            .position(|c| c.source_id == first)
            .unwrap();
        assert!(wire(r.state(), Some(P0))["derived"]
            .get("choice_presentation")
            .is_none());
        r.act(GameAction::ChooseReplacement { index }).unwrap();
    }

    #[test]
    fn competing_entry_orders() {
        for shock_first in [true, false] {
            for index in [0, 1] {
                let mut s = GameScenario::new();
                s.at_phase(Phase::PreCombatMain);
                let enchant = card(&mut s, P0, "Spelunking", Zone::Battlefield);
                let id = card(&mut s, P0, "Steam Vents", Zone::Hand);
                let mut r = build(s);
                play(&mut r, id);
                order(&mut r, if shock_first { id } else { enchant });
                let v = prompt(&mut r, id);
                if shock_first {
                    assert!(v["question"]["entry"].is_null());
                    for row in v["outcomes"].as_array().unwrap() {
                        assert!(row["label"]["entry"].is_null());
                    }
                } else {
                    assert_eq!(v["question"]["entry"], "Untapped");
                    assert_eq!(v["outcomes"][0]["label"]["entry"], "Untapped");
                    assert_eq!(v["outcomes"][1]["label"]["entry"], "Tapped");
                }
                r.act(GameAction::ChooseReplacement { index }).unwrap();
                complete(&r);
                assert_eq!(r.life(P0), if index == 0 { 18 } else { 20 });
                assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
                assert_eq!(r.state().objects[&id].tapped, !shock_first && index == 1);
            }
        }
    }

    #[test]
    fn archon_entry() {
        let (r, id) = land(20, Some((P1, "Archon of Emeria")));
        complete(&r);
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        assert!(r.state().objects[&id].tapped);
        assert_eq!(r.life(P0), 20);
    }

    #[test]
    fn fetched_lands() {
        for (farseek, active) in [(true, false), (false, true), (false, false)] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let id = card(&mut s, P0, "Steam Vents", Zone::Library);
            let source = if farseek {
                mana(&mut s, ManaType::Green, 2);
                card(&mut s, P0, "Farseek", Zone::Hand)
            } else {
                card(&mut s, P1, "Bloodletter of Aclazotz", Zone::Battlefield);
                card(&mut s, P0, "Scalding Tarn", Zone::Battlefield)
            };
            let mut r = build(s);
            if active {
                r.state_mut().active_player = P1;
            }
            if farseek {
                r.cast(source).resolve();
            } else {
                r.activate(source, 0).resolve();
            }
            assert!(
                matches!(&r.state().waiting_for,WaitingFor::SearchChoice{player:P0,cards,..} if cards.contains(&id)),
                "{:?}",
                r.state().waiting_for
            );
            r.act(GameAction::SelectCards { cards: vec![id] }).unwrap();
            if !farseek {
                let v = prompt(&mut r, id);
                let before = if active { 18 } else { 19 };
                assert_eq!(r.life(P0), before);
                assert_eq!(
                    v["outcomes"][0]["label"]["life"],
                    if active {
                        Value::Null
                    } else {
                        json!({"before":19,"after":17})
                    }
                );
                assert_eq!(v["outcomes"][1]["label"]["life"].is_null(), active);
                r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
            }
            complete(&r);
            assert_eq!(
                r.life(P0),
                if farseek {
                    20
                } else if active {
                    14
                } else {
                    17
                }
            );
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
            assert_eq!(r.state().objects[&id].tapped, farseek);
        }
    }

    #[test]
    fn no_life_total_does_not_project_the_horde_seats_stored_value() {
        use engine::types::format::{ChallengeDeck, FormatConfig};
        let mut config = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
        config.archenemy_player = Some(P0);
        let mut s = GameScenario::new_with_format(config, 3, 42);
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Forest", "Plains"])
            .with_life(P0, 20);
        let id = card(&mut s, P0, "Steam Vents", Zone::Hand);
        let mut r = build(s);
        assert!(r.state().players[0].has_no_life_total);
        r.state_mut().active_player = P0;
        r.state_mut().priority_player = P0;
        r.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
        play(&mut r, id);
        let v = prompt(&mut r, id);
        for row in v["outcomes"].as_array().unwrap() {
            assert!(row["label"]["life"].is_null());
        }
        r.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
        complete(&r);
    }

    #[test]
    fn shared_life_is_not_an_individual_total() {
        let mut s = GameScenario::new_with_format(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        s.at_phase(Phase::PreCombatMain);
        let id = card(&mut s, P0, "Steam Vents", Zone::Hand);
        let mut r = build(s);
        play(&mut r, id);
        let v = prompt(&mut r, id);
        for row in v["outcomes"].as_array().unwrap() {
            assert!(row["label"]["life"].is_null());
        }
        r.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
        complete(&r);
        assert!(r.state().objects[&id].tapped);
    }

    #[test]
    fn viewer_and_identity() {
        let (mut r, id) = land(20, None);
        let v = prompt(&mut r, id);
        assert_eq!(v["source"]["object_id"], json!(id));
        for viewer in [None, Some(P1)] {
            let e = wire(r.state(), viewer);
            let c = &e["state"]["waiting_for"]["data"]["candidates"][0];
            assert_eq!(c["source_id"], 0);
            assert_ne!(c["source_name"], "Steam Vents");
        }
        let mut hidden = filter_state_for_viewer(r.state(), P0);
        hidden
            .objects
            .get_mut(&id)
            .unwrap()
            .display_visible_to_viewer = false;
        let envelope = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            r.state(),
            &hidden,
            Some(P0),
        ))
        .unwrap();
        assert_eq!(
            envelope["derived"]["choice_presentation"]["source"],
            json!({"name":"Steam Vents","object_id":null})
        );
        if let WaitingFor::ReplacementChoice { candidates, .. } = &mut hidden.waiting_for {
            for candidate in candidates {
                candidate.source_id = ObjectId(0);
                candidate.source_name = "Hidden Card".into();
            }
        }
        let redacted = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            r.state(),
            &hidden,
            Some(P0),
        ))
        .unwrap();
        assert!(redacted["derived"].get("choice_presentation").is_none());
        control_turn(&mut r);
        assert_eq!(choice(&r, P1)["source"], v["source"]);
        let controlled = wire(r.state(), Some(P0));
        assert!(controlled["derived"].get("choice_presentation").is_none());
        assert!(controlled["state"]["waiting_for"]["data"]
            .get("remember_identity")
            .is_none());
        let mut changed = r.state().clone();
        changed.objects.get_mut(&id).unwrap().is_copy = true;
        assert!(wire(&changed, Some(P1))["derived"]
            .get("choice_presentation")
            .is_none());
        let mut changed = r.state().clone();
        if let WaitingFor::ReplacementChoice { candidates, .. } = &mut changed.waiting_for {
            for c in candidates {
                c.source_name.clear();
            }
        }
        assert!(wire(&changed, Some(P1))["derived"]
            .get("choice_presentation")
            .is_none());
        let mut changed = r.state().clone();
        let engine::types::proposed_event::ProposedEvent::ZoneChange {
            enter_transformed, ..
        } = &mut changed.pending_replacement.as_mut().unwrap().proposed
        else {
            panic!()
        };
        *enter_transformed = true;
        assert!(wire(&changed, Some(P1))["derived"]
            .get("choice_presentation")
            .is_none());
    }

    #[test]
    fn other_entry_costs_keep_their_real_prompts() {
        for name in [
            "Lotus Vale",
            "Multiversal Passage",
            "Theorist's Sanctum",
            "The Mimeoplasm",
        ] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let id = card(&mut s, P0, name, Zone::Hand);
            match name {
                "Lotus Vale" => {
                    for n in ["Island", "Forest"] {
                        card(&mut s, P0, n, Zone::Battlefield);
                    }
                }
                "Theorist's Sanctum" => {
                    card(&mut s, P0, "Jace Beleren", Zone::Hand);
                }
                "The Mimeoplasm" => {
                    for n in ["Memnite", "Serra Angel"] {
                        card(&mut s, P0, n, Zone::Graveyard);
                    }
                    s.with_mana_pool(
                        P0,
                        [
                            ManaType::Green,
                            ManaType::Blue,
                            ManaType::Black,
                            ManaType::Green,
                            ManaType::Green,
                        ]
                        .map(|m| ManaUnit::new(m, ObjectId(0), false, vec![]))
                        .into(),
                    );
                }
                _ => {}
            }
            let mut r = build(s);
            if name == "The Mimeoplasm" {
                r.cast(id).resolve();
            } else {
                play(&mut r, id);
            }
            assert!(
                matches!(&r.state().waiting_for,WaitingFor::ReplacementChoice{player:P0,kind:ReplacementChoiceKind::OptionalBranch,candidates,..} if candidates.len()==2 && candidates.iter().all(|c|c.source_id==id)),
                "{name}: {:?}",
                r.state().waiting_for
            );
            assert!(wire(r.state(), Some(P0))["derived"]
                .get("choice_presentation")
                .is_none());
        }
    }
}

const BIDENT: &str = "Bident of Thassa";
const DRAW: &str = "you may draw a card.";
const VEX_DRAW: &str = "That spell's controller may draw a card.";

fn draw_prompt(
    r: &GameRunner,
    seat: PlayerId,
    drawer: PlayerId,
    count: u32,
    printed: Option<(&str, &str)>,
) -> Value {
    use engine::types::ability::PrintedProducer;
    let state = r.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
        "{:?}",
        state.waiting_for
    );
    assert_eq!(authorized_submitters(state), [seat]);
    let frame = state.active_optional_effect_frame().unwrap();
    assert!(matches!(frame.ability.effect, Effect::Draw {
        count: engine::types::ability::QuantityExpr::Fixed { value }, ..
    } if u32::try_from(value) == Ok(count)));
    let binding = frame.ability.printed_clause.get().as_deref();
    if let Some((name, fragment)) = printed {
        let face = shared_card_db().unwrap().get_face_by_name(name).unwrap();
        let (node, producer, depth) =
            if frame.ability.cast_occurrence.is_some() && frame.ability.trigger_source.is_none() {
                (
                    face.abilities[0].sub_ability.as_deref().unwrap(),
                    PrintedProducer::Spell(0),
                    1,
                )
            } else {
                (
                    face.triggers[0].execute.as_deref().unwrap(),
                    PrintedProducer::Trigger(0),
                    0,
                )
            };
        let expected = node
            .printed_clause
            .get()
            .as_deref()
            .unwrap_or_else(|| panic!("missing fixture for {name}"));
        assert_eq!(expected.face_name, name);
        assert_eq!(expected.fragment, fragment);
        assert_eq!((expected.producer, expected.depth), (producer, depth));
        assert_eq!(binding, Some(expected));
        assert_private(state);
    }
    let view = choice(r, seat);
    let player = if seat == drawer {
        json!({"type":"You"})
    } else {
        json!({"type":"Player","id":drawer.0})
    };
    assert_eq!(
        view["question"],
        json!({"type":"DrawCards","player":player,"count":count})
    );
    assert_eq!(view["default_answer"]["type"], "Accept");
    for (i, answer) in ["Accept", "Decline"].into_iter().enumerate() {
        assert_eq!(view["outcomes"][i]["answer"]["type"], answer);
        assert_eq!(view["outcomes"][i]["tone"], "neutral");
    }
    assert_eq!(view["outcomes"][0]["label"], view["question"]);
    assert_eq!(view["outcomes"][1]["label"]["type"], "DontDraw");
    steps(&view, None, None);
    match printed {
        Some((name, fragment)) => assert_rules(&view, name, fragment),
        None => assert!(view.get("rules_text").is_none(), "{view}"),
    }
    view
}

// CR 121.1: verify the actual top cards and every seat, including delegated decisions.
fn answer_draw(r: &mut GameRunner, drawer: PlayerId, accept: bool) {
    let seat = authorized_submitters(r.state())[0];
    let view = choice(r, seat);
    let count = view["question"]["count"].as_u64().unwrap() as usize;
    let before = r.state().clone();
    let result = apply(
        r.state_mut(),
        seat,
        GameAction::DecideOptionalEffect { accept },
    )
    .unwrap();
    // CR 121.2: multiple cards are drawn one at a time, in library order.
    let draws: Vec<_> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardDrawn {
                player_id,
                object_id,
                nth_in_turn,
                ..
            } => Some((*player_id, *object_id, *nth_in_turn)),
            _ => None,
        })
        .collect();
    let drawn = if accept { count } else { 0 };
    let prior = before.players[usize::from(drawer.0)].cards_drawn_this_turn;
    let expected: Vec<_> = before
        .library_of(drawer)
        .iter()
        .take(drawn)
        .zip(prior + 1..)
        .map(|(&card, nth)| (drawer, card, nth))
        .collect();
    assert_eq!(draws, expected, "draw events for accept={accept}");
    for p in &before.players {
        let id = p.id;
        let i = usize::from(id.0);
        let n = if id == drawer { drawn } else { 0 };
        let library = before.library_of(id);
        assert!(library.len() >= n);
        let after = &r.state().players[i].hand;
        assert_eq!(after.len(), p.hand.len() + n);
        assert!(p
            .hand
            .iter()
            .chain(library.iter().take(n))
            .all(|c| after.contains(c)));
        assert!(r.state().library_of(id).iter().eq(library.iter().skip(n)));
    }
}

fn finish_draw(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    assert!(r.state().stack.is_empty());
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert!(r.state().active_optional_effect_frame().is_none());
}

fn single_bident() -> GameRunner {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Forest"]);
    card(&mut s, P0, "Bident of Thassa", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let mut r = build(s);
    attack_until_bident_triggers(&mut r, bears);
    r.advance_until_stack_empty();
    assert_eq!(r.life(P1), 18);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    r
}

#[test]
#[ignore = "refresh the browser draw presentation from a live decision"]
fn capture_printed_draw_fixture() {
    let mut r = single_bident();
    bind_interaction_authority(r.state_mut(), InteractionSessionId("bident".into())).unwrap();
    let view = draw_prompt(&r, P0, P0, 1, Some((BIDENT, DRAW)));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../client");
    std::fs::write(
        root.join("src/adapter/__tests__/bident-choice.json"),
        format!("{}\n", serde_json::to_string_pretty(&view).unwrap()),
    )
    .unwrap();
    answer_draw(&mut r, P0, true);
    finish_draw(&mut r);
}

#[test]
fn printed_draw_survives_checked_restore_without_backfilling_old_frames() {
    for accept in [false, true] {
        let mut r = single_bident();
        bind_interaction_authority(r.state_mut(), InteractionSessionId("bident".into())).unwrap();
        let mut expected = draw_prompt(&r, P0, P0, 1, Some((BIDENT, DRAW)));
        let mut current = restore(checkpoint(r.state()));
        let old = engine::types::ability::without_printed_clauses(|| checkpoint(r.state()));
        assert!(!old.to_string().contains("printed_clause"));
        let mut legacy = restore(old);
        assert_neutral(current.state(), legacy.state());
        assert_eq!(
            draw_prompt(&current, P0, P0, 1, Some((BIDENT, DRAW))),
            expected
        );
        expected.as_object_mut().unwrap().remove("rules_text");
        assert!(legacy
            .state()
            .active_optional_effect_frame()
            .unwrap()
            .ability
            .printed_clause
            .is_none());
        assert_eq!(draw_prompt(&legacy, P0, P0, 1, None), expected);
        for runner in [&mut r, &mut current, &mut legacy] {
            answer_draw(runner, P0, accept);
            finish_draw(runner);
        }
    }
}

#[test]
fn printed_draw_rechecks_live_trigger_identity_and_registry() {
    use engine::types::ability::TriggerDefinitionOccurrenceRef;
    let mut r = single_bident();
    draw_prompt(&r, P0, P0, 1, Some((BIDENT, DRAW)));
    let id = r
        .state()
        .active_optional_effect_frame()
        .unwrap()
        .ability
        .source_id;
    for change in 0..6 {
        let mut state = r.state().clone();
        let obj = state.objects.get_mut(&id).unwrap();
        match change {
            0 => obj.face_down = true,
            1 => obj.incarnation += 1,
            2 => obj.printed_ref.as_mut().unwrap().face_name = "Changed".into(),
            3 => obj.is_copy = true,
            4 => obj.is_token = true,
            _ => {
                let a = &mut state.active_optional_effect_frame_mut().unwrap().ability;
                let TriggerDefinitionOccurrenceRef::Printed { base_set, .. } =
                    &mut a.trigger_definition_ref.as_mut().unwrap().occurrence
                else {
                    panic!()
                };
                base_set.0 += 1;
            }
        }
        draw_prompt(&GameRunner::from_state(state), P0, P0, 1, None);
    }
    // Resolve both answers from the intact parent of the identity faults.
    for accept in [false, true] {
        let mut parent = GameRunner::from_state(r.state().clone());
        answer_draw(&mut parent, P0, accept);
        finish_draw(&mut parent);
    }
    let face = shared_card_db()
        .unwrap()
        .get_face_by_name(BIDENT)
        .unwrap()
        .clone();
    r.state_mut().card_db = None;
    std::sync::Arc::make_mut(&mut r.state_mut().card_face_registry)
        .insert(BIDENT.to_lowercase(), face);
    draw_prompt(&r, P0, P0, 1, Some((BIDENT, DRAW)));
    let mut state = r.state().clone();
    let face = std::sync::Arc::make_mut(&mut state.card_face_registry)
        .get_mut(&BIDENT.to_lowercase())
        .unwrap();
    face.triggers[0].execute.as_mut().unwrap().printed_clause = Default::default();
    assert!(!state
        .active_optional_effect_frame()
        .unwrap()
        .ability
        .printed_clause
        .is_none());
    draw_prompt(&GameRunner::from_state(state), P0, P0, 1, None);
    answer_draw(&mut r, P0, false);
    finish_draw(&mut r);
}

#[test]
fn printed_draw_vex_and_retargeted_copy_have_distinct_authority() {
    for copy in [false, true] {
        for accept in [false, true] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain)
                .with_library_top(P0, &["Plains", "Mountain"])
                .with_library_top(P1, &["Island", "Forest"]);
            let fog_controller = if copy { P0 } else { P1 };
            let fog = card(&mut s, fog_controller, "Fog", Zone::Hand);
            let vex = card(&mut s, P0, "Vex", Zone::Hand);
            card(&mut s, fog_controller, "Forest", Zone::Battlefield);
            let pair = copy.then(|| {
                card(&mut s, P1, "Mountain", Zone::Battlefield);
                (
                    card(&mut s, P1, "Lightning Bolt", Zone::Hand),
                    card(&mut s, P0, "Twincast", Zone::Hand),
                )
            });
            mana(&mut s, ManaType::Blue, 5);
            let mut r = build(s);
            if fog_controller == P1 {
                r.act(GameAction::PassPriority).unwrap();
            }
            r.cast(fog).commit();
            let fog_id = r.state().stack.back().unwrap().id;
            if let Some((bolt, _)) = pair {
                r.act(GameAction::PassPriority).unwrap();
                r.cast(bolt).target_player(P0).commit();
            }
            let target = r.state().stack.back().unwrap().id;
            r.act(GameAction::PassPriority).unwrap();
            r.cast(vex).target_object(target).commit();
            let original = r.state().stack.back().unwrap().id;
            if let Some((bolt, twincast)) = pair {
                // CR 707.10: the copy can change targets and makes its own resolution choice.
                r.cast(twincast).target_object(original).commit();
                r.advance_until_stack_empty();
                assert!(
                    matches!(r.state().waiting_for, WaitingFor::CopyRetarget { .. }),
                    "{:?}",
                    r.state().waiting_for
                );
                r.act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(fog_id)),
                })
                .unwrap();
                let copied = r.state().stack.back().unwrap();
                assert_ne!(copied.id, original);
                assert_eq!(
                    copied.ability().unwrap().targets,
                    [TargetRef::Object(fog_id)]
                );
                r.advance_until_stack_empty();
                assert_eq!(r.state().objects[&fog].zone, Zone::Graveyard);
                assert_eq!(r.state().objects[&bolt].zone, Zone::Stack);
                let a = &r.state().active_optional_effect_frame().unwrap().ability;
                assert!(a.cast_occurrence.is_none() && a.printed_clause.is_none());
                draw_prompt(&r, P0, P0, 1, None);
                answer_draw(&mut r, P0, !accept);
                assert_eq!(r.state().stack.back().unwrap().id, original);
            }
            r.advance_until_stack_empty();
            assert_eq!(
                r.state().objects[&pair.map_or(fog, |p| p.0)].zone,
                Zone::Graveyard
            );
            assert_eq!(r.state().objects[&vex].zone, Zone::Stack);
            let a = &r.state().active_optional_effect_frame().unwrap().ability;
            assert_eq!(a.source_id, vex);
            assert!(a.trigger_definition_ref.is_none() && a.cast_occurrence.is_some());
            assert_eq!(a.cast_occurrence, r.state().objects[&vex].cast_occurrence);
            draw_prompt(&r, P1, P1, 1, Some(("Vex", VEX_DRAW)));
            if !copy {
                vex_proof_faults(&r, vex);
            }
            answer_draw(&mut r, P1, accept);
            finish_draw(&mut r);
            assert_eq!(r.state().objects[&vex].zone, Zone::Graveyard);
            assert_eq!(r.life(P0), 20);
        }
    }
}

fn vex_proof_faults(r: &GameRunner, id: ObjectId) {
    let mut valid = r.state().clone();
    valid.card_db = None;
    let face = shared_card_db()
        .unwrap()
        .get_face_by_name("Vex")
        .unwrap()
        .clone();
    std::sync::Arc::make_mut(&mut valid.card_face_registry).insert("vex".into(), face);
    draw_prompt(
        &GameRunner::from_state(valid.clone()),
        P1,
        P1,
        1,
        Some(("Vex", VEX_DRAW)),
    );
    for change in 0..6 {
        let mut state = valid.clone();
        let face = std::sync::Arc::make_mut(&mut state.card_face_registry)
            .get_mut("vex")
            .unwrap();
        let node = face.abilities[0].sub_ability.as_mut().unwrap();
        match change {
            0 => {
                let cast = state.objects[&id].cast_occurrence.unwrap();
                let journal = state
                    .spells_cast_this_turn_by_player
                    .get_mut(&cast.caster)
                    .unwrap();
                assert_eq!(
                    journal[cast.turn_journal_index as usize]
                        .spell_object_id
                        .take(),
                    Some(id)
                );
            }
            1 => state.objects.get_mut(&id).unwrap().cast_occurrence = None,
            2 => {
                let field = &mut state
                    .active_optional_effect_frame_mut()
                    .unwrap()
                    .ability
                    .printed_clause;
                let mut value = field.get().clone().unwrap();
                value.depth = 0;
                *field = engine::types::display_only::DisplayOnly::new(Some(value));
            }
            3 => {
                let Effect::Draw { count, .. } = &mut *node.effect else {
                    panic!()
                };
                *count = engine::types::ability::QuantityExpr::Fixed { value: 2 };
            }
            4 => node.optional = false,
            _ => face.oracle_text.as_mut().unwrap().push_str(VEX_DRAW),
        }
        draw_prompt(&GameRunner::from_state(state), P1, P1, 1, None);
    }
}

fn combat_firings(r: &mut GameRunner, attackers: &[ObjectId], victim: PlayerId) {
    r.advance_to_combat();
    let attacks = attackers
        .iter()
        .map(|&a| (a, AttackTarget::Player(victim)))
        .collect::<Vec<_>>();
    r.declare_attackers(&attacks).unwrap();
    r.advance_to_phase(Phase::DeclareBlockers);
    for _ in 0..24 {
        match &r.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                r.act(GameAction::OrderTriggers { order }).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[]).unwrap();
            }
            WaitingFor::Priority { .. } if r.state().phase == Phase::CombatDamage => return,
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority).unwrap();
            }
            other => panic!("{other:?}"),
        }
    }
    panic!("no damage step");
}

#[test]
fn printed_draw_same_creature_distinguishes_granted_and_printed_occurrences() {
    use engine::types::ability::TriggerDefinitionOccurrenceRef;
    let name = "Ninja of the Deep Hours";
    for (own, granted) in [(true, true), (true, false), (false, true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Forest", "Mountain"]);
        let ninja = card(&mut s, P0, name, Zone::Battlefield);
        let aura = card(&mut s, P0, "Sixth Sense", Zone::Hand);
        mana(&mut s, ManaType::Green, 1);
        let mut r = build(s);
        r.cast(aura).target_object(ninja).resolve();
        assert_eq!(r.state().objects[&aura].zone, Zone::Battlefield);
        combat_firings(&mut r, &[ninja], P1);
        let firings = r
            .state()
            .stack
            .iter()
            .map(|entry| {
                assert_eq!(entry.source_id, ninja);
                (
                    entry.id,
                    entry
                        .ability()
                        .unwrap()
                        .trigger_definition_ref
                        .clone()
                        .unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(firings.len(), 2);
        assert_ne!(firings[0].0, firings[1].0);
        let mut seen = Vec::new();
        for _ in 0..2 {
            let id = r.state().stack.back().unwrap().id;
            r.advance_until_stack_empty();
            let frame = r.state().active_optional_effect_frame().unwrap();
            let reference = &firings.iter().find(|(key, _)| *key == id).unwrap().1;
            assert_eq!(
                frame.ability.trigger_definition_ref.as_ref(),
                Some(reference)
            );
            let printed = match reference.occurrence {
                TriggerDefinitionOccurrenceRef::Printed {
                    printed_index: 0, ..
                } => true,
                TriggerDefinitionOccurrenceRef::Granted { .. }
                | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. } => false,
                ref other => panic!("{other:?}"),
            };
            seen.push(printed);
            assert_eq!(frame.ability.printed_clause.is_none(), !printed);
            draw_prompt(&r, P0, P0, 1, printed.then_some((name, DRAW)));
            answer_draw(&mut r, P0, if printed { own } else { granted });
        }
        assert_ne!(seen[0], seen[1]);
        finish_draw(&mut r);
    }
}

#[test]
fn printed_draw_edric_distinguishes_source_dealer_and_opponent() {
    let p2 = PlayerId(2);
    for victim in [p2, P0] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::End)
            .with_library_top(P1, &["Island", "Forest", "Plains"]);
        let name = "Edric, Spymaster of Trest";
        let edric = card(&mut s, P0, name, Zone::Battlefield);
        let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let mut r = build(s);
        r.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(r.state().active_player, P1);
        let life = r.life(victim);
        combat_firings(&mut r, &[bears], victim);
        assert_eq!(r.life(victim), life - 2);
        if victim == p2 {
            let entry = r.state().stack.back().unwrap();
            assert_eq!(entry.source_id, edric);
            assert_eq!(entry.controller, P0);
            r.advance_until_stack_empty();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P1, .. }
            ));
            let a = &r.state().active_optional_effect_frame().unwrap().ability;
            assert!(matches!(
                a.effect,
                Effect::Draw {
                    target: TargetFilter::ParentTargetController,
                    ..
                }
            ));
            assert_eq!(
                a.optional_player,
                Some(TargetFilter::ParentTargetController)
            );
            let view = draw_prompt(
                &r,
                P1,
                P1,
                1,
                Some((name, "its controller may draw a card.")),
            );
            assert_eq!(view["trigger_events"][0]["player"], 2);
            answer_draw(&mut r, P1, true);
        } else {
            assert!(r.state().stack.is_empty());
        }
        finish_draw(&mut r);
    }
}

#[test]
fn printed_draw_per_creature_and_fixed_counts() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Forest"]);
    card(&mut s, P0, "Coastal Piracy", Zone::Battlefield);
    let creatures =
        ["Grizzly Bears", "Memnite"].map(|name| card(&mut s, P0, name, Zone::Battlefield));
    let mut r = build(s);
    combat_firings(&mut r, &creatures, P1);
    assert_eq!(r.state().stack.len(), 2);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("coastal".into())).unwrap();
    let mut interactions = Vec::new();
    for accept in [true, false] {
        r.advance_until_stack_empty();
        let view = draw_prompt(&r, P0, P0, 1, Some(("Coastal Piracy", DRAW)));
        interactions.push(view["interaction_id"].as_str().unwrap().to_owned());
        answer_draw(&mut r, P0, accept);
    }
    assert_ne!(interactions[0], interactions[1]);
    finish_draw(&mut r);
    for accept in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::End)
            .with_library_top(P0, &["Forest", "Island", "Swamp"])
            .with_library_top(P1, &["Mountain", "Plains"]);
        card(&mut s, P0, "Consecrated Sphinx", Zone::Battlefield);
        let mut r = build(s);
        r.advance_to_phase(Phase::Draw);
        assert_eq!(r.state().players[1].hand.len(), 1);
        r.advance_until_stack_empty();
        draw_prompt(
            &r,
            P0,
            P0,
            2,
            Some(("Consecrated Sphinx", "you may draw two cards.")),
        );
        answer_draw(&mut r, P0, accept);
        finish_draw(&mut r);

        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Forest", "Island", "Swamp", "Plains"]);
        let heir = card(&mut s, P0, "Saprazzan Heir", Zone::Battlefield);
        let blocks = ["Grizzly Bears", "Memnite"]
            .map(|name| (card(&mut s, P1, name, Zone::Battlefield), heir));
        let mut r = build(s);
        r.advance_to_combat();
        r.declare_attackers(&[(heir, AttackTarget::Player(P1))])
            .unwrap();
        for _ in 0..6 {
            if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            r.act(GameAction::PassPriority).unwrap();
        }
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::DeclareBlockers { player: P1, .. }
            ),
            "{:?}",
            r.state().waiting_for
        );
        r.declare_blockers(&blocks).unwrap();
        assert_eq!(r.state().stack.len(), 1, "{:?}", r.state().waiting_for);
        r.advance_until_stack_empty();
        draw_prompt(
            &r,
            P0,
            P0,
            3,
            Some(("Saprazzan Heir", "you may draw three cards.")),
        );
        answer_draw(&mut r, P0, accept);
        finish_draw(&mut r);
        assert_eq!(r.state().phase, Phase::DeclareBlockers);
    }
}

#[test]
fn printed_draw_departed_sources_and_trigger_copies() {
    for accept in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Forest"]);
        let name = "Solemn Simulacrum";
        let source = card(&mut s, P0, name, Zone::Battlefield);
        let blade = card(&mut s, P0, "Doom Blade", Zone::Hand);
        mana(&mut s, ManaType::Black, 2);
        let mut r = build(s);
        let face = shared_card_db().unwrap().get_face_by_name(name).unwrap();
        let binding = face.triggers[1]
            .execute
            .as_ref()
            .unwrap()
            .printed_clause
            .get()
            .as_deref()
            .unwrap();
        assert_eq!(
            binding.producer,
            engine::types::ability::PrintedProducer::Trigger(1)
        );
        r.cast(blade).target_object(source).commit();
        r.advance_until_stack_empty();
        assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
        let a = &r.state().active_optional_effect_frame().unwrap().ability;
        assert_eq!(a.printed_clause.get().as_deref(), Some(binding));
        assert!(matches!(
            a.trigger_source.as_ref().unwrap().source_read(r.state()),
            engine::types::game_state::TriggerSourceRead::Latched(_)
        ));
        let view = draw_prompt(&r, P0, P0, 1, None);
        assert!(view["source"]["object_id"].is_null());
        answer_draw(&mut r, P0, accept);
        finish_draw(&mut r);

        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Forest"]);
        let source = card(&mut s, P0, BIDENT, Zone::Battlefield);
        let attacker = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let resonator = card(&mut s, P0, "Strionic Resonator", Zone::Battlefield);
        for _ in 0..2 {
            card(&mut s, P0, "Plains", Zone::Battlefield);
        }
        let mut r = build(s);
        attack_until_bident_triggers(&mut r, attacker);
        let original = r.state().stack.back().unwrap().id;
        r.act(GameAction::ActivateAbility {
            source_id: resonator,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        r.pass_both_players();
        assert_eq!(r.state().stack.len(), 2);
        assert_ne!(r.state().stack.back().unwrap().id, original);
        for copied in [true, false] {
            assert_eq!(r.state().stack.back().unwrap().id == original, !copied);
            r.advance_until_stack_empty();
            let a = &r.state().active_optional_effect_frame().unwrap().ability;
            assert_eq!(a.source_id, source);
            assert_eq!(a.printed_clause.is_none(), copied);
            draw_prompt(&r, P0, P0, 1, (!copied).then_some((BIDENT, DRAW)));
            answer_draw(&mut r, P0, if copied { accept } else { !accept });
        }
        finish_draw(&mut r);
    }
}

#[test]
fn printed_draw_blinking_bident_retires_only_the_source_link() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Forest"]);
    let id = card(&mut s, P0, BIDENT, Zone::Battlefield);
    let attacker = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let blink = card(&mut s, P0, "Flicker of Fate", Zone::Hand);
    for _ in 0..2 {
        card(&mut s, P0, "Plains", Zone::Battlefield);
    }
    let mut r = build(s);
    attack_until_bident_triggers(&mut r, attacker);
    let before = r.state().objects[&id].incarnation;
    r.cast(blink).target_object(id).commit();
    r.advance_until_stack_empty();
    assert!(r.state().objects[&id].incarnation > before);
    assert!(!r
        .state()
        .active_optional_effect_frame()
        .unwrap()
        .ability
        .printed_clause
        .is_none());
    assert!(draw_prompt(&r, P0, P0, 1, None)["source"]["object_id"].is_null());
    answer_draw(&mut r, P0, true);
    finish_draw(&mut r);
}

fn play_forest(r: &mut GameRunner, object_id: ObjectId) {
    let card_id = r.state().objects[&object_id].card_id;
    r.act(GameAction::PlayLand { object_id, card_id }).unwrap();
    assert_eq!(r.state().objects[&object_id].zone, Zone::Battlefield);
    r.advance_until_stack_empty();
}

#[test]
fn printed_draw_landfall_distinguishes_emblem_and_delayed_triggers() {
    let mut s = GameScenario::new();
    let name = "Aesi, Tyrant of Gyre Strait";
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Plains"]);
    card(&mut s, P0, name, Zone::Battlefield);
    let forest = card(&mut s, P0, "Forest", Zone::Hand);
    let mut r = build(s);
    play_forest(&mut r, forest);
    draw_prompt(&r, P0, P0, 1, Some((name, DRAW)));
    answer_draw(&mut r, P0, true);
    finish_draw(&mut r);
    for accept in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Plains"]);
        let nissa = card(&mut s, P0, "Nissa, Vital Force", Zone::Battlefield);
        let forest = card(&mut s, P0, "Forest", Zone::Hand);
        let mut r = build(s);
        let obj = r.state_mut().objects.get_mut(&nissa).unwrap();
        obj.set_loyalty(Some(7));
        obj.counters_mut(engine::game::object_reads::Reader::Outside)
            .insert(engine::types::counter::CounterType::Loyalty, 7);
        r.activate(nissa, 2).resolve();
        let emblem = r
            .state()
            .objects
            .values()
            .find(|o| o.zone == Zone::Command)
            .unwrap()
            .id;
        play_forest(&mut r, forest);
        let a = &r.state().active_optional_effect_frame().unwrap().ability;
        assert_eq!(a.source_id, emblem);
        assert!(a.printed_clause.is_none());
        draw_prompt(&r, P0, P0, 1, None);
        answer_draw(&mut r, P0, accept);
        finish_draw(&mut r);
        assert_eq!(r.state().objects[&emblem].zone, Zone::Command);
        assert_eq!(r.state().objects[&nissa].zone, Zone::Battlefield);

        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P0, &["Island", "Plains"]);
        let beck = card(&mut s, P0, "Beck", Zone::Hand);
        let memnite = card(&mut s, P0, "Memnite", Zone::Hand);
        mana(&mut s, ManaType::Green, 1);
        mana(&mut s, ManaType::Blue, 1);
        let mut r = build(s);
        r.cast(beck).resolve();
        assert_eq!(r.state().objects[&beck].zone, Zone::Graveyard);
        assert_eq!(r.state().delayed_triggers.len(), 1);
        r.cast(memnite).commit();
        r.advance_until_stack_empty();
        assert!(r
            .state()
            .active_optional_effect_frame()
            .unwrap()
            .ability
            .printed_clause
            .is_none());
        draw_prompt(&r, P0, P0, 1, None);
        answer_draw(&mut r, P0, accept);
        finish_draw(&mut r);
        assert_eq!(r.state().objects[&memnite].zone, Zone::Battlefield);
    }
}

#[test]
fn printed_draw_end_step_conditions_and_trailing_reminder() {
    for remove in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PostCombatMain)
            .with_library_top(P0, &["Island", "Forest"]);
        card(&mut s, P0, "Drumhunter", Zone::Battlefield);
        let aesi = card(&mut s, P0, "Aesi, Tyrant of Gyre Strait", Zone::Battlefield);
        let blade = card(&mut s, P0, "Doom Blade", Zone::Hand);
        for _ in 0..2 {
            card(&mut s, P0, "Swamp", Zone::Battlefield);
        }
        let mut r = build(s);
        r.advance_to_end_step();
        assert_eq!(r.state().stack.len(), 1);
        if remove {
            r.cast(blade).target_object(aesi).commit();
        }
        r.advance_until_stack_empty();
        if remove {
            assert_eq!(r.state().objects[&aesi].zone, Zone::Graveyard);
            assert_eq!(r.state().library_of(P0).len(), 2);
        } else {
            draw_prompt(&r, P0, P0, 1, Some(("Drumhunter", DRAW)));
            answer_draw(&mut r, P0, true);
        }
        finish_draw(&mut r);

        let mut s = GameScenario::new();
        s.at_phase(Phase::PostCombatMain)
            .with_library_top(P0, &["Island", "Forest"]);
        card(&mut s, P0, "Deathreap Ritual", Zone::Battlefield);
        let pairs = [0, 1].map(|_| {
            (
                card(&mut s, P0, "Doom Blade", Zone::Hand),
                card(&mut s, P1, "Grizzly Bears", Zone::Battlefield),
            )
        });
        mana(&mut s, ManaType::Black, 4);
        let mut r = build(s);
        if remove {
            for (blade, bear) in pairs {
                r.cast(blade).target_object(bear).resolve();
                assert_eq!(r.state().objects[&bear].zone, Zone::Graveyard);
            }
        }
        r.advance_to_end_step();
        assert_eq!(r.state().phase, Phase::End);
        assert_eq!(r.state().stack.len(), usize::from(remove));
        if remove {
            r.advance_until_stack_empty();
            draw_prompt(&r, P0, P0, 1, Some(("Deathreap Ritual", DRAW)));
            answer_draw(&mut r, P0, true);
        }
        finish_draw(&mut r);
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PostCombatMain)
        .with_library_top(P0, &["Island", "Forest"]);
    card(&mut s, P0, "Sygg, River Cutthroat", Zone::Battlefield);
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    mana(&mut s, ManaType::Red, 1);
    let mut r = build(s);
    r.cast(bolt).target_player(P1).resolve();
    assert_eq!(r.life(P1), 17);
    r.advance_to_end_step();
    r.advance_until_stack_empty();
    draw_prompt(&r, P0, P0, 1, None);
    answer_draw(&mut r, P0, true);
    finish_draw(&mut r);
}

#[test]
fn printed_draw_visible_activated_sources_do_not_supply_text() {
    for accept in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P1, &["Island", "Forest"]);
        let source = card(&mut s, P0, "Questing Phelddagrif", Zone::Battlefield);
        mana(&mut s, ManaType::Blue, 1);
        let mut r = build(s);
        r.activate(source, 2)
            .target_player(P1)
            .stop_at_optional()
            .resolve();
        assert!(engine::game::keywords::has_flying(
            &r.state().objects[&source]
        ));
        draw_prompt(&r, P1, P1, 1, None);
        answer_draw(&mut r, P1, accept);
        finish_draw(&mut r);

        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain)
            .with_library_top(P1, &["Island", "Forest"]);
        let source = card(&mut s, P0, "Soldevi Heretic", Zone::Battlefield);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
        mana(&mut s, ManaType::White, 1);
        mana(&mut s, ManaType::Red, 1);
        let mut r = build(s);
        r.activate(source, 0)
            .target_object(bears)
            .target_player(P1)
            .stop_at_optional()
            .resolve();
        assert!(r.state().objects[&source].tapped);
        draw_prompt(&r, P1, P1, 1, None);
        answer_draw(&mut r, P1, accept);
        finish_draw(&mut r);
        r.cast(bolt).target_object(bears).resolve();
        assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
        assert_eq!(
            r.state().objects[&bears].damage_marked(engine::game::object_reads::Reader::Outside),
            1
        );
    }
}

#[test]
fn selvala_equal_power_does_not_offer_a_draw() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island", "Forest"]);
    card(&mut s, P1, "Selvala, Heart of the Wilds", Zone::Battlefield);
    let thopter = card(&mut s, P1, "Ornithopter", Zone::Battlefield);
    let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
    let tusker = card(&mut s, P0, "Kalonian Tusker", Zone::Hand);
    mana(&mut s, ManaType::Green, 3);
    let mut r = build(s);
    r.cast(tusker).commit();
    r.pass_both_players();
    assert_eq!(r.state().objects[&tusker].zone, Zone::Battlefield);
    assert_eq!(r.state().stack.len(), 1);
    // Establish the tie in response so the negative reaches the trigger.
    r.cast(growth).target_object(thopter).commit();
    r.pass_both_players();
    assert_eq!(r.state().objects[&growth].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1);
    finish_draw(&mut r);
    assert_eq!(r.state().library_of(P0).len(), 2);
}

mod bargain;
mod buyback;
mod casting_cost;
mod casualty;
mod choice_source;
mod conspire;
mod graveyard_return;
mod kicker;
mod library_search;
mod offspring;
mod repeatable;
mod resolution_payment;
mod suspended_cast;
mod teamwork;
