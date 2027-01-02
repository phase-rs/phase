//! Rain of Riches: "The first spell you cast each turn that mana from a Treasure was spent
//! to cast has cascade." The mana's source limits both the spell that gains cascade and
//! the spells the ordinal counts.

use engine::ai_support::{legal_actions_full, units_spend_equivalent};
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{Effect, FilterProp, TargetFilter, TargetRef, TypedFilter};
use engine::types::actions::{CastChoice, DebugAction, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    with_recovered_payment_board, CastPaymentMode, CastingVariant, GameState, ManaChoice,
    PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::ResolvedRulesJournal;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn hand(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Hand, db())
}

/// Each player has `mountains` Mountains and a library of Islands.
fn board(mountains: usize) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..12 {
            scenario.add_real_card(player, "Island", Zone::Library, db());
        }
        for _ in 0..mountains {
            scenario.add_real_card(player, "Mountain", Zone::Battlefield, db());
        }
    }
    scenario
}

fn board_with_rain(mountains: usize) -> GameScenario {
    let mut scenario = board(mountains);
    scenario.add_real_card(P0, "Rain of Riches", Zone::Battlefield, db());
    scenario
}

fn tap(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, actions) = legal_actions_full(runner.state());
    let action = actions[&land]
        .iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("the land taps for mana")
        .clone();
    runner.act(action).expect("tap the land");
}

/// Tap `amount` of `player`'s Mountains for mana.
fn tap_mountains(runner: &mut GameRunner, player: PlayerId, amount: usize) {
    for land in untapped(runner, player, "Mountain")
        .into_iter()
        .take(amount)
    {
        tap(runner, land);
    }
}

/// `player`'s untapped permanents with `subtype`.
fn untapped(runner: &GameRunner, player: PlayerId, subtype: &str) -> Vec<ObjectId> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.controller == player
                && !object.tapped
                && object.card_types.subtypes.iter().any(|t| t == subtype)
        })
        .collect()
}

fn treasures(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    untapped(runner, player, "Treasure")
}

/// `player` casts each Strike It Rich with a Mountain.
fn strike_it_rich(runner: &mut GameRunner, player: PlayerId, spells: &[ObjectId]) {
    for spell in spells {
        tap_mountains(runner, player, 1);
        runner.cast(*spell).resolve();
    }
    assert_eq!(treasures(runner, player).len(), spells.len());
}

/// Sacrifice `amount` of `player`'s Treasures for red mana.
fn crack(runner: &mut GameRunner, player: PlayerId, amount: usize) {
    for treasure in treasures(runner, player).into_iter().take(amount) {
        runner
            .act(GameAction::ActivateAbility {
                source_id: treasure,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the Treasure can be sacrificed for mana");
        runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })
            .expect("red is a color");
        assert!(!runner.state().battlefield.contains(&treasure));
    }
}

/// How many of its own cascade triggers `spell` has on the stack.
fn cascade_triggers(runner: &GameRunner, spell: ObjectId) -> usize {
    let state = runner.state();
    assert_eq!(state.objects[&spell].zone, Zone::Stack);
    state
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, ability, .. }
                    if *source_id == spell && matches!(ability.effect, Effect::Cascade)
            )
        })
        .count()
}

/// Cast Lightning Strike with mana from `from_treasures` Treasures and Mountains for the
/// rest, and answer whether it cascades. Everything resolves.
fn strike_cascades(
    runner: &mut GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    from_treasures: usize,
) -> bool {
    crack(runner, caster, from_treasures);
    tap_mountains(runner, caster, 2 - from_treasures);
    let target = if caster == P0 { P1 } else { P0 };
    runner.cast(spell).target_player(target).commit();
    assert_eq!(
        runner.state().players[usize::from(caster.0)]
            .mana_pool
            .total(),
        0
    );
    let triggers = cascade_triggers(runner, spell);
    assert!(triggers <= 1);
    settle(runner);
    triggers == 1
}

fn settle(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "{:?}",
        runner.state().waiting_for
    );
}

/// Pass priority, or attack with nothing.
fn pass(runner: &mut GameRunner) {
    let action = match runner.state().waiting_for {
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        _ => GameAction::PassPriority,
    };
    runner
        .act(action)
        .expect("no prompt but priority and attackers");
}

fn advance_to_turn(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player)
        {
            return;
        }
        pass(runner);
    }
    panic!("{player:?}'s turn never came");
}

#[test]
fn only_the_first_treasure_paid_spell_cascades() {
    let mut scenario = board_with_rain(4);
    let rich = [(); 4].map(|_| hand(&mut scenario, P0, "Strike It Rich"));
    let strikes = [(); 2].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &rich);

    assert!(strike_cascades(&mut runner, P0, strikes[0], 2));
    assert!(!strike_cascades(&mut runner, P0, strikes[1], 2));
}

/// Wild-Magic Sorcerer's ruling, applied to mana sources: the first spell that qualifies
/// doesn't have to be the first spell cast. One Treasure among other mana is enough.
#[test]
fn other_mana_does_not_use_up_the_first_and_one_treasure_mana_is_enough() {
    let mut scenario = board_with_rain(6);
    let rich = [(); 2].map(|_| hand(&mut scenario, P0, "Strike It Rich"));
    let strikes = [(); 3].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &rich);

    assert!(!strike_cascades(&mut runner, P0, strikes[0], 0));
    assert!(strike_cascades(&mut runner, P0, strikes[1], 1));
    assert!(!strike_cascades(&mut runner, P0, strikes[2], 1));
}

/// Maelstrom Nexus's ruling: the grant takes into account spells cast earlier in the turn,
/// before its source arrived.
#[test]
fn a_treasure_paid_spell_cast_before_rain_entered_was_the_first() {
    for treasure_mana in [0, 1] {
        let mut scenario = board(8);
        let rich = hand(&mut scenario, P0, "Strike It Rich");
        let strikes = [(); 2].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
        let rain = hand(&mut scenario, P0, "Rain of Riches");
        let mut runner = scenario.build();
        strike_it_rich(&mut runner, P0, &[rich]);
        assert!(!strike_cascades(&mut runner, P0, strikes[0], treasure_mana));

        let before = treasures(&runner, P0).len();
        tap_mountains(&mut runner, P0, 5);
        runner.cast(rain).resolve();
        settle(&mut runner);
        assert_eq!(treasures(&runner, P0).len(), before + 2);

        assert_eq!(
            strike_cascades(&mut runner, P0, strikes[1], 2),
            treasure_mana == 0
        );
    }
}

/// Maelstrom Nexus's ruling: the grant takes its own source's cast into account.
#[test]
fn rain_itself_paid_with_treasure_mana_was_the_first() {
    for treasure_mana in [0, 1] {
        let mut scenario = board(5);
        let rich = [hand(&mut scenario, P0, "Strike It Rich")];
        let rain = hand(&mut scenario, P0, "Rain of Riches");
        let strike = hand(&mut scenario, P0, "Lightning Strike");
        let mut runner = scenario.build();
        strike_it_rich(&mut runner, P0, &rich[..treasure_mana]);
        crack(&mut runner, P0, treasure_mana);
        runner.cast(rain).resolve();
        assert!(untapped(&runner, P0, "Mountain").is_empty());
        settle(&mut runner);
        assert_eq!(treasures(&runner, P0).len(), 2);

        assert_eq!(
            strike_cascades(&mut runner, P0, strike, 2),
            treasure_mana == 0
        );
    }
}

#[test]
fn the_count_restarts_each_turn_including_an_opponents() {
    let mut scenario = board_with_rain(8);
    let rich = [(); 5].map(|_| hand(&mut scenario, P0, "Strike It Rich"));
    let strikes = [(); 4].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &rich);
    assert!(strike_cascades(&mut runner, P0, strikes[0], 1));

    advance_to_turn(&mut runner, P1);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0");
    assert!(strike_cascades(&mut runner, P0, strikes[1], 1));
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0");
    assert!(!strike_cascades(&mut runner, P0, strikes[2], 1));

    advance_to_turn(&mut runner, P0);
    assert!(strike_cascades(&mut runner, P0, strikes[3], 1));
}

#[test]
fn an_opponents_treasure_paid_spell_neither_cascades_nor_counts() {
    let mut scenario = board_with_rain(2);
    let ours = hand(&mut scenario, P0, "Strike It Rich");
    let theirs = hand(&mut scenario, P1, "Strike It Rich");
    let our_strike = hand(&mut scenario, P0, "Lightning Strike");
    let their_strike = hand(&mut scenario, P1, "Lightning Strike");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[ours]);

    advance_to_turn(&mut runner, P1);
    strike_it_rich(&mut runner, P1, &[theirs]);
    assert!(!strike_cascades(&mut runner, P1, their_strike, 1));
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0");
    assert!(strike_cascades(&mut runner, P0, our_strike, 1));
}

