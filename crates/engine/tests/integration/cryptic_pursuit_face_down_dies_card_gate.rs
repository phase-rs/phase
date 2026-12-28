//! Cryptic Pursuit: "Whenever a face-down creature you control dies, exile it if it's an instant
//! or sorcery card. You may cast that card until the end of your next turn." Yarus, Roar of the
//! Old Gods: "... return it to the battlefield face down ... if it's a permanent card, then turn
//! it face up."
//!
//! CR 400.7e + CR 608.2h + CR 708.9: the gate reads the card the face-down creature became in the
//! graveyard, never the nameless face-down 2/2 that left the battlefield. CR 730.3c: a merged
//! face-down creature finds every card it became, and the gate is applied to each of them.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::merge::MergeSide;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CastingPermission, Duration, Effect, PlayerScope, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("Cryptic Pursuit regressions require the integration card fixture")
}

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&t| ManaUnit::new(t, ObjectId(0), false, Vec::new()))
        .collect()
}

fn fill_libraries(scenario: &mut GameScenario) {
    for _ in 0..5 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db());
    }
}

fn assert_manifested(runner: &GameRunner, id: ObjectId) {
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(
        object.face_down,
        "the library top must be manifested face down"
    );
}

fn assert_drained(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn grants(runner: &GameRunner, id: ObjectId) -> &[CastingPermission] {
    &runner.state().objects[&id].casting_permissions
}

fn assert_single_next_turn_grant(runner: &GameRunner, id: ObjectId) {
    let [permission] = grants(runner, id) else {
        panic!(
            "expected exactly one permission, got {:?}",
            grants(runner, id)
        );
    };
    assert!(
        matches!(
            permission,
            CastingPermission::PlayFromExile {
                duration: Duration::UntilEndOfNextTurnOf {
                    player: PlayerScope::Controller
                },
                granted_to: P0,
                ..
            }
        ),
        "unexpected permission {permission:?}"
    );
}

/// Cryptic Pursuit on P0's battlefield; Lightning Bolt from hand manifests `top`, Shock kills it.
fn manifest_and_kill(top: &str) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Cryptic Pursuit", Zone::Battlefield, db());
    let manifested = scenario.add_real_card(P0, top, Zone::Library, db());
    fill_libraries(&mut scenario);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Red; 3]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(bolt).target_player(P1).resolve();
    assert_manifested(&runner, manifested);
    runner.cast(shock).target_object(manifested).resolve();
    runner.advance_until_stack_empty();
    assert_drained(&runner);
    (runner, manifested)
}

#[test]
fn manifested_instant_dies_and_is_exiled_castable() {
    let (mut runner, bolt) = manifest_and_kill("Lightning Bolt");
    let card = &runner.state().objects[&bolt];
    assert_eq!(card.zone, Zone::Exile);
    assert!(!card.face_down);
    assert_single_next_turn_grant(&runner, bolt);
    assert!(legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == bolt)
    ));

    let outcome = runner.cast(bolt).target_player(P1).resolve();
    assert_eq!(outcome.life_delta(P1), -3);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
}

#[test]
fn manifested_creature_card_dies_and_stays_in_graveyard() {
    let (runner, bears) = manifest_and_kill("Grizzly Bears");
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert!(grants(&runner, bears).is_empty());
}

#[test]
fn simultaneous_deaths_each_read_their_own_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Cryptic Pursuit", Zone::Battlefield, db());
    let bolt_card = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db());
    let bears_card = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let shock_card = scenario.add_real_card(P0, "Shock", Zone::Library, db());
    fill_libraries(&mut scenario);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    let pyroclasm = scenario.add_real_card(P0, "Pyroclasm", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(bolt).target_player(P1).resolve();
    runner.cast(shock).target_player(P1).resolve();
    assert_manifested(&runner, bolt_card);
    assert_manifested(&runner, bears_card);
    // Pyroclasm's own cast manifests the Shock card above it; its Exile below is the reach proof.
    runner.cast(pyroclasm).resolve();
    runner.advance_until_stack_empty();
    assert_drained(&runner);

    assert_eq!(runner.state().objects[&bolt_card].zone, Zone::Exile);
    assert_single_next_turn_grant(&runner, bolt_card);
    assert_eq!(runner.state().objects[&shock_card].zone, Zone::Exile);
    assert_single_next_turn_grant(&runner, shock_card);
    assert_eq!(runner.state().objects[&bears_card].zone, Zone::Graveyard);
    assert!(grants(&runner, bears_card).is_empty());
}

