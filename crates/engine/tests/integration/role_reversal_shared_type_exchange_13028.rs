//! Issue #13028: Uniform paired-subject `ExchangeControl` declarations carrying
//! reference-free `FilterProp::SharesQuality` enforce shared type across
//! announcement, slot pruning, CR 603.3d trigger removal, retargeting, and
//! resolution (including exit LKI and CR 716.3d Adventure exile vs graveyard).
//!
//! Cards covered (verbatim Oracle text from `data/mtgjson/AtomicCards.json`):
//! - Role Reversal
//! - Shifting Loyalties
//! - The Trickster-God's Heist (chapter II)
//! - Bilbo, Luckwearer // Burglar's Plot
//! - Cliffside Market (chaos trigger)

use std::collections::BTreeSet;

use engine::ai_support::legal_actions;
use engine::game::game_object::BackFaceData;
use engine::game::layers::evaluate_layers;
use engine::game::planechase::PlanarDieFace;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::trigger_index::reindex_object_triggers;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const ROLE_REVERSAL: &str =
    "Exchange control of two target permanents that share a permanent type.";
const SHIFTING_LOYALTIES: &str = "Exchange control of two target permanents that share a card type. (Artifact, creature, enchantment, land, and planeswalker are card types.)";
const TRICKSTER_GODS_HEIST: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — You may exchange control of two target creatures.\nII — You may exchange control of two target nonbasic, noncreature permanents that share a card type.\nIII — Target player loses 3 life and you gain 3 life.";
const BILBO_LUCKWEARER: &str = "Bilbo can't be blocked.\nWhenever Bilbo deals combat damage to a player, draw a card, then discard a card.";
const BURGLARS_PLOT: &str = "Exchange control of two target nonland permanents that share a card type. (Then exile this card. You may cast the creature later from exile.)";

fn add_mana(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .expect("player exists")
        .mana_pool;
    for &color in mana {
        pool.add(ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn build(scenario: GameScenario, mana: &[ManaType]) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    add_mana(&mut runner, P0, mana);
    runner
}

fn add_role_reversal(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Role Reversal", false, ROLE_REVERSAL)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue, ManaCostShard::Red],
        })
        .id()
}

fn add_shifting_loyalties(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Shifting Loyalties", false, SHIFTING_LOYALTIES)
        .with_mana_cost(ManaCost::Cost {
            generic: 5,
            shards: vec![ManaCostShard::Blue],
        })
        .id()
}

fn burglars_plot_back_face() -> BackFaceData {
    let parsed = parse_oracle_text(
        BURGLARS_PLOT,
        "Burglar's Plot",
        &[],
        &["Sorcery".to_string()],
        &["Adventure".to_string()],
    );
    assert!(
        parsed
            .abilities
            .iter()
            .any(|ability| matches!(&*ability.effect, Effect::ExchangeControl { .. })),
        "reach guard: Burglar's Plot must parse to ExchangeControl, got {:?}",
        parsed.abilities
    );
    BackFaceData {
        name: "Burglar's Plot".to_string(),
        card_types: CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Sorcery],
            subtypes: vec!["Adventure".to_string()],
        },
        mana_cost: ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Blue],
        },
        abilities: parsed.abilities,
        color: vec![ManaColor::Blue],
        layout_kind: Some(LayoutKind::Adventure),
        ..BackFaceData::default()
    }
}

fn add_bilbo_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Bilbo, Luckwearer", 1, 1)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .as_legendary()
        .with_subtypes(vec!["Halfling", "Rogue"])
        .from_oracle_text(BILBO_LUCKWEARER)
        .id()
}

fn attach_burglars_plot(runner: &mut GameRunner, bilbo: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&bilbo)
        .expect("Bilbo object exists")
        .back_face = Some(burglars_plot_back_face());
}

fn cast_listed(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should enter target selection");
}

fn cast_burglars_plot(runner: &mut GameRunner, bilbo: ObjectId) {
    let card_id = runner.state().objects[&bilbo].card_id;
    let res = runner
        .act(GameAction::CastSpell {
            object_id: bilbo,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Bilbo should open Adventure choice");
    assert!(
        matches!(
            res.waiting_for,
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::Adventure { .. },
            }
        ),
        "expected Adventure cast offer, got {:?}",
        res.waiting_for
    );
    runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choosing Adventure face Burglar's Plot should enter target selection");
}

fn choose(runner: &mut GameRunner, target: ObjectId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("target choice should succeed");
}

fn assert_offers(runner: &GameRunner, index: usize, expected: &[ObjectId], is_trigger: bool) {
    let (player, progress) = match (&runner.state().waiting_for, is_trigger) {
        (
            WaitingFor::TargetSelection {
                player, selection, ..
            },
            false,
        )
        | (
            WaitingFor::TriggerTargetSelection {
                player, selection, ..
            },
            true,
        ) => (*player, selection),
        (other, _) => panic!(
            "expected {} target prompt, got {other:?}",
            if is_trigger { "trigger" } else { "spell" }
        ),
    };
    assert_eq!(player, P0);
    assert_eq!(progress.current_slot, index);
    let expected: BTreeSet<TargetRef> = expected.iter().copied().map(TargetRef::Object).collect();
    let actual: BTreeSet<TargetRef> = progress.current_legal_targets.iter().cloned().collect();
    assert_eq!(actual, expected);
}

fn resolve_stack_collecting_events(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => {
                let res = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should advance resolution");
                events.extend(res.events);
            }
            other => panic!("unexpected waiting state while resolving stack: {other:?}"),
        }
    }
    panic!("stack did not empty: {:?}", runner.state().waiting_for);
}

