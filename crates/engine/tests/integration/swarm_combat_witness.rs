use crate::support::shared_card_db;
use engine::ai_support::{
    adversarial_swarm_witness, SwarmWitnessIndeterminate, SwarmWitnessResult,
};
#[cfg(feature = "test-support")]
use engine::ai_support::{
    adversarial_swarm_witness_with_counters, SwarmWitnessCounters, SWARM_WITNESS_MAX_DECLARATIONS,
};
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
#[cfg(feature = "test-support")]
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
#[cfg(feature = "test-support")]
use engine::game::sba::{player_has_cant_lose, player_survives_zero_life};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, ControllerRef, DamageModification, Effect, QuantityExpr,
    ReplacementDefinition, StaticCondition, StaticDefinition, TargetFilter, TriggerDefinition,
    TypeFilter, TypedFilter, UnlessPayScaling,
};
use engine::types::actions::GameAction;
#[cfg(feature = "test-support")]
use engine::types::counter::CounterType;
use engine::types::game_state::{CombatDamageAssignmentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
#[cfg(feature = "test-support")]
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
#[cfg(feature = "test-support")]
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::replacements::ReplacementEvent;
use engine::types::statics::StaticMode;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use engine::util::Deadline;

fn attacks(ids: &[ObjectId]) -> Vec<(ObjectId, AttackTarget)> {
    ids.iter()
        .copied()
        .map(|id| (id, AttackTarget::Player(P1)))
        .collect()
}

/// CR 614.1a / CR 615.1a: a prevention effect on a blocker of a multi-blocked
/// attacker is a reducer boundary, and the first legal declaration that reaches
/// it stops streaming before later declarations clone or apply.
///
/// Boggart Brute: "Menace (This creature can't be blocked except by two or more
/// creatures.)" Fog Bank: "Prevent all combat damage that would be dealt to and
/// dealt by this creature." The third blocker is a textless 0/2 filler. Single
/// blocks are illegal (CR 702.111b), and at 3 life the unblocked leaf is lethal,
/// so the witness cannot stop on a surviving declaration before it reaches the
/// first legal double block (leaf 4), which includes Fog Bank in both orders.
/// The positive pair is
/// `swarm_witness_replays_every_menace_declaration_when_each_is_lethal`, whose
/// same three-blocker menace shape replays all eight leaves.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_fails_fast_after_multiblock_replacement() {
    let db = shared_card_db().expect("integration card fixture");
    for fog_bank_before_bears in [true, false] {
        let (runner, brute) = boggart_brute_board(db, 3, |scenario| {
            scenario.add_creature(P1, "Filler", 0, 2);
            let [first, second] = if fog_bank_before_bears {
                ["Fog Bank", "Grizzly Bears"]
            } else {
                ["Grizzly Bears", "Fog Bank"]
            };
            scenario.add_real_card(P1, first, Zone::Battlefield, db);
            scenario.add_real_card(P1, second, Zone::Battlefield, db);
        });
        let (result, counters) = witness_with_counters(&runner, &[brute]);
        assert_eq!(
            result,
            SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::TriggerOrReplacement),
            "Fog Bank's prevention on a double block must abstain \
             (Fog Bank before Grizzly Bears: {fog_bank_before_bears})"
        );
        assert_eq!(
            counters, MENACE_DOUBLE_BLOCK_LEAF,
            "the unsupported double-block leaf must stop streaming before later declarations \
             clone or apply (Fog Bank before Grizzly Bears: {fog_bank_before_bears})"
        );
    }
}

/// The declaration cap is a product over *blockers* of `legal targets + 1`, so
/// two reach blockers that can each block every flier need only
/// `isqrt(cap)` attackers to exceed it: by the definition of an integer square
/// root, `(isqrt(cap) + 1)^2 > cap`. That is the smallest fixture that reaches
/// the capping branch through attacker multiplicity, and it stays smallest if
/// the cap constant changes.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_caps_before_enumerating_many_flying_attackers() {
    const BLOCKERS: u32 = 2;
    let attacker_count = SWARM_WITNESS_MAX_DECLARATIONS.isqrt();
    assert!(
        (attacker_count + 1).pow(BLOCKERS) > SWARM_WITNESS_MAX_DECLARATIONS,
        "fixture must exceed the declaration cap, not merely approach it"
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<_> = (0..attacker_count)
        .map(|_| scenario.add_creature(P0, "Flyer", 1, 1).flying().id())
        .collect();
    for _ in 0..BLOCKERS {
        scenario.add_creature(P1, "Reach", 0, 2).reach();
    }
    let mut runner = scenario.build();
    runner.advance_to_combat();
    let mut counters = SwarmWitnessCounters::default();
    assert_eq!(
        adversarial_swarm_witness_with_counters(
            runner.state(),
            P0,
            &attacks(&attackers),
            Deadline::none(),
            &mut counters
        ),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DeclarationCap),
    );
    assert_eq!(
        counters,
        SwarmWitnessCounters {
            root_clone_applies: 1,
            ..Default::default()
        },
        "the cap must be refused before streaming a single leaf, so no leaf is \
         raised, validated, or cloned"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_reaches_equal_count_fliers_against_ground_blockers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<_> = (0..3)
        .map(|_| scenario.add_creature(P0, "Flyer", 1, 1).flying().id())
        .collect();
    for _ in 0..3 {
        scenario.add_creature(P1, "Ground", 0, 2);
    }
    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].life = 3;
    runner.advance_to_combat();
    let declared_attacks = attacks(&attackers);
    let mut counters = SwarmWitnessCounters::default();
    let result = adversarial_swarm_witness_with_counters(
        runner.state(),
        P0,
        &declared_attacks,
        Deadline::none(),
        &mut counters,
    );
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("equal-count flying alpha must certify: {result:?}");
    };
    assert_eq!(witness.resulting_life_loss, 3);
    assert!(witness.is_lethal);
    assert!(witness.binds_declaration(runner.state(), &declared_attacks));
    assert_eq!(
        counters,
        SwarmWitnessCounters {
            root_clone_applies: 1,
            raw_leaves: 1,
            legal_leaves: 1,
            candidate_clone_applies: 1,
        },
        "the reducer-autodeclared empty block must replay exactly one leaf without a second declaration"
    );
}

/// CR 508.1 / CR 509.1 / CR 510.1b-c: the witness measures the reducer's
/// actual life change after the defender's least-damaging legal block.
#[test]
fn swarm_witness_certifies_lethal_after_worst_legal_block() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<_> = (0..3)
        .map(|_| scenario.add_creature(P0, "Bear", 3, 3).id())
        .collect();
    let blocker = scenario.add_creature(P1, "Wall", 0, 4).id();
    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].life = 5;
    runner.advance_to_combat();

    let result =
        adversarial_swarm_witness(runner.state(), P0, &attacks(&attackers), Deadline::none());
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("ordinary one-blocker combat must produce a witness: {result:?}");
    };
    assert_eq!(witness.defending_player, P1);
    assert_eq!(witness.defending_life_before, 5);
    assert_eq!(witness.resulting_life_loss, 6);
    assert!(witness.is_lethal);
    assert!(witness.binds_declaration(runner.state(), &attacks(&attackers)));
    assert_eq!(witness.worst_declaration.len(), 1);
    assert_eq!(witness.worst_declaration[0].0.object_id, blocker);
    assert!(
        witness.resulting_life_loss >= 5,
        "revert guard: omitting the reducer-backed defender block can overstate lethal"
    );
}

