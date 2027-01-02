//! "Target creature can't block this creature this turn" (Spin Engine and its
//! class, issue #11199) restricts the target against one attacker, the source.
//!
//! CR 509.1b: a blocking restriction forbids only the blocks it names, so the
//! target may still block any other attacker. Fearsome Temper ruling: "The
//! target creature can still block other attacking creatures."
//!
//! The restriction names the object whose ability resolved (CR 113.7). A source
//! that leaves the battlefield and returns is a new object the restriction
//! doesn't name (CR 400.7). Sabertooth Alley Cat's "Creatures without defender
//! can't block this creature" also reaches creatures that enter later
//! (CR 611.2c).
//!
//! Every block the restriction refuses is paired with a legal block of another
//! attacker in the same state, which a plain "can't block" would also refuse.
//! Each declaration runs on a clone, because a successful one advances the step.

use engine::game::combat::{can_block_pair, AttackTarget};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

// Verbatim Oracle text (MTGJSON AtomicCards).
const SPIN_ENGINE: &str = "{R}: Target creature can't block this creature this turn.";
const AURIOK_SIEGE_SLED: &str = "{1}: Target artifact creature blocks this creature this turn if able.\n{1}: Target artifact creature can't block this creature this turn.";
const BURNING_TREE_BLOODSCALE: &str = "Bloodthirst 1 (If an opponent was dealt damage this turn, this creature enters with a +1/+1 counter on it.)\n{2}{R}: Target creature can't block this creature this turn.\n{2}{G}: Target creature blocks this creature this turn if able.";
const DUCT_CRAWLER: &str = "{1}{R}: Target creature can't block this creature this turn.";
const SCREECHING_GRIFFIN: &str =
    "Flying\n{R}: Target creature can't block this creature this turn.";
const SHREWD_HATCHLING: &str = "This creature enters with four -1/-1 counters on it.\n{U/R}: Target creature can't block this creature this turn.\nWhenever you cast a blue spell, remove a -1/-1 counter from this creature.\nWhenever you cast a red spell, remove a -1/-1 counter from this creature.";
const KOZILEKS_PATHFINDER: &str =
    "{C}: Target creature can't block this creature this turn. ({C} represents colorless mana.)";
const FEARSOME_TEMPER: &str = "Enchant creature\nEnchanted creature gets +2/+2 and has \"{2}{R}: Target creature can't block this creature this turn.\"";
const SABERTOOTH_ALLEY_CAT: &str = "This creature attacks each combat if able.\n{1}{R}: Creatures without defender can't block this creature this turn.";
const GIANT_SPIDER: &str = "Reach (This creature can block creatures with flying.)";
const WALL_OF_WOOD: &str = "Defender (This creature can't attack.)";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const DRESS_DOWN: &str = "Flash\nWhen this enchantment enters, draw a card.\nCreatures lose all abilities.\nAt the beginning of the end step, sacrifice this enchantment.";
const BLIND_WITH_ANGER: &str = "Untap target nonlegendary creature and gain control of it until end of turn. That creature gains haste until end of turn.";

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

fn base() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Forest"; 5]);
    }
    scenario
}

fn fund(scenario: &mut GameScenario, player: PlayerId, color: ManaType, count: usize) {
    let mana = (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(player, mana);
}

/// Grizzly Bears is printed with no rules text.
fn bears(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id()
}

fn spin_engine(scenario: &mut GameScenario) -> ObjectId {
    spin_engine_of(scenario, P0)
}

fn spin_engine_of(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Spin Engine", 3, 1, SPIN_ENGINE)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .id()
}

fn alley_cat(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Sabertooth Alley Cat", 2, 1, SABERTOOTH_ALLEY_CAT)
        .with_subtypes(vec!["Cat"])
        .id()
}

fn instant(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, oracle)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn assert_settled(runner: &GameRunner) {
    let state = runner.state();
    assert!(state.stack.is_empty(), "the stack must have resolved");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "resolution must end in a priority window, got {:?}",
        state.waiting_for.variant_name()
    );
}

/// Activate `source`'s ability `index` at `target` and resolve it.
fn activate_at(runner: &mut GameRunner, source: ObjectId, index: usize, target: ObjectId) {
    runner
        .activate(source, index)
        .target_object(target)
        .resolve();
    assert_settled(runner);
}

