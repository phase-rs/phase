//! Ironscale Hydra (Command Zone #51): "If a creature would deal combat damage
//! to this creature, prevent that damage and put a +1/+1 counter on this
//! creature."
//!
//! The Hydra is built from its verbatim Oracle text via
//! `add_creature_from_oracle`, so the parsed replacement (a self-scoped,
//! creature-sourced, combat-only prevention shield with a self +1/+1 counter
//! rider) is exercised exactly as production sees it.
//!
//! Ruling (2020-01-24): "You put only one +1/+1 counter on Ironscale Hydra per
//! creature whose combat damage is prevented, no matter how much damage would
//! have been dealt." Combat damage is proposed as one event per (source,
//! recipient) assignment, so the rider runs once per prevented event (CR 615.5).
//!
//! Out of scope: the CR 615.12 ruling ("damage that can't be prevented … you'll
//! simultaneously put a +1/+1 counter on it") — tracked as Command Zone #172.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

use super::rules::run_combat;
use super::unpreventable_damage_prevention_effects::{
    assert_batch_settled, bolt_at, creature_with_keywords, faithmender_and_leyline, fight,
    fight_answering, offered, preferring, rider_board, scales_and_season,
};

/// Ironscale Hydra — verbatim Oracle text (MTGJSON AtomicCards).
const IRONSCALE: &str = "If a creature would deal combat damage to this creature, prevent that damage and put a +1/+1 counter on this creature.";

/// Count of +1/+1 counters on an object (CR 122.1), `0` if absent.
fn plus1_counters(runner: &GameRunner, obj: ObjectId) -> u32 {
    runner.state().objects[&obj]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn life_of(runner: &GameRunner, player: PlayerId) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.life)
        .expect("player exists")
}

/// Advance to the declare-blockers prompt, passing any priority window opened
/// after attackers are declared (CR 508.2).
fn advance_to_declare_blockers(runner: &mut GameRunner) {
    for _ in 0..32 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority before blockers must succeed");
            }
            ref other => panic!("expected DeclareBlockers or Priority, got {other:?}"),
        }
    }
    panic!("never reached the DeclareBlockers prompt");
}

/// Completion boundary: combat damage was dealt and the game settled back into
/// a clean priority window (no pending prompt, nothing on the stack).
fn assert_combat_settled(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "combat must settle into a priority window, got {:?}",
        state.waiting_for
    );
    assert!(
        state.stack.is_empty(),
        "nothing may remain on the stack after combat damage"
    );
    assert!(
        matches!(
            state.phase,
            Phase::CombatDamage | Phase::EndCombat | Phase::PostCombatMain
        ),
        "combat damage must have been dealt, phase is {:?}",
        state.phase
    );
}

/// CR 615.1a + CR 615.5 + CR 510.2: blocked by one 3/3, the Hydra's combat
/// damage from the blocker is prevented and exactly ONE +1/+1 counter is put on
/// it (ruling: one counter per creature, not one per point of damage). The
/// Hydra's own combat damage to the blocker is not prevented.
#[test]
fn ironscale_single_blocker_prevents_and_adds_one_counter() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hydra = scenario
        .add_creature_from_oracle(P0, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id();
    let blocker = scenario.add_creature(P1, "Hill Giant", 3, 3).id();

    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(hydra, AttackTarget::Player(P1))])
        .expect("P0 attacks with the Hydra");
    advance_to_declare_blockers(&mut runner);
    runner
        .declare_blockers(&[(blocker, hydra)])
        .expect("P1 blocks the Hydra with the 3/3");
    runner.combat_damage();
    assert_combat_settled(&runner);

    // Reach guard + negative: the Hydra's 5 damage to the blocker landed (the
    // shield is scoped to damage dealt TO the Hydra), so combat damage happened.
    assert_eq!(
        runner.state().objects[&blocker].zone,
        Zone::Graveyard,
        "the Hydra's own combat damage to the blocker must not be prevented"
    );

    assert_eq!(
        runner.state().objects[&hydra].damage_marked(Reader::Outside),
        0,
        "CR 615.1a: the blocker's 3 combat damage to the Hydra must be prevented"
    );
    assert_eq!(
        plus1_counters(&runner, hydra),
        1,
        "ruling: exactly one +1/+1 counter per creature whose damage was prevented"
    );
    assert_eq!(runner.state().objects[&hydra].zone, Zone::Battlefield);
}

