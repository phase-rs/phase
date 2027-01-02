//! Octomancer {3}{G}{U}, Creature — Frog Druid 3/3 (#5975):
//! "Gift an Octopus (You may promise an opponent a gift as you cast this spell.
//! If you do, when it enters, they create an 8/8 blue Octopus creature token.)
//! At the beginning of each end step, create a token that's a copy of target
//! creature token that entered the battlefield this turn."
//!
//! CR 702.174i: "Gift an Octopus" means "The chosen player creates an 8/8 blue
//! Octopus creature token." The offered gift is compared by its serialized
//! value, which is what the client reads.

use std::io::Read;

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::game_object::DisplaySource;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AdditionalCostOrigin, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, PersistedGameState, StackEntryKind, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const OCTOMANCER: &str = "Gift an Octopus (You may promise an opponent a gift as you cast this \
spell. If you do, when it enters, they create an 8/8 blue Octopus creature token.)\n\
At the beginning of each end step, create a token that's a copy of target creature token that \
entered the battlefield this turn.";

const LIBRARY: [&str; 5] = ["Card A", "Card B", "Card C", "Card D", "Card E"];

fn card_db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn pool(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&mana_type| ManaUnit::new(mana_type, ObjectId(0), false, vec![]))
        .collect()
}

/// A main phase of P0's with cards in every library.
fn main_phase(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in 0..players {
        scenario.with_library_top(PlayerId(player), &LIBRARY);
    }
    scenario
}

/// Octomancer in P0's hand with {3}{G}{U} available.
fn octomancer_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Blue,
        ]),
    );
    scenario
        .add_creature_to_hand(P0, "Octomancer", 3, 3)
        .with_subtypes(vec!["Frog", "Druid"])
        .from_oracle_text_with_keywords(&["Gift"], OCTOMANCER)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
            generic: 3,
        })
        .id()
}

/// Octomancer on P0's battlefield since an earlier turn.
fn octomancer_on_battlefield(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Octomancer", 3, 3)
        .with_subtypes(vec!["Frog", "Druid"])
        .from_oracle_text_with_keywords(&["Gift"], OCTOMANCER)
        .id()
}

/// What the cast's gift prompts offered.
#[derive(Default)]
struct CastLog {
    gift_offers: Vec<serde_json::Value>,
    recipient_candidates: Vec<Vec<PlayerId>>,
}

/// Casts `spell` as the priority holder and answers its prompts until it is on
/// the stack. The gift goes to `promise`, or is declined when `None`.
fn cast(
    runner: &mut GameRunner,
    spell: ObjectId,
    promise: Option<PlayerId>,
    targets: &[ObjectId],
) -> CastLog {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is castable");
    let mut log = CastLog::default();
    let mut targets = targets.iter();
    for _ in 0..50 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalCostChoice {
                origin, gift_kind, ..
            } => {
                assert_eq!(*origin, AdditionalCostOrigin::Gift);
                log.gift_offers
                    .push(serde_json::to_value(gift_kind).expect("the gift kind serializes"));
                GameAction::DecideOptionalCost {
                    index: if promise.is_some() { 0 } else { 1 },
                }
            }
            WaitingFor::ChooseGiftRecipient { candidates, .. } => {
                log.recipient_candidates.push(candidates.clone());
                GameAction::ChooseGiftRecipient {
                    opponent: promise.expect("a recipient is asked for only once promised"),
                }
            }
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Object(
                    *targets.next().expect("a declared target for each slot"),
                )],
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } => {
                assert!(targets.next().is_none(), "every declared target was used");
                return log;
            }
            other => panic!("unexpected prompt while casting: {other:?}"),
        };
        runner.act(action).expect("the cast advances");
    }
    panic!("the cast never reached priority");
}

/// One priority pass by the current holder.
fn pass(runner: &mut GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected a priority window, got {:?}",
        runner.state().waiting_for
    );
    runner.act(GameAction::PassPriority).expect("pass priority");
}

/// Every player passes, so the top of the stack resolves.
fn all_pass(runner: &mut GameRunner) {
    assert!(!runner.state().stack.is_empty(), "something to resolve");
    for _ in 0..runner.state().players.len() {
        pass(runner);
    }
}

/// Passes priority, attacking with nothing, until `player`'s `phase`.
fn advance_to(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..80 {
        if runner.state().active_player == player && runner.state().phase == phase {
            return;
        }
        assert!(
            runner.state().stack.is_empty(),
            "nothing triggers on the way: {:?}",
            runner.state().stack
        );
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            runner.declare_attackers(&[]).expect("no attackers");
        } else {
            pass(runner);
        }
    }
    panic!("never reached {player:?}'s {phase:?}");
}

