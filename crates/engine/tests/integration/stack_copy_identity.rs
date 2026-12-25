//! CR 707.10 + CR 707.12: the stack row the client receives says whether the
//! spell is a copy no card represents. The projection is read from the row's
//! own object through `is_represented_by_a_card`, so it covers a copied spell,
//! a cast copy of a card, and neither a cast card nor an activated ability.

use std::ffi::OsStr;

use engine::database::card_db::CardDatabase;
use engine::game::derived_views::{derive_filtered_views, DerivedViews, StackEntryDisplay};
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, ExileLink, ExileLinkKind, GameState, StackEntry, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

use crate::support::shared_card_db as load_db;

const UPDATE_VAR: &str = "PHASE_UPDATE_STACK_COPY_FIXTURE";

/// The stack row and its derived display exactly as the client receives both.
#[derive(Clone)]
struct Row {
    entry: StackEntry,
    details: StackEntryDisplay,
}

/// A row of `state` as the seated viewer gets it: the client envelope derives
/// its `derived.stack_entry_details` from the viewer's filtered state.
fn row_of(state: &GameState, viewer: PlayerId, id: ObjectId) -> Row {
    let entry = state
        .stack
        .iter()
        .find(|entry| entry.id == id)
        .expect("the row is on the stack")
        .clone();
    let filtered = filter_state_for_viewer(state, viewer);
    let views: DerivedViews = derive_filtered_views(state, &filtered, Some(viewer));
    let details = views
        .stack_entry_details
        .get(&id)
        .expect("the row has a derived display")
        .clone();
    Row { entry, details }
}

fn wire_row(row: &Row) -> Value {
    json!({ "entry": &row.entry, "details": &row.details })
}

fn fund(runner: &mut GameRunner) {
    // Pays Bolt {R}, Reverberate {R}{R} and Isochron Scepter {2} in any order.
    for mana_type in [
        ManaType::Red,
        ManaType::Red,
        ManaType::Red,
        ManaType::Red,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(mana_type, ObjectId(0), false, vec![]));
    }
}

/// (a) Lightning Bolt cast as a card.
fn cast_card_row(db: &CardDatabase) -> Row {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    fund(&mut runner);

    runner.cast(bolt).target_player(P1).commit();
    let id = runner
        .state()
        .stack
        .back()
        .expect("the Bolt is on the stack")
        .id;
    row_of(runner.state(), P1, id)
}

