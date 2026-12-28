//! Counter-count quantities summed over a population of objects (CR 122.1).
//!
//! "for each +1/+1 counter on creatures you control", "the number of counters
//! on permanents you control", "for each lore counter among Sagas you control":
//! the count of counters of the named kind (every kind when untyped) on every
//! object the population names (`QuantityRef::CountersOnObjects`). Each test
//! drives the real pipeline on a card staged from its verbatim Oracle text
//! (MTGJSON `AtomicCards.json`) — except the self-spell cost static, which no
//! printed card phrases this way — one per production route that reads the count:
//! an activated cost rider, a self-spell cost static, a per-recipient
//! continuous P/T, an enters-with replacement, resolution effects, a where-X,
//! and a target-filter quantity.

use engine::ai_support::legal_actions;
use engine::game::casting::can_activate_ability_now;
use engine::game::combat::{build_declare_attackers_waiting_for, AttackTarget};
use engine::game::derived::derive_display_state;
use engine::game::effects::attach::attach_to;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::game_state::{CastPaymentMode, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const DEEPWOOD_DENIZEN: &str = "Vigilance (Attacking doesn't cause this creature to tap.)\n{5}{G}, {T}: Draw a card. This ability costs {1} less to activate for each +1/+1 counter on creatures you control.";
const IMMACULATE_MAGISTRATE: &str =
    "{T}: Put a +1/+1 counter on target creature for each Elf you control.";
const GLEAM_OF_AUTHORITY: &str = "Enchant creature\nEnchanted creature gets +1/+1 for each +1/+1 counter on other creatures you control.\nEnchanted creature has vigilance and \"{W}, {T}: Bolster 1.\" (To bolster 1, choose a creature with the least toughness among creatures you control and put a +1/+1 counter on it.)";
const BATTLEGROWTH: &str = "Put a +1/+1 counter on target creature.";
const BIOESSENCE_HYDRA: &str = "Trample\nThis creature enters with a +1/+1 counter on it for each loyalty counter on planeswalkers you control.\nWhenever one or more loyalty counters are put on planeswalkers you control, put that many +1/+1 counters on this creature.";
const ASCENDANT_ACOLYTE: &str = "This creature enters with a +1/+1 counter on it for each +1/+1 counter among other creatures you control.\nAt the beginning of your upkeep, double the number of +1/+1 counters on this creature.";
const CHONG_AND_LILY: &str = "Whenever one or more Bards you control attack, choose one —\n• Put a lore counter on each of any number of target Sagas you control.\n• Creatures you control get +1/+0 until end of turn for each lore counter among Sagas you control.";
const SPARAS_BODYGUARD: &str = "When Spara's Bodyguard enters the battlefield, you may choose a creature card in your hand. If you do, it perpetually gains \"This creature enters the battlefield with an additional shield counter on it.\" Otherwise, put a shield counter on Spara's Bodyguard. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)\nAt the beginning of each combat, Spara's Bodyguard gets +1/+1 until end of turn for each shield counter among other creatures you control.";
const MOIRA_BROWN: &str = "When Moira Brown enters, create a colorless Book Equipment artifact token named Wasteland Survival Guide with \"Equipped creature gets +1/+1 for each quest counter among permanents you control\" and equip {1}.\nWhenever you attack, put a quest counter on target nonland permanent you control.";
const HYDRA_TRAINER: &str = "You may exert this creature as it attacks. When you do, target creature gets +X/+X until end of turn, where X is the number of counters on permanents you control. (An exerted creature won't untap during your next untap step.)\n{2}{G}: Adapt 2. (If this creature has no +1/+1 counters on it, put two +1/+1 counters on it.)";
const DIMENSION_X_PIZZASAUR: &str = "When this creature enters, put two +1/+1 counters on target creature. When you do, destroy up to one target creature with mana value less than or equal to the number of counters among permanents you control.\n{2}, {T}, Sacrifice this creature: You gain 3 life and each opponent loses 3 life.";
/// Not a printed card: the self-spell cost static over the same census, so the
/// spell-cost route is exercised with the population grammar.
const POPULATION_DISCOUNT_SPELL: &str =
    "This spell costs {1} less to cast for each +1/+1 counter on creatures you control.";

fn units(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|ty| ManaUnit::new(*ty, ObjectId(0), false, vec![]))
        .collect()
}

fn green_plus_colorless(colorless: usize) -> Vec<ManaType> {
    std::iter::once(ManaType::Green)
        .chain(std::iter::repeat_n(ManaType::Colorless, colorless))
        .collect()
}

fn pool(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].mana_pool.total()
}

fn set_pool(runner: &mut GameRunner, player: PlayerId, types: &[ManaType]) {
    let state = runner.state_mut();
    state.players[player.0 as usize].mana_pool.clear();
    for unit in units(types) {
        let _ = state.add_mana_to_pool(player, unit);
    }
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn add_counters(runner: &mut GameRunner, id: ObjectId, kind: CounterType, n: u32) {
    *runner
        .state_mut()
        .objects
        .get_mut(&id)
        .unwrap()
        .counters_mut(Reader::Outside)
        .entry(kind)
        .or_insert(0) += n;
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (i32, i32) {
    let obj = &runner.state().objects[&id];
    (
        obj.power(Reader::Outside).unwrap_or(0),
        obj.toughness(Reader::Outside).unwrap_or(0),
    )
}

fn hand_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn seed_library(scenario: &mut GameScenario, player: PlayerId) {
    for name in ["Library A", "Library B", "Library C"] {
        scenario.add_card_to_library_top(player, name);
    }
}

/// Pass priority and answer every prompt on the way until the stack is empty,
/// declaring `targets` (in order) at each target prompt.
fn drive_to_empty_stack(runner: &mut GameRunner, targets: &[ObjectId]) {
    let mut targets = targets.iter();
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                let target = targets.next().expect("a declared target for this prompt");
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(*target)],
                    })
                    .expect("declared target accepted");
            }
            WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).expect("pay from pool");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("the stack never emptied");
}

// ── Deepwood Denizen: activated self cost rider (CR 601.2f + CR 602.2b) ──────

struct DeepwoodBoard {
    runner: GameRunner,
    deepwood: ObjectId,
}

/// Deepwood Denizen with `own` +1/+1 counters, plus P0 / P1 creatures carrying
/// the given counters. Libraries are seeded so the draw resolves.
fn deepwood_board(own: u32, p0_others: &[(CounterType, u32)], p1: &[u32]) -> DeepwoodBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let deepwood = scenario
        .add_creature(P0, "Deepwood Denizen", 3, 2)
        .with_subtypes(vec!["Elf", "Warrior"])
        .from_oracle_text_with_keywords(&["Vigilance"], DEEPWOOD_DENIZEN)
        .id();
    scenario.with_counter(deepwood, CounterType::Plus1Plus1, own);
    for (i, (kind, n)) in p0_others.iter().enumerate() {
        let id = scenario.add_creature(P0, &format!("Ally {i}"), 5, 5).id();
        scenario.with_counter(id, kind.clone(), *n);
    }
    for (i, n) in p1.iter().enumerate() {
        let id = scenario.add_creature(P1, &format!("Foe {i}"), 2, 2).id();
        scenario.with_counter(id, CounterType::Plus1Plus1, *n);
    }
    seed_library(&mut scenario, P0);
    seed_library(&mut scenario, P1);
    let runner = scenario.build();
    assert!(
        runner.state().objects[&deepwood].abilities[0]
            .cost_reduction
            .is_some(),
        "reach guard: the cost rider is parsed onto the draw ability"
    );
    DeepwoodBoard { runner, deepwood }
}

