//! Prevention shield amounts. Announced X (issue #10495): "prevent the next X damage"
//! shields sized by the `{X}` announced at cast/activation time. Divided prevention
//! (CR 601.2d, Remedy): each shield is sized by the share announced for its target.
//! The Arc Lightning row checks the same shares in a save from an earlier version.
//!
//! Verbatim Oracle text under test (MTGJSON/Scryfall). Every card's exact text
//! is used; no paraphrases, no synthetic cards.
//!
//! The parser fix carries the announced X in `Effect::PreventDamage.amount_dynamic`
//! and `prevent_damage::resolve` materializes it through
//! `resolve_quantity_with_targets`, the `chosen_x`-aware resolver. The announced-X rows
//! drive the real cast/activation pipelines and then the real damage event
//! (`deal_damage::resolve`, exactly as `awe_strike_prevention.rs` does for the
//! producer side), and would fail with a fixed `Next(1)` shield.
//!
//! CR 107.3a + CR 107.3c + CR 107.3i + CR 107.3k + CR 608.2h + CR 615.1a + CR 615.3 + CR 615.7.

use engine::game::object_reads::Reader;
use std::io::Cursor;

use engine::database::CardDatabase;
use engine::game::effects::deal_damage;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, Effect, PreventionAmount, QuantityExpr, QuantityRef, ResolvedAbility,
    ShieldKind, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, DistributionUnit, GameState, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ALABASTER_POTION: &str = "Choose one —\n• Target player gains X life.\n• Prevent the next X damage that would be dealt to any target this turn.";
const ATALYA: &str = "{X}, {T}: Choose one —\n• Prevent the next X damage that would be dealt to target creature this turn. Spend only white mana on X.\n• You gain X life. Spend only white mana on X.";
const PANACEA: &str =
    "{X}{X}, {T}: Prevent the next X damage that would be dealt to any target this turn.";
const VENGEFUL_ARCHON: &str = "Flying\n{X}: Prevent the next X damage that would be dealt to you this turn. If damage is prevented this way, this creature deals that much damage to target player or planeswalker.";
const TEMPER: &str = "Prevent the next X damage that would be dealt to target creature this turn. For each 1 damage prevented this way, put a +1/+1 counter on that creature.";
const BATTLEFIELD_MEDIC: &str =
    "{T}: Prevent the next X damage that would be dealt to target creature this turn, where X is the number of Clerics on the battlefield.";
const SERRAS_HYMN: &str = "At the beginning of your upkeep, you may put a verse counter on this enchantment.\nSacrifice this enchantment: Prevent the next X damage that would be dealt this turn to any number of targets, divided as you choose, where X is the number of verse counters on this enchantment.";

const REMEDY: &str = "Prevent the next 5 damage that would be dealt this turn to any number of targets, divided as you choose.";
const EMBOLDEN: &str = "Prevent the next 4 damage that would be dealt this turn to any number of targets, divided as you choose.\nFlashback {1}{W} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const ANGEL_OF_SALVATION: &str = "Flash; convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nFlying\nWhen this creature enters, prevent the next 5 damage that would be dealt this turn to any number of targets, divided as you choose.";
const POLLEN_REMEDY: &str = "Kicker—Sacrifice a land. (You may sacrifice a land in addition to any other costs as you cast this spell.)\nPrevent the next 3 damage that would be dealt this turn to any number of targets, divided as you choose. If this spell was kicked, prevent the next 6 damage this way instead.";
const ARC_LIGHTNING: &str =
    "Arc Lightning deals 3 damage divided as you choose among one, two, or three targets.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const REDIRECT: &str = "You may choose new targets for target spell.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

const MURDER: &str = "Destroy target creature.";

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn damage_ability(source_id: ObjectId, target: TargetRef, amount: i32) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: amount },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        },
        vec![target],
        source_id,
        P1,
    )
}

/// Alabaster Potion's printed cost, `{X}{W}{W}`. `add_spell_to_hand_from_oracle`
/// attaches no cost, so without this the pending cast has no X component and
/// the announced X is never prompted.
fn alabaster_potion_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::X, ManaCostShard::White, ManaCostShard::White],
        generic: 0,
    }
}

fn variable_x() -> QuantityExpr {
    QuantityExpr::Ref {
        qty: QuantityRef::Variable {
            name: "X".to_string(),
        },
    }
}

/// Prevention shields currently installed in the floating registry. Player
/// targets and untargeted shields land there; object-hosted shields do not.
fn prevention_shields(runner: &GameRunner) -> Vec<PreventionAmount> {
    runner
        .state()
        .pending_damage_replacements
        .iter()
        .filter_map(|shield| match shield.shield_kind {
            ShieldKind::Prevention { amount } => Some(amount),
            _ => None,
        })
        .collect()
}

/// Prevention shields hosted on battlefield objects. A creature-targeted
/// shield is installed in the target's `replacement_definitions`
/// (`prevent_damage::host_on_targets`), not in `pending_damage_replacements`,
/// so `prevention_shields` alone cannot see it.
fn hosted_prevention_shields(runner: &GameRunner) -> Vec<PreventionAmount> {
    runner
        .state()
        .objects
        .keys()
        .flat_map(|&id| shields_on(runner, id))
        .collect()
}

fn shields_on(runner: &GameRunner, object: ObjectId) -> Vec<PreventionAmount> {
    runner.state().objects[&object]
        .replacement_definitions
        .iter_all()
        .filter_map(|replacement| match replacement.shield_kind {
            ShieldKind::Prevention { amount } => Some(amount),
            _ => None,
        })
        .collect()
}

