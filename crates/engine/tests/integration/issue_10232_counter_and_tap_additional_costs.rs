//! Issue #10232: a spell's additional cost that puts a -1/-1 counter on a creature
//! (Lethal Sting, Scarscale Ritual) or taps any number of creatures (Burn at the
//! Stake, Explosive Singularity) is paid as the spell is cast (CR 601.2h). The
//! activated costs of Hatchet Bully and Wandering Mage put the counter the same way.
//!
//! Every runtime test drives `GameRunner::act` through the `PayCost` prompt.

use engine::ai_support::{candidate_actions, legal_actions};
use engine::game::casting::can_cast_object_now;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{TapCreaturesSelectionMode, TapStateChange, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, PayCostKind, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const LETHAL_STING: &str = "As an additional cost to cast this spell, put a -1/-1 counter on a creature you control.\nDestroy target creature.";
const SCARSCALE_RITUAL: &str = "As an additional cost to cast this spell, put a -1/-1 counter on a creature you control.\nDraw two cards.";
const BURN_AT_THE_STAKE: &str = "As an additional cost to cast this spell, tap any number of untapped creatures you control.\nBurn at the Stake deals damage to any target equal to three times the number of creatures tapped this way.";
const EXPLOSIVE_SINGULARITY: &str = "As an additional cost to cast this spell, you may tap any number of untapped creatures you control. This spell costs {1} less to cast for each creature tapped this way.\nExplosive Singularity deals 10 damage to any target.";
const HATCHET_BULLY: &str =
    "{2}{R}, {T}, Put a -1/-1 counter on a creature you control: This creature deals 2 damage to any target.";
const WANDERING_MAGE: &str = "{W}, Pay 1 life: Prevent the next 2 damage that would be dealt to target creature this turn.\n{U}: Prevent the next 1 damage that would be dealt to target Cleric or Wizard creature this turn.\n{B}, Put a -1/-1 counter on a creature you control: Prevent the next 2 damage that would be dealt to target player or planeswalker this turn.";
const SOLEMNITY: &str = "Players can't get counters.\nCounters can't be put on artifacts, creatures, enchantments, or lands.";
const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const VIZIER: &str = "If one or more -1/-1 counters would be put on a creature you control, that many -1/-1 counters minus one are put on it instead.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

fn pool(colors: &[ManaType], generic: usize) -> Vec<ManaUnit> {
    colors
        .iter()
        .copied()
        .chain(std::iter::repeat_n(ManaType::Colorless, generic))
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn sorcery(scenario: &mut GameScenario, name: &str, cost: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn lethal_sting(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(P0, pool(&[ManaType::Black], 2));
    sorcery(scenario, "Lethal Sting", "{2}{B}", LETHAL_STING)
}

fn burn_at_the_stake(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(P0, pool(&[ManaType::Red; 3], 2));
    sorcery(
        scenario,
        "Burn at the Stake",
        "{2}{R}{R}{R}",
        BURN_AT_THE_STAKE,
    )
}

fn cast_action(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn can_cast(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

fn can_activate(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(action, GameAction::ActivateAbility { source_id, ability_index, .. }
            if (*source_id, *ability_index) == (source, index))
    })
}

/// Cast `spell` and answer its target prompt, if it has one, with `target`.
fn announce(runner: &mut GameRunner, spell: ObjectId, target: Option<TargetRef>) {
    let action = cast_action(runner, spell);
    runner.act(action).expect("the spell can be announced");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target })
            .expect("the target is legal");
    }
}

fn select(cards: &[ObjectId]) -> GameAction {
    GameAction::SelectCards {
        cards: cards.to_vec(),
    }
}

fn minus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Minus1Minus1)
        .copied()
        .unwrap_or(0)
}