fn deepwood_offered(board: &DeepwoodBoard) -> bool {
    let by_gate = can_activate_ability_now(board.runner.state(), P0, board.deepwood, 0);
    let by_actions = legal_actions(board.runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index: 0, .. } if *source_id == board.deepwood
        )
    });
    assert_eq!(by_gate, by_actions, "the gate and the legal actions agree");
    by_gate
}

/// CR 601.2f + CR 602.2b + CR 122.1: one +1/+1 counter on Deepwood and two
/// on another creature you control reduce {5}{G} to {2}{G}; three mana pays it,
/// the ability resolves and draws.
#[test]
fn deepwood_denizen_counts_counters_on_every_creature_you_control() {
    let mut board = deepwood_board(1, &[(CounterType::Plus1Plus1, 2)], &[]);
    set_pool(&mut board.runner, P0, &green_plus_colorless(2));
    assert!(deepwood_offered(&board));
    let hand_before = hand_len(&board.runner, P0);

    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.deepwood,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("{2}{G} is affordable from [G, C, C]");
    drive_to_empty_stack(&mut board.runner, &[]);

    assert_eq!(pool(&board.runner, P0), 0, "exactly {{2}}{{G}} was paid");
    assert!(board.runner.state().objects[&board.deepwood].tapped);
    assert_eq!(hand_len(&board.runner, P0), hand_before + 1, "drew a card");
}

/// The same board with two mana: {2}{G} is not affordable, so the ability
/// is not offered; one more mana makes it so (reach guard).
#[test]
fn deepwood_denizen_is_not_offered_below_the_reduced_cost() {
    let mut board = deepwood_board(1, &[(CounterType::Plus1Plus1, 2)], &[]);
    set_pool(&mut board.runner, P0, &green_plus_colorless(1));
    assert!(!deepwood_offered(&board));
    set_pool(&mut board.runner, P0, &green_plus_colorless(2));
    assert!(
        deepwood_offered(&board),
        "reach guard: {{2}}{{G}} with three mana"
    );
}

/// CR 109.5: "you control" — an opponent's creature's counters do not
/// reduce the cost.
#[test]
fn deepwood_denizen_ignores_counters_on_opponents_creatures() {
    let mut board = deepwood_board(0, &[], &[5]);
    set_pool(&mut board.runner, P0, &green_plus_colorless(2));
    assert!(
        !deepwood_offered(&board),
        "the opponent's five counters must not reduce {{5}}{{G}}"
    );
    set_pool(&mut board.runner, P0, &green_plus_colorless(5));
    assert!(
        deepwood_offered(&board),
        "reach guard: the full cost is payable"
    );
}

/// CR 122.1: only +1/+1 counters count. -1/-1 counters on a separate
/// permanent (so CR 704.5q does not annihilate them) are a different kind.
#[test]
fn deepwood_denizen_ignores_other_counter_kinds() {
    let mut board = deepwood_board(1, &[(CounterType::Minus1Minus1, 3)], &[]);
    set_pool(&mut board.runner, P0, &green_plus_colorless(1));
    assert!(
        !deepwood_offered(&board),
        "-1/-1 counters must not reduce the cost"
    );
    set_pool(&mut board.runner, P0, &green_plus_colorless(4));
    assert!(
        deepwood_offered(&board),
        "reach guard: {{4}}{{G}} is payable"
    );
}

/// CR 118.7a: a generic reduction cannot reduce the colored component —
/// seven counters still leave {G}.
#[test]
fn deepwood_denizen_reduction_floors_at_the_colored_pip() {
    let mut board = deepwood_board(3, &[(CounterType::Plus1Plus1, 4)], &[]);
    set_pool(&mut board.runner, P0, &[ManaType::Colorless; 6]);
    assert!(
        !deepwood_offered(&board),
        "colorless mana alone cannot pay the {{G}}"
    );
    set_pool(&mut board.runner, P0, &[ManaType::Green]);
    assert!(
        deepwood_offered(&board),
        "{{G}} alone pays the floored cost"
    );
}

/// CR 601.2f: the count is read live when the cost is determined, so
/// counters added by Immaculate Magistrate make the ability affordable.
#[test]
fn deepwood_denizen_cost_tracks_counters_added_before_activation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let deepwood = scenario
        .add_creature(P0, "Deepwood Denizen", 3, 2)
        .with_subtypes(vec!["Elf", "Warrior"])
        .from_oracle_text_with_keywords(&["Vigilance"], DEEPWOOD_DENIZEN)
        .id();
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Immaculate Magistrate", 2, 2, IMMACULATE_MAGISTRATE)
        .with_subtypes(vec!["Elf", "Shaman"])
        .id();
    seed_library(&mut scenario, P0);
    let mut runner = scenario.build();
    set_pool(&mut runner, P0, &green_plus_colorless(3));
    assert!(!can_activate_ability_now(runner.state(), P0, deepwood, 0));

    runner
        .act(GameAction::ActivateAbility {
            source_id: magistrate,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Magistrate activates");
    drive_to_empty_stack(&mut runner, &[deepwood]);
    assert_eq!(
        counters(&runner, deepwood, &CounterType::Plus1Plus1),
        2,
        "reach guard: two Elves put two counters on Deepwood"
    );
    assert!(
        can_activate_ability_now(runner.state(), P0, deepwood, 0),
        "{{3}}{{G}} is now payable from [G, C, C, C]"
    );
}

// ── Gleam of Authority: per-recipient continuous P/T (CR 611.3a + CR 613.4c) ──

/// "other creatures you control" is relative to the enchanted creature:
/// the host's own counter is excluded, an opponent's counters are excluded,
/// and the bonus follows counters added later (CR 611.3a).
#[test]
fn gleam_of_authority_counts_counters_on_creatures_other_than_the_enchanted_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    scenario.with_counter(host, CounterType::Plus1Plus1, 1);
    let other = scenario.add_creature(P0, "Other", 2, 2).id();
    scenario.with_counter(other, CounterType::Plus1Plus1, 2);
    let foe = scenario.add_creature(P1, "Foe", 2, 2).id();
    scenario.with_counter(foe, CounterType::Plus1Plus1, 4);
    let gleam = scenario
        .add_creature(P0, "Gleam of Authority", 0, 0)
        .from_oracle_text_with_keywords(&["Bolster", "Enchant"], GLEAM_OF_AUTHORITY)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .id();
    let battlegrowth = scenario
        .add_spell_to_hand_from_oracle(P0, "Battlegrowth", true, BATTLEGROWTH)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), gleam, host);
    evaluate_layers(runner.state_mut());
    derive_display_state(runner.state_mut());

    // 2/2 + its own counter = 3/3, + two counters on Other = 5/5. Counting the
    // host's own counter would give 6/6; the opponent's, 9/9.
    assert_eq!(power_toughness(&runner, host), (5, 5));

    runner.cast(battlegrowth).target_object(other).resolve();
    assert_eq!(counters(&runner, other, &CounterType::Plus1Plus1), 3);
    assert_eq!(power_toughness(&runner, host), (6, 6));
}

// ── Enters-with replacements (CR 614.1c + CR 614.12) ─────────────────────────

