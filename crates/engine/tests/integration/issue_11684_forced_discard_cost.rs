//! Issue #11684: a hand-discard cost with no choice left is paid without a prompt.
//!
//! CR 701.9b: the payer chooses which card to discard. CR 404.3: two or more
//! cards put into a graveyard together are arranged by their owner. So a cost
//! that discards exactly one card, when that card is the only one eligible,
//! leaves nothing to choose or arrange, and the engine pays it directly.
//!
//! CR 400.2 + CR 402.3: the hand is hidden but its size is public, and whether a
//! prompt appears is visible to every player. The cost is therefore forced only
//! when the eligible card is the whole discardable hand. A filtered cost
//! ("discard a creature card") with one matching card among other cards still
//! prompts, so the prompt never reveals how many hidden cards match.
//!
//! Every forced route is the prompt's own answer handler fed the only card, so
//! the discard events are the ones the prompted route emits.
//!
//! CR 601.2g + CR 107.1c: a spell's additional cost is paid before the spell's
//! mana abilities, so a forced discard there stays a prompt while the payer
//! controls an activatable reveal-then-mana ability (Metalworker), which could
//! still reveal the card for mana. Mana abilities that spend a hand card (Skirge
//! Familiar) or read none (Ashnod's Altar) leave it forced: spending the lone
//! card would leave the discard unpayable, and moving it changes nothing the
//! others observe. Answering the prompt on a reader board is a known gap, since
//! the engine pays a chosen discard before the mana-ability window.
//!
//! Cards (verbatim Oracle text): Lion's Eye Diamond, Skirge Familiar, Rummaging
//! Goblin, Kris Mage, Lotleth Troll, Glint-Horn Buccaneer, Thrill of
//! Possibility, Kaervek's Spite, Dralnu's Pet, Gathan Raiders, Unexpected
//! Windfall, Metalworker and Ashnod's Altar.

use engine::ai_support::legal_actions;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    ActionResult, CastPaymentMode, ManaChoice, PayCostKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::TargetRef;

const LIONS_EYE_DIAMOND: &str = "Discard your hand, Sacrifice this artifact: Add three mana of any one color. Activate only as an instant.";
const SKIRGE_FAMILIAR: &str = "Flying\nDiscard a card: Add {B}.";
const RUMMAGING_GOBLIN: &str = "{T}, Discard a card: Draw a card.";
const KRIS_MAGE: &str = "{R}, {T}, Discard a card: This creature deals 1 damage to any target.";
const LOTLETH_TROLL: &str = "Trample\nDiscard a creature card: Put a +1/+1 counter on this creature.\n{B}: Regenerate this creature.";
const GLINT_HORN_BUCCANEER: &str = "Haste\nWhenever you discard a card, this creature deals 1 damage to each opponent.\n{1}{R}, Discard a card: Draw a card. Activate only if this creature is attacking.";
const THRILL_OF_POSSIBILITY: &str =
    "As an additional cost to cast this spell, discard a card.\nDraw two cards.";