/// The best legal defense blocks one bear, leaving six damage; that is not
/// enough to defeat a player at seven life, so a caller must not promote it.
#[test]
fn swarm_witness_reports_near_miss_from_actual_life_loss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<_> = (0..3)
        .map(|_| scenario.add_creature(P0, "Bear", 3, 3).id())
        .collect();
    scenario.add_creature(P1, "Wall", 0, 4);
    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].life = 7;
    runner.advance_to_combat();

    let result =
        adversarial_swarm_witness(runner.state(), P0, &attacks(&attackers), Deadline::none());
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("ordinary one-blocker combat must produce a witness: {result:?}");
    };
    assert_eq!(witness.resulting_life_loss, 6);
    assert!(!witness.is_lethal);
    assert!(witness.resulting_life_loss < 7);
}

/// Exponential declaration sets are refused before the AI can make a swarm claim.
#[test]
fn swarm_witness_fails_closed_on_declaration_cap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attackers: Vec<_> = (0..13)
        .map(|_| scenario.add_creature(P0, "Bear", 1, 1).id())
        .collect();
    for _ in 0..13 {
        scenario.add_creature(P1, "Wall", 0, 4);
    }
    let mut runner = scenario.build();
    runner.advance_to_combat();

    assert_eq!(
        adversarial_swarm_witness(runner.state(), P0, &attacks(&attackers), Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DeclarationCap),
        "revert guard: an unbounded blocker cartesian product must never certify lethal"
    );
}

/// Input-shape exclusions fail closed before this helper makes a combat claim.
#[test]
fn swarm_witness_fails_closed_on_topology_invalid_step_and_nonplayer_target() {
    let mut multiplayer = GameScenario::new_n_player(3, 42);
    multiplayer.at_phase(Phase::PreCombatMain);
    let mut multiplayer = multiplayer.build();
    multiplayer.advance_to_combat();
    assert_eq!(
        adversarial_swarm_witness(multiplayer.state(), P0, &[], Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::UnsupportedTopology)
    );

    let mut precombat = GameScenario::new();
    precombat.at_phase(Phase::PreCombatMain);
    let precombat = precombat.build();
    assert_eq!(
        adversarial_swarm_witness(precombat.state(), P0, &[], Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::InvalidAttack)
    );

    let mut empty_declaration = GameScenario::new();
    empty_declaration.at_phase(Phase::PreCombatMain);
    empty_declaration.add_creature(P0, "Bear", 3, 3);
    let mut empty_declaration = empty_declaration.build();
    empty_declaration.advance_to_combat();
    assert!(matches!(
        empty_declaration.state().waiting_for,
        engine::types::game_state::WaitingFor::DeclareAttackers { .. }
    ));
    assert_eq!(
        adversarial_swarm_witness(empty_declaration.state(), P0, &[], Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::InvalidAttack)
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Bear", 3, 3).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    assert_eq!(
        adversarial_swarm_witness(
            runner.state(),
            P0,
            &[(attacker, AttackTarget::Planeswalker(ObjectId(999)))],
            Deadline::none()
        ),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::NonPlayerTarget)
    );
}

/// CR 509.1b / CR 510.1c: a trample assignment or an additional-blocker
/// declaration adds a choice the bounded witness deliberately does not make.
#[test]
fn swarm_witness_fails_closed_on_damage_and_extra_block_choices() {
    let mut trample = GameScenario::new();
    trample.at_phase(Phase::PreCombatMain);
    let trampler = trample.add_creature(P0, "Trampler", 3, 3).trample().id();
    let mut trample = trample.build();
    trample.advance_to_combat();
    assert_eq!(
        adversarial_swarm_witness(trample.state(), P0, &attacks(&[trampler]), Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DamageChoice)
    );

    let mut multiblock = GameScenario::new();
    multiblock.at_phase(Phase::PreCombatMain);
    let attacker = multiblock.add_creature(P0, "Bear", 3, 3).id();
    let blocker = multiblock.add_creature(P1, "Guard", 0, 4).id();
    let mut multiblock = multiblock.build();
    multiblock
        .state_mut()
        .objects
        .get_mut(&blocker)
        .expect("fixture blocker")
        .static_definitions
        .push(StaticDefinition::new(StaticMode::ExtraBlockers {
            count: Some(1),
        }));
    multiblock.advance_to_combat();
    assert_eq!(
        adversarial_swarm_witness(
            multiblock.state(),
            P0,
            &attacks(&[attacker]),
            Deadline::none()
        ),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::MultiBlockChoice)
    );
}

/// CR 508.1h / CR 603.3: a combat tax payment or an attack trigger introduces
/// a prompt/stack continuation that the bounded witness must not silently choose.
#[test]
fn swarm_witness_fails_closed_on_combat_tax_and_attack_trigger() {
    let mut tax = GameScenario::new();
    tax.at_phase(Phase::PreCombatMain);
    let attacker = tax.add_creature(P0, "Bear", 3, 3).id();
    let tax_source = tax.add_creature(P1, "Taxer", 0, 4).id();
    let mut tax = tax.build();
    tax.state_mut()
        .objects
        .get_mut(&tax_source)
        .expect("fixture tax source")
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::CantAttack)
                .affected(TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::Opponent),
                    properties: vec![],
                }))
                .condition(StaticCondition::UnlessPay {
                    cost: ManaCost::generic(1),
                    scaling: UnlessPayScaling::Flat,
                    defended: None,
                }),
        );
    tax.advance_to_combat();
    assert_eq!(
        adversarial_swarm_witness(tax.state(), P0, &attacks(&[attacker]), Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::CostOrPrompt)
    );

    let mut trigger = GameScenario::new();
    trigger.at_phase(Phase::PreCombatMain);
    let attacker = trigger.add_creature(P0, "Trigger Bear", 3, 3).id();
    let mut trigger = trigger.build();
    trigger
        .state_mut()
        .objects
        .get_mut(&attacker)
        .expect("fixture attacker")
        .push_printed_trigger(
            TriggerDefinition::new(TriggerMode::Attacks)
                .valid_card(TargetFilter::SelfRef)
                .execute(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )),
        );
    trigger.advance_to_combat();
    assert_eq!(
        adversarial_swarm_witness(trigger.state(), P0, &attacks(&[attacker]), Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::TriggerOrReplacement)
    );
}