/// The index of Sabertooth Alley Cat's only activated ability.
const CAT_ABILITY: usize = 0;

fn activate_cat(runner: &mut GameRunner, cat: ObjectId) {
    runner.activate(cat, CAT_ABILITY).resolve();
    assert_settled(runner);
}

fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).resolve();
    assert_settled(runner);
}

/// CR 117.3d: the holder passes, so `player` receives priority.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    runner
        .act(GameAction::PassPriority)
        .expect("the priority holder may pass");
    match runner.state().waiting_for {
        WaitingFor::Priority { player: holder } => assert_eq!(holder, player),
        ref other => panic!("expected priority, got {:?}", other.variant_name()),
    }
}

/// On a clone, attack `defender` with `attackers` and pass priority to the real
/// declare-blockers prompt (CR 509.1).
fn to_blocks(runner: &GameRunner, attackers: &[ObjectId], defender: PlayerId) -> GameRunner {
    let mut combat = GameRunner::from_state(runner.state().clone());
    combat.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(defender)))
        .collect();
    combat
        .declare_attackers(&attacks)
        .expect("the attack must be legal");
    combat.pass_both_players();
    match &combat.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(*player, defender),
        other => panic!(
            "expected the declare-blockers prompt, got {:?}",
            other.variant_name()
        ),
    }
    combat
}

/// Submit `blocks` through the real declaration, on a clone.
fn try_blocks(combat: &GameRunner, blocks: &[(ObjectId, ObjectId)]) -> Result<(), String> {
    let mut clone = GameRunner::from_state(combat.state().clone());
    clone
        .declare_blockers(blocks)
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

/// CR 509.1b: `blocker` can't block `barred` and can block `open`, both by the
/// real declaration and by the pair authority the UI and AI read.
fn assert_barred_from_only(
    combat: &GameRunner,
    blocker: ObjectId,
    barred: ObjectId,
    open: ObjectId,
) {
    assert!(
        try_blocks(combat, &[(blocker, open)]).is_ok(),
        "the blocker may still block the other attacker: {:?}",
        try_blocks(combat, &[(blocker, open)])
    );
    assert!(
        try_blocks(combat, &[(blocker, barred)]).is_err(),
        "the blocker can't block the source"
    );
    assert_pair_barred_from_only(combat, blocker, barred, open);
}

fn assert_pair_barred_from_only(
    runner: &GameRunner,
    blocker: ObjectId,
    barred: ObjectId,
    open: ObjectId,
) {
    assert!(can_block_pair(runner.state(), blocker, open));
    assert!(!can_block_pair(runner.state(), blocker, barred));
}

fn incarnation(runner: &GameRunner, id: ObjectId) -> u64 {
    ObjectIncarnationRef::of(id, runner.state().objects[&id].incarnation).incarnation
}

/// The objects `carrier`'s installed restrictions say it can't block.
fn pinned_sources(runner: &GameRunner, carrier: ObjectId) -> Vec<ObjectIncarnationRef> {
    runner.state().objects[&carrier]
        .static_definitions
        .iter_all()
        .filter_map(|definition| match &definition.mode {
            StaticMode::BlockRestriction {
                filter: TargetFilter::Not { filter },
            } => match filter.as_ref() {
                TargetFilter::GrantingObject { bound } => *bound,
                _ => None,
            },
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// V1, V5: the targeted form
// ---------------------------------------------------------------------------

/// V1 (#11199): the target can't block Spin Engine and can block the Bears.
#[test]
fn spin_engine_bars_the_target_from_blocking_spin_engine_only() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 1);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P1);
    let untargeted = bears(&mut scenario, P1);
    let mut runner = scenario.build();

    // Control: without the activation the same block is legal.
    let control = to_blocks(&runner, &[spin, other_attacker], P1);
    assert_eq!(try_blocks(&control, &[(target, spin)]), Ok(()));

    activate_at(&mut runner, spin, 0, target);
    let combat = to_blocks(&runner, &[spin, other_attacker], P1);
    assert_barred_from_only(&combat, target, spin, other_attacker);
    assert_eq!(
        try_blocks(&combat, &[(untargeted, spin)]),
        Ok(()),
        "only the target is restricted"
    );
}

struct ClassCard {
    name: &'static str,
    power: i32,
    toughness: i32,
    keywords: &'static [&'static str],
    oracle: &'static str,
    color: ManaType,
    mana: usize,
}

