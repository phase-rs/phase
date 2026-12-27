//! Activation costs that put cards the payer chooses into their library:
//! Penance, Hidden Retreat and Leashling (a card from hand, on top) and
//! Battlefield Scrounger (three cards from the graveyard, on the bottom).
//!
//! Every runtime test drives `GameRunner::act`: `ActivateAbility`, then the
//! `PayCost { PutIntoLibrary }` prompt, then priority passes.

use engine::ai_support::legal_actions;
use engine::game::log::resolve_log_entries;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::game::zones::create_object;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, Effect, LibraryInstructionActor, LibraryPosition,
    ReplacementDefinition, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActionResult, CastPaymentMode, PayCostKind, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::log::LogSegment;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::{EtbTapState, ExileCostSourceZone, Zone};

const P2: PlayerId = PlayerId(2);

const PENANCE: &str = "Put a card from your hand on top of your library: The next time a black or red source of your choice would deal damage this turn, prevent that damage.";
const HIDDEN_RETREAT: &str = "Put a card from your hand on top of your library: Prevent all damage that would be dealt by target instant or sorcery spell this turn.";
const LEASHLING: &str =
    "Put a card from your hand on top of your library: Return this creature to its owner's hand.";
const SCROUNGER: &str = "Threshold — Put three cards from your graveyard on the bottom of your library: This creature gets +3/+3 until end of turn. Activate only once each turn and only if there are seven or more cards in your graveyard.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";

fn activate_action(source: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn is_offered(runner: &GameRunner, source: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == source)
    })
}

/// The live put-into-library prompt: payer, zone, position, choices.
fn library_prompt(
    runner: &GameRunner,
    expected_count: usize,
) -> (
    PlayerId,
    ExileCostSourceZone,
    LibraryPosition,
    Vec<ObjectId>,
) {
    match &runner.state().waiting_for {
        WaitingFor::PayCost {
            player,
            kind: PayCostKind::PutIntoLibrary { zone, position },
            choices,
            count,
            min_count,
            ..
        } => {
            assert_eq!((*min_count, *count), (expected_count, expected_count));
            (*player, *zone, position.clone(), choices.clone())
        }
        other => panic!("expected the put-into-library cost prompt, got {other:?}"),
    }
}

fn pay(runner: &mut GameRunner, cards: &[ObjectId]) -> ActionResult {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .expect("the chosen cards pay the cost")
}

fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn hand(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .hand
        .iter()
        .copied()
        .collect()
}

fn graveyard(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .graveyard
        .iter()
        .copied()
        .collect()
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn add_graveyard_card(runner: &mut GameRunner, player: PlayerId, name: &str) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    create_object(
        runner.state_mut(),
        card_id,
        player,
        name.to_string(),
        Zone::Graveyard,
    )
}

/// Battlefield Scrounger with `cards` cards in P0's graveyard and two in the
/// library.
fn scrounger_game(cards: usize) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    scrounger_game_in(GameScenario::new(), cards)
}

fn scrounger_game_in(
    mut scenario: GameScenario,
    cards: usize,
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    scenario.at_phase(Phase::PreCombatMain);
    let scrounger = scenario
        .add_creature_from_oracle(P0, "Battlefield Scrounger", 3, 3, SCROUNGER)
        .id();
    scenario.with_library_top(P0, &["Library Top", "Library Bottom"]);
    let mut runner = scenario.build();
    let graveyard = (0..cards)
        .map(|i| add_graveyard_card(&mut runner, P0, &format!("Graveyard Card {i}")))
        .collect();
    (runner, scrounger, graveyard)
}

