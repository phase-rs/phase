//! CR 707.10 + CR 707.12: the stack row the client receives says whether the
//! spell is a copy no card represents. The projection is read from the row's
//! own object through `is_represented_by_a_card`, so it covers a copied spell,
//! a cast copy of a card, and neither a cast card nor an activated ability.

use std::ffi::OsStr;

use engine::database::card_db::CardDatabase;
use engine::game::derived_views::{
    derive_filtered_views, ClientGameStateRef, DerivedViews, StackEntryDisplay,
};
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::stack::stack_display_groups;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::TargetRef;
use engine::types::actions::{CastChoice, GameAction};
use engine::types::events::GameEvent;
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
    // Pays Bolt {R} and Reverberate {R}{R}, Isochron Scepter's {2} or Mizzix's Mastery {3}{R}.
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

/// CR 707.10 + CR 707.10c: copying a spell with no targets requires no
/// retarget decision, so the copy and Reverberate's departure share an update.
fn reverberate_copies_opt_copy(db: &CardDatabase) -> Value {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db);
    let first = scenario.add_real_card(P0, "Reverberate", Zone::Hand, db);
    let second = scenario.add_real_card(P0, "Reverberate", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    fund(&mut runner);
    let _ = runner.state_mut().add_mana_to_pool(
        P0,
        ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
    );

    runner.cast(opt).commit();
    runner.cast(first).target_object(opt).commit();
    let source_copy = pass_until_spell_copy(&mut runner, &[opt, first, second]);
    runner.cast(second).target_object(source_copy).commit();

    for _ in 0..20 {
        let before = runner.state().clone();
        let WaitingFor::Priority { player: actor, .. } = before.waiting_for else {
            panic!("expected priority before the second Reverberate resolved");
        };
        let result = runner
            .act(GameAction::PassPriority)
            .expect("priority passes toward the second Reverberate's resolution");
        let after = runner.state();
        let events = filter_events_for_viewer(&result.events, after, actor);
        let Some(arriving_copy) = events.iter().find_map(|event| match event {
            GameEvent::SpellCopied {
                object_id,
                original_id,
                ..
            } if *original_id == source_copy => Some(*object_id),
            _ => None,
        }) else {
            continue;
        };
        assert_eq!(before.stack.back().map(|entry| entry.id), Some(second));
        assert_eq!(
            after.stack.back().map(|entry| entry.id),
            Some(arriving_copy)
        );
        assert!(matches!(after.waiting_for, WaitingFor::Priority { .. }));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Graveyard, .. }
                if *object_id == second
        )));
        let groups = stack_display_groups(after);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1].member_ids, vec![source_copy, arriving_copy]);
        return json!({
            "before": ClientGameStateRef::wrap(&before, Some(actor)),
            "after": ClientGameStateRef::wrap(after, Some(actor)),
            "actor": actor,
            "events": events,
        });
    }
    panic!("the second Reverberate never copied the Opt copy");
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

/// Plays on, saying yes to every offer and aiming at P1, until a spell other than
/// `cards` has been cast and a player has priority with it on the stack.
fn drive_to_cast_copy(runner: &mut GameRunner, cards: &[ObjectId]) -> ObjectId {
    for _ in 0..40 {
        let state = runner.state();
        let cast = state.stack.iter().map(|entry| entry.id).find(|id| {
            !cards.contains(id)
                && state
                    .objects
                    .get(id)
                    .is_some_and(|object| object.cast_occurrence.is_some())
        });
        let action = match (state.waiting_for.clone(), cast) {
            (WaitingFor::Priority { .. }, Some(id)) => {
                let row = state.stack.iter().find(|entry| entry.id == id);
                let ability = row.and_then(StackEntry::ability);
                assert_eq!(
                    ability.map(|ability| ability.targets.clone()),
                    Some(vec![TargetRef::Player(P1)]),
                    "the cast copy has its target"
                );
                return id;
            }
            (WaitingFor::Priority { .. }, None) => GameAction::PassPriority,
            (WaitingFor::OptionalEffectChoice { .. }, _) => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            (WaitingFor::ChooseFromZoneChoice { cards, .. }, _) => {
                GameAction::SelectCards { cards }
            }
            (WaitingFor::CopyRetarget { .. } | WaitingFor::TargetSelection { .. }, _) => {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                }
            }
            (other, _) => panic!("unexpected prompt before the copy was cast: {other:?}"),
        };
        runner.act(action).expect("the answer is legal");
    }
    panic!("no copy was cast");
}

