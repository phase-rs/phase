//! phase-rs/phase#12766: "if it targets a permanent" means one on the battlefield
//! (CR 109.2 + CR 110.1), not a card in a graveyard or a spell.

use engine::game::conspiracy::record_secret_agenda_choices;
use engine::game::deck_loading::create_command_zone_card_from_card_face;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const ORVAR: &str = "Changeling\nWhenever you cast an instant or sorcery spell, if it targets one or more other permanents you control, create a token that's a copy of one of those permanents.\nWhen a spell or ability an opponent controls causes you to discard this card, create a token that's a copy of target permanent.";
const ECHOING_BOON: &str = "Hidden agenda (Start the game with this conspiracy face down in the command zone and secretly choose a card name. You may turn this conspiracy face up any time and reveal that name.)\nWhenever you cast an instant or sorcery spell, if it targets a creature you control with the chosen name, you may copy that spell and may choose new targets for the copy.";
const SHIKO: &str = "Flying, vigilance\nFlurry — Whenever you cast your second spell each turn, copy that spell if it targets a permanent or player, and you may choose new targets for the copy. If you don't copy a spell this way, draw a card.";

const ZOMBIFY: &str = "Return target creature card from your graveyard to the battlefield.";
const LETHAL_PROTECTION: &str =
    "Destroy target creature. Return up to one target creature card from your graveyard to your hand.";
const PREY_UPON: &str = "Target creature you control fights target creature you don't control. (Each deals damage equal to its power to the other.)";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const MURDER: &str = "Destroy target creature.";
const SYMBIOSIS: &str = "Two target creatures each get +2/+2 until end of turn.";
const CANCEL: &str = "Counter target spell.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// Precombat main of P0's turn, with eight mana of each color for P0 and P1.
fn prepare(scenario: &mut GameScenario) {
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        let pool = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .flat_map(|color| (0..8).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![])))
        .collect();
        scenario.with_mana_pool(player, pool);
    }
}

fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    prepare(&mut scenario);
    scenario
}

fn orvar_board() -> (GameScenario, ObjectId) {
    let mut scenario = board();
    let orvar = scenario
        .add_creature_from_oracle(P0, "Orvar, the All-Form", 3, 3, ORVAR)
        .as_legendary()
        .id();
    (scenario, orvar)
}

fn shiko_board() -> (GameScenario, ObjectId) {
    let mut scenario = board();
    scenario.add_creature_from_oracle(P0, "Shiko and Narset, Unified", 4, 4, SHIKO);
    let library_card = scenario.add_card_to_library_top(P0, "Library Card");
    (scenario, library_card)
}

fn spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    oracle: &str,
    mana_cost: ManaCost,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, is_instant, oracle)
        .with_mana_cost(mana_cost)
        .id()
}

fn giant_growth(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P0,
        "Giant Growth",
        true,
        GIANT_GROWTH,
        cost(&[ManaCostShard::Green], 0),
    )
}

fn murder(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P1,
        "Murder",
        true,
        MURDER,
        cost(&[ManaCostShard::Black, ManaCostShard::Black], 1),
    )
}

fn lightning_bolt(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P0,
        "Lightning Bolt",
        true,
        LIGHTNING_BOLT,
        cost(&[ManaCostShard::Red], 0),
    )
}

fn pool_total(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .mana_pool
        .total()
}

/// Commits `spell` to the stack and checks that its printed cost left the pool.
fn cast(
    runner: &mut GameRunner,
    player: PlayerId,
    spell: ObjectId,
    objects: &[ObjectId],
    players: &[PlayerId],
) {
    let price = runner.state().objects[&spell].mana_cost.mana_value() as usize;
    let before = pool_total(runner, player);
    runner
        .cast(spell)
        .target_objects(objects)
        .target_players(players)
        .commit();
    assert_eq!(pool_total(runner, player), before - price);
}

