//! "If that spell is/was <predicate>" in a cast trigger reads the spell the trigger event names
//! (CR 608.2c + CR 603.2), through its last known information once it has left the stack
//! (CR 608.2h + CR 400.7). Toph, Hardheaded Teacher ("is a Lesson") and Jenson Carthalion, Druid
//! Exile ("was all colors"); every card is built from its verbatim Oracle text at test time.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const TOPH: &str = "When Toph enters, you may discard a card. If you do, return target instant or sorcery card from your graveyard to your hand.\nWhenever you cast a spell, earthbend 1. If that spell is a Lesson, put an additional +1/+1 counter on that land. (Target land you control becomes a 0/0 creature with haste that's still a land. Put a +1/+1 counter on it. When it dies or is exiled, return it to the battlefield tapped.)";
const JENSON: &str = "Whenever you cast a multicolored spell, scry 1. If that spell was all colors, create a 4/4 white Angel creature token with flying and vigilance.\n{5}, {T}: Add {W}{U}{B}{R}{G}.";
const ELEMENTAL_SUMMONING: &str = "Create a 4/4 blue and red Elemental creature token.";
const DIVINATION: &str = "Draw two cards.";
const COUNTERSPELL: &str = "Counter target spell.";
const MOONLACE: &str = "Target spell or permanent becomes colorless.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const YORE_TILLER_NEPHILIM: &str = "Whenever this creature attacks, return target creature card from your graveyard to the battlefield tapped and attacking.";

fn pool(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|&t| ManaUnit::new(t, ObjectId(0), false, vec![]))
        .collect()
}

fn scenario() -> GameScenario {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Island", "Island", "Island"]);
    sc
}

/// Toph, Hardheaded Teacher ({2}{R}{G}, Legendary Creature — Human Warrior Ally, 3/4) and the
/// only land P0 controls.
fn add_toph_and_land(sc: &mut GameScenario) -> ObjectId {
    let mut toph = sc.add_creature(P0, "Toph, Hardheaded Teacher", 3, 4);
    toph.as_legendary()
        .with_subtypes(vec!["Human", "Warrior", "Ally"])
        .from_oracle_text(TOPH)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}{G}"));
    sc.add_basic_land(P0, ManaColor::Green)
}

/// Elemental Summoning ({3}{U/R}{U/R}, Sorcery — Lesson).
fn add_elemental_summoning(sc: &mut GameScenario) -> ObjectId {
    let mut b =
        sc.add_spell_to_hand_from_oracle(P0, "Elemental Summoning", false, ELEMENTAL_SUMMONING);
    b.with_subtypes(vec!["Lesson"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U/R}{U/R}"));
    b.id()
}

/// Mana for Elemental Summoning: the hybrid symbols are paid with one blue and one red.
fn elemental_summoning_mana() -> Vec<ManaUnit> {
    pool(&[
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Blue,
        ManaType::Red,
    ])
}

fn plus_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn is_creature(state: &GameState, id: ObjectId) -> bool {
    state.objects[&id]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

/// Battlefield objects `player` controls that have `subtype`.
fn controlled_with_subtype(state: &GameState, player: PlayerId, subtype: &str) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &state.objects[id];
            obj.controller == player && obj.card_types.subtypes.iter().any(|s| s == subtype)
        })
        .collect()
}

/// Pass priority until the stack is empty or a non-priority decision appears; returns the state.
fn drain(runner: &mut GameRunner) -> WaitingFor {
    for _ in 0..40 {
        if runner.state().stack.is_empty() {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => return other,
        }
    }
    runner.state().waiting_for.clone()
}