fn free_instant(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn announce(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is legal");
}

fn announce_hymn(runner: &mut GameRunner, hymn: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: hymn,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Serra's Hymn can be activated");
}

fn sacrifice_when_asked(runner: &mut GameRunner, permanent: ObjectId) {
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![permanent],
            })
            .expect("the sacrifice pays the cost");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "nothing else is asked for, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&permanent].zone, Zone::Graveyard);
}

fn choose_targets(runner: &mut GameRunner, offered: usize, targets: &[TargetRef]) {
    let mut chosen = targets.iter().cloned();
    while let WaitingFor::TargetSelection { target_slots, .. }
    | WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    {
        assert_eq!(target_slots.len(), offered, "target slots offered");
        runner
            .act(GameAction::ChooseTarget {
                target: chosen.next(),
            })
            .expect("the target is legal");
    }
    assert_eq!(chosen.next(), None, "reach guard: every target is chosen");
}

fn assert_division_asked(runner: &GameRunner, division: &[(TargetRef, u32)]) {
    let WaitingFor::DistributeAmong {
        total,
        targets,
        unit,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the division must be asked for, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*unit, DistributionUnit::Prevention);
    assert_eq!(*total, division.iter().map(|(_, share)| share).sum::<u32>());
    let chosen: Vec<_> = division.iter().map(|(target, _)| target.clone()).collect();
    assert_eq!(*targets, chosen);
}

fn divide(runner: &mut GameRunner, offered: usize, division: &[(TargetRef, u32)]) {
    let targets: Vec<_> = division.iter().map(|(target, _)| target.clone()).collect();
    choose_targets(runner, offered, &targets);
    assert_division_asked(runner, division);
    runner
        .act(GameAction::DistributeAmong {
            distribution: division.to_vec(),
        })
        .expect("the division is legal");
}

/// `divide`, answered with the shares listed last target first.
fn divide_out_of_order(runner: &mut GameRunner, offered: usize, division: &[(TargetRef, u32)]) {
    let targets: Vec<_> = division.iter().map(|(target, _)| target.clone()).collect();
    choose_targets(runner, offered, &targets);
    assert_division_asked(runner, division);
    runner
        .act(GameAction::DistributeAmong {
            distribution: division.iter().rev().cloned().collect(),
        })
        .expect("the shares may be listed in any order");
}

fn save(state: &GameState) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the game serializes")
}

fn restore(save: serde_json::Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(save)
        .map_err(|error| error.to_string())?
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .map_err(|error| error.to_string())?
        .finalize_immediately()
        .map_err(|error| error.to_string())
}

fn deal(runner: &mut GameRunner, source: ObjectId, target: TargetRef, amount: i32) {
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(source, target, amount),
        &mut Vec::new(),
    )
    .expect("damage event resolves");
}

/// Clerics on the battlefield, read from live state. A reach guard for the
/// Battlefield Medic board before and after the mid-stack change, not the
/// expected shield (that is derived from the card's text).
fn clerics_on_battlefield(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|&&id| {
            state.objects[&id]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Cleric")
        })
        .count()
}

fn assert_priority(outcome: &engine::game::scenario::Outcome) {
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must return priority, got {:?}",
        outcome.final_waiting_for()
    );
}

/// R1: Alabaster Potion, X=3 — the shield survives two damage events (CR 615.7):
/// 2 prevented, then 1 prevented and 1 dealt, net P0 −1.
#[test]
fn alabaster_potion_x3_prevents_three_across_two_damage_events() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = mana(ManaType::Colorless, 3);
    pool.extend(mana(ManaType::White, 2));
    scenario.with_mana_pool(P0, pool);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Alabaster Potion", true, ALABASTER_POTION)
        .with_mana_cost(alabaster_potion_cost())
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(spell)
        .modes(&[1])
        .x(3)
        .target_player(P0)
        .resolve();
    assert_priority(&outcome);
    assert_eq!(
        prevention_shields(&runner),
        vec![PreventionAmount::Next(3)],
        "X=3 must install a Next(3) shield"
    );

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(spell, TargetRef::Player(P0), 2),
        &mut events,
    )
    .expect("first damage event resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 2, .. })),
        "first event must be fully prevented, got {events:?}"
    );
    assert_eq!(runner.life(P0), 20, "two prevented points leave P0 at 20");

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(spell, TargetRef::Player(P0), 2),
        &mut events,
    )
    .expect("second damage event resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 1, .. })),
        "only the last shield point prevents on the second event, got {events:?}"
    );
    assert_eq!(
        runner.life(P0),
        19,
        "the shield's remaining one point prevents one, the other is dealt"
    );
}

/// R2: Alabaster Potion, X=0 — a zero shield is installed and prevents nothing.
#[test]
fn alabaster_potion_x0_installs_zero_shield_and_prevents_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 2));
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Alabaster Potion", true, ALABASTER_POTION)
        .with_mana_cost(alabaster_potion_cost())
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(spell)
        .modes(&[1])
        .x(0)
        .target_player(P0)
        .resolve();
    assert_priority(&outcome);
    assert_eq!(
        prevention_shields(&runner),
        vec![PreventionAmount::Next(0)],
        "X=0 must install a Next(0) shield"
    );

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(spell, TargetRef::Player(P0), 2),
        &mut events,
    )
    .expect("damage event resolves");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { .. })),
        "a zero shield prevents nothing, got {events:?}"
    );
    assert_eq!(runner.life(P0), 18, "both points are dealt");
}

