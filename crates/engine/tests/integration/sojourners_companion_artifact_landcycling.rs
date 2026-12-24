//! Sojourner's Companion (MH2) — typecycling whose [type] is a combination of
//! card types.
//!
//! Oracle text (verbatim, MTGJSON 5.3.0+20261222):
//! "Affinity for artifacts
//! Artifact landcycling {2} ({2}, Discard this card: Search your library for an
//! artifact land card, reveal it, put it into your hand, then shuffle.)"
//!
//! CR 702.29e: "[Type]cycling [cost]" means "[Cost], Discard this card: Search
//! your library for a [type] card, reveal it, and put it into your hand. Then
//! shuffle your library." The [type] can be any card type, subtype, supertype,
//! or combination thereof.
//! CR 205.2b: an "artifact land card" is a card that is both an artifact and a
//! land.
//! CR 702.29a: cycling functions only while the card is in a player's hand.
//! CR 701.23b: the searcher isn't required to find a card with a stated quality.
//! CR 702.41a: affinity reduces what the spell costs to cast, nothing else.
//!
//! Every library and battlefield filler is a textless body carrying a real
//! card's name and types.

use engine::ai_support::legal_actions;
use engine::game::casting::can_activate_ability_now;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityTag, Effect};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SOJOURNERS_COMPANION_ORACLE: &str = "Affinity for artifacts\nArtifact landcycling {2} ({2}, Discard this card: Search your library for an artifact land card, reveal it, put it into your hand, then shuffle.)";

// Oracle text (verbatim, MTGJSON 5.3.0+20261222).
const ASH_BARRENS_ORACLE: &str = "{T}: Add {C}.\nBasic landcycling {1} ({1}, Discard this card: Search your library for a basic land card, reveal it, put it into your hand, then shuffle.)";

/// `count` colorless mana floating in a pool.
fn colorless_mana(count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(ManaType::Colorless, ObjectId(9_999), false, vec![]); count]
}

/// P0's precombat main phase with `mana` colorless mana floating and
/// Sojourner's Companion, parsed from its Oracle text, in P0's hand.
fn scenario_with_companion(mana: usize) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, colorless_mana(mana));
    let companion = scenario
        .add_creature_to_hand(P0, "Sojourner's Companion", 4, 4)
        .as_artifact_creature()
        .with_subtypes(vec!["Salamander"])
        .with_mana_cost(ManaCost::generic(7))
        .from_oracle_text_with_keywords(
            &["affinity", "cycling", "landcycling", "typecycling"],
            SOJOURNERS_COMPANION_ORACLE,
        )
        .id();
    (scenario, companion)
}

/// The libraries the search is run against.
struct Libraries {
    /// P0's two artifact lands: the only cards the search may offer.
    citadel: ObjectId,
    seat: ObjectId,
    /// P0's land that is not an artifact.
    island: ObjectId,
    /// P0's artifact that is not a land.
    enforcer: ObjectId,
    /// An artifact land in the opponent's library.
    furnace: ObjectId,
}

/// Two artifacts under P0's control (so affinity for artifacts has something to
/// count), and libraries holding both matching and non-matching cards.
fn stage_board(scenario: &mut GameScenario) -> Libraries {
    scenario
        .add_creature(P0, "Ornithopter", 0, 2)
        .as_artifact_creature();
    scenario
        .add_creature(P0, "Memnite", 1, 1)
        .as_artifact_creature();
    let citadel = scenario
        .add_land_to_library_top(P0, "Darksteel Citadel")
        .as_artifact_land()
        .id();
    let seat = scenario
        .add_land_to_library_top(P0, "Seat of the Synod")
        .as_artifact_land()
        .id();
    let island = scenario
        .add_land_to_library_top(P0, "Island")
        .as_basic()
        .with_subtypes(vec!["Island"])
        .id();
    let enforcer = scenario
        .add_creature_to_library_top(P0, "Myr Enforcer", 4, 4)
        .as_artifact_creature()
        .id();
    let furnace = scenario
        .add_land_to_library_top(P1, "Great Furnace")
        .as_artifact_land()
        .id();
    Libraries {
        citadel,
        seat,
        island,
        enforcer,
        furnace,
    }
}