/// CR 118.3 + CR 601.2h: Leashling's cost is paid with the chosen hand card
/// before the ability is on the stack, and the ability then returns Leashling.
#[test]
fn leashling_puts_the_chosen_hand_card_on_top_then_returns() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let leashling = scenario
        .add_creature_from_oracle(P0, "Leashling", 3, 3, LEASHLING)
        .id();
    scenario.with_library_top(P0, &["Library Top"]);
    let kept = scenario.add_card_to_hand(P0, "Kept Card");
    let chosen = scenario.add_card_to_hand(P0, "Chosen Card");
    let mut runner = scenario.build();
    let library_before = library(&runner, P0);

    runner.act(activate_action(leashling)).expect("activate");
    let (player, zone, position, choices) = library_prompt(&runner, 1);
    assert_eq!(player, P0);
    assert_eq!(zone, ExileCostSourceZone::Hand);
    assert_eq!(position, LibraryPosition::Top);
    assert_eq!(choices, vec![kept, chosen]);
    assert!(
        runner.state().stack.is_empty(),
        "nothing is on the stack before the cost is paid"
    );

    pay(&mut runner, &[chosen]);
    assert_eq!(
        library(&runner, P0),
        [&[chosen], &library_before[..]].concat()
    );
    assert_eq!(hand(&runner, P0), vec![kept]);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().objects[&leashling].zone, Zone::Battlefield);

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&leashling].zone, Zone::Hand);
}

/// CR 118.3: without a card in hand Leashling's cost can't be paid, so the
/// ability is neither offered nor accepted; one card, the sole legal choice, is
/// enough and still prompts.
#[test]
fn leashling_is_offered_only_with_a_card_in_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let leashling = scenario
        .add_creature_from_oracle(P0, "Leashling", 3, 3, LEASHLING)
        .id();
    let mut empty_handed = scenario.build();
    assert!(!is_offered(&empty_handed, leashling));
    empty_handed
        .act(activate_action(leashling))
        .expect_err("an unpayable cost can't be paid");
    assert!(empty_handed.state().stack.is_empty());

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let leashling = scenario
        .add_creature_from_oracle(P0, "Leashling", 3, 3, LEASHLING)
        .id();
    let only = scenario.add_card_to_hand(P0, "Only Card");
    let mut runner = scenario.build();
    assert!(is_offered(&runner, leashling));
    runner.act(activate_action(leashling)).expect("activate");
    assert_eq!(library_prompt(&runner, 1).3, vec![only]);
}

/// CR 118.3 + CR 601.2h: a payment must be exactly three different cards from
/// the payer's own graveyard; every other answer leaves the prompt and all
/// zones as they were.
#[test]
fn scrounger_rejects_illegal_payments() {
    let (mut runner, scrounger, cards) = scrounger_game(7);
    let opposing = add_graveyard_card(&mut runner, P1, "Opposing Card");
    let in_hand = {
        let card_id = CardId(runner.state().next_object_id);
        create_object(
            runner.state_mut(),
            card_id,
            P0,
            "Hand Card".to_string(),
            Zone::Hand,
        )
    };
    runner.act(activate_action(scrounger)).expect("activate");
    let (_, zone, position, choices) = library_prompt(&runner, 3);
    assert_eq!(zone, ExileCostSourceZone::Graveyard);
    assert_eq!(position, LibraryPosition::Bottom);
    assert_eq!(choices, cards);

    let library_before = library(&runner, P0);
    let illegal = [
        ("two cards", vec![cards[0], cards[1]]),
        ("four cards", vec![cards[0], cards[1], cards[2], cards[3]]),
        ("a duplicate", vec![cards[0], cards[1], cards[1]]),
        ("an opponent's card", vec![cards[0], cards[1], opposing]),
        ("a hand card", vec![cards[0], cards[1], in_hand]),
    ];
    for (label, answer) in illegal {
        assert!(
            runner
                .act(GameAction::SelectCards { cards: answer })
                .is_err(),
            "{label} must be refused"
        );
        assert_eq!(library_prompt(&runner, 3).3, cards, "{label}");
        assert_eq!(graveyard(&runner, P0), cards, "{label}");
        assert_eq!(library(&runner, P0), library_before, "{label}");
        assert_eq!(graveyard(&runner, P1), vec![opposing], "{label}");
        assert_eq!(hand(&runner, P0), vec![in_hand], "{label}");
        assert!(runner.state().stack.is_empty(), "{label}");
    }

    pay(&mut runner, &cards[..3]);
    assert_eq!(runner.state().stack.len(), 1);
}