/// R3: Panacea's activated `{X}{X}` uses the single announced X (CR 107.3a).
#[test]
fn panacea_activated_x2_prevents_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 4));
    let panacea = scenario
        .add_artifact_from_oracle(P0, "Panacea", PANACEA)
        .id();

    let mut runner = scenario.build();
    let outcome = runner.activate(panacea, 0).x(2).target_player(P0).resolve();
    assert_priority(&outcome);
    assert_eq!(prevention_shields(&runner), vec![PreventionAmount::Next(2)]);

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(panacea, TargetRef::Player(P0), 2),
        &mut events,
    )
    .expect("damage event resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 2, .. })),
        "the announced X=2 must prevent both points, got {events:?}"
    );
    assert_eq!(runner.life(P0), 20);
}

/// R4: Vengeful Archon's activated `{X}` shields the activator. The rider's
/// separate "prevented this way" assignment is not asserted (separate seam).
#[test]
fn vengeful_archon_activated_x2_prevents_two_to_you() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 2));
    let archon = scenario
        .add_creature_from_oracle(P0, "Vengeful Archon", 7, 7, VENGEFUL_ARCHON)
        .id();

    let mut runner = scenario.build();
    let outcome = runner.activate(archon, 0).x(2).target_player(P1).resolve();
    assert_priority(&outcome);
    assert_eq!(
        prevention_shields(&runner),
        vec![PreventionAmount::Next(2)],
        "the \"to you\" shield must be installed on the activator"
    );

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(archon, TargetRef::Player(P0), 2),
        &mut events,
    )
    .expect("damage event resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 2, .. })),
        "X=2 must prevent both points to the activator, got {events:?}"
    );
    assert_eq!(runner.life(P0), 20);
}

/// R5: Atalya's modal activated `{X}` prevention mode shields the chosen
/// creature. The mode's pre-existing "Spend only white mana on X" sibling is
/// unimplemented and is deliberately not asserted.
#[test]
fn atalya_modal_activated_x2_prevents_two_on_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 2));
    let atalya = scenario
        .add_creature_from_oracle(P0, "Atalya, Samite Master", 2, 3, ATALYA)
        .id();
    let target = scenario.add_creature(P1, "Shielded", 2, 2).id();

    let mut runner = scenario.build();
    let outcome = runner
        .activate(atalya, 0)
        .modes(&[0])
        .x(2)
        .target_objects(&[target])
        .resolve();
    assert_priority(&outcome);
    // Reach guard for the life-mode sibling's hosted-shield absence assertion:
    // the prevention mode's shield is hosted on the chosen creature.
    assert_eq!(
        hosted_prevention_shields(&runner),
        vec![PreventionAmount::Next(2)],
        "the prevention mode hosts its X=2 shield on the chosen creature"
    );

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(atalya, TargetRef::Object(target), 2),
        &mut events,
    )
    .expect("damage event resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 2, .. })),
        "X=2 must prevent both points on the chosen creature, got {events:?}"
    );
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        0
    );
}

/// R5 sibling: Atalya's life mode installs no shield; the reach guard is the
/// life gain plus the absence of prevention.
#[test]
fn atalya_life_mode_installs_no_shield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 2));
    let atalya = scenario
        .add_creature_from_oracle(P0, "Atalya, Samite Master", 2, 3, ATALYA)
        .id();

    let mut runner = scenario.build();
    let outcome = runner.activate(atalya, 0).modes(&[1]).x(2).resolve();
    assert_priority(&outcome);
    assert_eq!(outcome.life_delta(P0), 2, "the life mode gains X life");
    assert!(
        prevention_shields(&runner).is_empty(),
        "the life mode must install no player-scoped prevention shield"
    );
    assert!(
        hosted_prevention_shields(&runner).is_empty(),
        "the life mode must install no prevention shield on any object"
    );
}

/// R6: a trailing "where X is the number of Clerics" binder DEFINES X and must
/// override the announced-word placeholder (CR 107.3c).
#[test]
fn battlefield_medic_where_x_binder_overrides_the_word_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let medic = scenario
        .add_creature_from_oracle(P0, "Battlefield Medic", 1, 1, BATTLEFIELD_MEDIC)
        .with_subtypes(vec!["Human", "Cleric"])
        .id();
    let target = scenario.add_creature(P1, "Shielded", 2, 2).id();
    // CR 107.3c: the binder counts the Clerics on the battlefield at
    // resolution. `with_subtypes` writes both the live and the base card
    // types, so the activation's layer flush keeps the subtype. The board is
    // the printed Human Cleric Medic itself (it counts itself), two Clerics
    // under P1, and the non-Cleric 2/2 target: X = 3, while a binder that
    // counted every creature would read 4.
    for name in ["Cleric One", "Cleric Two"] {
        scenario
            .add_creature(P1, name, 1, 1)
            .with_subtypes(vec!["Cleric"])
            .id();
    }

    let mut runner = scenario.build();
    let outcome = runner
        .activate(medic, 0)
        .target_objects(&[target])
        .resolve();
    assert_priority(&outcome);

    // 4 damage against the X = 3 shield: 3 prevented, 1 marked.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(medic, TargetRef::Object(target), 4),
        &mut events,
    )
    .expect("damage event resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 3, .. })),
        "the Cleric-count binder must yield a 3-point shield (the Medic and two other Clerics), got {events:?}"
    );
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        1,
        "4 damage minus the 3-point shield leaves 1 marked on the target"
    );
}

