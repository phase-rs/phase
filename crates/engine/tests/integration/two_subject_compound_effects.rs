//! One-shot effects whose sentence names two subjects: "X gets +N/+M and <second subject>
//! gain/get ...". Each predicate applies to the subject it was printed with (CR 608.2c), each
//! affected set is determined when its own effect begins (CR 611.2c), and the one printed
//! duration governs both (CR 611.2a).
//!
//! Every card here is a printed card with verbatim Oracle text. Before the parser split the
//! compound at its second subject, Moku, Wargling and Optimus Prime put the second predicate on
//! themselves, and Sigil Blessing, Zealous Persecution and Agrus Kos dropped it. The
//! second-subject assertion fails on a revert in each row where the effect resolves; the rows
//! where it does not trigger, is declined or does not resolve are negative controls and pass
//! either way.
//!
//! Irontread Crusher, never crewed, is the noncreature permanent. CR 208.3 gives it no power or
//! toughness; the rows check that the printed 6/6 the engine stores on it is unmodified, which
//! is what it would have if it became a creature later (CR 208.3a).

use std::collections::BTreeSet;

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::targeting::find_legal_targets;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MOKU: &str = "Whenever you cast a noncreature spell, you may pay {1}. If you do, Moku gets \
     +2/+1 and creatures you control gain haste until end of turn.";
const WARGLING: &str = "Ferocious — Whenever this creature attacks while you control a creature \
     with power 4 or greater, until end of turn, this creature gets +1/+0 and creatures you \
     control gain trample.";
const SIGIL_BLESSING: &str = "Until end of turn, target creature you control gets +3/+3 and other \
     creatures you control get +1/+1.";
const ZEALOUS_PERSECUTION: &str = "Until end of turn, creatures you control get +1/+1 and \
     creatures your opponents control get -1/-1.";
const AGRUS_KOS: &str = "Whenever Agrus Kos attacks, attacking red creatures get +2/+0 and \
     attacking white creatures get +0/+2 until end of turn.";
const OPTIMUS_PRIME: &str = "{1}: Turn target permanent you control to its other face.\n{1}: \
     Until end of turn, Optimus Prime, Inspiring Leader becomes a Construct with base power and \
     toughness 6/6 and creatures you control gain trample.";
const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the \
     bottom.)\nDraw a card.";
const DOOM_BLADE: &str = "Destroy target nonblack creature.";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it \
     until end of turn. That creature gains haste until end of turn. When you lose control of the \
     creature, tap it.";
const IRONTREAD_CRUSHER: &str = "Crew 3 (Tap any number of creatures you control with total power \
     3 or more: This Vehicle becomes an artifact creature until end of turn.)";

// --- Boards ---

/// P0's precombat main phase, with libraries deep enough for every draw below (CR 704.5b).
fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C", "Card D"]);
    scenario.with_library_top(P1, &["Card E", "Card F", "Card G", "Card H"]);
    scenario
}

fn lands(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaColor]) -> Vec<ObjectId> {
    colors
        .iter()
        .map(|color| scenario.add_basic_land(player, *color))
        .collect()
}

/// A printed creature with no rules text.
struct Vanilla {
    name: &'static str,
    cost: &'static str,
    subtypes: &'static [&'static str],
    power: i32,
    toughness: i32,
}

const RUMBLING_BALOTH: Vanilla = Vanilla {
    name: "Rumbling Baloth",
    cost: "{2}{G}{G}",
    subtypes: &["Beast"],
    power: 4,
    toughness: 4,
};
const CENTAUR_COURSER: Vanilla = Vanilla {
    name: "Centaur Courser",
    cost: "{2}{G}",
    subtypes: &["Centaur", "Warrior"],
    power: 3,
    toughness: 3,
};
const GRIZZLY_BEARS: Vanilla = Vanilla {
    name: "Grizzly Bears",
    cost: "{1}{G}",
    subtypes: &["Bear"],
    power: 2,
    toughness: 2,
};
const SILVERCOAT_LION: Vanilla = Vanilla {
    name: "Silvercoat Lion",
    cost: "{1}{W}",
    subtypes: &["Cat"],
    power: 2,
    toughness: 2,
};
const GRAY_OGRE: Vanilla = Vanilla {
    name: "Gray Ogre",
    cost: "{2}{R}",
    subtypes: &["Ogre"],
    power: 2,
    toughness: 2,
};
const GOBLIN_PIKER: Vanilla = Vanilla {
    name: "Goblin Piker",
    cost: "{1}{R}",
    subtypes: &["Goblin", "Warrior"],
    power: 2,
    toughness: 1,
};
const MONSS_GOBLIN_RAIDERS: Vanilla = Vanilla {
    name: "Mons's Goblin Raiders",
    cost: "{R}",
    subtypes: &["Goblin"],
    power: 1,
    toughness: 1,
};