/// CR 510.1 + CR 614.1a: combat damage is assigned after blockers, and an
/// applicable replacement effect is a real reducer boundary, so the bounded
/// witness abstains before it could measure unreplaced damage.
#[test]
fn swarm_witness_fails_closed_on_combat_damage_replacement() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Amplified Bear", 3, 3).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&attacker)
        .expect("fixture attacker")
        .replacement_definitions
        .push(
            ReplacementDefinition::new(ReplacementEvent::DamageDone)
                .damage_modification(DamageModification::Double),
        );
    runner.advance_to_combat();

    assert_eq!(
        adversarial_swarm_witness(runner.state(), P0, &attacks(&[attacker]), Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::TriggerOrReplacement),
        "a live combat-damage replacement must prevent a raw-damage swarm certificate"
    );
}

/// CR 614.1b: a replacement that applies as combat advances changes the normal
/// reducer path, so the bounded witness declines rather than certifying it.
#[test]
fn swarm_witness_fails_closed_on_replacement_applied_during_combat() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Bear", 3, 3).id();
    let phase_skipper = scenario.add_creature(P1, "Phase Skipper", 0, 4).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    let mut skip_declare_blockers = ReplacementDefinition::new(ReplacementEvent::BeginPhase);
    skip_declare_blockers.consume_on_apply = true;
    let phase_skipper = runner
        .state_mut()
        .objects
        .get_mut(&phase_skipper)
        .expect("fixture phase skipper");
    phase_skipper
        .replacement_definitions
        .push(skip_declare_blockers.clone());
    std::sync::Arc::make_mut(&mut phase_skipper.base_replacement_definitions)
        .push(skip_declare_blockers);

    assert_eq!(
        adversarial_swarm_witness(runner.state(), P0, &attacks(&[attacker]), Deadline::none()),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::TriggerOrReplacement),
        "a replacement applied while advancing combat must prevent a swarm certificate"
    );
}

/// Mikaeus, the Lunarch's verbatim Oracle text. Mikaeus is not in the integration
/// card fixture, so tests build it from this text.
#[cfg(feature = "test-support")]
const MIKAEUS_THE_LUNARCH: &str = "Mikaeus enters with X +1/+1 counters on it.\n\
{T}: Put a +1/+1 counter on Mikaeus.\n\
{T}, Remove a +1/+1 counter from Mikaeus: Put a +1/+1 counter on each other creature you control.";

/// Builds the attacking side of issue #12273 for P0, then `defenders` for P1, puts
/// P1 at 3 life and advances to P0's declaration of attackers.
///
/// P0: Benalish Marshal ("Other creatures you control get +1/+1."), Elite Vanguard
/// (vanilla 2/1), Soldier of the Pantheon ("Protection from multicolored / Whenever
/// an opponent casts a multicolored spell, you gain 1 life."), Glorious Anthem
/// ("Creatures you control get +1/+1.") and two textless 1/1 white Soldier token
/// bodies, as Raise the Alarm makes them. Returns the five attackers in declaration
/// order, after checking they are 4/4, 4/3, 4/3, 3/3 and 3/3 (18 power).
fn build_issue_12273_board<T>(
    db: &CardDatabase,
    defenders: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, [ObjectId; 5], T) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let marshal = scenario.add_real_card(P0, "Benalish Marshal", Zone::Battlefield, db);
    let vanguard = scenario.add_real_card(P0, "Elite Vanguard", Zone::Battlefield, db);
    let pantheon = scenario.add_real_card(P0, "Soldier of the Pantheon", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
    let mut soldier_token = || {
        scenario
            .add_creature(P0, "Soldier", 1, 1)
            .with_color(vec![ManaColor::White])
            .with_subtypes(vec!["Soldier"])
            .id()
    };
    let tokens = [soldier_token(), soldier_token()];
    let defended = defenders(&mut scenario);
    scenario.with_life(P1, 3);
    let mut runner = scenario.build();
    for token in tokens {
        runner
            .state_mut()
            .objects
            .get_mut(&token)
            .expect("Soldier token body")
            .is_token = true;
    }
    runner.advance_to_combat();
    let attackers = [marshal, vanguard, pantheon, tokens[0], tokens[1]];
    let bodies: Vec<_> = attackers
        .iter()
        .map(|id| {
            let object = &runner.state().objects[id];
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside),
            )
        })
        .collect();
    assert_eq!(
        bodies,
        [(4, 4), (4, 3), (4, 3), (3, 3), (3, 3)]
            .map(|(power, toughness)| (Some(power), Some(toughness))),
        "Benalish Marshal and Glorious Anthem must pump the attackers to 18 power"
    );
    (runner, attackers, defended)
}

/// Passes priority while it is open, a bounded number of times, so the caller can
/// assert the prompt that stops it.
fn pass_while_priority(runner: &mut GameRunner) {
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass an open priority window");
    }
}

/// Issue #12273. CR 509.1a / CR 510.1c / CR 510.4: two first-strike blockers
/// can each block one attacker, or double-block one; every declaration still
/// leaves at least 10 damage against 3 life, so the attack is lethal.
///
/// P1: Archetype of Courage ("Creatures you control have first strike. /
/// Creatures your opponents control lose first strike and can't have or gain
/// first strike."), Mikaeus, the Lunarch with three +1/+1 counters, and Blind
/// Obedience ("Artifacts and creatures your opponents control enter tapped.").
/// Blocking both 4/3s leaves 18 − 8 = 10. Double-blocking Benalish Marshal deals
/// 5 first-strike damage, which kills it before regular damage and removes its
/// +1/+1, leaving 3 + 3 + 2 + 2 = 10. Mikaeus's enters-with-counters replacement
/// and Blind Obedience's enters-tapped replacement are not combat-damage
/// replacements and must not block certification. The attack is lethal, so the
/// witness replays all 6 × 6 = 36 declarations.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_certifies_issue_12273_board_through_two_first_strike_blockers() {
    let db = shared_card_db().expect("integration card fixture");
    let (runner, attackers, (archetype, mikaeus)) = build_issue_12273_board(db, |scenario| {
        let archetype = scenario.add_real_card(P1, "Archetype of Courage", Zone::Battlefield, db);
        let mikaeus = scenario
            .add_creature_from_oracle(P1, "Mikaeus, the Lunarch", 0, 0, MIKAEUS_THE_LUNARCH)
            .id();
        scenario.with_counter(mikaeus, CounterType::Plus1Plus1, 3);
        scenario.add_real_card(P1, "Blind Obedience", Zone::Battlefield, db);
        (archetype, mikaeus)
    });
    let objects = &runner.state().objects;
    assert!(objects[&archetype].has_keyword(&Keyword::FirstStrike));
    assert!(objects[&mikaeus].has_keyword(&Keyword::FirstStrike));
    assert_eq!(
        (
            objects[&mikaeus].power(Reader::Outside),
            objects[&mikaeus].toughness(Reader::Outside)
        ),
        (Some(3), Some(3)),
        "Mikaeus with three +1/+1 counters is a 3/3"
    );

    let declared_attacks = attacks(&attackers);
    let mut counters = SwarmWitnessCounters::default();
    let result = adversarial_swarm_witness_with_counters(
        runner.state(),
        P0,
        &declared_attacks,
        Deadline::none(),
        &mut counters,
    );
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("the issue #12273 alpha strike must certify through the reducer: {result:?}");
    };
    assert!(witness.is_lethal);
    assert_eq!(witness.defending_life_before, 3);
    assert_eq!(witness.resulting_life_loss, 10);
    assert!(witness.binds_declaration(runner.state(), &declared_attacks));
    assert_eq!(
        counters,
        SwarmWitnessCounters {
            root_clone_applies: 1,
            raw_leaves: 36,
            legal_leaves: 36,
            candidate_clone_applies: 36,
        },
        "a lethal attack must replay every legal declaration"
    );
}