/// R11: the where-X count changes while the Medic's ability is on the stack.
/// CR 107.3c: an X defined by the ability's text "may change while that spell
/// or ability is on the stack"; CR 608.2h: information from the game is
/// "determined only once, when the effect is applied". Murder destroys one of
/// the three Clerics in response (CR 701.8a), so the shield is 2 — a count
/// fixed at activation would install 3.
#[test]
fn battlefield_medic_where_x_count_is_read_at_resolution_not_activation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Murder's printed {1}{B}{B}.
    let mut pool = mana(ManaType::Colorless, 1);
    pool.extend(mana(ManaType::Black, 2));
    scenario.with_mana_pool(P0, pool);
    let medic = scenario
        .add_creature_from_oracle(P0, "Battlefield Medic", 1, 1, BATTLEFIELD_MEDIC)
        .with_subtypes(vec!["Human", "Cleric"])
        .id();
    let target = scenario.add_creature(P1, "Shielded", 2, 2).id();
    let doomed = scenario
        .add_creature(P1, "Cleric One", 1, 1)
        .with_subtypes(vec!["Cleric"])
        .id();
    scenario
        .add_creature(P1, "Cleric Two", 1, 1)
        .with_subtypes(vec!["Cleric"])
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 1,
        })
        .id();

    let mut runner = scenario.build();
    assert_eq!(
        clerics_on_battlefield(&runner),
        3,
        "reach: the Medic and two other Clerics are on the battlefield at activation"
    );

    // CR 602.2b: activate through the public action path. `activate(..)`
    // drives straight through resolution, so it cannot open the response window.
    runner
        .act(GameAction::ActivateAbility {
            source_id: medic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Battlefield Medic's ability activates");
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P0, "the activator chooses the target");
            assert!(
                target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(target)),
                "the non-Cleric 2/2 is a legal target"
            );
        }
        other => panic!("the Medic's ability must ask for its creature target, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the 2/2 is a legal target");

    // CR 117.3c: the activator receives priority with the ability on the stack.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the activator holds priority over the ability, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .collect::<Vec<_>>(),
        vec![medic],
        "reach: the Medic's ability is the only object on the stack"
    );
    let mut installed = prevention_shields(&runner);
    installed.extend(hosted_prevention_shields(&runner));
    assert!(
        installed.is_empty(),
        "no shield exists before the ability resolves"
    );

    // In response, Murder destroys one Cleric. CR 405.5: the top object
    // resolves first, leaving the Medic's ability on the stack.
    runner.cast(murder).target_object(doomed).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Murder waits above the Medic's ability"
    );
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == murder),
        "reach: Murder is on the stack"
    );
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&doomed].zone,
        Zone::Graveyard,
        "reach: Murder destroyed the Cleric"
    );
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .collect::<Vec<_>>(),
        vec![medic],
        "reach: the Medic's ability is still waiting on the stack"
    );
    assert_eq!(
        clerics_on_battlefield(&runner),
        2,
        "reach: two Clerics remain when the ability resolves"
    );
    let mut installed = prevention_shields(&runner);
    installed.extend(hosted_prevention_shields(&runner));
    assert!(
        installed.is_empty(),
        "still no shield before the ability resolves"
    );

    runner.resolve_top();
    assert!(
        runner.state().stack.is_empty(),
        "the Medic's ability resolved"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must return priority, got {:?}",
        runner.state().waiting_for
    );
    let mut installed = prevention_shields(&runner);
    installed.extend(hosted_prevention_shields(&runner));
    assert_eq!(
        installed,
        vec![PreventionAmount::Next(2)],
        "X is the two Clerics left when the effect is applied, not the three at activation"
    );

    // 3 damage against the 2-point shield: 2 prevented, 1 marked (CR 615.7).
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(medic, TargetRef::Object(target), 3),
        &mut events,
    )
    .expect("damage event resolves");
    let prevented: u32 = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamagePrevented { amount, .. } => Some(*amount),
            _ => None,
        })
        .sum();
    assert_eq!(
        prevented, 2,
        "the 2-point shield prevents two, got {events:?}"
    );
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        1,
        "3 damage minus the 2-point shield leaves 1 marked on the target"
    );
}

fn walk_prevention_dynamic(ability: &AbilityDefinition, out: &mut Vec<Option<QuantityExpr>>) {
    if let Effect::PreventDamage { amount_dynamic, .. } = &*ability.effect {
        out.push(amount_dynamic.clone());
    }
    if let Some(sub) = &ability.sub_ability {
        walk_prevention_dynamic(sub, out);
    }
    for mode in &ability.mode_abilities {
        walk_prevention_dynamic(mode, out);
    }
}

fn face_prevention_dynamics(face: &CardFace) -> Vec<Option<QuantityExpr>> {
    let mut out = Vec::new();
    for ability in &face.abilities {
        walk_prevention_dynamic(ability, &mut out);
    }
    out
}

fn temper_face() -> CardFace {
    let parsed = parse_oracle_text(TEMPER, "Temper", &[], &["Instant".to_string()], &[]);
    CardFace {
        name: "Temper".to_string(),
        mana_cost: ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::X, ManaCostShard::White],
        },
        card_type: CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Instant],
            subtypes: vec![],
        },
        oracle_text: Some(TEMPER.to_string()),
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        ..Default::default()
    }
}