fn vanilla(scenario: &mut GameScenario, player: PlayerId, card: &Vanilla) -> ObjectId {
    scenario
        .add_creature(player, card.name, card.power, card.toughness)
        .with_subtypes(card.subtypes.to_vec())
        .with_mana_cost(parse_mtgjson_mana_cost(card.cost))
        .id()
}

fn vanilla_in_hand(scenario: &mut GameScenario, player: PlayerId, card: &Vanilla) -> ObjectId {
    scenario
        .add_creature_to_hand(player, card.name, card.power, card.toughness)
        .with_subtypes(card.subtypes.to_vec())
        .with_mana_cost(parse_mtgjson_mana_cost(card.cost))
        .id()
}

fn instant(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn crusher(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Irontread Crusher", 6, 6)
        .as_artifact()
        .with_subtypes(vec!["Vehicle"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}"))
        .from_oracle_text(IRONTREAD_CRUSHER)
        .id()
}

fn moku(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Moku, Meandering Drummer", 2, 2, MOKU)
        .with_subtypes(vec!["Human", "Bard", "Ally"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{R}"))
        .as_legendary()
        .id()
}

fn wargling(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Wargling", 2, 2, WARGLING)
        .with_subtypes(vec!["Wolf"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id()
}

fn agrus_kos(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Agrus Kos, Wojek Veteran", 3, 3, AGRUS_KOS)
        .with_subtypes(vec!["Human", "Soldier"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}{W}"))
        .with_color(vec![ManaColor::Red, ManaColor::White])
        .as_legendary()
        .id()
}

// --- Drivers ---

/// Pass priority and make empty combat declarations until `done`, answering each scry by
/// keeping the card on top. Any other prompt is a test failure.
fn drive_until(runner: &mut GameRunner, what: &str, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..80 {
        if done(runner) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .unwrap_or_else(|error| panic!("{what}: priority pass rejected: {error:?}"));
            }
            WaitingFor::ScryChoice { cards, .. } => {
                runner
                    .act(GameAction::SelectCards { cards })
                    .unwrap_or_else(|error| panic!("{what}: scry answer rejected: {error:?}"));
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .declare_attackers(&[])
                    .unwrap_or_else(|error| panic!("{what}: empty attack rejected: {error:?}"));
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .declare_blockers(&[])
                    .unwrap_or_else(|error| panic!("{what}: empty block rejected: {error:?}"));
            }
            other => panic!("{what}: unexpected prompt {other:?}"),
        }
    }
    panic!("{what}: not reached");
}

/// Resolve the stack to empty, back at a priority window.
fn settle(runner: &mut GameRunner) {
    drive_until(runner, "empty stack", |runner| {
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    assert_eq!(runner.stack_names(), Vec::<String>::new());
}

/// Resolve objects until `len` of them are left on the stack, back at a priority window.
fn resolve_down_to(runner: &mut GameRunner, len: usize) {
    drive_until(runner, "resolved stack object", |runner| {
        runner.state().stack.len() == len
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
}

/// Pass until `player` holds priority with the stack unchanged.
fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    let stack = runner.stack_names();
    drive_until(
        runner,
        "priority hand-over",
        |runner| matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player),
    );
    assert_eq!(
        runner.stack_names(),
        stack,
        "nothing resolved in the hand-over"
    );
}

/// Finish the current turn and enter the next one, past its cleanup step (CR 514.2).
fn end_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    drive_until(runner, "next turn", |runner| {
        runner.state().turn_number > turn
    });
}

/// Go to combat and attack P1 with exactly `attackers`.
fn attack_with(runner: &mut GameRunner, attackers: &[ObjectId]) {
    drive_until(runner, "declare attackers", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        )
    });
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(P1)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("the attack is legal");
    let declared: BTreeSet<ObjectId> = runner
        .state()
        .combat
        .as_ref()
        .expect("reach: combat is under way")
        .attackers
        .iter()
        .map(|attacker| attacker.object_id)
        .collect();
    assert_eq!(
        declared,
        attackers.iter().copied().collect::<BTreeSet<_>>(),
        "reach: exactly these creatures were declared as attackers"
    );
}

/// Advance to Moku's "you may pay {1}" prompt and answer it.
fn answer_moku_payment(runner: &mut GameRunner, accept: bool) {
    drive_until(runner, "Moku's payment prompt", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        )
    });
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the payment answer is accepted");
}

// --- Reads ---

fn stats(runner: &GameRunner, id: ObjectId) -> (i32, i32) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside).expect("stored power"),
        object.toughness(Reader::Outside).expect("stored toughness"),
    )
}