/// CR 510.1c + CR 510.2: when two blockers without first strike double-block an
/// attacker, its controller divides its damage among them. That division cannot
/// change the defending player's life, so the witness makes it and certifies.
///
/// The issue #12273 attackers against Grizzly Bears (vanilla 2/2) and Hill Giant
/// (vanilla 3/3) at 3 life: blocking both 4/3s leaves 10, and double-blocking
/// Benalish Marshal leaves 14, so the attack is lethal.
#[test]
fn swarm_witness_answers_the_attackers_division_for_a_double_block() {
    let db = shared_card_db().expect("integration card fixture");
    let (runner, attackers, (bears, giant)) = build_issue_12273_board(db, |scenario| {
        (
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db),
            scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
        )
    });
    let declared_attacks = attacks(&attackers);

    // Reach guard: the double block really asks P0 to divide Benalish Marshal's
    // damage, in normal mode, without trample.
    let mut reach = GameRunner::from_state(runner.state().clone());
    reach
        .declare_attackers(&declared_attacks)
        .expect("the five attackers are a legal declaration");
    pass_while_priority(&mut reach);
    assert!(matches!(
        reach.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));
    let marshal = attackers[0];
    reach
        .act(GameAction::DeclareBlockers {
            assignments: vec![(bears, marshal), (giant, marshal)],
        })
        .expect("Grizzly Bears and Hill Giant may double-block Benalish Marshal");
    pass_while_priority(&mut reach);
    let WaitingFor::AssignCombatDamage {
        player: P0,
        attacker_id,
        assignment_modes,
        blockers,
        trample: None,
        ..
    } = &reach.state().waiting_for
    else {
        panic!(
            "the double block must prompt P0's division: {:?}",
            reach.state().waiting_for
        );
    };
    assert_eq!(*attacker_id, marshal);
    assert_eq!(
        assignment_modes.as_slice(),
        [CombatDamageAssignmentMode::Normal]
    );
    assert_eq!(blockers.len(), 2);

    let result = adversarial_swarm_witness(runner.state(), P0, &declared_attacks, Deadline::none());
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("the attacker's last-step division must not block certification: {result:?}");
    };
    assert!(witness.is_lethal);
    assert_eq!(witness.resulting_life_loss, 10);
    assert!(witness.binds_declaration(runner.state(), &declared_attacks));
}

/// CR 510.1c + CR 702.111b: a multi-block that is not lethal is certified
/// non-lethal, and the replay stops at the first declaration that leaves the
/// defending player alive, since the least loss can only fall.
///
/// Boggart Brute ("Menace (This creature can't be blocked except by two or more
/// creatures.)") against Grizzly Bears, Hill Giant and a textless 0/2 filler at 3
/// life. The unblocked leaf deals 3, which is lethal, so streaming continues.
/// The next two leaves are single blocks, which menace makes illegal. Leaf 4, a
/// double block, is answered with one division and deals 0, so the witness
/// stops there.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_stops_at_the_first_menace_double_block_that_keeps_the_defender_alive() {
    let db = shared_card_db().expect("integration card fixture");
    let (runner, brute) = boggart_brute_board(db, 3, |scenario| {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
        scenario.add_creature(P1, "Filler", 0, 2);
    });

    let (result, counters) = witness_with_counters(&runner, &[brute]);
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("a menace double block must certify non-lethal: {result:?}");
    };
    assert!(!witness.is_lethal);
    assert_eq!(witness.resulting_life_loss, 0);
    assert_eq!(witness.worst_declaration.len(), 2);
    assert!(witness
        .worst_declaration
        .iter()
        .all(|(_, attacker)| attacker.object_id == brute));
    assert_eq!(
        counters, MENACE_DOUBLE_BLOCK_LEAF,
        "the replay must stop at the first declaration that leaves the defender alive"
    );
}

/// CR 704.5a: the replay never stops while the attack can still be lethal, so a
/// lethal board replays every legal declaration.
///
/// Boggart Brute ("Menace …") and Wind Drake ("Flying") against Grizzly Bears,
/// Hill Giant and a textless 0/2 filler at 2 life. None of them can block Wind
/// Drake (CR 702.9b), so its 2 damage is lethal under every declaration, and the
/// witness replays all 2³ = 8 raw declarations, of which 5 satisfy menace.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_replays_every_menace_declaration_when_each_is_lethal() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let brute = scenario.add_real_card(P0, "Boggart Brute", Zone::Battlefield, db);
    let drake = scenario.add_real_card(P0, "Wind Drake", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    scenario.add_creature(P1, "Filler", 0, 2);
    scenario.with_life(P1, 2);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    assert!(runner.state().objects[&drake].has_keyword(&Keyword::Flying));
    let declared_attacks = attacks(&[brute, drake]);

    // Reach guard: each of the three blockers can block only Boggart Brute.
    let mut reach = GameRunner::from_state(runner.state().clone());
    reach
        .declare_attackers(&declared_attacks)
        .expect("Boggart Brute and Wind Drake attack");
    pass_while_priority(&mut reach);
    let WaitingFor::DeclareBlockers {
        valid_block_targets,
        ..
    } = &reach.state().waiting_for
    else {
        panic!(
            "fixture must reach the block declaration: {:?}",
            reach.state().waiting_for
        );
    };
    assert_eq!(valid_block_targets.len(), 3);
    assert!(valid_block_targets
        .values()
        .all(|targets| targets.as_slice() == [brute]));

    let mut counters = SwarmWitnessCounters::default();
    let result = adversarial_swarm_witness_with_counters(
        runner.state(),
        P0,
        &declared_attacks,
        Deadline::none(),
        &mut counters,
    );
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("an unblockable lethal flyer must certify: {result:?}");
    };
    assert!(witness.is_lethal);
    assert_eq!(witness.resulting_life_loss, 2);
    assert_eq!(
        counters,
        SwarmWitnessCounters {
            root_clone_applies: 1,
            raw_leaves: 8,
            legal_leaves: 5,
            candidate_clone_applies: 5,
        },
        "a lethal attack must replay every legal declaration"
    );
}