/// The tokens with `subtype` that `player` controls.
fn tokens_of(runner: &GameRunner, player: PlayerId, subtype: &str) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &runner.state().objects[id];
            obj.is_token
                && obj.controller == player
                && obj.card_types.subtypes.iter().any(|s| s == subtype)
        })
        .collect()
}

/// `player`'s only token with `subtype`.
fn only_token_of(runner: &GameRunner, player: PlayerId, subtype: &str) -> ObjectId {
    let tokens = tokens_of(runner, player, subtype);
    let [token] = tokens.as_slice() else {
        panic!("one {subtype} token for {player:?}, got {tokens:?}");
    };
    *token
}

fn token_count(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].is_token)
        .count()
}

/// A creature token owned by its controller, with only `subtype`.
fn assert_creature_token(
    runner: &GameRunner,
    token: ObjectId,
    name: &str,
    subtype: &str,
    size: i32,
    color: ManaColor,
) {
    let obj = &runner.state().objects[&token];
    assert!(obj.is_token);
    assert_eq!(obj.owner, obj.controller, "CR 111.2");
    assert_eq!(obj.name, name);
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(size), Some(size))
    );
    assert_eq!(obj.color, vec![color]);
    assert_eq!(obj.card_types.core_types, vec![CoreType::Creature]);
    assert_eq!(obj.card_types.subtypes, vec![subtype.to_string()]);
}

/// The one Octopus `player` controls, checked against CR 702.174i, with the name CR 111.4 gives it.
fn only_octopus_of(runner: &GameRunner, player: PlayerId) -> ObjectId {
    let octopus = only_token_of(runner, player, "Octopus");
    assert_creature_token(
        runner,
        octopus,
        "Octopus Token",
        "Octopus",
        8,
        ManaColor::Blue,
    );
    assert!(
        !runner.state().objects[&octopus].tapped,
        "the Octopus enters untapped"
    );
    octopus
}

/// The effect and targets of the only stack entry, a trigger from `source`.
fn only_trigger(runner: &GameRunner, source: ObjectId) -> (Effect, Vec<TargetRef>) {
    let entries: Vec<_> = runner.state().stack.iter().collect();
    let [entry] = entries.as_slice() else {
        panic!("one stack entry, got {entries:?}");
    };
    match &entry.kind {
        StackEntryKind::TriggeredAbility {
            source_id, ability, ..
        } if *source_id == source => (ability.effect.clone(), ability.targets.clone()),
        other => panic!("a trigger from {source:?}, got {other:?}"),
    }
}

/// The copy trigger is alone on the stack and targets `token`.
fn assert_copy_trigger_targets(runner: &GameRunner, octomancer: ObjectId, token: ObjectId) {
    let (effect, targets) = only_trigger(runner, octomancer);
    assert!(
        matches!(effect, Effect::CopyTokenOf { .. }),
        "the end step trigger: {effect:?}"
    );
    assert_eq!(targets, vec![TargetRef::Object(token)]);
}

/// P0 is choosing the copy trigger's target from exactly `expected`; picks `pick`.
fn choose_copy_target(runner: &mut GameRunner, expected: &[ObjectId], pick: ObjectId) {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("P0 chooses a target, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    let [slot] = target_slots.as_slice() else {
        panic!("one target slot, got {target_slots:?}");
    };
    let mut legal: Vec<u64> = slot
        .legal_targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => id.0,
            other => panic!("only creature tokens are legal, got {other:?}"),
        })
        .collect();
    legal.sort_unstable();
    let mut expected: Vec<u64> = expected.iter().map(|id| id.0).collect();
    expected.sort_unstable();
    assert_eq!(legal, expected, "exactly this turn's creature tokens");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(pick)),
        })
        .expect("choose the copy source");
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected an empty stack and priority, got {:?} with stack {:?}",
        runner.state().waiting_for,
        runner.state().stack
    );
}

fn assert_offered_an_octopus(log: &CastLog) {
    assert_eq!(
        log.gift_offers,
        vec![serde_json::json!({ "type": "Octopus" })],
        "CR 702.174a: one offer, naming the Octopus"
    );
}