/// P1's turn with a Prodigal Sorcerer ability, a Shock and a Lightning Bolt, all
/// aimed at P0, on the stack, and P0 holding priority with Hidden Retreat and
/// one card in hand. Returns the runner, Hidden Retreat, the hand card, Shock
/// and Lightning Bolt.
fn hidden_retreat_under_fire() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let retreat = scenario
        .add_enchantment_from_oracle(P0, "Hidden Retreat", HIDDEN_RETREAT)
        .id();
    let card = scenario.add_card_to_hand(P0, "Hand Card");
    let sorcerer = scenario
        .add_creature_from_oracle(P1, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P1, "Shock", true, SHOCK)
        .with_mana_cost(ManaCost::zero())
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };

    runner
        .act(activate_action(sorcerer))
        .expect("activate Prodigal Sorcerer");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect("target P0");
    }
    drop(runner.cast(shock).target_player(P0).commit());
    drop(runner.cast(bolt).target_player(P0).commit());
    assert_eq!(runner.state().stack.len(), 3);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    (runner, retreat, card, shock, bolt)
}

/// CR 602.2b + CR 601.2c + CR 601.2h: Hidden Retreat targets an instant or
/// sorcery spell first (never the ability on the stack), then its cost is paid,
/// and the damage of that one spell is prevented.
#[test]
fn hidden_retreat_targets_a_spell_then_pays_and_prevents_its_damage() {
    // Control: without the activation all three sources deal their damage.
    let (mut unprotected, ..) = hidden_retreat_under_fire();
    unprotected.advance_until_stack_empty();
    assert_eq!(unprotected.life(P0), 20 - 1 - 2 - 3);

    let (mut runner, retreat, card, shock, bolt) = hidden_retreat_under_fire();
    runner.act(activate_action(retreat)).expect("activate");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the target prompt before the cost prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    let mut legal = target_slots[0].legal_targets.clone();
    legal.sort_by_key(|target| format!("{target:?}"));
    let mut expected = vec![TargetRef::Object(shock), TargetRef::Object(bolt)];
    expected.sort_by_key(|target| format!("{target:?}"));
    assert_eq!(legal, expected, "only the two spells are legal targets");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bolt)),
        })
        .expect("target Lightning Bolt");

    assert_eq!(library_prompt(&runner, 1).3, vec![card]);
    assert_eq!(
        runner.state().stack.len(),
        3,
        "the ability isn't placed yet"
    );
    pay(&mut runner, &[card]);
    assert_eq!(library(&runner, P0).first(), Some(&card));
    assert_eq!(runner.state().stack.len(), 4);

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.life(P0),
        20 - 1 - 2,
        "only Lightning Bolt's damage is prevented"
    );
}

/// CR 401.4: the owner arranges cards put on the bottom together. Chosen C, A,
/// B, they read C, A, B from the top down, below the card that was on the bottom.
#[test]
fn scrounger_keeps_the_owners_order_on_the_bottom() {
    let (mut runner, scrounger, cards) = scrounger_game(7);
    let library_before = library(&runner, P0);
    assert_eq!(library_before.len(), 2);
    runner.act(activate_action(scrounger)).expect("activate");
    library_prompt(&runner, 3);
    let chosen = [cards[4], cards[0], cards[2]];
    pay(&mut runner, &chosen);
    assert_eq!(
        library(&runner, P0),
        [&library_before[..], &chosen[..]].concat()
    );
    assert_eq!(
        graveyard(&runner, P0),
        vec![cards[1], cards[3], cards[5], cards[6]]
    );
}

