//! "This turn" and "until your next turn" effects made by resolved abilities:
//! cost reductions, combat taxes and attack directions (phase-rs/phase#12855,
//! #12863).
//!
//! CR 601.2f: a cost change applies only to the spells the card names.
//! CR 611.2a + CR 611.2c + CR 113.7a: the effect modifies the rules, not an
//! object, so the player who controlled the ability keeps it for the turn
//! whatever happens to its source. CR 800.4m: a transient continuous
//! effect lasting until a departed player's next turn ends when that turn would
//! have begun.
//!
//! Prices are read as mana spent from a pool on a copy of the game, so asking
//! for a price changes nothing in the game under test.

use engine::game::combat::{validate_attack_declaration, AttackTarget};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::static_abilities::{player_has_protection_from_everything, static_kind_in_force};
use engine::parser::oracle::{parse_oracle_text, ParsedAbilities};
use engine::types::ability::{
    AbilityCost, ContinuousModification, ControllerRef, Duration, Effect, PlayerScope,
    SeatDirection, StaticCondition, StaticDefinition, TargetFilter, TargetRef, UnlessPayScaling,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::{ChallengeDeck, FormatConfig, WaveTermination};
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{StaticMode, StaticModeKind};
use engine::types::triggers::AttackTargetFilter;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const URZA: &str = "You may activate the loyalty abilities of Urza twice each turn rather than only once.\n[+2]: Artifact, instant, and sorcery spells you cast this turn cost {2} less to cast. You gain 2 life.\n[+1]: Draw two cards, then discard a card.\n[0]: Create two 1/1 colorless Soldier artifact creature tokens.\n[\u{2212}3]: Exile target nonland permanent.\n[\u{2212}10]: Artifacts and planeswalkers you control gain indestructible until end of turn. Destroy all nonland permanents.";
const ARMOR_WARS: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI \u{2014} You may draw a card for each artifact you control. If you do, each opponent draws a card.\nII \u{2014} Artifact spells you cast this turn cost {1} less to cast.\nIII \u{2014} This Saga deals X damage to target opponent, where X is the greatest mana value among artifacts you control.";
const ROWAN: &str = "Menace\n{T}: Spells you cast this turn that are black and/or red cost {X} less to cast, where X is the amount of life you lost this turn. Activate only as a sorcery.";
const ARENA: &str = "The Legend of Arena can be your commander.\nI, II \u{2014} Create a 2/1 red Human Wizard creature token. Spells you cast this turn cost {1} less to cast for each Wizard you control.\nIII \u{2014} Search your library for a planeswalker card, put it onto the battlefield, then shuffle your library. It enters with an additional loyalty counter on it for each Wizard you control.";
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
    let mut probe = GameRunner::from_state(runner.state().clone());
    pass_to(&mut probe, player);
    fund(&mut probe, player);
    let pool = |probe: &GameRunner| probe.state().players[player.0 as usize].mana_pool.total();
    let before = pool(&probe);
    let mut cast = probe.cast(card);
    if let Some(target) = target {
        cast = cast.target_object(target);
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
            // CR 805.6a: a team orders its own draws.
            WaitingFor::ChooseDrawStepOrder { player, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer { player })
                    .unwrap();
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
                .counters(Reader::Outside)
                .get(&CounterType::Lore)
                .is_none_or(|count| *count > lore)
    });
    (runner, saga)
}

// ---------------------------------------------------------------------------
// The spell quality is read (#12855)
// ---------------------------------------------------------------------------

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
/// controls Rowan afterwards, and not a third player.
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

// ---------------------------------------------------------------------------
// Combat taxes made by resolved abilities (#12863)
// ---------------------------------------------------------------------------

const P3: PlayerId = PlayerId(3);

const FORBIDDING_SPIRIT: &str = "When this creature enters, until your next turn, creatures can't attack you or planeswalkers you control unless their controller pays {2} for each of those creatures.";
const YOJIMBO: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after IV.)\nI \u{2014} Exile target artifact, enchantment, or tapped creature an opponent controls.\nII, III \u{2014} Until your next turn, creatures can't attack you unless their controller pays {2} for each of those creatures.\nIV \u{2014} Create X Treasure tokens, where X is the number of opponents who control a creature with power 4 or greater.\nVigilance";
const WAR_TAX: &str = "{X}{U}: This turn, creatures can't attack unless their controller pays {X} for each attacking creature they control.";
const WAR_CADENCE: &str = "{X}{R}: This turn, creatures can't block unless their controller pays {X} for each blocking creature they control.";
const ARCHANGEL_OF_TITHES: &str = "Flying\nAs long as this creature is untapped, creatures can't attack you or planeswalkers you control unless their controller pays {1} for each of those creatures.\nAs long as this creature is attacking, creatures can't block unless their controller pays {1} for each of those creatures.";
const GHOSTLY_PRISON: &str = "Creatures can't attack you unless their controller pays {2} for each creature they control that's attacking you.";
const SILVER_SURFER: &str = "Flying\nWhen Silver Surfer enters, you may search your library for a card named Galactus, Devourer of Worlds, reveal it, put it into your hand, then shuffle.\nWhenever Silver Surfer deals combat damage to a player, until the end of your next turn, target creature attacks that player each combat if able.";
const GIANT_SPIDER: &str = "Reach (This creature can block creatures with flying.)";
const RAGING_GOBLIN: &str =
    "Haste (This creature can attack and {T} as soon as it comes under your control.)";
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";
const TIME_WARP: &str = "Target player takes an extra turn after this one.";

fn parsed(text: &str, name: &str, types: &[&str]) -> ParsedAbilities {
    let types: Vec<String> = types.iter().map(ToString::to_string).collect();
    parse_oracle_text(text, name, &[], &types, &[])
}