/// Builds Boggart Brute ("Menace (This creature can't be blocked except by two or
/// more creatures.)") for P0, then `setup`'s permanents, puts P1 at `life` and
/// advances to P0's declaration of attackers.
#[cfg(feature = "test-support")]
fn boggart_brute_board(
    db: &CardDatabase,
    life: i32,
    setup: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let brute = scenario.add_real_card(P0, "Boggart Brute", Zone::Battlefield, db);
    setup(&mut scenario);
    scenario.with_life(P1, life);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    (runner, brute)
}

/// Replays `attackers` attacking P1 and returns the result with its counters.
#[cfg(feature = "test-support")]
fn witness_with_counters(
    runner: &GameRunner,
    attackers: &[ObjectId],
) -> (SwarmWitnessResult, SwarmWitnessCounters) {
    let mut counters = SwarmWitnessCounters::default();
    let result = adversarial_swarm_witness_with_counters(
        runner.state(),
        P0,
        &attacks(attackers),
        Deadline::none(),
        &mut counters,
    );
    (result, counters)
}

/// The counters of a menace board whose first legal declaration after the
/// unblocked leaf is its double block (leaf 4): single blocks are illegal
/// (CR 702.111b), so 4 raw leaves hold 2 legal ones.
#[cfg(feature = "test-support")]
const MENACE_DOUBLE_BLOCK_LEAF: SwarmWitnessCounters = SwarmWitnessCounters {
    root_clone_applies: 1,
    raw_leaves: 4,
    legal_leaves: 2,
    candidate_clone_applies: 2,
};

/// Asserts a certified non-lethal witness whose stopping declaration dealt 0.
#[cfg(feature = "test-support")]
fn assert_certified_zero_loss(result: &SwarmWitnessResult, case: &str) {
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("{case}: the last-step division must certify: {result:?}");
    };
    assert!(!witness.is_lethal, "{case}");
    assert_eq!(witness.resulting_life_loss, 0, "{case}");
}

/// CR 510.4 + CR 702.15b: the witness divides an attacker's damage only in the
/// last combat damage step. In the first-strike step the division decides which
/// blockers survive to deal regular damage, and a surviving lifelinker would
/// change the defending player's life, so the witness abstains.
///
/// Boggart Brute is double-blocked by Grizzly Bears and a textless 0/2 filler at
/// 3 life. The unblocked leaf is lethal, so the double block (leaf 4) is reached.
/// (i) With P0's non-attacking Archetype of Courage ("Creatures you control have
/// first strike. …"), Brute divides in the first-strike step: abstain.
/// (ii) Without it, Brute divides in the only step: certified, 0 loss.
///
/// (iii) Boggart Brute with P0's Glorious Anthem ("Creatures you control get
/// +1/+1.") is double-blocked by Youthful Knight ("First strike") and Grizzly
/// Bears at 4 life. The Knight's 2 first-strike damage does not kill the 4/3
/// Brute, which then divides in the second step: certified, 0 loss.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_divides_only_in_the_last_combat_damage_step() {
    let db = shared_card_db().expect("integration card fixture");
    for archetype in [true, false] {
        let (runner, brute) = boggart_brute_board(db, 3, |scenario| {
            if archetype {
                scenario.add_real_card(P0, "Archetype of Courage", Zone::Battlefield, db);
            }
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
            scenario.add_creature(P1, "Filler", 0, 2);
        });
        let brute_object = &runner.state().objects[&brute];
        assert!(brute_object.has_keyword(&Keyword::Menace));
        assert_eq!(
            brute_object.has_keyword(&Keyword::FirstStrike),
            archetype,
            "only Archetype of Courage gives Boggart Brute first strike"
        );
        let (result, counters) = witness_with_counters(&runner, &[brute]);
        if archetype {
            assert_eq!(
                result,
                SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DamageChoice),
                "(i) a first-strike-step division must abstain"
            );
        } else {
            assert_certified_zero_loss(&result, "(ii) the only combat damage step");
        }
        assert_eq!(counters, MENACE_DOUBLE_BLOCK_LEAF, "archetype: {archetype}");
    }

    let (runner, brute) = boggart_brute_board(db, 4, |scenario| {
        scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Youthful Knight", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    });
    let brute_object = &runner.state().objects[&brute];
    assert_eq!(
        (
            brute_object.power(Reader::Outside),
            brute_object.toughness(Reader::Outside)
        ),
        (Some(4), Some(3))
    );
    assert!(!brute_object.has_keyword(&Keyword::FirstStrike));
    assert!(runner.state().objects.values().any(
        |object| object.name == "Youthful Knight" && object.has_keyword(&Keyword::FirstStrike)
    ));
    let (result, counters) = witness_with_counters(&runner, &[brute]);
    assert_certified_zero_loss(&result, "(iii) the second combat damage step");
    assert_eq!(counters, MENACE_DOUBLE_BLOCK_LEAF, "(iii)");
}

/// CR 702.22j: when a creature with banding blocks, the defending player divides
/// the attacker's damage, so the attacking player's division is not the
/// witness's to make.
///
/// Boggart Brute ("Menace …") against Benalish Hero ("Banding (… If any creatures
/// with banding you control are blocking or being blocked by a creature, you
/// divide that creature's combat damage, not its controller, …)") and Grizzly
/// Bears at 3 life. The unblocked leaf is lethal, so the banded double block is
/// reached.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_abstains_when_banding_gives_the_defender_the_division() {
    let db = shared_card_db().expect("integration card fixture");
    let (runner, brute) = boggart_brute_board(db, 3, |scenario| {
        scenario.add_real_card(P1, "Benalish Hero", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    });
    let (result, counters) = witness_with_counters(&runner, &[brute]);
    assert_eq!(
        result,
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DamageChoice)
    );
    assert_eq!(counters, MENACE_DOUBLE_BLOCK_LEAF);
}

/// An as-though-unblocked assignment is a choice whose damage can reach the
/// defending player, so the witness abstains rather than dividing normally.
///
/// Lone Wolf ("You may have this creature assign its combat damage as though it
/// weren't blocked.") against Grizzly Bears at 2 life. The unblocked leaf is
/// lethal, so the blocked leaf is reached. A normal division there would deal 0,
/// but Lone Wolf can deal its 2 damage to P1, which is lethal.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_abstains_when_the_attacker_may_assign_as_though_unblocked() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wolf = scenario.add_real_card(P0, "Lone Wolf", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_life(P1, 2);
    let mut runner = scenario.build();
    runner.advance_to_combat();

    // Reach guard: the block asks P0 to choose Lone Wolf's assignment mode.
    let mut reach = GameRunner::from_state(runner.state().clone());
    reach
        .declare_attackers(&attacks(&[wolf]))
        .expect("Lone Wolf attacks");
    pass_while_priority(&mut reach);
    reach
        .act(GameAction::DeclareBlockers {
            assignments: vec![(bears, wolf)],
        })
        .expect("Grizzly Bears blocks Lone Wolf");
    pass_while_priority(&mut reach);
    let WaitingFor::AssignCombatDamage {
        player: P0,
        assignment_modes,
        ..
    } = &reach.state().waiting_for
    else {
        panic!(
            "the block must prompt Lone Wolf's assignment: {:?}",
            reach.state().waiting_for
        );
    };
    assert!(assignment_modes.contains(&CombatDamageAssignmentMode::AsThoughUnblocked));

    let (result, counters) = witness_with_counters(&runner, &[wolf]);
    assert_eq!(
        result,
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DamageChoice)
    );
    assert_eq!(
        counters,
        SwarmWitnessCounters {
            root_clone_applies: 1,
            raw_leaves: 2,
            legal_leaves: 2,
            candidate_clone_applies: 2,
        }
    );
}