/// Yarus, Roar of the Old Gods on P0's battlefield; Soul Summons manifests `top`, Shock kills it.
fn yarus_manifest_and_kill(top: &str) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Yarus, Roar of the Old Gods", Zone::Battlefield, db());
    let manifested = scenario.add_real_card(P0, top, Zone::Library, db());
    fill_libraries(&mut scenario);
    let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::White, ManaType::Red, ManaType::Colorless]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(summons).resolve();
    assert_manifested(&runner, manifested);
    runner.cast(shock).target_object(manifested).resolve();
    runner.advance_until_stack_empty();
    assert_drained(&runner);
    (runner, manifested)
}

#[test]
fn yarus_returns_a_permanent_card_and_leaves_an_instant_card() {
    let (runner, bolt) = yarus_manifest_and_kill("Lightning Bolt");
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);

    let (runner, bears) = yarus_manifest_and_kill("Grizzly Bears");
    let card = &runner.state().objects[&bears];
    assert_eq!(card.zone, Zone::Battlefield);
    assert!(!card.face_down);
    assert_eq!(card.name, "Grizzly Bears");
}

/// Casts Porcuparrot for its mutate cost under the face-down `host`.
fn mutate_under(runner: &mut GameRunner, parrot: ObjectId, host: ObjectId) {
    runner
        .cast(parrot)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(host)
        .commit();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        })
        .expect("Porcuparrot merges under the manifest");
    runner.advance_until_stack_empty();
    let merged = &runner.state().objects[&host];
    assert_eq!(merged.merged_components, vec![host, parrot]);
    assert!(merged.face_down);
}

/// Index of the stack entry whose ability is a `ChangeZone` to `destination`.
fn move_entry(runner: &GameRunner, destination: Zone) -> Option<usize> {
    runner.state().stack.iter().position(|entry| {
        entry.ability().is_some_and(|ability| {
            matches!(&ability.effect, Effect::ChangeZone { destination: d, .. } if *d == destination)
        })
    })
}

