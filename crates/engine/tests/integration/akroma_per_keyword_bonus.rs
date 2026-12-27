//! Akroma, Vision of Ixidor (phase-rs/phase#11604): "+1/+1 if it has <keyword>" is one
//! bonus per listed keyword the recipient has as the trigger resolves (CR 608.2h,
//! CR 611.2c). No keyword is granted.

use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{HexproofFilter, Keyword, PartnerType, ProtectionTarget, WardCost};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const AKROMA_VISION: &str = "Flying, first strike, vigilance, trample\nAt the beginning of each combat, until end of turn, each other creature you control gets +1/+1 if it has flying, +1/+1 if it has first strike, and so on for double strike, deathtouch, haste, hexproof, indestructible, lifelink, menace, protection, reach, trample, vigilance, and partner.\nPartner";
const BANESLAYER: &str = "Flying, first strike, lifelink, protection from Demons and from Dragons";
const ROGRAKH: &str =
    "First strike, menace, trample\nPartner (You can have two commanders if both have partner.)";
const STORM_CROW: &str =
    "Flying (This creature can't be blocked except by creatures with flying or reach.)";
const AKROMA_WRATH: &str =
    "Flying, first strike, vigilance, trample, haste, protection from black and from red";
const PALADIN: &str = "First strike, protection from black and from red (This creature deals combat damage before creatures without first strike. It can't be blocked, targeted, dealt damage, or enchanted by anything black or red.)";
const KNIGHT_OF_GRACE: &str = "First strike (This creature deals combat damage before creatures without first strike.)\nHexproof from black (This creature can't be the target of black spells or abilities your opponents control.)\nThis creature gets +1/+0 as long as any player controls a black permanent.";
const PIR: &str = "Partner with Toothy, Imaginary Friend (When this creature enters, target player may put Toothy into their hand from their library, then shuffle.)\nIf one or more counters would be put on a permanent your team controls, that many plus one of each of those kinds of counters are put on that permanent instead.";
const BJORNA: &str = "{T}, Sacrifice an artifact: Bjorna, Nightfall Alchemist deals 1 damage to target creature. Goad that creature. (Until your next turn, that creature attacks each combat if able and attacks a player other than you if able.)\nPartner\u{2014}Friends forever (You can have two commanders if both have this ability.)";
const WILSON: &str = "This spell can't be countered.\nReach, vigilance, trample\nWard {2} (Whenever this creature becomes the target of a spell or ability an opponent controls, counter it unless that player pays {2}.)\nChoose a Background (You can have a Background as a second commander.)";
const AMY_POND: &str = "Partner with Rory Williams (When this creature enters, target player may put Rory into their hand from their library, then shuffle.)\nWhenever Amy Pond deals combat damage to a player, choose a suspended card you own and remove that many time counters from it.\nDoctor's companion (You can have two commanders if the other is the Doctor.)";
const ADRIC: &str = "{2}{U}, {T}: Copy target activated or triggered ability you control. You may choose new targets for the copy.\nUltimate Sacrifice \u{2014} {1}{U}, Sacrifice Adric: Counter target activated or triggered ability.\nDoctor's companion (You can have two commanders if the other is the Doctor.)";
const LEVIATHAN: &str =
    "Islandwalk (This creature can't be blocked as long as defending player controls an Island.)";

/// A creature built from its verbatim text, with the keyword list the card data
/// carries for it.
struct Printed {
    id: ObjectId,
    keywords: Vec<Keyword>,
}

fn creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    (power, toughness): (i32, i32),
    text: &str,
    keywords: Vec<Keyword>,
) -> Printed {
    let id = scenario
        .add_creature(player, name, power, toughness)
        .from_oracle_text(text)
        .id();
    Printed { id, keywords }
}

fn build(scenario: GameScenario, printed: &[&Printed]) -> GameRunner {
    let mut runner = scenario.build();
    for card in printed {
        let obj = runner
            .state_mut()
            .objects
            .get_mut(&card.id)
            .expect("fixture creature");
        obj.keywords = card.keywords.clone();
        obj.base_keywords = card.keywords.clone();
    }
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    runner
}

