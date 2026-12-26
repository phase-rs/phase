//! "Discard that many cards" with no earlier instruction reads the trigger
//! event's amount (CR 608.2c): Dreamstealer, Needle Specter, Jagged Poppet and
//! Marina Vendrell's Grimoire. The discard used to read an absent earlier
//! result and discarded nothing.
//!
//! Horrid Shadowspinner and Ancient Excavation are the neighbours that must
//! keep reading the draw before the discard.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

// Verbatim MTGJSON Oracle text.
const DREAMSTEALER: &str = "Menace\nWhenever this creature deals combat damage to a player, that player discards that many cards.\nEternalize {4}{B}{B} ({4}{B}{B}, Exile this card from your graveyard: Create a token that's a copy of it, except it's a 4/4 black Zombie Human Wizard with no mana cost. Eternalize only as a sorcery.)";
const NEEDLE_SPECTER: &str = "Flying\nWither (This deals damage to creatures in the form of -1/-1 counters.)\nWhenever this creature deals combat damage to a player, that player discards that many cards.";
const JAGGED_POPPET: &str = "Whenever this creature is dealt damage, discard that many cards.\nHellbent — Whenever this creature deals combat damage to a player, if you have no cards in hand, that player discards cards equal to the damage.";
const MARINAS_GRIMOIRE: &str = "When Marina Vendrell's Grimoire enters, if you cast it, draw five cards.\nYou have no maximum hand size and don't lose the game for having 0 or less life.\nWhenever you gain life, draw that many cards.\nWhenever you lose life, discard that many cards. Then if you have no cards in hand, you lose the game.";
const HORRID_SHADOWSPINNER: &str = "Lifelink\nWhenever this creature attacks, you may draw cards equal to its power. If you do, discard that many cards.";
const ANCIENT_EXCAVATION: &str = "Draw cards equal to the number of cards in your hand, then discard a card for each card drawn this way.\nBasic landcycling {2} ({2}, Discard this card: Search your library for a basic land card, reveal it, put it into your hand, then shuffle.)";
const STINKWEED_IMP: &str = "Flying\nWhenever this creature deals combat damage to a creature, destroy that creature.\nDredge 5 (If you would draw a card, you may mill five cards instead. If you do, return this card from your graveyard to your hand.)";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

