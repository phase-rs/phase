//! "Spells you cast this turn cost less" effects (phase-rs/phase#12855, #12863).
//!
//! CR 601.2f: the change applies only to the spells the card names.
//! CR 611.2a + CR 611.2c + CR 113.7a: the effect modifies the rules, not an
//! object, so the player who controlled the ability keeps it for the turn
//! whatever happens to its source.
//!
//! Prices are read as mana spent from a pool on a copy of the game, so asking
//! for a price changes nothing in the game under test.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::Effect;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const SOPRANO: &str = "Whenever this creature attacks, instant and sorcery spells you cast this turn cost {1} less to cast.";
const MASKMAKER: &str =
    "Whenever this creature attacks, face-down spells you cast this turn cost {1} less to cast.";
const URZA: &str = "You may activate the loyalty abilities of Urza twice each turn rather than only once.\n[+2]: Artifact, instant, and sorcery spells you cast this turn cost {2} less to cast. You gain 2 life.\n[+1]: Draw two cards, then discard a card.\n[0]: Create two 1/1 colorless Soldier artifact creature tokens.\n[\u{2212}3]: Exile target nonland permanent.\n[\u{2212}10]: Artifacts and planeswalkers you control gain indestructible until end of turn. Destroy all nonland permanents.";
const ARMOR_WARS: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI \u{2014} You may draw a card for each artifact you control. If you do, each opponent draws a card.\nII \u{2014} Artifact spells you cast this turn cost {1} less to cast.\nIII \u{2014} This Saga deals X damage to target opponent, where X is the greatest mana value among artifacts you control.";
const BALLAD: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after IV.)\nI, II, III \u{2014} Mill three cards. You may put a historic card from among them into your hand. (Artifacts, legendaries, and Sagas are historic.)\nIV \u{2014} Historic spells you cast this turn cost {2} less to cast.";
const ROWAN: &str = "Menace\n{T}: Spells you cast this turn that are black and/or red cost {X} less to cast, where X is the amount of life you lost this turn. Activate only as a sorcery.";
const ARENA: &str = "The Legend of Arena can be your commander.\nI, II \u{2014} Create a 2/1 red Human Wizard creature token. Spells you cast this turn cost {1} less to cast for each Wizard you control.\nIII \u{2014} Search your library for a planeswalker card, put it onto the battlefield, then shuffle your library. It enters with an additional loyalty counter on it for each Wizard you control.";
const WILLBENDER: &str = "Morph {1}{U} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)\nWhen this creature is turned face up, change the target of target spell or ability with a single target.";
const NIGHTS_WHISPER: &str = "You draw two cards and lose 2 life.";
const MURDER: &str = "Destroy target creature.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";

/// A three-player board in P0's precombat main phase with cards to draw.
fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Island"; 12]);
    }
    scenario
}

fn spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    instant: bool,
    cost: &str,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, instant, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn murder(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    spell(scenario, player, "Murder", true, "{1}{B}{B}", MURDER)
}

/// Divination ({2}{U}), Hill Giant ({3}{R}) and Mind Stone ({2}) in P0's hand.
fn yardsticks(scenario: &mut GameScenario) -> [ObjectId; 3] {
    let divination = spell(
        scenario,
        P0,
        "Divination",
        false,
        "{2}{U}",
        "Draw two cards.",
    );
    let giant = scenario
        .add_creature_to_hand(P0, "Hill Giant", 3, 3)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
        .id();
    let stone = scenario
        .add_artifact_to_hand_from_oracle(
            P0,
            "Mind Stone",
            "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    [divination, giant, stone]
}

fn fund(runner: &mut GameRunner, player: PlayerId) {
    let pool = &mut runner.state_mut().players[player.0 as usize].mana_pool;
    pool.clear();
    for mana in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ] {
        for _ in 0..6 {
            pool.add(ManaUnit::new(mana, ObjectId(0), false, Vec::new()));
        }
    }
}

fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: actual } if actual == player => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            ref other => panic!("expected priority, got {other:?}"),
        }
    }
    panic!("{player:?} never received priority");
}

/// How much mana `player` would spend to cast `card` now.
fn price(runner: &GameRunner, player: PlayerId, card: ObjectId, target: Option<ObjectId>) -> usize {
    price_as(runner, player, card, target, None)
}