const KAERVEKS_SPITE: &str = "As an additional cost to cast this spell, sacrifice all permanents you control and discard your hand.\nTarget player loses 5 life.";
const DRALNUS_PET: &str = "Kicker—{2}{B}, Discard a creature card. (You may pay {2}{B} and discard a creature card in addition to any other costs as you cast this spell.)\nIf this creature was kicked, it enters with flying and with X +1/+1 counters on it, where X is the discarded card's mana value.";
const UNEXPECTED_WINDFALL: &str = "As an additional cost to cast this spell, discard a card.\nDraw two cards and create two Treasure tokens. (They're artifacts with \"{T}, Sacrifice this token: Add one mana of any color.\")";
const METALWORKER: &str = "{T}: Reveal any number of artifact cards in your hand. Add {C}{C} for each card revealed this way.";
const ASHNODS_ALTAR: &str = "Sacrifice a creature: Add {C}{C}.";
const GATHAN_RAIDERS: &str = "Hellbent — This creature gets +2/+2 as long as you have no cards in hand.\nMorph—Discard a card. (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn pool(scenario: &mut GameScenario, mana: ManaType, count: usize) {
    scenario.with_mana_pool(
        P0,
        (0..count)
            .map(|_| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn activate(runner: &mut GameRunner, source: ObjectId) -> ActionResult {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the ability activates")
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is cast");
}

fn target_p1(runner: &mut GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the target is chosen first, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 is a legal target");
}

fn select(runner: &mut GameRunner, cards: Vec<ObjectId>) -> ActionResult {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("the selection pays the cost")
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn hand(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .collect()
}

fn pool_of(runner: &GameRunner, mana: ManaType) -> usize {
    runner.state().players[P0.0 as usize]
        .mana_pool
        .count_color(mana)
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

#[track_caller]
fn assert_no_prompt(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "a forced discard surfaces no prompt, got {:?}",
        runner.state().waiting_for
    );
}

/// The open discard prompt's `(count, min_count, choices)`.
#[track_caller]
fn discard_prompt(runner: &GameRunner) -> (usize, usize, Vec<ObjectId>) {
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Discard,
        choices,
        count,
        min_count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a discard prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    (*count, *min_count, choices.clone())
}

fn top_of_stack_source(runner: &GameRunner) -> Option<ObjectId> {
    runner.state().stack.back().map(|entry| entry.source_id)
}

// ---------------------------------------------------------------------------
// Mana abilities (CR 605.3b)
// ---------------------------------------------------------------------------

/// CR 701.9b + CR 404.3 + CR 605.3b: "discard your hand" with one card in hand
/// has nothing to choose or arrange, so Lion's Eye Diamond goes straight to its
/// color choice.
#[test]
fn lions_eye_diamond_with_one_card_goes_straight_to_the_color_choice() {
    let mut scenario = main_phase();
    let card = scenario.add_card_to_hand(P0, "Only Card");
    let diamond = scenario
        .add_artifact_from_oracle(P0, "Lion's Eye Diamond", LIONS_EYE_DIAMOND)
        .id();
    let mut runner = scenario.build();

    activate(&mut runner, diamond);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { player: P0, .. }
        ),
        "the color choice follows the forced discard, got {:?}",
        runner.state().waiting_for
    );
    assert!(hand(&runner).is_empty());
    assert_eq!(zone(&runner, card), Zone::Graveyard);
    assert_eq!(zone(&runner, diamond), Zone::Graveyard);

    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        })
        .expect("Diamond adds three mana of the chosen color");
    assert!(runner.state().stack.is_empty());
    assert_eq!(pool_of(&runner, ManaType::Green), 3);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn skirge_board(hand_cards: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let familiar = scenario
        .add_creature(P0, "Skirge Familiar", 3, 2)
        .from_oracle_text_with_keywords(&["Flying"], SKIRGE_FAMILIAR)
        .id();
    let cards = hand_cards
        .iter()
        .map(|name| scenario.add_card_to_hand(P0, name))
        .collect();
    (scenario.build(), familiar, cards)
}

/// CR 701.9b + CR 605.3b: Skirge Familiar with one card in hand adds {B}
/// without a prompt.
#[test]
fn skirge_familiar_with_one_card_adds_black_without_a_prompt() {
    let (mut runner, familiar, cards) = skirge_board(&["Only Card"]);

    activate(&mut runner, familiar);
    assert_no_prompt(&runner);
    assert_eq!(zone(&runner, cards[0]), Zone::Graveyard);
    assert_eq!(pool_of(&runner, ManaType::Black), 1);
}

