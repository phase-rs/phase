//! CR 602.2b + CR 601.2h: an activated ability's own payment, read while it
//! resolves — "mana from a Treasure was spent to activate this ability" (Jetmir's
//! Fixer, Forsworn Paladin), "exactly three colors of mana were spent to activate
//! this ability" (Paragon of Modernity), and "an additional six-sided die for each
//! mana from Treasures spent to activate this ability" (Mr. House, President and
//! CEO, phase-rs/phase#947). Each activation carries its own record, so a second
//! activation with a different payment does not change the first.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::ActivationManaSpend;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameRng, ManaChoice, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;

const MR_HOUSE: &str = "Whenever you roll a 4 or higher, create a 3/3 colorless Robot artifact \
creature token. If you rolled 6 or higher, instead create that token and a Treasure token.\n\
{4}, {T}: Roll a six-sided die plus an additional six-sided die for each mana from Treasures \
spent to activate this ability.";
const JETMIRS_FIXER: &str = "{R}{G}: This creature gets +1/+1 until end of turn. If mana from a \
Treasure was spent to activate this ability, put a +1/+1 counter on this creature instead.";
const FORSWORN_PALADIN: &str = "{2}{B}: Target creature gets +2/+0 until end of turn. If mana \
from a Treasure was spent to activate this ability, that creature also gains deathtouch until \
end of turn.";
const PARAGON_OF_MODERNITY: &str = "{3}: This creature gets +1/+1 until end of turn. If exactly \
three colors of mana were spent to activate this ability, put a +1/+1 counter on it instead.";
const TREASURE: &str = "{T}, Sacrifice this token: Add one mana of any color.";
const RINGS_OF_BRIGHTHEARTH: &str = "Whenever you activate an ability, if it isn't a mana \
ability, you may pay {2}. If you do, copy that ability. You may choose new targets for the copy.";

fn add_treasure(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Treasure Token", TREASURE)
        .with_subtypes(vec!["Treasure"])
        .id()
}

/// One unit per `(type, source)` pair, floating in P0's pool.
fn pool(units: &[(ManaType, ObjectId)]) -> Vec<ManaUnit> {
    units
        .iter()
        .map(|(mana_type, source)| ManaUnit::new(*mana_type, *source, false, vec![]))
        .collect()
}

fn p1p1(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn named(runner: &GameRunner, name: &str) -> usize {
    runner
        .battlefield_names()
        .iter()
        .filter(|n| n.as_str() == name)
        .count()
}

/// Pass priority until the stack is empty, collecting every event.
fn settle(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..40 {
        if runner.state().stack.is_empty() {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected priority with the stack non-empty, got {:?}",
            runner.state().waiting_for
        );
        events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
    }
    panic!("the stack did not empty");
}

fn d6_results(events: &[GameEvent]) -> Vec<u8> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DieRolled {
                sides: 6,
                result: Some(result),
                ..
            } => Some(*result),
            _ => None,
        })
        .collect()
}

/// Mr. House's activation paid {4} with `treasure_mana` of it from Treasures,
/// resolved with the RNG seeded to `seed`, then every roll trigger resolved.
fn activate_mr_house(treasure_mana: usize, seed: u64) -> (GameRunner, Vec<u8>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let house = scenario
        .add_creature_from_oracle(P0, "Mr. House, President and CEO", 0, 4, MR_HOUSE)
        .id();
    let treasures: Vec<ObjectId> = (0..treasure_mana)
        .map(|_| add_treasure(&mut scenario))
        .collect();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    let sources: Vec<(ManaType, ObjectId)> = treasures
        .iter()
        .copied()
        .chain(std::iter::repeat(land))
        .take(4)
        .map(|source| (ManaType::Green, source))
        .collect();
    scenario.with_mana_pool(P0, pool(&sources));
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.rng_seed = seed;
        state.rng = GameRng::seed_from_u64(seed);
    }
    let outcome = runner.activate(house, 0).resolve();
    let mut events = outcome.events().to_vec();
    settle(&mut runner, &mut events);
    (runner, d6_results(&events))
}