/// P0 casts Octomancer promising `recipient`; it and its entry trigger resolve.
fn cast_promised(runner: &mut GameRunner, octomancer: ObjectId, recipient: PlayerId) -> CastLog {
    let log = cast(runner, octomancer, Some(recipient), &[]);
    assert_offered_an_octopus(&log);
    all_pass(runner);
    assert_eq!(
        runner.state().objects[&octomancer].zone,
        Zone::Battlefield,
        "Octomancer resolved"
    );
    // CR 702.174b: the gift is given by an entry trigger, not by the cast.
    let (effect, _) = only_trigger(runner, octomancer);
    assert!(
        matches!(effect, Effect::GiftDelivery { .. }),
        "the entry trigger: {effect:?}"
    );
    assert_eq!(token_count(runner), 0, "no Octopus before it resolves");
    all_pass(runner);
    assert_settled(runner);
    log
}

/// P0 casts Octomancer promising P1 and the game reaches P0's end step. Returns
/// P1's Octopus, which the copy trigger on the stack targets.
fn promise_p1_until_end_step(runner: &mut GameRunner, octomancer: ObjectId) -> ObjectId {
    let hand = runner.state().players[1].hand.len();
    let library = runner.state().players[1].library.len();
    cast_promised(runner, octomancer, P1);
    let octopus = only_octopus_of(runner, P1);
    assert_eq!(token_count(runner), 1);
    assert_eq!(runner.state().players[1].hand.len(), hand, "no card drawn");
    assert_eq!(runner.state().players[1].library.len(), library);

    advance_to(runner, P0, Phase::End);
    // The engine picks a sole legal target (CR 603.3d) without a prompt.
    assert_copy_trigger_targets(runner, octomancer, octopus);
    octopus
}

/// CR 702.174b/i + CR 707.2 + CR 111.2: the promised opponent gets the Octopus,
/// and Octomancer's controller gets the end step copy of it.
#[test]
fn promised_octopus_enters_for_the_opponent_and_is_copied_at_the_end_step() {
    let mut scenario = main_phase(2);
    let octomancer = octomancer_in_hand(&mut scenario);
    let mut runner = scenario.build();

    let octopus = promise_p1_until_end_step(&mut runner, octomancer);
    all_pass(&mut runner);

    assert_settled(&runner);
    let copy = only_octopus_of(&runner, P0);
    assert_ne!(copy, octopus);
    assert_eq!(only_octopus_of(&runner, P1), octopus);
    assert_eq!(token_count(&runner), 2);
}

/// CR 702.174b: a declined gift triggers nothing on entry, and with no creature
/// token the end step trigger has no legal target (CR 603.3d). On the next turn
/// the same Octomancer's trigger targets a creature token that entered.
#[test]
fn declined_gift_creates_nothing_and_the_end_step_has_no_target() {
    let mut scenario = main_phase(2);
    let octomancer = octomancer_in_hand(&mut scenario);
    let krenko = scenario.add_real_card(P1, "Krenko's Command", Zone::Hand, card_db());
    scenario.add_basic_land(P1, ManaColor::Red);
    scenario.add_basic_land(P1, ManaColor::Red);
    let mut runner = scenario.build();

    let log = cast(&mut runner, octomancer, None, &[]);
    assert_offered_an_octopus(&log);
    assert!(log.recipient_candidates.is_empty(), "no recipient prompt");
    all_pass(&mut runner);
    assert_eq!(
        runner.state().objects[&octomancer].zone,
        Zone::Battlefield,
        "reach guard: Octomancer resolved"
    );
    assert_settled(&runner);

    advance_to(&mut runner, P0, Phase::End);
    assert_settled(&runner);
    assert_eq!(token_count(&runner), 0);

    // Reach guard: the trigger exists and works once it has a legal target.
    advance_to(&mut runner, P1, Phase::PreCombatMain);
    cast(&mut runner, krenko, None, &[]);
    all_pass(&mut runner);
    let goblins = tokens_of(&runner, P1, "Goblin");
    assert_eq!(goblins.len(), 2);
    advance_to(&mut runner, P1, Phase::End);
    choose_copy_target(&mut runner, &goblins, goblins[0]);
    assert_copy_trigger_targets(&runner, octomancer, goblins[0]);
}

/// CR 702.174a: the gift goes to the opponent chosen while casting.
#[test]
fn octopus_goes_to_the_chosen_opponent_with_three_players() {
    let mut scenario = main_phase(3);
    let octomancer = octomancer_in_hand(&mut scenario);
    let mut runner = scenario.build();

    let log = cast_promised(&mut runner, octomancer, P2);
    let [candidates] = log.recipient_candidates.as_slice() else {
        panic!("one recipient choice: {:?}", log.recipient_candidates);
    };
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    assert!(candidates.contains(&P1) && candidates.contains(&P2));

    only_octopus_of(&runner, P2);
    assert_eq!(token_count(&runner), 1, "P0 and P1 get nothing");
}