/// Battlefield Scrounger ruling: the seven cards are counted before the ability
/// is activated; dropping below seven while paying doesn't stop it. "Activate
/// only once each turn" then holds even with seven cards again.
#[test]
fn scrounger_reads_threshold_before_the_cost_and_works_once_each_turn() {
    let (mut below, scrounger, _) = scrounger_game(6);
    assert!(!is_offered(&below, scrounger));
    below
        .act(activate_action(scrounger))
        .expect_err("six cards don't reach threshold");

    let (mut runner, scrounger, cards) = scrounger_game(7);
    assert!(is_offered(&runner, scrounger));
    assert_eq!(power_toughness(&runner, scrounger), (Some(3), Some(3)));
    runner.act(activate_action(scrounger)).expect("activate");
    library_prompt(&runner, 3);
    pay(&mut runner, &cards[..3]);
    assert_eq!(graveyard(&runner, P0).len(), 4);
    runner.advance_until_stack_empty();
    assert_eq!(power_toughness(&runner, scrounger), (Some(6), Some(6)));

    for i in 0..3 {
        add_graveyard_card(&mut runner, P0, &format!("Refill {i}"));
    }
    assert_eq!(graveyard(&runner, P0).len(), 7);
    assert!(!is_offered(&runner, scrounger));
    runner
        .act(activate_action(scrounger))
        .expect_err("the ability was already activated this turn");
}

/// Penance's cost is paid and its ability resolves. What the shield prevents is
/// not asserted here.
#[test]
fn penance_pays_with_a_hand_card_and_its_ability_resolves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let penance = scenario
        .add_enchantment_from_oracle(P0, "Penance", PENANCE)
        .id();
    let card = scenario.add_card_to_hand(P0, "Hand Card");
    scenario.with_library_top(P0, &["Library Top"]);
    let mut runner = scenario.build();
    runner.act(activate_action(penance)).expect("activate");
    library_prompt(&runner, 1);
    assert!(runner.state().stack.is_empty());
    pay(&mut runner, &[card]);
    assert_eq!(library(&runner, P0).first(), Some(&card));
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
}

/// Cancelling at the prompt undoes the activation completely, including its
/// use for the turn; after payment there is nothing left to cancel.
#[test]
fn scrounger_cancels_only_before_the_cost_is_paid() {
    let (mut runner, scrounger, cards) = scrounger_game(7);
    let library_before = library(&runner, P0);
    runner.act(activate_action(scrounger)).expect("activate");
    library_prompt(&runner, 3);
    runner.act(GameAction::CancelCast).expect("cancel");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(graveyard(&runner, P0), cards);
    assert_eq!(library(&runner, P0), library_before);
    assert!(runner.state().stack.is_empty());

    assert!(is_offered(&runner, scrounger));
    runner
        .act(activate_action(scrounger))
        .expect("activate again");
    library_prompt(&runner, 3);
    pay(&mut runner, &cards[..3]);
    assert_eq!(runner.state().stack.len(), 1);
    runner
        .act(GameAction::CancelCast)
        .expect_err("a paid activation can't be cancelled");
    assert_eq!(runner.state().stack.len(), 1);
}

fn moves_card(events: &[GameEvent], card: ObjectId) -> bool {
    events.iter().any(
        |event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == card),
    )
}