/// The static the effect grants to the player who controls the ability.
fn granted_static(effect: &Effect) -> StaticDefinition {
    let Effect::GenericEffect {
        static_abilities,
        target: None,
        ..
    } = effect
    else {
        panic!("expected a generic effect with no target, got {effect:?}");
    };
    assert_eq!(static_abilities[0].affected, Some(TargetFilter::Controller));
    let ContinuousModification::GrantStaticAbility { definition } =
        &static_abilities[0].modifications[0]
    else {
        panic!("expected a granted static, got {static_abilities:?}");
    };
    (**definition).clone()
}

/// The generic mana, scaling and protected player of a tax.
fn tax_terms(
    definition: &StaticDefinition,
) -> (ManaCost, UnlessPayScaling, Option<AttackTargetFilter>) {
    match &definition.condition {
        Some(StaticCondition::UnlessPay {
            cost,
            scaling,
            defended,
        }) => (cost.clone(), scaling.clone(), defended.clone()),
        other => panic!("expected a tax, got {other:?}"),
    }
}

fn affected_controller(definition: &StaticDefinition) -> Option<ControllerRef> {
    match &definition.affected {
        Some(TargetFilter::Typed(filter)) => filter.controller.clone(),
        other => panic!("expected a typed creature filter, got {other:?}"),
    }
}

/// CR 611.2c: the tax a resolved ability makes is held by its controller.
#[test]
fn resolved_combat_taxes_are_held_by_the_player() {
    let spirit = parsed(FORBIDDING_SPIRIT, "Forbidding Spirit", &["Creature"]);
    let yojimbo = parse_oracle_text(
        YOJIMBO,
        "Summon: Yojimbo",
        &[],
        &["Enchantment".to_string(), "Creature".to_string()],
        &["Saga".to_string()],
    );
    let mut effects = vec![(
        spirit.triggers[0].execute.as_ref().unwrap().effect.clone(),
        AttackTargetFilter::PlayerOrPlaneswalker,
    )];
    for chapter in [1, 2] {
        effects.push((
            yojimbo.triggers[chapter]
                .execute
                .as_ref()
                .unwrap()
                .effect
                .clone(),
            AttackTargetFilter::Player,
        ));
    }
    for (effect, defended) in effects {
        let tax = granted_static(&effect);
        assert_eq!(tax.mode, StaticMode::CantAttack);
        assert_eq!(
            tax_terms(&tax),
            (
                parse_mtgjson_mana_cost("{2}"),
                UnlessPayScaling::PerAffectedCreature,
                Some(defended),
            )
        );
    }
}

/// CR 109.5: a tax that protects nobody in particular names every creature;
/// one that protects "you" names only opponents' creatures.
#[test]
fn war_tax_and_war_cadence_tax_every_creature_by_x() {
    for (name, text, mode) in [
        ("War Tax", WAR_TAX, StaticMode::CantAttack),
        ("War Cadence", WAR_CADENCE, StaticMode::CantBlock),
    ] {
        let card = parsed(text, name, &["Enchantment"]);
        let tax = granted_static(&card.abilities[0].effect);
        assert_eq!(tax.mode, mode, "{name}");
        assert_eq!(
            tax_terms(&tax),
            (
                parse_mtgjson_mana_cost("{X}"),
                UnlessPayScaling::PerAffectedCreature,
                None,
            ),
            "{name}"
        );
        assert_eq!(affected_controller(&tax), None, "{name}");
    }
    for name in ["Ghostly Prison", "Propaganda"] {
        let card = parsed(GHOSTLY_PRISON, name, &["Enchantment"]);
        assert_eq!(
            affected_controller(&card.statics[0]),
            Some(ControllerRef::Opponent),
            "{name}"
        );
    }
}

/// The total and the taxed creatures, or `None` when nothing is asked.
type Tax = Option<(u32, Vec<ObjectId>)>;

fn asked_tax(runner: &GameRunner, payer: PlayerId) -> Tax {
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment {
            player,
            total_cost,
            per_creature,
            ..
        } => {
            assert_eq!(*player, payer);
            Some((
                total_cost.mana_value(),
                per_creature.iter().map(|(id, _)| *id).collect(),
            ))
        }
        _ => None,
    }
}

/// The tax asked of the active player for `attacks`, on a copy of the game.
fn attack_tax(runner: &GameRunner, attacks: &[(ObjectId, AttackTarget)]) -> Tax {
    let mut probe = GameRunner::from_state(runner.state().clone());
    let payer = probe.state().active_player;
    probe.declare_attackers(attacks).unwrap();
    let tax = asked_tax(&probe, payer);
    if tax.is_none() {
        assert_eq!(
            probe.state().combat.as_ref().map(|c| c.attackers.len()),
            Some(attacks.len()),
            "reach guard: the free attack was declared"
        );
    }
    tax
}

/// The tax asked of `payer` for `blocks`, on a copy of the game.
fn block_tax(runner: &GameRunner, payer: PlayerId, blocks: &[(ObjectId, ObjectId)]) -> Tax {
    let mut probe = GameRunner::from_state(runner.state().clone());
    probe.declare_blockers(blocks).unwrap();
    asked_tax(&probe, payer)
}

fn pay_tax(runner: &mut GameRunner, player: PlayerId) {
    fund(runner, player);
    let before = runner.state().players[player.0 as usize].mana_pool.total();
    let owed = asked_tax(runner, player).expect("a tax to pay").0;
    runner
        .act(GameAction::PayCombatTax { accept: true })
        .unwrap();
    let after = runner.state().players[player.0 as usize].mana_pool.total();
    assert_eq!(before - after, owed as usize);
}

fn declaring_attackers(runner: &mut GameRunner, player: PlayerId) {
    advance_until(runner, |runner| {
        runner.state().active_player == player
            && matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            )
    });
}

fn at(player: PlayerId) -> AttackTarget {
    AttackTarget::Player(player)
}

fn forbidding_spirit(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Forbidding Spirit", 3, 3, FORBIDDING_SPIRIT)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}{W}"))
        .id()
}

fn urza_planeswalker(scenario: &mut GameScenario) -> ObjectId {
    urza_on(scenario, P0)
}