/// Bioessence Hydra enters with a +1/+1 counter per loyalty counter on
/// planeswalkers you control — not an opponent's.
#[test]
fn bioessence_hydra_enters_with_counters_from_your_planeswalkers_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_planeswalker_from_oracle(P0, "Your Walker", "Jace", 4, "");
    scenario.add_planeswalker_from_oracle(P1, "Their Walker", "Liliana", 3, "");
    let hydra = scenario
        .add_creature_to_hand_from_oracle(P0, "Bioessence Hydra", 4, 4, BIOESSENCE_HYDRA)
        .with_subtypes(vec!["Hydra", "Mutant"])
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        units(&[
            ManaType::Green,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    let outcome = runner.cast(hydra).resolve();
    outcome.assert_zone(&[hydra], Zone::Battlefield);
    assert_eq!(counters(&runner, hydra, &CounterType::Plus1Plus1), 4);
}

/// Ascendant Acolyte counts +1/+1 counters among OTHER creatures you
/// control.
#[test]
fn ascendant_acolyte_enters_with_counters_among_your_other_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Ally A", 2, 2).id();
    scenario.with_counter(a, CounterType::Plus1Plus1, 2);
    let b = scenario.add_creature(P0, "Ally B", 2, 2).id();
    scenario.with_counter(b, CounterType::Plus1Plus1, 1);
    let foe = scenario.add_creature(P1, "Foe", 2, 2).id();
    scenario.with_counter(foe, CounterType::Plus1Plus1, 5);
    let acolyte = scenario
        .add_creature_to_hand_from_oracle(P0, "Ascendant Acolyte", 1, 1, ASCENDANT_ACOLYTE)
        .with_subtypes(vec!["Human", "Monk"])
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    scenario.with_mana_pool(P0, units(&green_plus_colorless(4)));
    let mut runner = scenario.build();
    let outcome = runner.cast(acolyte).resolve();
    outcome.assert_zone(&[acolyte], Zone::Battlefield);
    assert_eq!(counters(&runner, acolyte, &CounterType::Plus1Plus1), 3);
}

// ── Simultaneous co-entry (CR 614.12 + CR 122.6, issue #9509) ────────────────

const IRON_APPRENTICE: &str = "Iron Apprentice enters with a +1/+1 counter on it.
When Iron Apprentice dies, if it had counters on it, put those counters on target creature you control.";
const LIVING_DEATH: &str = "Each player exiles all creature cards from their graveyard, then sacrifices all creatures they control, then puts all cards they exiled this way onto the battlefield.";
const RETURN_ALL_CREATURES: &str =
    "Return all creature cards from your graveyard to the battlefield.";
/// The object-count class of the as-enters population read (not a printed
/// card): a counter per OTHER creature the entrant's controller controls.
const ENTERS_PER_OTHER_CREATURE: &str =
    "This creature enters with a +1/+1 counter on it for each other creature you control.";

/// Stage Acolyte and Apprentice in P0's graveyard (in the requested id order,
/// which drives delivery order), plus any battlefield `setup`, then resolve the
/// mass-return `oracle` through the production effect chain.
fn co_entry_with(
    acolyte_first: bool,
    acolyte_text: &str,
    oracle: &str,
    setup: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    setup(&mut scenario);
    let (acolyte, apprentice);
    if acolyte_first {
        let mut b = scenario.add_creature_to_graveyard(P0, "Ascendant Acolyte", 1, 1);
        b.from_oracle_text(acolyte_text);
        acolyte = b.id();
        let mut b = scenario.add_creature_to_graveyard(P0, "Iron Apprentice", 1, 1);
        b.from_oracle_text(IRON_APPRENTICE);
        apprentice = b.id();
    } else {
        let mut b = scenario.add_creature_to_graveyard(P0, "Iron Apprentice", 1, 1);
        b.from_oracle_text(IRON_APPRENTICE);
        apprentice = b.id();
        let mut b = scenario.add_creature_to_graveyard(P0, "Ascendant Acolyte", 1, 1);
        b.from_oracle_text(acolyte_text);
        acolyte = b.id();
    }
    let source = scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);
    let mut runner = scenario.build();
    let def = engine::parser::oracle_effect::parse_effect_chain(
        oracle,
        engine::types::ability::AbilityKind::Spell,
    );
    let ability = engine::game::ability_utils::build_resolved_from_def(&def, source, P0);
    let mut events = Vec::new();
    engine::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("mass return must resolve");
    (runner, acolyte, apprentice)
}

/// CR 614.12: Acolyte's as-enters count reads the battlefield as it was BEFORE
/// the simultaneous entry, so Iron Apprentice's entering counter is not
/// counted — in either delivery order.
#[test]
fn acolyte_ignores_counters_other_creatures_enter_with_under_living_death() {
    for acolyte_first in [true, false] {
        let (runner, acolyte, apprentice) =
            co_entry_with(acolyte_first, ASCENDANT_ACOLYTE, LIVING_DEATH, |_| {});
        assert_eq!(runner.state().objects[&acolyte].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&apprentice].zone, Zone::Battlefield);
        assert_eq!(
            counters(&runner, apprentice, &CounterType::Plus1Plus1),
            1,
            "Apprentice still enters with its own counter (acolyte_first={acolyte_first})"
        );
        assert_eq!(
            counters(&runner, acolyte, &CounterType::Plus1Plus1),
            0,
            "Acolyte must not count a co-entrant's counter (acolyte_first={acolyte_first})"
        );
    }
}

/// Control: counters on creatures already on the battlefield before the mass
/// return survive it and ARE counted; the co-entrant's counter is not.
#[test]
fn acolyte_counts_preexisting_counters_but_not_co_entrants_in_mass_return() {
    for acolyte_first in [true, false] {
        let mut ally = None;
        let (runner, acolyte, _) = co_entry_with(
            acolyte_first,
            ASCENDANT_ACOLYTE,
            RETURN_ALL_CREATURES,
            |s| {
                let id = s.add_creature(P0, "Ally", 2, 2).id();
                s.with_counter(id, CounterType::Plus1Plus1, 2);
                ally = Some(id);
            },
        );
        assert_eq!(
            runner.state().objects[&ally.unwrap()].zone,
            Zone::Battlefield
        );
        assert_eq!(
            counters(&runner, acolyte, &CounterType::Plus1Plus1),
            2,
            "only the pre-existing Ally's counters count (acolyte_first={acolyte_first})"
        );
    }
}

const CLONE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";
const GENESIS_ULTIMATUM: &str = "Look at the top five cards of your library. Put any number of permanent cards from among them onto the battlefield and the rest into your hand. Exile Genesis Ultimatum.";

/// Genesis Ultimatum through the production Dig choice. Apprentice and Acolyte
/// sit in the top five of P0's library (their library order is
/// `library_acolyte_first`); the player keeps them in `select_acolyte_first`
/// order. A pre-existing Ally with two counters is the positive control.
/// With `clone_between`, a Clone sits between them in both orders: its optional
/// copy replacement pauses delivery for a pre-entry choice (CR 614.12a + CR 707.5).
fn genesis_ultimatum_dig(
    library_acolyte_first: bool,
    select_acolyte_first: bool,
    clone_between: bool,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ally = scenario.add_creature(P0, "Ally", 2, 2).id();
    scenario.with_counter(ally, CounterType::Plus1Plus1, 2);
    let mut b = scenario.add_creature_to_graveyard(P0, "Iron Apprentice", 1, 1);
    b.from_oracle_text(IRON_APPRENTICE);
    let apprentice = b.id();
    let mut b = scenario.add_creature_to_graveyard(P0, "Ascendant Acolyte", 1, 1);
    b.from_oracle_text(ASCENDANT_ACOLYTE);
    let acolyte = b.id();
    let mut b = scenario.add_creature_to_graveyard(P0, "Clone", 0, 0);
    b.from_oracle_text(CLONE);
    let clone = b.id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
        .with_mana_cost(ManaCost::default())
        .id();
    let mut runner = scenario.build();
    // Stage both creature cards as the top of P0's library, in the requested order.
    let mut order = if library_acolyte_first {
        vec![acolyte, apprentice]
    } else {
        vec![apprentice, acolyte]
    };
    if clone_between {
        order.insert(1, clone);
    }
    for id in order.iter().copied().rev() {
        let state = runner.state_mut();
        let player = state.players.iter_mut().find(|p| p.id == P0).unwrap();
        player.graveyard.retain(|&o| o != id);
        player.library.push_front(id);
        state.objects.get_mut(&id).unwrap().zone = Zone::Library;
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("free cast must be accepted");
    let mut selection = if select_acolyte_first {
        vec![acolyte, apprentice]
    } else {
        vec![apprentice, acolyte]
    };
    if clone_between {
        selection.insert(1, clone);
    }
    let mut paused = false;
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                assert!(cards.contains(&acolyte) && cards.contains(&apprentice));
                runner
                    .act(GameAction::SelectCards {
                        cards: selection.clone(),
                    })
                    .expect("keeping both permanents must be accepted");
            }
            WaitingFor::ReplacementChoice { .. } => {
                paused = true;
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("accepting Clone's copy replacement");
            }
            WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                paused = true;
                let target = *valid_targets
                    .iter()
                    .find(|id| **id == ally)
                    .expect("Clone may copy the Ally");
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("choosing Clone's copy target");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert_eq!(
        paused, clone_between,
        "the batch pauses exactly when Clone is in it"
    );
    (runner, acolyte, apprentice)
}