/// CR 702.126a: tapping an artifact for improvise pays for the spell without making mana.
#[test]
fn a_treasure_tapped_for_improvise_spends_no_mana_from_it() {
    let mut scenario = board_with_rain(7);
    let rich = [(); 2].map(|_| hand(&mut scenario, P0, "Strike It Rich"));
    let blast = hand(&mut scenario, P0, "Bottle-Cap Blast");
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &rich);

    let tapped = treasures(&runner, P0)[0];
    tap_mountains(&mut runner, P0, 4);
    runner
        .cast(blast)
        .target_player(P1)
        .convoke_with(&[tapped])
        .commit();
    assert!(runner.state().objects[&tapped].tapped);
    assert_eq!(cascade_triggers(&runner, blast), 0);
    settle(&mut runner);
    assert!(strike_cascades(&mut runner, P0, strike, 1));
}

/// CR 702.34a: a flashback cast from the graveyard is judged the same way.
#[test]
fn a_treasure_paid_flashback_cast_cascades() {
    let mut scenario = board_with_rain(3);
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);

    crack(&mut runner, P0, 1);
    tap_mountains(&mut runner, P0, 2);
    runner
        .cast(rich)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    assert_eq!(cascade_triggers(&runner, rich), 1);
}

/// CR 601.2h: a card cast again keeps nothing of what paid for its earlier cast.
#[test]
fn a_card_cast_again_starts_with_an_empty_record() {
    let mut scenario = board(4);
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);
    tap_mountains(&mut runner, P0, 3);
    runner
        .cast(rich)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    assert_eq!(runner.state().objects[&rich].mana_spent_to_cast_amount, 3);
}

/// Treasures the payment itself sacrifices are read like ones sacrificed beforehand.
#[test]
fn automatic_payment_with_treasures_counts() {
    let mut scenario = board_with_rain(4);
    let rich = [(); 4].map(|_| hand(&mut scenario, P0, "Strike It Rich"));
    let strikes = [(); 2].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &rich);

    for (strike, cascades, treasures_left) in [(strikes[0], 1, 2), (strikes[1], 0, 0)] {
        runner.cast(strike).target_player(P1).commit();
        assert_eq!(treasures(&runner, P0).len(), treasures_left);
        assert_eq!(cascade_triggers(&runner, strike), cascades);
        settle(&mut runner);
    }
}

/// CR 118.9d: Dark Ritual cast through cascade has no additional cost, so no mana is
/// spent to cast it.
#[test]
fn a_spell_cast_for_free_neither_cascades_nor_counts() {
    let mut scenario = board_with_rain(5);
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let elf = hand(&mut scenario, P0, "Bloodbraid Elf");
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let ritual = scenario.add_real_card(P0, "Dark Ritual", Zone::Library, db());
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);

    tap_mountains(&mut runner, P0, 3);
    tap(&mut runner, forest);
    runner.cast(elf).commit();
    assert_eq!(
        cascade_triggers(&runner, elf),
        1,
        "the printed cascade only"
    );
    while !matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("only priority before the offer");
    }
    runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the hit for free");
    assert_eq!(cascade_triggers(&runner, ritual), 0);
    settle(&mut runner);
    runner.state_mut().players[0].mana_pool.clear();

    assert!(strike_cascades(&mut runner, P0, strike, 1));
}

#[test]
fn a_spell_on_the_stack_is_matched_by_the_source_of_its_mana() {
    let mut scenario = board(4);
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let strikes = [(); 2].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);

    let paid_with_treasure = TargetFilter::Typed(TypedFilter::default().properties(vec![
        FilterProp::CastWithManaFrom {
            filter: Box::new(TargetFilter::Typed(
                TypedFilter::default().subtype("Treasure".to_string()),
            )),
        },
    ]));
    for (strike, from_treasures) in [(strikes[0], 0), (strikes[1], 1)] {
        crack(&mut runner, P0, from_treasures);
        tap_mountains(&mut runner, P0, 2 - from_treasures);
        runner.cast(strike).target_player(P1).commit();
        let state = runner.state();
        assert_eq!(state.objects[&strike].zone, Zone::Stack);
        assert_eq!(
            matches_target_filter(
                state,
                strike,
                &paid_with_treasure,
                &FilterContext::from_source(state, strike)
            ),
            from_treasures == 1
        );
        settle(&mut runner);
    }
}

/// Sacrifice one permanent that is a Treasure for mana of `color`.
fn crack_one(runner: &mut GameRunner, treasure: ObjectId, color: ManaType) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: treasure,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("it can be sacrificed for mana");
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        })
        .expect("any color");
    assert!(!runner.state().battlefield.contains(&treasure));
}

fn advance_to_phase(runner: &mut GameRunner, phase: Phase) {
    while runner.state().phase != phase {
        pass(runner);
    }
}

/// CR 106.3: mana Upwelling keeps still came from the Treasure that made it.
#[test]
fn treasure_mana_kept_into_a_later_phase_counts() {
    let mut scenario = board_with_rain(4);
    scenario.add_real_card(P0, "Upwelling", Zone::Battlefield, db());
    let rich = [(); 2].map(|_| hand(&mut scenario, P0, "Strike It Rich"));
    let strikes = [(); 2].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &rich);

    crack(&mut runner, P0, 1);
    advance_to_phase(&mut runner, Phase::PostCombatMain);
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    tap_mountains(&mut runner, P0, 1);
    runner.cast(strikes[0]).target_player(P1).commit();
    assert_eq!(cascade_triggers(&runner, strikes[0]), 1);
    settle(&mut runner);

    assert!(!strike_cascades(&mut runner, P0, strikes[1], 1));
}

/// Mirage Mirror is a Treasure when it makes the mana and Mirage Mirror in the graveyard.
#[test]
fn a_card_that_was_a_treasure_copy_counts_after_it_is_sacrificed() {
    let mut scenario = board_with_rain(6);
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db());
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let strikes = [(); 2].map(|_| hand(&mut scenario, P0, "Lightning Strike"));
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);

    let token = treasures(&runner, P0)[0];
    tap_mountains(&mut runner, P0, 2);
    runner.activate(mirror, 0).target_object(token).resolve();
    settle(&mut runner);
    crack_one(&mut runner, mirror, ManaType::Red);
    assert!(runner.state().objects[&mirror]
        .card_types
        .subtypes
        .is_empty());
    tap_mountains(&mut runner, P0, 1);
    runner.cast(strikes[0]).target_player(P1).commit();
    assert_eq!(cascade_triggers(&runner, strikes[0]), 1);
    settle(&mut runner);

    assert!(!strike_cascades(&mut runner, P0, strikes[1], 1));
}

/// CR 400.7: Goblin Welder returns the sacrificed Mirror as a new object that isn't a
/// Treasure, while the mana the old one made is still in the pool.
#[test]
fn mana_from_a_treasure_copy_counts_after_the_card_returns() {
    let mut scenario = board_with_rain(5);
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db());
    let welder = scenario.add_real_card(P0, "Goblin Welder", Zone::Battlefield, db());
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);

    let token = treasures(&runner, P0)[0];
    tap_mountains(&mut runner, P0, 2);
    runner.activate(mirror, 0).target_object(token).resolve();
    settle(&mut runner);
    crack_one(&mut runner, mirror, ManaType::Red);
    runner
        .activate(welder, 0)
        .target_objects(&[token, mirror])
        .resolve();
    settle(&mut runner);
    assert_eq!(runner.state().objects[&mirror].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);

    tap_mountains(&mut runner, P0, 1);
    runner.cast(strike).target_player(P1).commit();
    assert_eq!(cascade_triggers(&runner, strike), 1);
}

/// P1 makes a Treasure with each of `theirs`, then on P0's turn pays `generic` of the cost
/// of P0's `spell` with everything P1 has left.
fn cast_with_help(
    scenario: GameScenario,
    spell: ObjectId,
    generic: u32,
    theirs: &[ObjectId],
) -> GameRunner {
    let mut runner = scenario.build();
    advance_to_turn(&mut runner, P1);
    strike_it_rich(&mut runner, P1, theirs);
    advance_to_turn(&mut runner, P0);
    pay_with_help(&mut runner, spell, generic);
    runner
}