/// CR 706.1 + CR 602.2b: one die, plus one per mana a Treasure paid for this
/// activation.
#[test]
fn mr_house_rolls_one_extra_die_per_treasure_mana() {
    for treasure_mana in 0..=4 {
        let (_, results) = activate_mr_house(treasure_mana, 7);
        assert_eq!(
            results.len(),
            1 + treasure_mana,
            "{treasure_mana} Treasure mana of {{4}}: rolled {results:?}"
        );
    }
}

/// CR 603.2 + CR 608.2c: each die showing 4 or higher triggers Mr. House once;
/// a 4 or 5 makes a Robot, and a 6 makes a Robot and a Treasure instead.
#[test]
fn mr_house_makes_a_robot_per_high_roll_and_a_treasure_per_six() {
    let (mut saw_low, mut saw_mid, mut saw_six) = (false, false, false);
    for seed in 0..64 {
        let (runner, results) = activate_mr_house(4, seed);
        assert_eq!(results.len(), 5);
        let high = results.iter().filter(|r| **r >= 4).count();
        let sixes = results.iter().filter(|r| **r >= 6).count();
        saw_low |= results.iter().any(|r| *r < 4);
        saw_mid |= results.iter().any(|r| (4..6).contains(r));
        saw_six |= sixes > 0;
        assert_eq!(named(&runner, "Robot Token"), high, "rolled {results:?}");
        // The four paying Treasures stay on the battlefield in this harness (the
        // mana floated from them); the new ones come from sixes.
        assert_eq!(
            named(&runner, "Treasure Token"),
            4 + sixes,
            "rolled {results:?}"
        );
        if saw_low && saw_mid && saw_six {
            return;
        }
    }
    panic!("64 seeds never covered a low roll, a 4-5 and a 6");
}

/// CR 602.2b + CR 608.2c: Jetmir's Fixer gets the counter instead of the pump
/// only when a Treasure helped pay.
#[test]
fn jetmirs_fixer_counter_needs_treasure_mana() {
    for from_treasure in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let fixer = scenario
            .add_creature_from_oracle(P0, "Jetmir's Fixer", 2, 2, JETMIRS_FIXER)
            .id();
        let treasure = add_treasure(&mut scenario);
        let land = scenario.add_basic_land(P0, ManaColor::Green);
        let red_source = if from_treasure { treasure } else { land };
        scenario.with_mana_pool(
            P0,
            pool(&[(ManaType::Red, red_source), (ManaType::Green, land)]),
        );
        let mut runner = scenario.build();
        runner.activate(fixer, 0).resolve();
        let fixer_obj = &runner.state().objects[&fixer];
        if from_treasure {
            assert_eq!(p1p1(&runner, fixer), 1);
            assert_eq!(
                fixer_obj.power(Reader::Outside),
                Some(3),
                "counter, no pump"
            );
        } else {
            assert_eq!(p1p1(&runner, fixer), 0);
            assert_eq!(
                fixer_obj.power(Reader::Outside),
                Some(3),
                "pump, no counter"
            );
        }
    }
}