fn new_game() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn akroma(scenario: &mut GameScenario) -> Printed {
    creature(
        scenario,
        P0,
        "Akroma, Vision of Ixidor",
        (6, 6),
        AKROMA_VISION,
        vec![
            Keyword::Flying,
            Keyword::FirstStrike,
            Keyword::Vigilance,
            Keyword::Trample,
            Keyword::Partner(PartnerType::Generic),
        ],
    )
}

fn baneslayer(scenario: &mut GameScenario) -> Printed {
    creature(
        scenario,
        P0,
        "Baneslayer Angel",
        (5, 5),
        BANESLAYER,
        vec![
            Keyword::Flying,
            Keyword::FirstStrike,
            Keyword::Lifelink,
            Keyword::Protection(ProtectionTarget::CardType("demons".to_string())),
            Keyword::Protection(ProtectionTarget::CardType("dragons".to_string())),
        ],
    )
}

fn storm_crow(scenario: &mut GameScenario, player: PlayerId) -> Printed {
    creature(
        scenario,
        player,
        "Storm Crow",
        (1, 2),
        STORM_CROW,
        vec![Keyword::Flying],
    )
}

fn bears(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_creature(P0, "Grizzly Bears", 2, 2).id()
}

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let obj = &runner.state().objects[&id];
    (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
}

fn has(runner: &GameRunner, id: ObjectId, keyword: &Keyword) -> bool {
    runner.state().objects[&id].has_keyword(keyword)
}

fn sized(power: i32, toughness: i32) -> (Option<i32>, Option<i32>) {
    (Some(power), Some(toughness))
}

fn reach_akroma_trigger(runner: &mut GameRunner) {
    runner.advance_to_phase(Phase::BeginCombat);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert!(
        !runner.state().stack.is_empty(),
        "Akroma's trigger is on the stack"
    );
}

fn resolve_stack(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
}

fn resolve_akroma_trigger(runner: &mut GameRunner) {
    reach_akroma_trigger(runner);
    resolve_stack(runner);
}

fn add_mana(runner: &mut GameRunner, mana: &[ManaType]) {
    for &color in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn instant(scenario: &mut GameScenario, name: &str, shard: ManaCostShard, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![shard],
            generic: 0,
        })
        .id()
}

fn jump(scenario: &mut GameScenario) -> ObjectId {
    instant(
        scenario,
        "Jump",
        ManaCostShard::Blue,
        "Target creature gains flying until end of turn.",
    )
}

#[test]
fn one_bonus_per_listed_keyword_and_nothing_granted() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let angel = baneslayer(&mut scenario);
    let rograkh = creature(
        &mut scenario,
        P0,
        "Rograkh, Son of Rohgahh",
        (0, 1),
        ROGRAKH,
        vec![
            Keyword::FirstStrike,
            Keyword::Menace,
            Keyword::Partner(PartnerType::Generic),
            Keyword::Trample,
        ],
    );
    let bear = bears(&mut scenario);
    let crow = storm_crow(&mut scenario, P1);
    let mut runner = build(scenario, &[&vision, &angel, &rograkh, &crow]);

    resolve_akroma_trigger(&mut runner);

    assert_eq!(pt(&runner, angel.id), sized(9, 9));
    assert_eq!(pt(&runner, rograkh.id), sized(4, 5));
    assert_eq!(pt(&runner, bear), sized(2, 2));
    assert!(!has(&runner, bear, &Keyword::Flying));
    assert!(!has(&runner, bear, &Keyword::Trample));
    assert_eq!(pt(&runner, vision.id), sized(6, 6));
    assert_eq!(pt(&runner, crow.id), sized(1, 2));
}