/// The synthesized cycling ability, found by its tag rather than a fixed index.
fn cycling_index(state: &GameState, source: ObjectId) -> usize {
    state.objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.ability_tag == Some(AbilityTag::Cycling))
        .expect("synthesized cycling ability")
}

/// Reach-guard shared by every Sojourner's Companion test: the printed line
/// parsed as the typecycling keyword and left no unimplemented ability behind.
fn assert_reads_artifact_landcycling(state: &GameState, companion: ObjectId) {
    let object = &state.objects[&companion];
    assert!(
        object.keywords.contains(&Keyword::Typecycling {
            cost: ManaCost::generic(2),
            subtype: "Artifact Land".to_string(),
        }),
        "Artifact landcycling {{2}} must be a typecycling keyword, got {:?}",
        object.keywords
    );
    assert!(
        !object
            .abilities
            .iter()
            .any(|ability| matches!(&*ability.effect, Effect::Unimplemented { .. })),
        "no printed line may become an Unimplemented ability: {:#?}",
        object.abilities
    );
}

/// CR 701.24a: P0 shuffled their library.
fn p0_shuffled_library(event: &GameEvent) -> bool {
    matches!(
        event,
        GameEvent::PlayerPerformedAction {
            player_id,
            action: PlayerActionKind::ShuffledLibrary,
            ..
        } if *player_id == P0
    )
}

/// Whether the legal-action set offers activating `source`'s ability `index`.
fn offers_activation(state: &GameState, source: ObjectId, index: usize) -> bool {
    legal_actions(state).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } if *source_id == source && *ability_index == index
        )
    })
}

/// CR 702.29e + CR 205.2b: from hand, pay {2} and discard this card; search the
/// library for a card that is both an artifact and a land, reveal it, put it
/// into hand, then shuffle. CR 702.29f: it is a cycling ability.
#[test]
fn artifact_landcycling_pays_cost_and_tutors_the_chosen_artifact_land() {
    let (mut scenario, companion) = scenario_with_companion(2);
    // A second card in hand: "Discard this card" names the Companion alone.
    let other_hand_card = scenario
        .add_creature_to_hand(P0, "Memnite", 1, 1)
        .as_artifact_creature()
        .id();
    let libraries = stage_board(&mut scenario);
    let mut runner = scenario.build();

    assert_reads_artifact_landcycling(runner.state(), companion);
    let index = cycling_index(runner.state(), companion);
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);

    let outcome = runner.activate(companion, index).resolve();

    let WaitingFor::SearchChoice {
        player,
        cards,
        count,
        reveal,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "artifact landcycling must reach SearchChoice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, P0, "the ability's controller searches");
    assert_eq!(*count, 1);
    assert!(*reveal, "the found card is revealed");
    // Only P0's cards that are both an artifact and a land are offered: not the
    // Island, not Myr Enforcer, not the opponent's Great Furnace.
    let mut offered = cards.clone();
    offered.sort();
    let mut artifact_lands = vec![libraries.citadel, libraries.seat];
    artifact_lands.sort();
    assert_eq!(offered, artifact_lands);

    // CR 602.1a: the cost is {2} and discarding this card, nothing else.
    assert_eq!(outcome.zone_of(companion), Zone::Graveyard);
    assert_eq!(outcome.zone_of(other_hand_card), Zone::Hand);
    assert_eq!(outcome.mana_pool_total(P0), 0);
    let discarded: Vec<ObjectId> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::Discarded { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(discarded, vec![companion]);
    // CR 702.29f: a typecycling ability is a cycling ability.
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::Cycled { player_id, object_id }
                if *player_id == P0 && *object_id == companion
        )),
        "activating artifact landcycling cycles the card"
    );

    // Choose the second candidate by position, so the found card is the one
    // chosen and not merely the first one offered.
    let (first, chosen) = (cards[0], cards[1]);
    let chosen_name = runner.state().objects[&chosen].name.clone();
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("selecting an offered artifact land must be accepted");

    let state = runner.state();
    assert_eq!(state.objects[&chosen].zone, Zone::Hand);
    assert_eq!(state.objects[&first].zone, Zone::Library);
    assert!(state.players[0].library.contains(&first));
    let mut hand: Vec<ObjectId> = state.players[0].hand.iter().copied().collect();
    hand.sort();
    let mut expected_hand = vec![other_hand_card, chosen];
    expected_hand.sort();
    assert_eq!(hand, expected_hand);
    assert!(state.players[0].library.contains(&libraries.island));
    assert!(state.players[0].library.contains(&libraries.enforcer));
    assert!(state.players[1].library.contains(&libraries.furnace));

    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::Discarded { .. })),
        "nothing is discarded while the ability resolves"
    );
    // CR 701.20a + CR 701.24a: the chosen card is revealed, then the library is
    // shuffled.
    let expected_ids = vec![chosen];
    let expected_names = vec![chosen_name];
    let reveal_index = result
        .events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::CardsRevealed {
                    player,
                    card_ids,
                    card_names,
                    ..
                } if *player == P0 && *card_ids == expected_ids && *card_names == expected_names
            )
        })
        .expect("the chosen artifact land is revealed");
    assert!(
        result.events[reveal_index + 1..]
            .iter()
            .any(p0_shuffled_library),
        "the library is shuffled after the reveal"
    );

    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(state.stack.is_empty());
}