/// P0 casts `spell`, and P1 pays `generic` of its cost with everything P1 has left.
fn pay_with_help(runner: &mut GameRunner, spell: ObjectId, generic: u32) {
    ask_for_help(runner, spell, generic);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    assert!(treasures(runner, P1).is_empty());
    assert!(untapped(runner, P1, "Mountain").is_empty());
}

/// P0 starts to cast `spell`.
fn start_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
}

/// P0 casts `spell`, and P1 commits to pay `generic` of its cost.
fn ask_for_help(runner: &mut GameRunner, spell: ObjectId, generic: u32) {
    start_cast(runner, spell);
    answer_cast_prompts(runner, generic);
}

/// P1 commits to pay `generic` of the cost of the spell being cast.
fn answer_cast_prompts(runner: &mut GameRunner, generic: u32) {
    loop {
        let action = match &runner.state().waiting_for {
            WaitingFor::AssistChoosePlayer { .. } => {
                GameAction::ChooseAssistPlayer { player: Some(P1) }
            }
            WaitingFor::AssistPayment { .. } => GameAction::CommitAssistPayment { generic },
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P0), TargetRef::Player(P1)],
            },
            WaitingFor::PayCost { choices, .. } => GameAction::SelectCards {
                cards: choices.clone(),
            },
            _ => break,
        };
        runner.act(action).expect("answer the cast's prompt");
    }
}

/// CR 702.132a: mana the assisting player spends is spent to cast the spell. CR 700.14:
/// only its caster's own mana is mana the caster spent.
#[test]
fn an_assisting_players_treasure_mana_counts() {
    let mut scenario = board_with_rain(2);
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let theirs = hand(&mut scenario, P1, "Strike It Rich");
    let ours = hand(&mut scenario, P0, "Strike It Rich");
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = cast_with_help(scenario, huddle, 2, &[theirs]);
    assert_eq!(cascade_triggers(&runner, huddle), 1);
    assert_eq!(runner.state().mana_spent_on_spells_this_turn[&P0], 1);
    settle(&mut runner);

    strike_it_rich(&mut runner, P0, &[ours]);
    assert!(!strike_cascades(&mut runner, P0, strike, 1));
}

/// Underworld Breach: "The escape cost is equal to the card's mana cost plus exile three
/// other cards from your graveyard." CR 702.132a + CR 700.14: P1's {2} is spent to cast the
/// escaped spell, but P0 expends only their own mana.
#[test]
fn an_escaped_spell_counts_an_assisting_players_mana() {
    let mut scenario = board(1);
    scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db());
    let huddle = scenario.add_real_card(P0, "Huddle Up", Zone::Graveyard, db());
    let fuel = [(); 3].map(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db()));
    let mut runner = scenario.build();
    pay_with_help(&mut runner, huddle, 2);
    let state = runner.state();
    assert!(fuel
        .iter()
        .all(|card| state.objects[card].zone == Zone::Exile));
    let spent = state.stack.iter().find_map(|entry| match entry.kind {
        StackEntryKind::Spell {
            actual_mana_spent, ..
        } if entry.id == huddle => Some(actual_mana_spent),
        _ => None,
    });
    assert_eq!(spent, Some(3));
    assert_eq!(state.mana_spent_on_spells_this_turn.get(&P0), Some(&1));
}

/// Bobby, Another Dwarf: "Dwarf creature cards, legendary creature cards, and Equipment cards
/// in your hand have sneak {2}." CR 700.14: what P1 pays of it isn't mana P0 expends for
/// Wandertale Mentor's "Whenever you expend 4".
#[test]
fn a_sneaked_spell_counts_helper_mana_in_spell_total() {
    for (helped, expended, counters) in [(2, 3, None), (1, 4, Some(&1))] {
        let mut scenario = board(3);
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db());
        let mentor = scenario.add_real_card(P0, "Wandertale Mentor", Zone::Battlefield, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let bobby = hand(&mut scenario, P0, "Bobby, Another Dwarf");
        let lightsmith = hand(&mut scenario, P0, "Dwarven Lightsmith");
        let mut runner = scenario.build();
        let plains = untapped(&runner, P0, "Plains")[0];
        tap(&mut runner, plains);
        tap_mountains(&mut runner, P0, 2);
        runner.cast(bobby).resolve();
        assert_eq!(runner.state().mana_spent_on_spells_this_turn[&P0], 3);

        while !matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            pass(&mut runner);
        }
        runner
            .act(GameAction::DeclareAttackers {
                attacks: vec![(bears, AttackTarget::Player(P1))],
                bands: vec![],
            })
            .expect("Grizzly Bears attacks");
        advance_to_phase(&mut runner, Phase::DeclareBlockers);
        let card_id = runner.state().objects[&lightsmith].card_id;
        runner
            .act(GameAction::CastSpellAsSneak {
                hand_object: lightsmith,
                card_id,
                creature_to_return: bears,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Grizzly Bears is unblocked");
        answer_cast_prompts(&mut runner, helped);

        assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
        assert_eq!(mana_recorded(&runner, lightsmith), (2, 2));
        assert_eq!(untapped(&runner, P1, "Mountain").len(), 3 - helped as usize);
        assert_eq!(runner.state().mana_spent_on_spells_this_turn[&P0], expended);
        settle(&mut runner);
        assert_eq!(
            runner.state().objects[&mentor]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            counters
        );
    }
}

/// The helper's mana is looked up in the helper's pool, where Upwelling kept it since P1's turn.
#[test]
fn an_assisting_players_kept_treasure_mana_counts() {
    let mut scenario = board_with_rain(2);
    scenario.add_real_card(P0, "Upwelling", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let theirs = hand(&mut scenario, P1, "Strike It Rich");
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let mut runner = scenario.build();
    advance_to_turn(&mut runner, P1);
    strike_it_rich(&mut runner, P1, &[theirs]);
    crack(&mut runner, P1, 1);
    advance_to_turn(&mut runner, P0);
    assert_eq!(runner.state().players[1].mana_pool.total(), 1);
    pay_with_help(&mut runner, huddle, 2);
    assert_eq!(runner.state().players[1].mana_pool.total(), 0);
    assert_eq!(cascade_triggers(&runner, huddle), 1);
}

/// CR 616.1: P0's Rest in Peace and Dauthi Voidwalker both exile P1's sacrificed Buried
/// Treasure instead, so P1 chooses one while paying. The game is saved and loaded there.
#[test]
fn an_assist_payment_saved_at_a_replacement_choice_records_the_helpers_sources() {
    let mut scenario = board(0);
    let ours = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    for name in ["Rest in Peace", "Dauthi Voidwalker"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db());
    }
    let island = scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    let buried = scenario.add_real_card(P1, "Buried Treasure", Zone::Battlefield, db());
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let mut runner = scenario.build();
    ask_for_help(&mut runner, huddle, 2);
    let WaitingFor::ReplacementChoice { player, .. } = runner.state().waiting_for else {
        panic!("{:?}", runner.state().waiting_for);
    };
    assert_eq!(player, P1);
    assert_eq!(runner.state().objects[&huddle].mana_spent_to_cast_amount, 0);

    let mut runner = GameRunner::from_state(restore(save(runner.state())).expect("it loads"));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P1 chooses what exiles Buried Treasure");
    while runner.state().pending_cast.is_some() {
        runner
            .act(GameAction::PassPriority)
            .expect("finish the payment");
    }
    let state = runner.state();
    assert_eq!(state.objects[&buried].zone, Zone::Exile);
    let recorded = &state.objects[&huddle];
    assert_eq!(recorded.zone, Zone::Stack);
    assert_eq!(recorded.mana_spent_to_cast_amount, 3);
    let mut sources: Vec<_> = recorded
        .mana_spent_source_snapshots
        .iter()
        .map(|made| {
            let types = made.lki.card_types.as_slice();
            (made.source_id, types, made.lki.subtypes.join(" "))
        })
        .collect();
    sources.sort_by_key(|(source, ..)| *source);
    let land = [CoreType::Land].as_slice();
    assert_eq!(
        sources,
        [
            (ours, land, "Island".to_string()),
            (island, land, "Island".to_string()),
            (
                buried,
                [CoreType::Artifact].as_slice(),
                "Treasure".to_string()
            ),
        ]
    );
}

/// The amount (Smoldering Egg) and the sources (Mastermind Plum) both include the helper's.
#[test]
fn triggers_read_an_assisting_players_mana() {
    let mut scenario = board(1);
    scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Mastermind Plum", Zone::Battlefield, db());
    let egg = scenario.add_real_card(P0, "Smoldering Egg", Zone::Battlefield, db());
    let theirs = hand(&mut scenario, P1, "Strike It Rich");
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let mut runner = cast_with_help(scenario, huddle, 2, &[theirs]);
    let life = runner.life(P0);
    settle(&mut runner);
    assert_eq!(runner.life(P0), life - 1);
    assert_eq!(
        runner.state().objects[&egg]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("ember".into())),
        Some(&3)
    );
}

