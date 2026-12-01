//! Planar Genesis conditional-hand-keep fence.
//!
//! CARD TEXT (Planar Genesis, {G}{U} instant, Scryfall-verified):
//! "Look at the top four cards of your library. You may put a land card from
//! among them onto the battlefield tapped. If you don't, put a card from among
//! them into your hand. Put the rest on the bottom of your library in a random
//! order."
//!
//! The conditional hand keep is an explicitly fenced gap: it lowers to a
//! sibling receipt that no-ops at runtime, and NEVER enters the unconditional
//! second-keep path. Before this change it did — every cast raised the land
//! prompt followed by a phantom unconditional hand prompt.
//!
//! Bearing rulings (Ravenous Gigamole + its Tomakul Scrapsmith artifact twin):
//! an impossible pick counts as "don't" — with no land among the looked-at
//! cards the decline branch is taken, which here means no second prompt.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::zones::create_object;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text — a paraphrase can take a different parser branch and
/// go green while the real card stays broken.
const PLANAR_GENESIS: &str = "Look at the top four cards of your library. You may put a land card from among them onto the battlefield tapped. If you don't, put a card from among them into your hand. Put the rest on the bottom of your library in a random order.";

fn planar_genesis_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
        generic: 0,
    }
}

fn add_mana(runner: &mut GameRunner, ty: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(ty, ObjectId(0), false, vec![]);
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

/// Put a typed card into P0's library. `create_object` appends to the
/// library's back, so the first-added card is the top of the library.
fn add_library_card(runner: &mut GameRunner, name: &str, core_type: CoreType) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    let id = create_object(
        runner.state_mut(),
        card_id,
        P0,
        name.to_string(),
        Zone::Library,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(core_type);
    id
}

/// The Priority-empty halt: no second DigChoice, no DigBottomOrder, and the
/// stack is empty — the spell fully resolved and the fenced sibling no-opped.
fn assert_priority_empty(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected a Priority halt (no phantom hand prompt, no DigBottomOrder), got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty at the Priority halt"
    );
}

