//! Prompts whose existence or payload is private reach only those who may know
//! (CR 402.3, CR 400.2). Each row asserts on the full state first.

use engine::game::game_object::GameObject;
use engine::game::planechase::{is_planar_ability_source, planar_ability_sentinel_id};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::game::zones::create_object;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, Effect, QuantityExpr, ReplacementDefinition,
    ReplacementPlayerScope, ResolvedAbility, TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::log::GameLogEntry;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

fn mana(s: &mut GameScenario, c: &[ManaType]) {
    s.with_mana_pool(
        P0,
        c.iter()
            .map(|&t| ManaUnit::new(t, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn main_phase() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s
}

fn cast(r: &mut GameRunner, id: ObjectId) -> (Vec<GameEvent>, Vec<GameLogEntry>) {
    let card_id = r.state().objects[&id].card_id;
    let x = r
        .act(GameAction::CastSpell {
            object_id: id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    (x.events, x.log_entries)
}

fn others(s: &GameState) -> Vec<GameState> {
    vec![
        filter_state_for_viewer(s, P1),
        filter_state_for_viewer(s, PlayerId(255)),
        filter_state_for_unseated_viewer(s),
    ]
}

fn concealed(s: &GameState, what: &str) {
    for o in others(s) {
        assert_eq!(o.waiting_for, WaitingFor::Priority { player: P0 }, "{what}");
    }
    assert_eq!(
        std::mem::discriminant(&filter_state_for_viewer(s, P0).waiting_for),
        std::mem::discriminant(&s.waiting_for),
        "{what}"
    );
}

#[test]
fn face_down_cast_choice_is_hidden_from_everyone_else() {
    let mut s = GameScenario::new_n_player(2, 42);
    s.at_phase(Phase::PreCombatMain);
    let id = s.add_creature_to_hand(P0, "Hidden Dragonslayer", 2, 1).with_subtypes(vec!["Human", "Warrior"])
        .from_oracle_text_with_keywords(&["Lifelink", "Megamorph"], "Lifelink\nMegamorph {2}{W} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its megamorph cost and put a +1/+1 counter on it.)\nWhen this creature is turned face up, destroy target creature with power 4 or greater an opponent controls.").id();
    mana(&mut s, &[ManaType::Colorless; 3]);
    let mut r = s.build();
    cast(&mut r, id);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ));
    concealed(r.state(), "face down");
    r.act(GameAction::ChooseAlternativeCast {
        choice: AlternativeCastDecision::Alternative,
    })
    .expect("alt");
    let j = |p| serde_json::to_string(&filter_state_for_viewer(r.state(), p)).unwrap();
    assert!(!j(P1).contains("Dragonslayer") && !j(P1).contains("Megamorph"));
    assert!(j(P0).contains("Dragonslayer"));
}

#[test]
fn splice_offer_is_hidden_from_everyone_else() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = main_phase();
    let ray = s.add_real_card(P0, "Glacial Ray", Zone::Hand, db);
    let haze = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Ethereal Haze",
            true,
            "Prevent all damage that would be dealt by creatures this turn.",
        )
        .with_subtypes(vec!["Arcane"])
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White],
        })
        .id();
    mana(
        &mut s,
        &[ManaType::White, ManaType::Red, ManaType::Colorless],
    );
    let mut r = s.build();
    cast(&mut r, haze);
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::SpliceOffer { .. }
    ));
    concealed(r.state(), "splice");
    let x = r
        .act(GameAction::RespondToSpliceOffer { card: Some(ray) })
        .expect("splice");
    let e = serde_json::to_string(&filter_events_for_viewer(&x.events, r.state(), P1)).unwrap();
    assert!(e.contains("Glacial Ray"));
}