fn resolve_top_entry_collecting_events(runner: &mut GameRunner) -> Vec<GameEvent> {
    let target_len = runner.state().stack.len().saturating_sub(1);
    let mut events = Vec::new();
    for _ in 0..16 {
        if runner.state().stack.len() == target_len
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return events;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                let res = runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should resolve top stack entry");
                events.extend(res.events);
            }
            other => panic!("unexpected waiting state while resolving top entry: {other:?}"),
        }
    }
    panic!(
        "top stack entry did not resolve: stack len {}, waiting {:?}",
        runner.state().stack.len(),
        runner.state().waiting_for
    );
}

fn pass_priority_until_optional_choice(runner: &mut GameRunner) {
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should advance to OptionalEffectChoice");
            }
            other => panic!("unexpected waiting state before OptionalEffectChoice: {other:?}"),
        }
    }
    panic!(
        "OptionalEffectChoice was not reached: {:?}",
        runner.state().waiting_for
    );
}

fn controller_changed_count(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::ControllerChanged { .. }))
        .count()
}

fn controller_of(runner: &GameRunner, id: ObjectId) -> PlayerId {
    runner.state().objects[&id].controller
}

fn core_types_of(runner: &GameRunner, id: ObjectId) -> BTreeSet<CoreType> {
    runner.state().objects[&id]
        .card_types
        .core_types
        .iter()
        .copied()
        .collect()
}

fn lore_counters(runner: &GameRunner, saga: ObjectId) -> u32 {
    runner.state().objects[&saga]
        .counters(engine::game::object_reads::Reader::Outside)
        .get(&CounterType::Lore)
        .copied()
        .unwrap_or(0)
}

/// VM-1 (CR 110.4 + CR 601.2c + CR 115.3): Role Reversal rejects pairs sharing
/// only a supertype (legendary creature + legendary planeswalker) and is
/// uncastable when no distinct pair shares a permanent type. Adding a second
/// creature makes it castable, hiding the planeswalker on slot 0.
#[test]
fn vm1_role_reversal_rejects_supertype_only_pair_and_prunes_slot_zero() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_role_reversal(&mut scenario);
    let leg_creature = scenario
        .add_creature(P0, "Legendary Creature", 2, 2)
        .as_legendary()
        .id();
    let leg_pw = scenario
        .add_creature(P1, "Legendary Planeswalker", 0, 0)
        .as_planeswalker_with_loyalty("Jace", 3)
        .as_legendary()
        .id();
    let mut runner = build(scenario, &[ManaType::Blue, ManaType::Blue, ManaType::Red]);

    // CR 110.4 + CR 601.2c: Legendary is a supertype, not a permanent type.
    assert!(!cast_listed(&runner, spell));
    let card_id = runner.state().objects[&spell].card_id;
    assert!(runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
    assert!(runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![leg_creature, leg_pw],
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    assert!(runner.state().stack.is_empty());

    // Reach guard: adding a second creature yields one legal pair, hiding the planeswalker.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_role_reversal(&mut scenario);
    let leg_creature = scenario
        .add_creature(P0, "Legendary Creature", 2, 2)
        .as_legendary()
        .id();
    let _leg_pw = scenario
        .add_creature(P1, "Legendary Planeswalker", 0, 0)
        .as_planeswalker_with_loyalty("Jace", 3)
        .as_legendary()
        .id();
    let second_creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = build(scenario, &[ManaType::Blue, ManaType::Blue, ManaType::Red]);

    assert!(cast_listed(&runner, spell));
    cast(&mut runner, spell);
    assert_offers(&runner, 0, &[leg_creature, second_creature], false);
    choose(&mut runner, leg_creature);
    assert_offers(&runner, 1, &[second_creature], false);
    choose(&mut runner, second_creature);
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, leg_creature), P1);
    assert_eq!(controller_of(&runner, second_creature), P0);
}