/// The colors include the helper's: black from the Swamp and red from P1's Mountains.
#[test]
fn colors_include_an_assisting_players_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Island", Zone::Library, db());
        }
    }
    for _ in 0..3 {
        scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db());
    }
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db());
    let archaic = scenario.add_real_card(P0, "Wildgrowth Archaic", Zone::Battlefield, db());
    scenario.with_counter(archaic, CounterType::Plus1Plus1, 1);
    let favorite = scenario
        .add_creature_to_hand_from_oracle(P0, "Fan Favorite", 2, 2, FAN_FAVORITE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 3,
        })
        .with_keyword(Keyword::Assist)
        .id();
    let mut runner = cast_with_help(scenario, favorite, 3, &[]);
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&favorite]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );
}

const FAN_FAVORITE: &str = "Assist (Another player can pay up to {3} of this spell's cost.)\n{2}: This creature gets +1/+1 until end of turn. Any player may activate this ability.";

/// Vraska turns Grizzly Bears into a Treasure, so its mana is from an artifact source.
#[test]
fn a_creature_enters_with_counters_for_mana_from_a_card_that_was_an_artifact() {
    for from_bears in [true, false] {
        let mut scenario = board(1);
        scenario.add_real_card(P0, "Coin of Mastery", Zone::Battlefield, db());
        let vraska =
            scenario.add_real_card(P0, "Vraska, Betrayal's Sting", Zone::Battlefield, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let entrant = hand(&mut scenario, P0, "Metallic Sliver");
        let mut runner = scenario.build();
        runner.activate(vraska, 1).target_object(bears).resolve();
        settle(&mut runner);
        assert_eq!(treasures(&runner, P0), [bears]);
        if from_bears {
            crack_one(&mut runner, bears, ManaType::Red);
        } else {
            tap_mountains(&mut runner, P0, 1);
        }
        runner.cast(entrant).resolve();
        settle(&mut runner);
        let entrant = &runner.state().objects[&entrant];
        assert_eq!(entrant.zone, Zone::Battlefield);
        assert_eq!(
            entrant
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            u32::from(from_bears)
        );
    }
}

/// Mirage Mirror made {C}{C} as a copy of Arid Archway, a Desert, and is itself again when
/// Upwelling's mana is spent.
#[test]
fn a_spell_counts_mana_from_a_card_that_was_a_desert() {
    for from_mirror in [true, false] {
        let mut scenario = board(6);
        scenario.add_real_card(P0, "Upwelling", Zone::Battlefield, db());
        let archway = scenario.add_real_card(P0, "Arid Archway", Zone::Battlefield, db());
        let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db());
        let prospecting = hand(&mut scenario, P0, "Cataclysmic Prospecting");
        let mut runner = scenario.build();
        if from_mirror {
            tap_mountains(&mut runner, P0, 2);
            runner.activate(mirror, 0).target_object(archway).resolve();
            settle(&mut runner);
            tap(&mut runner, mirror);
            advance_to_turn(&mut runner, P1);
            advance_to_turn(&mut runner, P0);
            assert_eq!(runner.state().objects[&mirror].name, "Mirage Mirror");
        } else {
            tap_mountains(&mut runner, P0, 2);
        }
        assert_eq!(runner.state().players[0].mana_pool.total(), 2);
        tap_mountains(&mut runner, P0, 2);
        runner.cast(prospecting).x(2).resolve();
        settle(&mut runner);
        let state = runner.state();
        assert_eq!(state.objects[&prospecting].zone, Zone::Graveyard);
        let made = state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].card_types.subtypes == ["Treasure"])
            .count();
        assert_eq!(made, if from_mirror { 2 } else { 0 });
    }
}

const HIRED_HEXBLADE: &str = "When this creature enters, if mana from a Treasure was spent to cast it, you draw a card and you lose 1 life.";

fn hired_hexblade(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Hired Hexblade", 2, 2, HIRED_HEXBLADE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 1,
        })
        .id()
}

/// Cast Hired Hexblade with the one mana P0 has and a Mountain, and answer how many cards
/// P0 drew and how much life P0 lost.
fn enter_hexblade(runner: &mut GameRunner, hexblade: ObjectId) -> (usize, i32) {
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    tap_mountains(runner, P0, 1);
    let (library, life) = (runner.state().players[0].library.len(), runner.life(P0));
    runner.cast(hexblade).resolve();
    settle(runner);
    assert_eq!(runner.state().objects[&hexblade].zone, Zone::Battlefield);
    (
        library - runner.state().players[0].library.len(),
        life - runner.life(P0),
    )
}

#[test]
fn an_enters_trigger_counts_treasure_mana_kept_into_a_later_phase() {
    for from_treasure in [true, false] {
        let mut scenario = board(2);
        scenario.add_real_card(P0, "Upwelling", Zone::Battlefield, db());
        let swamp = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db());
        let rich = hand(&mut scenario, P0, "Strike It Rich");
        let hexblade = hired_hexblade(&mut scenario);
        let mut runner = scenario.build();
        strike_it_rich(&mut runner, P0, &[rich]);
        if from_treasure {
            let token = treasures(&runner, P0)[0];
            crack_one(&mut runner, token, ManaType::Black);
        } else {
            tap(&mut runner, swamp);
        }
        advance_to_phase(&mut runner, Phase::PostCombatMain);
        assert_eq!(
            enter_hexblade(&mut runner, hexblade),
            if from_treasure { (1, 1) } else { (0, 0) }
        );
    }
}

#[test]
fn an_enters_trigger_counts_mana_from_a_card_that_was_a_treasure() {
    for from_bears in [true, false] {
        let mut scenario = board(1);
        let swamp = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db());
        let vraska =
            scenario.add_real_card(P0, "Vraska, Betrayal's Sting", Zone::Battlefield, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let hexblade = hired_hexblade(&mut scenario);
        let mut runner = scenario.build();
        runner.activate(vraska, 1).target_object(bears).resolve();
        settle(&mut runner);
        assert_eq!(treasures(&runner, P0), [bears]);
        if from_bears {
            crack_one(&mut runner, bears, ManaType::Black);
        } else {
            tap(&mut runner, swamp);
        }
        assert_eq!(
            enter_hexblade(&mut runner, hexblade),
            if from_bears { (1, 1) } else { (0, 0) }
        );
    }
}

#[test]
fn an_activation_counts_treasure_mana_kept_into_a_later_phase() {
    for from_treasure in [true, false] {
        let mut scenario = board(3);
        scenario.add_real_card(P0, "Upwelling", Zone::Battlefield, db());
        let swamp = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db());
        let paladin = scenario.add_real_card(P0, "Forsworn Paladin", Zone::Battlefield, db());
        let rich = hand(&mut scenario, P0, "Strike It Rich");
        let mut runner = scenario.build();
        strike_it_rich(&mut runner, P0, &[rich]);
        if from_treasure {
            let token = treasures(&runner, P0)[0];
            crack_one(&mut runner, token, ManaType::Black);
        } else {
            tap(&mut runner, swamp);
        }
        advance_to_phase(&mut runner, Phase::PostCombatMain);
        tap_mountains(&mut runner, P0, 2);
        runner.activate(paladin, 1).target_object(paladin).resolve();
        settle(&mut runner);
        let paladin = &runner.state().objects[&paladin];
        assert_eq!(paladin.power(Reader::Outside), Some(3));
        assert_eq!(
            paladin.keywords.contains(&Keyword::Deathtouch),
            from_treasure
        );
    }
}

/// CR 106.3: Grizzly Bears made its mana as a creature, before Vraska turned it into a
/// Treasure that isn't one.
#[test]
fn a_source_changed_after_it_made_mana_counts_as_it_was() {
    let mut scenario = board(0);
    scenario.add_real_card(P0, "Inga and Esika", Zone::Battlefield, db());
    let vraska = scenario.add_real_card(P0, "Vraska, Betrayal's Sting", Zone::Battlefield, db());
    let bears =
        [(); 2].map(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db()));
    let entrant = hand(&mut scenario, P0, "Alpine Grizzly");
    let mut runner = scenario.build();
    engine::game::layers::evaluate_layers(runner.state_mut());
    tap_creature(&mut runner, bears[0], ManaType::Green);
    runner.activate(vraska, 1).target_object(bears[0]).resolve();
    settle(&mut runner);
    assert_eq!(untapped(&runner, P0, "Treasure"), []);
    assert_eq!(
        runner.state().objects[&bears[0]].card_types.core_types,
        [CoreType::Artifact]
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    let library = runner.state().players[0].library.len();
    runner.cast(entrant).resolve();
    settle(&mut runner);
    assert_eq!(library - runner.state().players[0].library.len(), 1);
}