/// (d) Lightning Bolt cast as a copy through Mizzix's Mastery: a copy that is no token.
fn mastery_row(db: &CardDatabase) -> Row {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db);
    let mastery = scenario.add_real_card(P0, "Mizzix's Mastery", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    fund(&mut runner);

    runner.cast(mastery).target_objects(&[bolt]).commit();
    let copy_id = drive_to_cast_copy(&mut runner, &[bolt, mastery]);
    let copy = &runner.state().objects[&copy_id];
    assert!(copy.is_copy && !copy.is_token, "a card copy, not a token");
    row_of(runner.state(), P1, copy_id)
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

    let copy_id = drive_to_cast_copy(&mut runner, &[bolt]);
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
    assert!(
        mastery_row(db).details.is_copy,
        "so is a copy that is no token"
    );
}

/// CR 707.10 + CR 707.12: a card cast from hand and Garth One-Eye's cast
/// copy, equally paid and aimed at the same Sol Ring, agree on name, targets and
/// paid facts. Only the copy identity tells them apart: the display groups must
/// keep them in two rows of one, and only the copy carries `is_copy`.
#[test]
fn garths_disenchant_is_not_grouped_with_an_equally_paid_cast_one() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
    let garth = scenario.add_real_card(P0, "Garth One-Eye", Zone::Battlefield, db);
    let sol_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    // {1}{W} twice, each paid with one white and one colorless.
    for mana_type in [
        ManaType::White,
        ManaType::White,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(mana_type, ObjectId(0), false, vec![]));
    }

    runner.cast(disenchant).target_object(sol_ring).commit();
    let cast_id = runner
        .state()
        .stack
        .back()
        .expect("the cast Disenchant is on the stack")
        .id;

    runner
        .act(GameAction::ActivateAbility {
            source_id: garth,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Garth's tap ability is activatable");
    runner.resolve_top();
    runner
        .act(GameAction::ChooseOption {
            choice: "Disenchant".to_string(),
        })
        .expect("Disenchant is one of Garth's printed names");

    let copy_id = {
        let mut found = None;
        for _ in 0..24 {
            let state = runner.state();
            let copy = state
                .stack
                .iter()
                .find(|entry| {
                    entry.id != cast_id
                        && matches!(entry.kind, StackEntryKind::Spell { .. })
                        && state
                            .objects
                            .get(&entry.id)
                            .is_some_and(|object| object.is_copy)
                })
                .map(|entry| entry.id);
            let action = match (state.waiting_for.clone(), copy) {
                (WaitingFor::Priority { .. }, Some(id)) => {
                    found = Some(id);
                    break;
                }
                (WaitingFor::Priority { .. }, None) | (WaitingFor::ManaPayment { .. }, _) => {
                    GameAction::PassPriority
                }
                (WaitingFor::OptionalEffectChoice { .. }, _) => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                (WaitingFor::CastOffer { .. }, _) => GameAction::GraveyardPaidCastChoice {
                    choice: CastChoice::Cast,
                },
                (WaitingFor::TargetSelection { .. } | WaitingFor::CopyRetarget { .. }, _) => {
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(sol_ring)),
                    }
                }
                (other, _) => panic!("unexpected prompt before Garth's copy was cast: {other:?}"),
            };
            runner.act(action).expect("the answer is legal");
        }
        found.expect("Garth's Disenchant copy reached the stack")
    };

    let card = row_of(runner.state(), P1, cast_id);
    let copy = row_of(runner.state(), P1, copy_id);

    // Everything the display groups on, apart from the identity, is identical.
    assert_eq!(card.details.source_name, copy.details.source_name);
    assert_eq!(card.details.targets, copy.details.targets);
    assert_eq!(
        runner.state().stack_paid_facts.get(&cast_id),
        runner.state().stack_paid_facts.get(&copy_id),
        "both Disenchants were paid with the same mix of mana"
    );
    assert_eq!(card.details.paid, copy.details.paid);

    let filtered = filter_state_for_viewer(runner.state(), P1);
    let views: DerivedViews = derive_filtered_views(runner.state(), &filtered, Some(P1));
    assert_eq!(
        views.stack_display_groups.len(),
        2,
        "the copied spell must not coalesce with the card: {:?}",
        views.stack_display_groups
    );
    assert_eq!(views.stack_display_groups[0].member_ids, vec![cast_id]);
    assert_eq!(views.stack_display_groups[0].count, 1);
    assert_eq!(views.stack_display_groups[1].member_ids, vec![copy_id]);
    assert_eq!(views.stack_display_groups[1].count, 1);
    assert!(!views.stack_entry_details[&cast_id].is_copy);
    assert!(views.stack_entry_details[&copy_id].is_copy);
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
        "cast_card_copy_no_token": wire_row(&mastery_row(db)),
        "reverberate_copies_opt_copy": reverberate_copies_opt_copy(db),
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