fn urza_on(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(player, "Urza, Planeswalker", "Urza", 7, URZA)
        .id()
}

/// CR 611.2a + CR 508.1h: Forbidding Spirit's tax lasts until its controller's
/// next turn without the Spirit, and covers creatures that appear later.
#[test]
fn forbidding_spirit_tax_outlives_the_spirit() {
    let mut scenario = three_players();
    let spirit = forbidding_spirit(&mut scenario);
    let urza = urza_planeswalker(&mut scenario);
    let removal = murder(&mut scenario, P0);
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let goblin = scenario
        .add_creature_to_hand(P1, "Raging Goblin", 1, 1)
        .from_oracle_text_with_keywords(&["haste"], RAGING_GOBLIN)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();
    let mut runner = scenario.build();
    play(&mut runner, P0, spirit, None);
    play(&mut runner, P0, removal, Some(spirit));
    assert_eq!(runner.state().objects[&spirit].zone, Zone::Graveyard);

    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    play(&mut runner, P1, goblin, None);
    declaring_attackers(&mut runner, P1);
    assert_eq!(
        attack_tax(&runner, &[(attacker, at(P0)), (goblin, at(P0))]),
        Some((4, vec![attacker, goblin]))
    );
    assert_eq!(
        attack_tax(&runner, &[(goblin, AttackTarget::Planeswalker(urza))]),
        Some((2, vec![goblin]))
    );
    assert_eq!(attack_tax(&runner, &[(goblin, at(P2))]), None);

    advance_until(&mut runner, |runner| {
        in_main_of(runner, P0, Phase::PreCombatMain)
    });
    declaring_attackers(&mut runner, P1);
    assert_eq!(
        attack_tax(&runner, &[(attacker, at(P0)), (goblin, at(P0))]),
        None
    );
}

/// Yojimbo protects its controller, not their planeswalkers.
#[test]
fn yojimbo_tax_outlives_the_saga_and_protects_only_the_player() {
    let mut scenario = three_players();
    let urza = urza_planeswalker(&mut scenario);
    let removal = spell(&mut scenario, P0, "Disenchant", true, "{1}{W}", DISENCHANT);
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let (mut runner, saga) = resolve_next_chapter(scenario, "Summon: Yojimbo", YOJIMBO, 1);
    play(&mut runner, P0, removal, Some(saga));
    assert_eq!(runner.state().objects[&saga].zone, Zone::Graveyard);

    declaring_attackers(&mut runner, P1);
    assert_eq!(
        attack_tax(&runner, &[(attacker, at(P0))]),
        Some((2, vec![attacker]))
    );
    assert_eq!(
        attack_tax(&runner, &[(attacker, AttackTarget::Planeswalker(urza))]),
        None
    );
}

/// CR 109.5: "you" stays the player who controlled the ability.
#[test]
fn spirit_tax_stays_with_its_controller_when_the_spirit_is_stolen() {
    let mut scenario = three_players();
    let spirit = forbidding_spirit(&mut scenario);
    let control_magic = scenario
        .add_enchantment_to_hand_from_oracle(P1, "Control Magic", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], CONTROL_MAGIC)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}"))
        .id();
    let thief = scenario.add_vanilla(P1, 2, 2);
    let bystander = scenario.add_vanilla(P2, 2, 2);
    let mut runner = scenario.build();
    play(&mut runner, P0, spirit, None);
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    play(&mut runner, P1, control_magic, Some(spirit));
    assert_eq!(runner.state().objects[&spirit].controller, P1);

    declaring_attackers(&mut runner, P1);
    assert_eq!(
        attack_tax(&runner, &[(thief, at(P0))]),
        Some((2, vec![thief]))
    );
    declaring_attackers(&mut runner, P2);
    assert_eq!(
        attack_tax(&runner, &[(bystander, at(P0))]),
        Some((2, vec![bystander]))
    );
    assert_eq!(attack_tax(&runner, &[(bystander, at(P1))]), None);
}

/// Activate `source`'s {X} ability with X = 2.
fn activate_with_x_two(runner: &mut GameRunner, source: ObjectId) {
    pass_to(runner, P0);
    fund(runner, P0);
    let before = runner.state().players[0].mana_pool.total();
    let spent = runner
        .activate(source, 0)
        .x(2)
        .resolve()
        .mana_pool_total(P0);
    assert_eq!(before - spent as usize, 3, "reach guard: X = 2 was paid");
    assert!(runner.state().stack.is_empty());
}

fn war_tax(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "War Tax", WAR_TAX)
        .id()
}

/// CR 107.3a + CR 611.2d: every attacker pays the announced X, including the
/// activating player's own, after War Tax is gone; CR 514.2 ends it.
#[test]
fn war_tax_charges_x_for_every_attacker_this_turn() {
    let mut scenario = three_players();
    let tax = war_tax(&mut scenario);
    let removal = spell(&mut scenario, P0, "Disenchant", true, "{1}{W}", DISENCHANT);
    let first = scenario.add_vanilla(P0, 2, 2);
    let second = scenario.add_vanilla(P0, 2, 2);
    let next = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    activate_with_x_two(&mut runner, tax);
    play(&mut runner, P0, removal, Some(tax));
    assert_eq!(runner.state().objects[&tax].zone, Zone::Graveyard);

    declaring_attackers(&mut runner, P0);
    let attacks = [(first, at(P1)), (second, at(P2))];
    assert_eq!(
        attack_tax(&runner, &attacks),
        Some((4, vec![first, second]))
    );
    runner.declare_attackers(&attacks).unwrap();
    pay_tax(&mut runner, P0);
    assert_eq!(runner.state().combat.as_ref().unwrap().attackers.len(), 2);

    declaring_attackers(&mut runner, P1);
    assert_eq!(attack_tax(&runner, &[(next, at(P0))]), None);
}