/// The end step trigger targets any player's creature token that entered this
/// turn: not a noncreature token, a nontoken creature or an older token.
#[test]
fn end_step_targets_only_creature_tokens_that_entered_this_turn() {
    let mut scenario = main_phase(2);
    octomancer_on_battlefield(&mut scenario);
    let old_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, card_db());
    let old_token = scenario
        .add_creature(P1, "Soldier", 1, 1)
        .with_subtypes(vec!["Soldier"])
        .id();
    let krenko = scenario.add_real_card(P0, "Krenko's Command", Zone::Hand, card_db());
    let new_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, card_db());
    let blast = scenario.add_real_card(P0, "Blooming Blast", Zone::Hand, card_db());
    let alarm = scenario.add_real_card(P1, "Raise the Alarm", Zone::Hand, card_db());
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Green,
            ManaType::Green,
        ]),
    );
    scenario.with_mana_pool(P1, pool(&[ManaType::White, ManaType::White]));
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&old_token)
        .unwrap()
        .is_token = true;

    // P1 answers Krenko's Command with Raise the Alarm.
    cast(&mut runner, krenko, None, &[]);
    pass(&mut runner);
    cast(&mut runner, alarm, None, &[]);
    all_pass(&mut runner);
    all_pass(&mut runner);
    cast(&mut runner, new_bears, None, &[]);
    all_pass(&mut runner);
    cast(&mut runner, blast, Some(P1), &[old_bears]);
    all_pass(&mut runner);
    assert_settled(&runner);

    // Reach guards: every kind of permanent the target must leave out is there.
    assert_eq!(runner.state().objects[&new_bears].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&old_token].zone, Zone::Battlefield);
    only_token_of(&runner, P1, "Treasure");
    let goblins = tokens_of(&runner, P0, "Goblin");
    let soldiers: Vec<_> = tokens_of(&runner, P1, "Soldier")
        .into_iter()
        .filter(|&id| id != old_token)
        .collect();
    assert_eq!((goblins.len(), soldiers.len()), (2, 2));

    advance_to(&mut runner, P0, Phase::End);
    let legal = [goblins, soldiers.clone()].concat();
    choose_copy_target(&mut runner, &legal, soldiers[0]);
    all_pass(&mut runner);

    assert_settled(&runner);
    let copy = only_token_of(&runner, P0, "Soldier");
    assert_creature_token(
        &runner,
        copy,
        "Soldier Token",
        "Soldier",
        1,
        ManaColor::White,
    );
}

/// CR 603.2b: "each end step" includes an opponent's, and "this turn" is then
/// that turn, so the Octopuses from P0's turn are no longer legal.
#[test]
fn an_opponents_end_step_sees_only_that_turns_tokens() {
    let mut scenario = main_phase(2);
    let octomancer = octomancer_in_hand(&mut scenario);
    let krenko = scenario.add_real_card(P1, "Krenko's Command", Zone::Hand, card_db());
    scenario.add_basic_land(P1, ManaColor::Red);
    scenario.add_basic_land(P1, ManaColor::Red);
    let mut runner = scenario.build();

    promise_p1_until_end_step(&mut runner, octomancer);
    all_pass(&mut runner);
    assert_settled(&runner);

    advance_to(&mut runner, P1, Phase::PreCombatMain);
    cast(&mut runner, krenko, None, &[]);
    all_pass(&mut runner);
    let goblins = tokens_of(&runner, P1, "Goblin");
    assert_eq!(goblins.len(), 2);

    advance_to(&mut runner, P1, Phase::End);
    only_octopus_of(&runner, P0);
    only_octopus_of(&runner, P1);
    choose_copy_target(&mut runner, &goblins, goblins[0]);
    all_pass(&mut runner);

    assert_settled(&runner);
    let copy = only_token_of(&runner, P0, "Goblin");
    assert_creature_token(&runner, copy, "Goblin Token", "Goblin", 1, ManaColor::Red);
}