/// Tap `creature` for one mana of `color` with the ability Inga and Esika gives it.
fn tap_creature(runner: &mut GameRunner, creature: ObjectId, color: ManaType) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: creature,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Inga and Esika lets it tap for mana");
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        })
        .expect("any color");
}

/// CR 106.3: P0's Grizzly Bears made mana for P0 as a creature. P1 then takes it with Act of
/// Treason, makes it a Treasure, and pays with the mana it makes for P1.
#[test]
fn a_source_that_made_mana_for_two_players_counts_as_it_was_for_the_payer() {
    for owner_taps_first in [false, true] {
        let mut scenario = board(6);
        scenario.add_real_card(P0, "Inga and Esika", Zone::Battlefield, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        scenario.add_real_card(P1, "Rain of Riches", Zone::Battlefield, db());
        let vraska =
            scenario.add_real_card(P1, "Vraska, Betrayal's Sting", Zone::Battlefield, db());
        let act = hand(&mut scenario, P1, "Act of Treason");
        let strike = hand(&mut scenario, P1, "Lightning Strike");
        let mut runner = scenario.build();
        engine::game::layers::evaluate_layers(runner.state_mut());
        advance_to_turn(&mut runner, P1);
        tap_mountains(&mut runner, P1, 3);
        runner.cast(act).target_object(bears).commit();
        if owner_taps_first {
            runner
                .act(GameAction::PassPriority)
                .expect("P1 passes with Act of Treason on the stack");
            tap_creature(&mut runner, bears, ManaType::Green);
            assert_eq!(runner.state().players[0].mana_pool.total(), 1);
        }
        settle(&mut runner);
        runner.activate(vraska, 1).target_object(bears).resolve();
        settle(&mut runner);
        assert_eq!(treasures(&runner, P1), [bears]);
        crack_one(&mut runner, bears, ManaType::Red);
        tap_mountains(&mut runner, P1, 1);
        runner.cast(strike).target_player(P0).commit();
        assert_eq!(cascade_triggers(&runner, strike), 1, "{owner_taps_first}");
    }
}

/// CR 106.3: the green mana is from Grizzly Bears the creature, the red mana from the same
/// card as a Treasure. Both are in the pool.
#[test]
fn mana_made_before_and_after_its_source_changed_counts_as_each_was() {
    let mut scenario = board_with_rain(1);
    for name in ["Upwelling", "Inga and Esika"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db());
    }
    let vraska = scenario.add_real_card(P0, "Vraska, Betrayal's Sting", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let elves = hand(&mut scenario, P0, "Llanowar Elves");
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    engine::game::layers::evaluate_layers(runner.state_mut());
    tap_creature(&mut runner, bears, ManaType::Green);
    advance_to_turn(&mut runner, P1);
    advance_to_turn(&mut runner, P0);
    runner.activate(vraska, 1).target_object(bears).resolve();
    settle(&mut runner);
    crack_one(&mut runner, bears, ManaType::Red);
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);

    runner.cast(elves).commit();
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    assert_eq!(cascade_triggers(&runner, elves), 0);
    settle(&mut runner);

    tap_mountains(&mut runner, P0, 1);
    runner.cast(strike).target_player(P1).commit();
    assert_eq!(cascade_triggers(&runner, strike), 1);
}

/// CR 110.5a: Ashnod's Altar ("Sacrifice a creature: Add {C}{C}.") makes mana tapped or
/// untapped, and its mana is the same. Basalt Monolith's {C} comes from another source.
#[test]
fn mana_from_a_tapped_source_equals_its_mana_from_when_it_was_untapped() {
    let mut scenario = board(0);
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db());
    let monolith = scenario.add_real_card(P0, "Basalt Monolith", Zone::Battlefield, db());
    let bears =
        [(); 2].map(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db()));
    let mut runner = scenario.build();
    for (bear, tapped) in bears.into_iter().zip([false, true]) {
        runner.state_mut().objects.get_mut(&altar).unwrap().tapped = tapped;
        runner
            .act(GameAction::ActivateAbility {
                source_id: altar,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the Altar takes a creature");
        runner
            .act(GameAction::SelectCards { cards: vec![bear] })
            .expect("sacrifice the Bears");
    }
    runner
        .act(GameAction::ActivateAbility {
            source_id: monolith,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Monolith taps for mana");

    let state = runner.state();
    let units: Vec<_> = state.players[0].mana_pool.units().collect();
    let (from_altar, from_monolith): (Vec<_>, Vec<_>) =
        units.iter().partition(|unit| unit.source_id == altar);
    assert_eq!((from_altar.len(), from_monolith.len()), (4, 3));
    for unit in &from_altar[1..] {
        assert!(units_spend_equivalent(state, P0, from_altar[0], unit));
    }
    assert!(!units_spend_equivalent(
        state,
        P0,
        from_altar[0],
        from_monolith[0]
    ));
}

/// CR 110.5a: the mana's record leaves out that the Treasure was tapped for its own cost.
/// What the game remembers of the Treasure as it left the battlefield keeps it.
#[test]
fn mana_from_a_sacrificed_treasure_does_not_say_it_was_tapped() {
    let mut scenario = board(1);
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);
    let treasure = treasures(&runner, P0)[0];
    crack_one(&mut runner, treasure, ManaType::Red);

    assert!(runner.state().lki_cache[&treasure].tapped);
    let saved = serde_json::to_value(runner.state()).expect("the state saves");
    assert_eq!(recorded_sources(&saved), Some(vec!["Treasure"]));
    assert_eq!(
        saved["players"][0]["mana_pool"]["sources"][0]["source"]["lki"]["tapped"],
        false
    );
}

/// What made P0's mana, by card name, in a saved or sent `state`.
fn recorded_sources(state: &serde_json::Value) -> Option<Vec<&str>> {
    let pool = &state["players"][0]["mana_pool"];
    assert!(pool["mana"].is_array());
    Some(
        pool.get("sources")?
            .as_array()?
            .iter()
            .map(|made| made["source"]["lki"]["name"].as_str().expect("a name"))
            .collect(),
    )
}

/// Arid Archway's two mana share one record.
#[test]
fn a_pool_forgets_a_source_it_holds_no_mana_from() {
    let mut scenario = board(1);
    let archway = scenario.add_real_card(P0, "Arid Archway", Zone::Battlefield, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let mut runner = scenario.build();
    advance_to_turn(&mut runner, P1);
    advance_to_turn(&mut runner, P0);
    tap(&mut runner, archway);
    tap_mountains(&mut runner, P0, 1);
    runner.cast(rich).resolve();
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);
    tap(&mut runner, island);
    assert_eq!(
        recorded_sources(&serde_json::to_value(runner.state()).expect("the state saves")),
        Some(vec!["Arid Archway", "Island"])
    );
}

/// The board of the released save with unspent mana, played and saved by this version.
#[test]
fn a_save_keeps_what_made_its_mana() {
    let mut scenario = board_with_rain(1);
    scenario.add_real_card(P0, "Upwelling", Zone::Battlefield, db());
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);
    advance_to_turn(&mut runner, P1);
    advance_to_turn(&mut runner, P0);
    crack(&mut runner, P0, 1);
    advance_to_phase(&mut runner, Phase::PostCombatMain);
    assert!(runner.state().spells_cast_this_turn_by_player.is_empty());
    let loaded = restore(save(runner.state())).expect("the save loads");
    let mut runner = GameRunner::from_state(loaded);
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    tap_mountains(&mut runner, P0, 1);
    runner.cast(strike).target_player(P1).commit();
    assert_eq!(cascade_triggers(&runner, strike), 1);
}

/// CR 402.3: Unsummon returned Grizzly Bears to P0's hand while its mana is in P0's pool.
#[test]
fn a_view_does_not_say_what_a_source_now_hidden_was() {
    let mut scenario = board(0);
    scenario.add_real_card(P0, "Inga and Esika", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let unsummon = hand(&mut scenario, P0, "Unsummon");
    let mut runner = scenario.build();
    engine::game::layers::evaluate_layers(runner.state_mut());
    tap_creature(&mut runner, bears, ManaType::Green);
    tap(&mut runner, island);
    runner.cast(unsummon).target_object(bears).resolve();
    settle(&mut runner);
    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Hand);
    assert_eq!(state.players[0].mana_pool.total(), 1);

    let save = serde_json::to_value(state).expect("the state saves");
    assert_eq!(
        recorded_sources(&save),
        Some(vec!["Grizzly Bears", "Island"])
    );
    for (viewer, shown) in [(P0, "Grizzly Bears"), (P1, "Hidden Card")] {
        let view = filter_state_for_viewer(state, viewer)
            .to_value_with_client_unread_journals()
            .expect("the view serializes");
        assert_eq!(recorded_sources(&view), Some(vec![shown, "Island"]));
        let sent = serde_json::to_value(ClientGameStateRef::wrap(state, Some(viewer)))
            .expect("the client's copy serializes");
        assert_eq!(recorded_sources(&sent["state"]), None);
    }
}

/// The save the released v0.153.0 wrote after a Strike paid with one Treasure mana.
fn released_save() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote with one Treasure mana unspent and no spell cast
/// this turn.
fn released_save_with_unspent_mana() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_floating_mana_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote with a Treasure's mana spent on Soulblast, while P0
/// orders the creatures its cost sacrifices.
fn released_save_while_paying() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_paying_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote after P1 paid {1} of Huddle Up and before P0 paid
/// the rest. P0 had spent two mana on Grizzly Bears.
fn released_save_after_a_helper_paid() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_helper_paid_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote while P0 pays the flashback cost of Memory Deluge,
/// which P0 had cast from hand for four mana.
fn released_save_while_casting_again() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_recast_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote after P1 paid {1} of a Huddle Up that Narset's
/// Reversal had returned. P0 had spent three mana on its first cast and two on the Reversal.
fn released_save_while_casting_again_after_a_helper_paid() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_recast_helper_paid_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote while P0 chooses where Bobby, Another Dwarf goes, which
/// P0 returned to cast Dwarven Lightsmith for sneak {2}. P0 paid both mana.
fn released_save_while_sneaking() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_sneak_save.json.gz"
    ))
}