/// V5: the remaining cards of the class, each on V1's board. Giant Spider has
/// reach, so it could block Screeching Griffin but for the restriction.
#[test]
fn every_targeted_card_of_the_class_bars_only_itself() {
    let cases = [
        ClassCard {
            name: "Duct Crawler",
            power: 1,
            toughness: 1,
            keywords: &[],
            oracle: DUCT_CRAWLER,
            color: ManaType::Red,
            mana: 2,
        },
        ClassCard {
            name: "Screeching Griffin",
            power: 2,
            toughness: 2,
            keywords: &["Flying"],
            oracle: SCREECHING_GRIFFIN,
            color: ManaType::Red,
            mana: 1,
        },
        ClassCard {
            name: "Shrewd Hatchling",
            power: 6,
            toughness: 6,
            keywords: &[],
            oracle: SHREWD_HATCHLING,
            color: ManaType::Red,
            mana: 1,
        },
        ClassCard {
            name: "Kozilek's Pathfinder",
            power: 5,
            toughness: 5,
            keywords: &[],
            oracle: KOZILEKS_PATHFINDER,
            color: ManaType::Colorless,
            mana: 1,
        },
        ClassCard {
            name: "Burning-Tree Bloodscale",
            power: 2,
            toughness: 2,
            keywords: &["Bloodthirst"],
            oracle: BURNING_TREE_BLOODSCALE,
            color: ManaType::Red,
            mana: 3,
        },
    ];
    for ClassCard {
        name,
        power,
        toughness,
        keywords,
        oracle,
        color,
        mana,
    } in cases
    {
        let mut scenario = base();
        fund(&mut scenario, P0, color, mana);
        let source = scenario
            .add_creature(P0, name, power, toughness)
            .from_oracle_text_with_keywords(keywords, oracle)
            .id();
        let other_attacker = bears(&mut scenario, P0);
        let target = scenario
            .add_creature(P1, "Giant Spider", 2, 4)
            .from_oracle_text_with_keywords(&["Reach"], GIANT_SPIDER)
            .id();
        let mut runner = scenario.build();

        let control = to_blocks(&runner, &[source, other_attacker], P1);
        assert_eq!(try_blocks(&control, &[(target, source)]), Ok(()), "{name}");

        activate_at(&mut runner, source, 0, target);
        assert_eq!(
            pinned_sources(&runner, target),
            vec![ObjectIncarnationRef::of(
                source,
                incarnation(&runner, source)
            )],
            "{name}: the restriction names the source"
        );
        let combat = to_blocks(&runner, &[source, other_attacker], P1);
        assert_barred_from_only(&combat, target, source, other_attacker);
    }
}

// ---------------------------------------------------------------------------
// V2: a restriction beats a requirement
// ---------------------------------------------------------------------------

/// Auriok Siege Sled and Grizzly Bears attack P1, whose only creature is an
/// Ornithopter, after `abilities` of the Sled resolve on it in order.
fn sled_board(abilities: &[usize]) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Colorless, abilities.len());
    let sled = scenario
        .add_creature_from_oracle(P0, "Auriok Siege Sled", 3, 5, AURIOK_SIEGE_SLED)
        .as_artifact_creature()
        .with_subtypes(vec!["Juggernaut"])
        .id();
    let other_attacker = bears(&mut scenario, P0);
    let thopter = scenario
        .add_creature(P1, "Ornithopter", 0, 2)
        .from_oracle_text_with_keywords(&["Flying"], "Flying")
        .as_artifact_creature()
        .with_subtypes(vec!["Thopter"])
        .id();
    let mut runner = scenario.build();
    for &index in abilities {
        activate_at(&mut runner, sled, index, thopter);
    }
    let sled_ref = ObjectIncarnationRef::of(sled, incarnation(&runner, sled));
    let required = runner.state().objects[&thopter]
        .static_definitions
        .iter_all()
        .any(|definition| definition.mode == StaticMode::MustBlockAttacker { attacker: sled_ref });
    assert_eq!(
        required,
        abilities.contains(&0),
        "ability 0 installs the block requirement against the Sled"
    );
    let combat = to_blocks(&runner, &[sled, other_attacker], P1);
    (combat, thopter, sled, other_attacker)
}