/// CR 614.12 + CR 614.1c: permanents put onto the battlefield together by a
/// Dig (Genesis Ultimatum) enter simultaneously, so Ascendant Acolyte's
/// as-enters count excludes the counter Iron Apprentice enters with — in every
/// library and selection order — while still counting the pre-existing Ally.
#[test]
fn acolyte_ignores_co_entrant_counters_when_dig_delivers_both() {
    for library_acolyte_first in [true, false] {
        for select_acolyte_first in [true, false] {
            let (runner, acolyte, apprentice) =
                genesis_ultimatum_dig(library_acolyte_first, select_acolyte_first, false);
            let label = format!(
                "library_first={library_acolyte_first} select_first={select_acolyte_first}"
            );
            assert_eq!(
                runner.state().objects[&acolyte].zone,
                Zone::Battlefield,
                "{label}"
            );
            assert_eq!(
                runner.state().objects[&apprentice].zone,
                Zone::Battlefield,
                "{label}"
            );
            assert_eq!(
                counters(&runner, apprentice, &CounterType::Plus1Plus1),
                1,
                "Apprentice still enters with its own counter ({label})"
            );
            assert_eq!(
                counters(&runner, acolyte, &CounterType::Plus1Plus1),
                2,
                "only the pre-existing Ally's counters count ({label})"
            );
            assert!(
                runner
                    .state()
                    .active_pre_entry_battlefield_snapshot()
                    .is_none(),
                "the pre-entry snapshot ends with the batch ({label})"
            );
        }
    }
}

/// CR 614.12 + CR 616.1: the same Dig batch, paused mid-delivery by Clone's
/// optional copy replacement between Apprentice and Acolyte (and the reverse).
/// The resumed batch keeps the snapshot captured before its first member
/// entered, so Acolyte still excludes Apprentice's entering counter, and the
/// snapshot does not outlive the batch on the resolution stack.
#[test]
fn acolyte_ignores_co_entrant_counters_across_a_paused_dig_batch() {
    for library_acolyte_first in [true, false] {
        for select_acolyte_first in [true, false] {
            let (runner, acolyte, apprentice) =
                genesis_ultimatum_dig(library_acolyte_first, select_acolyte_first, true);
            let label = format!(
                "library_first={library_acolyte_first} select_first={select_acolyte_first}"
            );
            assert_eq!(
                runner.state().objects[&acolyte].zone,
                Zone::Battlefield,
                "{label}"
            );
            assert_eq!(
                runner.state().objects[&apprentice].zone,
                Zone::Battlefield,
                "{label}"
            );
            assert_eq!(
                counters(&runner, apprentice, &CounterType::Plus1Plus1),
                1,
                "{label}"
            );
            assert_eq!(
                counters(&runner, acolyte, &CounterType::Plus1Plus1),
                2,
                "only the pre-existing Ally's counters count after the pause ({label})"
            );
            assert!(
                runner
                    .state()
                    .active_pre_entry_battlefield_snapshot()
                    .is_none(),
                "{label}"
            );
            assert!(
                runner.state().active_batch_delivery().is_none()
                    && runner.state().resolution_stack.is_empty(),
                "no batch frame or snapshot may outlive the batch ({label})"
            );
        }
    }
}

const MYCOLOTH: &str = "Devour 2 (As this creature enters, you may sacrifice any number of creatures. It enters with twice that many +1/+1 counters on it.)\nAt the beginning of your upkeep, create a 1/1 green Saproling creature token for each +1/+1 counter on this creature.";

struct DigRun {
    runner: GameRunner,
    /// Every pool a Devour prompt offered, in order.
    devour_offers: Vec<Vec<ObjectId>>,
    paused: bool,
}

/// Cast Genesis Ultimatum with `order` (graveyard cards moved to the top of P0's
/// library, in that order) and keep every one of them, in that order. A Devour
/// prompt sacrifices `devour_sacrifice`; a Clone copy prompt copies `copy_target`.
fn run_genesis_dig(
    mut runner: GameRunner,
    spell: ObjectId,
    order: &[ObjectId],
    devour_sacrifice: &[ObjectId],
    copy_target: Option<ObjectId>,
) -> DigRun {
    for id in order.iter().copied().rev() {
        let state = runner.state_mut();
        let player = state.players.iter_mut().find(|p| p.id == P0).unwrap();
        player.graveyard.retain(|&o| o != id);
        player.library.push_front(id);
        state.objects.get_mut(&id).unwrap().zone = Zone::Library;
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("free cast must be accepted");
    let mut devour_offers = Vec::new();
    let mut paused = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: order.to_vec(),
                    })
                    .expect("keeping every permanent must be accepted");
            }
            WaitingFor::ReplacementChoice { .. } => {
                paused = true;
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("accepting Clone's copy replacement");
            }
            WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                paused = true;
                let target = copy_target.expect("a copy target was declared");
                assert!(valid_targets.contains(&target));
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("choosing Clone's copy target");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                devour_offers.push(cards.clone());
                runner
                    .act(GameAction::SelectCards {
                        cards: devour_sacrifice.to_vec(),
                    })
                    .expect("devour choice must be accepted");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    DigRun {
        runner,
        devour_offers,
        paused,
    }
}