/// CR 701.23b: the searcher may find nothing even though an artifact land is in
/// the library; CR 701.24a: the library is still shuffled.
#[test]
fn artifact_landcycling_may_fail_to_find_and_still_shuffles() {
    let (mut scenario, companion) = scenario_with_companion(2);
    let libraries = stage_board(&mut scenario);
    let mut runner = scenario.build();

    assert_reads_artifact_landcycling(runner.state(), companion);
    let index = cycling_index(runner.state(), companion);

    let outcome = runner.activate(companion, index).resolve();
    let WaitingFor::SearchChoice { cards, .. } = outcome.final_waiting_for() else {
        panic!(
            "artifact landcycling must reach SearchChoice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    // Reach-guard: there was something to find.
    assert!(
        !cards.is_empty(),
        "the prompt must offer the artifact lands"
    );

    let result = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("CR 701.23b: finding nothing must be accepted");

    let state = runner.state();
    for land in [libraries.citadel, libraries.seat] {
        assert_eq!(state.objects[&land].zone, Zone::Library);
        assert!(state.players[0].library.contains(&land));
    }
    assert!(state.players[0].hand.is_empty());
    assert!(
        result.events.iter().any(p0_shuffled_library),
        "the library is shuffled even when nothing is found"
    );
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(state.stack.is_empty());
}

/// CR 701.23a + CR 701.24a: with no artifact land in the library the search
/// finds nothing without a prompt, and the library is still shuffled.
#[test]
fn artifact_landcycling_without_an_artifact_land_still_shuffles() {
    let (mut scenario, companion) = scenario_with_companion(2);
    let island = scenario
        .add_land_to_library_top(P0, "Island")
        .as_basic()
        .with_subtypes(vec!["Island"])
        .id();
    let enforcer = scenario
        .add_creature_to_library_top(P0, "Myr Enforcer", 4, 4)
        .as_artifact_creature()
        .id();
    let mut runner = scenario.build();

    assert_reads_artifact_landcycling(runner.state(), companion);
    let index = cycling_index(runner.state(), companion);

    let outcome = runner.activate(companion, index).resolve();

    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 },
        "a land that is not an artifact and an artifact that is not a land are not offered"
    );
    assert!(outcome.state().stack.is_empty());
    // The activation resolved: its cost was paid and the library was shuffled.
    assert_eq!(outcome.zone_of(companion), Zone::Graveyard);
    assert_eq!(outcome.mana_pool_total(P0), 0);
    assert!(outcome.state().players[0].hand.is_empty());
    assert!(
        outcome.events().iter().any(p0_shuffled_library),
        "the library is shuffled even when no card matches"
    );
    assert_eq!(outcome.zone_of(island), Zone::Library);
    assert_eq!(outcome.zone_of(enforcer), Zone::Library);
}

