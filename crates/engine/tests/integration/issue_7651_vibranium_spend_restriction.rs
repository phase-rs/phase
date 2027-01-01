//! phase-rs/phase#7651: a Vibranium token's mana must not pay for a
//! nonartifact spell.
//!
//! T'Challa prints the token's mana ability only as reminder text, so the
//! ability (and its spend restriction) comes from the token catalog at
//! creation time. These tests drive that whole chain through the production
//! pipeline: cast the creator, resolve its trigger, then try to spend the
//! token's mana, both via auto-tap and from the pool.
//!
//! Printed-creator coverage (phase-rs/phase#11527 F2): The Great Mound and
//! Vibranium Mining Mech print the same reminder-only token text, so their
//! tokens' characteristics and mana ability resolve through the same catalog
//! path (CR 111.10w): the creator's printed identity carries
//! `source_related_token_ids`, `find_exact_token_ref` selects the Vibranium
//! preset, and the preset's rules text materializes Indestructible plus the
//! restricted `{T}: Add {C}` ability (CR 111.3, CR 106.6). These tests drive
//! that chain through the production pipeline for each printed creator —
//! Mound activation, Mech entry, and crewed Mech attack — and prove the
//! resulting mana can't be spent to cast a nonartifact spell (it still pays
//! for artifact spells and for activation costs).

use engine::game::casting::can_cast_object_now;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{AbilityActivationScope, ManaCost, ManaRestriction, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const TCHALLA_ORACLE: &str = "Whenever T'Challa enters or attacks, create a tapped Vibranium token. (It's an artifact with indestructible and \"{T}: Add {C}. This mana can't be spent to cast a nonartifact spell.\")\nWhenever you cast an artifact spell with mana value 4 or greater, put two +1/+1 counters on T'Challa.";

struct Board {
    runner: GameRunner,
    token: ObjectId,
    creature: ObjectId,
    artifact: ObjectId,
}

/// Cast T'Challa, resolve its trigger, and untap the Vibranium it creates, the
/// only mana source on the board. The two {1} spells in hand differ only in
/// core type, so the artifact half of each test is the reach guard.
fn board() -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tchalla = scenario
        .add_creature_to_hand_from_oracle(P0, "T'Challa, the Black Panther", 2, 2, TCHALLA_ORACLE)
        .id();
    let creature = scenario
        .add_creature_to_hand(P0, "Nonartifact Probe", 2, 2)
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let artifact = scenario
        .add_artifact_to_hand_from_oracle(P0, "Artifact Probe", "")
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let mut runner = scenario.build();

    runner.cast(tchalla).resolve();
    runner.advance_until_stack_empty();
    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Vibranium Token")
        .collect();
    assert_eq!(tokens.len(), 1, "T'Challa must create a Vibranium token");
    let token = tokens[0];
    runner.state_mut().objects.get_mut(&token).unwrap().tapped = false;
    Board {
        runner,
        token,
        creature,
        artifact,
    }
}

/// The nonartifact spell is not offered, and its cast fails at payment
/// (CR 601.2h), leaving it in hand.
fn assert_creature_unpayable(board: &mut Board) {
    assert!(!can_cast_object_now(
        board.runner.state(),
        P0,
        board.creature
    ));
    let Err(error) = board.runner.cast(board.creature).try_resolve() else {
        panic!("Vibranium mana must not pay for a nonartifact spell");
    };
    assert!(
        error.to_string().contains("Cannot pay mana cost"),
        "rejected for an unrelated reason: {error}"
    );
    assert_eq!(
        board.runner.state().objects[&board.creature].zone,
        Zone::Hand
    );
}

/// Every Vibranium token on the battlefield (the `board()` harvest idiom).
fn vibranium_tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Vibranium Token")
        .collect()
}

/// The two `{1}` probes from `board()`, differing only in core type: the
/// nonartifact spell the restriction rejects and the artifact spell that is
/// the reach guard.
fn add_probe_pair(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let creature = scenario
        .add_creature_to_hand(P0, "Nonartifact Probe", 2, 2)
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let artifact = scenario
        .add_artifact_to_hand_from_oracle(P0, "Artifact Probe", "")
        .with_mana_cost(ManaCost::generic(1))
        .id();
    (creature, artifact)
}

