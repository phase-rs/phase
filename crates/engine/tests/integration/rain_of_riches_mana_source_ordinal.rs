//! Rain of Riches: "The first spell you cast each turn that mana from a Treasure was spent
//! to cast has cascade." The mana's source limits both the spell that gains cascade and
//! the spells the ordinal counts.

use engine::ai_support::legal_actions_full;
use engine::database::card_db::CardDatabase;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, FilterProp, TargetFilter, TypedFilter};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, ManaChoice, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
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

fn advance_to_turn(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player)
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("no prompt but priority before the next main phase");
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