/// The same position, but P1 paid {1} of the cost.
fn released_save_while_sneaking_after_a_helper_paid() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_sneak_helped_save.json.gz"
    ))
}

/// The same position with P1's help, above a Lightning Strike that P0 cast first.
fn released_save_while_sneaking_above_another_spell() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_sneak_respond_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote with Huddle Up, of which P1 paid {1}, on the stack
/// under Aetherflux Conduit's trigger.
fn released_save_after_a_helped_cast() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_helped_cast_save.json.gz"
    ))
}

/// The save the released v0.153.0 wrote after P1 paid {1} for the Rhystic Study P0 cast this
/// turn and returned it with Boomerang. P1's Lightning Strike is on the stack.
fn released_save_after_paying_for_rhystic_study() -> serde_json::Value {
    unpack(include_bytes!(
        "../fixtures/rain_of_riches_v0_153_rhystic_save.json.gz"
    ))
}

fn unpack(packed: &[u8]) -> serde_json::Value {
    serde_json::from_reader(flate2::read::GzDecoder::new(packed)).expect("the save is JSON")
}

fn save(state: &GameState) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the state saves")
}

fn restore(save: serde_json::Value) -> Result<GameState, PersistedRestoreError> {
    load(serde_json::from_value(save).expect("the save decodes"))
}

/// `state` written out and loaded, and only captured and loaded.
fn reload(state: &GameState) -> [GameRunner; 2] {
    let captured = PersistedGameState::capture(state.clone());
    [restore(save(state)), load(captured)]
        .map(|loaded| GameRunner::from_state(loaded.expect("a current save loads")))
}

/// Take from a saved `state` what versions before mana sources were recorded didn't write.
fn forget_sources(state: &mut serde_json::Value) {
    for player in state["players"].as_array_mut().expect("players") {
        player["mana_pool"]
            .as_object_mut()
            .expect("a pool")
            .remove("sources")
            .expect("a current save always has the record");
    }
}

fn assert_refused_without_sources(state: &GameState) {
    let mut old = save(state);
    forget_sources(&mut old["state"]);
    assert_eq!(
        restore(old).err(),
        Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    );
}

/// Load `save` with the current card definitions, as the client does.
fn load(save: PersistedGameState) -> Result<GameState, PersistedRestoreError> {
    save.prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
}

#[test]
fn a_released_save_made_after_a_cast_is_refused_while_rain_can_ask() {
    let refused = restore(released_save()).err();
    assert_eq!(
        refused,
        Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    );
}

/// CR 106.3: the Treasure is gone, and only its mana is left.
#[test]
fn a_released_save_with_unspent_mana_is_refused_while_rain_can_ask() {
    let old = released_save_with_unspent_mana();
    assert_eq!(
        old["state"]["spells_cast_this_turn_by_player"],
        serde_json::json!({})
    );
    assert_eq!(
        restore(old).err(),
        Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    );
}

/// CR 601.2h: the Treasure's mana has left the pool, and the cast isn't recorded yet.
#[test]
fn a_released_save_made_while_paying_is_refused_while_rain_can_ask() {
    let old = released_save_while_paying();
    assert_eq!(
        old["state"]["spells_cast_this_turn_by_player"],
        serde_json::json!({})
    );
    for player in old["state"]["players"].as_array().expect("players") {
        assert_eq!(player["mana_pool"], serde_json::json!({ "mana": [] }));
    }
    assert_eq!(
        restore(old).err(),
        Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    );
}

/// The board of the released save made while paying, played and saved by this version.
#[test]
fn a_save_made_while_paying_keeps_what_made_the_mana() {
    let mut scenario = board_with_rain(5);
    for name in ["Upwelling", "Grizzly Bears", "Llanowar Elves"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db());
    }
    let rich = hand(&mut scenario, P0, "Strike It Rich");
    let soulblast = hand(&mut scenario, P0, "Soulblast");
    let mut runner = scenario.build();
    strike_it_rich(&mut runner, P0, &[rich]);
    advance_to_turn(&mut runner, P1);
    advance_to_turn(&mut runner, P0);
    crack(&mut runner, P0, 1);
    advance_to_phase(&mut runner, Phase::PostCombatMain);
    tap_mountains(&mut runner, P0, 5);
    start_cast(&mut runner, soulblast);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);

    for mut runner in reload(runner.state()) {
        let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for else {
            panic!("{:?}", runner.state().waiting_for);
        };
        let cards = choices.clone();
        assert_eq!(cards.len(), 2);
        runner
            .act(GameAction::SelectCards { cards })
            .expect("order the sacrificed creatures");
        assert_eq!(cascade_triggers(&runner, soulblast), 1);
    }
}

/// CR 616.1: P1 has paid with a Treasure. P0 is paying with Buried Treasure, which both P0's
/// Rest in Peace and P1's Dauthi Voidwalker would exile, so P0 chooses one.
#[test]
fn a_save_made_after_a_helper_paid_keeps_what_made_the_mana() {
    let mut scenario = board_with_rain(1);
    for (player, name) in [
        (P0, "Rest in Peace"),
        (P0, "Buried Treasure"),
        (P1, "Dauthi Voidwalker"),
    ] {
        scenario.add_real_card(player, name, Zone::Battlefield, db());
    }
    let theirs = hand(&mut scenario, P1, "Strike It Rich");
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let mut runner = scenario.build();
    advance_to_turn(&mut runner, P1);
    strike_it_rich(&mut runner, P1, &[theirs]);
    advance_to_turn(&mut runner, P0);
    ask_for_help(&mut runner, huddle, 1);
    let state = runner.state();
    let WaitingFor::ReplacementChoice { player, .. } = state.waiting_for else {
        panic!("{:?}", state.waiting_for);
    };
    assert_eq!(player, P0);
    assert!(treasures(&runner, P1).is_empty());
    assert!(state
        .players
        .iter()
        .all(|player| player.mana_pool.is_empty()));

    assert_refused_without_sources(state);
    for mut runner in reload(state) {
        finish_paying(&mut runner);
        assert_eq!(cascade_triggers(&runner, huddle), 1);
    }
}

fn named(runner: &GameRunner, name: &str) -> ObjectId {
    let objects = &runner.state().objects;
    let mut ids = objects.iter().filter(|(_, object)| object.name == name);
    *ids.next().expect("the card is in the game").0
}

