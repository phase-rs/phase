//! CR 608.2c + CR 701.20a: "Then put all cards revealed this way that weren't put onto the
//! battlefield <zone>" names the reveal's rest pile — every revealed card the earlier instruction
//! did not put onto the battlefield, including a matching card the player declined — and moves it
//! after that instruction, in written order (issue #11793). The class: Genesis Wave, Saheeli's
//! Directive and Knickknack Ouphe (reveal the top X cards) and Genesis Storm (reveal until a hit).
//! Each test casts the printed card from its verbatim Oracle text, answers the reveal's choice
//! through `apply()`, and checks where every revealed card ended up.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GENESIS_WAVE: &str = "Reveal the top X cards of your library. You may put any number of permanent cards with mana value X or less from among them onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield into your graveyard.";
const SAHEELIS_DIRECTIVE: &str = "Improvise (Each artifact you tap after you're done activating mana abilities pays for {1}.)\nReveal the top X cards of your library. You may put any number of artifact cards with mana value X or less from among them onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield into your graveyard.";
const KNICKKNACK_OUPHE: &str = "This creature enters with X +1/+1 counters on it.\nWhen this creature enters, reveal the top X cards of your library. You may put any number of Aura cards with mana value X or less from among them onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield on the bottom of your library in a random order.";
const GENESIS_STORM: &str = "When you cast this spell, copy it for each time you've cast your commander from the command zone this game.\nReveal cards from the top of your library until you reveal a nonland permanent card. You may put that card onto the battlefield. Then put all cards revealed this way that weren't put onto the battlefield on the bottom of your library in a random order.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const HOLY_STRENGTH: &str = "Enchant creature\nEnchanted creature gets +1/+2.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

fn lands(scenario: &mut GameScenario, color: ManaColor, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(P0, color);
    }
}

// Library cards. Each call puts the card on top, so a test stages its library bottom card first.

fn grizzly_bears(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id()
}

fn siege_mastodon(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Siege Mastodon", 3, 5)
        .with_subtypes(vec!["Elephant"])
        .with_mana_cost(cost(vec![ManaCostShard::White], 4))
        .id()
}

fn shock(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Shock", true)
        .from_oracle_text(SHOCK)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 0))
        .id()
}

fn forest(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_land_to_library_top(P0, "Forest").id()
}

fn sol_ring(scenario: &mut GameScenario) -> ObjectId {
    // `as_creature` strips the Sorcery seed, then `as_artifact` strips Creature.
    scenario
        .add_spell_to_library_top(P0, "Sol Ring", false)
        .as_creature()
        .as_artifact()
        .from_oracle_text(SOL_RING)
        .with_mana_cost(ManaCost::generic(1))
        .id()
}

fn holy_strength(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Holy Strength", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], HOLY_STRENGTH)
        .with_mana_cost(cost(vec![ManaCostShard::White], 0))
        .id()
}

/// Genesis Wave in hand, with six Forests to cast it for X = 3.
fn genesis_wave(scenario: &mut GameScenario) -> ObjectId {
    let wave = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Wave", false, GENESIS_WAVE)
        .with_mana_cost(cost(
            vec![
                ManaCostShard::X,
                ManaCostShard::Green,
                ManaCostShard::Green,
                ManaCostShard::Green,
            ],
            0,
        ))
        .id();
    lands(scenario, ManaColor::Green, 6);
    wave
}

/// Genesis Storm in hand, with six Forests to cast it.
fn genesis_storm(scenario: &mut GameScenario) -> ObjectId {
    let storm = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Storm", false, GENESIS_STORM)
        .with_mana_cost(cost(vec![ManaCostShard::Green, ManaCostShard::Green], 4))
        .id();
    lands(scenario, ManaColor::Green, 6);
    storm
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[0].library.iter().copied().collect()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

/// The open `DigChoice`: the revealed cards and the selectable ones.
fn dig_choice(runner: &GameRunner) -> (Vec<ObjectId>, Vec<ObjectId>) {
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            selectable_cards,
            ..
        } => (cards.clone(), selectable_cards.clone()),
        other => panic!("reach: the reveal's choice, got {other:?}"),
    }
}