/// CR 702.41a + CR 602.1a: affinity makes the spell cost less to cast; it does
/// not reduce the cost of activating the card's typecycling ability.
#[test]
fn affinity_does_not_reduce_the_artifact_landcycling_cost() {
    // P0 controls two artifacts and holds the Companion, with `mana` floating.
    fn board(mana: usize) -> (GameRunner, ObjectId, usize) {
        let (mut scenario, companion) = scenario_with_companion(mana);
        scenario
            .add_creature(P0, "Ornithopter", 0, 2)
            .as_artifact_creature();
        scenario
            .add_creature(P0, "Memnite", 1, 1)
            .as_artifact_creature();
        let runner = scenario.build();
        assert_reads_artifact_landcycling(runner.state(), companion);
        let index = cycling_index(runner.state(), companion);
        (runner, companion, index)
    }

    // Reach-guard: the same board with the full {2} floating can activate.
    let (funded, companion, index) = board(2);
    assert!(
        can_activate_ability_now(funded.state(), P0, companion, index),
        "{{2}} floating pays artifact landcycling {{2}}"
    );
    assert!(offers_activation(funded.state(), companion, index));

    let (short, companion, index) = board(1);
    assert!(
        !can_activate_ability_now(short.state(), P0, companion, index),
        "two artifacts must not make the {{2}} activation cost payable with {{1}}"
    );
    assert!(
        !offers_activation(short.state(), companion, index),
        "legal actions must not offer an activation the pool cannot pay"
    );
}

/// CR 702.29e + CR 205.4c: Ash Barrens' basic landcycling still finds only a
/// land with the basic supertype. Preservation guard for the existing type
/// combination.
#[test]
fn ash_barrens_basic_landcycling_still_finds_only_basic_lands() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, colorless_mana(1));
    let barrens = scenario
        .add_land_to_hand(P0, "Ash Barrens")
        .from_oracle_text_with_keywords(
            &["basic landcycling", "cycling", "landcycling", "typecycling"],
            ASH_BARRENS_ORACLE,
        )
        .id();
    let island = scenario
        .add_land_to_library_top(P0, "Island")
        .as_basic()
        .with_subtypes(vec!["Island"])
        .id();
    // An artifact land without the basic supertype.
    let citadel = scenario
        .add_land_to_library_top(P0, "Darksteel Citadel")
        .as_artifact_land()
        .id();
    let mut runner = scenario.build();
    let index = cycling_index(runner.state(), barrens);

    let outcome = runner.activate(barrens, index).resolve();
    let WaitingFor::SearchChoice { cards, .. } = outcome.final_waiting_for() else {
        panic!(
            "basic landcycling must reach SearchChoice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(
        *cards,
        vec![island],
        "only the basic land is offered, not the nonbasic artifact land"
    );

    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![island],
        })
        .expect("selecting the offered basic land must be accepted");

    let state = runner.state();
    assert_eq!(state.objects[&island].zone, Zone::Hand);
    assert_eq!(state.objects[&citadel].zone, Zone::Library);
    assert_eq!(state.objects[&barrens].zone, Zone::Graveyard);
    assert!(
        result.events.iter().any(p0_shuffled_library),
        "the library is shuffled after the search"
    );
}