/// CR 615.5 + CR 510.2: double-blocked by two 2/2s, the Hydra receives two
/// separate prevented combat-damage events and gets one counter for EACH
/// source creature (2), not one aggregate counter (1) and not one per point
/// (4). A different P0 creature dealt combat damage by a third blocker is not
/// protected (the shield is self-scoped).
#[test]
fn ironscale_gang_block_adds_one_counter_per_source_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hydra = scenario
        .add_creature_from_oracle(P0, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id();
    let ally = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let first = scenario.add_creature(P1, "First Blocker", 2, 2).id();
    let second = scenario.add_creature(P1, "Second Blocker", 2, 2).id();
    let ally_blocker = scenario.add_creature(P1, "Hill Giant", 3, 3).id();

    let mut runner = scenario.build();

    run_combat(
        &mut runner,
        vec![hydra, ally],
        vec![(first, hydra), (second, hydra), (ally_blocker, ally)],
    );
    assert_combat_settled(&runner);

    // Reach guard: both 2/2 blockers took lethal from the Hydra, so both
    // 2-damage events back at the Hydra are real.
    assert_eq!(
        runner.state().objects[&first].zone,
        Zone::Graveyard,
        "reach guard: the first blocker must have died to the Hydra"
    );
    assert_eq!(
        runner.state().objects[&second].zone,
        Zone::Graveyard,
        "reach guard: the second blocker must have died to the Hydra"
    );

    assert_eq!(
        plus1_counters(&runner, hydra),
        2,
        "CR 615.5 + ruling: one +1/+1 counter per source creature whose damage was prevented"
    );
    assert_eq!(
        runner.state().objects[&hydra].damage_marked(Reader::Outside),
        0,
        "CR 615.1a: both blockers' combat damage to the Hydra must be prevented"
    );

    // Negative (recipient scope): the 3/3's combat damage to P0's other
    // creature is not prevented by the Hydra's self-scoped shield.
    assert_eq!(
        runner.state().objects[&ally].zone,
        Zone::Graveyard,
        "the Hydra's shield must not protect another creature"
    );
}

/// CR 702.19b + CR 510.1a: a 7/7 trampler blocked by the Hydra assigns lethal
/// damage (5) to the Hydra without regard to the prevention shield, and the
/// excess 2 tramples over to the defending player — that player-recipient
/// event is not prevented. The Hydra gets one counter.
#[test]
fn ironscale_blocking_trampler_takes_lethal_assignment_and_excess_hits_player() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let trampler = scenario.add_creature(P0, "Trampler", 7, 7).trample().id();
    let hydra = scenario
        .add_creature_from_oracle(P1, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id();

    let mut runner = scenario.build();
    let life_before = life_of(&runner, P1);

    run_combat(&mut runner, vec![trampler], vec![(hydra, trampler)]);
    assert_combat_settled(&runner);

    assert_eq!(
        life_of(&runner, P1) - life_before,
        -2,
        "CR 702.19b: lethal (5) is assigned to the Hydra; only the excess 2 tramples over \
         and the player-recipient damage is not prevented"
    );
    assert_eq!(
        runner.state().objects[&trampler].damage_marked(Reader::Outside),
        5,
        "the Hydra's own combat damage to the trampler must land"
    );
    assert_eq!(
        runner.state().objects[&hydra].damage_marked(Reader::Outside),
        0,
        "CR 615.1a: the trampler's assigned combat damage to the Hydra must be prevented"
    );
    assert_eq!(
        plus1_counters(&runner, hydra),
        1,
        "ruling: one +1/+1 counter for the one creature whose damage was prevented"
    );
}