fn price_as(
    runner: &GameRunner,
    player: PlayerId,
    card: ObjectId,
    target: Option<ObjectId>,
    alternative: Option<AlternativeCastDecision>,
) -> usize {
    let mut probe = GameRunner::from_state(runner.state().clone());
    pass_to(&mut probe, player);
    fund(&mut probe, player);
    let pool = |probe: &GameRunner| probe.state().players[player.0 as usize].mana_pool.total();
    let before = pool(&probe);
    let mut cast = probe.cast(card);
    if let Some(target) = target {
        cast = cast.target_object(target);
    }
    if let Some(alternative) = alternative {
        cast = cast.alternative_cast(alternative);
    }
    let after = cast.resolve().mana_pool_total(player);
    before - after as usize
}

/// The prices of P0's Divination, Hill Giant and Mind Stone.
fn prices(runner: &GameRunner, cards: [ObjectId; 3]) -> [usize; 3] {
    cards.map(|card| price(runner, P0, card, None))
}

/// Cast `card` for real and let it, and everything under it, resolve.
fn play(runner: &mut GameRunner, player: PlayerId, card: ObjectId, target: Option<ObjectId>) {
    pass_to(runner, player);
    fund(runner, player);
    let mut cast = runner.cast(card);
    if let Some(target) = target {
        cast = cast.target_object(target);
    }
    cast.resolve();
    runner.advance_until_stack_empty();
}

/// Pass, declaring no attackers or blockers, until `done`.
fn advance_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..200 {
        if done(runner) {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            ref other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("the game never reached the expected point");
}

fn in_main_of(runner: &GameRunner, player: PlayerId, phase: Phase) -> bool {
    runner.state().active_player == player
        && runner.state().phase == phase
        && runner.state().stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
}

/// Attack P1 with `attacker`, resolve the attack trigger and finish combat.
fn attack_and_finish_combat(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, engine::game::combat::AttackTarget::Player(P1))])
        .unwrap();
    runner.advance_until_stack_empty();
    advance_until(runner, |runner| {
        in_main_of(runner, P0, Phase::PostCombatMain)
    });
}

/// A Saga for P0 that already has `lore` counters, then P0's precombat main
/// phase: the turn-based lore counter triggers the next chapter.
fn resolve_next_chapter(
    mut scenario: GameScenario,
    name: &str,
    text: &str,
    lore: u32,
) -> (GameRunner, ObjectId) {
    scenario.at_phase(Phase::Draw);
    let saga = scenario
        .add_enchantment_from_oracle(P0, name, "")
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(text)
        .id();
    scenario.with_counter(saga, CounterType::Lore, lore);
    let mut runner = scenario.build();
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P0, Phase::PreCombatMain)
            && runner.state().objects[&saga]
                .counters(engine::game::object_reads::Reader::Outside)
                .get(&CounterType::Lore)
                .is_none_or(|count| *count > lore)
    });
    (runner, saga)
}

// ---------------------------------------------------------------------------
// The spell quality is read (#12855)
// ---------------------------------------------------------------------------

#[test]
fn spellbinding_soprano_discounts_only_instants_and_sorceries() {
    let mut scenario = three_players();
    let soprano = scenario
        .add_creature_from_oracle(P0, "Spellbinding Soprano", 2, 2, SOPRANO)
        .id();
    let cards = yardsticks(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(prices(&runner, cards), [3, 4, 2]);

    attack_and_finish_combat(&mut runner, soprano);
    assert_eq!(prices(&runner, cards), [2, 4, 2]);
}

#[test]
fn goblin_maskmaker_discounts_only_face_down_spells() {
    let mut scenario = three_players();
    let maskmaker = scenario
        .add_creature_from_oracle(P0, "Goblin Maskmaker", 1, 2, MASKMAKER)
        .id();
    let cards = yardsticks(&mut scenario);
    let willbender = scenario
        .add_creature_to_hand(P0, "Willbender", 1, 2)
        .from_oracle_text_with_keywords(&["morph"], WILLBENDER)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .id();
    let mut runner = scenario.build();
    // CR 702.37c: the alternative is the face-down cast.
    let face_down = |runner: &GameRunner| {
        price_as(
            runner,
            P0,
            willbender,
            None,
            Some(AlternativeCastDecision::Alternative),
        )
    };
    assert_eq!(
        face_down(&runner),
        3,
        "reach guard: the face-down cast costs {{3}}"
    );

    attack_and_finish_combat(&mut runner, maskmaker);
    assert_eq!(prices(&runner, cards), [3, 4, 2]);
    assert_eq!(face_down(&runner), 2);
}

#[test]
fn urza_planeswalker_discounts_artifacts_instants_and_sorceries() {
    let mut scenario = three_players();
    let urza = scenario
        .add_planeswalker_from_oracle(P0, "Urza, Planeswalker", "Urza", 7, URZA)
        .id();
    let cards = yardsticks(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(prices(&runner, cards), [3, 4, 2]);

    let plus_two = runner.state().objects[&urza]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::GenericEffect { .. }))
        .expect("Urza's +2");
    runner.activate(urza, plus_two).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(prices(&runner, cards), [1, 4, 0]);
}