/// CR 701.9b: with two cards the Familiar's discard is a real choice.
#[test]
fn skirge_familiar_with_two_cards_offers_the_choice() {
    let (mut runner, familiar, cards) = skirge_board(&["Card A", "Card B"]);

    activate(&mut runner, familiar);
    assert_eq!(discard_prompt(&runner), (1, 0, cards.clone()));
    select(&mut runner, vec![cards[1]]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(zone(&runner, cards[1]), Zone::Graveyard);
    assert_eq!(zone(&runner, cards[0]), Zone::Hand);
    assert_eq!(pool_of(&runner, ManaType::Black), 1);
}

// ---------------------------------------------------------------------------
// Activated abilities (CR 602.2b + CR 601.2h)
// ---------------------------------------------------------------------------

struct GoblinBoard {
    runner: GameRunner,
    goblin: ObjectId,
    cards: Vec<ObjectId>,
    drawn: ObjectId,
}

fn goblin_board(hand_cards: &[&str]) -> GoblinBoard {
    let mut scenario = main_phase();
    let goblin = scenario
        .add_creature_from_oracle(P0, "Rummaging Goblin", 1, 1, RUMMAGING_GOBLIN)
        .id();
    let cards = hand_cards
        .iter()
        .map(|name| scenario.add_card_to_hand(P0, name))
        .collect();
    let drawn = scenario.add_card_to_library_top(P0, "Library Card");
    GoblinBoard {
        runner: scenario.build(),
        goblin,
        cards,
        drawn,
    }
}

/// CR 602.2b + CR 601.2h: Rummaging Goblin with one card in hand puts its
/// ability on the stack without a prompt, and the ability draws on resolution.
#[test]
fn rummaging_goblin_with_one_card_activates_without_a_prompt() {
    let GoblinBoard {
        mut runner,
        goblin,
        cards,
        drawn,
    } = goblin_board(&["Only Card"]);

    activate(&mut runner, goblin);
    assert_no_prompt(&runner);
    assert_eq!(top_of_stack_source(&runner), Some(goblin));
    assert_eq!(zone(&runner, cards[0]), Zone::Graveyard);
    assert!(runner.state().objects[&goblin].tapped);

    runner.advance_until_stack_empty();
    assert_eq!(hand(&runner), vec![drawn]);
}

/// CR 701.9b: with two cards the Goblin's discard is a real choice.
#[test]
fn rummaging_goblin_with_two_cards_offers_the_choice() {
    let GoblinBoard {
        mut runner,
        goblin,
        cards,
        ..
    } = goblin_board(&["Card A", "Card B"]);

    activate(&mut runner, goblin);
    assert_eq!(discard_prompt(&runner), (1, 0, cards.clone()));
    select(&mut runner, vec![cards[1]]);
    assert_eq!(top_of_stack_source(&runner), Some(goblin));
    assert_eq!(zone(&runner, cards[1]), Zone::Graveyard);
    assert_eq!(zone(&runner, cards[0]), Zone::Hand);
}

/// CR 601.2c + CR 601.2h via CR 602.2b: Kris Mage's target is chosen first,
/// then its single-card discard is paid without a prompt.
#[test]
fn kris_mage_with_one_card_pays_after_its_target_without_a_prompt() {
    let mut scenario = main_phase();
    let mage = scenario
        .add_creature_from_oracle(P0, "Kris Mage", 1, 1, KRIS_MAGE)
        .id();
    let card = scenario.add_card_to_hand(P0, "Only Card");
    pool(&mut scenario, ManaType::Red, 1);
    let mut runner = scenario.build();
    let life_before = runner.life(P1);

    activate(&mut runner, mage);
    target_p1(&mut runner);
    assert_no_prompt(&runner);
    assert_eq!(top_of_stack_source(&runner), Some(mage));
    assert_eq!(zone(&runner, card), Zone::Graveyard);

    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), life_before - 1);
}

struct TrollBoard {
    runner: GameRunner,
    troll: ObjectId,
    creature: ObjectId,
    land: Option<ObjectId>,
}