/// The open prompt puts one -1/-1 counter on one of exactly `eligible`.
fn assert_counter_prompt(runner: &GameRunner, eligible: &[ObjectId]) {
    let WaitingFor::PayCost {
        player,
        kind,
        choices,
        count,
        min_count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the counter payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        *kind,
        PayCostKind::PutCounters {
            counter_type: CounterType::Minus1Minus1,
            count: 1,
        }
    );
    assert_eq!((*min_count, *count), (1, 1));
    assert_eq!(choices, eligible);
}

/// The open prompt taps any number of exactly `eligible`.
fn assert_tap_prompt(runner: &GameRunner, eligible: &[ObjectId]) {
    let WaitingFor::PayCost {
        player,
        kind,
        choices,
        count,
        min_count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the tap payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        *kind,
        PayCostKind::TapCreatures {
            mode: TapCreaturesSelectionMode::AnyNumber,
            direction: TapStateChange::Tap,
        }
    );
    assert_eq!((*min_count, *count), (0, eligible.len()));
    assert_eq!(choices, eligible);
}

fn assert_on_stack(runner: &GameRunner, spell: ObjectId) {
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.source_id),
        Some(spell),
        "the paid spell is on the stack at {:?}",
        runner.state().waiting_for
    );
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Save and reload the game at the current prompt.
fn reload(runner: &GameRunner) -> GameRunner {
    let save = PersistedGameState::capture(runner.state().clone());
    let restored: PersistedGameState =
        serde_json::from_slice(&serde_json::to_vec(&save).unwrap()).unwrap();
    GameRunner::from_state(
        restored
            .prepare_for_restore(PersistedRestoreFinalization::Immediate)
            .unwrap()
            .finalize_immediately()
            .unwrap(),
    )
}

/// CR 601.2h + CR 122.1: Lethal Sting's caster puts the counter on a creature they
/// control, including one another player owns, before the spell is on the stack.
#[test]
fn lethal_sting_puts_a_counter_on_a_creature_its_caster_controls() {
    let mut scenario = main_phase();
    let spell = lethal_sting(&mut scenario);
    let owned = scenario.add_vanilla(P0, 2, 2);
    let borrowed = scenario
        .add_creature(P1, "Borrowed creature", 3, 3)
        .controlled_by(P0)
        .id();
    let victim = scenario.add_vanilla(P1, 4, 4);
    let mut runner = scenario.build();

    assert!(can_cast(&runner, spell));
    announce(&mut runner, spell, Some(TargetRef::Object(victim)));
    assert_counter_prompt(&runner, &[owned, borrowed]);
    assert_eq!(minus_counters(&runner, borrowed), 0);

    // CR 118.3: the payer can't use a creature they don't control, none, or two.
    for illegal in [vec![victim], vec![], vec![owned, borrowed]] {
        assert!(runner.act(select(&illegal)).is_err(), "{illegal:?}");
    }
    let mut runner = reload(&runner);
    assert_counter_prompt(&runner, &[owned, borrowed]);
    runner.act(select(&[borrowed])).unwrap();

    assert_on_stack(&runner, spell);
    assert_eq!(minus_counters(&runner, borrowed), 1);
    assert_eq!(minus_counters(&runner, owned), 0);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(minus_counters(&runner, borrowed), 1);
    assert_settled(&runner);
}

/// Lethal Sting's ruling (from its MTGJSON record): "If you don't control any
/// creatures or can't put any -1/-1 counters on any creature you control, you can't
/// cast Lethal Sting." (CR 614.17b).
#[test]
fn lethal_sting_cannot_be_cast_when_no_creature_can_get_the_counter() {
    for under_solemnity in [false, true] {
        let mut scenario = main_phase();
        let spell = lethal_sting(&mut scenario);
        // One creature on the battlefield either way, so the spell's only target.
        let creature = scenario.add_vanilla(if under_solemnity { P0 } else { P1 }, 4, 4);
        if under_solemnity {
            scenario.add_enchantment_from_oracle(P1, "Solemnity", SOLEMNITY);
        }
        let mut runner = scenario.build();

        assert!(!can_cast(&runner, spell), "Solemnity: {under_solemnity}");
        let action = cast_action(&runner, spell);
        assert!(runner.act(action).is_err(), "Solemnity: {under_solemnity}");
        assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
        assert_eq!(runner.state().players[0].mana_pool.total(), 3);
        assert_settled(&runner);
    }
}