#[test]
fn armor_wars_chapter_two_discounts_only_artifacts() {
    let mut scenario = three_players();
    let cards = yardsticks(&mut scenario);
    let (runner, _) = resolve_next_chapter(scenario, "Armor Wars", ARMOR_WARS, 1);
    assert_eq!(prices(&runner, cards), [3, 4, 1]);
}

// ---------------------------------------------------------------------------
// The player holds the discount (#12863)
// ---------------------------------------------------------------------------

/// CR 714.4 + CR 611.2a: the Saga is sacrificed after its last chapter, and
/// the chapter's discount lasts the turn.
#[test]
fn ballad_of_the_black_flag_discount_outlives_the_saga() {
    let mut scenario = three_players();
    let [divination, _, stone] = yardsticks(&mut scenario);
    let (runner, saga) = resolve_next_chapter(scenario, "Ballad of the Black Flag", BALLAD, 3);
    assert_eq!(
        runner.state().objects[&saga].zone,
        Zone::Graveyard,
        "reach guard: the Saga was sacrificed"
    );
    // CR 700.6: an artifact is historic; a sorcery is not.
    assert_eq!(price(&runner, P0, stone, None), 0);
    assert_eq!(price(&runner, P0, divination, None), 3);
}

struct Rowan {
    scenario: GameScenario,
    rowan: ObjectId,
    cards: [ObjectId; 3],
    whisper: ObjectId,
}

/// Rowan on P0's side, with a Night's Whisper to lose 2 life before it.
fn rowan_board() -> Rowan {
    let mut scenario = three_players();
    let rowan = scenario
        .add_creature_from_oracle(P0, "Rowan, Scion of War", 4, 2, ROWAN)
        .id();
    let cards = yardsticks(&mut scenario);
    let whisper = spell(
        &mut scenario,
        P0,
        "Night's Whisper",
        false,
        "{1}{B}",
        NIGHTS_WHISPER,
    );
    Rowan {
        scenario,
        rowan,
        cards,
        whisper,
    }
}

/// Lose 2 life, then activate Rowan and let X = 2 lock in.
fn resolve_rowan(runner: &mut GameRunner, rowan: ObjectId, whisper: ObjectId) {
    play(runner, P0, whisper, None);
    pass_to(runner, P0);
    runner.activate(rowan, 0).resolve();
    runner.advance_until_stack_empty();
}

/// The red creature drops by X = 2 and the blue sorcery does not.
fn assert_rowan_discount(runner: &GameRunner, cards: [ObjectId; 3]) {
    assert_eq!(prices(runner, cards), [3, 2, 2]);
}

#[test]
fn rowan_discount_is_locked_when_the_ability_resolves() {
    let mut board = rowan_board();
    let second = spell(
        &mut board.scenario,
        P0,
        "Night's Whisper",
        false,
        "{1}{B}",
        NIGHTS_WHISPER,
    );
    let mut runner = board.scenario.build();
    resolve_rowan(&mut runner, board.rowan, board.whisper);
    assert_rowan_discount(&runner, board.cards);

    // CR 611.2d: losing more life later does not move X.
    play(&mut runner, P0, second, None);
    assert_eq!(runner.life(P0), 16, "reach guard: 4 life lost this turn");
    assert_rowan_discount(&runner, board.cards);
}