/// CR 508.1h: a tax made after attackers are declared does not remove them.
#[test]
fn war_tax_leaves_earlier_attackers_in_combat() {
    let mut scenario = three_players();
    let tax = war_tax(&mut scenario);
    let first = scenario.add_vanilla(P0, 2, 2);
    let second = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    declaring_attackers(&mut runner, P0);
    runner
        .declare_attackers(&[(first, at(P1)), (second, at(P2))])
        .unwrap();
    activate_with_x_two(&mut runner, tax);
    assert_eq!(runner.state().combat.as_ref().unwrap().attackers.len(), 2);
}

/// CR 509.1d: each defending player pays X for each creature they block with.
#[test]
fn war_cadence_charges_x_for_each_blocker() {
    let mut scenario = three_players();
    let cadence = scenario
        .add_enchantment_from_oracle(P0, "War Cadence", WAR_CADENCE)
        .id();
    let first = scenario.add_vanilla(P0, 2, 2);
    let second = scenario.add_vanilla(P0, 2, 2);
    let one = scenario.add_vanilla(P1, 2, 2);
    let two = scenario.add_vanilla(P1, 2, 2);
    let other = scenario.add_vanilla(P2, 2, 2);
    let mut runner = scenario.build();
    activate_with_x_two(&mut runner, cadence);
    declaring_attackers(&mut runner, P0);
    runner
        .declare_attackers(&[(first, at(P1)), (second, at(P2))])
        .unwrap();
    advance_until_blocks_of(&mut runner, P1);
    assert_eq!(
        block_tax(&runner, P1, &[(one, first), (two, first)]),
        Some((4, vec![one, two]))
    );
    assert_eq!(
        block_tax(&runner, P1, &[(two, first)]),
        Some((2, vec![two]))
    );
    runner.declare_blockers(&[(two, first)]).unwrap();
    pay_tax(&mut runner, P1);
    advance_until_blocks_of(&mut runner, P2);
    runner.declare_blockers(&[(other, second)]).unwrap();
    assert_eq!(asked_tax(&runner, P2), Some((2, vec![other])));
    pay_tax(&mut runner, P2);
}

fn advance_until_blocks_of(runner: &mut GameRunner, defender: PlayerId) {
    advance_until(runner, |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == defender
        )
    });
}

/// Archangel of Tithes' printed block tax charges only the blocker.
#[test]
fn archangel_of_tithes_taxes_only_the_blocker() {
    let mut scenario = three_players();
    let archangel = scenario
        .add_creature(P0, "Archangel of Tithes", 3, 5)
        .from_oracle_text_with_keywords(&["flying"], ARCHANGEL_OF_TITHES)
        .id();
    let [_, spider] = [(); 2].map(|()| {
        scenario
            .add_creature(P1, "Giant Spider", 2, 4)
            .from_oracle_text_with_keywords(&["reach"], GIANT_SPIDER)
            .id()
    });
    let mut runner = scenario.build();
    declaring_attackers(&mut runner, P0);
    runner.declare_attackers(&[(archangel, at(P1))]).unwrap();
    advance_until_blocks_of(&mut runner, P1);
    assert_eq!(
        block_tax(&runner, P1, &[(spider, archangel)]),
        Some((1, vec![spider]))
    );
}

/// CR 800.4m: P0 leaves in P1's turn, holding a Forbidding Spirit tax ("until
/// your next turn") and a Silver Surfer requirement on P2's Hill Giant ("until
/// the end of your next turn"). Both last until P0's turn would have begun,
/// also when P1 first gives P3 an extra turn (CR 500.7).
fn departed_players_effects_last_until_their_turn(extra_turn: bool) {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, P3] {
        scenario.with_library_top(player, &["Island"; 12]);
    }
    let spirit = forbidding_spirit(&mut scenario);
    let surfer = scenario
        .add_creature(P0, "Silver Surfer, Galactus's Herald", 4, 5)
        .from_oracle_text_with_keywords(&["flying"], SILVER_SURFER)
        .id();
    let warp = spell(
        &mut scenario,
        P1,
        "Time Warp",
        false,
        "{3}{U}{U}",
        TIME_WARP,
    );
    let giant = scenario.add_vanilla(P2, 3, 3);
    let mut runner = scenario.build();
    play(&mut runner, P0, spirit, None);
    declaring_attackers(&mut runner, P0);
    runner.declare_attackers(&[(surfer, at(P1))]).unwrap();
    advance_until(&mut runner, |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        )
    });
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(giant)),
        })
        .unwrap();
    runner.advance_until_stack_empty();

    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    if extra_turn {
        pass_to(&mut runner, P1);
        fund(&mut runner, P1);
        runner.cast(warp).target_player(P3).resolve();
    }
    runner.act(GameAction::Concede { player_id: P0 }).unwrap();
    let still_held = |runner: &GameRunner| {
        let empty = GameRunner::from_state(runner.state().clone())
            .declare_attackers(&[])
            .is_err();
        let tax = static_kind_in_force(runner.state(), StaticModeKind::CantAttack);
        (empty, tax)
    };
    if extra_turn {
        advance_until(&mut runner, |runner| {
            in_main_of(runner, P3, Phase::PreCombatMain)
        });
    }
    declaring_attackers(&mut runner, P2);
    assert_eq!(still_held(&runner), (true, true));
    runner.declare_attackers(&[(giant, at(P1))]).unwrap();

    advance_until(&mut runner, |runner| {
        in_main_of(runner, P3, Phase::PreCombatMain)
    });
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    declaring_attackers(&mut runner, P2);
    assert_eq!(still_held(&runner), (false, false));
}

#[test]
fn departed_players_effects_end_when_their_turn_would_begin() {
    departed_players_effects_last_until_their_turn(false);
}

#[test]
fn departed_players_effects_survive_an_extra_turn() {
    departed_players_effects_last_until_their_turn(true);
}

// ---------------------------------------------------------------------------
// Shared team turns (#12863)
// ---------------------------------------------------------------------------