/// V2 (a): the restriction alone.
#[test]
fn siege_sled_restriction_bars_only_the_sled() {
    let (combat, thopter, sled, other_attacker) = sled_board(&[1]);
    assert_barred_from_only(&combat, thopter, sled, other_attacker);
}

/// V2 (b), control: CR 509.1c, the requirement alone is live on this board.
#[test]
fn siege_sled_requirement_alone_forces_the_block() {
    let (combat, thopter, sled, other_attacker) = sled_board(&[0]);
    assert!(
        try_blocks(&combat, &[]).is_err(),
        "the Ornithopter must block"
    );
    assert!(try_blocks(&combat, &[(thopter, other_attacker)]).is_err());
    assert_eq!(try_blocks(&combat, &[(thopter, sled)]), Ok(()));
}

/// V2 (c), Auriok Siege Sled ruling: "If you activate both of Auriok Siege
/// Sled's abilities on the same creature, that creature can't block Auriok
/// Siege Sled this turn." CR 509.1c: a requirement can't be obeyed by
/// disobeying a restriction, so not blocking is legal.
#[test]
fn siege_sled_restriction_overrides_its_own_requirement() {
    let (combat, thopter, sled, other_attacker) = sled_board(&[0, 1]);
    assert_eq!(try_blocks(&combat, &[]), Ok(()));
    assert_barred_from_only(&combat, thopter, sled, other_attacker);
}

// ---------------------------------------------------------------------------
// V3: a granted ability's "this creature" is the enchanted creature
// ---------------------------------------------------------------------------

/// V3: Fearsome Temper's granted ability has the enchanted creature as its
/// source, so that creature is the attacker the target can't block.
#[test]
fn fearsome_temper_names_the_enchanted_creature() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 6);
    let enchanted = bears(&mut scenario, P0);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P1);
    let aura = scenario
        .add_spell_to_hand(P0, "Fearsome Temper", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}"))
        .from_oracle_text_with_keywords(&["Enchant"], FEARSOME_TEMPER)
        .id();
    let mut runner = scenario.build();
    cast_at(&mut runner, aura, enchanted);
    assert_eq!(runner.state().objects[&aura].zone, Zone::Battlefield);

    activate_at(&mut runner, enchanted, 0, target);
    let pinned: Vec<_> = pinned_sources(&runner, target)
        .iter()
        .map(|source| source.object_id)
        .collect();
    assert_eq!(pinned, vec![enchanted], "the creature, not the Aura");

    let combat = to_blocks(&runner, &[enchanted, other_attacker], P1);
    assert_barred_from_only(&combat, target, enchanted, other_attacker);
}

// ---------------------------------------------------------------------------
// V4: the broadcast form
// ---------------------------------------------------------------------------

/// V4: Sabertooth Alley Cat's restriction reads each blocker as blocks are
/// declared (CR 611.2c), so a creature that entered after it resolved is
/// restricted, a creature with defender is not, and each restricted creature may
/// block another attacker.
#[test]
fn alley_cat_bars_creatures_without_defender_from_itself_only() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 2);
    fund(&mut scenario, P1, ManaType::White, 2);
    let cat = alley_cat(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let bear = bears(&mut scenario, P1);
    let wall = scenario
        .add_creature(P1, "Wall of Wood", 0, 3)
        .from_oracle_text_with_keywords(&["Defender"], WALL_OF_WOOD)
        .with_subtypes(vec!["Wall"])
        .id();
    let alarm = instant(
        &mut scenario,
        P1,
        "Raise the Alarm",
        "{1}{W}",
        RAISE_THE_ALARM,
    );
    let mut runner = scenario.build();

    activate_cat(&mut runner, cat);
    pass_priority_to(&mut runner, P1);
    runner.cast(alarm).resolve();
    assert_settled(&runner);
    let soldiers: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Battlefield && object.name == "Soldier Token")
        .map(|object| object.id)
        .collect();
    assert_eq!(soldiers.len(), 2, "Raise the Alarm made its tokens");

    let combat = to_blocks(&runner, &[cat, other_attacker], P1);
    assert_barred_from_only(&combat, bear, cat, other_attacker);
    assert_eq!(try_blocks(&combat, &[(wall, cat)]), Ok(()));
    for soldier in soldiers {
        assert_barred_from_only(&combat, soldier, cat, other_attacker);
    }
}

// ---------------------------------------------------------------------------
// V6, V7, V14: new objects
// ---------------------------------------------------------------------------