/// CR 615.1a: the shield prevents only damage dealt TO the Hydra — its own
/// unblocked combat damage to a player is dealt in full and adds no counter.
#[test]
fn ironscale_unblocked_damage_to_player_is_not_prevented() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hydra = scenario
        .add_creature_from_oracle(P0, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id();

    let mut runner = scenario.build();

    // Structural reach guard: the shield is installed, self-scoped.
    assert!(
        runner.state().objects[&hydra]
            .replacement_definitions
            .as_slice()
            .iter()
            .any(|def| def.event == ReplacementEvent::DamageDone
                && def.valid_card == Some(TargetFilter::SelfRef)),
        "the Hydra must carry its self-scoped DamageDone prevention shield"
    );

    let life_before = life_of(&runner, P1);
    run_combat(&mut runner, vec![hydra], vec![]);
    assert_combat_settled(&runner);

    assert_eq!(
        life_of(&runner, P1) - life_before,
        -5,
        "the Hydra's combat damage to the defending player must not be prevented"
    );
    assert_eq!(
        plus1_counters(&runner, hydra),
        0,
        "no damage was prevented, so no counter is put on the Hydra"
    );
}

/// CR 615.1a: noncombat damage is still dealt — from a creature source (the
/// "combat damage" scope refuses it) and from a noncreature source (the "a
/// creature" source filter and the combat scope both refuse it). The same game
/// then proceeds to combat, where the shield is live: the blocker's 2 combat
/// damage (lethal on top of the 3 already marked, were it dealt) is prevented
/// and one counter is added.
#[test]
fn ironscale_noncombat_damage_is_dealt_then_combat_damage_is_prevented() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );

    let hydra = scenario
        .add_creature_from_oracle(P0, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id();
    // P0's own sources: the shield is controller-agnostic ("a creature"), and
    // P0 holds priority on its own turn.
    let pinger = scenario
        .add_creature_from_oracle(
            P0,
            "Pinger",
            1,
            1,
            "{T}: This creature deals 1 damage to any target.",
        )
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Shock Probe",
            true,
            "This spell deals 2 damage to any target.",
        )
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let blocker = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();

    let mut runner = scenario.build();

    // (a) Noncombat damage from a creature source.
    let ping_index = runner.state().objects[&pinger]
        .abilities
        .iter()
        .position(|a| matches!(a.kind, AbilityKind::Activated))
        .expect("the pinger exposes its activated ability");
    let outcome = runner
        .activate(pinger, ping_index)
        .target_objects(&[hydra])
        .resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "the ping must resolve cleanly, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&hydra].damage_marked(Reader::Outside),
        1,
        "noncombat damage from a creature is not combat damage and must be dealt"
    );
    assert_eq!(plus1_counters(&runner, hydra), 0);

    // (b) Noncombat damage from a noncreature source.
    let outcome = runner.cast(shock).target_objects(&[hydra]).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "the spell must resolve cleanly, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&hydra].damage_marked(Reader::Outside),
        3,
        "noncombat damage from a noncreature spell must be dealt"
    );
    assert_eq!(plus1_counters(&runner, hydra), 0);

    // (c) Same game: combat damage from a creature is prevented — the shield
    // is live, so the negatives above are not vacuous.
    run_combat(&mut runner, vec![hydra], vec![(blocker, hydra)]);
    assert_combat_settled(&runner);

    assert_eq!(
        runner.state().objects[&blocker].zone,
        Zone::Graveyard,
        "reach guard: the blocker took the Hydra's combat damage"
    );
    assert_eq!(
        runner.state().objects[&hydra].damage_marked(Reader::Outside),
        3,
        "CR 615.1a: the blocker's combat damage must be prevented (no new damage marked)"
    );
    assert_eq!(plus1_counters(&runner, hydra), 1);
    assert_eq!(
        runner.state().objects[&hydra].zone,
        Zone::Battlefield,
        "with 3 damage marked, an unprevented 2 would have been lethal"
    );
}