/// R1: a non-Lesson spell gets only earthbend's own counter.
#[test]
fn toph_non_lesson_cast_puts_only_earthbends_counter() {
    let mut sc = scenario();
    let land = add_toph_and_land(&mut sc);
    sc.with_mana_pool(
        P0,
        pool(&[ManaType::Colorless, ManaType::Colorless, ManaType::Blue]),
    );
    let mut b = sc.add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION);
    b.with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"));
    let divination = b.id();
    let mut runner = sc.build();

    let outcome = runner.cast(divination).target_object(land).resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution completed: {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    assert_eq!(
        outcome.hand_drawn(P0),
        2,
        "reach guard: Divination resolved"
    );
    assert!(
        is_creature(outcome.state(), land),
        "reach guard: earthbend animated the land"
    );
    assert_eq!(
        plus_counters(outcome.state(), land),
        1,
        "Divination is not a Lesson: no additional counter"
    );
}

/// R2: a Lesson spell gets the additional counter.
#[test]
fn toph_lesson_cast_puts_the_additional_counter() {
    let mut sc = scenario();
    let land = add_toph_and_land(&mut sc);
    sc.with_mana_pool(P0, elemental_summoning_mana());
    let lesson = add_elemental_summoning(&mut sc);
    let mut runner = sc.build();

    let outcome = runner.cast(lesson).target_object(land).resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution completed: {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        controlled_with_subtype(outcome.state(), P0, "Elemental").len(),
        1,
        "reach guard: Elemental Summoning resolved"
    );
    assert!(is_creature(outcome.state(), land));
    assert_eq!(
        plus_counters(outcome.state(), land),
        2,
        "earthbend's counter plus the additional one for a Lesson"
    );
}

/// R3: the Lesson is countered before Toph's trigger resolves and the additional counter still
/// happens. The card is a Lesson in both zones, so this does not show which one was read;
/// `jenson_reads_a_countered_spell_as_it_left_the_stack` does.
#[test]
fn toph_counts_a_countered_lesson() {
    let mut sc = scenario();
    let land = add_toph_and_land(&mut sc);
    sc.with_mana_pool(P0, elemental_summoning_mana());
    sc.with_mana_pool(P1, pool(&[ManaType::Blue, ManaType::Blue]));
    let lesson = add_elemental_summoning(&mut sc);
    let mut b = sc.add_spell_to_hand_from_oracle(P1, "Counterspell", true, COUNTERSPELL);
    b.with_mana_cost(parse_mtgjson_mana_cost("{U}{U}"));
    let counterspell = b.id();
    let mut runner = sc.build();

    let _ = runner.cast(lesson).target_object(land).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the Lesson and Toph's trigger are on the stack"
    );
    runner.act(GameAction::PassPriority).expect("P0 passes");
    let _ = runner.cast(counterspell).target_object(lesson).commit();
    assert_eq!(
        runner.state().stack.len(),
        3,
        "Counterspell is above Toph's pending trigger"
    );
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the Lesson left the stack and Toph's trigger is still pending"
    );
    assert_eq!(plus_counters(runner.state(), land), 0);
    let waiting = drain(&mut runner);

    assert!(
        matches!(waiting, WaitingFor::Priority { .. }),
        "resolution completed: {waiting:?}"
    );
    assert_eq!(
        runner.state().objects[&lesson].zone,
        Zone::Graveyard,
        "reach guard: the Lesson was countered"
    );
    assert!(
        controlled_with_subtype(runner.state(), P0, "Elemental").is_empty(),
        "reach guard: the countered Lesson made no token"
    );
    assert!(is_creature(runner.state(), land));
    assert_eq!(
        plus_counters(runner.state(), land),
        2,
        "the countered spell was a Lesson"
    );
}