/// CR 111.10w + CR 111.3 + CR 111.4: a printed creator's Vibranium token —
/// tapped (the creating text says so, breaking the CR 110.5b untapped
/// default), a colorless artifact named Vibranium with the Vibranium subtype,
/// carrying Indestructible, with a resolved token image ref. Any one of
/// these fails if the printed-identity → preset lookup regresses.
fn assert_printed_vibranium_token(runner: &GameRunner, token: ObjectId) {
    let obj = runner
        .state()
        .objects
        .get(&token)
        .expect("the Vibranium token exists");
    assert!(obj.is_token, "the created object is a token");
    assert_eq!(obj.zone, Zone::Battlefield);
    assert_eq!(obj.name, "Vibranium Token");
    assert_eq!(
        obj.card_types.core_types,
        vec![CoreType::Artifact],
        "Vibranium is an artifact, not a creature — no other core type"
    );
    assert!(
        obj.card_types.subtypes.iter().any(|s| s == "Vibranium"),
        "CR 111.4: the token carries the Vibranium subtype, got {:?}",
        obj.card_types.subtypes
    );
    assert!(
        obj.color.is_empty(),
        "CR 111.10w: Vibranium is colorless, got {:?}",
        obj.color
    );
    assert!(obj.tapped, "the creating text taps the token");
    assert!(
        obj.has_keyword(&Keyword::Indestructible),
        "the token carries Indestructible from the catalog preset"
    );
    let image = obj
        .token_image_ref
        .as_ref()
        .expect("the preset lookup must resolve a token image ref");
    assert!(
        !image.preset_id.is_empty() && !image.scryfall_id.is_empty(),
        "the image ref must resolve to a real preset, got {image:?}"
    );
}

/// CR 106.6 + CR 605.1a: untap the token, activate its catalog-injected
/// `{T}: Add {C}` mana ability, and prove the pool holds exactly one
/// restricted `{C}` (barred only from nonartifact spells) — the ability a
/// lookup revert would leave absent.
fn activate_token_for_restricted_mana(board: &mut Board) {
    board
        .runner
        .state_mut()
        .objects
        .get_mut(&board.token)
        .unwrap()
        .tapped = false;
    board.runner.activate(board.token, 0).resolve();
    assert!(board.runner.state().objects[&board.token].tapped);
    let pool = &board.runner.state().players[0].mana_pool;
    assert_eq!(pool.total(), 1, "{pool:?}");
    assert_eq!(pool.count_color(ManaType::Colorless), 1, "{pool:?}");
    assert_eq!(
        pool.units().next().unwrap().restrictions.as_slice(),
        &[ManaRestriction::OnlyForTypeSpellsOrAbilities {
            spell_type: "Artifact".to_string(),
            ability: AbilityActivationScope::AnyNonSpellPayment,
        }],
    );
}

/// Reach guard for the spend-restriction tests: the other `{1}` probe is an
/// artifact, so the same restricted `{C}` pays for it — proving the
/// nonartifact failure is the restriction, not an empty pool.
fn assert_artifact_payable(board: &mut Board) {
    assert!(can_cast_object_now(
        board.runner.state(),
        P0,
        board.artifact
    ));
    let outcome = board.runner.cast(board.artifact).resolve();
    outcome.assert_zone(&[board.artifact], Zone::Battlefield);
}

/// The resolution finished: P0 has priority again, the stack is empty, and
/// no resolving carrier or stashed continuation is left behind.
fn assert_resolution_complete(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must have priority again, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        runner.state().resolving_stack_entry.is_none(),
        "no resolving carrier may be left behind"
    );
    assert!(
        runner.state().active_ability_continuation().is_none(),
        "no ability continuation may be left behind"
    );
}

/// CR 106.6 + CR 111.3: auto-tap won't tap Vibranium for a nonartifact spell,
/// but will for an artifact spell of the same cost.
#[test]
fn vibranium_auto_tap_pays_for_artifact_spells_only() {
    let mut board = board();

    assert_creature_unpayable(&mut board);
    assert!(!board.runner.state().objects[&board.token].tapped);

    assert!(can_cast_object_now(
        board.runner.state(),
        P0,
        board.artifact
    ));
    let outcome = board.runner.cast(board.artifact).resolve();
    outcome.assert_zone(&[board.artifact], Zone::Battlefield);
    assert!(outcome.state().objects[&board.token].tapped);
}

/// CR 106.6 + CR 111.3: the {C} Vibranium adds to the pool carries the
/// restriction, so floating mana can't pay for a nonartifact spell but can pay
/// for an artifact spell of the same cost.
#[test]
fn vibranium_floating_mana_pays_for_artifact_spells_only() {
    let mut board = board();

    board.runner.activate(board.token, 0).resolve();
    assert!(board.runner.state().objects[&board.token].tapped);
    let pool = &board.runner.state().players[0].mana_pool;
    assert_eq!(pool.total(), 1, "{pool:?}");
    assert_eq!(pool.count_color(ManaType::Colorless), 1, "{pool:?}");
    assert_eq!(
        pool.units().next().unwrap().restrictions.as_slice(),
        &[ManaRestriction::OnlyForTypeSpellsOrAbilities {
            spell_type: "Artifact".to_string(),
            ability: AbilityActivationScope::AnyNonSpellPayment,
        }],
    );

    assert_creature_unpayable(&mut board);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 1);

    assert!(can_cast_object_now(
        board.runner.state(),
        P0,
        board.artifact
    ));
    let outcome = board.runner.cast(board.artifact).resolve();
    outcome.assert_zone(&[board.artifact], Zone::Battlefield);
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
}