/// CR 615.5 provenance: two Hydras fight each other. Each is the other's "a
/// creature" source; each shield prevents only the damage dealt to its own host
/// and puts its counter on its own host — a cross-bound rider would put two
/// counters on one Hydra and none on the other.
#[test]
fn ironscale_two_hydras_each_rider_binds_its_own_host() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let attacker = scenario
        .add_creature_from_oracle(P0, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id();
    let defender = scenario
        .add_creature_from_oracle(P1, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id();

    let mut runner = scenario.build();

    run_combat(&mut runner, vec![attacker], vec![(defender, attacker)]);
    assert_combat_settled(&runner);

    for (label, hydra) in [("attacking", attacker), ("blocking", defender)] {
        assert_eq!(
            runner.state().objects[&hydra].damage_marked(Reader::Outside),
            0,
            "the {label} Hydra's shield must prevent the other Hydra's combat damage"
        );
        assert_eq!(
            plus1_counters(&runner, hydra),
            1,
            "the {label} Hydra's rider must put exactly one counter on its own host"
        );
        assert_eq!(runner.state().objects[&hydra].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&hydra].power(Reader::Outside),
            Some(6),
            "the {label} Hydra is 6/6 with its counter"
        );
    }
}

// ---------------------------------------------------------------------------
// Rider pauses inside a combat batch, asked at the leg or at the aggregate drain (CR 510.2, CR 615.5, CR 616.1, CR 616.1g)
// ---------------------------------------------------------------------------

const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";
const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";
const FURNACE_OF_RATH: &str = "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const BOROS_SWIFTBLADE: &str = "Double strike";
const FIENDSLAYER_PALADIN: &str = "First strike (This creature deals combat damage before creatures without first strike.)\nLifelink (Damage dealt by this creature also causes you to gain that much life.)\nThis creature can't be the target of black or red spells your opponents control.";

fn lightning_bolt(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .id()
}

fn ironscale(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(owner, "Ironscale Hydra", 5, 5, IRONSCALE)
        .id()
}

fn prevented(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, GameEvent::DamagePrevented { .. }))
        .count()
}

/// CR 616.1 + CR 616.1g: the Hydra's one counter meets its controller's Hardened Scales and
/// Doubling Season, an order that controller chooses (Hardened Scales' ruling: "you choose the
/// order to apply those effects"), asked inside the combat damage batch: Hardened Scales first
/// (1+1)×2 = 4, Doubling Season first 1×2+1 = 3. Nothing is left parked, so the state-based
/// actions run: the blocking Centaur Courser dies to its 5 damage (CR 704.3, CR 704.5g), and so
/// does a Grizzly Bears to Lightning Bolt afterwards.
#[test]
fn ironscale_counter_order_is_asked_inside_the_batch() {
    for scales_first in [true, false] {
        let mut scenario = rider_board();
        let hydra = ironscale(&mut scenario, P0);
        let (scales, season) = scales_and_season(&mut scenario, P0);
        let courser = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let bolt = lightning_bolt(&mut scenario);
        let mut runner = scenario.build();
        let first = if scales_first { scales } else { season };

        let combat = fight_answering(
            &mut runner,
            &[hydra],
            &[(courser, hydra)],
            preferring(vec![first]),
        );

        assert_batch_settled(&runner);
        assert_eq!(combat.prompts.len(), 1, "prompts: {:?}", combat.prompts);
        assert_eq!(offered(&combat.prompts[0]), offered(&[scales, season]));
        assert_eq!(prevented(&combat.events), 1);
        assert_eq!(
            runner.state().objects[&hydra].damage_marked(Reader::Outside),
            0
        );
        assert_eq!(
            plus1_counters(&runner, hydra),
            if scales_first { 4 } else { 3 }
        );
        assert_eq!(runner.state().objects[&courser].zone, Zone::Graveyard);

        bolt_at(&mut runner, bolt, bears);
        assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    }
}