/// CR 118.11: Vizier of Remedies puts no counter instead of one, and the cost is
/// still paid.
#[test]
fn a_replaced_counter_still_pays_for_lethal_sting() {
    let mut scenario = main_phase();
    let spell = lethal_sting(&mut scenario);
    let vizier = scenario
        .add_creature_from_oracle(P0, "Vizier of Remedies", 2, 1, VIZIER)
        .id();
    let victim = scenario.add_vanilla(P1, 4, 4);
    let mut runner = scenario.build();

    announce(&mut runner, spell, Some(TargetRef::Object(victim)));
    assert_counter_prompt(&runner, &[vizier]);
    runner.act(select(&[vizier])).unwrap();
    assert_on_stack(&runner, spell);
    assert_eq!(minus_counters(&runner, vizier), 0);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_settled(&runner);
}

/// CR 616.1: with Vorinclex and Vizier of Remedies the caster orders the two
/// replacements, and the cast then continues with the counters that order gives.
#[test]
fn lethal_sting_finishes_after_ordering_counter_replacements() {
    for (first, counters) in [
        ("Vorinclex, Monstrous Raider", 1),
        ("Vizier of Remedies", 0),
    ] {
        let mut scenario = main_phase();
        let spell = lethal_sting(&mut scenario);
        let recipient = scenario.add_vanilla(P0, 5, 5);
        let vorinclex = scenario
            .add_creature_from_oracle(P0, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX)
            .id();
        let vizier = scenario
            .add_creature_from_oracle(P0, "Vizier of Remedies", 2, 1, VIZIER)
            .id();
        let victim = scenario.add_vanilla(P1, 4, 4);
        let mut runner = scenario.build();

        announce(&mut runner, spell, Some(TargetRef::Object(victim)));
        assert_counter_prompt(&runner, &[recipient, vorinclex, vizier]);
        runner.act(select(&[recipient])).unwrap();
        let mut runner = reload(&runner);
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected the replacement order, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        let index = candidates
            .iter()
            .position(|candidate| runner.state().objects[&candidate.source_id].name == first)
            .expect("both replacements are offered");
        assert_eq!(minus_counters(&runner, recipient), 0);
        runner.act(GameAction::ChooseReplacement { index }).unwrap();

        assert_on_stack(&runner, spell);
        assert_eq!(minus_counters(&runner, recipient), counters, "{first}");
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
        assert_settled(&runner);
    }
}

/// CR 601.2h: backing out at the prompt leaves nothing paid.
#[test]
fn lethal_sting_can_be_cancelled_at_the_counter_prompt() {
    let mut scenario = main_phase();
    let spell = lethal_sting(&mut scenario);
    let creature = scenario.add_vanilla(P0, 2, 2);
    let victim = scenario.add_vanilla(P1, 4, 4);
    let mut runner = scenario.build();

    announce(&mut runner, spell, Some(TargetRef::Object(victim)));
    assert_counter_prompt(&runner, &[creature]);
    runner.act(GameAction::CancelCast).unwrap();
    assert_eq!(minus_counters(&runner, creature), 0);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);
    assert_settled(&runner);
}