/// CR 602.2b + CR 608.2h: Forsworn Paladin's deathtouch rider is decided by this
/// activation's payment as it resolves.
#[test]
fn forsworn_paladin_deathtouch_needs_treasure_mana() {
    for from_treasure in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let paladin = scenario
            .add_creature_from_oracle(P0, "Forsworn Paladin", 1, 1, FORSWORN_PALADIN)
            .id();
        let bear = scenario.add_vanilla(P0, 2, 2);
        let treasure = add_treasure(&mut scenario);
        let swamp = scenario.add_basic_land(P0, ManaColor::Black);
        let generic_source = if from_treasure { treasure } else { swamp };
        scenario.with_mana_pool(
            P0,
            pool(&[
                (ManaType::Black, swamp),
                (ManaType::Black, generic_source),
                (ManaType::Black, swamp),
            ]),
        );
        let mut runner = scenario.build();
        runner.activate(paladin, 0).target_object(bear).resolve();
        let bear_obj = &runner.state().objects[&bear];
        assert_eq!(
            bear_obj.power(Reader::Outside),
            Some(4),
            "the pump resolves either way"
        );
        assert_eq!(
            bear_obj.has_keyword(&Keyword::Deathtouch),
            from_treasure,
            "deathtouch only with Treasure mana"
        );
    }
}

/// CR 602.2b + CR 105.1: Paragon of Modernity counts the distinct colors that
/// paid this activation: exactly three trades the pump for a counter.
#[test]
fn paragon_of_modernity_counter_needs_exactly_three_colors() {
    // Ruling: colorless mana isn't a color, so {W}{U}{C} is two colors.
    for colors in [
        vec![ManaType::White, ManaType::Blue, ManaType::Black],
        vec![ManaType::White, ManaType::Blue, ManaType::Blue],
        vec![ManaType::White, ManaType::Blue, ManaType::Colorless],
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let paragon = scenario
            .add_creature_from_oracle(P0, "Paragon of Modernity", 2, 2, PARAGON_OF_MODERNITY)
            .id();
        let land = scenario.add_basic_land(P0, ManaColor::White);
        let units: Vec<(ManaType, ObjectId)> = colors.iter().map(|c| (*c, land)).collect();
        scenario.with_mana_pool(P0, pool(&units));
        let mut runner = scenario.build();
        runner.activate(paragon, 0).resolve();
        let three = colors == [ManaType::White, ManaType::Blue, ManaType::Black];
        assert_eq!(p1p1(&runner, paragon), u32::from(three), "{colors:?}");
        assert_eq!(
            runner.state().objects[&paragon].power(Reader::Outside),
            Some(3),
            "{colors:?}"
        );
    }
}