/// VM-2 (CR 205.2b + CR 601.2c + CR 115.3 + CR 701.12b): Shifting Loyalties
/// accepts overlapping card types (creature + artifact creature) without
/// requiring the caster to control either target, filters slot 1 to valid
/// distinct partners, and rejects unshared bulk `SelectTargets`.
#[test]
fn vm2_shifting_loyalties_accepts_overlapping_types_and_checks_bulk_targets() {
    let setup = || {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let spell = add_shifting_loyalties(&mut scenario);
        let p1_creature = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
        let p2_artifact_creature = scenario
            .add_creature(P2, "P2 Artifact Bear", 2, 2)
            .as_artifact_creature()
            .id();
        let p1_enchantment = scenario
            .add_enchantment_from_oracle(P1, "P1 Enchantment", "")
            .id();
        let runner = build(scenario, &[ManaType::Blue; 6]);
        (
            runner,
            spell,
            p1_creature,
            p2_artifact_creature,
            p1_enchantment,
        )
    };

    // Step-by-step announcement.
    let (mut runner, spell, p1_creature, p2_artifact_creature, p1_enchantment) = setup();
    cast(&mut runner, spell);
    assert_offers(&runner, 0, &[p1_creature, p2_artifact_creature], false);
    choose(&mut runner, p1_creature);
    assert_offers(&runner, 1, &[p2_artifact_creature], false);
    choose(&mut runner, p2_artifact_creature);
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, p1_creature), P2);
    assert_eq!(controller_of(&runner, p2_artifact_creature), P1);
    assert_eq!(controller_of(&runner, p1_enchantment), P1);
    assert!(runner
        .state()
        .battlefield
        .iter()
        .all(|id| controller_of(&runner, *id) != P0));

    // Bulk SelectTargets negative + paired positive.
    let (mut runner, spell, p1_creature, p2_artifact_creature, p1_enchantment) = setup();
    cast(&mut runner, spell);
    assert_offers(&runner, 0, &[p1_creature, p2_artifact_creature], false);
    assert!(runner
        .act(GameAction::SelectTargets {
            targets: vec![
                TargetRef::Object(p1_creature),
                TargetRef::Object(p1_enchantment),
            ],
        })
        .is_err());
    assert_offers(&runner, 0, &[p1_creature, p2_artifact_creature], false);
    runner
        .act(GameAction::SelectTargets {
            targets: vec![
                TargetRef::Object(p1_creature),
                TargetRef::Object(p2_artifact_creature),
            ],
        })
        .expect("overlapping creature/artifact creature pair should succeed");
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, p1_creature), P2);
    assert_eq!(controller_of(&runner, p2_artifact_creature), P1);
}

/// VM-3 (CR 110.4 + CR 205.2a): Role Reversal (`PermanentType`) rejects
/// permanents that share only `Kindred`, while Shifting Loyalties (`CardType`)
/// accepts and exchanges them.
#[test]
fn vm3_permanent_type_excludes_kindred_while_card_type_includes_it() {
    let Some(db) = shared_card_db() else {
        panic!("integration card fixture must be available for Bitterblossom and Cloak and Dagger");
    };

    let setup = |is_role_reversal: bool| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = if is_role_reversal {
            add_role_reversal(&mut scenario)
        } else {
            add_shifting_loyalties(&mut scenario)
        };
        let bitterblossom = scenario.add_real_card(P0, "Bitterblossom", Zone::Battlefield, db);
        let cloak = scenario.add_real_card(P1, "Cloak and Dagger", Zone::Battlefield, db);
        let mana = if is_role_reversal {
            vec![ManaType::Blue, ManaType::Blue, ManaType::Red]
        } else {
            vec![ManaType::Blue; 6]
        };
        let runner = build(scenario, &mana);
        // Reach guards: printed Kindred types are present and no permanent type overlaps.
        assert_eq!(
            core_types_of(&runner, bitterblossom),
            BTreeSet::from([CoreType::Kindred, CoreType::Enchantment])
        );
        assert_eq!(
            core_types_of(&runner, cloak),
            BTreeSet::from([CoreType::Kindred, CoreType::Artifact])
        );
        (runner, spell, bitterblossom, cloak)
    };

    // Role Reversal: Kindred is not a permanent type (CR 110.4).
    let (mut runner, spell, bitterblossom, cloak) = setup(true);
    assert!(!cast_listed(&runner, spell));
    let card_id = runner.state().objects[&spell].card_id;
    assert!(runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![bitterblossom, cloak],
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
    assert_eq!(controller_of(&runner, bitterblossom), P0);
    assert_eq!(controller_of(&runner, cloak), P1);

    // Shifting Loyalties: Kindred is a card type (CR 205.2a).
    let (mut runner, spell, bitterblossom, cloak) = setup(false);
    assert!(cast_listed(&runner, spell));
    cast(&mut runner, spell);
    assert_offers(&runner, 0, &[bitterblossom, cloak], false);
    choose(&mut runner, bitterblossom);
    assert_offers(&runner, 1, &[cloak], false);
    choose(&mut runner, cloak);
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, bitterblossom), P1);
    assert_eq!(controller_of(&runner, cloak), P0);
}