const FEAR_OF_FALLING: &str = "Flying\nWhenever this creature attacks, target creature defending player controls gets -2/-0 and loses flying until your next turn.";

/// A board for `players` players in `format`, in P0's precombat main phase.
fn team_board(format: FormatConfig, players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(format, players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in 0..players {
        scenario.with_library_top(PlayerId(player), &["Island"; 12]);
    }
    scenario
}

/// CR 805.4: the team's next turn is each member's next turn, so a tax made by
/// the second teammate ends when that turn begins.
#[test]
fn a_teammates_tax_ends_when_the_team_turn_begins() {
    let mut scenario = team_board(FormatConfig::two_headed_giant(), 4);
    let spirit = scenario
        .add_creature_to_hand_from_oracle(P1, "Forbidding Spirit", 3, 3, FORBIDDING_SPIRIT)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}{W}"))
        .id();
    let removal = murder(&mut scenario, P1);
    let attacker = scenario.add_vanilla(P2, 2, 2);
    let mut runner = scenario.build();
    play(&mut runner, P1, spirit, None);
    play(&mut runner, P1, removal, Some(spirit));
    assert_eq!(runner.state().objects[&spirit].zone, Zone::Graveyard);

    declaring_attackers(&mut runner, P2);
    assert_eq!(
        attack_tax(&runner, &[(attacker, at(P1))]),
        Some((2, vec![attacker]))
    );
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P0, Phase::PreCombatMain)
    });
    declaring_attackers(&mut runner, P2);
    assert_eq!(attack_tax(&runner, &[(attacker, at(P1))]), None);
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum HeroLeaves {
    Never,
    OnTheHeroesTurn,
    OnTheArchenemysTurn,
    /// On the heroes' turn, which they follow with an extra turn.
    BeforeAnExtraTurn,
}

/// CR 805.4 + CR 800.4m: the archenemy P0 against heroes P1 and P2. P2 is not
/// the team's first member, and makes a Fear of Falling change ("until your
/// next turn") and a Silver Surfer requirement on P1's creature ("until the end
/// of your next turn"). The heroes' next turn is P2's next turn: the first
/// ends as it begins, and so does the second once P2 has left. An extra turn
/// the heroes take is that next turn too (CR 805.8).
fn a_heros_effects_end_with_the_heroes_next_turn(leaves: HeroLeaves) {
    let mut scenario = team_board(FormatConfig::archenemy(), 3);
    let victim = scenario
        .add_creature(P0, "Wind Drake", 2, 2)
        .from_oracle_text_with_keywords(&["flying"], "Flying")
        .id();
    let fear = scenario
        .add_creature(P2, "Fear of Falling", 4, 4)
        .from_oracle_text_with_keywords(&["flying"], FEAR_OF_FALLING)
        .id();
    let surfer = scenario
        .add_creature(P2, "Silver Surfer, Galactus's Herald", 4, 5)
        .from_oracle_text_with_keywords(&["flying"], SILVER_SURFER)
        .id();
    let forced = scenario.add_vanilla(P1, 2, 2);
    let warp = spell(
        &mut scenario,
        P1,
        "Time Warp",
        false,
        "{3}{U}{U}",
        TIME_WARP,
    );
    let mut runner = scenario.build();

    declaring_attackers(&mut runner, P1);
    runner
        .declare_attackers(&[(fear, at(P0)), (surfer, at(P0))])
        .unwrap();
    // Fear of Falling's only legal target is P0's creature, so only Silver
    // Surfer's damage trigger asks.
    advance_until(&mut runner, |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        )
    });
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(forced)),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PostCombatMain)
    });
    let shrunk = |runner: &GameRunner| {
        let victim = &runner.state().objects[&victim];
        (
            victim.power(Reader::Outside),
            victim.has_keyword(&Keyword::Flying),
        )
    };
    // CR 805.10a: the whole team's declaration is judged, so ask the validator
    // rather than submit one hero's share.
    let must_attack =
        |runner: &GameRunner| validate_attack_declaration(runner.state(), &[], &[]).is_err();
    assert_eq!(shrunk(&runner), (Some(0), false));
    let concede = GameAction::Concede { player_id: P2 };
    if matches!(
        leaves,
        HeroLeaves::OnTheHeroesTurn | HeroLeaves::BeforeAnExtraTurn
    ) {
        runner.act(concede.clone()).unwrap();
    }

    if leaves == HeroLeaves::BeforeAnExtraTurn {
        pass_to(&mut runner, P1);
        fund(&mut runner, P1);
        runner.cast(warp).target_player(P1).resolve();
        assert_eq!(shrunk(&runner), (Some(0), false));
    } else {
        advance_until(&mut runner, |runner| {
            in_main_of(runner, P0, Phase::PreCombatMain)
        });
        assert_eq!(shrunk(&runner), (Some(0), false));
        if leaves == HeroLeaves::OnTheArchenemysTurn {
            runner.act(concede).unwrap();
        }
    }
    assert_eq!(
        runner.state().players[2].is_eliminated,
        leaves != HeroLeaves::Never
    );

    declaring_attackers(&mut runner, P1);
    assert_eq!(shrunk(&runner), (Some(2), true));
    assert_eq!(must_attack(&runner), leaves == HeroLeaves::Never);

    runner.declare_attackers(&[(forced, at(P0))]).unwrap();
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P0, Phase::PreCombatMain)
    });
    declaring_attackers(&mut runner, P1);
    assert!(!must_attack(&runner));
}

#[test]
fn a_living_heros_effects_end_with_the_heroes_next_turn() {
    a_heros_effects_end_with_the_heroes_next_turn(HeroLeaves::Never);
}

#[test]
fn a_hero_leaving_in_the_heroes_turn_keeps_effects_until_their_next_one() {
    a_heros_effects_end_with_the_heroes_next_turn(HeroLeaves::OnTheHeroesTurn);
}

#[test]
fn a_departed_heros_effects_end_with_the_heroes_extra_turn() {
    a_heros_effects_end_with_the_heroes_next_turn(HeroLeaves::BeforeAnExtraTurn);
}