fn select(runner: &mut GameRunner, cards: Vec<ObjectId>) {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("the selection is accepted");
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "settled at priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack is empty");
}

/// V1: Genesis Wave for X = 3 keeps only the Bears. The instant and the permanent above X are the
/// cards revealed this way that weren't put onto the battlefield, so they go to the graveyard; the
/// fourth library card was never revealed.
#[test]
fn genesis_wave_puts_the_unkept_revealed_cards_into_the_graveyard() {
    let mut scenario = scenario();
    let forest = forest(&mut scenario);
    let mastodon = siege_mastodon(&mut scenario);
    let shock = shock(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let wave = genesis_wave(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(wave).x(3).resolve();
    let (revealed, selectable) = dig_choice(&runner);
    assert_eq!(sorted(revealed), sorted(vec![bears, shock, mastodon]));
    // Shock is not a permanent card; Siege Mastodon's mana value 5 is above X = 3.
    assert_eq!(selectable, vec![bears]);
    select(&mut runner, vec![bears]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(zone(&runner, shock), Zone::Graveyard);
    assert_eq!(zone(&runner, mastodon), Zone::Graveyard);
    assert_eq!(library(&runner), vec![forest]);
}

/// V3: Genesis Wave with nothing kept (Genesis Wave ruling: "You don't have to put permanent
/// cards revealed this way onto the battlefield if you choose not to"). Every revealed card
/// wasn't put onto the battlefield, so all of them go to the graveyard.
#[test]
fn genesis_wave_keeping_nothing_puts_every_revealed_card_into_the_graveyard() {
    let mut scenario = scenario();
    let forest = forest(&mut scenario);
    let mastodon = siege_mastodon(&mut scenario);
    let shock = shock(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let wave = genesis_wave(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(wave).x(3).resolve();
    let (revealed, selectable) = dig_choice(&runner);
    assert_eq!(sorted(revealed), sorted(vec![bears, shock, mastodon]));
    assert_eq!(selectable, vec![bears]);
    select(&mut runner, vec![]);

    assert_settled(&runner);
    for card in [bears, shock, mastodon] {
        assert_eq!(zone(&runner, card), Zone::Graveyard, "{card:?}");
    }
    assert_eq!(library(&runner), vec![forest]);
}

/// V2: Saheeli's Directive for X = 3 keeps the artifact. The non-artifact permanent and the
/// instant weren't put onto the battlefield, so they go to the graveyard.
#[test]
fn saheelis_directive_puts_the_unkept_revealed_cards_into_the_graveyard() {
    let mut scenario = scenario();
    let forest = forest(&mut scenario);
    let shock = shock(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let ring = sol_ring(&mut scenario);
    let directive = scenario
        .add_spell_to_hand(P0, "Saheeli's Directive", false)
        .from_oracle_text_with_keywords(&["Improvise"], SAHEELIS_DIRECTIVE)
        .with_mana_cost(cost(
            vec![
                ManaCostShard::X,
                ManaCostShard::Red,
                ManaCostShard::Red,
                ManaCostShard::Red,
            ],
            0,
        ))
        .id();
    lands(&mut scenario, ManaColor::Red, 6);
    let mut runner = scenario.build();

    runner.cast(directive).x(3).resolve();
    let (revealed, selectable) = dig_choice(&runner);
    assert_eq!(sorted(revealed), sorted(vec![ring, bears, shock]));
    // Grizzly Bears is a permanent card but not an artifact card.
    assert_eq!(selectable, vec![ring]);
    select(&mut runner, vec![ring]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, ring), Zone::Battlefield);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, shock), Zone::Graveyard);
    assert_eq!(library(&runner), vec![forest]);
}

/// V4: Knickknack Ouphe for X = 3. Its enters trigger keeps the Aura, which enters attached to the
/// Ouphe; the other revealed cards go to the bottom of the library in a random order, beneath the
/// card that was never revealed.
#[test]
fn knickknack_ouphe_puts_the_unkept_revealed_cards_on_the_bottom() {
    let mut scenario = scenario();
    let forest = forest(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let shock = shock(&mut scenario);
    let holy_strength = holy_strength(&mut scenario);
    let ouphe = scenario
        .add_creature_to_hand_from_oracle(P0, "Knickknack Ouphe", 1, 1, KNICKKNACK_OUPHE)
        .with_subtypes(vec!["Ouphe"])
        .with_mana_cost(cost(vec![ManaCostShard::X, ManaCostShard::Green], 0))
        .id();
    lands(&mut scenario, ManaColor::Green, 4);
    let mut runner = scenario.build();

    runner.cast(ouphe).x(3).resolve();
    assert_eq!(
        runner.state().objects[&ouphe]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(3),
        "reach: X = 3 reached the creature"
    );
    let (revealed, selectable) = dig_choice(&runner);
    assert_eq!(sorted(revealed), sorted(vec![holy_strength, shock, bears]));
    // Grizzly Bears is not an Aura card.
    assert_eq!(selectable, vec![holy_strength]);
    select(&mut runner, vec![holy_strength]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, holy_strength), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&holy_strength]
            .attached_to
            .and_then(|host| host.as_object()),
        Some(ouphe),
        "the Ouphe is the Aura's only legal host"
    );
    let library = library(&runner);
    assert_eq!(library.len(), 3);
    assert_eq!(library[0], forest);
    assert_eq!(sorted(library[1..].to_vec()), sorted(vec![shock, bears]));
}

/// The open `RevealUntilKeptChoice` after casting Genesis Storm: the Bears is the first nonland
/// permanent card, under an instant and a land.
fn genesis_storm_at_the_kept_choice() -> (GameRunner, [ObjectId; 4]) {
    let mut scenario = scenario();
    let mastodon = siege_mastodon(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let forest = forest(&mut scenario);
    let shock = shock(&mut scenario);
    let storm = genesis_storm(&mut scenario);
    let mut runner = scenario.build();

    // No commander was cast, so the cast trigger copies the spell zero times.
    runner.cast(storm).commit().stop_at_optional().resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::RevealUntilKeptChoice {
                hit_card,
                accept_zone: Zone::Battlefield,
                decline_zone: Zone::Library,
                ..
            } if hit_card == bears
        ),
        "reach: the optional put of the hit, got {:?}",
        runner.state().waiting_for
    );
    (runner, [shock, forest, bears, mastodon])
}

/// V5: Genesis Storm puts the hit onto the battlefield; the misses revealed before it go to the
/// bottom of the library in a random order, beneath the unrevealed card.
#[test]
fn genesis_storm_puts_the_misses_on_the_bottom() {
    let (mut runner, [shock, forest, bears, mastodon]) = genesis_storm_at_the_kept_choice();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the put is accepted");

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    let library = library(&runner);
    assert_eq!(library.len(), 3);
    assert_eq!(library[0], mastodon);
    assert_eq!(sorted(library[1..].to_vec()), sorted(vec![shock, forest]));
}

/// V6: a declined hit wasn't put onto the battlefield either (Genesis Storm ruling: "you'll put it
/// on the bottom of your library with the other cards"), so it joins the misses on the bottom.
#[test]
fn genesis_storm_declined_hit_joins_the_misses_on_the_bottom() {
    let (mut runner, [shock, forest, bears, mastodon]) = genesis_storm_at_the_kept_choice();
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("the decline is accepted");

    assert_settled(&runner);
    let library = library(&runner);
    assert_eq!(library.len(), 4, "nothing entered the battlefield");
    assert_eq!(library[0], mastodon);
    assert_eq!(
        sorted(library[1..].to_vec()),
        sorted(vec![shock, forest, bears])
    );
}