fn add_trickster_saga(scenario: &mut GameScenario) -> ObjectId {
    let saga = scenario
        .add_enchantment_from_oracle(P0, "The Trickster-God's Heist", "")
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(TRICKSTER_GODS_HEIST)
        .id();
    scenario.with_counter(saga, CounterType::Lore, 1);
    saga
}

fn advance_draw_to_precombat_chapter_two(runner: &mut GameRunner, saga: ObjectId) {
    evaluate_layers(runner.state_mut());
    reindex_object_triggers(runner.state_mut(), saga);
    assert_eq!(
        runner.state().objects[&saga].final_chapter_number(),
        Some(3),
        "reach guard: Saga must parse three chapter abilities"
    );
    assert_eq!(lore_counters(runner, saga), 1);

    for _ in 0..8 {
        if runner.state().phase == Phase::PreCombatMain {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority advances Draw to PreCombatMain");
            }
            WaitingFor::TriggerTargetSelection { .. } => break,
            other => panic!("unexpected waiting state entering PreCombatMain: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        lore_counters(runner, saga),
        2,
        "CR 715.3c: precombat main adds the second lore counter"
    );
}

/// VM-4 (CR 715.3c + CR 603.3d + CR 601.2c): The Trickster-God's Heist chapter
/// II enforces `Non(Creature)`, `NotSupertype(Basic)`, and `SharesQuality(CardType)`:
/// (a) offers only nonbasic artifact land + noncreature artifact (hiding basic
/// Plains, enchantment, and creature), then swaps on accept; (b) removes the
/// trigger under CR 603.3d when no legal pair exists despite `optional: true`.
#[test]
fn vm4_trickster_gods_heist_chapter_two_filters_and_removes_uncompletable_trigger() {
    // (a) Legal pair exists: nonbasic artifact land + noncreature artifact.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    let saga = add_trickster_saga(&mut scenario);
    let artifact_land = scenario
        .add_land(P0, "Seat of the Synod")
        .as_artifact_land()
        .id();
    let _basic_plains = scenario.add_basic_land(P0, ManaColor::White);
    let p1_artifact = scenario
        .add_artifact_from_oracle(P1, "P1 Artifact", "")
        .id();
    let _p1_enchantment = scenario
        .add_enchantment_from_oracle(P1, "P1 Enchantment", "")
        .id();
    let _p0_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let mut runner = build(scenario, &[]);

    advance_draw_to_precombat_chapter_two(&mut runner, saga);
    let p1_enchantment = runner
        .state()
        .objects
        .values()
        .find(|obj| obj.name == "P1 Enchantment")
        .expect("P1 Enchantment must be on the battlefield")
        .id;
    // The Trickster-God's Heist is itself a nonbasic noncreature Enchantment, so it
    // legally pairs with P1 Enchantment while basic Plains and the creature are excluded.
    assert_offers(
        &runner,
        0,
        &[saga, artifact_land, p1_artifact, p1_enchantment],
        true,
    );
    choose(&mut runner, artifact_land);
    assert_offers(&runner, 1, &[p1_artifact], true);
    choose(&mut runner, p1_artifact);

    assert_eq!(runner.state().stack.len(), 1);
    let mut resolved = false;
    for _ in 0..8 {
        if runner.state().stack.is_empty() && resolved {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept chapter II exchange");
                resolved = true;
            }
            other => panic!("unexpected waiting state resolving chapter II: {other:?}"),
        }
    }
    assert!(resolved, "chapter II optional prompt must be reached");
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(controller_of(&runner, artifact_land), P1);
    assert_eq!(controller_of(&runner, p1_artifact), P0);

    // (b) No legal pair exists: CR 603.3d removes chapter II despite `optional: true`.
    // The Saga itself is an Enchantment, so the other nonbasic noncreature permanents
    // are an Artifact and a nonbasic Land (no two share a card type); the basic Plains
    // is excluded by `NotSupertype(Basic)`.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    let saga = add_trickster_saga(&mut scenario);
    let p0_artifact = scenario
        .add_artifact_from_oracle(P0, "P0 Artifact", "")
        .id();
    let p1_nonbasic_land = scenario.add_land(P1, "Reliquary Tower").id();
    let _basic_plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = build(scenario, &[]);

    advance_draw_to_precombat_chapter_two(&mut runner, saga);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(controller_of(&runner, p0_artifact), P0);
    assert_eq!(controller_of(&runner, p1_nonbasic_land), P1);
}