fn has(runner: &GameRunner, id: ObjectId, keyword: Keyword) -> bool {
    runner.state().objects[&id].has_keyword(&keyword)
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

// --- Moku, Meandering Drummer ---

/// R1: Moku gets +2/+1 and every creature you control, Moku included, gains haste.
#[test]
fn moku_pumps_itself_and_gives_haste_to_creatures_you_control() {
    let mut scenario = board();
    let moku = moku(&mut scenario);
    let ally = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    let foe = vanilla(&mut scenario, P1, &SILVERCOAT_LION);
    let vehicle = crusher(&mut scenario, P0);
    let mana = lands(&mut scenario, P0, &[ManaColor::Blue, ManaColor::Red]);
    let opt = instant(&mut scenario, P0, "Opt", "{U}", OPT);
    let mut runner = scenario.build();

    runner.cast(opt).commit();
    assert_eq!(
        runner.stack_names(),
        ["Opt", "Moku, Meandering Drummer"],
        "the trigger goes on the stack above Opt"
    );
    answer_moku_payment(&mut runner, true);

    assert_eq!(
        runner.stack_names(),
        ["Opt"],
        "the trigger resolves before Opt"
    );
    assert!(runner.state().objects[&mana[1]].tapped, "{{1}} was paid");
    assert!(
        has(&runner, ally, Keyword::Haste),
        "creatures you control gain haste"
    );
    assert_eq!(stats(&runner, moku), (4, 3), "Moku gets +2/+1");
    assert!(
        has(&runner, moku, Keyword::Haste),
        "Moku is a creature you control"
    );
    assert_eq!(stats(&runner, ally), (2, 2), "only Moku gets +2/+1");
    assert_eq!(stats(&runner, foe), (2, 2));
    assert!(!has(&runner, foe, Keyword::Haste), "\"you control\"");
    assert!(!has(&runner, vehicle, Keyword::Haste), "\"creatures\"");
    assert_eq!(stats(&runner, vehicle), (6, 6));

    settle(&mut runner);
    assert_eq!(zone(&runner, opt), Zone::Graveyard);
    end_turn(&mut runner);
    assert_eq!(stats(&runner, moku), (2, 2), "until end of turn");
    assert!(!has(&runner, moku, Keyword::Haste), "until end of turn");
    assert!(!has(&runner, ally, Keyword::Haste), "until end of turn");
}

/// R1, decline branch: "If you do" governs both predicates.
#[test]
fn moku_does_nothing_when_the_payment_is_declined() {
    let mut scenario = board();
    let moku = moku(&mut scenario);
    let ally = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    let mana = lands(&mut scenario, P0, &[ManaColor::Blue, ManaColor::Red]);
    let opt = instant(&mut scenario, P0, "Opt", "{U}", OPT);
    let mut runner = scenario.build();

    runner.cast(opt).commit();
    answer_moku_payment(&mut runner, false);
    settle(&mut runner);

    assert_eq!(zone(&runner, opt), Zone::Graveyard);
    assert!(!runner.state().objects[&mana[1]].tapped, "nothing was paid");
    assert_eq!(stats(&runner, moku), (2, 2));
    assert!(!has(&runner, moku, Keyword::Haste));
    assert_eq!(stats(&runner, ally), (2, 2));
    assert!(!has(&runner, ally, Keyword::Haste));
}

/// R1q: "you cast" and "noncreature" are both read; (c) is the reach guard for (a) and (b).
#[test]
fn moku_triggers_only_for_your_noncreature_spells() {
    let mut scenario = board();
    let moku = moku(&mut scenario);
    let ally = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    lands(
        &mut scenario,
        P0,
        &[ManaColor::Blue, ManaColor::Red, ManaColor::Red],
    );
    lands(&mut scenario, P1, &[ManaColor::Blue]);
    let raiders = vanilla_in_hand(&mut scenario, P0, &MONSS_GOBLIN_RAIDERS);
    let my_opt = instant(&mut scenario, P0, "Opt", "{U}", OPT);
    let their_opt = instant(&mut scenario, P1, "Opt", "{U}", OPT);
    let mut runner = scenario.build();

    // (a) You cast a creature spell.
    runner.cast(raiders).commit();
    assert_eq!(runner.stack_names(), ["Mons's Goblin Raiders"]);
    settle(&mut runner);
    assert_eq!(zone(&runner, raiders), Zone::Battlefield);
    assert_eq!(stats(&runner, moku), (2, 2));
    assert!(!has(&runner, moku, Keyword::Haste));

    // (b) An opponent casts a noncreature spell.
    give_priority(&mut runner, P1);
    runner.cast(their_opt).commit();
    assert_eq!(runner.stack_names(), ["Opt"]);
    settle(&mut runner);
    assert_eq!(zone(&runner, their_opt), Zone::Graveyard);
    assert_eq!(stats(&runner, moku), (2, 2));
    assert!(!has(&runner, moku, Keyword::Haste));

    // (c) You cast a noncreature spell.
    runner.cast(my_opt).commit();
    assert_eq!(runner.stack_names(), ["Opt", "Moku, Meandering Drummer"]);
    answer_moku_payment(&mut runner, true);
    assert_eq!(stats(&runner, moku), (4, 3));
    assert!(has(&runner, ally, Keyword::Haste));
    settle(&mut runner);
}

/// R1b — CR 113.7a: "Destruction or removal of the source after that time won't affect the
/// ability." The second subject still gains haste when Moku is gone.
#[test]
fn moku_second_subject_gains_haste_after_moku_is_destroyed() {
    let mut scenario = board();
    let moku = moku(&mut scenario);
    let ally = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    lands(&mut scenario, P0, &[ManaColor::Blue, ManaColor::Red]);
    lands(&mut scenario, P1, &[ManaColor::Black, ManaColor::Black]);
    let opt = instant(&mut scenario, P0, "Opt", "{U}", OPT);
    let blade = instant(&mut scenario, P1, "Doom Blade", "{1}{B}", DOOM_BLADE);
    let mut runner = scenario.build();

    runner.cast(opt).commit();
    give_priority(&mut runner, P1);
    runner.cast(blade).target_object(moku).commit();
    assert_eq!(
        runner.stack_names(),
        ["Opt", "Moku, Meandering Drummer", "Doom Blade"]
    );
    resolve_down_to(&mut runner, 2);
    assert_eq!(
        zone(&runner, moku),
        Zone::Graveyard,
        "reach: Moku left before its trigger resolved"
    );

    answer_moku_payment(&mut runner, true);
    assert_eq!(runner.stack_names(), ["Opt"]);
    assert!(has(&runner, ally, Keyword::Haste));
    assert_eq!(stats(&runner, ally), (2, 2));
    settle(&mut runner);
}

// --- Wargling ---

/// R2: Wargling gets +1/+0 and every creature you control, Wargling included, gains trample.
#[test]
fn wargling_pumps_itself_and_gives_trample_to_creatures_you_control() {
    let mut scenario = board();
    let wargling = wargling(&mut scenario);
    let baloth = vanilla(&mut scenario, P0, &RUMBLING_BALOTH);
    let foe = vanilla(&mut scenario, P1, &SILVERCOAT_LION);
    let vehicle = crusher(&mut scenario, P0);
    lands(
        &mut scenario,
        P0,
        &[ManaColor::Green, ManaColor::Green, ManaColor::Green],
    );
    let late = vanilla_in_hand(&mut scenario, P0, &CENTAUR_COURSER);
    let mut runner = scenario.build();

    attack_with(&mut runner, &[wargling]);
    assert_eq!(runner.stack_names(), ["Wargling"]);
    settle(&mut runner);

    assert!(
        has(&runner, baloth, Keyword::Trample),
        "creatures you control gain trample"
    );
    assert_eq!(stats(&runner, baloth), (4, 4), "only Wargling gets +1/+0");
    assert_eq!(stats(&runner, wargling), (3, 2));
    assert!(
        has(&runner, wargling, Keyword::Trample),
        "Wargling is a creature you control"
    );
    assert!(!has(&runner, foe, Keyword::Trample), "\"you control\"");
    assert_eq!(stats(&runner, foe), (2, 2));
    assert!(!has(&runner, vehicle, Keyword::Trample), "\"creatures\"");
    assert_eq!(stats(&runner, vehicle), (6, 6));

    // CR 611.2c: the set was determined when the effect began.
    drive_until(&mut runner, "postcombat main", |runner| {
        runner.state().phase == Phase::PostCombatMain
            && matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0)
    });
    runner.cast(late).commit();
    settle(&mut runner);
    assert_eq!(zone(&runner, late), Zone::Battlefield);
    assert!(
        !has(&runner, late, Keyword::Trample),
        "a creature that entered after the resolution is not in the set"
    );
    assert!(
        has(&runner, baloth, Keyword::Trample),
        "reach: the effect is still in force"
    );

    end_turn(&mut runner);
    assert_eq!(stats(&runner, wargling), (2, 2), "until end of turn");
    assert!(!has(&runner, wargling, Keyword::Trample));
    assert!(!has(&runner, baloth, Keyword::Trample), "until end of turn");
}