/// Cloudshift `creature`, which must come back as a new object (CR 400.7).
fn blink(runner: &mut GameRunner, cloudshift: ObjectId, creature: ObjectId) {
    let before = incarnation(runner, creature);
    cast_at(runner, cloudshift, creature);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
    assert_ne!(
        incarnation(runner, creature),
        before,
        "the returned creature is a new object"
    );
}

/// V6: the restriction names the object that left. The returned Spin Engine is
/// summoning sick, so the pair authority is asked directly.
#[test]
fn a_spin_engine_blinked_after_resolution_can_be_blocked() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 1);
    fund(&mut scenario, P0, ManaType::White, 1);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P1);
    let cloudshift = instant(&mut scenario, P0, "Cloudshift", "{W}", CLOUDSHIFT);
    let mut runner = scenario.build();

    activate_at(&mut runner, spin, 0, target);
    assert_pair_barred_from_only(&runner, target, spin, other_attacker);
    blink(&mut runner, cloudshift, spin);
    assert!(can_block_pair(runner.state(), target, spin));
}

/// V6, attacker-side form.
#[test]
fn an_alley_cat_blinked_after_resolution_can_be_blocked() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 2);
    fund(&mut scenario, P0, ManaType::White, 1);
    let cat = alley_cat(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let blocker = bears(&mut scenario, P1);
    let cloudshift = instant(&mut scenario, P0, "Cloudshift", "{W}", CLOUDSHIFT);
    let mut runner = scenario.build();

    activate_cat(&mut runner, cat);
    assert_pair_barred_from_only(&runner, blocker, cat, other_attacker);
    blink(&mut runner, cloudshift, cat);
    assert!(can_block_pair(runner.state(), blocker, cat));
}

/// V7: the ability resolves independently of its source (CR 113.7a) and names
/// the object that activated it, so a Spin Engine blinked in response is free
/// to be blocked. The run without the blink proves the ability resolved.
#[test]
fn a_spin_engine_blinked_in_response_is_not_the_named_source() {
    for blinked in [false, true] {
        let mut scenario = base();
        fund(&mut scenario, P0, ManaType::Red, 1);
        fund(&mut scenario, P0, ManaType::White, 1);
        let spin = spin_engine(&mut scenario);
        let other_attacker = bears(&mut scenario, P0);
        let target = bears(&mut scenario, P1);
        let cloudshift = instant(&mut scenario, P0, "Cloudshift", "{W}", CLOUDSHIFT);
        let mut runner = scenario.build();
        let activated = ObjectIncarnationRef::of(spin, incarnation(&runner, spin));

        runner
            .act(GameAction::ActivateAbility {
                source_id: spin,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the activation is accepted");
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .expect("the target is accepted");
        }
        assert_eq!(runner.state().stack.len(), 1, "the ability is on the stack");
        if blinked {
            let _ = runner.cast(cloudshift).target_object(spin).commit();
            assert_eq!(runner.state().stack.len(), 2, "Cloudshift is in response");
            runner.resolve_top();
            assert_eq!(runner.state().objects[&spin].zone, Zone::Battlefield);
            assert_ne!(incarnation(&runner, spin), activated.incarnation);
        }
        runner.advance_until_stack_empty();
        assert_settled(&runner);

        assert_eq!(
            pinned_sources(&runner, target),
            vec![activated],
            "the restriction names the object that activated"
        );
        assert!(can_block_pair(runner.state(), target, other_attacker));
        assert_eq!(can_block_pair(runner.state(), target, spin), blinked);
    }
}

/// V14: the restriction is on the target, which is a new object after it
/// leaves and returns (CR 400.7).
#[test]
fn a_blinked_target_may_block_spin_engine() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 1);
    fund(&mut scenario, P1, ManaType::White, 1);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P1);
    let cloudshift = instant(&mut scenario, P1, "Cloudshift", "{W}", CLOUDSHIFT);
    let mut runner = scenario.build();

    activate_at(&mut runner, spin, 0, target);
    assert_pair_barred_from_only(&runner, target, spin, other_attacker);
    pass_priority_to(&mut runner, P1);
    blink(&mut runner, cloudshift, target);

    let combat = to_blocks(&runner, &[spin, other_attacker], P1);
    assert_eq!(try_blocks(&combat, &[(target, spin)]), Ok(()));
}