/// CR 400.2: which hand cards could pay, and which one did, stays hidden from
/// both opponents, in the state, the events and the shared log.
#[test]
fn leashling_payment_leaks_nothing_to_opponents() {
    const SECRET: &str = "Secret Hand Card";
    const OTHER: &str = "Other Hand Card";
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let leashling = scenario
        .add_creature_from_oracle(P0, "Leashling", 3, 3, LEASHLING)
        .id();
    let secret = scenario.add_card_to_hand(P0, SECRET);
    let other = scenario.add_card_to_hand(P0, OTHER);
    scenario.add_card_to_hand(P1, "P1 Card");
    scenario.add_card_to_hand(P2, "P2 Card");
    let mut runner = scenario.build();

    let names = |runner: &GameRunner, viewer: PlayerId| {
        let json = serde_json::to_string(&filter_state_for_viewer(runner.state(), viewer))
            .expect("the filtered state serializes");
        (json.contains(SECRET), json.contains(OTHER))
    };
    let shown_choices = |runner: &GameRunner, viewer: PlayerId| match filter_state_for_viewer(
        runner.state(),
        viewer,
    )
    .waiting_for
    {
        WaitingFor::PayCost { choices, count, .. } => (choices, count),
        other => panic!("viewer {viewer:?} sees {other:?}"),
    };

    runner.act(activate_action(leashling)).expect("activate");
    assert_eq!(library_prompt(&runner, 1).3, vec![secret, other]);
    assert_eq!(shown_choices(&runner, P0), (vec![secret, other], 1));
    assert_eq!(names(&runner, P0), (true, true));
    for opponent in [P1, P2] {
        assert_eq!(shown_choices(&runner, opponent), (vec![], 1));
        assert_eq!(names(&runner, opponent), (false, false));
    }

    let before = runner.state().clone();
    let result = pay(&mut runner, &[secret]);
    assert_eq!(library(&runner, P0).first(), Some(&secret));
    assert!(
        moves_card(&result.events, secret),
        "reach guard: the batch carries the move"
    );
    assert!(moves_card(
        &filter_events_for_viewer(&result.events, runner.state(), P0),
        secret
    ));
    for opponent in [P1, P2] {
        assert!(!moves_card(
            &filter_events_for_viewer(&result.events, runner.state(), opponent),
            secret
        ));
        assert_eq!(names(&runner, opponent), (false, false));
    }
    let log = resolve_log_entries(&result.events, &before, runner.state());
    assert!(
        !log.iter().flat_map(|entry| &entry.segments).any(|segment| {
            matches!(
                segment,
                LogSegment::CardName { object_id, name, .. }
                    if *object_id == secret || name == SECRET
            )
        }) && !format!("{log:?}").contains(SECRET),
        "the shared log must not name the card: {log:?}"
    );
}

/// CR 400.2: a graveyard is public, so every player sees which cards could pay.
#[test]
fn scrounger_payment_choices_are_public() {
    let (mut runner, scrounger, cards) = scrounger_game(7);
    runner.act(activate_action(scrounger)).expect("activate");
    library_prompt(&runner, 3);
    for viewer in [P0, P1] {
        assert!(matches!(
            filter_state_for_viewer(runner.state(), viewer).waiting_for,
            WaitingFor::PayCost { choices, .. } if choices == cards
        ));
    }
}

/// The engine's own save and restore pipeline.
fn save_and_reload(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    GameRunner::from_state(state)
}

/// CR 903.9b + CR 118.11: the owner may send a commander put into the library to
/// the command zone instead. Either way the cost is paid, the card chosen after
/// it still goes to the bottom, across a save and reload, and the ability is
/// placed once and resolves once.
#[test]
fn scrounger_commander_choice_pauses_and_resumes_the_payment() {
    for (index, commander_goes_to) in [(0, Zone::Command), (1, Zone::Library)] {
        let scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
        let (mut runner, scrounger, cards) = scrounger_game_in(scenario, 7);
        let commander = cards[1];
        {
            let state = runner.state_mut();
            state.objects.get_mut(&commander).unwrap().is_commander = true;
            // CR 903.9a: its owner already chose to leave it in the graveyard.
            state.commander_declined_zone_return.insert(commander);
        }
        let library_before = library(&runner, P0);
        runner.act(activate_action(scrounger)).expect("activate");
        library_prompt(&runner, 3);
        let chosen = [cards[5], commander, cards[0]];
        pay(&mut runner, &chosen);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.state().objects[&cards[5]].zone, Zone::Library);
        assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Graveyard);
        assert!(runner.state().stack.is_empty());

        let mut runner = save_and_reload(&runner);
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the commander choice");
        assert_eq!(runner.state().objects[&commander].zone, commander_goes_to);
        let arrived: Vec<ObjectId> = chosen
            .into_iter()
            .filter(|&id| id != commander || commander_goes_to == Zone::Library)
            .collect();
        assert_eq!(
            library(&runner, P0),
            [&library_before[..], &arrived[..]].concat()
        );
        assert_eq!(runner.state().stack.len(), 1);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));

        runner.advance_until_stack_empty();
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(power_toughness(&runner, scrounger), (Some(6), Some(6)));
    }
}