fn troll_board(with_land: bool) -> TrollBoard {
    let mut scenario = main_phase();
    let troll = scenario
        .add_creature(P0, "Lotleth Troll", 2, 1)
        .from_oracle_text_with_keywords(&["Trample"], LOTLETH_TROLL)
        .id();
    let creature = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let land = with_land.then(|| scenario.add_land_to_hand(P0, "Forest").id());
    TrollBoard {
        runner: scenario.build(),
        troll,
        creature,
        land,
    }
}

/// CR 400.2 + CR 402.3: one creature card among other cards still prompts.
/// Opponents may count the hand but not see which cards match, so skipping the
/// prompt would reveal that exactly one hidden card is a creature card.
#[test]
fn a_filtered_discard_with_one_matching_card_among_others_still_prompts() {
    let TrollBoard {
        mut runner,
        troll,
        creature,
        land,
    } = troll_board(true);
    let land = land.expect("the land is in hand");

    activate(&mut runner, troll);
    assert_eq!(discard_prompt(&runner), (1, 0, vec![creature]));
    select(&mut runner, vec![creature]);
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, creature), Zone::Graveyard);
    assert_eq!(zone(&runner, land), Zone::Hand);
    assert_eq!(plus_one_counters(&runner, troll), 1);
}

/// CR 701.9b + CR 400.2: when the only discardable card is the creature card,
/// the lack of choice is public, so the filtered cost is paid without a prompt.
#[test]
fn a_filtered_discard_whose_match_is_the_whole_hand_is_paid_without_a_prompt() {
    let TrollBoard {
        mut runner,
        troll,
        creature,
        ..
    } = troll_board(false);

    activate(&mut runner, troll);
    assert_no_prompt(&runner);
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
    assert!(hand(&runner).is_empty());

    runner.advance_until_stack_empty();
    assert_eq!(plus_one_counters(&runner, troll), 1);
}

/// Rummaging Goblin, Glint-Horn Buccaneer and one shared card in hand, plus one
/// more card when `prompted`. The extra card is created last, so every other
/// object has the same id on both boards.
fn buccaneer_board(prompted: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    let goblin = scenario
        .add_creature_from_oracle(P0, "Rummaging Goblin", 1, 1, RUMMAGING_GOBLIN)
        .id();
    scenario
        .add_creature(P0, "Glint-Horn Buccaneer", 2, 4)
        .from_oracle_text_with_keywords(&["Haste"], GLINT_HORN_BUCCANEER);
    let card = scenario.add_card_to_hand(P0, "Shared Card");
    scenario.add_card_to_library_top(P0, "Library Card");
    if prompted {
        scenario.add_card_to_hand(P0, "Extra Card");
    }
    (scenario.build(), goblin, card)
}

/// `card`'s discard events in `result`: its `Discarded` and its move from hand
/// to graveyard (CR 701.9a), in order.
fn discard_events(result: &ActionResult, card: ObjectId) -> Vec<GameEvent> {
    result
        .events
        .iter()
        .filter(|event| match event {
            GameEvent::Discarded { object_id, .. } => *object_id == card,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Hand),
                to: Zone::Graveyard,
                ..
            } => *object_id == card,
            _ => false,
        })
        .cloned()
        .collect()
}