#[test]
fn filtered_discard_choice_does_not_count_matching_cards() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = main_phase();
    s.with_library_top(P0, &["A", "B", "C"]);
    let h = s.add_real_card(P0, "Hypothesizzle", Zone::Hand, db);
    for n in ["Forest", "Forest"] {
        s.add_real_card(P0, n, Zone::Hand, db);
    }
    mana(
        &mut s,
        &[
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    cast(&mut r, h);
    for _ in 0..12 {
        match &r.state().waiting_for {
            WaitingFor::DiscardChoice { .. } => break,
            WaitingFor::OptionalEffectChoice { .. } => {
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .unwrap();
            }
            _ => {
                r.act(GameAction::PassPriority).unwrap();
            }
        }
    }
    let n = |s: &GameState| match &s.waiting_for {
        WaitingFor::DiscardChoice { cards, .. } => cards.len(),
        w => panic!("{w:?}"),
    };
    // The hand holds four cards; only the two nonland ones are listed.
    assert_eq!(n(r.state()), 2);
    for o in others(r.state()) {
        assert_eq!(n(&o), 0);
    }
}

fn lurker(creature_in_hand: bool) -> usize {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = main_phase();
    let c = s.add_real_card(P0, "Crypt Lurker", Zone::Hand, db);
    if creature_in_hand {
        s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    } else {
        s.add_real_card(P0, "Forest", Zone::Hand, db);
    }
    mana(
        &mut s,
        &[
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    cast(&mut r, c);
    for _ in 0..16 {
        match r.state().waiting_for {
            WaitingFor::ResolutionOptionalPaymentChoice { .. } => break,
            WaitingFor::OptionalEffectChoice { .. } => {
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .unwrap();
            }
            _ => {
                r.act(GameAction::PassPriority).unwrap();
            }
        }
    }
    let n = |s: &GameState| match &s.waiting_for {
        WaitingFor::ResolutionOptionalPaymentChoice { costs, .. } => costs.len(),
        w => panic!("{w:?}"),
    };
    for o in others(r.state()) {
        assert_eq!(n(&o), 0);
    }
    assert_eq!(n(&filter_state_for_viewer(r.state(), P0)), n(r.state()));
    n(r.state())
}

#[test]
fn optional_payment_does_not_reveal_a_payable_discard() {
    assert_eq!((lurker(true), lurker(false)), (2, 1));
}

fn bullseye(nonland: bool) -> usize {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = main_phase();
    let b = s.add_real_card(P0, "Bullseye, Death Dealer", Zone::Battlefield, db);
    s.add_artifact_from_oracle(P0, "Bullseye Fodder", "");
    s.add_real_card(
        P0,
        if nonland { "Grizzly Bears" } else { "Forest" },
        Zone::Hand,
        db,
    );
    mana(&mut s, &[ManaType::Colorless; 3]);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    r.act(GameAction::ActivateAbility {
        source_id: b,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate");
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P1)),
    })
    .expect("target");
    let n = |s: &GameState| match &s.waiting_for {
        WaitingFor::ActivationCostOneOfChoice { costs, .. } => costs.len(),
        w => panic!("{w:?}"),
    };
    for o in others(r.state()) {
        assert_eq!(n(&o), 0);
    }
    n(r.state())
}

#[test]
fn activation_cost_choice_does_not_reveal_a_payable_discard() {
    assert_eq!((bullseye(true), bullseye(false)), (2, 1));
}

#[test]
fn modal_face_choice_during_a_resolution_is_hidden() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = main_phase();
    s.with_library_top(P0, &["A", "B", "C"]);
    s.add_creature(P0, "Elf", 1, 1);
    let ex = s.add_real_card(P0, "Rishkar's Expertise", Zone::Hand, db);
    let fc = s.add_real_card(P0, "Flamescroll Celebrant", Zone::Hand, db);
    mana(
        &mut s,
        &[
            ManaType::Green,
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    cast(&mut r, ex);
    r.advance_until_stack_empty();
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept");
    r.act(GameAction::SelectCards { cards: vec![fc] })
        .expect("select");
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ModalFaceChoice { .. }
    ));
    concealed(r.state(), "modal");
    r.act(GameAction::CancelCast).expect("cancel");
    let j = serde_json::to_string(&filter_state_for_viewer(r.state(), P1)).unwrap();
    assert!(!j.contains("Flamescroll") && !j.contains("Revel in Silence"));
    assert_eq!(r.state().objects[&fc].zone, Zone::Hand);
}

#[test]
fn unfiltered_discard_choice_looks_the_same() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = main_phase();
    s.with_library_top(P0, &["A", "B", "C"]);
    let study = s.add_real_card(P0, "Careful Study", Zone::Hand, db);
    // More than two cards in hand, so the discard is a choice.
    s.with_cards_in_hand(P0, &["D", "E"]);
    mana(&mut s, &[ManaType::Blue]);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    cast(&mut r, study);
    r.advance_until_stack_empty();
    let n = |s: &GameState| match &s.waiting_for {
        WaitingFor::DiscardChoice { cards, .. } => cards.len(),
        w => panic!("{w:?}"),
    };
    assert_eq!(n(r.state()), 4);
    assert_eq!(n(&filter_state_for_viewer(r.state(), P0)), 4);
    for o in others(r.state()) {
        assert_eq!(n(&o), 0);
    }
}