/// VM-5 (CR 716.3a + CR 716.3d + CR 601.2c): Burglar's Plot enforces
/// `Non(Land)` + `SharesQuality(CardType)` and exiles Bilbo on resolution.
#[test]
fn vm5_burglars_plot_excludes_lands_filters_pairs_and_exiles_on_resolve() {
    let setup = || {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bilbo = add_bilbo_to_hand(&mut scenario);
        let p0_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
        let p1_artifact_creature = scenario
            .add_creature(P1, "P1 Artifact Bear", 2, 2)
            .as_artifact_creature()
            .id();
        let p1_artifact = scenario
            .add_artifact_from_oracle(P1, "P1 Artifact", "")
            .id();
        let _artifact_land = scenario
            .add_land(P0, "Artifact Land")
            .as_artifact_land()
            .id();
        let mut runner = build(scenario, &[ManaType::Blue; 5]);
        attach_burglars_plot(&mut runner, bilbo);
        (
            runner,
            bilbo,
            p0_creature,
            p1_artifact_creature,
            p1_artifact,
        )
    };

    // Choosing P0 creature filters slot 1 to P1 artifact creature and exiles Bilbo.
    let (mut runner, bilbo, p0_creature, p1_artifact_creature, p1_artifact) = setup();
    cast_burglars_plot(&mut runner, bilbo);
    assert_offers(
        &runner,
        0,
        &[p0_creature, p1_artifact_creature, p1_artifact],
        false,
    );
    choose(&mut runner, p0_creature);
    assert_offers(&runner, 1, &[p1_artifact_creature], false);
    choose(&mut runner, p1_artifact_creature);
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, p0_creature), P1);
    assert_eq!(controller_of(&runner, p1_artifact_creature), P0);
    assert_eq!(
        runner.state().objects[&bilbo].zone,
        Zone::Exile,
        "CR 716.3d: resolving Adventure exiles the card"
    );

    // Choosing P1 noncreature artifact filters slot 1 to P1 artifact creature.
    let (mut runner, bilbo, p0_creature, p1_artifact_creature, p1_artifact) = setup();
    cast_burglars_plot(&mut runner, bilbo);
    assert_offers(
        &runner,
        0,
        &[p0_creature, p1_artifact_creature, p1_artifact],
        false,
    );
    choose(&mut runner, p1_artifact);
    assert_offers(&runner, 1, &[p1_artifact_creature], false);
}

fn roll_until_chaos_on_cliffside_market(
    with_second_creature: bool,
) -> (
    GameRunner,
    ObjectId,
    Vec<GameEvent>,
    WaitingFor,
    ObjectId,
    Option<ObjectId>,
    ObjectId,
) {
    let Some(db) = shared_card_db() else {
        panic!("integration card fixture must be available for Cliffside Market");
    };
    for seed in 0..128u64 {
        let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, seed);
        scenario.at_phase(Phase::PreCombatMain);
        let plane = scenario.add_real_card(P0, "Cliffside Market", Zone::Command, db);
        let p0_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
        let p1_creature =
            with_second_creature.then(|| scenario.add_creature(P1, "P1 Bear", 2, 2).id());
        let p1_enchantment = scenario
            .add_enchantment_from_oracle(P1, "P1 Enchantment", "")
            .id();
        let mut runner = build(scenario, &[]);
        runner.state_mut().planar_controller = Some(P0);
        reindex_object_triggers(runner.state_mut(), plane);

        let res = runner
            .act(GameAction::RollPlanarDie)
            .expect("first planar die roll in main phase costs {0}");
        let rolled_chaos = res.events.iter().any(|event| {
            matches!(
                event,
                GameEvent::PlanarDieRolled {
                    player_id: P0,
                    face: PlanarDieFace::Chaos,
                }
            )
        });
        if rolled_chaos {
            return (
                runner,
                plane,
                res.events,
                res.waiting_for,
                p0_creature,
                p1_creature,
                p1_enchantment,
            );
        }
    }
    panic!("failed to roll Chaos on Cliffside Market across seeds 0..128");
}