/// CR 701.9a + CR 603.2: the forced discard emits the same events as answering
/// the prompt with the same card, and "whenever you discard a card" sees it.
#[test]
fn a_forced_discard_emits_the_prompted_discard_events() {
    let (mut forced, goblin, card) = buccaneer_board(false);
    let life_before = forced.life(P1);
    let forced_result = activate(&mut forced, goblin);
    assert_no_prompt(&forced);
    forced.advance_until_stack_empty();
    assert_eq!(forced.life(P1), life_before - 1, "the Buccaneer triggered");

    let (mut prompted, prompted_goblin, prompted_card) = buccaneer_board(true);
    assert_eq!(
        (prompted_goblin, prompted_card),
        (goblin, card),
        "reach guard: both boards share the ids"
    );
    activate(&mut prompted, goblin);
    let (count, _, choices) = discard_prompt(&prompted);
    assert_eq!(count, 1);
    assert!(choices.contains(&card));
    let prompted_result = select(&mut prompted, vec![card]);
    prompted.advance_until_stack_empty();
    assert_eq!(
        prompted.life(P1),
        life_before - 1,
        "the Buccaneer triggered"
    );

    let forced_events = discard_events(&forced_result, card);
    assert_eq!(forced_events, discard_events(&prompted_result, card));
    assert_eq!(
        forced_events
            .iter()
            .filter(|event| matches!(event, GameEvent::Discarded { .. }))
            .count(),
        1,
        "reach guard: one Discarded, got {forced_events:?}"
    );
    assert_eq!(
        forced_events
            .iter()
            .filter(|event| matches!(event, GameEvent::ZoneChanged { .. }))
            .count(),
        1,
        "reach guard: one move to the graveyard, got {forced_events:?}"
    );
}

// ---------------------------------------------------------------------------
// Spell additional costs (CR 601.2b + CR 601.2h)
// ---------------------------------------------------------------------------

fn thrill_board(other_cards: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let thrill = scenario
        .add_spell_to_hand_from_oracle(P0, "Thrill of Possibility", true, THRILL_OF_POSSIBILITY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let cards = other_cards
        .iter()
        .map(|name| scenario.add_card_to_hand(P0, name))
        .collect();
    scenario.with_library_top(P0, &["Draw A", "Draw B"]);
    pool(&mut scenario, ManaType::Red, 2);
    (scenario.build(), thrill, cards)
}

/// CR 601.2b + CR 701.9b: Thrill of Possibility with one other card in hand is
/// cast without a prompt; the spell being cast is not a discardable card.
#[test]
fn thrill_of_possibility_with_one_other_card_is_cast_without_a_prompt() {
    let (mut runner, thrill, cards) = thrill_board(&["Only Card"]);

    cast(&mut runner, thrill);
    assert_no_prompt(&runner);
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(thrill)
    );
    assert_eq!(zone(&runner, cards[0]), Zone::Graveyard);

    runner.advance_until_stack_empty();
    assert_eq!(hand(&runner).len(), 2, "Thrill drew two cards");
}

/// CR 701.9b: with two other cards Thrill's discard is a real choice.
#[test]
fn thrill_of_possibility_with_two_other_cards_offers_the_choice() {
    let (mut runner, thrill, cards) = thrill_board(&["Card A", "Card B"]);

    cast(&mut runner, thrill);
    assert_eq!(discard_prompt(&runner), (1, 0, cards.clone()));
    select(&mut runner, vec![cards[1]]);
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(thrill)
    );
    assert_eq!(zone(&runner, cards[1]), Zone::Graveyard);
    assert_eq!(zone(&runner, cards[0]), Zone::Hand);
}

fn spite_board(other_cards: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let spite = scenario
        .add_spell_to_hand_from_oracle(P0, "Kaervek's Spite", true, KAERVEKS_SPITE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black; 3],
            generic: 0,
        })
        .id();
    let cards = other_cards
        .iter()
        .map(|name| scenario.add_card_to_hand(P0, name))
        .collect();
    pool(&mut scenario, ManaType::Black, 3);
    (scenario.build(), spite, cards)
}

/// CR 404.3 + CR 701.9b: "discard your hand" with one other card in hand has
/// nothing to arrange, so Kaervek's Spite is cast without a prompt.
#[test]
fn kaerveks_spite_with_one_other_card_discards_it_without_a_prompt() {
    let (mut runner, spite, cards) = spite_board(&["Only Card"]);
    let life_before = runner.life(P1);

    cast(&mut runner, spite);
    target_p1(&mut runner);
    assert_no_prompt(&runner);
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(spite)
    );
    assert_eq!(zone(&runner, cards[0]), Zone::Graveyard);

    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), life_before - 5);
    assert!(runner.state().stack.is_empty());
}