/// CR 734.1: a cast abandoned while its mana is being paid takes back the counter
/// and the taps already paid for it.
#[test]
fn abandoning_the_mana_payment_reverses_the_counter_and_the_taps() {
    let mut scenario = main_phase();
    scenario.with_mana_pool(P0, pool(&[ManaType::Black, ManaType::Red], 2));
    let sting = sorcery(&mut scenario, "Lethal Sting", "{2}{B}", LETHAL_STING);
    let burn = sorcery(
        &mut scenario,
        "Burn at the Stake",
        "{2}{R}{R}{R}",
        BURN_AT_THE_STAKE,
    );
    let creature = scenario.add_vanilla(P0, 3, 3);
    let victim = scenario.add_vanilla(P1, 4, 4);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();

    for (spell, target) in [
        (sting, TargetRef::Object(victim)),
        (burn, TargetRef::Player(P1)),
    ] {
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id: runner.state().objects[&spell].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            })
            .unwrap();
        runner
            .act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost { .. }
        ));
        runner.act(select(&[creature])).unwrap();
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            (
                minus_counters(&runner, creature),
                runner.state().objects[&creature].tapped
            ),
            (u32::from(spell == sting), spell == burn)
        );
        runner.act(GameAction::CancelCast).unwrap();
        assert_eq!(minus_counters(&runner, creature), 0);
        assert!(!runner.state().objects[&creature].tapped);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
        assert_settled(&runner);
    }
}

/// The same cost on a spell with no target.
#[test]
fn scarscale_ritual_puts_a_counter_and_draws_two() {
    let mut scenario = main_phase();
    scenario.with_mana_pool(P0, pool(&[ManaType::Black], 1));
    scenario.with_library_top(P0, &["First", "Second", "Third"]);
    let spell = sorcery(
        &mut scenario,
        "Scarscale Ritual",
        "{1}{U/B}",
        SCARSCALE_RITUAL,
    );
    let creature = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();

    announce(&mut runner, spell, None);
    assert_counter_prompt(&runner, &[creature]);
    runner.act(select(&[creature])).unwrap();
    // CR 704.5f: the 1/1 that got the counter dies before anyone can respond.
    assert_on_stack(&runner, spell);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].hand.len(), 2);
    assert_settled(&runner);
}

/// CR 107.1c + CR 601.2h + CR 701.26a: Burn at the Stake taps the chosen untapped
/// creatures its caster controls and deals three damage for each. A creature that
/// came under its caster's control this turn can be tapped: CR 302.6 restricts only
/// costs with the tap or untap symbol.
#[test]
fn burn_at_the_stake_taps_the_chosen_creatures_and_counts_them() {
    for tapped_count in [0usize, 1, 2, 3] {
        let mut scenario = main_phase();
        let spell = burn_at_the_stake(&mut scenario);
        let first = scenario.add_vanilla(P0, 1, 1);
        let second = scenario.add_vanilla(P0, 2, 2);
        let summoning_sick = scenario
            .add_creature(P0, "New arrival", 1, 1)
            .with_summoning_sickness()
            .id();
        let already_tapped = scenario.add_vanilla(P0, 5, 5);
        let theirs = scenario.add_vanilla(P1, 3, 3);
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&already_tapped)
            .unwrap()
            .tapped = true;
        let eligible = [first, second, summoning_sick];
        let chosen = &eligible[..tapped_count];

        announce(&mut runner, spell, Some(TargetRef::Player(P1)));
        assert_tap_prompt(&runner, &eligible);
        for illegal in [vec![already_tapped], vec![theirs], vec![first, first]] {
            assert!(runner.act(select(&illegal)).is_err(), "{illegal:?}");
        }
        assert!(
            candidate_actions(runner.state())
                .iter()
                .any(|candidate| candidate.action == select(chosen)),
            "the AI can choose {tapped_count}"
        );
        let mut runner = reload(&runner);
        runner.act(select(chosen)).unwrap();

        assert_on_stack(&runner, spell);
        for id in eligible {
            assert_eq!(runner.state().objects[&id].tapped, chosen.contains(&id));
        }
        assert!(!runner.state().objects[&theirs].tapped);
        let mut runner = reload(&runner);
        runner.advance_until_stack_empty();
        assert_eq!(runner.life(P1), 20 - 3 * tapped_count as i32);
        assert_settled(&runner);
    }
}