fn main_phase(mut scenario: GameScenario) -> GameScenario {
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn stock_hand(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for i in 0..count {
        scenario.add_card_to_hand(player, &format!("Hand Card {i}"));
    }
}

fn stock_library(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for i in 0..count {
        scenario.add_card_to_library_top(player, &format!("Library Card {i}"));
    }
}

fn add_instant(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .id()
}

fn zone_len(runner: &GameRunner, player: PlayerId, zone: Zone) -> usize {
    let player = &runner.state().players[usize::from(player.0)];
    match zone {
        Zone::Hand => player.hand.len(),
        Zone::Graveyard => player.graveyard.len(),
        Zone::Library => player.library.len(),
        other => panic!("{other:?} is not a zone these tests count"),
    }
}

/// Cast Giant Growth on `creature` and resolve it.
fn grow(runner: &mut GameRunner, growth: ObjectId, creature: ObjectId) {
    runner.cast(growth).target_object(creature).resolve();
}

/// Attack unblocked and stop at the first prompt, or after combat damage.
fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, PlayerId)]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attacks
        .iter()
        .map(|&(attacker, player)| (attacker, AttackTarget::Player(player)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("the attack is legal");
    runner.combat_damage();
}

/// The live discard prompt: who discards, how many, for which source.
fn discard_prompt(runner: &GameRunner) -> (PlayerId, usize, ObjectId) {
    match &runner.state().waiting_for {
        WaitingFor::DiscardChoice {
            player,
            count,
            source_id,
            ..
        } => (*player, *count, *source_id),
        other => panic!("expected a discard prompt, got {other:?}"),
    }
}

/// CR 701.9b: the prompted player discards the first cards offered; then the
/// stack resolves up to the next prompt.
fn answer_discard(runner: &mut GameRunner) {
    let WaitingFor::DiscardChoice { count, cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected a discard prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::SelectCards {
            cards: cards.into_iter().take(count).collect(),
        })
        .expect("the discard selection is legal");
    runner.advance_until_stack_empty();
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack is empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Dreamstealer deals 4, so P1 discards 4.
#[test]
fn dreamstealer_discards_the_combat_damage_dealt() {
    let mut scenario = main_phase(GameScenario::new());
    let dreamstealer = scenario
        .add_creature_from_oracle(P0, "Dreamstealer", 1, 2, DREAMSTEALER)
        .id();
    let growth = add_instant(&mut scenario, "Giant Growth", GIANT_GROWTH);
    stock_hand(&mut scenario, P0, 2);
    stock_hand(&mut scenario, P1, 6);
    let mut runner = scenario.build();

    grow(&mut runner, growth, dreamstealer);
    attack(&mut runner, &[(dreamstealer, P1)]);

    assert_eq!(runner.life(P1), 16, "Dreamstealer dealt 4");
    assert_eq!(discard_prompt(&runner), (P1, 4, dreamstealer));
    answer_discard(&mut runner);
    assert_eq!(zone_len(&runner, P1, Zone::Hand), 2);
    assert_eq!(zone_len(&runner, P1, Zone::Graveyard), 4);
    assert_eq!(zone_len(&runner, P0, Zone::Hand), 2, "P0 discards nothing");
    assert_settled(&runner);
}

/// With fewer cards than the damage the whole hand goes, without a prompt.
#[test]
fn dreamstealer_empties_a_hand_smaller_than_the_damage() {
    let mut scenario = main_phase(GameScenario::new());
    let dreamstealer = scenario
        .add_creature_from_oracle(P0, "Dreamstealer", 1, 2, DREAMSTEALER)
        .id();
    let growth = add_instant(&mut scenario, "Giant Growth", GIANT_GROWTH);
    stock_hand(&mut scenario, P1, 2);
    let mut runner = scenario.build();

    grow(&mut runner, growth, dreamstealer);
    attack(&mut runner, &[(dreamstealer, P1)]);

    assert_eq!(runner.life(P1), 16, "Dreamstealer dealt 4");
    assert_eq!(zone_len(&runner, P1, Zone::Hand), 0);
    assert_eq!(zone_len(&runner, P1, Zone::Graveyard), 2);
    assert_settled(&runner);
}

/// CR 510.2 + CR 603.2c: two Dreamstealers deal damage at once; each
/// trigger reads its own damage.
#[test]
fn two_dreamstealers_each_discard_their_own_damage() {
    let mut scenario = main_phase(GameScenario::new());
    let grown = scenario
        .add_creature_from_oracle(P0, "Dreamstealer", 1, 2, DREAMSTEALER)
        .id();
    let plain = scenario
        .add_creature_from_oracle(P0, "Dreamstealer", 1, 2, DREAMSTEALER)
        .id();
    let growth = add_instant(&mut scenario, "Giant Growth", GIANT_GROWTH);
    stock_hand(&mut scenario, P1, 7);
    let mut runner = scenario.build();

    grow(&mut runner, growth, grown);
    attack(&mut runner, &[(grown, P1), (plain, P1)]);

    assert_eq!(runner.life(P1), 15, "4 and 1 damage");
    let first = discard_prompt(&runner);
    answer_discard(&mut runner);
    let second = discard_prompt(&runner);
    answer_discard(&mut runner);
    let mut prompts = [first, second];
    prompts.sort_by_key(|&(_, count, _)| count);
    assert_eq!(prompts, [(P1, 1, plain), (P1, 4, grown)]);
    assert_eq!(zone_len(&runner, P1, Zone::Hand), 2);
    assert_eq!(zone_len(&runner, P1, Zone::Graveyard), 5);
    assert_settled(&runner);
}

/// Two damaged players each discard the damage dealt to them.
#[test]
fn dreamstealers_on_different_players_discard_separately() {
    let mut scenario = main_phase(GameScenario::new_n_player(3, 42));
    let grown = scenario
        .add_creature_from_oracle(P0, "Dreamstealer", 1, 2, DREAMSTEALER)
        .id();
    let plain = scenario
        .add_creature_from_oracle(P0, "Dreamstealer", 1, 2, DREAMSTEALER)
        .id();
    let growth = add_instant(&mut scenario, "Giant Growth", GIANT_GROWTH);
    stock_hand(&mut scenario, P1, 6);
    stock_hand(&mut scenario, P2, 6);
    let mut runner = scenario.build();

    grow(&mut runner, growth, grown);
    attack(&mut runner, &[(grown, P1), (plain, P2)]);

    assert_eq!((runner.life(P1), runner.life(P2)), (16, 19));
    let first = discard_prompt(&runner);
    answer_discard(&mut runner);
    let second = discard_prompt(&runner);
    answer_discard(&mut runner);
    let mut prompts = [first, second];
    prompts.sort_by_key(|&(_, count, _)| count);
    assert_eq!(prompts, [(P2, 1, plain), (P1, 4, grown)]);
    assert_eq!(zone_len(&runner, P1, Zone::Hand), 2);
    assert_eq!(zone_len(&runner, P1, Zone::Graveyard), 4);
    assert_eq!(zone_len(&runner, P2, Zone::Hand), 5);
    assert_eq!(zone_len(&runner, P2, Zone::Graveyard), 1);
    assert_settled(&runner);
}

/// Needle Specter, the same trigger on another card.
#[test]
fn needle_specter_discards_the_combat_damage_dealt() {
    let mut scenario = main_phase(GameScenario::new());
    let specter = scenario
        .add_creature_from_oracle(P0, "Needle Specter", 1, 1, NEEDLE_SPECTER)
        .id();
    let growth = add_instant(&mut scenario, "Giant Growth", GIANT_GROWTH);
    stock_hand(&mut scenario, P1, 5);
    let mut runner = scenario.build();

    grow(&mut runner, growth, specter);
    attack(&mut runner, &[(specter, P1)]);

    assert_eq!(runner.life(P1), 16, "Needle Specter dealt 4");
    assert_eq!(discard_prompt(&runner), (P1, 4, specter));
    answer_discard(&mut runner);
    assert_eq!(zone_len(&runner, P1, Zone::Hand), 1);
    assert_eq!(zone_len(&runner, P1, Zone::Graveyard), 4);
    assert_settled(&runner);
}

/// Jagged Poppet's controller discards the damage dealt to it.
#[test]
fn jagged_poppet_discards_the_damage_it_is_dealt() {
    let mut scenario = main_phase(GameScenario::new());
    let poppet = scenario
        .add_creature_from_oracle(P0, "Jagged Poppet", 3, 4, JAGGED_POPPET)
        .id();
    let bolt = add_instant(&mut scenario, "Lightning Bolt", LIGHTNING_BOLT);
    stock_hand(&mut scenario, P0, 5);
    let mut runner = scenario.build();

    runner.cast(bolt).target_object(poppet).commit();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&poppet].damage_marked(Reader::Outside),
        3
    );
    assert_eq!(discard_prompt(&runner), (P0, 3, poppet));
    answer_discard(&mut runner);
    assert_eq!(zone_len(&runner, P0, Zone::Hand), 2);
    assert_eq!(zone_len(&runner, P0, Zone::Graveyard), 4, "3 and the Bolt");
    assert_eq!(runner.state().objects[&poppet].zone, Zone::Battlefield);
    assert_settled(&runner);
}