/// R2, ruling: "It will not check again when it resolves, so the ability will resolve even if
/// you no longer control a creature with power 4 or greater."
#[test]
fn wargling_resolves_after_the_power_four_creature_is_destroyed() {
    let mut scenario = board();
    let wargling = wargling(&mut scenario);
    let baloth = vanilla(&mut scenario, P0, &RUMBLING_BALOTH);
    let courser = vanilla(&mut scenario, P0, &CENTAUR_COURSER);
    lands(&mut scenario, P1, &[ManaColor::Black, ManaColor::Black]);
    let blade = instant(&mut scenario, P1, "Doom Blade", "{1}{B}", DOOM_BLADE);
    let mut runner = scenario.build();

    attack_with(&mut runner, &[wargling]);
    assert_eq!(runner.stack_names(), ["Wargling"]);
    give_priority(&mut runner, P1);
    runner.cast(blade).target_object(baloth).commit();
    resolve_down_to(&mut runner, 1);
    assert_eq!(
        zone(&runner, baloth),
        Zone::Graveyard,
        "reach: the power-4 creature left before the trigger resolved"
    );
    assert_eq!(runner.stack_names(), ["Wargling"]);

    settle(&mut runner);
    assert_eq!(stats(&runner, courser), (3, 3));
    assert!(has(&runner, courser, Keyword::Trample));
    assert_eq!(stats(&runner, wargling), (3, 2));
    assert!(has(&runner, wargling, Keyword::Trample));
}