/// Two Hydras, each blocked by a Centaur Courser: each Hydra's counter is its own event, so its
/// controller orders each (CR 616.1, CR 101.4): two prompts. All Hardened Scales first gives each
/// Hydra 4; all Doubling Season first gives each 3.
#[test]
fn two_ironscale_hydras_each_ask_their_own_counter_order() {
    for scales_first in [true, false] {
        let mut scenario = rider_board();
        let hydras = [ironscale(&mut scenario, P0), ironscale(&mut scenario, P0)];
        let (scales, season) = scales_and_season(&mut scenario, P0);
        let coursers = [
            scenario.add_creature(P1, "Centaur Courser", 3, 3).id(),
            scenario.add_creature(P1, "Centaur Courser", 3, 3).id(),
        ];
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let bolt = lightning_bolt(&mut scenario);
        let mut runner = scenario.build();
        let first = if scales_first { scales } else { season };

        let combat = fight_answering(
            &mut runner,
            &hydras,
            &[(coursers[0], hydras[0]), (coursers[1], hydras[1])],
            preferring(vec![first]),
        );

        assert_batch_settled(&runner);
        assert_eq!(combat.prompts.len(), 2, "prompts: {:?}", combat.prompts);
        assert_eq!(prevented(&combat.events), 2);
        for (hydra, courser) in hydras.into_iter().zip(coursers) {
            assert_eq!(
                plus1_counters(&runner, hydra),
                if scales_first { 4 } else { 3 }
            );
            assert_eq!(runner.state().objects[&courser].zone, Zone::Graveyard);
        }

        bolt_at(&mut runner, bolt, bears);
        assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    }
}

/// Furnace of Rath: "If a source would deal damage to a permanent or player, it deals double that
/// damage to that permanent or player instead." The Courser's damage to the Hydra meets both the
/// Hydra's shield and Furnace of Rath (the damage event's own order), and then the rider's counter
/// meets Hardened Scales and Doubling Season (the rider's order). P0 is asked both in turn
/// (CR 616.1, CR 616.1g). Either damage order prevents the damage and puts one counter; the rider
/// order gives 4 (Hardened Scales first) or 3 (Doubling Season first).
#[test]
fn a_damage_order_then_a_rider_order_in_one_portion() {
    for scales_first in [true, false] {
        let mut scenario = rider_board();
        let hydra = ironscale(&mut scenario, P0);
        let (scales, season) = scales_and_season(&mut scenario, P0);
        let furnace = scenario
            .add_enchantment_from_oracle(P0, "Furnace of Rath", FURNACE_OF_RATH)
            .id();
        let courser = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let bolt = lightning_bolt(&mut scenario);
        let mut runner = scenario.build();
        let first = if scales_first { scales } else { season };

        let combat = fight_answering(
            &mut runner,
            &[hydra],
            &[(courser, hydra)],
            preferring(vec![hydra, first]),
        );

        assert_batch_settled(&runner);
        assert_eq!(combat.prompts.len(), 2, "prompts: {:?}", combat.prompts);
        assert_eq!(offered(&combat.prompts[0]), offered(&[hydra, furnace]));
        assert_eq!(offered(&combat.prompts[1]), offered(&[scales, season]));
        assert_eq!(prevented(&combat.events), 1);
        assert_eq!(
            runner.state().objects[&hydra].damage_marked(Reader::Outside),
            0
        );
        assert_eq!(
            plus1_counters(&runner, hydra),
            if scales_first { 4 } else { 3 }
        );
        assert_eq!(runner.state().objects[&courser].zone, Zone::Graveyard);

        let events = bolt_at(&mut runner, bolt, bears);
        // Reach guard: Furnace of Rath is live, so Lightning Bolt deals 6.
        let dealt: Vec<u32> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::DamageDealt {
                    target: TargetRef::Object(target),
                    amount,
                    ..
                } if *target == bears => Some(*amount),
                _ => None,
            })
            .collect();
        assert_eq!(dealt, vec![6]);
        assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    }
}