/// P0 chooses what exiles Buried Treasure, and pays the rest of the cost.
fn finish_paying(runner: &mut GameRunner) {
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 chooses what exiles Buried Treasure");
    while runner.state().pending_cast.is_some() {
        runner
            .act(GameAction::PassPriority)
            .expect("finish the payment");
    }
}

/// The record of the mana spent on `spell`: how much, and how many sources it names.
fn mana_recorded(runner: &GameRunner, spell: ObjectId) -> (u32, usize) {
    let spell = &runner.state().objects[&spell];
    assert_eq!(spell.zone, Zone::Stack);
    let sources = spell.mana_spent_source_snapshots.len();
    (spell.mana_spent_to_cast_amount, sources)
}

/// Wandertale Mentor: "Whenever you expend 4, put a +1/+1 counter on this creature." CR 700.14:
/// P1's mana isn't mana P0 spent. CR 702.132a: it was spent to cast the spell, which
/// Smoldering Egg counts.
#[test]
fn a_save_made_after_a_helper_paid_keeps_the_assist_payment() {
    let mut scenario = board(2);
    for (player, name) in [
        (P0, "Buried Treasure"),
        (P0, "Rest in Peace"),
        (P0, "Wandertale Mentor"),
        (P0, "Smoldering Egg"),
        (P1, "Dauthi Voidwalker"),
    ] {
        scenario.add_real_card(player, name, Zone::Battlefield, db());
    }
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let bears = hand(&mut scenario, P0, "Grizzly Bears");
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let mut runner = scenario.build();
    tap(&mut runner, forest);
    tap_mountains(&mut runner, P0, 1);
    runner.cast(bears).resolve();
    ask_for_help(&mut runner, huddle, 1);

    let old = restore(released_save_after_a_helper_paid()).expect("no card asks for sources");
    let current = reload(runner.state());
    for mut runner in [GameRunner::from_state(old)].into_iter().chain(current) {
        let huddle = named(&runner, "Huddle Up");
        finish_paying(&mut runner);
        assert_eq!(mana_recorded(&runner, huddle), (3, 3));
        assert_eq!(runner.state().mana_spent_on_spells_this_turn[&P0], 4);
        settle(&mut runner);
        for (name, kind, amount) in [
            ("Wandertale Mentor", CounterType::Plus1Plus1, 1),
            ("Smoldering Egg", CounterType::Generic("ember".into()), 3),
        ] {
            let counters = runner.state().objects[&named(&runner, name)].counters(Reader::Outside);
            assert_eq!(counters.get(&kind), Some(&amount), "{name}");
        }
    }
}

/// Memory Deluge: "Look at the top X cards of your library, where X is the amount of mana
/// spent to cast this spell."
#[test]
fn a_save_made_while_a_card_is_cast_again_counts_only_the_second_cast() {
    let mut scenario = board(0);
    for _ in 0..11 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    let deluge = hand(&mut scenario, P0, "Memory Deluge");
    let mut runner = scenario.build();
    let islands = untapped(&runner, P0, "Island");
    for land in &islands[..4] {
        tap(&mut runner, *land);
    }
    runner.cast(deluge).resolve();
    let WaitingFor::DigChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("{:?}", runner.state().waiting_for);
    };
    let cards = cards[..2].to_vec();
    runner
        .act(GameAction::SelectCards { cards })
        .expect("take two cards");
    for land in &islands[4..] {
        tap(&mut runner, *land);
    }
    let card_id = runner.state().objects[&deluge].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: deluge,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("cast Memory Deluge with flashback");

    let old = restore(released_save_while_casting_again()).expect("no card asks for sources");
    let current = reload(runner.state());
    for mut runner in [GameRunner::from_state(old)].into_iter().chain(current) {
        let deluge = named(&runner, "Memory Deluge");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        runner.act(GameAction::PassPriority).expect("pay");
        assert_eq!(mana_recorded(&runner, deluge), (7, 7));
        assert_eq!(runner.state().mana_spent_on_spells_this_turn[&P0], 11);
        while !matches!(runner.state().waiting_for, WaitingFor::DigChoice { .. }) {
            pass(&mut runner);
        }
        let WaitingFor::DigChoice { cards, .. } = &runner.state().waiting_for else {
            unreachable!()
        };
        assert_eq!(cards.len(), 7);
    }
}

/// P0's payment replaces the record of the first cast only while no mana of P1's is in it.
#[test]
fn a_save_made_after_a_helper_paid_for_a_card_cast_again_counts_only_the_second_cast() {
    let mut scenario = board(2);
    let islands = [(); 4].map(|_| scenario.add_real_card(P0, "Island", Zone::Battlefield, db()));
    for (player, name) in [
        (P0, "Buried Treasure"),
        (P0, "Rest in Peace"),
        (P1, "Dauthi Voidwalker"),
    ] {
        scenario.add_real_card(player, name, Zone::Battlefield, db());
    }
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let reversal = hand(&mut scenario, P0, "Narset's Reversal");
    let mut runner = scenario.build();
    for land in &islands[..2] {
        tap(&mut runner, *land);
    }
    ask_for_help(&mut runner, huddle, 1);
    assert_eq!(mana_recorded(&runner, huddle), (3, 3));
    for land in &islands[2..] {
        tap(&mut runner, *land);
    }
    runner.cast(reversal).target_object(huddle).commit();
    while !runner.state().stack.is_empty()
        || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    {
        let action = match runner.state().waiting_for {
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("resolve Narset's Reversal");
    }
    assert_eq!(runner.state().objects[&huddle].zone, Zone::Hand);
    ask_for_help(&mut runner, huddle, 1);

    let old = restore(released_save_while_casting_again_after_a_helper_paid())
        .expect("no card asks for sources");
    let [written, captured] = reload(runner.state());
    for (mut runner, spent) in [
        (GameRunner::from_state(old), 7),
        (written, 6),
        (captured, 6),
    ] {
        let huddle = named(&runner, "Huddle Up");
        finish_paying(&mut runner);
        assert_eq!(mana_recorded(&runner, huddle), (3, 3));
        assert_eq!(runner.state().mana_spent_on_spells_this_turn[&P0], spent);
    }
}

/// Aetherflux Conduit: "Whenever you cast a spell, you get an amount of {E} (energy counters)
/// equal to the amount of mana spent to cast that spell." CR 903.9b: P0 may put Bobby into the
/// command zone instead, which changes nothing about the mana.
#[test]
fn a_save_made_while_a_sneak_cost_waits_keeps_the_assist_payment() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::freeform_commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.add_real_card(player, "Mountain", Zone::Battlefield, db());
    }
    scenario.add_real_card(P0, "Aetherflux Conduit", Zone::Battlefield, db());
    let bobby = scenario.add_real_card(P0, "Bobby, Another Dwarf", Zone::Battlefield, db());
    let lightsmith = hand(&mut scenario, P0, "Dwarven Lightsmith");
    let mut runner = scenario.build();
    let commander = runner.state_mut().objects.get_mut(&bobby).expect("Bobby");
    commander.is_commander = true;
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        pass(&mut runner);
    }
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(bobby, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("Bobby attacks");
    advance_to_phase(&mut runner, Phase::DeclareBlockers);
    let card_id = runner.state().objects[&lightsmith].card_id;
    runner
        .act(GameAction::CastSpellAsSneak {
            hand_object: lightsmith,
            card_id,
            creature_to_return: bobby,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Bobby is unblocked");
    answer_cast_prompts(&mut runner, 1);

    let [alone, helped] = [
        released_save_while_sneaking(),
        released_save_while_sneaking_after_a_helper_paid(),
    ]
    .map(|old| GameRunner::from_state(restore(old).expect("no card asks for sources")));
    let [written, captured] = reload(runner.state());
    for (loaded, expended) in [(alone, 2), (helped, 1), (written, 1), (captured, 1)] {
        for (choice, zone) in [
            ("Put into hand", Zone::Hand),
            ("Move to command zone", Zone::Command),
        ] {
            let mut runner = GameRunner::from_state(loaded.state().clone());
            let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for
            else {
                panic!("{:?}", runner.state().waiting_for);
            };
            let index = candidates
                .iter()
                .position(|candidate| candidate.description == choice)
                .expect("P0 may choose it");
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("P0 chooses where Bobby goes");
            let state = runner.state();
            assert_eq!(
                state.objects[&named(&runner, "Bobby, Another Dwarf")].zone,
                zone
            );
            assert_eq!(state.mana_spent_on_spells_this_turn[&P0], expended);
            let spell = &state.objects[&named(&runner, "Dwarven Lightsmith")];
            assert_eq!(spell.colors_spent_to_cast.get(ManaColor::Red), 2);
            settle(&mut runner);
            assert_eq!(runner.state().players[0].energy, 2);
        }
    }
}

#[test]
fn a_released_save_above_another_spell_counts_the_helpers_mana() {
    let old = restore(released_save_while_sneaking_above_another_spell());
    let mut runner = GameRunner::from_state(old.expect("no card asks for sources"));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 chooses where Bobby goes");
    let lightsmith = named(&runner, "Dwarven Lightsmith");
    assert_eq!(mana_recorded(&runner, lightsmith).0, 2);
}

/// CR 702.132a: v0.153.0 left P1's mana out of the amount, which Aetherflux Conduit has yet to
/// read.
#[test]
fn a_released_save_with_a_helped_spell_on_the_stack_is_refused() {
    assert_eq!(
        restore(released_save_after_a_helped_cast()).err(),
        Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    );
}

/// The cast says that P1 paid, but the journal doesn't say with what.
#[test]
fn an_old_save_without_the_helpers_payment_is_refused() {
    let mut old = released_save_after_a_helper_paid();
    old["state"]["resolved_rules_journal"] =
        serde_json::to_value(ResolvedRulesJournal::default()).expect("an empty journal");
    assert_eq!(
        restore(old).err(),
        Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    );
}

/// The board a paused payment falls back to gets the helper's mana too.
#[test]
fn a_recovery_board_made_after_a_helper_paid_counts_the_helpers_mana() {
    let mut old = save(&with_recovered_payment_board(
        board(0).build().state().clone(),
    ));
    let mut board = released_save_while_sneaking_after_a_helper_paid()["state"].take();
    board["waiting_for"] = old["state"]["waiting_for"].clone();
    old["state"]["payment_transaction"]["recovered"]["state"] = board;
    let loaded = save(&restore(old).expect("the journal has the payment"));
    let board = &loaded["state"]["payment_transaction"]["recovered"]["state"];
    let spell = board["objects"]
        .as_object()
        .expect("objects")
        .values()
        .find(|object| object["name"] == "Dwarven Lightsmith")
        .expect("the spell");
    assert_eq!(spell["mana_spent_to_cast_amount"], 2);
}

/// Once nothing is left to read what was spent on Huddle Up, it no longer matters who paid.
#[test]
fn a_helped_cast_matters_to_an_old_save_only_until_everything_resolves() {
    let mut scenario = board(1);
    for name in ["Island", "Aetherflux Conduit"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db());
    }
    let huddle = hand(&mut scenario, P0, "Huddle Up");
    let mut runner = scenario.build();
    pay_with_help(&mut runner, huddle, 1);
    assert_refused_without_sources(runner.state());
    let mut old_board = save(&with_recovered_payment_board(runner.state().clone()));
    forget_sources(&mut old_board["state"]["payment_transaction"]["recovered"]["state"]);
    assert_eq!(
        restore(old_board).err(),
        Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable)
    );

    for mut runner in reload(runner.state()) {
        settle(&mut runner);
        assert_eq!(runner.state().players[0].energy, 3);
        let mut old = save(runner.state());
        forget_sources(&mut old["state"]);
        restore(old).expect("nothing can read the amount");
    }
}