/// CR 614.13a + CR 702.82a: Mycoloth's Devour cannot choose another object
/// entering at the same time. Iron Apprentice, delivered by the same Genesis
/// Ultimatum Dig before Mycoloth, is therefore not offered; the Bear that was
/// already on the battlefield is. The paused variant puts a Clone between them
/// so the batch is parked and resumed before Mycoloth's choice.
#[test]
fn dig_batch_devour_excludes_co_entrants_across_a_pause() {
    for (with_clone, apprentice_first) in [(false, true), (false, false), (true, true)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut b = scenario.add_creature_to_graveyard(P0, "Iron Apprentice", 1, 1);
        b.from_oracle_text(IRON_APPRENTICE);
        let apprentice = b.id();
        let mut b = scenario.add_creature_to_graveyard(P0, "Mycoloth", 4, 4);
        b.from_oracle_text_with_keywords(&["Devour"], MYCOLOTH);
        let mycoloth = b.id();
        let mut b = scenario.add_creature_to_graveyard(P0, "Clone", 0, 0);
        b.from_oracle_text(CLONE);
        let clone = b.id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
            .with_mana_cost(ManaCost::default())
            .id();
        let runner = scenario.build();
        let mut order = if apprentice_first {
            vec![apprentice, mycoloth]
        } else {
            vec![mycoloth, apprentice]
        };
        if with_clone {
            order.insert(1, clone);
        }
        let label = format!("with_clone={with_clone} apprentice_first={apprentice_first}");
        let run = run_genesis_dig(runner, spell, &order, &[bear], Some(bear));
        assert_eq!(run.paused, with_clone, "{label}");
        assert_eq!(run.devour_offers.len(), 1, "one Devour prompt ({label})");
        let offered = &run.devour_offers[0];
        assert!(offered.contains(&bear), "the Bear is devourable ({label})");
        assert!(
            !offered.contains(&apprentice),
            "a co-entering Iron Apprentice is not devourable ({label})"
        );
        assert!(!offered.contains(&clone), "{label}");
        assert!(!offered.contains(&mycoloth), "{label}");
        let state = run.runner.state();
        assert_eq!(
            state.objects[&apprentice].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert_eq!(state.objects[&bear].zone, Zone::Graveyard, "{label}");
        assert_eq!(
            counters(&run.runner, mycoloth, &CounterType::Plus1Plus1),
            2,
            "Devour 2 over one sacrificed creature ({label})"
        );
        assert!(
            state.active_pre_entry_battlefield_snapshot().is_none()
                && state.active_batch_delivery().is_none()
                && state.resolution_stack.is_empty(),
            "no snapshot outlives the batch ({label})"
        );
    }
}

/// CR 707.5 + CR 614.12: a Clone entering in the same Dig batch as Iron
/// Apprentice that copies an Ascendant Acolyte acquires the Acolyte's
/// population replacement only after its copy choice. That replacement still
/// counts the battlefield as it was before the entry: the pre-existing Acolyte's
/// counter (1) plus the Ally's (2), never Iron Apprentice's entering counter.
#[test]
fn copy_acquired_population_replacement_excludes_co_entrants() {
    for apprentice_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let existing = scenario
            .add_creature_from_oracle(P0, "Ascendant Acolyte", 1, 1, ASCENDANT_ACOLYTE)
            .id();
        scenario.with_counter(existing, CounterType::Plus1Plus1, 1);
        let ally = scenario.add_creature(P0, "Ally", 2, 2).id();
        scenario.with_counter(ally, CounterType::Plus1Plus1, 2);
        let mut b = scenario.add_creature_to_graveyard(P0, "Iron Apprentice", 1, 1);
        b.from_oracle_text(IRON_APPRENTICE);
        let apprentice = b.id();
        let mut b = scenario.add_creature_to_graveyard(P0, "Clone", 0, 0);
        b.from_oracle_text(CLONE);
        let clone = b.id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
            .with_mana_cost(ManaCost::default())
            .id();
        let runner = scenario.build();
        let order = if apprentice_first {
            [apprentice, clone]
        } else {
            [clone, apprentice]
        };
        let label = format!("apprentice_first={apprentice_first}");
        let run = run_genesis_dig(runner, spell, &order, &[], Some(existing));
        assert!(run.paused, "{label}");
        let state = run.runner.state();
        assert_eq!(state.objects[&clone].zone, Zone::Battlefield, "{label}");
        assert_eq!(state.objects[&clone].name, "Ascendant Acolyte", "{label}");
        assert_eq!(
            counters(&run.runner, apprentice, &CounterType::Plus1Plus1),
            1,
            "{label}"
        );
        assert_eq!(
            counters(&run.runner, clone, &CounterType::Plus1Plus1),
            3,
            "the copied Acolyte counts the pre-existing 1 + 2 counters only ({label})"
        );
        assert!(
            state.active_pre_entry_battlefield_snapshot().is_none()
                && state.resolution_stack.is_empty(),
            "{label}"
        );
    }
}

const MARCH_OF_THE_MACHINES: &str = "Each noncreature artifact is an artifact creature with power and toughness each equal to its mana value. (Equipment that's a creature can't equip a creature.)";
const THE_OZOLITH: &str = "Whenever a creature you control leaves the battlefield, if it had counters on it, put those counters on The Ozolith.
At the beginning of combat on your turn, if The Ozolith has counters on it, you may move all counters from The Ozolith onto target creature.";

/// A Genesis Ultimatum Dig whose Clone copies a pre-existing Ascendant Acolyte
/// (one +1/+1 counter) while The Ozolith (an artifact, two +1/+1 counters) sits
/// on the battlefield. March of the Machines turns The Ozolith into a creature,
/// and is either delivered by the same Dig (`march_in_batch`) or already on the
/// battlefield. `second` is the other member of the batch: March itself, or a
/// plain Bear when March was already in play.
struct AcolyteCopyBoard {
    runner: GameRunner,
    spell: ObjectId,
    existing_acolyte: ObjectId,
    ozolith: ObjectId,
    clone: ObjectId,
    second: ObjectId,
}

fn acolyte_copy_board(march_in_batch: bool) -> AcolyteCopyBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let existing_acolyte = scenario
        .add_creature_from_oracle(P0, "Ascendant Acolyte", 1, 1, ASCENDANT_ACOLYTE)
        .id();
    scenario.with_counter(existing_acolyte, CounterType::Plus1Plus1, 1);
    let ozolith = scenario
        .add_artifact_from_oracle(P0, "The Ozolith", THE_OZOLITH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 1,
        })
        .id();
    scenario.with_counter(ozolith, CounterType::Plus1Plus1, 2);
    if !march_in_batch {
        scenario.add_enchantment_from_oracle(P0, "March of the Machines", MARCH_OF_THE_MACHINES);
    }
    let mut b = scenario.add_creature_to_graveyard(P0, "Clone", 0, 0);
    b.from_oracle_text(CLONE);
    let clone = b.id();
    let second = if march_in_batch {
        let mut b = scenario.add_creature_to_graveyard(P0, "March of the Machines", 0, 0);
        b.as_enchantment().from_oracle_text(MARCH_OF_THE_MACHINES);
        b.id()
    } else {
        scenario
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .id()
    };
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
        .with_mana_cost(ManaCost::default())
        .id();
    AcolyteCopyBoard {
        runner: scenario.build(),
        spell,
        existing_acolyte,
        ozolith,
        clone,
        second,
    }
}

fn is_creature(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&engine::types::card_type::CoreType::Creature)
}