/// Passes until the stack is empty, accepting copies and keeping their targets.
fn settle(runner: &mut GameRunner) {
    for _ in 0..64 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::CopyRetarget {
                target_slots,
                current_slot,
                ..
            } => GameAction::ChooseTarget {
                target: target_slots[current_slot].current.clone(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("action");
    }
    panic!("the stack never emptied");
}

fn token_names(runner: &GameRunner) -> Vec<String> {
    let mut names: Vec<String> = runner
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield)
        .map(|o| o.name.clone())
        .collect();
    names.sort();
    names
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn life_of(runner: &GameRunner, player: PlayerId) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .life
}

#[test]
fn orvar_ignores_a_target_in_a_graveyard() {
    let (mut scenario, _) = orvar_board();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let zombify = spell(
        &mut scenario,
        P0,
        "Zombify",
        false,
        ZOMBIFY,
        cost(&[ManaCostShard::Black], 3),
    );
    let mut runner = scenario.build();

    cast(&mut runner, P0, zombify, &[bears], &[]);
    assert_eq!(runner.state().stack.len(), 1, "Orvar must not trigger");
    settle(&mut runner);

    assert!(token_names(&runner).is_empty());
    assert_eq!(zone_of(&runner, bears), Zone::Battlefield);
}

#[test]
fn orvar_copies_only_the_target_that_is_a_permanent() {
    let (mut scenario, _) = orvar_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .id();
    let protection = spell(
        &mut scenario,
        P0,
        "Lethal Protection",
        false,
        LETHAL_PROTECTION,
        cost(&[ManaCostShard::Black], 3),
    );
    let mut runner = scenario.build();

    cast(&mut runner, P0, protection, &[bears, giant], &[]);
    assert_eq!(runner.state().stack.len(), 2);
    settle(&mut runner);

    assert_eq!(token_names(&runner), ["Grizzly Bears"]);
    assert_eq!(zone_of(&runner, giant), Zone::Hand);
}

#[test]
fn orvar_copies_only_the_permanent_its_controller_controls() {
    let (mut scenario, _) = orvar_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let prey_upon = spell(
        &mut scenario,
        P0,
        "Prey Upon",
        false,
        PREY_UPON,
        cost(&[ManaCostShard::Green], 0),
    );
    let mut runner = scenario.build();

    cast(&mut runner, P0, prey_upon, &[bears, giant], &[]);
    assert_eq!(runner.state().stack.len(), 2);
    settle(&mut runner);

    assert_eq!(token_names(&runner), ["Grizzly Bears"]);
}

#[test]
fn orvar_does_not_copy_itself_as_one_of_the_other_permanents() {
    let (mut scenario, orvar) = orvar_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let symbiosis = spell(
        &mut scenario,
        P0,
        "Symbiosis",
        true,
        SYMBIOSIS,
        cost(&[ManaCostShard::Green], 1),
    );
    let mut runner = scenario.build();

    cast(&mut runner, P0, symbiosis, &[orvar, bears], &[]);
    assert_eq!(runner.state().stack.len(), 2);
    settle(&mut runner);

    assert_eq!(token_names(&runner), ["Grizzly Bears"]);
    assert_eq!(zone_of(&runner, orvar), Zone::Battlefield);
}

#[test]
fn orvar_ignores_a_target_that_left_the_battlefield() {
    let (mut scenario, _) = orvar_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let growth = giant_growth(&mut scenario);
    let response = murder(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, P0, growth, &[bears], &[]);
    assert_eq!(runner.state().stack.len(), 2, "Orvar triggered");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast(&mut runner, P1, response, &[bears], &[]);
    settle(&mut runner);

    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
    assert!(token_names(&runner).is_empty());
}

/// P0 has Echoing Boon naming Grizzly Bears, already turned face up.
fn boon_game(scenario: GameScenario) -> GameRunner {
    let mut face = CardFace {
        name: "Echoing Boon".to_string(),
        oracle_text: Some(ECHOING_BOON.to_string()),
        triggers: parse_oracle_text(
            ECHOING_BOON,
            "Echoing Boon",
            &[],
            &["Conspiracy".to_string()],
            &[],
        )
        .triggers,
        ..Default::default()
    };
    face.card_type.core_types.push(CoreType::Conspiracy);

    let mut runner = scenario.build();
    let state = runner.state_mut();
    let boon = create_command_zone_card_from_card_face(state, &face, None, P0);
    state.all_card_names = vec!["Grizzly Bears".to_string()].into();
    record_secret_agenda_choices(state, boon, P0, vec!["Grizzly Bears".to_string()])
        .expect("valid agenda name");
    runner
        .act(GameAction::TurnFaceUp {
            object_id: boon,
            x: Some(0),
        })
        .expect("turn Echoing Boon face up");
    runner
}