/// CR 707.2: a token that is itself a copy is copied as what it copies, and a
/// power/toughness effect on it is not copied.
#[test]
fn the_copy_has_the_tokens_copiable_values_only() {
    let mut scenario = main_phase(2);
    let octomancer = octomancer_on_battlefield(&mut scenario);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, card_db());
    let counterpart = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, card_db());
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, card_db());
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Green,
        ]),
    );
    let mut runner = scenario.build();

    cast(&mut runner, counterpart, None, &[bears]);
    all_pass(&mut runner);
    let source = only_token_of(&runner, P0, "Bear");
    cast(&mut runner, growth, None, &[source]);
    all_pass(&mut runner);

    advance_to(&mut runner, P0, Phase::End);
    assert_copy_trigger_targets(&runner, octomancer, source);
    all_pass(&mut runner);

    assert_settled(&runner);
    assert_creature_token(
        &runner,
        source,
        "Grizzly Bears",
        "Bear",
        5,
        ManaColor::Green,
    );
    let copies: Vec<_> = tokens_of(&runner, P0, "Bear")
        .into_iter()
        .filter(|&id| id != source)
        .collect();
    let [copy] = copies.as_slice() else {
        panic!("one new Bear token, got {copies:?}");
    };
    assert_creature_token(&runner, *copy, "Grizzly Bears", "Bear", 2, ManaColor::Green);
}

/// CR 608.2b: with its only target gone, the trigger doesn't resolve.
#[test]
fn destroying_the_target_in_response_makes_no_copy() {
    let mut scenario = main_phase(2);
    let octomancer = octomancer_in_hand(&mut scenario);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, card_db());
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }
    let mut runner = scenario.build();

    let octopus = promise_p1_until_end_step(&mut runner, octomancer);
    pass(&mut runner);
    cast(&mut runner, murder, None, &[octopus]);
    all_pass(&mut runner);
    // CR 704.5d: the destroyed token ceases to exist.
    assert!(
        !runner.state().objects.contains_key(&octopus),
        "Murder destroyed the Octopus"
    );
    // Reach guard: the copy trigger is still waiting to resolve.
    assert_copy_trigger_targets(&runner, octomancer, octopus);
    all_pass(&mut runner);

    assert_settled(&runner);
    assert_eq!(token_count(&runner), 0, "no copy");
}

/// CR 607.2i + CR 607.5: a gift ability a permanent copies is linked to the copied offer, not to
/// the one Scrapshooter's own spell made. Octomancer ruling, 2024-07-26: "If a card or token
/// enters as a copy of a permanent that's already on the battlefield, the gift isn't promised for
/// that new permanent".
///
/// Mystic Reflection: "Choose target nonlegendary creature. The next time one or more creatures
/// or planeswalkers enter this turn, they enter as copies of the chosen creature."
#[test]
fn a_promised_spell_that_enters_as_a_copy_gives_no_gift() {
    for donor in [None, Some("Octomancer"), Some("Scrapshooter")] {
        let mut scenario = main_phase(2);
        let shooter = scenario.add_real_card(P0, "Scrapshooter", Zone::Hand, card_db());
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, card_db());
        let sword = scenario.add_real_card(P1, "Starforged Sword", Zone::Battlefield, card_db());
        let reflection = donor.map(|name| {
            (
                scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, card_db()),
                scenario.add_real_card(P0, name, Zone::Battlefield, card_db()),
            )
        });
        scenario.with_mana_pool(
            P0,
            pool(&[[ManaType::Blue; 6], [ManaType::Green; 6]].concat()),
        );
        let mut runner = scenario.build();
        if let Some((reflection, target)) = reflection {
            cast(&mut runner, reflection, None, &[target]);
            all_pass(&mut runner);
        }
        let hand = runner.state().players[1].hand.len();

        let log = cast(&mut runner, shooter, Some(P1), &[]);
        assert_eq!(log.gift_offers, vec![serde_json::json!({ "type": "Card" })]);
        all_pass(&mut runner);
        let entered = &runner.state().objects[&shooter];
        assert_eq!(entered.zone, Zone::Battlefield);
        assert_eq!(entered.name, donor.unwrap_or("Scrapshooter"));
        if donor.is_none() {
            let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for else {
                panic!("the promised Scrapshooter's own two triggers");
            };
            let order = (0..triggers.len()).collect();
            runner
                .act(GameAction::OrderTriggers { order })
                .expect("order the triggers");
        }
        while !runner.state().stack.is_empty() {
            all_pass(&mut runner);
        }
        assert_settled(&runner);
        assert_eq!(token_count(&runner), 0, "{donor:?}: no Octopus");
        let drawn = runner.state().players[1].hand.len() - hand;
        assert_eq!(drawn, usize::from(donor.is_none()), "{donor:?}: the gift");
        assert_eq!(
            runner.state().objects[&sword].zone == Zone::Graveyard,
            donor.is_none(),
            "{donor:?}: \"if the gift was promised\""
        );
    }
}