/// R2, ruling: without "a creature with power 4 or greater" the ability does not trigger at
/// all. The uncrewed Crusher (printed power 6) is not a creature.
#[test]
fn wargling_does_not_trigger_without_a_power_four_creature() {
    let mut scenario = board();
    let wargling = wargling(&mut scenario);
    let courser = vanilla(&mut scenario, P0, &CENTAUR_COURSER);
    crusher(&mut scenario, P0);
    let mut runner = scenario.build();

    attack_with(&mut runner, &[wargling]);
    assert_eq!(runner.stack_names(), Vec::<String>::new());
    assert_eq!(stats(&runner, wargling), (2, 2));
    assert_eq!(stats(&runner, courser), (3, 3));
    assert!(!has(&runner, wargling, Keyword::Trample));
    assert!(!has(&runner, courser, Keyword::Trample));
}

/// R2, "you control": an opponent's power-4 creature does not satisfy the condition.
#[test]
fn wargling_does_not_trigger_for_an_opponents_power_four_creature() {
    let mut scenario = board();
    let wargling = wargling(&mut scenario);
    let baloth = vanilla(&mut scenario, P1, &RUMBLING_BALOTH);
    let mut runner = scenario.build();

    attack_with(&mut runner, &[wargling]);
    assert_eq!(runner.stack_names(), Vec::<String>::new());
    assert_eq!(stats(&runner, wargling), (2, 2));
    assert_eq!(stats(&runner, baloth), (4, 4));
    assert!(!has(&runner, wargling, Keyword::Trample));
    assert!(!has(&runner, baloth, Keyword::Trample));
}