/// CR 101.2 + CR 104.2a + CR 704.5a: the witness reads the game's own result, not
/// the defending player's life total. A defending player at 0 or less life whom an
/// effect says can't lose the game is still in it, so the attack is not lethal.
///
/// Two Boggart Brutes ("Menace (This creature can't be blocked except by two or
/// more creatures.)") attack P1 at 3 life, who controls Platinum Angel ("Flying /
/// You can't lose the game and your opponents can't win the game."), with and
/// without Grizzly Bears. With the Bears, the legal declarations are no block, or
/// the Angel and the Bears both blocking one Brute (CR 702.111b); without them,
/// only no block. Either way the first replayed declaration (no block) deals 6,
/// P1 is at −3 and still in the game, so the witness stops there, non-lethal.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_is_not_lethal_while_platinum_angel_keeps_the_defending_player_in_the_game() {
    let db = shared_card_db().expect("integration card fixture");
    for with_bears in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let first = scenario.add_real_card(P0, "Boggart Brute", Zone::Battlefield, db);
        let second = scenario.add_real_card(P0, "Boggart Brute", Zone::Battlefield, db);
        let angel = scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
        let bears =
            with_bears.then(|| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
        scenario.with_life(P1, 3);
        let mut runner = scenario.build();
        runner.advance_to_combat();
        assert!(
            player_has_cant_lose(runner.state(), P1),
            "Platinum Angel must say P1 can't lose the game (with Grizzly Bears: {with_bears})"
        );

        if let Some(bears) = bears {
            // Reach: the real combat path to the double-block damage prompt, where
            // the Angel keeps P1 in the game at 0 life.
            let mut reach = GameRunner::from_state(runner.state().clone());
            reach
                .declare_attackers(&attacks(&[first, second]))
                .expect("both Boggart Brutes attack");
            pass_while_priority(&mut reach);
            assert!(matches!(
                reach.state().waiting_for,
                WaitingFor::DeclareBlockers { player: P1, .. }
            ));
            reach
                .act(GameAction::DeclareBlockers {
                    assignments: vec![(angel, first), (bears, first)],
                })
                .expect("CR 702.111b: Platinum Angel and Grizzly Bears may block one Brute");
            pass_while_priority(&mut reach);
            let WaitingFor::AssignCombatDamage {
                player: P0,
                total_damage,
                blockers,
                assignment_modes,
                trample: None,
                ..
            } = reach.state().waiting_for.clone()
            else {
                panic!(
                    "the double block must prompt P0's division: {:?}",
                    reach.state().waiting_for
                );
            };
            assert_eq!(
                assignment_modes.as_slice(),
                [CombatDamageAssignmentMode::Normal]
            );
            assert_eq!(blockers.len(), 2);
            // All 3 damage to the Angel, the most it can take: it still survives.
            reach
                .act(GameAction::AssignCombatDamage {
                    mode: CombatDamageAssignmentMode::Normal,
                    assignments: vec![(angel, total_damage), (bears, 0)],
                    trample_damage: 0,
                    controller_damage: 0,
                })
                .expect("P0 divides the blocked Brute's damage");
            let state = reach.state();
            assert_eq!(state.players[P1.0 as usize].life, 0);
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(state.objects[&angel].zone, Zone::Battlefield);
            assert!(state
                .combat
                .as_ref()
                .is_some_and(|combat| combat.regular_damage_done));
        }

        let (result, counters) = witness_with_counters(&runner, &[first, second]);
        let SwarmWitnessResult::Certified(witness) = result else {
            panic!("the no-block declaration must certify (with Grizzly Bears: {with_bears}): {result:?}");
        };
        assert!(
            !witness.is_lethal,
            "Platinum Angel keeps P1 in the game (with Grizzly Bears: {with_bears})"
        );
        assert_eq!(witness.resulting_life_loss, 6);
        assert!(witness.worst_declaration.is_empty());
        assert_eq!(
            counters,
            SwarmWitnessCounters {
                root_clone_applies: 1,
                raw_leaves: 1,
                legal_leaves: 1,
                candidate_clone_applies: 1,
            },
            "the replay must stop at the first declaration after which P1 is still in the game"
        );
    }
}