/// R7: the dynamic amount survives BOTH native export loaders, and the
/// round-tripped card's shield is still sized by the announced X.
#[test]
fn temper_export_round_trip_through_both_native_loaders_prevents_two() {
    let export = serde_json::json!({ "temper": temper_face() });
    let json = serde_json::to_vec(&export).expect("Temper face serializes");

    let reader_db = CardDatabase::from_export_reader(Cursor::new(json.clone()))
        .expect("from_export_reader accepts the synthetic export");
    let path =
        std::env::temp_dir().join(format!("phase-temper-export-{}.json", std::process::id()));
    std::fs::write(&path, &json).expect("temp export writes");
    let file_db = CardDatabase::from_export(&path).expect("from_export accepts the same export");
    let _ = std::fs::remove_file(&path);

    for (label, db) in [
        ("from_export_reader", &reader_db),
        ("from_export", &file_db),
    ] {
        let face = db
            .get_face_by_name("Temper")
            .unwrap_or_else(|| panic!("{label}: Temper must be loaded"));
        assert_eq!(
            face_prevention_dynamics(face),
            vec![Some(variable_x())],
            "{label}: the announced X must survive the loader"
        );
    }

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = mana(ManaType::Colorless, 3);
    pool.extend(mana(ManaType::White, 1));
    scenario.with_mana_pool(P0, pool);
    let target = scenario.add_creature(P1, "Shielded", 2, 2).id();
    let spell = scenario.add_real_card(P0, "Temper", Zone::Hand, &reader_db);

    let mut runner = scenario.build();
    let outcome = runner.cast(spell).x(2).target_objects(&[target]).resolve();
    assert_priority(&outcome);

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(spell, TargetRef::Object(target), 2),
        &mut events,
    )
    .expect("damage event resolves");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 2, .. })),
        "the round-tripped X=2 shield must prevent both points, got {events:?}"
    );
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        0
    );
}

/// R8: X is bound per cast, not globally — two casts with different X each keep
/// their own shield (CR 107.3a + CR 107.3i).
#[test]
fn announced_x_is_bound_per_cast_not_globally() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = mana(ManaType::Colorless, 4);
    pool.extend(mana(ManaType::White, 4));
    scenario.with_mana_pool(P0, pool);
    let first = scenario
        .add_spell_to_hand_from_oracle(P0, "Alabaster Potion", true, ALABASTER_POTION)
        .with_mana_cost(alabaster_potion_cost())
        .id();
    let second = scenario
        .add_spell_to_hand_from_oracle(P0, "Alabaster Potion", true, ALABASTER_POTION)
        .with_mana_cost(alabaster_potion_cost())
        .id();

    let mut runner = scenario.build();
    runner
        .cast(first)
        .modes(&[1])
        .x(1)
        .target_player(P0)
        .resolve();
    runner
        .cast(second)
        .modes(&[1])
        .x(3)
        .target_player(P1)
        .resolve();

    let mut shields = prevention_shields(&runner);
    shields.sort_by_key(|amount| match amount {
        PreventionAmount::Next(n) => *n,
        _ => u32::MAX,
    });
    assert_eq!(
        shields,
        vec![PreventionAmount::Next(1), PreventionAmount::Next(3)],
        "both casts must keep their own announced X"
    );

    // P0's 1-point shield: 2 damage → 1 prevented, 1 dealt.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(first, TargetRef::Player(P0), 2),
        &mut events,
    )
    .expect("P0 damage resolves");
    assert!(events
        .iter()
        .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 1, .. })));
    assert_eq!(runner.life(P0), 19);

    // P1's 3-point shield: 2 damage → fully prevented.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(second, TargetRef::Player(P1), 2),
        &mut events,
    )
    .expect("P1 damage resolves");
    assert!(events
        .iter()
        .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 2, .. })));
    assert_eq!(runner.life(P1), 20);
}

/// R9: each activation announces its own X (CR 107.3k): Panacea X=2 then X=0.
#[test]
fn panacea_reannounces_x_independently_per_activation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 4));
    let panacea = scenario
        .add_artifact_from_oracle(P0, "Panacea", PANACEA)
        .id();

    let mut runner = scenario.build();
    runner.activate(panacea, 0).x(2).target_player(P0).resolve();
    runner
        .state_mut()
        .objects
        .get_mut(&panacea)
        .expect("Panacea exists")
        .tapped = false;
    runner.activate(panacea, 0).x(0).target_player(P1).resolve();

    let mut shields = prevention_shields(&runner);
    shields.sort_by_key(|amount| match amount {
        PreventionAmount::Next(n) => *n,
        _ => u32::MAX,
    });
    assert_eq!(
        shields,
        vec![PreventionAmount::Next(0), PreventionAmount::Next(2)],
        "each activation must keep its own announced X"
    );

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(panacea, TargetRef::Player(P0), 2),
        &mut events,
    )
    .expect("P0 damage resolves");
    assert!(events
        .iter()
        .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 2, .. })));
    assert_eq!(runner.life(P0), 20);

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(panacea, TargetRef::Player(P1), 2),
        &mut events,
    )
    .expect("P1 damage resolves");
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::DamagePrevented { .. })));
    assert_eq!(runner.life(P1), 18, "the X=0 activation prevents nothing");
}