#[test]
fn keyword_variants_and_repeats_count_once() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let protection = |color| Keyword::Protection(ProtectionTarget::Color(color));
    let wrath = creature(
        &mut scenario,
        P0,
        "Akroma, Angel of Wrath",
        (6, 6),
        AKROMA_WRATH,
        vec![
            Keyword::Flying,
            Keyword::FirstStrike,
            Keyword::Vigilance,
            Keyword::Trample,
            Keyword::Haste,
            protection(ManaColor::Black),
            protection(ManaColor::Red),
        ],
    );
    let paladin = creature(
        &mut scenario,
        P0,
        "Paladin en-Vec",
        (2, 2),
        PALADIN,
        vec![
            Keyword::FirstStrike,
            protection(ManaColor::Black),
            protection(ManaColor::Red),
        ],
    );
    let knight = creature(
        &mut scenario,
        P0,
        "Knight of Grace",
        (2, 2),
        KNIGHT_OF_GRACE,
        vec![
            Keyword::FirstStrike,
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Black)),
        ],
    );
    let mut runner = build(scenario, &[&vision, &wrath, &paladin, &knight]);

    resolve_akroma_trigger(&mut runner);

    assert_eq!(pt(&runner, wrath.id), sized(12, 12));
    assert_eq!(pt(&runner, paladin.id), sized(4, 4));
    assert_eq!(pt(&runner, knight.id), sized(4, 4));
}

/// CR 702.124n: "partner" means partner, partner—[text] and partner with [name], not
/// choose a Background or Doctor's companion.
#[test]
fn partner_counts_only_the_partner_variants() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let pir = creature(
        &mut scenario,
        P0,
        "Pir, Imaginative Rascal",
        (1, 1),
        PIR,
        vec![Keyword::Partner(PartnerType::With(
            "Toothy, Imaginary Friend".to_string(),
        ))],
    );
    let bjorna = creature(
        &mut scenario,
        P0,
        "Bjorna, Nightfall Alchemist",
        (1, 3),
        BJORNA,
        vec![Keyword::Partner(PartnerType::FriendsForever)],
    );
    let wilson = creature(
        &mut scenario,
        P0,
        "Wilson, Refined Grizzly",
        (2, 2),
        WILSON,
        vec![
            Keyword::Partner(PartnerType::ChooseABackground),
            Keyword::Reach,
            Keyword::Trample,
            Keyword::Vigilance,
            Keyword::Ward(WardCost::Mana(ManaCost::Cost {
                shards: vec![],
                generic: 2,
            })),
        ],
    );
    let amy = creature(
        &mut scenario,
        P0,
        "Amy Pond",
        (2, 2),
        AMY_POND,
        vec![
            Keyword::Partner(PartnerType::DoctorsCompanion),
            Keyword::Partner(PartnerType::With("Rory Williams".to_string())),
        ],
    );
    let adric = creature(
        &mut scenario,
        P0,
        "Adric, Mathematical Genius",
        (1, 1),
        ADRIC,
        vec![Keyword::Partner(PartnerType::DoctorsCompanion)],
    );
    let mut runner = build(scenario, &[&vision, &pir, &bjorna, &wilson, &amy, &adric]);

    resolve_akroma_trigger(&mut runner);

    assert_eq!(pt(&runner, pir.id), sized(2, 2));
    assert_eq!(pt(&runner, bjorna.id), sized(2, 4));
    assert_eq!(pt(&runner, wilson.id), sized(5, 5));
    assert_eq!(pt(&runner, amy.id), sized(3, 3));
    assert_eq!(pt(&runner, adric.id), sized(1, 1));
    for id in [pir.id, bjorna.id, amy.id, adric.id] {
        assert!(!has(&runner, id, &Keyword::Flying));
    }
}

#[test]
fn triggers_on_an_opponents_combat_for_the_controllers_creatures_only() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let angel = baneslayer(&mut scenario);
    let first_crow = storm_crow(&mut scenario, P1);
    let second_crow = storm_crow(&mut scenario, P2);
    let mut runner = build(scenario, &[&vision, &angel, &first_crow, &second_crow]);
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };

    resolve_akroma_trigger(&mut runner);

    assert_eq!(runner.state().active_player, P1);
    assert_eq!(pt(&runner, angel.id), sized(9, 9));
    assert_eq!(pt(&runner, first_crow.id), sized(1, 2));
    assert_eq!(pt(&runner, second_crow.id), sized(1, 2));
}