/// Passes priority until the dies trigger moving to `destination` is on the stack.
fn pass_until_move_on_stack(runner: &mut GameRunner, destination: Zone) -> usize {
    for _ in 0..8 {
        if let Some(index) = move_entry(runner, destination) {
            return index;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    move_entry(runner, destination).expect("the dies trigger is on the stack")
}

/// P0 passes with the dies trigger on the stack, and P1's Cremate on `card` resolves.
fn cremate_in_response(runner: &mut GameRunner, cremate: ObjectId, card: ObjectId) {
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes with the trigger on the stack");
    assert_eq!(runner.state().priority_player, P1);
    runner.cast(cremate).target_object(card).commit();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes and Cremate resolves");
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
}

/// Cryptic Pursuit; Shock manifests Lightning Bolt, Porcuparrot mutates under it, and a second
/// Shock on it is committed. P1 holds Cremate and {B}. Returns `(runner, bolt, parrot, cremate)`.
fn cryptic_merged_manifest_shocked() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Cryptic Pursuit", Zone::Battlefield, db());
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db());
    fill_libraries(&mut scenario);
    let first_shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    let parrot = scenario.add_real_card(P0, "Porcuparrot", Zone::Hand, db());
    let second_shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    let cremate = scenario.add_real_card(P1, "Cremate", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_mana_pool(P1, mana(&[ManaType::Black]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(first_shock).target_player(P1).resolve();
    runner.advance_until_stack_empty();
    assert_manifested(&runner, bolt);
    mutate_under(&mut runner, parrot, bolt);
    runner.cast(second_shock).target_object(bolt).commit();
    (runner, bolt, parrot, cremate)
}

#[test]
fn merged_manifest_exiles_only_its_instant_card() {
    let (mut runner, bolt, parrot, _) = cryptic_merged_manifest_shocked();
    let index = pass_until_move_on_stack(&mut runner, Zone::Exile);
    let entry = &runner.state().stack[index];
    assert_eq!(
        stack_entry_node_reach(runner.state(), entry)[0].acted_on,
        vec![TargetRef::Object(bolt)]
    );

    runner.advance_until_stack_empty();
    assert_drained(&runner);
    let card = &runner.state().objects[&bolt];
    assert_eq!(card.zone, Zone::Exile);
    assert!(!card.face_down);
    assert_single_next_turn_grant(&runner, bolt);
    assert_eq!(runner.state().objects[&parrot].zone, Zone::Graveyard);
    assert!(grants(&runner, parrot).is_empty());
}

#[test]
fn cryptic_pursuit_exiles_nothing_when_cremate_exiles_the_top_card() {
    let (mut runner, bolt, parrot, cremate) = cryptic_merged_manifest_shocked();
    pass_until_move_on_stack(&mut runner, Zone::Exile);
    cremate_in_response(&mut runner, cremate, bolt);
    runner.advance_until_stack_empty();
    assert_drained(&runner);

    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(grants(&runner, bolt).is_empty());
    assert_eq!(runner.state().objects[&parrot].zone, Zone::Graveyard);
    assert!(grants(&runner, parrot).is_empty());
}

/// Yarus; Soul Summons manifests Lightning Bolt, Porcuparrot mutates under it, and Shock on it is
/// committed. P1 holds Cremate and {B}. Returns `(runner, bolt, parrot, cremate)`.
fn yarus_merged_manifest_shocked() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Yarus, Roar of the Old Gods", Zone::Battlefield, db());
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db());
    fill_libraries(&mut scenario);
    let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db());
    let parrot = scenario.add_real_card(P0, "Porcuparrot", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    let cremate = scenario.add_real_card(P1, "Cremate", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::White,
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_mana_pool(P1, mana(&[ManaType::Black]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(summons).resolve();
    assert_manifested(&runner, bolt);
    mutate_under(&mut runner, parrot, bolt);
    runner.cast(shock).target_object(bolt).commit();
    (runner, bolt, parrot, cremate)
}

fn assert_porcuparrot_face_up(runner: &GameRunner, parrot: ObjectId) {
    let card = &runner.state().objects[&parrot];
    assert_eq!(card.zone, Zone::Battlefield);
    assert!(!card.face_down);
    assert_eq!(card.name, "Porcuparrot");
}

#[test]
fn yarus_returns_the_permanent_card_under_a_merged_instant_manifest() {
    let (mut runner, bolt, parrot, _) = yarus_merged_manifest_shocked();
    runner.advance_until_stack_empty();
    assert_drained(&runner);

    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_porcuparrot_face_up(&runner, parrot);
}

#[test]
fn yarus_returns_porcuparrot_when_cremate_exiles_the_top_card() {
    let (mut runner, bolt, parrot, cremate) = yarus_merged_manifest_shocked();
    pass_until_move_on_stack(&mut runner, Zone::Battlefield);
    cremate_in_response(&mut runner, cremate, bolt);
    let index =
        move_entry(&runner, Zone::Battlefield).expect("Yarus's trigger is still on the stack");
    assert_eq!(
        stack_entry_node_reach(runner.state(), &runner.state().stack[index])[0].acted_on,
        vec![TargetRef::Object(parrot)]
    );
    runner.advance_until_stack_empty();
    assert_drained(&runner);

    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert_porcuparrot_face_up(&runner, parrot);
}

fn castable(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

fn add_red_and_generic(runner: &mut GameRunner) {
    for unit in mana(&[ManaType::Red, ManaType::Colorless]) {
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

/// Advances to P0's next turn's precombat main phase, declaring no attackers.
fn advance_to_next_own_main(runner: &mut GameRunner) {
    let target = runner.state().turn_number + 2;
    for _ in 0..16 {
        let state = runner.state();
        if state.turn_number == target && state.phase == Phase::PreCombatMain {
            break;
        }
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            runner.declare_attackers(&[]).expect("declare no attackers");
        } else if state.phase == Phase::PreCombatMain {
            runner.advance_to_phase(Phase::End);
        } else {
            runner.advance_to_phase(Phase::PreCombatMain);
        }
    }
    assert_eq!(runner.state().turn_number, target);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_drained(runner);
}

/// A manifested Pyroclasm dies, is exiled, and is castable in P0's next turn with {1}{R} available.
fn pyroclasm_castable_next_turn() -> (GameRunner, ObjectId) {
    let (mut runner, pyroclasm) = manifest_and_kill("Pyroclasm");
    assert_eq!(runner.state().objects[&pyroclasm].zone, Zone::Exile);
    assert_single_next_turn_grant(&runner, pyroclasm);
    advance_to_next_own_main(&mut runner);
    add_red_and_generic(&mut runner);
    assert!(castable(&runner, pyroclasm));
    (runner, pyroclasm)
}

#[test]
fn exiled_sorcery_is_cast_in_the_next_turn() {
    let (mut runner, pyroclasm) = pyroclasm_castable_next_turn();
    runner.cast(pyroclasm).resolve();
    runner.advance_until_stack_empty();
    assert_drained(&runner);
    assert_eq!(runner.state().objects[&pyroclasm].zone, Zone::Graveyard);
}

#[test]
fn uncast_sorcery_permission_ends_after_the_next_turn() {
    let (mut runner, pyroclasm) = pyroclasm_castable_next_turn();
    advance_to_next_own_main(&mut runner);
    add_red_and_generic(&mut runner);
    assert!(!castable(&runner, pyroclasm));
    assert!(grants(&runner, pyroclasm).is_empty());
    assert_eq!(runner.state().objects[&pyroclasm].zone, Zone::Exile);
}

/// P0 controls `watcher` and Grizzly Bears, with Gemrazer mutated under the Bears when `merged`,
/// and Murder on the Bears has resolved with the watcher's dies trigger on the stack. P1 holds
/// Cremate and {1}{B}. Returns `(runner, bears, gemrazer, cremate)`.
fn murder_bears_watched_by(
    watcher: &str,
    merged: bool,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, watcher, Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    fill_libraries(&mut scenario);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
    let cremate = scenario.add_real_card(P1, "Cremate", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Green,
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
        ]),
    );
    scenario.with_mana_pool(P1, mana(&[ManaType::Black, ManaType::Colorless]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    if merged {
        runner
            .cast(gemrazer)
            .casting_variant(CastingVariant::Mutate)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .target_object(bears)
            .commit();
        runner.advance_until_stack_empty();
        runner
            .act(GameAction::ChooseMutateMergeSide {
                side: MergeSide::Bottom,
            })
            .expect("Gemrazer merges under the Bears");
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&bears].merged_components,
            vec![bears, gemrazer]
        );
    }
    runner.cast(murder).target_object(bears).commit();
    while runner.state().objects[&murder].zone == Zone::Stack {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the dies trigger is on the stack"
    );
    (runner, bears, gemrazer, cremate)
}

#[test]
fn koh_offers_to_exile_gemrazer_after_cremate_exiles_the_top_card() {
    let (mut runner, bears, gemrazer, cremate) =
        murder_bears_watched_by("Koh, the Face Stealer", true);
    assert_eq!(runner.state().objects[&gemrazer].zone, Zone::Graveyard);
    cremate_in_response(&mut runner, cremate, bears);
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "Koh's option is offered; got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Koh's exile");
    runner.advance_until_stack_empty();
    assert_drained(&runner);
    assert_eq!(runner.state().objects[&gemrazer].zone, Zone::Exile);
}

#[test]
fn koh_offers_nothing_after_cremate_exiles_an_unmerged_creature() {
    let (mut runner, bears, gemrazer, cremate) =
        murder_bears_watched_by("Koh, the Face Stealer", false);
    cremate_in_response(&mut runner, cremate, bears);
    assert!(
        move_entry(&runner, Zone::Exile).is_some(),
        "Koh's trigger is still on the stack"
    );
    runner.advance_until_stack_empty();

    assert_drained(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&gemrazer].zone, Zone::Hand);
}

#[test]
fn kinzu_offers_to_pay_and_exile_gemrazer_after_cremate_exiles_the_top_card() {
    let (mut runner, bears, gemrazer, cremate) =
        murder_bears_watched_by("Kinzu of the Bleak Coven", true);
    let life_before = runner.life(P0);
    cremate_in_response(&mut runner, cremate, bears);
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "Kinzu's paid option is offered; got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Kinzu's payment");
    runner.advance_until_stack_empty();
    assert_drained(&runner);
    assert_eq!(runner.life(P0), life_before - 2);
    assert_eq!(runner.state().objects[&gemrazer].zone, Zone::Exile);
}