/// VM-6 (CR 901.9b + CR 603.3d + CR 601.2c): Cliffside Market's chaos trigger
/// enforces `SharesQuality(CardType)` through `GameAction::RollPlanarDie` and
/// is removed under CR 603.3d when no pair shares a card type.
#[test]
fn vm6_cliffside_market_chaos_trigger_enforces_shared_card_type() {
    // Positive board: [P0 creature, P1 creature, P1 enchantment].
    let (mut runner, plane, events, _wf, p0_creature, p1_creature, p1_enchantment) =
        roll_until_chaos_on_cliffside_market(true);
    let p1_creature = p1_creature.unwrap();
    assert!(events
        .iter()
        .any(|event| matches!(event, GameEvent::ChaosEnsued { plane_id } if *plane_id == plane)));
    assert_offers(&runner, 0, &[p0_creature, p1_creature], true);
    assert!(runner
        .act(GameAction::SelectTargets {
            targets: vec![
                TargetRef::Object(p0_creature),
                TargetRef::Object(p1_enchantment),
            ],
        })
        .is_err());
    choose(&mut runner, p0_creature);
    assert_offers(&runner, 1, &[p1_creature], true);
    choose(&mut runner, p1_creature);
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, p0_creature), P1);
    assert_eq!(controller_of(&runner, p1_creature), P0);
    assert_eq!(controller_of(&runner, p1_enchantment), P1);

    // Negative board: [P0 creature, P1 enchantment] — trigger removed under CR 603.3d.
    let (runner, plane, events, wf, p0_creature, _, p1_enchantment) =
        roll_until_chaos_on_cliffside_market(false);
    assert!(
        events.iter().any(
            |event| matches!(event, GameEvent::ChaosEnsued { plane_id } if *plane_id == plane)
        ),
        "reach guard: chaos actually ensued"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(wf, WaitingFor::Priority { player: P0 }));
    assert_eq!(controller_of(&runner, p0_creature), P0);
    assert_eq!(controller_of(&runner, p1_enchantment), P1);
}

fn open_swat_retarget_on_shifting_loyalties() -> (
    GameRunner,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
) {
    let Some(db) = shared_card_db() else {
        panic!("integration card fixture must be available for Deflecting Swat");
    };
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let shifting = add_shifting_loyalties(&mut scenario);
    let swat = scenario.add_real_card(P0, "Deflecting Swat", Zone::Hand, db);
    let p0_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let p0_artifact = scenario
        .add_artifact_from_oracle(P0, "P0 Artifact", "")
        .id();
    let p1_creature = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let p1_enchantment = scenario
        .add_enchantment_from_oracle(P1, "P1 Enchantment", "")
        .id();
    let p1_artifact = scenario
        .add_artifact_from_oracle(P1, "P1 Artifact", "")
        .id();
    let p2_creature = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut mana = vec![ManaType::Blue; 6];
    mana.extend([ManaType::Red; 3]);
    let mut runner = build(scenario, &mana);

    cast(&mut runner, shifting);
    choose(&mut runner, p0_creature);
    choose(&mut runner, p1_creature);
    let shifting_entry = runner.state().stack[0].id;

    runner.cast(swat).target_object(shifting_entry).commit();
    pass_priority_until_optional_choice(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Deflecting Swat optional");

    (
        runner,
        p0_creature,
        p0_artifact,
        p1_creature,
        p1_enchantment,
        p1_artifact,
        p2_creature,
    )
}

/// VM-7 (CR 115.7d + CR 115.7e + CR 115.3): Deflecting Swat on Shifting
/// Loyalties rejects breaking shared type or duplicating the sibling target,
/// offers artifacts in `slot_pools` so both targets can switch to artifacts,
/// accepts retargeting one creature to P2's creature, and accepts retargeting
/// both slots to two artifacts.
#[test]
fn vm7_deflecting_swat_enforces_shared_card_type_across_retarget_run() {
    // Subcase A: reject breaking shared type, reject duplicate, accept P2 creature.
    let (
        mut runner,
        p0_creature,
        p0_artifact,
        p1_creature,
        p1_enchantment,
        p1_artifact,
        p2_creature,
    ) = open_swat_retarget_on_shifting_loyalties();
    let WaitingFor::RetargetChoice {
        player: P0,
        current_targets,
        slot_pools,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected RetargetChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        current_targets,
        &[
            TargetRef::Object(p0_creature),
            TargetRef::Object(p1_creature),
        ]
    );
    assert_eq!(slot_pools.len(), 2);
    assert!(slot_pools[0].contains(&TargetRef::Object(p0_artifact)));
    assert!(slot_pools[1].contains(&TargetRef::Object(p1_artifact)));

    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![None, Some(TargetRef::Object(p1_enchantment))],
            })
            .is_err(),
        "CR 115.7d: cannot change second target to an enchantment"
    );
    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![None, Some(TargetRef::Object(p0_creature))],
            })
            .is_err(),
        "CR 115.3: cannot retarget onto the sibling's same object"
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(p2_creature))],
        })
        .expect("CR 115.7d: changing second target to P2's creature preserves shared Creature");
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, p0_creature), P2);
    assert_eq!(controller_of(&runner, p2_creature), P0);
    assert_eq!(controller_of(&runner, p1_creature), P1);

    // Subcase B: switch both targets to a different shared card type (Artifact).
    let (mut runner, p0_creature, p0_artifact, p1_creature, _p1_enchantment, p1_artifact, _p2) =
        open_swat_retarget_on_shifting_loyalties();
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Object(p0_artifact)),
                Some(TargetRef::Object(p1_artifact)),
            ],
        })
        .expect("CR 115.7e: final set may share a different card type");
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, p0_artifact), P1);
    assert_eq!(controller_of(&runner, p1_artifact), P0);
    assert_eq!(controller_of(&runner, p0_creature), P0);
    assert_eq!(controller_of(&runner, p1_creature), P1);
}