/// R10: Serra's Hymn counts its verse counters and divides X while the ability is
/// announced, before it is sacrificed as a cost (CR 107.3c + CR 601.2d + CR 602.2b).
#[test]
fn serras_hymn_counts_and_divides_x_at_announcement() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hymn = scenario
        .add_enchantment_from_oracle(P0, "Serra's Hymn", SERRAS_HYMN)
        .id();
    scenario.with_counter(hymn, CounterType::Generic("verse".to_string()), 3);
    let target = scenario.add_creature(P0, "Shielded", 2, 2).id();

    let mut runner = scenario.build();
    // Reach guards: the Hymn starts on the battlefield holding 3 verse counters.
    assert_eq!(runner.state().objects[&hymn].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&hymn]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("verse".to_string()))
            .copied()
            .unwrap_or(0),
        3,
        "the Hymn must carry 3 verse counters before it is sacrificed"
    );

    let division = [(TargetRef::Object(target), 3)];
    announce_hymn(&mut runner, hymn);
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(target)],
        })
        .expect("the target is legal");
    assert_division_asked(&runner, &division);
    assert_eq!(runner.state().objects[&hymn].zone, Zone::Battlefield);
    runner
        .act(GameAction::DistributeAmong {
            distribution: division.to_vec(),
        })
        .expect("the division is legal");
    sacrifice_when_asked(&mut runner, hymn);
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must return priority, got {:?}",
        runner.state().waiting_for
    );
    // Reach guard: the sacrifice cost moved the source out of play.
    assert_eq!(runner.state().objects[&hymn].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&hymn]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("verse".to_string()))
            .copied()
            .unwrap_or(0),
        0,
        "the graveyard object carries no counters"
    );

    let mut installed = prevention_shields(&runner);
    installed.extend(hosted_prevention_shields(&runner));
    assert_eq!(
        installed,
        vec![PreventionAmount::Next(3)],
        "X is the 3 verse counters counted at announcement"
    );

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(hymn, TargetRef::Object(target), 5),
        &mut events,
    )
    .expect("damage event resolves");
    let prevented: u32 = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamagePrevented { amount, .. } => Some(*amount),
            _ => None,
        })
        .sum();
    assert_eq!(
        prevented, 3,
        "all three shield points prevent, got {events:?}"
    );
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        2,
        "the remaining two of five damage is dealt"
    );
}

#[test]
fn remedy_divides_among_a_creature_a_player_a_planeswalker_and_a_battle() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shielded = scenario.add_creature(P0, "Shielded", 2, 4).id();
    let unchosen = scenario.add_creature(P0, "Unchosen", 2, 4).id();
    let chandra = scenario.add_real_card(P0, "Chandra Nalaar", Zone::Battlefield, db);
    let invasion = scenario.add_real_card(P0, "Invasion of Zendikar", Zone::Battlefield, db);
    let remedy = free_instant(&mut scenario, "Remedy", REMEDY);
    let mut runner = scenario.build();
    let targets = [
        TargetRef::Object(shielded),
        TargetRef::Player(P0),
        TargetRef::Object(chandra),
        TargetRef::Object(invasion),
    ];
    let shares = |amounts: [u32; 4]| targets.iter().cloned().zip(amounts).collect::<Vec<_>>();
    let counters = |runner: &GameRunner, id: ObjectId, kind: CounterType| {
        runner.state().objects[&id]
            .counters(Reader::Outside)
            .get(&kind)
            .copied()
            .unwrap_or(0)
    };
    let loyalty = counters(&runner, chandra, CounterType::Loyalty);
    let defense = counters(&runner, invasion, CounterType::Defense);

    announce(&mut runner, remedy);
    choose_targets(&mut runner, 5, &targets);
    let division = shares([2, 1, 1, 1]);
    assert_division_asked(&runner, &division);
    for illegal in [[1, 1, 1, 1], [3, 2, 0, 0]] {
        assert!(
            runner
                .act(GameAction::DistributeAmong {
                    distribution: shares(illegal),
                })
                .is_err(),
            "{illegal:?} is no division of 5 among four targets"
        );
        assert_division_asked(&runner, &division);
    }
    runner
        .act(GameAction::DistributeAmong {
            distribution: division,
        })
        .expect("the division is legal");
    runner.advance_until_stack_empty();

    for target in targets.into_iter().chain([TargetRef::Object(unchosen)]) {
        deal(&mut runner, remedy, target, 3);
    }
    let marked = |id: ObjectId| runner.state().objects[&id].damage_marked(Reader::Outside);
    assert_eq!(marked(shielded), 1, "a share of 2 prevents 2 of 3");
    assert_eq!(marked(unchosen), 3, "no shield for an unchosen creature");
    assert_eq!(runner.life(P0), 18);
    assert_eq!(
        counters(&runner, chandra, CounterType::Loyalty),
        loyalty - 2
    );
    assert_eq!(
        counters(&runner, invasion, CounterType::Defense),
        defense - 2
    );
}

#[test]
fn flashed_back_embolden_loses_the_share_of_an_illegal_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 2));
    let kept = scenario.add_creature(P0, "Kept", 2, 2).id();
    let gone = scenario.add_creature(P0, "Returned", 2, 2).id();
    let embolden = scenario
        .add_spell_to_graveyard(P0, "Embolden", true)
        .from_oracle_text(EMBOLDEN)
        .id();
    let unsummon = free_instant(&mut scenario, "Unsummon", UNSUMMON);
    let mut runner = scenario.build();

    announce(&mut runner, embolden);
    let division = [(TargetRef::Object(kept), 2), (TargetRef::Object(gone), 2)];
    divide(&mut runner, 4, &division);
    assert_eq!(runner.stack_names(), ["Embolden"]);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    runner.cast(unsummon).target_object(gone).commit();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&gone].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&embolden].zone, Zone::Exile);
    assert_eq!(prevention_shields(&runner), []);
    assert_eq!(
        hosted_prevention_shields(&runner),
        [PreventionAmount::Next(2)]
    );
    assert_eq!(shields_on(&runner, kept), [PreventionAmount::Next(2)]);

    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(shields_on(&runner, kept), [], "\"this turn\" is over");
}