#[test]
fn a_hero_leaving_in_the_archenemys_turn_loses_effects_with_the_heroes_turn() {
    a_heros_effects_end_with_the_heroes_next_turn(HeroLeaves::OnTheArchenemysTurn);
}

const EATER_OF_DAYS: &str =
    "Flying, trample\nWhen this creature enters, you skip your next two turns.";

fn power_and_flying(runner: &GameRunner, creature: ObjectId) -> (Option<i32>, bool) {
    let creature = &runner.state().objects[&creature];
    (
        creature.power(Reader::Outside),
        creature.has_keyword(&Keyword::Flying),
    )
}

/// The archenemy P0 against heroes P1 and P2: `hero`'s Fear of Falling has
/// attacked P0, so P0's Wind Drake is shrunk until `hero`'s next turn, and the
/// heroes are in their postcombat main phase. `hand` adds one card.
fn after_a_heros_fear_of_falling(
    hero: PlayerId,
    hand: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = team_board(FormatConfig::archenemy(), 3);
    let victim = scenario
        .add_creature(P0, "Wind Drake", 2, 2)
        .from_oracle_text_with_keywords(&["flying"], "Flying")
        .id();
    let fear = scenario
        .add_creature(hero, "Fear of Falling", 4, 4)
        .from_oracle_text_with_keywords(&["flying"], FEAR_OF_FALLING)
        .id();
    let card = hand(&mut scenario);
    let mut runner = scenario.build();
    declaring_attackers(&mut runner, P1);
    runner.declare_attackers(&[(fear, at(P0))]).unwrap();
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PostCombatMain)
    });
    assert_eq!(power_and_flying(&runner, victim), (Some(0), false));
    (runner, victim, card)
}

/// Advance to the next precombat main phase of the archenemy or of the heroes,
/// and return who is the active player there.
fn next_precombat_main(runner: &mut GameRunner) -> PlayerId {
    let turn = runner.state().turn_number;
    advance_until(runner, |runner| {
        runner.state().turn_number > turn
            && [P0, P1, P2]
                .iter()
                .any(|&player| in_main_of(runner, player, Phase::PreCombatMain))
    });
    runner.state().active_player
}

/// CR 614.10a + CR 805.8 + CR 800.4m: a skipped team turn never begins, so a
/// departed hero's effect waits for the heroes' next turn that does.
fn a_departed_heros_effect_waits_out_skipped_turns(leaver: PlayerId, stayer: PlayerId) {
    let (mut runner, victim, eater) = after_a_heros_fear_of_falling(leaver, |scenario| {
        scenario
            .add_creature_to_hand_from_oracle(stayer, "Eater of Days", 9, 8, EATER_OF_DAYS)
            .as_artifact_creature()
            .with_mana_cost(parse_mtgjson_mana_cost("{4}"))
            .id()
    });
    runner
        .act(GameAction::Concede { player_id: leaver })
        .unwrap();
    play(&mut runner, stayer, eater, None);

    // The archenemy's turn, then one more in place of each skipped team turn.
    for _ in 0..3 {
        assert_eq!(next_precombat_main(&mut runner), P0);
        assert_eq!(power_and_flying(&runner, victim), (Some(0), false));
    }
    assert_eq!(next_precombat_main(&mut runner), stayer);
    assert_eq!(power_and_flying(&runner, victim), (Some(2), true));
}

#[test]
fn a_departed_first_heros_effect_waits_out_skipped_turns() {
    a_departed_heros_effect_waits_out_skipped_turns(P1, P2);
}

#[test]
fn a_departed_second_heros_effect_waits_out_skipped_turns() {
    a_departed_heros_effect_waits_out_skipped_turns(P2, P1);
}

const THE_ONE_RING: &str = "Indestructible\nWhen The One Ring enters, if you cast it, you gain protection from everything until your next turn.\nAt the beginning of your upkeep, you lose 1 life for each burden counter on The One Ring.\n{T}: Put a burden counter on The One Ring, then draw a card for each burden counter on The One Ring.";

/// CR 102.1 + CR 611.2a: two Horde commanders are one side whose turns
/// alternate between them, so Saruman's turn is not Sauron's next turn.
#[test]
fn a_horde_commanders_effect_lasts_through_the_other_commanders_turn() {
    const SAURON: PlayerId = P0;
    const SARUMAN: PlayerId = P1;
    let mut ruleset = ChallengeDeck::LotrTwoTowersHorde.default_ruleset();
    // No waves: only whose turn it is matters here.
    ruleset.wave = WaveTermination::FixedCount(0);
    let mut scenario = team_board(FormatConfig::horde(ruleset), 3);
    let ring = scenario
        .add_artifact_to_hand_from_oracle(SAURON, "The One Ring", THE_ONE_RING)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}"))
        .id();
    let mut runner = scenario.build();
    assert_eq!(runner.state().horde_seats, [SAURON, SARUMAN]);
    // The survivor's turn, so that Sauron's turn begins as turns do.
    {
        let state = runner.state_mut();
        state.active_player = P2;
        state.priority_player = P2;
        state.waiting_for = WaitingFor::Priority { player: P2 };
    }
    let protected =
        |runner: &GameRunner| player_has_protection_from_everything(runner.state(), SAURON);
    let next_main_of = |runner: &mut GameRunner, player: PlayerId| {
        advance_until(runner, |runner| {
            in_main_of(runner, player, Phase::PreCombatMain)
        });
    };

    next_main_of(&mut runner, SAURON);
    play(&mut runner, SAURON, ring, None);
    assert!(protected(&runner));

    next_main_of(&mut runner, P2);
    next_main_of(&mut runner, SARUMAN);
    assert!(protected(&runner));

    next_main_of(&mut runner, P2);
    assert!(protected(&runner));
    next_main_of(&mut runner, SAURON);
    assert!(!protected(&runner));
}

// ---------------------------------------------------------------------------
// Attack direction (#12863)
// ---------------------------------------------------------------------------