/// CR 107.1c: on a wide board the AI is still offered every number of creatures,
/// from none to all of them.
#[test]
fn the_ai_is_offered_every_tap_count_on_a_wide_board() {
    let mut scenario = main_phase();
    let spell = burn_at_the_stake(&mut scenario);
    let creatures: Vec<ObjectId> = (0..14).map(|_| scenario.add_vanilla(P0, 1, 1)).collect();
    let mut runner = scenario.build();

    announce(&mut runner, spell, Some(TargetRef::Player(P1)));
    assert_tap_prompt(&runner, &creatures);
    let offered: Vec<Vec<ObjectId>> = candidate_actions(runner.state())
        .into_iter()
        .filter_map(|candidate| match candidate.action {
            GameAction::SelectCards { cards } => Some(cards),
            _ => None,
        })
        .collect();
    for size in 0..=creatures.len() {
        assert!(offered.iter().any(|cards| cards.len() == size), "{size}");
    }

    runner.act(select(&creatures)).unwrap();
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 20 - 3 * 14);
}

/// CR 107.1c: zero creatures is a legal number to tap, so no prompt is needed.
#[test]
fn burn_at_the_stake_with_no_creatures_deals_no_damage() {
    let mut scenario = main_phase();
    let spell = burn_at_the_stake(&mut scenario);
    let theirs = scenario.add_vanilla(P1, 3, 3);
    let mut runner = scenario.build();

    assert!(can_cast(&runner, spell));
    announce(&mut runner, spell, Some(TargetRef::Player(P1)));
    assert_on_stack(&runner, spell);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 20);
    assert!(!runner.state().objects[&theirs].tapped);
    assert_settled(&runner);
}

/// Burn at the Stake's ruling (from its MTGJSON record): "The amount of damage Burn
/// at the Stake deals won't change if any creatures tapped to cast it become
/// untapped or leave the battlefield before it resolves." A token that left has also
/// ceased to exist (CR 111.7). Another player's tap in response isn't counted either.
#[test]
fn burn_at_the_stake_damage_is_fixed_when_the_cost_is_paid() {
    let mut scenario = main_phase();
    let spell = burn_at_the_stake(&mut scenario);
    let dies = scenario.add_vanilla(P0, 1, 1);
    let token = scenario.add_vanilla(P0, 1, 1);
    let untaps = scenario.add_vanilla(P0, 1, 1);
    let mut murders = Vec::new();
    for _ in 0..2 {
        murders.push(
            scenario
                .add_spell_to_hand_from_oracle(P1, "Murder", true, "Destroy target creature.")
                .id(),
        );
    }
    let pressure_point = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Pressure Point",
            true,
            "Tap target creature.\nDraw a card.",
        )
        .id();
    scenario.with_library_top(P1, &["Drawn"]);
    let bystander = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&token).unwrap().is_token = true;

    announce(&mut runner, spell, Some(TargetRef::Player(P1)));
    assert_tap_prompt(&runner, &[dies, token, untaps, bystander]);
    runner.act(select(&[dies, token, untaps])).unwrap();
    runner.state_mut().objects.get_mut(&untaps).unwrap().tapped = false;

    for (response, target) in [
        (murders[0], dies),
        (murders[1], token),
        (pressure_point, bystander),
    ] {
        runner.act(GameAction::PassPriority).unwrap();
        announce(&mut runner, response, Some(TargetRef::Object(target)));
        assert_on_stack(&runner, response);
        runner.resolve_top();
        assert_on_stack(&runner, spell);
    }
    assert_eq!(runner.state().objects[&dies].zone, Zone::Graveyard);
    assert!(!runner.state().battlefield.contains(&token));
    assert!(runner.state().objects[&bystander].tapped);

    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 20 - 9);
    assert_settled(&runner);
}