/// CR 404.3: two other cards keep the owner's arrangement prompt, and the cards
/// reach the graveyard in the order given.
#[test]
fn kaerveks_spite_with_two_other_cards_keeps_the_arrangement_prompt() {
    let (mut runner, spite, cards) = spite_board(&["Card A", "Card B"]);
    let life_before = runner.life(P1);

    cast(&mut runner, spite);
    target_p1(&mut runner);
    assert_eq!(discard_prompt(&runner), (2, 2, cards.clone()));
    let order = vec![cards[1], cards[0]];
    select(&mut runner, order.clone());
    let graveyard: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .graveyard
        .iter()
        .copied()
        .filter(|id| cards.contains(id))
        .collect();
    assert_eq!(graveyard, order);

    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), life_before - 5);
}

/// Dralnu's Pet and a creature card of mana value 3 in hand, plus a land when
/// `with_land`, and lands to pay the kicked cost.
fn pet_board(with_land: bool) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = main_phase();
    let pet = scenario
        .add_creature_to_hand(P0, "Dralnu's Pet", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 1,
        })
        .from_oracle_text_with_keywords(&["Kicker"], DRALNUS_PET)
        .id();
    let creature = scenario
        .add_creature_to_hand(P0, "Centaur Courser", 3, 3)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        })
        .id();
    let land = with_land.then(|| scenario.add_land_to_hand(P0, "Forest").id());
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    (scenario.build(), pet, creature, land)
}

fn cast_kicked(runner: &mut GameRunner, pet: ObjectId) {
    cast(runner, pet);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "reach guard: the kicker is offered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");
}

#[track_caller]
fn assert_kicked_pet(runner: &GameRunner, pet: ObjectId) {
    assert_eq!(zone(runner, pet), Zone::Battlefield);
    assert!(runner.state().objects[&pet].has_keyword(&Keyword::Flying));
    assert_eq!(
        plus_one_counters(runner, pet),
        3,
        "X is the discarded card's mana value"
    );
}

/// CR 601.2h + CR 701.9b: a kicked Dralnu's Pet whose only other card is a
/// creature card discards it without a prompt, and the discarded card still
/// sets X.
#[test]
fn dralnus_pet_kicked_with_only_a_creature_card_discards_it_without_a_prompt() {
    let (mut runner, pet, creature, _) = pet_board(false);

    cast_kicked(&mut runner, pet);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
        "a forced discard surfaces no prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(zone(&runner, creature), Zone::Graveyard);

    runner.advance_until_stack_empty();
    assert_kicked_pet(&runner, pet);
}

/// CR 400.2 + CR 402.3: a kicked Dralnu's Pet with a creature card and a land
/// in hand still prompts, though only the creature card is eligible.
#[test]
fn dralnus_pet_kicked_with_a_creature_card_and_a_land_still_prompts() {
    let (mut runner, pet, creature, land) = pet_board(true);
    let land = land.expect("the land is in hand");

    cast_kicked(&mut runner, pet);
    assert_eq!(discard_prompt(&runner), (1, 0, vec![creature]));
    select(&mut runner, vec![creature]);

    runner.advance_until_stack_empty();
    assert_kicked_pet(&runner, pet);
    assert_eq!(zone(&runner, land), Zone::Hand);
}

// ---------------------------------------------------------------------------
// Turning face up (CR 702.37e + CR 116.2b)
// ---------------------------------------------------------------------------

fn face_down_raiders(hand_cards: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let raiders = scenario
        .add_creature_to_hand(P0, "Gathan Raiders", 5, 5)
        .from_oracle_text(GATHAN_RAIDERS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 3,
        })
        .id();
    let cards = hand_cards
        .iter()
        .map(|name| scenario.add_card_to_hand(P0, name))
        .collect();
    pool(&mut scenario, ManaType::Colorless, 3);
    let mut runner = scenario.build();

    cast(&mut runner, raiders);
    if let WaitingFor::AlternativeCastChoice { .. } = runner.state().waiting_for {
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            })
            .expect("cast face down");
    }
    runner.resolve_top();
    assert!(
        runner.state().objects[&raiders].face_down,
        "reach guard: the Raiders are face down"
    );
    (runner, raiders, cards)
}