fn pass_until_spell_copy(runner: &mut GameRunner, cast: &[ObjectId]) -> ObjectId {
    for _ in 0..20 {
        let found = runner.state().stack.iter().find_map(|entry| {
            (matches!(entry.kind, StackEntryKind::Spell { .. }) && !cast.contains(&entry.id))
                .then_some(entry.id)
        });
        if let Some(id) = found {
            return id;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes toward Reverberate's resolution");
    }
    panic!("Reverberate's copy never reached the stack");
}

/// (a) and (b): Lightning Bolt cast, then the same Bolt copied by Reverberate.
/// Returns the Bolt row and the copied spell row while both are on the stack.
fn reverberate_rows(db: &CardDatabase) -> (Row, Row) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let reverberate = scenario.add_real_card(P0, "Reverberate", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    fund(&mut runner);

    runner.cast(bolt).target_player(P1).commit();
    runner.cast(reverberate).target_object(bolt).commit();
    let copy_id = pass_until_spell_copy(&mut runner, &[bolt, reverberate]);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("keep the copy's target");
    (
        row_of(runner.state(), P1, bolt),
        row_of(runner.state(), P1, copy_id),
    )
}

fn link_imprinted_instant(runner: &mut GameRunner, scepter: ObjectId, imprint: ObjectId) {
    let state = runner.state_mut();
    assert_eq!(
        state.objects.get(&imprint).map(|object| object.zone),
        Some(Zone::Exile),
        "the imprinted card starts in exile"
    );
    state.exile_links.push(ExileLink {
        source_id: scepter,
        exiled_id: imprint,
        kind: ExileLinkKind::TrackedBySource,
        supplier: None,
    });
    state
        .tracked_object_sets
        .insert(TrackedSetId(0), vec![imprint]);
}

/// Passes priority and answers Scepter's prompts until its cast copy is on the stack.
fn drive_scepter_to_cast_copy(runner: &mut GameRunner) -> ObjectId {
    for _ in 0..80 {
        let cast = runner.state().stack.iter().find_map(|entry| {
            matches!(entry.kind, StackEntryKind::Spell { .. }).then_some(entry.id)
        });
        if let Some(id) = cast {
            return id;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the copy and cast");
            }
            WaitingFor::CopyRetarget { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("choose the cast copy's target");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected Isochron Scepter cast state: {other:?}"),
        }
    }
    panic!("Isochron Scepter's cast copy never reached the stack");
}

struct ScepterRows {
    ability: Row,
    cast_copy: Row,
}

/// (c) Lightning Bolt cast as a copy through Isochron Scepter, beside the
/// Scepter's own activated ability while it is on the stack.
fn scepter_rows(db: &CardDatabase) -> ScepterRows {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let scepter = scenario.add_real_card(P0, "Isochron Scepter", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    link_imprinted_instant(&mut runner, scepter, bolt);
    fund(&mut runner);

    runner
        .act(GameAction::ActivateAbility {
            source_id: scepter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Isochron Scepter's activation is legal");
    let ability_id = runner
        .state()
        .stack
        .iter()
        .find(|entry| {
            matches!(&entry.kind, StackEntryKind::ActivatedAbility { source_id, .. } if *source_id == scepter)
        })
        .expect("Scepter's activated ability is on the stack")
        .id;
    let ability = row_of(runner.state(), P1, ability_id);

    let copy_id = drive_scepter_to_cast_copy(&mut runner);
    let cast_copy = row_of(runner.state(), P1, copy_id);
    ScepterRows { ability, cast_copy }
}

#[test]
fn a_cast_card_is_not_a_copy() {
    let Some(db) = load_db() else {
        return;
    };
    let row = cast_card_row(db);
    assert!(
        matches!(row.entry.kind, StackEntryKind::Spell { .. }),
        "the cast Bolt is a spell row"
    );
    assert!(
        !row.details.is_copy,
        "a cast card is represented by its card"
    );
}

#[test]
fn a_copied_spell_is_a_copy_and_its_original_is_not() {
    let Some(db) = load_db() else {
        return;
    };
    let (original, copy) = reverberate_rows(db);
    assert!(
        !original.details.is_copy,
        "the Bolt that was cast is not a copy"
    );
    assert!(
        copy.details.is_copy,
        "the spell Reverberate copied is a copy"
    );
}

#[test]
fn a_cast_card_copy_is_a_copy_and_scepters_ability_is_not() {
    let Some(db) = load_db() else {
        return;
    };
    let rows = scepter_rows(db);
    assert!(
        matches!(
            rows.ability.entry.kind,
            StackEntryKind::ActivatedAbility { .. }
        ),
        "the Scepter's row is its activated ability"
    );
    assert!(
        !rows.ability.details.is_copy,
        "an activated ability of a spell's source is not a copy of a spell"
    );
    assert!(
        rows.cast_copy.details.is_copy,
        "the Bolt cast from the copy is a spell no card represents"
    );
}

/// Shared with the client via `fixtures/adapter-contract`. Set
/// `PHASE_UPDATE_STACK_COPY_FIXTURE=1` to rewrite the engine's projection.
#[test]
fn stack_copy_identity_matches_adapter_fixture() {
    let Some(db) = load_db() else {
        return;
    };
    let cast_card = cast_card_row(db);
    let (_, copied_spell) = reverberate_rows(db);
    let cast_card_copy = scepter_rows(db).cast_copy;

    let wire = json!({
        "cast_card": wire_row(&cast_card),
        "copied_spell": wire_row(&copied_spell),
        "cast_card_copy": wire_row(&cast_card_copy),
    });

    const PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/adapter-contract/stack_copy_identity.json"
    );
    if std::env::var_os(UPDATE_VAR).as_deref() == Some(OsStr::new("1")) {
        let mut text = serde_json::to_string_pretty(&wire).unwrap();
        text.push('\n');
        std::fs::write(PATH, text).expect("write stack copy identity adapter fixture");
    } else {
        let text = std::fs::read_to_string(PATH).expect("read stack copy identity adapter fixture");
        let expected: Value =
            serde_json::from_str(&text).expect("parse stack copy identity adapter fixture");
        pretty_assertions::assert_eq!(wire, expected, "regenerate with {UPDATE_VAR}=1");
    }
}