/// CR 111.10w + CR 106.6 + CR 111.3 (V4): activating printed The Great
/// Mound's `{3}, {T}` ability creates one tapped Indestructible Vibranium
/// token through the catalog path, and its `{C}` can't be spent to cast a
/// nonartifact spell.
#[test]
fn printed_great_mound_activation_creates_restricted_vibranium() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mound = scenario.add_real_card(P0, "The Great Mound", Zone::Battlefield, db);
    let (creature, artifact) = add_probe_pair(&mut scenario);
    let mut runner = scenario.build();

    let token_abilities: Vec<usize> = runner.state().objects[&mound]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, a)| matches!(a.effect.as_ref(), Effect::Token { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        token_abilities.len(),
        1,
        "The Great Mound exposes exactly its {{3}}, {{T}} token ability, got {}",
        token_abilities.len()
    );
    runner.activate(mound, token_abilities[0]).resolve();
    runner.advance_until_stack_empty();

    let tokens = vibranium_tokens(&runner);
    assert_eq!(
        tokens.len(),
        1,
        "the activation must create exactly one Vibranium token"
    );
    let mut board = Board {
        runner,
        token: tokens[0],
        creature,
        artifact,
    };
    assert_printed_vibranium_token(&board.runner, board.token);
    activate_token_for_restricted_mana(&mut board);
    assert_creature_unpayable(&mut board);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 1);
    assert_artifact_payable(&mut board);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 0);
    assert_resolution_complete(&board.runner);
}

/// CR 603.6a + CR 111.10w + CR 106.6 (V5): casting printed Vibranium Mining
/// Mech resolves it to the battlefield and its enters trigger creates one
/// tapped Indestructible Vibranium token whose `{C}` can't be spent to
/// cast a nonartifact spell.
#[test]
fn printed_mech_entry_creates_restricted_vibranium() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mech = scenario.add_real_card(P0, "Vibranium Mining Mech", Zone::Hand, db);
    let (creature, artifact) = add_probe_pair(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(mech).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&mech].zone,
        Zone::Battlefield,
        "the Mech must resolve to the battlefield"
    );
    let tokens = vibranium_tokens(&runner);
    assert_eq!(
        tokens.len(),
        1,
        "entry must create exactly one Vibranium token"
    );
    let mut board = Board {
        runner,
        token: tokens[0],
        creature,
        artifact,
    };
    assert_printed_vibranium_token(&board.runner, board.token);
    activate_token_for_restricted_mana(&mut board);
    assert_creature_unpayable(&mut board);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 1);
    assert_artifact_payable(&mut board);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 0);
    assert_resolution_complete(&board.runner);
}

/// CR 702.122a + CR 508.3a + CR 111.10w (V6): a printed Vibranium Mining
/// Mech crewed by Grizzly Bears attacks and its attack trigger creates one
/// more tapped Indestructible Vibranium token whose `{C}` can't be spent to
/// cast a nonartifact spell. The attack token is selected by set-difference against the
/// baseline battlefield snapshot, so the test holds whether or not setup
/// entry queued the ETB: asserting the setup token cannot pass.
#[test]
fn printed_mech_crewed_attack_creates_restricted_vibranium() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mech = scenario.add_real_card(P0, "Vibranium Mining Mech", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let (creature, artifact) = add_probe_pair(&mut scenario);
    let mut runner = scenario.build();
    runner.advance_until_stack_empty();

    // Baseline: whatever setup entry created (zero or one token) is drained
    // and snapshotted; the attack must add exactly one more.
    let baseline = vibranium_tokens(&runner);
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: mech,
            creature_ids: vec![],
        })
        .expect("enter crew selection");
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: mech,
            creature_ids: vec![bears],
        })
        .expect("pay the crew cost with Grizzly Bears");
    // CR 702.122a: crew is an activated ability, so the pay step only
    // announces it — resolve the stack (balthier `crew()` precedent) before
    // the Mech animates into a creature.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&mech]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach: crewing turns the Mech into a creature"
    );
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(mech, AttackTarget::Player(P1))])
        .expect("the crewed Mech can attack");
    runner.advance_until_stack_empty();

    // The sorcery-speed probe casts below need a main phase: drive out of
    // combat with P1 declining to block (approach_my_molten_realm idiom).
    for _ in 0..64 {
        runner.advance_to_phase(Phase::PostCombatMain);
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt driving to PostCombatMain: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "the payment probes need a main phase"
    );

    let post = vibranium_tokens(&runner);
    let new: Vec<ObjectId> = post
        .iter()
        .copied()
        .filter(|id| !baseline.contains(id))
        .collect();
    assert_eq!(
        new.len(),
        1,
        "the attack must create exactly one new Vibranium token"
    );
    let mut board = Board {
        runner,
        token: new[0],
        creature,
        artifact,
    };
    assert_printed_vibranium_token(&board.runner, board.token);
    activate_token_for_restricted_mana(&mut board);
    assert_creature_unpayable(&mut board);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 1);
    assert_artifact_payable(&mut board);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 0);
    assert_resolution_complete(&board.runner);
}