const TEYO: &str = "When Teyo enters, create a 0/4 white Wall creature token with defender and flying.\n[+1]: You and target opponent each draw a card.\n[\u{2212}2]: Choose left or right. Until your next turn, each player may attack only the nearest opponent in the last chosen direction and planeswalkers controlled by that opponent.";
const PRAMIKON: &str = "Flying, defender\nAs Pramikon enters, choose left or right.\nEach player may attack only the nearest opponent in the chosen direction and planeswalkers controlled by that opponent.";
const RINGS_OF_BRIGHTHEARTH: &str = "Whenever you activate an ability, if it isn't a mana ability, you may pay {2}. If you do, copy that ability. You may choose new targets for the copy.";
const HEROS_DOWNFALL: &str = "Destroy target creature or planeswalker.";

fn teyo(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "Teyo, Geometric Tactician", "Teyo", 3, TEYO)
        .id()
}

fn pramikon(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Pramikon, Sky Rampart", 1, 5, "")
        .from_oracle_text_with_keywords(&["flying", "defender"], PRAMIKON)
        .with_mana_cost(parse_mtgjson_mana_cost("{U}{R}{W}"))
        .id()
}

fn downfall(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P0,
        "Hero's Downfall",
        true,
        "{1}{B}{B}",
        HEROS_DOWNFALL,
    )
}

fn minus_two(runner: &GameRunner, teyo: ObjectId) -> usize {
    runner.state().objects[&teyo]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost.as_ref(),
                Some(AbilityCost::Loyalty { amount: -2 })
            )
        })
        .expect("Teyo's -2")
}

fn activate_teyo_left(runner: &mut GameRunner, teyo: ObjectId) {
    let ability = minus_two(runner, teyo);
    pass_to(runner, P0);
    runner
        .activate(teyo, ability)
        .choose_option("Left")
        .resolve();
    assert!(runner.state().stack.is_empty());
}

/// The players `attacker` may be declared as attacking.
fn attackable(runner: &GameRunner, attacker: ObjectId) -> Vec<PlayerId> {
    runner
        .state()
        .seat_order
        .clone()
        .into_iter()
        .filter(|&player| {
            validate_attack_declaration(runner.state(), &[(attacker, at(player))], &[]).is_ok()
        })
        .collect()
}

fn reload(runner: &GameRunner) -> GameRunner {
    let saved = serde_json::to_string(runner.state()).expect("save");
    GameRunner::from_state(serde_json::from_str::<GameState>(&saved).expect("load"))
}

/// CR 611.2c: Teyo's restriction is held by the player, not by Teyo.
#[test]
fn teyo_attack_direction_is_held_by_the_player() {
    let card = parse_oracle_text(
        TEYO,
        "Teyo, Geometric Tactician",
        &[],
        &["Planeswalker".to_string()],
        &["Teyo".to_string()],
    );
    let choose = card
        .abilities
        .iter()
        .find(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -2 })))
        .expect("Teyo's -2");
    let grant = &choose.sub_ability.as_ref().expect("the grant").effect;
    let restriction = granted_static(grant);
    assert_eq!(restriction.mode, StaticMode::AttackOnlyNeighbor);
    let Effect::GenericEffect { duration, .. } = &**grant else {
        panic!("expected a generic effect, got {grant:?}");
    };
    assert_eq!(
        *duration,
        Some(Duration::UntilNextTurnOf {
            player: PlayerScope::Controller
        })
    );
}

/// CR 611.2a + CR 508.1c: the restriction lasts until its controller's next
/// turn without Teyo.
#[test]
fn teyo_attack_direction_outlives_teyo() {
    let mut scenario = three_players();
    let teyo = teyo(&mut scenario);
    let removal = downfall(&mut scenario);
    let theirs = urza_on(&mut scenario, P2);
    let ours = urza_on(&mut scenario, P0);
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    activate_teyo_left(&mut runner, teyo);
    play(&mut runner, P0, removal, Some(teyo));
    assert_eq!(runner.state().objects[&teyo].zone, Zone::Graveyard);

    declaring_attackers(&mut runner, P1);
    assert_eq!(attackable(&runner, attacker), [P2]);
    for (walker, legal) in [(theirs, true), (ours, false)] {
        assert_eq!(
            validate_attack_declaration(
                runner.state(),
                &[(attacker, AttackTarget::Planeswalker(walker))],
                &[]
            )
            .is_ok(),
            legal
        );
    }
    runner
        .declare_attackers(&[(attacker, at(P0))])
        .expect_err("the other direction");
    runner.declare_attackers(&[(attacker, at(P2))]).unwrap();

    advance_until(&mut runner, |runner| {
        in_main_of(runner, P0, Phase::PreCombatMain)
    });
    declaring_attackers(&mut runner, P1);
    assert_eq!(attackable(&runner, attacker), [P0, P2]);
    runner.declare_attackers(&[(attacker, at(P0))]).unwrap();
}

/// CR 113.7a + CR 608.2h: Teyo destroyed in response to the -2, which still
/// asks for a direction and uses the answer. A token copy of Teyo ceases to
/// exist (CR 704.5d), so only the resolution itself remembers the answer.
fn teyo_attack_direction_applies_without_its_source(token: bool) {
    let mut scenario = three_players();
    let teyo = teyo(&mut scenario);
    let removal = downfall(&mut scenario);
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&teyo).unwrap().is_token = token;
    let ability_index = minus_two(&runner, teyo);
    runner
        .act(GameAction::ActivateAbility {
            source_id: teyo,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    fund(&mut runner, P0);
    runner.cast(removal).target_object(teyo).commit();
    runner.resolve_top();
    assert!(!runner.state().battlefield.contains(&teyo));
    assert_eq!(runner.state().objects.contains_key(&teyo), !token);
    assert_eq!(runner.state().stack.len(), 1, "the -2 is still to resolve");
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: "Left".to_string(),
        })
        .unwrap();
    runner.advance_until_stack_empty();

    declaring_attackers(&mut runner, P1);
    assert_eq!(attackable(&runner, attacker), [P2]);
}