/// CR 400.7 + CR 608.2b: a creature that left and came back is a new object. Chosen again
/// for another share, it gets that share and not the one lost with the old object, and
/// changing that target again moves only that share (CR 115.7f). That holds whether the
/// answer lists the shares in target order or not (CR 601.2d), and a save made while the
/// creature holds both shares keeps them apart.
#[test]
fn a_returned_creature_gets_only_the_remedy_share_it_is_chosen_for_again() {
    let once = [&[3][..], &[], &[]];
    let twice = [&[][..], &[], &[3]];
    type Divide = fn(&mut GameRunner, usize, &[(TargetRef, u32)]);
    for (answer, retargets, saved, expected) in [divide as Divide, divide_out_of_order]
        .into_iter()
        .flat_map(|answer| {
            [
                (answer, 1, false, once),
                (answer, 1, true, once),
                (answer, 2, false, twice),
                (answer, 2, true, twice),
            ]
        })
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = [(); 3].map(|()| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id());
        let remedy = free_instant(&mut scenario, "Remedy", REMEDY);
        let cloudshift = free_instant(&mut scenario, "Cloudshift", CLOUDSHIFT);
        let redirects = [(); 2].map(|()| free_instant(&mut scenario, "Redirect", REDIRECT));
        let mut runner = scenario.build();

        announce(&mut runner, remedy);
        answer(&mut runner, 5, &shares_of(&bears, &[2, 3]));
        runner.cast(cloudshift).target_object(bears[0]).commit();
        runner.resolve_top();
        assert_eq!(
            runner.state().objects[&bears[0]].zone,
            Zone::Battlefield,
            "reach guard: the first target left and came back"
        );
        for (redirect, new_target) in redirects
            .into_iter()
            .zip([bears[0], bears[2]])
            .take(retargets)
        {
            runner.cast(redirect).target_object(remedy).commit();
            runner.resolve_top();
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("Redirect is optional");
            runner
                .act(GameAction::RetargetSpell {
                    new_targets: vec![None, Some(TargetRef::Object(new_target))],
                })
                .expect("the new target is legal");
            if saved && new_target == bears[0] {
                let save = save(runner.state());
                runner = GameRunner::from_state(restore(save).expect("the save restores"));
            }
        }
        runner.advance_until_stack_empty();
        assert_shields(&runner, &bears, &expected);
    }
}

/// CR 400.7 + CR 601.2d: v0.153.0 saved an announced division as the player listed it.
/// Each share is dealt to the target it names. Once a creature that left and came back is
/// chosen for a second share, nothing says which share is lost, so that save is refused.
#[test]
fn a_v0_153_0_arc_lightning_deals_each_named_share_or_is_refused() {
    for returned in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let walls = [(); 2].map(|()| scenario.add_creature(P0, "Wall of Stone", 0, 8).id());
        let arc_lightning = scenario
            .add_spell_to_hand_from_oracle(P0, "Arc Lightning", false, ARC_LIGHTNING)
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let cloudshift = free_instant(&mut scenario, "Cloudshift", CLOUDSHIFT);
        let redirect = free_instant(&mut scenario, "Redirect", REDIRECT);
        let mut runner = scenario.build();

        announce(&mut runner, arc_lightning);
        let mut listed = shares_of(&walls, &[1, 2]);
        choose_targets(&mut runner, 3, &walls.map(TargetRef::Object));
        listed.reverse();
        runner
            .act(GameAction::DistributeAmong {
                distribution: listed.clone(),
            })
            .expect("the division is legal");
        if returned {
            runner.cast(cloudshift).target_object(walls[0]).commit();
            runner.resolve_top();
            runner.cast(redirect).target_object(arc_lightning).commit();
            runner.resolve_top();
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("Redirect is optional");
            runner
                .act(GameAction::RetargetSpell {
                    new_targets: vec![None, Some(TargetRef::Object(walls[0]))],
                })
                .expect("the new target is legal");
            // That release gave the moved share its new target's name in place.
            listed[0].0 = TargetRef::Object(walls[0]);
        }
        assert_eq!(runner.stack_names(), ["Arc Lightning"]);

        let mut old = save(runner.state());
        let ability = old["state"]["stack"][0]["kind"]["data"]["ability"]
            .as_object_mut()
            .expect("the spell is on the stack");
        assert!(ability["target_pins"][0].is_object());
        ability
            .remove("distribution_order")
            .expect("this version records the order");
        let listed = serde_json::to_value(listed).expect("the shares serialize");
        ability.insert("distribution".to_string(), listed);

        if returned {
            let error = restore(old).expect_err("nothing says which share is lost");
            assert!(
                error.contains("RESTORE_INCOMPATIBLE_DIVIDED_SHARES"),
                "{error}"
            );
        } else {
            let mut runner = GameRunner::from_state(restore(old).expect("the save restores"));
            runner.advance_until_stack_empty();
            let marked = walls.map(|id| runner.state().objects[&id].damage_marked(Reader::Outside));
            assert_eq!(marked, [1, 2]);
        }
    }
}