// ---------------------------------------------------------------------------
// V8: independent effects
// ---------------------------------------------------------------------------

/// V8: each activation names its own Spin Engine, and restrictions add up.
#[test]
fn two_spin_engines_place_independent_restrictions() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 3);
    let spin_a = spin_engine(&mut scenario);
    let spin_b = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let x = bears(&mut scenario, P1);
    let y = bears(&mut scenario, P1);
    let mut runner = scenario.build();
    let attackers = [spin_a, spin_b, other_attacker];

    activate_at(&mut runner, spin_a, 0, x);
    activate_at(&mut runner, spin_b, 0, y);
    let combat = to_blocks(&runner, &attackers, P1);
    assert_barred_from_only(&combat, x, spin_a, spin_b);
    assert_barred_from_only(&combat, y, spin_b, spin_a);

    activate_at(&mut runner, spin_b, 0, x);
    let combat = to_blocks(&runner, &attackers, P1);
    assert_barred_from_only(&combat, x, spin_a, other_attacker);
    assert_barred_from_only(&combat, x, spin_b, other_attacker);
}

// ---------------------------------------------------------------------------
// V9: no undo
// ---------------------------------------------------------------------------

/// V9, Kozilek's Pathfinder ruling (same ability): activating after a legal
/// block "won't change or undo that block". Combat damage shows it: Spin Engine
/// trades with its blocker and only the unblocked Bears damage P1.
#[test]
fn activating_after_a_legal_block_does_not_undo_it() {
    let mut scenario = base();
    scenario.add_basic_land(P0, ManaColor::Red);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P1);
    let mut combat = to_blocks(&scenario.build(), &[spin, other_attacker], P1);
    combat
        .declare_blockers(&[(target, spin)])
        .expect("the block is legal");

    activate_at(&mut combat, spin, 0, target);
    assert_pair_barred_from_only(&combat, target, spin, other_attacker);
    let blockers = &combat
        .state()
        .combat
        .as_ref()
        .expect("still in combat")
        .blocker_assignments;
    assert_eq!(blockers.get(&spin), Some(&vec![target]));

    combat.combat_damage();
    assert_eq!(combat.life(P1), 18, "only the unblocked Bears connected");
    assert_eq!(combat.state().objects[&spin].zone, Zone::Graveyard);
    assert_eq!(combat.state().objects[&target].zone, Zone::Graveyard);
}

// ---------------------------------------------------------------------------
// V10: ability loss
// ---------------------------------------------------------------------------

fn dress_down(scenario: &mut GameScenario) -> ObjectId {
    fund(scenario, P0, ManaType::Blue, 2);
    scenario
        .add_enchantment_to_hand_from_oracle(P0, "Dress Down", DRESS_DOWN)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .id()
}

/// Resolve Dress Down and check that each of `creatures` had an ability to lose
/// and lost it.
fn resolve_dress_down(runner: &mut GameRunner, dress_down: ObjectId, creatures: &[ObjectId]) {
    for creature in creatures {
        assert!(!runner.state().objects[creature].abilities.is_empty());
    }
    runner.cast(dress_down).resolve();
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_eq!(runner.state().objects[&dress_down].zone, Zone::Battlefield);
    for creature in creatures {
        assert!(
            runner.state().objects[creature].abilities.is_empty(),
            "creatures lost all abilities"
        );
    }
}

/// V10: the restriction is an effect of the resolved ability, not an ability of
/// either creature, so "Creatures lose all abilities" doesn't end it.
#[test]
fn the_restriction_survives_both_creatures_losing_all_abilities() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 1);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = spin_engine_of(&mut scenario, P1);
    let dress = dress_down(&mut scenario);
    let mut runner = scenario.build();

    activate_at(&mut runner, spin, 0, target);
    resolve_dress_down(&mut runner, dress, &[spin, target]);
    let combat = to_blocks(&runner, &[spin, other_attacker], P1);
    assert_barred_from_only(&combat, target, spin, other_attacker);
}

/// V10, attacker-side form.
#[test]
fn alley_cats_restriction_survives_losing_all_abilities() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 2);
    let cat = alley_cat(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let blocker = bears(&mut scenario, P1);
    let dress = dress_down(&mut scenario);
    let mut runner = scenario.build();

    activate_cat(&mut runner, cat);
    resolve_dress_down(&mut runner, dress, &[cat]);
    let combat = to_blocks(&runner, &[cat, other_attacker], P1);
    assert_barred_from_only(&combat, blocker, cat, other_attacker);
}