/// CR 616.1f: two Mystic Reflections stop the entry for their order, so the resolution is saved
/// and completed after the entry. The promise stays dropped.
#[test]
fn a_promise_does_not_come_back_after_the_copies_are_ordered() {
    for choice in [0, 1] {
        let mut scenario = main_phase(2);
        let shooter = scenario.add_real_card(P0, "Scrapshooter", Zone::Hand, card_db());
        let sword = scenario.add_real_card(P1, "Starforged Sword", Zone::Battlefield, card_db());
        let reflections: Vec<_> = (0..2)
            .map(|_| {
                (
                    scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, card_db()),
                    scenario.add_real_card(P0, "Scrapshooter", Zone::Battlefield, card_db()),
                )
            })
            .collect();
        scenario.with_mana_pool(
            P0,
            pool(&[[ManaType::Blue; 12], [ManaType::Green; 12]].concat()),
        );
        let mut runner = scenario.build();
        for (reflection, target) in reflections {
            cast(&mut runner, reflection, None, &[target]);
            all_pass(&mut runner);
        }
        let hand = runner.state().players[1].hand.len();

        cast(&mut runner, shooter, Some(P1), &[]);
        all_pass(&mut runner);
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            panic!("the order of the two copies is asked");
        };
        assert_eq!(candidates.len(), 2);
        runner
            .act(GameAction::ChooseReplacement { index: choice })
            .expect("order the copies");
        assert_eq!(runner.state().objects[&shooter].zone, Zone::Battlefield);
        while !runner.state().stack.is_empty() {
            all_pass(&mut runner);
        }
        assert_settled(&runner);
        assert_eq!(runner.state().objects[&sword].zone, Zone::Battlefield);
        assert_eq!(runner.state().players[1].hand.len(), hand);
    }
}

/// CR 111.4 + CR 201.2a: neither Octomancer's gift nor Fisher's Talent names its Octopus, so both are
/// "Octopus Token" and Maelstrom Pulse ("Destroy target nonland permanent and all other permanents with
/// the same name as that permanent.") at either destroys both. P0's end step copy has the same name
/// (CR 707.2) and goes with them.
///
/// Fisher's Talent: "At the beginning of your upkeep, look at the top card of your library. You may reveal
/// it if it's a land card. Create a 1/1 blue Fish creature token if you reveal it this way." Its level 2
/// makes that a Shark, and its level 3 makes the Shark an Octopus.
#[test]
fn maelstrom_pulse_destroys_the_gift_octopus_and_fishers_octopus_together() {
    for at_the_gift in [true, false] {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &LIBRARY);
        let octomancer = octomancer_in_hand(&mut scenario);
        let talent = scenario.add_real_card(P1, "Fisher's Talent", Zone::Battlefield, card_db());
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, card_db());
        let pulse = scenario.add_real_card(P1, "Maelstrom Pulse", Zone::Hand, card_db());
        for color in [ManaColor::Black, ManaColor::Green, ManaColor::Black] {
            scenario.add_basic_land(P1, color);
        }
        for name in ["Forest", "Grizzly Bears", "Grizzly Bears"] {
            scenario.add_real_card(P1, name, Zone::Library, card_db());
        }
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&talent)
            .unwrap()
            .class_level = Some(3);

        let gift = promise_p1_until_end_step(&mut runner, octomancer);
        all_pass(&mut runner);
        assert_settled(&runner);
        let copy = only_octopus_of(&runner, P0);

        advance_to(&mut runner, P1, Phase::Upkeep);
        assert_eq!(runner.state().stack.len(), 1, "Fisher's Talent's trigger");
        all_pass(&mut runner);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == talent
            ),
            "P1 may reveal the land, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("reveal the land");
        assert_settled(&runner);

        // Reach guard: P1 has one Octopus from each producer, and no Fish or Shark.
        let octopuses = tokens_of(&runner, P1, "Octopus");
        assert_eq!(octopuses.len(), 2, "{octopuses:?}");
        assert!(octopuses.contains(&gift));
        let fishers = octopuses.into_iter().find(|&id| id != gift).unwrap();
        assert_eq!(token_count(&runner), 3);
        let name = runner.state().objects[&fishers].name.clone();

        advance_to(&mut runner, P1, Phase::PreCombatMain);
        let target = if at_the_gift { gift } else { fishers };
        cast(&mut runner, pulse, None, &[target]);
        all_pass(&mut runner);
        assert_settled(&runner);

        let left: Vec<_> = [
            ("the gift", gift),
            ("Fisher's", fishers),
            ("the copy", copy),
        ]
        .into_iter()
        .filter(|(_, id)| runner.state().battlefield.contains(id))
        .collect();
        assert!(
            left.is_empty(),
            "Pulse at {} leaves {left:?}; Fisher's Octopus is named {name:?}",
            if at_the_gift { "the gift" } else { "Fisher's" }
        );
        assert_eq!(name, "Octopus Token");
        assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&talent].zone, Zone::Battlefield);
    }
}