/// CR 614.12 + CR 614.1c: Genesis Ultimatum puts Clone (copying Ascendant
/// Acolyte) and March of the Machines onto the battlefield together. The copied
/// Acolyte's "+1/+1 counter among other creatures you control" count reads the
/// pre-entry rules view: March's static effect does not exist yet, so The
/// Ozolith is still a noncreature artifact and its two counters are not
/// counted. Only the pre-existing Acolyte's counter is. In either delivery
/// order; afterwards March does apply (The Ozolith is a creature).
#[test]
fn copied_acolyte_does_not_count_a_permanent_a_co_entering_march_makes_a_creature() {
    for clone_first in [true, false] {
        let board = acolyte_copy_board(true);
        let order = if clone_first {
            [board.clone, board.second]
        } else {
            [board.second, board.clone]
        };
        let label = format!("clone_first={clone_first}");
        assert!(!is_creature(&board.runner, board.ozolith), "{label}");
        let run = run_genesis_dig(
            board.runner,
            board.spell,
            &order,
            &[],
            Some(board.existing_acolyte),
        );
        assert!(run.paused, "Clone's copy choice paused the batch ({label})");
        let state = run.runner.state();
        assert_eq!(
            state.objects[&board.clone].name, "Ascendant Acolyte",
            "{label}"
        );
        assert_eq!(
            state.objects[&board.second].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert!(
            is_creature(&run.runner, board.ozolith),
            "March applies once it has entered ({label})"
        );
        assert_eq!(
            counters(&run.runner, board.clone, &CounterType::Plus1Plus1),
            1,
            "only the pre-existing Acolyte's counter was among creatures before the entry ({label})"
        );
        assert!(
            state.active_pre_entry_battlefield_snapshot().is_none()
                && state.resolution_stack.is_empty(),
            "{label}"
        );
    }
}

/// Control for the test above: with March of the Machines ALREADY on the
/// battlefield, The Ozolith is a creature in the pre-entry population, so its
/// two counters count together with the pre-existing Acolyte's one (CR 614.12:
/// "continuous effects that already exist").
#[test]
fn copied_acolyte_counts_a_permanent_an_existing_march_made_a_creature() {
    for clone_first in [true, false] {
        let board = acolyte_copy_board(false);
        let order = if clone_first {
            [board.clone, board.second]
        } else {
            [board.second, board.clone]
        };
        let label = format!("clone_first={clone_first}");
        let run = run_genesis_dig(
            board.runner,
            board.spell,
            &order,
            &[],
            Some(board.existing_acolyte),
        );
        assert!(run.paused, "{label}");
        let state = run.runner.state();
        assert_eq!(
            state.objects[&board.clone].name, "Ascendant Acolyte",
            "{label}"
        );
        assert!(is_creature(&run.runner, board.ozolith), "{label}");
        assert_eq!(
            counters(&run.runner, board.clone, &CounterType::Plus1Plus1),
            3,
            "the Ozolith's 2 counters + the Acolyte's 1 ({label})"
        );
        assert!(
            state.active_pre_entry_battlefield_snapshot().is_none()
                && state.resolution_stack.is_empty(),
            "{label}"
        );
    }
}

const HUMILITY: &str = "All creatures lose all abilities and have base power and toughness 1/1.";

/// A Genesis Ultimatum Dig that delivers Clone and Humility together, with a
/// pre-existing Ascendant Acolyte (one +1/+1 counter) as Clone's donor.
/// `second` is the co-entering Humility.
fn humility_copy_board() -> AcolyteCopyBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let existing_acolyte = scenario
        .add_creature_from_oracle(P0, "Ascendant Acolyte", 1, 1, ASCENDANT_ACOLYTE)
        .id();
    scenario.with_counter(existing_acolyte, CounterType::Plus1Plus1, 1);
    let mut b = scenario.add_creature_to_graveyard(P0, "Clone", 0, 0);
    b.from_oracle_text(CLONE);
    let clone = b.id();
    let mut b = scenario.add_creature_to_graveyard(P0, "Humility", 0, 0);
    b.as_enchantment().from_oracle_text(HUMILITY);
    let second = b.id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
        .with_mana_cost(ManaCost::default())
        .id();
    AcolyteCopyBoard {
        runner: scenario.build(),
        spell,
        existing_acolyte,
        ozolith: existing_acolyte,
        clone,
        second,
    }
}

/// CR 614.12 + CR 707.5: Genesis Ultimatum puts Clone (copying an Ascendant
/// Acolyte that has one +1/+1 counter) and Humility onto the battlefield
/// together. Which replacement effects apply to the entering copy, and the
/// counters its "for each +1/+1 counter among other creatures you control"
/// replacement adds, are decided from the copy's characteristics as it would
/// exist on the battlefield with only the continuous effects of objects already
/// there. A co-entering Humility is not there yet, so it has not removed the
/// copy's replacement: the copy enters with the pre-existing Acolyte's one
/// counter in both delivery orders (the layers then apply Humility to it).
#[test]
fn copied_acolyte_keeps_its_entry_counters_when_humility_co_enters() {
    for clone_first in [true, false] {
        let board = humility_copy_board();
        let order = if clone_first {
            [board.clone, board.second]
        } else {
            [board.second, board.clone]
        };
        let label = format!("clone_first={clone_first}");
        let run = run_genesis_dig(
            board.runner,
            board.spell,
            &order,
            &[],
            Some(board.existing_acolyte),
        );
        assert!(run.paused, "Clone's copy choice paused the batch ({label})");
        let state = run.runner.state();
        assert_eq!(
            state.objects[&board.clone].name, "Ascendant Acolyte",
            "{label}"
        );
        assert_eq!(
            state.objects[&board.second].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert_eq!(
            counters(&run.runner, board.clone, &CounterType::Plus1Plus1),
            1,
            "Humility had no effect yet when the copy's replacement applied ({label})"
        );
        assert!(
            state.active_pre_entry_battlefield_snapshot().is_none()
                && state.resolution_stack.is_empty(),
            "{label}"
        );
    }
}

const EERIE_ULTIMATUM: &str = "Return any number of permanent cards with different names from your graveyard to the battlefield.";
const SCULPTING_STEEL: &str =
    "You may have this artifact enter as a copy of any artifact on the battlefield.";
const BANNER_OF_KINSHIP: &str = "As this artifact enters, choose a creature type. This artifact enters with a fellowship counter on it for each creature you control of the chosen type.\nCreatures you control of the chosen type get +1/+1 for each fellowship counter on this artifact.";

/// The two ways a staged batch puts P0's cards onto the battlefield together.
#[derive(Clone, Copy, Debug)]
enum BatchRoute {
    /// A Dig: `entrants` wait on top of the library, in delivery order.
    GenesisUltimatum,
    /// A `ChangeZone` return: `entrants` wait in the graveyard.
    EerieUltimatum,
}

/// What a batch with an as-enters copy did on its way to priority.
struct CopyBatchRun {
    runner: GameRunner,
    /// "As this enters, choose ..." prompts the copied card raised.
    copied_choices: usize,
}

/// Save the paused game and load it back, as a player closing the client at
/// this prompt does.
fn save_and_load(runner: GameRunner) -> GameRunner {
    let wire = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the paused game saves");
    GameRunner::from_state(
        serde_json::from_str::<PersistedGameState>(&wire)
            .expect("the save deserializes")
            .into_game_state()
            .expect("the save restores"),
    )
}

/// Resolve `route` over `entrants`, copying `donor`. A choice acquired from the
/// copied card is answered with `copied_choice`, after a save and load at that
/// prompt when `save_at_copied_choice`.
fn run_copy_batch(
    mut scenario: GameScenario,
    route: BatchRoute,
    entrants: &[ObjectId],
    donor: ObjectId,
    copied_choice: Option<&str>,
    save_at_copied_choice: bool,
) -> CopyBatchRun {
    let (name, oracle) = match route {
        BatchRoute::GenesisUltimatum => ("Genesis Ultimatum", GENESIS_ULTIMATUM),
        BatchRoute::EerieUltimatum => ("Eerie Ultimatum", EERIE_ULTIMATUM),
    };
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(ManaCost::default())
        .id();
    let mut runner = scenario.build();
    if let BatchRoute::GenesisUltimatum = route {
        for id in entrants.iter().copied().rev() {
            let state = runner.state_mut();
            state.players[P0.0 as usize].graveyard.retain(|&o| o != id);
            state.players[P0.0 as usize].library.push_front(id);
            state.objects.get_mut(&id).unwrap().zone = Zone::Library;
        }
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("free cast must be accepted");
    let mut copied_choices = 0;
    for _ in 0..64 {
        if save_at_copied_choice
            && matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. })
        {
            runner = save_and_load(runner);
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { .. } | WaitingFor::ChooseFromZoneChoice { .. } => {
                GameAction::SelectCards {
                    cards: entrants.to_vec(),
                }
            }
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                assert!(valid_targets.contains(&donor));
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(donor)),
                }
            }
            WaitingFor::NamedChoice { options, .. } => {
                copied_choices += 1;
                let choice = copied_choice.expect("the donor has no as-enters choice");
                assert!(options.iter().any(|option| option == choice), "{options:?}");
                GameAction::ChooseOption {
                    choice: choice.to_string(),
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("{route:?}: unexpected prompt: {other:?}"),
        };
        runner
            .act(action)
            .unwrap_or_else(|e| panic!("{route:?}: the answer must be accepted: {e:?}"));
    }
    let state = runner.state();
    for id in entrants {
        assert_eq!(state.objects[id].zone, Zone::Battlefield, "{route:?}");
    }
    assert!(
        state.active_pre_entry_battlefield_snapshot().is_none()
            && state.resolution_stack.is_empty(),
        "{route:?}: no snapshot outlives the batch"
    );
    CopyBatchRun {
        runner,
        copied_choices,
    }
}