/// CR 509.1c + CR 510.1c + CR 704.5g + CR 704.3 + CR 101.2: while an effect says
/// the defending player can't lose the game, the attacker's division among
/// blockers can decide whether that effect's source is destroyed, and so whether
/// the game ends; the witness leaves that division a choice and abstains.
///
/// Gollum, Silent Slinker ("Menace (This creature can't be blocked except by two
/// or more creatures.)", 4/3) enchanted by Lure ("Enchant creature / All creatures
/// able to block enchanted creature do so.") and Boggart Brute ("Menace …") attack
/// P1 at 3 life, who controls Platinum Angel ("Flying / You can't lose the game
/// and your opponents can't win the game.", 4/4) and Grizzly Bears, in both
/// orders. Lure makes both blocking Gollum the only legal declaration. The Brute
/// deals 3 and P1 is at 0. Gollum's 4 all to the Angel destroys it, and P1 loses
/// on the repeated state-based action check; 2 and 2 leaves the Angel and P1 in the
/// game. Paired positive: Hill Giant in place of the Angel, where no effect stops
/// P1 losing, so the division is answered and the attack is lethal.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_abstains_when_a_division_decides_whether_platinum_angel_survives() {
    let db = shared_card_db().expect("integration card fixture");
    for (first, second) in [
        ("Platinum Angel", "Grizzly Bears"),
        ("Grizzly Bears", "Platinum Angel"),
        ("Hill Giant", "Grizzly Bears"),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(P0, lure_mana());
        let gollum = scenario.add_real_card(P0, "Gollum, Silent Slinker", Zone::Battlefield, db);
        let brute = scenario.add_real_card(P0, "Boggart Brute", Zone::Battlefield, db);
        let lure = scenario.add_real_card(P0, "Lure", Zone::Hand, db);
        let first_blocker = scenario.add_real_card(P1, first, Zone::Battlefield, db);
        let second_blocker = scenario.add_real_card(P1, second, Zone::Battlefield, db);
        scenario.with_life(P1, 3);
        let mut runner = scenario.build();
        runner.cast(lure).target_object(gollum).resolve();
        assert_eq!(
            runner.state().objects[&lure]
                .attached_to
                .and_then(|target| target.as_object()),
            Some(gollum),
            "reach: Lure resolved onto Gollum ({first}, {second})"
        );
        runner.advance_to_combat();
        let angel = [(first, first_blocker), (second, second_blocker)]
            .into_iter()
            .find_map(|(name, id)| (name == "Platinum Angel").then_some(id));
        assert_eq!(
            player_has_cant_lose(runner.state(), P1),
            angel.is_some(),
            "only Platinum Angel says P1 can't lose the game ({first}, {second})"
        );

        // Reach: Lure's requirement leaves one legal declaration, which prompts
        // P0's division of Gollum's 4 damage.
        let mut reach = GameRunner::from_state(runner.state().clone());
        reach
            .declare_attackers(&attacks(&[gollum, brute]))
            .expect("Gollum and Boggart Brute attack");
        pass_while_priority(&mut reach);
        assert!(matches!(
            reach.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        ));
        let both_on_gollum = vec![(first_blocker, gollum), (second_blocker, gollum)];
        for (declaration, legal) in [
            (vec![], false),
            (vec![(first_blocker, brute), (second_blocker, brute)], false),
            (both_on_gollum.clone(), true),
        ] {
            assert_eq!(
                engine::game::combat::validate_blockers_for_player(reach.state(), P1, &declaration)
                    .is_ok(),
                legal,
                "CR 509.1c: {declaration:?} ({first}, {second})"
            );
        }
        reach
            .act(GameAction::DeclareBlockers {
                assignments: both_on_gollum,
            })
            .expect("both creatures block Gollum");
        pass_while_priority(&mut reach);
        let WaitingFor::AssignCombatDamage {
            player: P0,
            attacker_id,
            total_damage: 4,
            blockers,
            trample: None,
            ..
        } = &reach.state().waiting_for
        else {
            panic!(
                "the double block must prompt P0's division of Gollum's 4 damage: {:?}",
                reach.state().waiting_for
            );
        };
        assert_eq!(*attacker_id, gollum);
        if let Some(angel) = angel {
            assert!(
                blockers
                    .iter()
                    .any(|slot| slot.blocker_id == angel && slot.lethal_minimum == 4),
                "all 4 of Gollum's damage can destroy Platinum Angel ({first}, {second})"
            );
        }

        let (result, counters) = witness_with_counters(&runner, &[gollum, brute]);
        if angel.is_some() {
            assert_eq!(
                result,
                SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DamageChoice),
                "a division that decides whether Platinum Angel survives must abstain \
                 ({first}, {second})"
            );
            assert_eq!(
                counters,
                SwarmWitnessCounters {
                    root_clone_applies: 1,
                    raw_leaves: 5,
                    legal_leaves: 1,
                    candidate_clone_applies: 1,
                },
                "({first}, {second})"
            );
        } else {
            let SwarmWitnessResult::Certified(witness) = result else {
                panic!("with no can't-lose effect the division must be answered: {result:?}");
            };
            assert!(witness.is_lethal);
            assert_eq!(witness.resulting_life_loss, 3);
            assert_eq!(
                counters,
                SwarmWitnessCounters {
                    root_clone_applies: 1,
                    raw_leaves: 9,
                    legal_leaves: 1,
                    candidate_clone_applies: 1,
                }
            );
        }
    }
}

/// CR 704.5a + CR 704.5g + CR 704.5n + CR 611.3a: the division can also decide whether the creature
/// holding the protection survives. Pact Weapon ("As long as this Equipment is attached to a
/// creature, you don't lose the game for having 0 or less life.") is on P1's Grizzly Bears, beside
/// Hill Giant, in both orders.
///
/// Lure makes both block Gollum, and Boggart Brute's 3 puts P1 at 0. Gollum's 4 damage can kill the
/// Bears, which leaves the Weapon unattached and P1 losing, or go to the Giant, which leaves P1 in
/// the game, so the witness abstains.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_abstains_when_a_division_decides_whether_pact_weapons_holder_survives() {
    let db = shared_card_db().expect("integration card fixture");
    for (first, second) in [
        ("Grizzly Bears", "Hill Giant"),
        ("Hill Giant", "Grizzly Bears"),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(P0, lure_mana());
        let gollum = scenario.add_real_card(P0, "Gollum, Silent Slinker", Zone::Battlefield, db);
        let brute = scenario.add_real_card(P0, "Boggart Brute", Zone::Battlefield, db);
        let lure = scenario.add_real_card(P0, "Lure", Zone::Hand, db);
        let first_blocker = scenario.add_real_card(P1, first, Zone::Battlefield, db);
        let second_blocker = scenario.add_real_card(P1, second, Zone::Battlefield, db);
        let weapon = scenario
            .add_artifact_from_oracle(P1, "Pact Weapon", PACT_WEAPON)
            .with_subtypes(vec!["Equipment"])
            .id();
        scenario.with_life(P1, 3);
        let mut runner = scenario.build();
        let holder = if first == "Grizzly Bears" {
            first_blocker
        } else {
            second_blocker
        };
        attach_to(runner.state_mut(), weapon, holder);
        runner.cast(lure).target_object(gollum).resolve();
        runner.advance_to_combat();
        assert!(
            player_survives_zero_life(runner.state(), P1)
                && !player_has_cant_lose(runner.state(), P1),
            "Pact Weapon protects P1 from the zero-life loss alone ({first}, {second})"
        );

        let (result, _) = witness_with_counters(&runner, &[gollum, brute]);
        assert_eq!(
            result,
            SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DamageChoice),
            "({first}, {second})"
        );
    }
}

/// Verbatim Oracle text.
#[cfg(feature = "test-support")]
const PACT_WEAPON: &str = "As long as this Equipment is attached to a creature, you don't lose the game for having 0 or less life.\nWhenever equipped creature attacks, draw a card and reveal it. The creature gets +X/+X until end of turn and you lose X life, where X is that card's mana value.\nEquip\u{2014}Discard a card.";

/// Pool mana for Lure's {1}{G}{G} (CR 106.4), so the cast pipeline pays its
/// printed cost.
#[cfg(feature = "test-support")]
fn lure_mana() -> Vec<ManaUnit> {
    [ManaType::Green, ManaType::Green, ManaType::Colorless]
        .into_iter()
        .enumerate()
        .map(|(i, kind)| ManaUnit::new(kind, ObjectId(9900 + i as u64), false, vec![]))
        .collect()
}

/// CR 704.5c + CR 104.2a: the game's own result also decides a win that takes no
/// life. Glistener Elf ("Infect (This creature deals damage to creatures in the
/// form of -1/-1 counters and to players in the form of poison counters.)")
/// attacks P1 on an empty board. At 9 poison counters its 1 damage gives P1 a
/// tenth and P1 loses; at 8, P1 is still in the game.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_certifies_a_poison_win_from_the_games_result() {
    let db = shared_card_db().expect("integration card fixture");
    for (poison, lethal) in [(9, true), (8, false)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let elf = scenario.add_real_card(P0, "Glistener Elf", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.state_mut().players[P1.0 as usize].poison_counters = poison;
        runner.advance_to_combat();

        let (result, counters) = witness_with_counters(&runner, &[elf]);
        let SwarmWitnessResult::Certified(witness) = result else {
            panic!("an unblocked infect attack must certify ({poison} poison): {result:?}");
        };
        assert_eq!(witness.is_lethal, lethal, "{poison} poison counters");
        assert_eq!(witness.resulting_life_loss, 0, "{poison} poison counters");
        assert_eq!(
            counters,
            SwarmWitnessCounters {
                root_clone_applies: 1,
                raw_leaves: 1,
                legal_leaves: 1,
                candidate_clone_applies: 1,
            },
            "{poison} poison counters"
        );
    }
}