/// CR 111.4 + CR 201.2a: the unnamed tokens of a game saved by an older version, which named them by
/// their subtypes alone, take today's names when it is loaded. So Maelstrom Pulse at the gift also
/// destroys the saved Octopus and the Clone that copied it. Names that an effect or a copied card gives stay.
#[test]
fn an_older_saves_unnamed_tokens_share_their_name_with_new_ones() {
    let mut scenario = main_phase(2);
    let octomancer = octomancer_in_hand(&mut scenario);
    let pulse = scenario.add_real_card(P0, "Maelstrom Pulse", Zone::Hand, card_db());
    // Automatic payment taps lands in this order, which leaves the last three for the Pulse.
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    for color in [ManaColor::Black, ManaColor::Green, ManaColor::Black] {
        scenario.add_basic_land(P0, color);
    }
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, card_db());
    let mut creature = |name: &str, subtypes: Vec<&str>| {
        scenario
            .add_creature(P1, name, 2, 2)
            .with_subtypes(subtypes)
            .id()
    };
    let octopus = creature("Octopus", vec!["Octopus"]);
    let army = creature("Goblin Army", vec!["Army", "Goblin"]);
    let walker = creature("Walker", vec!["Zombie"]);
    let card = creature("Octopus", vec!["Octopus"]);
    let copied = scenario.add_real_card(P1, "Assembly-Worker", Zone::Battlefield, card_db());
    let mut runner = scenario.build();
    for token in [octopus, army, walker, copied] {
        let object = runner.state_mut().objects.get_mut(&token).unwrap();
        object.is_token = true;
        if token != copied {
            object.display_source = DisplaySource::Token;
        }
    }
    cast(&mut runner, clone, None, &[]);
    all_pass(&mut runner);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("Clone copies");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(octopus)),
        })
        .expect("Clone copies the Octopus");
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&clone].name, "Octopus");

    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let loaded = serde_json::from_value::<PersistedGameState>(saved)
        .unwrap()
        .into_game_state()
        .expect("the save loads");

    for (id, name) in [
        (octopus, "Octopus Token"),
        (army, "Goblin Army Token"),
        (walker, "Walker"),
        (copied, "Assembly-Worker"),
        (card, "Octopus"),
    ] {
        let object = &loaded.objects[&id];
        assert_eq!((&*object.name, &*object.base_name), (name, name));
    }

    let mut runner = GameRunner::from_state(loaded);
    cast(&mut runner, octomancer, Some(P1), &[]);
    all_pass(&mut runner);
    all_pass(&mut runner);
    let gift = tokens_of(&runner, P1, "Octopus")
        .into_iter()
        .find(|&id| id != octopus)
        .expect("the gift");
    cast(&mut runner, pulse, None, &[gift]);
    all_pass(&mut runner);
    assert_settled(&runner);
    let battlefield = &runner.state().battlefield;
    assert!(!battlefield.contains(&gift));
    assert!(!battlefield.contains(&octopus));
    assert!(!battlefield.contains(&clone));
    for id in [army, walker, copied, card] {
        assert!(battlefield.contains(&id));
    }
}

/// A save written by the released v0.154.0 engine, loaded the way the game loads it. How the files were produced is
/// recorded in `goblin_assault_v0_154.provenance`; never regenerate them.
fn released_save(save: &[u8]) -> GameRunner {
    let mut json = String::new();
    flate2::read::GzDecoder::new(save)
        .read_to_string(&mut json)
        .expect("the save inflates");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("the released save reads")
        .into_game_state()
        .expect("the released save loads");
    GameRunner::from_state(state)
}

fn decline_jinnie(runner: &mut GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "Jinnie Fay asks, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("decline Jinnie Fay");
}