/// P0 controls Marina Vendrell's Grimoire and bolts themself with `hand` other
/// cards in hand. CR 120.3a: the 3 damage is a loss of 3 life.
fn bolt_self_under_marinas_grimoire(hand: usize) -> (GameRunner, ObjectId) {
    let mut scenario = main_phase(GameScenario::new());
    let grimoire = scenario
        .add_artifact_from_oracle(P0, "Marina Vendrell's Grimoire", MARINAS_GRIMOIRE)
        .id();
    let bolt = add_instant(&mut scenario, "Lightning Bolt", LIGHTNING_BOLT);
    stock_hand(&mut scenario, P0, hand);
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(P0).commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), 17, "the Bolt cost P0 3 life");
    (runner, grimoire)
}

/// P0 discards the life lost and keeps playing with cards left.
#[test]
fn marinas_grimoire_discards_the_life_lost() {
    let (mut runner, grimoire) = bolt_self_under_marinas_grimoire(5);

    assert_eq!(discard_prompt(&runner), (P0, 3, grimoire));
    answer_discard(&mut runner);
    assert_eq!(zone_len(&runner, P0, Zone::Hand), 2);
    assert_eq!(zone_len(&runner, P0, Zone::Graveyard), 4, "3 and the Bolt");
    assert_settled(&runner);
}