// ---------------------------------------------------------------------------
// V11: control changes
// ---------------------------------------------------------------------------

fn blind_with_anger(scenario: &mut GameScenario) -> ObjectId {
    fund(scenario, P1, ManaType::Red, 4);
    instant(scenario, P1, "Blind with Anger", "{3}{R}", BLIND_WITH_ANGER)
}

/// V11, target side: P1 takes the restricted creature on P0's turn. The
/// restriction reads no controller, and a control change isn't a new object.
#[test]
fn the_restriction_follows_a_target_that_changes_control() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 1);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P0);
    let anger = blind_with_anger(&mut scenario);
    let mut runner = scenario.build();

    activate_at(&mut runner, spin, 0, target);
    pass_priority_to(&mut runner, P1);
    cast_at(&mut runner, anger, target);
    assert_eq!(runner.state().objects[&target].controller, P1);

    let combat = to_blocks(&runner, &[spin, other_attacker], P1);
    assert_barred_from_only(&combat, target, spin, other_attacker);
}

/// P1's precombat main, with P1 holding priority.
fn p1_turn(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner
}

/// V11, source side: P1 takes `source` on P1's turn after P0's activation and
/// attacks P0 with it and P1's own Bears.
fn assert_restriction_follows_a_stolen_source(
    add_source: fn(&mut GameScenario) -> ObjectId,
    activate: impl FnOnce(&mut GameRunner, ObjectId, ObjectId),
) {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 2);
    let source = add_source(&mut scenario);
    let blocker = bears(&mut scenario, P0);
    let other_attacker = bears(&mut scenario, P1);
    let anger = blind_with_anger(&mut scenario);
    let mut runner = p1_turn(scenario);
    let before = incarnation(&runner, source);

    pass_priority_to(&mut runner, P0);
    activate(&mut runner, source, blocker);
    cast_at(&mut runner, anger, source);
    assert_eq!(runner.state().objects[&source].controller, P1);
    assert_eq!(incarnation(&runner, source), before);

    let combat = to_blocks(&runner, &[source, other_attacker], P0);
    assert_barred_from_only(&combat, blocker, source, other_attacker);
}

#[test]
fn the_restriction_follows_a_spin_engine_that_changes_control() {
    assert_restriction_follows_a_stolen_source(spin_engine, |runner, spin, blocker| {
        activate_at(runner, spin, 0, blocker);
    });
}

#[test]
fn the_restriction_follows_an_alley_cat_that_changes_control() {
    assert_restriction_follows_a_stolen_source(alley_cat, |runner, cat, _| {
        activate_cat(runner, cat);
    });
}

// ---------------------------------------------------------------------------
// V12, V13: persistence and expiry
// ---------------------------------------------------------------------------

/// V12: the pinned source survives a save and restore.
#[test]
fn the_restriction_survives_a_save_and_restore() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 1);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P1);
    let untargeted = bears(&mut scenario, P1);
    let mut runner = scenario.build();
    activate_at(&mut runner, spin, 0, target);

    let json = serde_json::to_string(runner.state()).expect("serialize");
    let restored = GameRunner::from_state(serde_json::from_str::<GameState>(&json).expect("load"));
    let combat = to_blocks(&restored, &[spin, other_attacker], P1);
    assert_barred_from_only(&combat, target, spin, other_attacker);
    assert_eq!(try_blocks(&combat, &[(untargeted, spin)]), Ok(()));
}

/// V13: "this turn" ends at cleanup (CR 514.2).
#[test]
fn the_restriction_ends_with_the_turn() {
    let mut scenario = base();
    fund(&mut scenario, P0, ManaType::Red, 1);
    let spin = spin_engine(&mut scenario);
    let other_attacker = bears(&mut scenario, P0);
    let target = bears(&mut scenario, P1);
    let mut runner = scenario.build();
    activate_at(&mut runner, spin, 0, target);
    assert_pair_barred_from_only(&runner, target, spin, other_attacker);

    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("no attack is legal");
    runner.advance_to_end_step();
    // Still in force in the end step.
    assert_pair_barred_from_only(&runner, target, spin, other_attacker);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert!(can_block_pair(runner.state(), target, spin));
}