#[test]
fn bonuses_are_fixed_as_the_trigger_resolves() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let angel = baneslayer(&mut scenario);
    let bear = bears(&mut scenario);
    let jump = jump(&mut scenario);
    let claws = instant(
        &mut scenario,
        "Canopy Claws",
        ManaCostShard::Green,
        "Target creature loses flying until end of turn.\nFlashback {G} (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
    );
    let mut runner = build(scenario, &[&vision, &angel]);

    resolve_akroma_trigger(&mut runner);
    add_mana(&mut runner, &[ManaType::Blue]);
    runner.cast(jump).target_object(bear).resolve();
    add_mana(&mut runner, &[ManaType::Green]);
    runner.cast(claws).target_object(angel.id).resolve();

    assert!(has(&runner, bear, &Keyword::Flying));
    assert_eq!(pt(&runner, bear), sized(2, 2));
    assert!(!has(&runner, angel.id, &Keyword::Flying));
    assert_eq!(pt(&runner, angel.id), sized(9, 9));
}

#[test]
fn later_arrivals_get_nothing_and_the_effect_ends() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let angel = baneslayer(&mut scenario);
    let kavu = scenario
        .add_creature_to_hand_from_oracle(P0, "Raging Kavu", 3, 1, "Flash\nHaste")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mut runner = build(scenario, &[&vision, &angel]);

    resolve_akroma_trigger(&mut runner);
    add_mana(
        &mut runner,
        &[ManaType::Red, ManaType::Green, ManaType::Colorless],
    );
    runner.cast(kavu).resolve();

    assert_eq!(runner.state().objects[&kavu].zone, Zone::Battlefield);
    assert!(has(&runner, kavu, &Keyword::Haste));
    assert_eq!(pt(&runner, kavu), sized(3, 1));
    assert_eq!(pt(&runner, angel.id), sized(9, 9));

    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect("empty attack");
    runner.advance_to_upkeep();

    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(pt(&runner, angel.id), sized(5, 5));
}

#[test]
fn keyword_granted_by_a_static_counts() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let bear = bears(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Levitation", "Creatures you control have flying.");
    let mut runner = build(scenario, &[&vision]);

    resolve_akroma_trigger(&mut runner);

    assert!(has(&runner, bear, &Keyword::Flying));
    assert!(!has(&runner, bear, &Keyword::Haste));
    assert_eq!(pt(&runner, bear), sized(3, 3));
}

#[test]
fn keyword_gained_in_response_counts() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let bear = bears(&mut scenario);
    let jump = jump(&mut scenario);
    let mut runner = build(scenario, &[&vision]);

    reach_akroma_trigger(&mut runner);
    add_mana(&mut runner, &[ManaType::Blue]);
    runner.cast(jump).target_object(bear).resolve();
    resolve_stack(&mut runner);

    assert!(has(&runner, bear, &Keyword::Flying));
    assert!(!has(&runner, bear, &Keyword::Haste));
    assert_eq!(pt(&runner, bear), sized(3, 3));
}

#[test]
fn unlisted_keywords_give_nothing() {
    let mut scenario = new_game();
    let vision = akroma(&mut scenario);
    let angel = baneslayer(&mut scenario);
    let islandwalk = Keyword::Landwalk("Island".to_string());
    let leviathan = creature(
        &mut scenario,
        P0,
        "Segovian Leviathan",
        (3, 3),
        LEVIATHAN,
        vec![islandwalk.clone()],
    );
    let mut runner = build(scenario, &[&vision, &angel, &leviathan]);

    resolve_akroma_trigger(&mut runner);

    assert!(has(&runner, leviathan.id, &islandwalk));
    assert_eq!(pt(&runner, leviathan.id), sized(3, 3));
    assert_eq!(pt(&runner, angel.id), sized(9, 9));
}