fn run_resolution_type_loss_fizzle(is_adventure: bool) {
    let Some(db) = shared_card_db() else {
        panic!("integration card fixture must be available for Swift Reconfiguration");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = if is_adventure {
        add_bilbo_to_hand(&mut scenario)
    } else {
        add_shifting_loyalties(&mut scenario)
    };
    let swift = scenario.add_real_card(P0, "Swift Reconfiguration", Zone::Hand, db);
    let p0_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let p1_artifact_creature = scenario
        .add_creature(P1, "P1 Artifact Bear", 2, 2)
        .as_artifact_creature()
        .id();
    let mut mana = vec![ManaType::Blue; if is_adventure { 5 } else { 6 }];
    mana.push(ManaType::White);
    let mut runner = build(scenario, &mana);
    if is_adventure {
        attach_burglars_plot(&mut runner, spell);
        cast_burglars_plot(&mut runner, spell);
    } else {
        cast(&mut runner, spell);
    }
    choose(&mut runner, p0_creature);
    choose(&mut runner, p1_artifact_creature);
    assert_eq!(runner.state().stack.len(), 1);
    let spell_entry = runner.state().stack[0].id;

    // Respond with Swift Reconfiguration so target 1 loses Creature (stays Artifact).
    runner
        .cast(swift)
        .target_object(p1_artifact_creature)
        .commit();
    let _ = resolve_top_entry_collecting_events(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(
        core_types_of(&runner, p1_artifact_creature).contains(&CoreType::Artifact)
            && !core_types_of(&runner, p1_artifact_creature).contains(&CoreType::Creature),
        "reach guard: target 1 is now a noncreature artifact permanent"
    );
    assert!(
        core_types_of(&runner, p0_creature).contains(&CoreType::Creature)
            && !core_types_of(&runner, p0_creature).contains(&CoreType::Artifact),
        "reach guard: target 0 is still a nonartifact creature permanent"
    );

    let events = resolve_stack_collecting_events(&mut runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::AllTargetsIllegal,
            } if *object_id == spell_entry
        )),
        "CR 608.2b: spell must fizzle with AllTargetsIllegal; events={events:?}"
    );
    assert_eq!(controller_changed_count(&events), 0);
    assert_eq!(controller_of(&runner, p0_creature), P0);
    assert_eq!(controller_of(&runner, p1_artifact_creature), P1);
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Graveyard,
        "CR 608.2b + CR 716.3d: fizzled spell (including Adventure) goes to graveyard, not exile"
    );
}

/// VM-8a (CR 608.2b): Shifting Loyalties fizzles when its targets remain
/// permanents on the battlefield but no longer share a card type.
#[test]
fn vm8a_shifting_loyalties_fizzles_when_targets_stop_sharing_card_type() {
    run_resolution_type_loss_fizzle(false);
}

/// VM-8b (CR 608.2b + CR 716.3d): Burglar's Plot fizzles to graveyard (not
/// exile) when its targets stop sharing a card type before resolution.
#[test]
fn vm8b_burglars_plot_fizzles_to_graveyard_not_exile() {
    run_resolution_type_loss_fizzle(true);
}