fn turn_face_up(runner: &mut GameRunner, raiders: ObjectId) {
    runner
        .act(GameAction::TurnFaceUp {
            object_id: raiders,
            x: Some(0),
        })
        .expect("the Raiders can be turned face up");
}

/// CR 702.37e + CR 701.9b: Gathan Raiders' "Morph—Discard a card." with one
/// card in hand is paid without a prompt.
#[test]
fn gathan_raiders_with_one_card_turns_face_up_without_a_prompt() {
    let (mut runner, raiders, cards) = face_down_raiders(&["Only Card"]);

    turn_face_up(&mut runner, raiders);
    assert_no_prompt(&runner);
    assert_eq!(zone(&runner, cards[0]), Zone::Graveyard);
    assert!(!runner.state().objects[&raiders].face_down);
}

/// CR 701.9b: with two cards the morph discard is a real choice.
#[test]
fn gathan_raiders_with_two_cards_offers_the_choice() {
    let (mut runner, raiders, cards) = face_down_raiders(&["Card A", "Card B"]);

    turn_face_up(&mut runner, raiders);
    assert_eq!(discard_prompt(&runner), (1, 1, cards.clone()));
    select(&mut runner, vec![cards[1]]);
    assert_eq!(zone(&runner, cards[1]), Zone::Graveyard);
    assert_eq!(zone(&runner, cards[0]), Zone::Hand);
    assert!(!runner.state().objects[&raiders].face_down);
}

// ---------------------------------------------------------------------------
// Reveal-then-mana abilities (CR 601.2g + CR 107.1c)
// ---------------------------------------------------------------------------

fn add_metalworker(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Metalworker", 1, 2, METALWORKER)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::generic(3))
        .id()
}

fn add_mountains(scenario: &mut GameScenario, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
}

fn add_windfall(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Unexpected Windfall", true, UNEXPECTED_WINDFALL)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 2,
        })
        .id()
}

fn add_thrill(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Thrill of Possibility", true, THRILL_OF_POSSIBILITY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id()
}

fn add_ornithopter_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn offered_cast(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// CR 601.2g + CR 107.1c: Metalworker can reveal the Ornithopter held for
/// Unexpected Windfall's discard before the discard is paid, so the forced
/// selection stays a prompt and the cast is offered, as before #11684. Answering
/// the prompt is not asserted: the engine pays a chosen discard before the
/// mana-ability window (a known ordering gap).
#[test]
fn a_reveal_then_mana_ability_keeps_a_spell_discard_a_prompt() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Draw A", "Draw B"]);
    let windfall = add_windfall(&mut scenario);
    add_mountains(&mut scenario, 2);
    add_metalworker(&mut scenario);
    let ornithopter = add_ornithopter_to_hand(&mut scenario);
    let mut runner = scenario.build();

    assert!(offered_cast(&runner, windfall));
    cast(&mut runner, windfall);
    assert_eq!(discard_prompt(&runner), (1, 0, vec![ornithopter]));
    assert_eq!(zone(&runner, ornithopter), Zone::Hand);
}

/// CR 400.2 + CR 402.3: whether the prompt appears depends on the payer's
/// battlefield, never on the hidden card. Metalworker can't reveal the Island,
/// yet the discard still prompts, and answering it completes the cast from the
/// Mountains.
#[test]
fn the_reveal_gate_reads_the_battlefield_not_the_hidden_card() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Draw A", "Draw B"]);
    let windfall = add_windfall(&mut scenario);
    add_mountains(&mut scenario, 4);
    add_metalworker(&mut scenario);
    let island = scenario.add_land_to_hand(P0, "Island").id();
    let mut runner = scenario.build();

    cast(&mut runner, windfall);
    assert_eq!(discard_prompt(&runner), (1, 0, vec![island]));
    select(&mut runner, vec![island]);
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(windfall)
    );
    assert_eq!(zone(&runner, island), Zone::Graveyard);
}