/// CR 707.10: a copy of Burn at the Stake copies the choices made for its cost, so it
/// deals the same damage and taps nothing.
#[test]
fn a_copy_of_burn_at_the_stake_keeps_the_number_tapped() {
    let mut scenario = main_phase();
    let spell = burn_at_the_stake(&mut scenario);
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
        .id();
    let creatures = [
        scenario.add_vanilla(P0, 1, 1),
        scenario.add_vanilla(P0, 1, 1),
    ];
    let spare = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();

    announce(&mut runner, spell, Some(TargetRef::Player(P1)));
    runner.act(select(&creatures)).unwrap();
    announce(&mut runner, twincast, Some(TargetRef::Object(spell)));
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::CopyRetarget { .. } => {
                runner
                    .act(GameAction::KeepAllCopyTargets)
                    .expect("keep the copied target");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert_eq!(runner.life(P1), 20 - 6 - 6);
    assert!(!runner.state().objects[&spare].tapped);
    assert_settled(&runner);
}

/// CR 601.2f + CR 601.2h: the creatures tapped for Explosive Singularity lower its
/// total by {1} each, and its colored mana is still paid.
#[test]
fn explosive_singularity_costs_one_less_for_each_creature_tapped() {
    for (tapped_count, mana_left) in [(None, 0), (Some(0), 0), (Some(2), 2), (Some(3), 3)] {
        let mut scenario = main_phase();
        scenario.with_mana_pool(P0, pool(&[ManaType::Red; 2], 8));
        let spell = sorcery(
            &mut scenario,
            "Explosive Singularity",
            "{8}{R}{R}",
            EXPLOSIVE_SINGULARITY,
        );
        let creatures = [
            scenario.add_vanilla(P0, 1, 1),
            scenario.add_vanilla(P0, 1, 1),
            scenario.add_vanilla(P0, 1, 1),
        ];
        let mut runner = scenario.build();

        let action = cast_action(&runner, spell);
        runner.act(action).unwrap();
        let mut asked = false;
        for _ in 0..10 {
            match runner.state().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } => {
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Player(P1)),
                        })
                        .unwrap();
                }
                WaitingFor::OptionalCostChoice { .. } => {
                    asked = true;
                    runner
                        .act(GameAction::DecideOptionalCost {
                            index: usize::from(tapped_count.is_none()),
                        })
                        .unwrap();
                }
                WaitingFor::PayCost { .. } => {
                    assert_tap_prompt(&runner, &creatures);
                    let count = tapped_count.expect("the cost was accepted");
                    runner.act(select(&creatures[..count])).unwrap();
                }
                _ => break,
            }
        }
        assert!(asked, "the optional tap is offered");
        assert_on_stack(&runner, spell);
        for (index, id) in creatures.iter().enumerate() {
            assert_eq!(
                runner.state().objects[id].tapped,
                index < tapped_count.unwrap_or(0)
            );
        }
        assert_eq!(runner.state().players[0].mana_pool.total(), mana_left);
        runner.advance_until_stack_empty();
        assert_eq!(runner.life(P1), 10);
        assert_settled(&runner);
    }
}