/// VM-9 (CR 608.2h + CR 115.7d + CR 701.12a): After one targeted creature token
/// dies, Deflecting Swat compares proposed replacements for the surviving slot
/// against the departed token's exit LKI, and resolution is a CR 701.12a no-op.
#[test]
fn vm9_departed_token_uses_exit_lki_for_retarget_and_resolution_no_ops() {
    let Some(db) = shared_card_db() else {
        panic!("integration card fixture must be available for Shock and Deflecting Swat");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shifting = add_shifting_loyalties(&mut scenario);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let swat = scenario.add_real_card(P0, "Deflecting Swat", Zone::Hand, db);
    let departed = scenario
        .add_creature(P0, "Goblin", 1, 1)
        .with_subtypes(vec!["Goblin"])
        .id();
    let p1_goblin = scenario
        .add_creature(P1, "P1 Goblin", 1, 1)
        .with_subtypes(vec!["Goblin"])
        .id();
    let p1_other_creature = scenario
        .add_creature(P1, "P1 Elf", 2, 2)
        .with_subtypes(vec!["Elf"])
        .id();
    let p1_enchantment = scenario
        .add_enchantment_from_oracle(P1, "P1 Enchantment", "")
        .id();
    let mut mana = vec![ManaType::Blue; 6];
    mana.extend([ManaType::Red; 4]);
    let mut runner = build(scenario, &mana);
    runner
        .state_mut()
        .objects
        .get_mut(&departed)
        .unwrap()
        .is_token = true;

    cast(&mut runner, shifting);
    choose(&mut runner, departed);
    choose(&mut runner, p1_goblin);
    let shifting_entry = runner.state().stack[0].id;

    runner.cast(shock).target_object(departed).commit();
    let _ = resolve_top_entry_collecting_events(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(
        !runner.state().objects.contains_key(&departed),
        "reach guard: departed token must be gone from state.objects"
    );

    runner.cast(swat).target_object(shifting_entry).commit();
    pass_priority_until_optional_choice(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Deflecting Swat optional");
    let WaitingFor::RetargetChoice {
        player: P0,
        current_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected RetargetChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        current_targets,
        &[TargetRef::Object(departed), TargetRef::Object(p1_goblin)]
    );

    assert!(runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(p1_enchantment))],
        })
        .is_err());
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(p1_other_creature))],
        })
        .expect("CR 608.2h: replacement creature shares Creature with departed token's LKI");

    let events = resolve_stack_collecting_events(&mut runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::Resolved,
            } if *object_id == shifting_entry
        )),
        "CR 701.12a: Shifting Loyalties must resolve as a no-op, not fizzle; events={events:?}"
    );
    assert_eq!(controller_changed_count(&events), 0);
    assert_eq!(controller_of(&runner, p1_other_creature), P1);
    assert_eq!(runner.state().objects[&shifting].zone, Zone::Graveyard);
}

/// VM-10 (CR 701.12b): Role Reversal may legally target two distinct creatures
/// controlled by the same player; on resolution nothing happens.
#[test]
fn vm10_role_reversal_same_controller_pair_is_legal_and_no_ops() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_role_reversal(&mut scenario);
    let p0_a = scenario.add_creature(P0, "P0 Bear A", 2, 2).id();
    let p0_b = scenario.add_creature(P0, "P0 Bear B", 2, 2).id();
    let mut runner = build(scenario, &[ManaType::Blue, ManaType::Blue, ManaType::Red]);

    assert!(cast_listed(&runner, spell));
    cast(&mut runner, spell);
    assert_offers(&runner, 0, &[p0_a, p0_b], false);
    choose(&mut runner, p0_a);
    assert_offers(&runner, 1, &[p0_b], false);
    choose(&mut runner, p0_b);
    let spell_entry = runner.state().stack[0].id;
    let events = resolve_stack_collecting_events(&mut runner);
    assert!(
        events.iter().any(|e| matches!(
            e,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::Resolved,
            } if *object_id == spell_entry
        )),
        "CR 701.12b: Role Reversal must resolve as a no-op, not fizzle; events={events:?}"
    );
    assert_eq!(controller_changed_count(&events), 0);
    assert_eq!(controller_of(&runner, p0_a), P0);
    assert_eq!(controller_of(&runner, p0_b), P0);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// VM-11 (CR 701.12b): After Role Reversal exchanges control of a creature and
/// an artifact creature, removing `Creature` from the artifact creature does
/// not revert control.
#[test]
fn vm11_role_reversal_control_exchange_persists_after_shared_type_ends() {
    let Some(db) = shared_card_db() else {
        panic!("integration card fixture must be available for Swift Reconfiguration");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_role_reversal(&mut scenario);
    let swift = scenario.add_real_card(P0, "Swift Reconfiguration", Zone::Hand, db);
    let p0_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let p1_artifact_creature = scenario
        .add_creature(P1, "P1 Artifact Bear", 2, 2)
        .as_artifact_creature()
        .id();
    let mut runner = build(
        scenario,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Red,
            ManaType::White,
        ],
    );

    cast(&mut runner, spell);
    choose(&mut runner, p0_creature);
    choose(&mut runner, p1_artifact_creature);
    let _ = resolve_stack_collecting_events(&mut runner);
    assert_eq!(controller_of(&runner, p0_creature), P1);
    assert_eq!(controller_of(&runner, p1_artifact_creature), P0);

    runner
        .cast(swift)
        .target_object(p1_artifact_creature)
        .commit();
    let _ = resolve_stack_collecting_events(&mut runner);
    evaluate_layers(runner.state_mut());
    assert!(
        core_types_of(&runner, p1_artifact_creature).contains(&CoreType::Artifact)
            && !core_types_of(&runner, p1_artifact_creature).contains(&CoreType::Creature),
        "reach guard: artifact creature lost Creature"
    );
    assert_eq!(controller_of(&runner, p0_creature), P1);
    assert_eq!(controller_of(&runner, p1_artifact_creature), P0);
}