/// Whether `first` was delivered before `second`.
fn entered_before(runner: &GameRunner, first: ObjectId, second: ObjectId) -> bool {
    let position = |id| runner.state().battlefield.iter().position(|&o| o == id);
    position(first) < position(second)
}

/// CR 707.5 + CR 614.12: the `ChangeZone` sibling of
/// `copy_acquired_population_replacement_excludes_co_entrants`. Eerie Ultimatum
/// returns Clone and Iron Apprentice; the copied Ascendant Acolyte counts the
/// 1 + 2 counters already on the battlefield, never the Apprentice's own.
#[test]
fn copied_acolyte_ignores_co_entrants_in_a_graveyard_return() {
    for clone_first in [true, false] {
        let label = format!("clone_first={clone_first}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let donor = scenario
            .add_creature_from_oracle(P0, "Ascendant Acolyte", 1, 1, ASCENDANT_ACOLYTE)
            .id();
        scenario.with_counter(donor, CounterType::Plus1Plus1, 1);
        let ally = scenario.add_creature(P0, "Ally", 2, 2).id();
        scenario.with_counter(ally, CounterType::Plus1Plus1, 2);
        let clone = scenario
            .add_creature_to_graveyard(P0, "Clone", 0, 0)
            .from_oracle_text(CLONE)
            .id();
        let apprentice = scenario
            .add_creature_to_graveyard(P0, "Iron Apprentice", 0, 0)
            .as_artifact_creature()
            .with_subtypes(vec!["Construct"])
            .from_oracle_text(IRON_APPRENTICE)
            .id();
        let entrants = if clone_first {
            [clone, apprentice]
        } else {
            [apprentice, clone]
        };
        let run = run_copy_batch(
            scenario,
            BatchRoute::EerieUltimatum,
            &entrants,
            donor,
            None,
            false,
        );
        assert_eq!(
            entered_before(&run.runner, clone, apprentice),
            clone_first,
            "{label}: reach"
        );
        assert_eq!(
            run.runner.state().objects[&clone].name,
            "Ascendant Acolyte",
            "{label}"
        );
        assert_eq!(
            counters(&run.runner, clone, &CounterType::Plus1Plus1),
            3,
            "{label}"
        );
    }
}

/// CR 707.5 + CR 614.12 + CR 607.2d: Sculpting Steel enters beside a Llanowar
/// Elves and copies Banner of Kinship. The copied "as this artifact enters,
/// choose a creature type" pauses delivery; the counters that read its answer
/// are still counted on the pre-entry board, also after a save at that prompt:
/// the one resident Elf, not the arriving one, once.
#[test]
fn copied_linked_choice_counts_the_pre_entry_board_and_survives_a_save() {
    let fellowship = parse_counter_type("fellowship");
    for route in [BatchRoute::GenesisUltimatum, BatchRoute::EerieUltimatum] {
        for steel_first in [true, false] {
            for save in [false, true] {
                let label = format!("{route:?} steel_first={steel_first} save={save}");
                let mut scenario = GameScenario::new();
                scenario.at_phase(Phase::PreCombatMain);
                let donor = scenario
                    .add_artifact_from_oracle(P0, "Banner of Kinship", BANNER_OF_KINSHIP)
                    .id();
                scenario
                    .add_creature(P0, "Elvish Mystic", 1, 1)
                    .with_subtypes(vec!["Elf", "Druid"]);
                let steel = scenario
                    .add_artifact_to_graveyard(P0, "Sculpting Steel")
                    .from_oracle_text(SCULPTING_STEEL)
                    .id();
                let elves = scenario
                    .add_creature_to_graveyard(P0, "Llanowar Elves", 1, 1)
                    .with_subtypes(vec!["Elf", "Druid"])
                    .id();
                let entrants = if steel_first {
                    [steel, elves]
                } else {
                    [elves, steel]
                };
                let run = run_copy_batch(scenario, route, &entrants, donor, Some("Elf"), save);
                assert_eq!(
                    entered_before(&run.runner, steel, elves),
                    steel_first,
                    "{label}: reach"
                );
                assert_eq!(run.copied_choices, 1, "{label}: one copied choice");
                assert_eq!(
                    run.runner.state().objects[&steel].name,
                    "Banner of Kinship",
                    "{label}"
                );
                assert_eq!(counters(&run.runner, steel, &fellowship), 1, "{label}");
            }
        }
    }
}

/// The object-count class of the same read: a co-entrant is not "another
/// creature you control" for an as-enters count.
#[test]
fn as_enters_object_count_excludes_simultaneous_co_entrants() {
    for acolyte_first in [true, false] {
        let (runner, counter_entrant, _) = co_entry_with(
            acolyte_first,
            ENTERS_PER_OTHER_CREATURE,
            RETURN_ALL_CREATURES,
            |s| {
                s.add_creature(P0, "Ally A", 2, 2);
                s.add_creature(P0, "Ally B", 2, 2);
            },
        );
        assert_eq!(
            counters(&runner, counter_entrant, &CounterType::Plus1Plus1),
            2,
            "two creatures were on the battlefield before the entry (acolyte_first={acolyte_first})"
        );
    }
}

// ── Resolution effects (CR 608.2h) ───────────────────────────────────────────

/// Chong and Lily, Nomads, mode two: +1/+0 for each lore counter among
/// Sagas you control — the opponent's Saga and a non-Saga enchantment are
/// excluded, and the amount is locked in at resolution (CR 608.2h).
#[test]
fn chong_and_lily_mode_two_counts_lore_among_your_sagas() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::DeclareAttackers);
    let chong = scenario
        .add_creature_from_oracle(P0, "Chong and Lily, Nomads", 3, 3, CHONG_AND_LILY)
        .with_subtypes(vec!["Human", "Bard", "Ally"])
        .as_legendary()
        .id();
    let saga_a = scenario
        .add_enchantment_from_oracle(P0, "Saga A", "")
        .with_subtypes(vec!["Saga"])
        .id();
    let saga_b = scenario
        .add_enchantment_from_oracle(P0, "Saga B", "")
        .with_subtypes(vec!["Saga"])
        .id();
    let plain = scenario
        .add_enchantment_from_oracle(P0, "Plain Enchantment", "")
        .id();
    let saga_opp = scenario
        .add_enchantment_from_oracle(P1, "Opponent Saga", "")
        .with_subtypes(vec!["Saga"])
        .id();
    scenario.with_counter(saga_a, CounterType::Lore, 2);
    scenario.with_counter(saga_b, CounterType::Lore, 1);
    scenario.with_counter(plain, CounterType::Lore, 4);
    scenario.with_counter(saga_opp, CounterType::Lore, 5);
    let mut runner = scenario.build();

    runner.state_mut().waiting_for =
        build_declare_attackers_waiting_for(runner.state(), runner.state().active_player);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(chong, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("Chong attacks");
    let mut chose = false;
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![1] })
                    .expect("mode two");
                chose = true;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert!(chose, "reach guard: the attack trigger offered its modes");
    assert_eq!(power_toughness(&runner, chong), (6, 3), "3 + three lore");

    add_counters(&mut runner, saga_a, CounterType::Lore, 1);
    evaluate_layers(runner.state_mut());
    assert_eq!(
        power_toughness(&runner, chong),
        (6, 3),
        "CR 608.2h: the bonus was determined once, at resolution"
    );
}