/// CR 601.2f-h: Explosive Singularity can be cast when only the creatures tapped
/// for it make its total payable. A creature tapped for the cost can't also be tapped
/// for mana (CR 118.3), so Llanowar Elves counts once.
#[test]
fn explosive_singularity_is_castable_on_the_discount_it_can_earn() {
    for (generic, mana_creature, castable) in [(5, true, true), (4, false, false), (4, true, false)]
    {
        let mut scenario = main_phase();
        scenario.with_mana_pool(P0, pool(&[ManaType::Red; 2], generic));
        let spell = sorcery(
            &mut scenario,
            "Explosive Singularity",
            "{8}{R}{R}",
            EXPLOSIVE_SINGULARITY,
        );
        let mut creatures = vec![
            scenario.add_vanilla(P0, 1, 1),
            scenario.add_vanilla(P0, 1, 1),
        ];
        creatures.push(if mana_creature {
            scenario
                .add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, "{T}: Add {G}.")
                .id()
        } else {
            scenario.add_vanilla(P0, 1, 1)
        });
        let mut runner = scenario.build();
        assert_eq!(
            can_cast_object_now(runner.state(), P0, spell),
            castable,
            "{generic} generic, Llanowar Elves: {mana_creature}"
        );
        if !castable {
            continue;
        }
        let action = cast_action(&runner, spell);
        runner.act(action).unwrap();
        for _ in 0..10 {
            match runner.state().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } => {
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Player(P1)),
                        })
                        .unwrap();
                }
                WaitingFor::OptionalCostChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalCost { index: 0 })
                        .unwrap();
                }
                WaitingFor::PayCost { .. } => {
                    runner.act(select(&creatures)).unwrap();
                }
                _ => break,
            }
        }
        assert_on_stack(&runner, spell);
        assert_eq!(runner.state().players[0].mana_pool.total(), 0);
        runner.advance_until_stack_empty();
        assert_eq!(runner.life(P1), 10);
        assert_settled(&runner);
    }
}

/// CR 602.2b: the same counter cost on an activated ability. Hatchet Bully can
/// choose itself.
#[test]
fn hatchet_bully_pays_its_counter_before_dealing_damage() {
    let mut scenario = main_phase();
    scenario.with_mana_pool(P0, pool(&[ManaType::Red], 2));
    let bully = scenario
        .add_creature_from_oracle(P0, "Hatchet Bully", 3, 3, HATCHET_BULLY)
        .id();
    let other = scenario.add_vanilla(P0, 2, 2);
    scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();

    let activate = GameAction::ActivateAbility {
        source_id: bully,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(can_activate(&runner, bully, 0));
    runner.act(activate).unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
    }
    assert_counter_prompt(&runner, &[bully, other]);
    runner.act(select(&[bully])).unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
    }

    assert_on_stack(&runner, bully);
    assert_eq!(minus_counters(&runner, bully), 1);
    assert_eq!(minus_counters(&runner, other), 0);
    assert!(runner.state().objects[&bully].tapped);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 18);
    assert_settled(&runner);
}

/// Wandering Mage's third ability has no {T}. Under Solemnity no creature can get the
/// counter, so it can't be activated (CR 614.17b).
#[test]
fn wandering_mage_needs_a_creature_that_can_get_the_counter() {
    for under_solemnity in [false, true] {
        let mut scenario = main_phase();
        scenario.with_mana_pool(P0, pool(&[ManaType::Black], 0));
        let mage = scenario
            .add_creature_from_oracle(P0, "Wandering Mage", 0, 3, WANDERING_MAGE)
            .id();
        if under_solemnity {
            scenario.add_enchantment_from_oracle(P1, "Solemnity", SOLEMNITY);
        }
        let mut runner = scenario.build();
        let activate = GameAction::ActivateAbility {
            source_id: mage,
            ability_index: 2,
            payment_mode: CastPaymentMode::Auto,
        };
        assert_eq!(can_activate(&runner, mage, 2), !under_solemnity);
        let result = runner.act(activate);
        if under_solemnity {
            assert!(result.is_err());
            assert_eq!(runner.state().players[0].mana_pool.total(), 1);
            assert_settled(&runner);
            continue;
        }
        for _ in 0..3 {
            match runner.state().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } => {
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Player(P0)),
                        })
                        .unwrap();
                }
                WaitingFor::PayCost { .. } => {
                    assert_counter_prompt(&runner, &[mage]);
                    runner.act(select(&[mage])).unwrap();
                }
                _ => break,
            }
        }
        assert_on_stack(&runner, mage);
        assert_eq!(minus_counters(&runner, mage), 1);
        assert!(!runner.state().objects[&mage].tapped);
    }
}