/// CR 602.2b + CR 400.7: the payment travels with each activation. Two Fixer
/// activations on the stack at once, the first paid with Treasure mana and the
/// second without, each resolve by their own payment.
#[test]
fn each_activation_keeps_its_own_payment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fixer = scenario
        .add_creature_from_oracle(P0, "Jetmir's Fixer", 2, 2, JETMIRS_FIXER)
        .id();
    let treasure = add_treasure(&mut scenario);
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    scenario.with_mana_pool(
        P0,
        pool(&[
            (ManaType::Red, treasure),
            (ManaType::Green, land),
            (ManaType::Red, land),
            (ManaType::Green, land),
        ]),
    );
    let mut runner = scenario.build();
    for _ in 0..2 {
        runner
            .act(GameAction::ActivateAbility {
                source_id: fixer,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate");
    }
    assert_eq!(runner.state().stack.len(), 2, "both activations wait");
    let mut events = Vec::new();
    settle(&mut runner, &mut events);
    // One activation spent Treasure mana (counter), the other did not (pump).
    assert_eq!(p1p1(&runner, fixer), 1);
    assert_eq!(
        runner.state().objects[&fixer].power(Reader::Outside),
        Some(4)
    );
}

/// CR 601.2h + CR 400.7: a Treasure sacrificed for mana is gone when the
/// activation's payment is recorded; its last known information still makes it
/// a Treasure.
#[test]
fn a_treasure_sacrificed_for_the_mana_still_counts() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fixer = scenario
        .add_creature_from_oracle(P0, "Jetmir's Fixer", 2, 2, JETMIRS_FIXER)
        .id();
    let treasure = add_treasure(&mut scenario);
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    scenario.with_mana_pool(P0, pool(&[(ManaType::Green, land)]));
    let mut runner = scenario.build();
    // A Treasure is a token: sacrificed, it ceases to exist (CR 704.5d), so only
    // its last known information remains.
    runner
        .state_mut()
        .objects
        .get_mut(&treasure)
        .expect("the Treasure")
        .is_token = true;
    runner
        .act(GameAction::ActivateAbility {
            source_id: treasure,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Treasure's mana ability");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "a Treasure adds one mana of any color, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .expect("choose red");
    assert!(
        runner.state().objects.get(&treasure).is_none(),
        "reach: the Treasure token was sacrificed for its mana and ceased to exist"
    );
    runner.activate(fixer, 0).resolve();
    assert_eq!(
        p1p1(&runner, fixer),
        1,
        "the sacrificed Treasure's mana counts"
    );
    assert_eq!(
        runner.state().objects[&fixer].power(Reader::Outside),
        Some(3),
        "no pump"
    );
}

/// CR 707.10: a copy of an activated ability isn't activated, so nothing was
/// spent to activate it. Rings of Brighthearth copies a Jetmir's Fixer
/// activation paid with Treasure mana: the original puts the counter, the copy
/// only pumps.
#[test]
fn a_copied_activation_spent_no_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fixer = scenario
        .add_creature_from_oracle(P0, "Jetmir's Fixer", 2, 2, JETMIRS_FIXER)
        .id();
    scenario.add_artifact_from_oracle(P0, "Rings of Brighthearth", RINGS_OF_BRIGHTHEARTH);
    let treasure = add_treasure(&mut scenario);
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    scenario.with_mana_pool(
        P0,
        pool(&[
            (ManaType::Red, treasure),
            (ManaType::Green, land),
            (ManaType::Colorless, land),
            (ManaType::Colorless, land),
        ]),
    );
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: fixer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the Fixer");
    let mut copied = false;
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                copied = true;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the engine accepts the action");
    }
    assert!(copied, "reach: the Rings offered the copy");
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "reach: the Rings' {{2}} was paid"
    );
    assert_eq!(
        p1p1(&runner, fixer),
        1,
        "only the original counts Treasure mana"
    );
    assert_eq!(
        runner.state().objects[&fixer].power(Reader::Outside),
        Some(4),
        "2 + the original's counter + the copy's pump"
    );
}

/// Saves written before the activation latch named its sources hold it as a bare
/// mana-type list; it decodes with no sources. A recorded payment with sources
/// round-trips through the current shape.
#[test]
fn the_activation_mana_latch_decodes_old_and_current_saves() {
    let legacy: ActivationManaSpend =
        serde_json::from_str(r#"["Red","Colorless"]"#).expect("legacy latch decodes");
    assert_eq!(legacy.types, vec![ManaType::Red, ManaType::Colorless]);
    assert!(legacy.mana_spent_source_snapshots.is_empty());

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fixer = scenario
        .add_creature_from_oracle(P0, "Jetmir's Fixer", 2, 2, JETMIRS_FIXER)
        .id();
    let treasure = add_treasure(&mut scenario);
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    scenario.with_mana_pool(
        P0,
        pool(&[(ManaType::Red, treasure), (ManaType::Green, land)]),
    );
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: fixer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the Fixer");
    let payment = runner
        .state()
        .stack
        .iter()
        .find_map(|entry| match &entry.kind {
            StackEntryKind::ActivatedAbility { ability, .. } => ability.noted_mana_payment.clone(),
            _ => None,
        })
        .expect("the activation on the stack carries its payment");
    assert_eq!(payment.mana_spent_source_snapshots.len(), 2);
    let current = ActivationManaSpend {
        types: payment.types,
        mana_spent_source_snapshots: payment.mana_spent_source_snapshots,
    };
    let json = serde_json::to_string(&current).expect("serializes");
    let decoded: ActivationManaSpend = serde_json::from_str(&json).expect("current latch decodes");
    assert_eq!(decoded, current);
}