/// R4: each trigger reads its own spell. Lightning Bolt is cast in response to the Lesson's
/// trigger: the Bolt's trigger adds only earthbend's counter, the Lesson's adds two more
/// (earthbending an already-animated land, ruling 6).
#[test]
fn toph_each_trigger_reads_its_own_spell() {
    let mut sc = scenario();
    let land = add_toph_and_land(&mut sc);
    sc.with_mana_pool(P0, elemental_summoning_mana());
    let lesson = add_elemental_summoning(&mut sc);
    let mut b = sc.add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT);
    b.with_mana_cost(parse_mtgjson_mana_cost("{R}"));
    let bolt = b.id();
    let mut runner = sc.build();

    let _ = runner.cast(lesson).target_object(land).commit();
    assert_eq!(runner.state().stack.len(), 2);
    // The Bolt's mana arrives only now, so paying the Lesson cannot spend it.
    let _ = runner
        .state_mut()
        .add_mana_to_pool(P0, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    let _ = runner
        .cast(bolt)
        .target_player(P1)
        .target_object(land)
        .commit();
    assert_eq!(
        runner.state().stack.len(),
        4,
        "Lesson, its trigger, Bolt, the Bolt's trigger"
    );

    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        3,
        "reach guard: only the Bolt's trigger resolved"
    );
    assert!(is_creature(runner.state(), land));
    assert_eq!(
        plus_counters(runner.state(), land),
        1,
        "Lightning Bolt is not a Lesson"
    );

    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution completed: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        17,
        "reach guard: Lightning Bolt resolved"
    );
    assert_eq!(
        controlled_with_subtype(runner.state(), P0, "Elemental").len(),
        1,
        "reach guard: Elemental Summoning resolved"
    );
    assert_eq!(
        plus_counters(runner.state(), land),
        3,
        "1 from the Bolt's trigger, 1 + 1 from the Lesson's"
    );
}

/// Jenson Carthalion, Druid Exile ({G}{W}, Legendary Creature — Human Druid, 2/2).
fn add_jenson(sc: &mut GameScenario) {
    let mut jenson = sc.add_creature(P0, "Jenson Carthalion, Druid Exile", 2, 2);
    jenson
        .as_legendary()
        .with_subtypes(vec!["Human", "Druid"])
        .from_oracle_text(JENSON)
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{W}"));
}

/// Fusion Elemental ({W}{U}{B}{R}{G}, Creature — Elemental, 8/8).
fn add_fusion_elemental(sc: &mut GameScenario) -> ObjectId {
    let mut b = sc.add_creature_to_hand(P0, "Fusion Elemental", 8, 8);
    b.with_subtypes(vec!["Elemental"])
        .with_mana_cost(parse_mtgjson_mana_cost("{W}{U}{B}{R}{G}"));
    b.id()
}

const WUBRG: [ManaType; 5] = [
    ManaType::White,
    ManaType::Blue,
    ManaType::Black,
    ManaType::Red,
    ManaType::Green,
];

/// Jenson on the battlefield, `spell` cast; drives to the scry prompt, answers it, finishes the
/// stack and returns the Angels P0 then controls.
fn jenson_cast(stage: impl FnOnce(&mut GameScenario) -> ObjectId, mana: &[ManaType]) -> usize {
    let mut sc = scenario();
    add_jenson(&mut sc);
    sc.with_mana_pool(P0, pool(mana));
    let spell = stage(&mut sc);
    let mut runner = sc.build();

    let _ = runner.cast(spell).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the spell and Jenson's trigger are on the stack"
    );
    let waiting = drain(&mut runner);
    assert!(
        matches!(waiting, WaitingFor::ScryChoice { .. }),
        "reach guard: Jenson's trigger resolved to its scry, got {waiting:?}"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("scry");
    let waiting = drain(&mut runner);
    assert!(
        matches!(waiting, WaitingFor::Priority { .. }),
        "resolution completed: {waiting:?}"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Battlefield,
        "reach guard: the spell resolved"
    );
    let angels = controlled_with_subtype(runner.state(), P0, "Angel");
    for angel in &angels {
        let obj = &runner.state().objects[angel];
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(4), Some(4))
        );
    }
    angels.len()
}