#[test]
fn rowan_discount_outlives_every_way_rowan_leaves() {
    for (name, cost, text, caster) in [
        ("Murder", "{1}{B}{B}", MURDER, P0),
        ("Unsummon", "{U}", UNSUMMON, P0),
        ("Cloudshift", "{W}", CLOUDSHIFT, P0),
        ("Ray of Command", "{3}{U}", RAY_OF_COMMAND, P1),
    ] {
        let mut board = rowan_board();
        let removal = spell(&mut board.scenario, caster, name, true, cost, text);
        let mut runner = board.scenario.build();
        resolve_rowan(&mut runner, board.rowan, board.whisper);
        let before = runner.state().objects[&board.rowan].incarnation;

        play(&mut runner, caster, removal, Some(board.rowan));
        let rowan = &runner.state().objects[&board.rowan];
        assert!(
            rowan.zone != Zone::Battlefield
                || rowan.controller != P0
                || rowan.incarnation != before,
            "reach guard: {name} moved Rowan or changed its controller"
        );
        pass_to(&mut runner, P0);
        assert_eq!(prices(&runner, board.cards), [3, 2, 2], "{name}");
    }
}

/// CR 113.7a: the ability resolves after its source is already gone.
#[test]
fn rowan_discount_applies_when_rowan_dies_in_response() {
    let mut board = rowan_board();
    let removal = murder(&mut board.scenario, P0);
    let mut runner = board.scenario.build();
    play(&mut runner, P0, board.whisper, None);
    pass_to(&mut runner, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: board.rowan,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1, "reach guard: on the stack");
    play(&mut runner, P0, removal, Some(board.rowan));
    assert_eq!(runner.state().objects[&board.rowan].zone, Zone::Graveyard);
    assert_rowan_discount(&runner, board.cards);
}

/// CR 109.5: "you" is the player who activated the ability, not the player who
/// controls Rowan afterwards. CR 102.1: a third player gets nothing either.
#[test]
fn rowan_discount_stays_with_the_player_who_activated_it() {
    let mut board = rowan_board();
    let target = board.scenario.add_vanilla(P0, 1, 1);
    let ray = spell(
        &mut board.scenario,
        P1,
        "Ray of Command",
        true,
        "{3}{U}",
        RAY_OF_COMMAND,
    );
    let own = murder(&mut board.scenario, P0);
    let thiefs = murder(&mut board.scenario, P1);
    let bystanders = murder(&mut board.scenario, P2);
    let mut runner = board.scenario.build();
    resolve_rowan(&mut runner, board.rowan, board.whisper);
    let murders = |runner: &GameRunner| {
        [(P0, own), (P1, thiefs), (P2, bystanders)]
            .map(|(player, card)| price(runner, player, card, Some(target)))
    };
    // Only the {1} is generic, so the discounted Murder costs {B}{B}.
    assert_eq!(murders(&runner), [2, 3, 3]);

    play(&mut runner, P1, ray, Some(board.rowan));
    assert_eq!(runner.state().objects[&board.rowan].controller, P1);
    assert_eq!(murders(&runner), [2, 3, 3]);
}

/// The Legend of Arena counts Wizards once, and the discount does not live on
/// the token the same chapter created.
#[test]
fn legend_of_arena_discount_outlives_its_wizard_token() {
    let mut scenario = three_players();
    let saga = scenario
        .add_enchantment_to_hand_from_oracle(P0, "The Legend of Arena", "")
        .with_subtypes(vec!["Saga"])
        .as_legendary()
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}{R}{W}"))
        .from_oracle_text(ARENA)
        .id();
    let [_, giant, _] = yardsticks(&mut scenario);
    let removal = murder(&mut scenario, P0);
    let mut runner = scenario.build();
    play(&mut runner, P0, saga, None);
    let wizard = *runner
        .state()
        .battlefield
        .iter()
        .find(|id| {
            runner.state().objects[*id]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Wizard")
        })
        .expect("chapter I creates a Wizard");
    assert_eq!(price(&runner, P0, giant, None), 3);

    play(&mut runner, P0, removal, Some(wizard));
    assert!(
        !runner.state().battlefield.contains(&wizard),
        "reach guard: the Wizard died"
    );
    assert_eq!(price(&runner, P0, giant, None), 3);
}

/// CR 514.2: "this turn" ends in the cleanup step, though Rowan is still there.
#[test]
fn rowan_discount_ends_with_the_turn() {
    let mut board = rowan_board();
    let target = board.scenario.add_vanilla(P0, 1, 1);
    let own = murder(&mut board.scenario, P0);
    let mut runner = board.scenario.build();
    resolve_rowan(&mut runner, board.rowan, board.whisper);
    assert_eq!(price(&runner, P0, own, Some(target)), 2);

    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    assert_eq!(price(&runner, P0, own, Some(target)), 3);
}