/// Casts P0's Maelstrom Pulse at `target` and checks that no Goblin is left.
fn pulse_leaves_no_goblin(runner: &mut GameRunner, target: ObjectId) {
    let pulse = runner.state().players[0]
        .hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Maelstrom Pulse")
        .expect("Maelstrom Pulse is in hand");
    cast(runner, pulse, None, &[target]);
    all_pass(runner);
    assert_settled(runner);
    let left: Vec<_> = tokens_of(runner, P0, "Goblin")
        .into_iter()
        .map(|id| runner.state().objects[&id].name.clone())
        .collect();
    assert!(left.is_empty(), "Maelstrom Pulse leaves {left:?}");
}

/// CR 111.4 + CR 201.2a: Goblin Assault's Goblin was being created when v0.154.0 saved the game, so the
/// save holds its name without the word "Token". It enters with the name of the next one, and
/// Maelstrom Pulse destroys both.
#[test]
fn a_goblin_paused_in_a_released_save_shares_its_name_with_the_next_one() {
    let mut runner = released_save(include_bytes!(
        "../fixtures/goblin_assault_v0_154_paused_goblin.json.gz"
    ));
    decline_jinnie(&mut runner);
    let first = only_token_of(&runner, P0, "Goblin");
    assert_eq!(runner.state().objects[&first].name, "Goblin Token");

    for _ in 0..80 {
        match &runner.state().waiting_for {
            WaitingFor::ReplacementChoice { .. } => break,
            WaitingFor::DeclareAttackers { .. } => runner
                .declare_attackers(&[(first, AttackTarget::Player(P1))])
                .map(drop)
                .expect("the Goblin attacks"),
            _ => pass(&mut runner),
        }
    }
    decline_jinnie(&mut runner);
    assert_eq!(tokens_of(&runner, P0, "Goblin").len(), 2);

    advance_to(&mut runner, P0, Phase::PreCombatMain);
    pulse_leaves_no_goblin(&mut runner, first);
}

/// CR 707.2: the same for a copy of that Goblin that Cackling Counterpart was creating.
#[test]
fn a_token_copy_paused_in_a_released_save_shares_its_name_with_the_copied_token() {
    let mut runner = released_save(include_bytes!(
        "../fixtures/goblin_assault_v0_154_paused_copy.json.gz"
    ));
    decline_jinnie(&mut runner);
    let goblins = tokens_of(&runner, P0, "Goblin");
    assert_eq!(goblins.len(), 2, "the Goblin and its copy");
    for &goblin in &goblins {
        assert_eq!(runner.state().objects[&goblin].name, "Goblin Token");
    }
    pulse_leaves_no_goblin(&mut runner, goblins[0]);
}

/// CR 616.1c + CR 707.2: the same for a Clone that had chosen that Goblin and, with Rhythm of the
/// Wild, was waiting for its riot choice before it entered.
#[test]
fn a_clone_paused_in_a_released_save_shares_its_name_with_the_copied_token() {
    let mut runner = released_save(include_bytes!(
        "../fixtures/goblin_assault_v0_154_paused_clone.json.gz"
    ));
    let goblin = only_token_of(&runner, P0, "Goblin");
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("riot is answered");
    assert_settled(&runner);
    let goblins: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| object.card_types.subtypes.iter().any(|s| s == "Goblin"))
        .collect();
    assert_eq!(goblins.len(), 2, "the Goblin and the Clone");
    for object in &goblins {
        assert_eq!(object.name, "Goblin Token");
    }
    let clone = goblins.iter().find(|object| !object.is_token).unwrap().id;
    pulse_leaves_no_goblin(&mut runner, goblin);
    assert!(!runner.state().battlefield.contains(&clone));
}

/// CR 707.2: a token that copies a card has the card's name, without the word "Token", even when that name
/// is also its subtype. Doubling Season's second token is the same copy.
#[test]
fn a_copy_of_a_card_named_like_its_subtype_keeps_the_cards_name() {
    let mut scenario = main_phase(2);
    let kiki = scenario.add_real_card(
        P0,
        "Kiki-Jiki, Mirror Breaker",
        Zone::Battlefield,
        card_db(),
    );
    let worker = scenario.add_real_card(P0, "Assembly-Worker", Zone::Battlefield, card_db());
    scenario.add_real_card(P0, "Doubling Season", Zone::Battlefield, card_db());
    let mut runner = scenario.build();

    runner.activate(kiki, 0).target_object(worker).resolve();

    assert_settled(&runner);
    let copies = tokens_of(&runner, P0, "Assembly-Worker");
    assert_eq!(copies.len(), 2, "Doubling Season doubles the copy");
    for copy in copies {
        assert_eq!(runner.state().objects[&copy].name, "Assembly-Worker");
    }
}