/// CR 601.2h: Skirge Familiar's mana spends a hand card, and the forced card is
/// the whole discardable hand, so spending it would leave Thrill's discard
/// unpayable. No legal line is lost, and the discard stays forced.
#[test]
fn a_hand_spending_mana_ability_leaves_a_spell_discard_forced() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Draw A", "Draw B"]);
    let thrill = add_thrill(&mut scenario);
    scenario
        .add_creature(P0, "Skirge Familiar", 3, 2)
        .from_oracle_text_with_keywords(&["Flying"], SKIRGE_FAMILIAR);
    add_mountains(&mut scenario, 2);
    let card = scenario.add_card_to_hand(P0, "Only Card");
    let mut runner = scenario.build();

    cast(&mut runner, thrill);
    assert_no_prompt(&runner);
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(thrill)
    );
    assert_eq!(zone(&runner, card), Zone::Graveyard);
}

/// CR 601.2g: Ashnod's Altar reads no hand card, so moving the discarded card
/// first changes nothing it can observe, and Thrill's discard stays forced.
#[test]
fn a_sacrifice_mana_ability_leaves_a_spell_discard_forced() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Draw A", "Draw B"]);
    let thrill = add_thrill(&mut scenario);
    add_mountains(&mut scenario, 2);
    scenario
        .add_artifact_from_oracle(P0, "Ashnod's Altar", ASHNODS_ALTAR)
        .with_mana_cost(ManaCost::generic(3));
    scenario.add_creature(P0, "Bear", 2, 2);
    let card = scenario.add_card_to_hand(P0, "Only Card");
    let mut runner = scenario.build();

    assert!(offered_cast(&runner, thrill));
    cast(&mut runner, thrill);
    assert_no_prompt(&runner);
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(thrill)
    );
    assert_eq!(zone(&runner, card), Zone::Graveyard);
}

/// CR 602.2b: Rummaging Goblin's discard is an activation cost leg, whose offer
/// the reveal gate doesn't move, so it stays forced beside Metalworker.
#[test]
fn a_reveal_then_mana_ability_leaves_an_activation_discard_forced() {
    let mut scenario = main_phase();
    let goblin = scenario
        .add_creature_from_oracle(P0, "Rummaging Goblin", 1, 1, RUMMAGING_GOBLIN)
        .id();
    add_metalworker(&mut scenario);
    let card = scenario.add_card_to_hand(P0, "Only Card");
    scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();

    activate(&mut runner, goblin);
    assert_no_prompt(&runner);
    assert_eq!(top_of_stack_source(&runner), Some(goblin));
    assert_eq!(zone(&runner, card), Zone::Graveyard);
}

/// CR 605.3a: activating Skirge Familiar requires no mana payment, so no mana
/// ability can be activated while its discard is paid, and the discard stays
/// forced beside Metalworker.
#[test]
fn a_reveal_then_mana_ability_leaves_a_mana_ability_discard_forced() {
    let mut scenario = main_phase();
    let familiar = scenario
        .add_creature(P0, "Skirge Familiar", 3, 2)
        .from_oracle_text_with_keywords(&["Flying"], SKIRGE_FAMILIAR)
        .id();
    add_metalworker(&mut scenario);
    let card = scenario.add_card_to_hand(P0, "Only Card");
    let mut runner = scenario.build();

    activate(&mut runner, familiar);
    assert_no_prompt(&runner);
    assert_eq!(zone(&runner, card), Zone::Graveyard);
    assert_eq!(pool_of(&runner, ManaType::Black), 1);
}