/// Spara's Bodyguard's combat trigger counts shield counters among OTHER
/// creatures you control: not its own, not an opponent's.
#[test]
fn sparas_bodyguard_counts_shield_counters_among_your_other_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spara = scenario
        .add_creature_from_oracle(P0, "Spara's Bodyguard", 3, 3, SPARAS_BODYGUARD)
        .with_subtypes(vec!["Rhino", "Warrior"])
        .id();
    scenario.with_counter(spara, CounterType::Shield, 1);
    let ally = scenario.add_creature(P0, "Ally", 2, 2).id();
    scenario.with_counter(ally, CounterType::Shield, 2);
    let foe = scenario.add_creature(P1, "Foe", 2, 2).id();
    scenario.with_counter(foe, CounterType::Shield, 3);
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::BeginCombat);
    drive_to_empty_stack(&mut runner, &[]);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(power_toughness(&runner, spara), (5, 5));
}

/// Moira Brown's Wasteland Survival Guide: "+1/+1 for each quest counter
/// among permanents you control" — the token's own, Moira's, not an opponent's.
#[test]
fn wasteland_survival_guide_counts_quest_counters_among_your_permanents() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bearer = scenario.add_creature(P0, "Bearer", 2, 2).id();
    let foe_relic = scenario.add_artifact_from_oracle(P1, "Foe Relic", "").id();
    scenario.with_counter(foe_relic, parse_counter_type("quest"), 4);
    let moira = scenario
        .add_creature_to_hand_from_oracle(P0, "Moira Brown, Guide Author", 2, 3, MOIRA_BROWN)
        .with_subtypes(vec!["Human", "Citizen"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red, ManaCostShard::White],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        units(&[ManaType::Red, ManaType::White, ManaType::Colorless]),
    );
    let mut runner = scenario.build();
    runner.cast(moira).resolve();
    drive_to_empty_stack(&mut runner, &[]);
    let guide = *runner
        .state()
        .battlefield
        .iter()
        .find(|id| runner.state().objects[id].name == "Wasteland Survival Guide")
        .expect("reach guard: the Book token was created");

    add_counters(&mut runner, guide, parse_counter_type("quest"), 1);
    add_counters(&mut runner, moira, parse_counter_type("quest"), 1);
    attach_to(runner.state_mut(), guide, bearer);
    evaluate_layers(runner.state_mut());
    derive_display_state(runner.state_mut());
    assert_eq!(power_toughness(&runner, bearer), (4, 4));
}

/// Hydra Trainer: X is the number of counters (every kind) on permanents
/// you control.
#[test]
fn hydra_trainer_x_counts_every_kind_of_counter_on_your_permanents() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let trainer = scenario
        .add_creature(P0, "Hydra Trainer", 1, 1)
        .with_subtypes(vec!["Human", "Warrior"])
        .from_oracle_text_with_keywords(&["Adapt", "Exert"], HYDRA_TRAINER)
        .id();
    let target = scenario.add_creature(P0, "Target", 2, 2).id();
    scenario.with_counter(target, CounterType::Plus1Plus1, 1);
    let relic = scenario.add_artifact_from_oracle(P0, "Relic", "").id();
    scenario.with_counter(relic, parse_counter_type("charge"), 2);
    let foe = scenario.add_artifact_from_oracle(P1, "Foe Relic", "").id();
    scenario.with_counter(foe, parse_counter_type("charge"), 5);
    let mut runner = scenario.build();

    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(trainer, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("Hydra Trainer attacks");
    assert_eq!(runner.waiting_for_kind(), "ExertChoice");
    runner
        .act(GameAction::ChooseExert { exert: true })
        .expect("exert");
    drive_to_empty_stack(&mut runner, &[target]);

    // 2/2 + one counter = 3/3, + X = 3 (one +1/+1, two charge) = 6/6.
    assert_eq!(power_toughness(&runner, target), (6, 6));
}

/// Dimension X Pizzasaur: the reflexive destroy's mana-value cap is the
/// number of counters among permanents you control, read after the two
/// counters land.
#[test]
fn dimension_x_pizzasaur_caps_the_destroy_at_counters_among_your_permanents() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P0, "Host", 2, 2).id();
    scenario.with_counter(host, CounterType::Plus1Plus1, 1);
    let three = scenario
        .add_creature(P1, "Mana Value Three", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![],
        })
        .id();
    let four = scenario
        .add_creature(P1, "Mana Value Four", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![],
        })
        .id();
    let pizzasaur = scenario
        .add_creature_to_hand_from_oracle(P0, "Dimension X Pizzasaur", 2, 1, DIMENSION_X_PIZZASAUR)
        .with_subtypes(vec!["Food", "Alien", "Mutant"])
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        units(&[
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    runner.cast(pizzasaur).commit();

    let mut offered = None;
    let mut first_prompt = true;
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. } if first_prompt => {
                first_prompt = false;
                assert!(target_slots
                    .iter()
                    .any(|slot| slot.legal_targets.contains(&TargetRef::Object(host))));
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(host)],
                    })
                    .expect("counters on Host");
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                offered = Some(
                    target_slots
                        .iter()
                        .flat_map(|slot| slot.legal_targets.clone())
                        .collect::<Vec<_>>(),
                );
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(three)],
                    })
                    .expect("destroy the mana value three creature");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert_eq!(counters(&runner, host, &CounterType::Plus1Plus1), 3);
    let offered = offered.expect("reach guard: the reflexive destroy asked for a target");
    assert!(offered.contains(&TargetRef::Object(three)));
    assert!(
        !offered.contains(&TargetRef::Object(four)),
        "mana value 4 exceeds the three counters"
    );
    assert_eq!(runner.state().objects[&three].zone, Zone::Graveyard);
}

// ── Self-spell cost static (CR 601.2f) ───────────────────────────────────────

/// A self-spell cost reduction over the same census: three counters on
/// creatures you control reduce {5}{G} to {2}{G}; an opponent's do not count.
#[test]
fn self_spell_cost_reduction_counts_counters_on_your_creatures() {
    let build = |mana: Vec<ManaType>| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ally = scenario.add_creature(P0, "Ally", 2, 2).id();
        scenario.with_counter(ally, CounterType::Plus1Plus1, 3);
        let foe = scenario.add_creature(P1, "Foe", 2, 2).id();
        scenario.with_counter(foe, CounterType::Plus1Plus1, 4);
        let spell = scenario
            .add_creature_to_hand_from_oracle(P0, "Census Beast", 4, 4, POPULATION_DISCOUNT_SPELL)
            .with_mana_cost(ManaCost::Cost {
                generic: 5,
                shards: vec![ManaCostShard::Green],
            })
            .id();
        scenario.with_mana_pool(P0, units(&mana));
        (scenario.build(), spell)
    };

    let (mut runner, spell) = build(green_plus_colorless(2));
    let outcome = runner.cast(spell).resolve();
    outcome.assert_zone(&[spell], Zone::Battlefield);

    let (mut runner, spell) = build(green_plus_colorless(1));
    assert!(
        runner.cast(spell).try_resolve().is_err(),
        "{{2}}{{G}} is not payable from two mana; the opponent's counters do not count"
    );
}