#[test]
fn angel_of_salvation_divides_as_its_trigger_is_put_on_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shielded = scenario.add_creature(P0, "Shielded", 2, 2).id();
    scenario.add_creature(P1, "Unchosen", 2, 2);
    let angel = scenario
        .add_creature_to_hand_from_oracle(P0, "Angel of Salvation", 5, 5, ANGEL_OF_SALVATION)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    announce(&mut runner, angel);
    runner.advance_to_priority_window();
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&angel].zone,
        Zone::Battlefield,
        "waiting for {:?}",
        runner.state().waiting_for
    );
    let division = [(TargetRef::Object(shielded), 2), (TargetRef::Player(P1), 3)];
    divide(&mut runner, 5, &division);
    runner.advance_until_stack_empty();
    assert_eq!(
        hosted_prevention_shields(&runner),
        [PreventionAmount::Next(2)]
    );
    assert_eq!(shields_on(&runner, shielded), [PreventionAmount::Next(2)]);
    assert_eq!(prevention_shields(&runner), [PreventionAmount::Next(3)]);
    deal(&mut runner, angel, TargetRef::Player(P1), 4);
    assert_eq!(runner.life(P1), 19, "the 3-point shield protects P1");
}

#[test]
fn serras_hymn_without_counters_has_no_targets_and_no_shield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hymn = scenario
        .add_enchantment_from_oracle(P0, "Serra's Hymn", SERRAS_HYMN)
        .id();
    scenario.add_creature(P0, "Unchosen", 2, 2);
    let mut runner = scenario.build();

    announce_hymn(&mut runner, hymn);
    sacrifice_when_asked(&mut runner, hymn);
    assert_eq!(runner.state().stack.len(), 1, "the ability is activated");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty(), "the ability resolved");
    assert_eq!(prevention_shields(&runner), []);
    assert_eq!(hosted_prevention_shields(&runner), []);
}

fn pollen_remedy_board() -> (GameRunner, ObjectId, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_basic_land(P0, ManaColor::White);
    let creatures = (0..4)
        .map(|_| scenario.add_creature(P0, "Shielded", 2, 2).id())
        .collect();
    let pollen = free_instant(&mut scenario, "Pollen Remedy", POLLEN_REMEDY);
    let twincast = free_instant(&mut scenario, "Twincast", TWINCAST);
    (scenario.build(), pollen, twincast, land, creatures)
}

fn announce_pollen_remedy(runner: &mut GameRunner, pollen: ObjectId, kicked: bool) {
    announce(runner, pollen);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the kicker is declared before targets, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost {
            index: usize::from(!kicked),
        })
        .expect("the kicker choice is legal");
}

fn shares_of(creatures: &[ObjectId], amounts: &[u32]) -> Vec<(TargetRef, u32)> {
    creatures
        .iter()
        .map(|&id| TargetRef::Object(id))
        .zip(amounts.iter().copied())
        .collect()
}

fn assert_shields(runner: &GameRunner, creatures: &[ObjectId], expected: &[&[u32]]) {
    for (&id, amounts) in creatures.iter().zip(expected) {
        let amounts: Vec<_> = amounts
            .iter()
            .map(|&amount| PreventionAmount::Next(amount))
            .collect();
        assert_eq!(shields_on(runner, id), amounts);
    }
    assert_eq!(prevention_shields(runner), []);
}

#[test]
fn unkicked_pollen_remedy_divides_three() {
    let (mut runner, pollen, _, land, creatures) = pollen_remedy_board();
    announce_pollen_remedy(&mut runner, pollen, false);
    divide(&mut runner, 3, &shares_of(&creatures, &[1, 2]));
    assert_eq!(runner.stack_names(), ["Pollen Remedy"]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
    assert_shields(&runner, &creatures, &[&[1], &[2], &[], &[]]);
}

#[test]
fn kicked_pollen_remedy_divides_six_once() {
    let (mut runner, pollen, _, land, creatures) = pollen_remedy_board();
    announce_pollen_remedy(&mut runner, pollen, true);
    let division = shares_of(&creatures, &[1, 1, 1, 3]);
    let targets: Vec<_> = division.iter().map(|(target, _)| target.clone()).collect();
    choose_targets(&mut runner, 6, &targets);
    assert_division_asked(&runner, &division);
    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Battlefield,
        "costs are paid after the division"
    );
    runner
        .act(GameAction::DistributeAmong {
            distribution: division,
        })
        .expect("the division is legal");
    sacrifice_when_asked(&mut runner, land);
    assert_eq!(runner.stack_names(), ["Pollen Remedy"]);
    runner.advance_until_stack_empty();
    assert_shields(&runner, &creatures, &[&[1], &[1], &[1], &[3]]);
}

#[test]
fn copied_pollen_remedy_stays_kicked_and_moves_a_share_with_its_target() {
    let (mut runner, pollen, twincast, land, creatures) = pollen_remedy_board();
    announce_pollen_remedy(&mut runner, pollen, true);
    divide(&mut runner, 6, &shares_of(&creatures, &[2, 4]));
    sacrifice_when_asked(&mut runner, land);
    runner.cast(twincast).target_object(pollen).commit();
    runner.resolve_top();

    let moved = TargetRef::Object(creatures[1]);
    let mut retargeted = false;
    while let WaitingFor::CopyRetarget {
        target_slots,
        current_slot,
        ..
    } = &runner.state().waiting_for
    {
        let target = (target_slots[*current_slot].current.as_ref() == Some(&moved))
            .then_some(TargetRef::Object(creatures[2]));
        retargeted |= target.is_some();
        runner
            .act(GameAction::ChooseTarget { target })
            .expect("the copy's target choice is legal");
    }
    assert!(retargeted, "reach guard: the copy's 4-share target changed");

    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_shields(&runner, &creatures, &[&[2], &[], &[4], &[]]);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert_shields(&runner, &creatures, &[&[2, 2], &[4], &[4], &[]]);
}