/// R2, "this creature attacks": another creature's attack does not trigger it.
#[test]
fn wargling_does_not_trigger_when_another_creature_attacks() {
    let mut scenario = board();
    let wargling = wargling(&mut scenario);
    let baloth = vanilla(&mut scenario, P0, &RUMBLING_BALOTH);
    let mut runner = scenario.build();

    attack_with(&mut runner, &[baloth]);
    assert_eq!(runner.stack_names(), Vec::<String>::new());
    assert_eq!(stats(&runner, wargling), (2, 2));
    assert_eq!(stats(&runner, baloth), (4, 4));
    assert!(!has(&runner, wargling, Keyword::Trample));
    assert!(!has(&runner, baloth, Keyword::Trample));
}

// --- Zealous Persecution ---

/// R3: your creatures get +1/+1 and your opponents' creatures get -1/-1.
#[test]
fn zealous_persecution_shrinks_the_opponents_creatures() {
    let mut scenario = board();
    let mine = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    let foe = vanilla(&mut scenario, P1, &SILVERCOAT_LION);
    let small_foe = vanilla(&mut scenario, P1, &MONSS_GOBLIN_RAIDERS);
    let my_vehicle = crusher(&mut scenario, P0);
    let their_vehicle = crusher(&mut scenario, P1);
    lands(&mut scenario, P0, &[ManaColor::White, ManaColor::Black]);
    let spell = instant(
        &mut scenario,
        P0,
        "Zealous Persecution",
        "{W}{B}",
        ZEALOUS_PERSECUTION,
    );
    let mut runner = scenario.build();

    runner.cast(spell).commit();
    settle(&mut runner);

    assert_eq!(
        stats(&runner, foe),
        (1, 1),
        "opponents' creatures get -1/-1"
    );
    // CR 704.5f: a creature with toughness 0 is put into its owner's graveyard.
    assert_eq!(zone(&runner, small_foe), Zone::Graveyard);
    assert_eq!(stats(&runner, mine), (3, 3), "your creatures get +1/+1");
    assert_eq!(stats(&runner, my_vehicle), (6, 6), "\"creatures\"");
    assert_eq!(stats(&runner, their_vehicle), (6, 6), "\"creatures\"");

    end_turn(&mut runner);
    assert_eq!(stats(&runner, mine), (2, 2), "until end of turn");
    assert_eq!(stats(&runner, foe), (2, 2), "until end of turn");
}

// --- Sigil Blessing ---

/// The target filter of Sigil Blessing's own pump, read off the built spell object.
fn sigil_target_filter(
    runner: &GameRunner,
    spell: ObjectId,
) -> engine::types::ability::TargetFilter {
    runner.state().objects[&spell]
        .abilities
        .iter()
        .find_map(|ability| match &*ability.effect {
            Effect::Pump { target, .. } => Some(target.clone()),
            _ => None,
        })
        .expect("Sigil Blessing parses to a targeted pump")
}