/// CR 608.2c + CR 608.2d + CR 701.20e + CR 401.4: taking the land puts it onto
/// the battlefield tapped, the other 3 are bottomed (as a set — random
/// order), and the halt is Priority-empty with the hand untouched (the fenced
/// sibling no-ops). THE REGRESSION ASSERTION is the halt: pre-fix a phantom
/// unconditional hand prompt followed the land prompt.
#[test]
fn planar_genesis_take_land_enters_tapped_and_rests_bottomed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Planar Genesis", true, PLANAR_GENESIS);
    builder.with_mana_cost(planar_genesis_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    let land = add_library_card(&mut runner, "Frontier Land", CoreType::Land);
    let mut others = Vec::new();
    for index in 0..3 {
        others.push(add_library_card(
            &mut runner,
            &format!("Look{index}"),
            CoreType::Creature,
        ));
    }
    let sentinel = add_library_card(&mut runner, "Deep Sentinel", CoreType::Creature);
    add_mana(&mut runner, ManaType::Green, 1);
    add_mana(&mut runner, ManaType::Blue, 1);

    let outcome = runner.cast(spell_id).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::DigChoice {
            player,
            cards,
            keep_count,
            kept_destination,
            up_to,
            selectable_cards,
            ..
        } => {
            assert_eq!(*player, P0, "P0 looks and chooses");
            assert_eq!(cards.len(), 4, "look at the top four cards");
            assert_eq!(*keep_count, 1);
            assert!(up_to, "the land keep is optional");
            assert_eq!(*kept_destination, Some(Zone::Battlefield));
            assert!(
                selectable_cards.contains(&land),
                "the land is selectable for the battlefield keep"
            );
            assert!(
                !cards.contains(&sentinel),
                "the sentinel sits below the looked-at window"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    };
    runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .expect("taking the land must be accepted");

    assert_priority_empty(&runner);
    runner.advance_until_stack_empty();

    let st = runner.state();
    assert_eq!(
        st.objects[&land].zone,
        Zone::Battlefield,
        "the taken land is on the battlefield"
    );
    assert!(st.objects[&land].tapped, "the taken land enters tapped");
    for id in &others {
        assert_eq!(
            st.objects[id].zone,
            Zone::Library,
            "unkept card {id:?} is back in the library"
        );
    }
    // The 3 unkept cards are the bottom three of the library, as a set
    // (random order — never asserted as a sequence).
    let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
    assert_eq!(library.len(), 4, "three bottomed plus the sentinel");
    let bottom: std::collections::HashSet<ObjectId> =
        library[library.len() - 3..].iter().copied().collect();
    assert_eq!(
        bottom,
        others.iter().copied().collect(),
        "the bottom three are exactly the unkept cards"
    );
    assert!(
        st.players[0].hand.is_empty(),
        "nothing went to hand — the fenced sibling no-ops"
    );
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
}

/// CR 608.2c + CR 608.2d: declining the land (empty submit on a prompt where
/// the land IS selectable — the decline is a choice, not forced) bottoms all
/// 4 with no second prompt. THE REGRESSION ASSERTION is the halt: pre-fix the
/// phantom hand prompt appeared after the decline.
#[test]
fn planar_genesis_declined_land_bottoms_all_four_with_no_second_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Planar Genesis", true, PLANAR_GENESIS);
    builder.with_mana_cost(planar_genesis_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    let land = add_library_card(&mut runner, "Frontier Land", CoreType::Land);
    let mut looked = vec![land];
    for index in 0..3 {
        looked.push(add_library_card(
            &mut runner,
            &format!("Look{index}"),
            CoreType::Creature,
        ));
    }
    let sentinel = add_library_card(&mut runner, "Deep Sentinel", CoreType::Creature);
    add_mana(&mut runner, ManaType::Green, 1);
    add_mana(&mut runner, ManaType::Blue, 1);

    let outcome = runner.cast(spell_id).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            ..
        } => {
            assert_eq!(cards.len(), 4, "look at the top four cards");
            assert_eq!(*keep_count, 1);
            assert!(
                selectable_cards.contains(&land),
                "reach-guard: the land is selectable, so the decline is a choice"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    };
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the land keep must be accepted");

    assert_priority_empty(&runner);
    runner.advance_until_stack_empty();

    let st = runner.state();
    for id in &looked {
        assert_eq!(
            st.objects[id].zone,
            Zone::Library,
            "declined-dig card {id:?} is back in the library"
        );
    }
    let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
    assert_eq!(library.len(), 5, "four bottomed plus the sentinel");
    let bottom: std::collections::HashSet<ObjectId> =
        library[library.len() - 4..].iter().copied().collect();
    assert_eq!(
        bottom,
        looked.iter().copied().collect(),
        "the bottom four are exactly the looked-at cards"
    );
    assert!(
        st.players[0].hand.is_empty(),
        "nothing went to hand — the fenced sibling no-ops"
    );
    assert!(
        st.battlefield.iter().all(|id| *id != land),
        "the declined land never entered"
    );
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
}

/// CR 608.2c (Gigamole/Scrapsmith: an impossible pick counts as "don't"): with
/// no land among the four, the zero-selectable prompt is driven explicitly
/// with an empty submit — same bottom-all outcome, no second prompt.
#[test]
fn planar_genesis_no_lands_bottoms_all_four_with_no_second_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Planar Genesis", true, PLANAR_GENESIS);
    builder.with_mana_cost(planar_genesis_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    let mut looked = Vec::new();
    for index in 0..4 {
        looked.push(add_library_card(
            &mut runner,
            &format!("Look{index}"),
            CoreType::Creature,
        ));
    }
    let sentinel = add_library_card(&mut runner, "Deep Sentinel", CoreType::Creature);
    add_mana(&mut runner, ManaType::Green, 1);
    add_mana(&mut runner, ManaType::Blue, 1);

    let outcome = runner.cast(spell_id).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            ..
        } => {
            assert_eq!(cards.len(), 4, "look at the top four cards");
            assert_eq!(*keep_count, 1);
            assert!(
                selectable_cards.is_empty(),
                "no land is selectable, got {selectable_cards:?}"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    };
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("the empty submit on a zero-selectable prompt must be accepted");

    assert_priority_empty(&runner);
    runner.advance_until_stack_empty();

    let st = runner.state();
    for id in &looked {
        assert_eq!(
            st.objects[id].zone,
            Zone::Library,
            "looked-at card {id:?} is back in the library"
        );
    }
    assert!(
        st.players[0].hand.is_empty(),
        "nothing went to hand — the fenced sibling no-ops"
    );
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
}