/// The witness checks the caller's search deadline between block declarations and
/// abstains once it expires, rather than certify from part of them.
///
/// Three Hill Giants and Wind Drake ("Flying") attack P1 at 2 life, who controls
/// four Grizzly Bears and two Hill Giants. None of them can block Wind Drake
/// (CR 702.9b), so each of the six can block one of the three Giants or nothing:
/// 4⁶ = `SWARM_WITNESS_MAX_DECLARATIONS` declarations, and the Drake's 2 damage is
/// lethal under every one, so only a complete replay could certify.
/// A deadline that expires mid-replay is found by doubling a budget from 1 ms
/// until one replays a declaration before it expires. The witness's setup (the
/// attack and the advance to the block declaration) runs before its first
/// deadline check and costs about one declaration, so that budget expires after
/// a few of the 4096, however fast the runner is. Paired positive: the issue
/// #12273 board still certifies under a deadline it never comes near.
#[cfg(feature = "test-support")]
#[test]
fn swarm_witness_abstains_once_the_search_deadline_expires() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut giants: Vec<_> = (0..3)
        .map(|_| scenario.add_real_card(P0, "Hill Giant", Zone::Battlefield, db))
        .collect();
    let drake = scenario.add_real_card(P0, "Wind Drake", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    }
    for _ in 0..2 {
        scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    }
    scenario.with_life(P1, 2);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    assert!(runner.state().objects[&drake].has_keyword(&Keyword::Flying));
    let attackers: Vec<_> = giants.iter().copied().chain([drake]).collect();
    let declared_attacks = attacks(&attackers);

    // Reach guard: each of the six blockers can block exactly the three Giants, so
    // the declaration product is the cap.
    let mut reach = GameRunner::from_state(runner.state().clone());
    reach
        .declare_attackers(&declared_attacks)
        .expect("three Hill Giants and Wind Drake attack");
    pass_while_priority(&mut reach);
    let WaitingFor::DeclareBlockers {
        valid_block_targets,
        ..
    } = &reach.state().waiting_for
    else {
        panic!(
            "fixture must reach the block declaration: {:?}",
            reach.state().waiting_for
        );
    };
    assert_eq!(valid_block_targets.len(), 6);
    giants.sort_unstable();
    assert!(valid_block_targets.values().all(|targets| {
        let mut targets = targets.clone();
        targets.sort_unstable();
        targets == giants
    }));
    assert_eq!(
        (giants.len() + 1).pow(valid_block_targets.len() as u32),
        SWARM_WITNESS_MAX_DECLARATIONS
    );

    let mut counters = SwarmWitnessCounters::default();
    assert_eq!(
        adversarial_swarm_witness_with_counters(
            runner.state(),
            P0,
            &declared_attacks,
            Deadline::after(0),
            &mut counters,
        ),
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DeadlineExpired),
        "an expired deadline must stop the replay without a lethal result"
    );
    assert_eq!(
        counters,
        SwarmWitnessCounters {
            root_clone_applies: 1,
            ..Default::default()
        },
        "an expired deadline must stop before the first declaration is replayed"
    );

    // Budgets of 1, 2, 4, … ms, up to 65,536 ms. A budget the setup outlasts
    // stops at the first deadline check, like the expired one above; the first
    // that outlasts the setup expires a few declarations into the replay.
    const MAX_BUDGET_SHIFT: u32 = 16;
    let mut cut = None;
    for budget_ms in (0..=MAX_BUDGET_SHIFT).map(|shift| 1u32 << shift) {
        let mut counters = SwarmWitnessCounters::default();
        let result = adversarial_swarm_witness_with_counters(
            runner.state(),
            P0,
            &declared_attacks,
            Deadline::after(budget_ms),
            &mut counters,
        );
        if counters.raw_leaves > 0 {
            cut = Some((budget_ms, result, counters));
            break;
        }
        assert_eq!(
            result,
            SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DeadlineExpired),
            "a {budget_ms} ms budget that replays nothing must stop at the first deadline check"
        );
    }
    let Some((budget_ms, result, counters)) = cut else {
        panic!(
            "no budget up to {} ms replayed a declaration before it expired",
            1u32 << MAX_BUDGET_SHIFT
        );
    };
    assert_eq!(
        result,
        SwarmWitnessResult::Indeterminate(SwarmWitnessIndeterminate::DeadlineExpired),
        "a short deadline must stop the replay without a lethal result ({budget_ms} ms): {counters:?}"
    );
    assert!(
        counters.legal_leaves >= 1,
        "reach guard: the {budget_ms} ms deadline expired after a legal declaration was replayed: {counters:?}"
    );
    assert!(
        counters.raw_leaves < SWARM_WITNESS_MAX_DECLARATIONS,
        "a short deadline must stop before every declaration is replayed ({budget_ms} ms): {counters:?}"
    );

    // Ten minutes, as phase-ai's planner-test `LIVE_TIME_BUDGET_MS`: past CI's
    // 240 s hard kill, so no CI run that finishes can expire it.
    const LIVE_DEADLINE_MS: u32 = 600_000;
    let (issue_runner, issue_attackers, _) = build_issue_12273_board(db, |scenario| {
        scenario.add_real_card(P1, "Archetype of Courage", Zone::Battlefield, db);
        let mikaeus = scenario
            .add_creature_from_oracle(P1, "Mikaeus, the Lunarch", 0, 0, MIKAEUS_THE_LUNARCH)
            .id();
        scenario.with_counter(mikaeus, CounterType::Plus1Plus1, 3);
        scenario.add_real_card(P1, "Blind Obedience", Zone::Battlefield, db);
    });
    let mut counters = SwarmWitnessCounters::default();
    let result = adversarial_swarm_witness_with_counters(
        issue_runner.state(),
        P0,
        &attacks(&issue_attackers),
        Deadline::after(LIVE_DEADLINE_MS),
        &mut counters,
    );
    let SwarmWitnessResult::Certified(witness) = result else {
        panic!("the issue #12273 alpha strike must certify with enough time: {result:?}");
    };
    assert!(witness.is_lethal);
    assert_eq!(witness.resulting_life_loss, 10);
    assert_eq!(
        counters,
        SwarmWitnessCounters {
            root_clone_applies: 1,
            raw_leaves: 36,
            legal_leaves: 36,
            candidate_clone_applies: 36,
        }
    );
}