/// R6: CR 105.1 + CR 105.2: Fusion Elemental ({W}{U}{B}{R}{G}) is all five colors, so the
/// Angel is created after the scry prompt.
#[test]
fn jenson_creates_the_angel_for_an_all_color_spell() {
    let angels = jenson_cast(add_fusion_elemental, &WUBRG);
    assert_eq!(angels, 1, "one 4/4 Angel for an all-color spell");
}

/// R6: Yore-Tiller Nephilim ({W}{U}{B}{R}) is multicolored (Jenson triggers and scries) but not
/// all colors, so no Angel.
#[test]
fn jenson_creates_no_angel_for_a_four_color_spell() {
    let angels = jenson_cast(
        |sc| {
            let mut b = sc.add_creature_to_hand_from_oracle(
                P0,
                "Yore-Tiller Nephilim",
                2,
                2,
                YORE_TILLER_NEPHILIM,
            );
            b.with_subtypes(vec!["Nephilim"])
                .with_mana_cost(parse_mtgjson_mana_cost("{W}{U}{B}{R}"));
            b.id()
        },
        &[
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
        ],
    );
    assert_eq!(angels, 0, "four colors are not all colors");
}

/// CR 608.2h + CR 400.7 + CR 105.2c: Fusion Elemental is all colors when cast, Moonlace makes
/// the spell colorless, and Counterspell counters it before Jenson's trigger resolves. The
/// trigger reads the spell as it left the stack (colorless), not as it was cast or as the card
/// now in the graveyard (both all colors): scry, no Angel.
#[test]
fn jenson_reads_a_countered_spell_as_it_left_the_stack() {
    let mut sc = scenario();
    add_jenson(&mut sc);
    let mut mana = pool(&WUBRG);
    mana.extend(pool(&[ManaType::Blue]));
    sc.with_mana_pool(P0, mana);
    sc.with_mana_pool(P1, pool(&[ManaType::Blue, ManaType::Blue]));
    let elemental = add_fusion_elemental(&mut sc);
    let mut b = sc.add_spell_to_hand_from_oracle(P0, "Moonlace", true, MOONLACE);
    b.with_mana_cost(parse_mtgjson_mana_cost("{U}"));
    let moonlace = b.id();
    let mut b = sc.add_spell_to_hand_from_oracle(P1, "Counterspell", true, COUNTERSPELL);
    b.with_mana_cost(parse_mtgjson_mana_cost("{U}{U}"));
    let counterspell = b.id();
    let mut runner = sc.build();

    let _ = runner.cast(elemental).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the spell and Jenson's trigger are on the stack"
    );
    assert_eq!(
        runner.state().objects[&elemental].color.len(),
        5,
        "reach guard: all colors as cast"
    );
    let _ = runner.cast(moonlace).target_object(elemental).commit();
    runner.resolve_top();
    assert!(
        runner.state().objects[&elemental].color.is_empty(),
        "reach guard: the spell is colorless on the stack"
    );
    assert_eq!(runner.state().stack.len(), 2);

    runner.act(GameAction::PassPriority).expect("P0 passes");
    let _ = runner.cast(counterspell).target_object(elemental).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: Jenson's trigger is still pending"
    );
    assert_eq!(runner.state().objects[&elemental].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&elemental].color.len(),
        5,
        "reach guard: the graveyard card is all colors again"
    );

    let waiting = drain(&mut runner);
    assert!(
        matches!(waiting, WaitingFor::ScryChoice { .. }),
        "reach guard: Jenson's trigger resolved to its scry, got {waiting:?}"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("scry");
    let waiting = drain(&mut runner);
    assert!(
        matches!(waiting, WaitingFor::Priority { .. }),
        "resolution completed: {waiting:?}"
    );
    assert!(runner.state().stack.is_empty());
    assert!(
        controlled_with_subtype(runner.state(), P0, "Angel").is_empty(),
        "the spell left the stack colorless: no Angel"
    );
    for spell in [elemental, moonlace, counterspell] {
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    }
}