/// CR 401.4 + CR 903.9b: a payment paused by the commander choice keeps its
/// place on top of the library, across a save and reload: the card delivered
/// after the pause still goes on top, and the first card chosen ends up topmost.
///
/// The cost is synthetic. No printed card puts two or more cards from hand on
/// top of the library as an activation cost; Leashling (one card) is the
/// nearest. Two are needed so that one is still undelivered at the pause.
#[test]
fn a_paused_payment_still_puts_the_remaining_card_on_top() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(
            P0,
            "Two-Card Leashling",
            3,
            3,
            "Put two cards from your hand on top of your library: Return this creature to its owner's hand.",
        )
        .id();
    scenario.with_library_top(P0, &["Library Top", "Library Bottom"]);
    let first = scenario.add_card_to_hand(P0, "First Chosen");
    let commander = scenario.add_card_to_hand(P0, "Commander");
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&commander)
        .unwrap()
        .is_commander = true;
    let library_before = library(&runner, P0);

    runner.act(activate_action(source)).expect("activate");
    let (_, zone, position, _) = library_prompt(&runner, 2);
    assert_eq!(
        (zone, position),
        (ExileCostSourceZone::Hand, LibraryPosition::Top)
    );
    pay(&mut runner, &[first, commander]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&first].zone,
        Zone::Hand,
        "the first chosen card is delivered last, after the pause"
    );

    let mut runner = save_and_reload(&runner);
    // Index 1 declines the command zone.
    runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("answer the commander choice");
    assert_eq!(
        library(&runner, P0),
        [&[first, commander], &library_before[..]].concat()
    );
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&source].zone, Zone::Hand);
}

/// CR 118.11: a cost whose actions a replacement effect modifies is still paid.
/// The redirect is synthetic; the nearest printed one is the commander
/// replacement above, which is optional.
#[test]
fn a_redirected_card_still_pays_leashlings_cost() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let leashling = scenario
        .add_creature_from_oracle(P0, "Leashling", 3, 3, LEASHLING)
        .id();
    scenario
        .add_creature(P0, "Library Redirect", 0, 0)
        .as_enchantment()
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .destination_zone(Zone::Library)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::ChangeZone {
                        actor: LibraryInstructionActor::Controller,
                        library_shuffle: Default::default(),
                        destination: Zone::Exile,
                        origin: None,
                        target: TargetFilter::SelfRef,
                        owner_library: false,
                        enter_transformed: false,
                        enters_under: None,
                        enter_tapped: EtbTapState::Unspecified,
                        enters_attacking: false,
                        up_to: false,
                        enter_with_counters: vec![],
                        conditional_enter_with_counters: vec![],
                        face_down_profile: None,
                        enters_modified_if: None,
                    },
                )),
        );
    let card = scenario.add_card_to_hand(P0, "Hand Card");
    let mut runner = scenario.build();
    runner.act(activate_action(leashling)).expect("activate");
    library_prompt(&runner, 1);
    pay(&mut runner, &[card]);
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&leashling].zone, Zone::Hand);
}