/// R4: the target gets +3/+3 and your *other* creatures get +1/+1.
#[test]
fn sigil_blessing_pumps_the_target_and_your_other_creatures() {
    let mut scenario = board();
    let target = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    let other = vanilla(&mut scenario, P0, &CENTAUR_COURSER);
    let foe = vanilla(&mut scenario, P1, &SILVERCOAT_LION);
    let vehicle = crusher(&mut scenario, P0);
    lands(&mut scenario, P0, &[ManaColor::Green, ManaColor::White]);
    let spell = instant(
        &mut scenario,
        P0,
        "Sigil Blessing",
        "{G}{W}",
        SIGIL_BLESSING,
    );
    let mut runner = scenario.build();

    let filter = sigil_target_filter(&runner, spell);
    let legal: BTreeSet<TargetRef> = find_legal_targets(runner.state(), &filter, P0, spell)
        .into_iter()
        .collect();
    assert_eq!(
        legal,
        BTreeSet::from([TargetRef::Object(target), TargetRef::Object(other)]),
        "\"target creature you control\": not the Vehicle, not the opponent's creature"
    );

    runner.cast(spell).target_object(target).commit();
    settle(&mut runner);

    assert_eq!(
        stats(&runner, target),
        (5, 5),
        "+3/+3 only: the target is not one of the \"other creatures\""
    );
    assert_eq!(stats(&runner, other), (4, 4), "other creatures get +1/+1");
    assert_eq!(stats(&runner, foe), (2, 2), "\"you control\"");
    assert_eq!(stats(&runner, vehicle), (6, 6), "\"creatures\"");

    end_turn(&mut runner);
    assert_eq!(stats(&runner, target), (2, 2), "until end of turn");
    assert_eq!(stats(&runner, other), (3, 3), "until end of turn");
}

/// R4b, ruling: "If the targeted creature becomes an illegal target by the time Sigil Blessing
/// resolves, the entire spell won't resolve. Your other creatures won't get +1/+1." (CR 608.2b)
#[test]
fn sigil_blessing_does_nothing_when_its_target_becomes_illegal() {
    let mut scenario = board();
    let target = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    let other = vanilla(&mut scenario, P0, &CENTAUR_COURSER);
    lands(&mut scenario, P0, &[ManaColor::Green, ManaColor::White]);
    lands(
        &mut scenario,
        P1,
        &[
            ManaColor::Blue,
            ManaColor::Blue,
            ManaColor::Blue,
            ManaColor::Blue,
        ],
    );
    let spell = instant(
        &mut scenario,
        P0,
        "Sigil Blessing",
        "{G}{W}",
        SIGIL_BLESSING,
    );
    let ray = instant(
        &mut scenario,
        P1,
        "Ray of Command",
        "{3}{U}",
        RAY_OF_COMMAND,
    );
    let mut runner = scenario.build();

    runner.cast(spell).target_object(target).commit();
    give_priority(&mut runner, P1);
    runner.cast(ray).target_object(target).commit();
    assert_eq!(runner.stack_names(), ["Sigil Blessing", "Ray of Command"]);
    resolve_down_to(&mut runner, 1);
    assert_eq!(runner.stack_names(), ["Sigil Blessing"]);
    assert_eq!(
        runner.state().objects[&target].controller,
        P1,
        "reach: the target is no longer a creature you control"
    );

    settle(&mut runner);
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    assert_eq!(zone(&runner, target), Zone::Battlefield);
    assert_eq!(runner.state().objects[&target].controller, P1);
    assert_eq!(stats(&runner, target), (2, 2), "no +3/+3");
    assert_eq!(stats(&runner, other), (3, 3), "no +1/+1");
}

// --- Agrus Kos, Wojek Veteran ---