/// Rhystic Study: "Whenever an opponent casts a spell, you may draw a card unless that player
/// pays {1}." What P1 paid wasn't spent to cast it.
#[test]
fn a_released_save_made_after_an_opponent_paid_for_a_permanent_cast_this_turn_loads() {
    let old = restore(released_save_after_paying_for_rhystic_study()).expect("nobody helped");
    let runner = GameRunner::from_state(old);
    let strike = named(&runner, "Lightning Strike");
    assert_eq!(mana_recorded(&runner, strike).0, 2);
    let study = named(&runner, "Rhystic Study");
    assert_eq!(runner.state().objects[&study].zone, Zone::Hand);
}

/// A current game in which no mana was made yet records its sources all the same.
#[test]
fn a_save_made_before_any_mana_loads_while_a_spell_is_cast() {
    let mut scenario = board_with_rain(2);
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    start_cast(&mut runner, strike);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    assert_refused_without_sources(runner.state());
    reload(runner.state());
}

/// Without a cast or unspent mana, or without a card that asks, nothing is missing.
#[test]
fn other_released_saves_load() {
    let mut no_cast = released_save();
    no_cast["state"]["spells_cast_this_turn_by_player"] = serde_json::json!({});
    restore(no_cast).expect("no spell was cast this turn");

    for (old, unspent) in [
        (released_save(), 0),
        (released_save_with_unspent_mana(), 1),
        (released_save_while_paying(), 0),
    ] {
        let text = old.to_string().replace("Rain of Riches", "Upwelling");
        let mut no_rain: serde_json::Value = serde_json::from_str(&text).expect("still JSON");
        for object in no_rain["state"]["objects"]
            .as_object_mut()
            .expect("objects")
            .values_mut()
        {
            if object["name"] == "Upwelling" {
                object["static_definitions"] = serde_json::json!([]);
                object["base_static_definitions"] = serde_json::json!([]);
            }
        }
        let loaded = restore(no_rain).expect("no card asks");
        assert_eq!(loaded.players[0].mana_pool.total(), unspent);
    }
}

/// Debug mana has no source to record, which doesn't make a current game an old one, whether
/// or not it was written out.
#[test]
fn a_current_save_with_debug_mana_loads() {
    let mut runner = board_with_rain(0).build();
    runner.state_mut().debug_mode = true;
    runner.state_mut().debug_permitted.insert(P0);
    runner
        .act(GameAction::Debug(DebugAction::AddMana {
            player_id: P0,
            mana: vec![ManaType::Red],
        }))
        .expect("the debug action adds mana");
    let current = save(runner.state());
    assert_eq!(recorded_sources(&current["state"]), Some(vec![]));
    let captured = PersistedGameState::capture(runner.state().clone());
    for loaded in [restore(current), load(captured)] {
        assert_eq!(loaded.expect("it loads").players[0].mana_pool.total(), 1);
    }
}

/// CR 707.10a: the copy of Mana Drain has ceased to exist when its delayed trigger adds {C}{C}
/// for Lightning Strike. The save still loads when its mana producer has no live object entry.
#[test]
fn a_current_save_with_mana_from_a_copy_that_ceased_to_exist_loads() {
    let mut scenario = board_with_rain(2);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    let strike = hand(&mut scenario, P1, "Lightning Strike");
    let drain = hand(&mut scenario, P0, "Mana Drain");
    let twincast = hand(&mut scenario, P0, "Twincast");
    let mut runner = scenario.build();
    advance_to_turn(&mut runner, P1);
    tap_mountains(&mut runner, P1, 2);
    runner.cast(strike).target_player(P0).commit();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.cast(drain).target_object(strike).commit();
    runner.cast(twincast).target_object(drain).commit();
    while !matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        pass(&mut runner);
    }
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("the copy targets Lightning Strike too");
    settle(&mut runner);
    advance_to_turn(&mut runner, P0);
    settle(&mut runner);

    let state = runner.state();
    let mana: Vec<_> = state.players[0].mana_pool.units().collect();
    assert_eq!(mana.len(), 2);
    assert!(mana
        .iter()
        .all(|unit| !state.objects.contains_key(&unit.source_id)));
    let loaded = restore(save(state)).expect("the save loads");
    assert_eq!(loaded.players[0].mana_pool.total(), 2);
}

/// The board a paused payment falls back to is a game too.
#[test]
fn a_recovery_board_without_the_record_is_refused() {
    let mut scenario = board_with_rain(3);
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    assert!(!strike_cascades(&mut runner, P0, strike, 0));
    tap_mountains(&mut runner, P0, 1);
    let current = save(&with_recovered_payment_board(runner.state().clone()));
    restore(current.clone()).expect("a current save records that no Treasure made the mana");

    for record in ["mana_source_types", "sources"] {
        let mut old = current.clone();
        let board = &mut old["state"]["payment_transaction"]["recovered"]["state"];
        if record == "sources" {
            forget_sources(board);
        } else {
            board["spells_cast_this_turn_by_player"]["0"][0]
                .as_object_mut()
                .expect("the recovery board has the cast")
                .remove(record)
                .expect("a current save always has the record");
        }
        assert_eq!(
            restore(old).err(),
            Some(PersistedRestoreError::LegacyCastManaSourcesNotRestorable),
            "{record}"
        );
    }
}