fn boon_board() -> GameScenario {
    let mut scenario =
        GameScenario::new_with_format(FormatConfig::limited_with_command_zone(), 3, 42);
    prepare(&mut scenario);
    scenario
}

#[test]
fn echoing_boon_ignores_the_named_card_in_a_graveyard() {
    let mut scenario = boon_board();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let zombify = spell(
        &mut scenario,
        P0,
        "Zombify",
        false,
        ZOMBIFY,
        cost(&[ManaCostShard::Black], 3),
    );
    let mut runner = boon_game(scenario);

    cast(&mut runner, P0, zombify, &[bears], &[]);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Echoing Boon must not trigger"
    );
    settle(&mut runner);

    assert_eq!(zone_of(&runner, bears), Zone::Battlefield);
}

#[test]
fn echoing_boon_copies_a_spell_that_targets_the_named_creature() {
    let mut scenario = boon_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let growth = giant_growth(&mut scenario);
    let mut runner = boon_game(scenario);

    cast(&mut runner, P0, growth, &[bears], &[]);
    settle(&mut runner);

    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(8)
    );
    assert_eq!(
        runner.state().objects[&bears].toughness(Reader::Outside),
        Some(8)
    );
}

#[test]
fn shiko_draws_instead_of_copying_a_counterspell() {
    let (mut scenario, library_card) = shiko_board();
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(cost(&[ManaCostShard::Green], 1))
        .id();
    let cancel = spell(
        &mut scenario,
        P0,
        "Cancel",
        true,
        CANCEL,
        cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 1),
    );
    let mut runner = scenario.build();

    cast(&mut runner, P0, bears, &[], &[]);
    cast(&mut runner, P0, cancel, &[bears], &[]);
    settle(&mut runner);

    assert_eq!(zone_of(&runner, library_card), Zone::Hand);
    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
}

#[test]
fn shiko_copies_a_spell_that_targets_a_player() {
    let (mut scenario, library_card) = shiko_board();
    let first = lightning_bolt(&mut scenario);
    let second = lightning_bolt(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, P0, first, &[], &[P1]);
    settle(&mut runner);
    cast(&mut runner, P0, second, &[], &[P2]);
    settle(&mut runner);

    assert_eq!(life_of(&runner, P2), 14);
    assert_eq!(zone_of(&runner, library_card), Zone::Library);
}

#[test]
fn shiko_copies_a_spell_that_targets_a_permanent() {
    let (mut scenario, library_card) = shiko_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let first = giant_growth(&mut scenario);
    let second = giant_growth(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, P0, first, &[bears], &[]);
    settle(&mut runner);
    cast(&mut runner, P0, second, &[bears], &[]);
    settle(&mut runner);

    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(11)
    );
    assert_eq!(
        runner.state().objects[&bears].toughness(Reader::Outside),
        Some(11)
    );
    assert_eq!(zone_of(&runner, library_card), Zone::Library);
}

#[test]
fn shiko_draws_when_the_only_target_left_the_battlefield() {
    let (mut scenario, library_card) = shiko_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bolt = lightning_bolt(&mut scenario);
    let growth = giant_growth(&mut scenario);
    let response = murder(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, P0, bolt, &[], &[P1]);
    settle(&mut runner);
    cast(&mut runner, P0, growth, &[bears], &[]);
    assert_eq!(runner.state().stack.len(), 2, "Flurry triggered");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast(&mut runner, P1, response, &[bears], &[]);
    settle(&mut runner);

    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
    assert_eq!(zone_of(&runner, library_card), Zone::Hand);
}