/// CR 616.1f: with three or four counter effects, one answer leaves the rest still to order, and
/// each is asked in turn. One counter under Hardened Scales (plus one) and Doubling Season
/// (twice). Answering a Hardened Scales while one is offered gives (1+1+1)×2 = 6 for two Scales
/// and one Season, (1+1)×2×2 = 8 for one Scales and two Seasons, and (1+1+1)×2×2 = 12 for two of
/// each. Answering a Doubling Season while one is offered gives 1×2+1+1 = 4, 1×2×2+1 = 5 and
/// 1×2×2+1+1 = 6.
#[test]
fn a_rider_order_of_three_or_four_effects_is_asked_in_one_legal_order() {
    for (scales_count, seasons_count, scales_first, expected) in [
        (2, 1, true, 6),
        (1, 2, true, 8),
        (2, 2, true, 12),
        (2, 1, false, 4),
        (1, 2, false, 5),
        (2, 2, false, 6),
    ] {
        let mut scenario = rider_board();
        let hydra = ironscale(&mut scenario, P0);
        let scales: Vec<ObjectId> = (0..scales_count)
            .map(|_| {
                scenario
                    .add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES)
                    .id()
            })
            .collect();
        let seasons: Vec<ObjectId> = (0..seasons_count)
            .map(|_| {
                scenario
                    .add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON)
                    .id()
            })
            .collect();
        let courser = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let bolt = lightning_bolt(&mut scenario);
        let mut runner = scenario.build();
        let prefer = if scales_first {
            [scales.as_slice(), seasons.as_slice()].concat()
        } else {
            [seasons.as_slice(), scales.as_slice()].concat()
        };

        let combat = fight_answering(
            &mut runner,
            &[hydra],
            &[(courser, hydra)],
            preferring(prefer),
        );

        assert_batch_settled(&runner);
        assert!(
            !combat.prompts.is_empty(),
            "reach-guard: the order was asked"
        );
        assert_eq!(prevented(&combat.events), 1);
        assert_eq!(
            plus1_counters(&runner, hydra),
            expected,
            "{scales_count} Hardened Scales, {seasons_count} Doubling Season, \
             Hardened Scales first: {scales_first}"
        );
        assert_eq!(runner.state().objects[&courser].zone, Zone::Graveyard);

        bolt_at(&mut runner, bolt, bears);
        assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    }
}

/// CR 704.3: the answered batch lets the game go on: P0 answers Hardened Scales first (4
/// counters), the turn passes Cleanup, and in the next turn's precombat main phase P0's Lightning
/// Bolt kills a 2/2.
#[test]
fn an_answered_rider_order_lets_the_next_turn_come() {
    let mut scenario = rider_board();
    let hydra = ironscale(&mut scenario, P0);
    let (scales, _) = scales_and_season(&mut scenario, P0);
    let courser = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bolt = lightning_bolt(&mut scenario);
    let mut runner = scenario.build();
    let combat = fight(&mut runner, &[hydra], &[(courser, hydra)], Some(scales));
    assert_eq!(combat.prompts.len(), 1, "reach-guard: the order was asked");
    let turn = runner.state().turn_number;

    let mut reached = false;
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number > turn
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            reached = true;
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("the turn stopped at {other:?}"),
        };
        runner.act(action).expect("pass to the next turn");
    }

    assert!(reached, "the next turn never came");
    assert!(runner.state().pending_replacement.is_none());
    assert!(runner.state().resolution_stack.is_empty());
    assert_eq!(plus1_counters(&runner, hydra), 4);
    bolt_at(&mut runner, bolt, bears);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
}