#[test]
fn teyo_attack_direction_applies_when_teyo_is_gone_before_resolution() {
    teyo_attack_direction_applies_without_its_source(false);
}

#[test]
fn teyo_attack_direction_applies_when_a_token_teyo_ceases_to_exist() {
    teyo_attack_direction_applies_without_its_source(true);
}

/// CR 608.2h: each resolution keeps its own answer, so two copies of the -2
/// that disagree leave no legal attack although Teyo shows only the later one.
#[test]
fn copied_teyo_directions_both_apply_while_teyo_remains() {
    let mut scenario = three_players();
    let teyo = teyo(&mut scenario);
    scenario
        .add_artifact_from_oracle(P0, "Rings of Brighthearth", RINGS_OF_BRIGHTHEARTH)
        .id();
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    let ability_index = minus_two(&runner, teyo);
    fund(&mut runner, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: teyo,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let pool = runner.state().players[0].mana_pool.total();
    let mut answers = ["Left", "Right"].into_iter();
    for _ in 0..20 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::NamedChoice { .. } => GameAction::ChooseOption {
                choice: answers.next().expect("two choices").to_string(),
            },
            ref other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).unwrap();
    }
    assert_eq!(answers.next(), None, "both resolutions asked");
    assert_eq!(pool - runner.state().players[0].mana_pool.total(), 2);
    assert_eq!(runner.state().objects[&teyo].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&teyo].chosen_direction(),
        Some(SeatDirection::Right)
    );
    assert_eq!(runner.state().transient_continuous_effects.len(), 2);

    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    assert_eq!(attackable(&runner, attacker), []);
}

/// P1's precombat main phase with Pramikon choosing Right and/or a destroyed
/// Teyo's Left restriction.
fn neighbor_board(with_pramikon: bool, with_teyo: bool) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    let wall = with_pramikon.then(|| pramikon(&mut scenario));
    let walker = with_teyo.then(|| (teyo(&mut scenario), downfall(&mut scenario)));
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    if let Some(wall) = wall {
        pass_to(&mut runner, P0);
        fund(&mut runner, P0);
        runner.cast(wall).choose_option("Right").resolve();
        assert_eq!(runner.state().objects[&wall].zone, Zone::Battlefield);
    }
    if let Some((teyo, removal)) = walker {
        activate_teyo_left(&mut runner, teyo);
        play(&mut runner, P0, removal, Some(teyo));
        assert_eq!(runner.state().objects[&teyo].zone, Zone::Graveyard);
    }
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    (runner, attacker)
}

#[test]
fn pramikon_alone_allows_only_its_chosen_direction() {
    let (mut runner, attacker) = neighbor_board(true, false);
    assert_eq!(attackable(&runner, attacker), [P0]);
    declaring_attackers(&mut runner, P1);
    runner
        .declare_attackers(&[(attacker, at(P2))])
        .expect_err("the other direction");
    runner.declare_attackers(&[(attacker, at(P0))]).unwrap();
}

/// CR 508.1c: two restrictions with different directions leave no legal attack.
#[test]
fn teyo_and_pramikon_directions_both_apply() {
    let (teyo_only, attacker) = neighbor_board(false, true);
    assert_eq!(attackable(&teyo_only, attacker), [P2]);
    let (both, attacker) = neighbor_board(true, true);
    assert_eq!(attackable(&both, attacker), []);
}

/// CR 800.4m: the restriction of a departed player lasts until their turn would
/// have begun.
#[test]
fn a_departed_players_attack_direction_lasts_until_their_turn() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, P3] {
        scenario.with_library_top(player, &["Island"; 12]);
    }
    let teyo = teyo(&mut scenario);
    let second = scenario.add_vanilla(P1, 2, 2);
    let third = scenario.add_vanilla(P2, 2, 2);
    let mut runner = scenario.build();
    activate_teyo_left(&mut runner, teyo);
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P1, Phase::PreCombatMain)
    });
    runner.act(GameAction::Concede { player_id: P0 }).unwrap();

    declaring_attackers(&mut runner, P2);
    assert_eq!(attackable(&runner, third), [P3]);
    advance_until(&mut runner, |runner| {
        in_main_of(runner, P3, Phase::PreCombatMain)
    });
    declaring_attackers(&mut runner, P1);
    assert_eq!(attackable(&runner, second), [P2, P3]);
}

/// A save made before the restriction became player-held: an object-bound grant
/// and no latched direction.
#[test]
fn an_object_bound_attack_direction_from_an_old_save_still_applies() {
    let mut scenario = three_players();
    let teyo = teyo(&mut scenario);
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    activate_teyo_left(&mut runner, teyo);

    let mut saved = serde_json::to_value(runner.state()).expect("save");
    let effect = &mut saved["transient_continuous_effects"][0];
    assert_eq!(effect["chosen_direction"]["type"], "Left", "reach guard");
    effect.as_object_mut().unwrap().remove("chosen_direction");
    effect["affected"] =
        serde_json::to_value(TargetFilter::SpecificObject { id: teyo }).expect("filter");
    let mut state: GameState = serde_json::from_value(saved).expect("load");
    state.layers_dirty.mark_full();
    let mut runner = GameRunner::from_state(state);

    declaring_attackers(&mut runner, P1);
    assert_eq!(attackable(&runner, attacker), [P2]);
}

#[test]
fn teyo_attack_direction_survives_save_and_load() {
    let mut scenario = three_players();
    let teyo = teyo(&mut scenario);
    let removal = downfall(&mut scenario);
    let attacker = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    activate_teyo_left(&mut runner, teyo);
    play(&mut runner, P0, removal, Some(teyo));

    let mut runner = reload(&runner);
    declaring_attackers(&mut runner, P1);
    assert_eq!(attackable(&runner, attacker), [P2]);
}