/// R6: attacking red creatures get +2/+0 and attacking white creatures get +0/+2. Ruling:
/// "Attacking creatures (including Agrus Kos) that are both red and white get +2/+2 until end
/// of turn."
#[test]
fn agrus_kos_pumps_red_and_white_attackers_separately() {
    let mut scenario = board();
    let agrus = agrus_kos(&mut scenario);
    let red = vanilla(&mut scenario, P0, &GRAY_OGRE);
    let white = vanilla(&mut scenario, P0, &SILVERCOAT_LION);
    let green = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    let red_home = vanilla(&mut scenario, P0, &GRAY_OGRE);
    let white_home = vanilla(&mut scenario, P0, &SILVERCOAT_LION);
    let mut runner = scenario.build();

    attack_with(&mut runner, &[agrus, red, white, green]);
    assert_eq!(runner.stack_names(), ["Agrus Kos, Wojek Veteran"]);
    settle(&mut runner);

    assert_eq!(stats(&runner, white), (2, 4), "attacking white: +0/+2");
    assert_eq!(stats(&runner, red), (4, 2), "attacking red: +2/+0");
    assert_eq!(stats(&runner, agrus), (5, 5), "both colors: +2/+2");
    assert_eq!(stats(&runner, green), (2, 2), "neither color");
    assert_eq!(stats(&runner, red_home), (2, 2), "\"attacking\"");
    assert_eq!(stats(&runner, white_home), (2, 2), "\"attacking\"");

    end_turn(&mut runner);
    assert_eq!(stats(&runner, white), (2, 2), "until end of turn");
    assert_eq!(stats(&runner, red), (2, 2), "until end of turn");
    assert_eq!(stats(&runner, agrus), (3, 3), "until end of turn");
}

/// R6, "Agrus Kos attacks": other creatures' attacks do not trigger it.
#[test]
fn agrus_kos_does_not_trigger_when_only_others_attack() {
    let mut scenario = board();
    let agrus = agrus_kos(&mut scenario);
    let piker = vanilla(&mut scenario, P0, &GOBLIN_PIKER);
    let lion = vanilla(&mut scenario, P0, &SILVERCOAT_LION);
    let mut runner = scenario.build();

    attack_with(&mut runner, &[piker, lion]);
    assert_eq!(runner.stack_names(), Vec::<String>::new());
    assert_eq!(stats(&runner, piker), (2, 1));
    assert_eq!(stats(&runner, lion), (2, 2));
    assert_eq!(stats(&runner, agrus), (3, 3));
}

// --- Optimus Prime, Inspiring Leader ---

/// R7: only Optimus becomes a 6/6 Construct; creatures you control gain trample.
#[test]
fn optimus_prime_animates_itself_and_gives_trample_to_creatures_you_control() {
    let mut scenario = board();
    let optimus = scenario
        .add_creature_from_oracle(P0, "Optimus Prime, Inspiring Leader", 4, 5, OPTIMUS_PRIME)
        .as_artifact_creature()
        .with_subtypes(vec!["Autobot"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}{W}"))
        .as_legendary()
        .id();
    let ally = vanilla(&mut scenario, P0, &GRIZZLY_BEARS);
    let foe = vanilla(&mut scenario, P1, &SILVERCOAT_LION);
    let vehicle = crusher(&mut scenario, P0);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    // A game takes this vocabulary from the card database; a scenario starts without it, and
    // "becomes a Construct" removes only the subtypes listed here.
    runner.state_mut().all_creature_types =
        ["Autobot", "Bear", "Construct"].map(String::from).to_vec();

    runner.activate(optimus, 1).resolve();
    settle(&mut runner);

    assert!(
        has(&runner, ally, Keyword::Trample),
        "creatures you control gain trample"
    );
    assert_eq!(stats(&runner, ally), (2, 2), "only Optimus becomes 6/6");
    assert_eq!(
        runner.state().objects[&ally].card_types.subtypes,
        ["Bear"],
        "only Optimus becomes a Construct"
    );
    assert_eq!(stats(&runner, optimus), (6, 6));
    assert_eq!(
        runner.state().objects[&optimus].card_types.subtypes,
        ["Construct"]
    );
    assert!(
        has(&runner, optimus, Keyword::Trample),
        "Optimus is a creature you control"
    );
    assert!(!has(&runner, foe, Keyword::Trample), "\"you control\"");
    assert!(!has(&runner, vehicle, Keyword::Trample), "\"creatures\"");
    assert_eq!(stats(&runner, vehicle), (6, 6));

    end_turn(&mut runner);
    assert_eq!(stats(&runner, optimus), (4, 5), "until end of turn");
    assert_eq!(
        runner.state().objects[&optimus].card_types.subtypes,
        ["Autobot"]
    );
    assert!(!has(&runner, optimus, Keyword::Trample));
    assert!(!has(&runner, ally, Keyword::Trample), "until end of turn");
}