/// CR 510.4 + CR 702.4b: Boros Swiftblade (double strike) blocked by the Hydra deals combat damage
/// in both steps, so the rider's order is asked in each: answering Hardened Scales first both
/// times gives 4 + 4 = 8, Doubling Season first both times 3 + 3 = 6. Without Hardened Scales
/// nothing is asked and the Hydra gets 2. In the regular step the Hydra kills the Swiftblade.
#[test]
fn double_strike_asks_a_rider_order_in_each_damage_step() {
    for (with_scales, scales_first, expected) in
        [(true, true, 8), (true, false, 6), (false, true, 2)]
    {
        let mut scenario = rider_board();
        let blade = creature_with_keywords(
            &mut scenario,
            P0,
            "Boros Swiftblade",
            (1, 2),
            &["Double strike"],
            BOROS_SWIFTBLADE,
        );
        let hydra = ironscale(&mut scenario, P1);
        let prefer = if with_scales {
            let (scales, season) = scales_and_season(&mut scenario, P1);
            vec![if scales_first { scales } else { season }]
        } else {
            Vec::new()
        };
        let courser = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
        let bolt = lightning_bolt(&mut scenario);
        let mut runner = scenario.build();

        let combat = fight_answering(&mut runner, &[blade], &[(hydra, blade)], preferring(prefer));

        assert_batch_settled(&runner);
        assert_eq!(combat.prompts.len(), if with_scales { 2 } else { 0 });
        // Reach guard: the Swiftblade's damage was prevented in both steps.
        assert_eq!(prevented(&combat.events), 2);
        assert_eq!(
            runner.state().objects[&hydra].damage_marked(Reader::Outside),
            0
        );
        assert_eq!(runner.state().objects[&blade].zone, Zone::Graveyard);
        assert_eq!(plus1_counters(&runner, hydra), expected);

        bolt_at(&mut runner, bolt, courser);
        assert_eq!(runner.state().objects[&courser].zone, Zone::Graveyard);
    }
}

/// CR 702.7b + CR 702.15b: Fiendslayer Paladin (first strike, lifelink) gains life in the first
/// combat damage step under P0's Rhox Faithmender and Leyline of Hope, a prompt P0 answers Rhox
/// Faithmender first (2 doubled, plus 1). The regular step then asks P1 the Hydra's rider order
/// (CR 616.1): Hardened Scales first 4, Doubling Season first 3. Without Hardened Scales only the
/// lifelink prompt is asked and the Hydra gets 1. The Hydra kills P0's Grizzly Bears.
#[test]
fn a_first_strike_lifelink_answer_then_a_regular_step_rider_order() {
    for (with_scales, scales_first, expected) in
        [(true, true, 4), (true, false, 3), (false, true, 1)]
    {
        let mut scenario = rider_board();
        let paladin = creature_with_keywords(
            &mut scenario,
            P0,
            "Fiendslayer Paladin",
            (2, 2),
            &["First strike", "Lifelink"],
            FIENDSLAYER_PALADIN,
        );
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let rhox = faithmender_and_leyline(&mut scenario);
        let p1_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let hydra = ironscale(&mut scenario, P1);
        let mut prefer = vec![rhox];
        let counter_sources = with_scales.then(|| scales_and_season(&mut scenario, P1));
        if let Some((scales, season)) = counter_sources {
            prefer.push(if scales_first { scales } else { season });
        }
        let courser = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
        let bolt = lightning_bolt(&mut scenario);
        let mut runner = scenario.build();
        let life_before = life_of(&runner, P0);

        let combat = fight_answering(
            &mut runner,
            &[paladin, bears],
            &[(p1_bears, paladin), (hydra, bears)],
            preferring(prefer),
        );

        assert_batch_settled(&runner);
        assert_eq!(
            combat.prompts.len(),
            if with_scales { 2 } else { 1 },
            "prompts: {:?}",
            combat.prompts
        );
        assert!(combat.prompts[0].contains(&rhox));
        if let Some((scales, season)) = counter_sources {
            assert_eq!(offered(&combat.prompts[1]), offered(&[scales, season]));
        }
        assert_eq!(life_of(&runner, P0) - life_before, 5);
        assert_eq!(runner.state().objects[&p1_bears].zone, Zone::Graveyard);
        assert_eq!(prevented(&combat.events), 1);
        assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
        assert_eq!(plus1_counters(&runner, hydra), expected);

        bolt_at(&mut runner, bolt, courser);
        assert_eq!(runner.state().objects[&courser].zone, Zone::Graveyard);
    }
}