#[test]
fn actor_only_prompts_follow_turn_control() {
    let mut s = GameScenario::new_n_player(2, 42);
    s.at_phase(Phase::PreCombatMain);
    let id = s
        .add_creature_to_hand(P0, "Hidden Dragonslayer", 2, 1)
        .with_subtypes(vec!["Human", "Warrior"])
        .from_oracle_text_with_keywords(&["Lifelink", "Megamorph"], "Lifelink\nMegamorph {2}{W}")
        .id();
    mana(&mut s, &[ManaType::Colorless; 3]);
    let mut r = s.build();
    cast(&mut r, id);
    r.state_mut().turn_decision_controller = Some(P1);
    let s = r.state();
    assert!(matches!(
        s.waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ));
    // CR 724.4: a player controlling another sees what they see.
    for seat in [P0, P1] {
        assert_eq!(filter_state_for_viewer(s, seat).waiting_for, s.waiting_for);
    }
    assert_eq!(
        filter_state_for_unseated_viewer(s).waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

/// Planar object not placed in any zone vector — caller owns command vs deck placement
/// (mirrors `planechase_tests::create_planar_object`).
fn make_plane_object(state: &mut GameState, card_id: u32, name: &str) -> ObjectId {
    let id = ObjectId(state.next_object_id);
    state.next_object_id += 1;
    let mut obj = GameObject::new(
        id,
        CardId(u64::from(card_id)),
        P0,
        name.to_string(),
        Zone::Command,
    );
    let mut card_type = CardType::default();
    card_type.core_types.push(CoreType::Plane);
    obj.card_types = card_type;
    state.objects.insert(id, obj);
    id
}

fn setup_planechase_two_deep(state: &mut GameState) -> (ObjectId, ObjectId, ObjectId) {
    state.format_config = FormatConfig::planechase();
    let active = make_plane_object(state, 1, "Active Plane");
    state.command_zone.push_back(active);
    let deck_top = make_plane_object(state, 2, "Deck Top");
    let deck_second = make_plane_object(state, 3, "Deck Second");
    if let Some(obj) = state.objects.get_mut(&deck_top) {
        obj.face_down = true;
    }
    if let Some(obj) = state.objects.get_mut(&deck_second) {
        obj.face_down = true;
    }
    state.planar_deck.push_back(deck_top);
    state.planar_deck.push_back(deck_second);
    state.planar_controller = Some(P0);
    (active, deck_top, deck_second)
}

fn install_susan_replacement(state: &mut GameState, source: ObjectId) {
    let execute = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::ArrangePlanarDeckTop {
            count: QuantityExpr::Fixed { value: 2 },
            keep_on_top: QuantityExpr::Fixed { value: 1 },
        },
    )
    .sub_ability(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Planeswalk,
    ));
    let mut replacement = ReplacementDefinition::new(ReplacementEvent::Planeswalk).execute(execute);
    replacement.valid_player = Some(ReplacementPlayerScope::You);
    state
        .objects
        .get_mut(&source)
        .expect("replacement host exists")
        .replacement_definitions
        .push(replacement);
}

#[test]
fn planar_deck_arrangement_does_not_name_the_top_cards() {
    let mut state = GameState::new_two_player(42);
    state.active_player = P0;
    let (_active_id, deck_top, deck_second) = setup_planechase_two_deep(&mut state);

    let susan = create_object(
        &mut state,
        CardId(100),
        P0,
        "Susan Foreman".to_string(),
        Zone::Battlefield,
    );
    install_susan_replacement(&mut state, susan);

    let sentinel = planar_ability_sentinel_id(P0);
    assert!(is_planar_ability_source(sentinel));
    let ability = ResolvedAbility::new(Effect::Planeswalk, vec![], sentinel, P0);
    let mut events = Vec::new();
    engine::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
        .expect("planeswalking ability resolves");

    let cards = |s: &GameState| match &s.waiting_for {
        WaitingFor::ArrangePlanarDeckTopChoice { cards, .. } => cards.clone(),
        w => panic!("{w:?}"),
    };
    assert_eq!(cards(&state), vec![deck_top, deck_second]);
    for o in others(&state) {
        assert_eq!(cards(&o), vec![ObjectId(0), ObjectId(0)]);
    }
    assert_eq!(
        cards(&filter_state_for_viewer(&state, P0)),
        vec![deck_top, deck_second]
    );
}