/// Losing exactly the hand size discards the whole hand, without a prompt.
/// The "you lose the game" clause that follows is not asserted either way: the
/// "don't lose the game for having 0 or less life" static wrongly blocks it.
#[test]
fn marinas_grimoire_discards_the_whole_hand() {
    let (runner, _) = bolt_self_under_marinas_grimoire(3);

    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::DiscardChoice { .. }),
        "a forced discard has no prompt"
    );
    assert_eq!(zone_len(&runner, P0, Zone::Hand), 0);
    assert_eq!(zone_len(&runner, P0, Zone::Graveyard), 4, "3 and the Bolt");
}

/// An earlier draw still supplies "that many"; the attack event would give 1.
#[test]
fn horrid_shadowspinner_discards_as_many_as_it_drew() {
    let mut scenario = main_phase(GameScenario::new());
    let shadowspinner = scenario
        .add_creature_from_oracle(P0, "Horrid Shadowspinner", 2, 3, HORRID_SHADOWSPINNER)
        .id();
    stock_hand(&mut scenario, P0, 3);
    stock_library(&mut scenario, P0, 5);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(shadowspinner, AttackTarget::Player(P1))])
        .expect("the attack is legal");
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "expected the optional draw, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the draw is legal");

    assert_eq!(zone_len(&runner, P0, Zone::Library), 3, "P0 drew 2");
    assert_eq!(discard_prompt(&runner), (P0, 2, shadowspinner));
    answer_discard(&mut runner);
    assert_eq!(zone_len(&runner, P0, Zone::Hand), 3);
    assert_eq!(zone_len(&runner, P0, Zone::Graveyard), 2);
    assert_settled(&runner);
}

/// Ancient Excavation counts the cards really drawn. One of its three draws
/// is replaced by dredge (CR 702.52a), so P0 discards two.
#[test]
fn ancient_excavation_counts_only_the_cards_drawn_past_a_dredge() {
    let mut scenario = main_phase(GameScenario::new());
    let excavation = scenario
        .add_spell_to_hand_from_oracle(P0, "Ancient Excavation", false, ANCIENT_EXCAVATION)
        .id();
    stock_hand(&mut scenario, P0, 3);
    stock_library(&mut scenario, P0, 10);
    let imp = scenario
        .add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
        .from_oracle_text(STINKWEED_IMP)
        .id();
    let mut runner = scenario.build();

    runner.cast(excavation).commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ),
        "expected the dredge choice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("dredging is legal");

    assert_eq!(discard_prompt(&runner), (P0, 2, excavation));
    assert_eq!(runner.state().objects[&imp].zone, Zone::Hand);
    assert_eq!(
        zone_len(&runner, P0, Zone::Library),
        3,
        "5 milled and 2 drawn"
    );
    assert_eq!(zone_len(&runner, P0, Zone::Hand), 6);
    answer_discard(&mut runner);
    assert_eq!(zone_len(&runner, P0, Zone::Hand), 4);
    assert_eq!(
        zone_len(&runner, P0, Zone::Graveyard),
        8,
        "5 milled, 2 discarded and Ancient Excavation"
    );
    assert_settled(&runner);
}
