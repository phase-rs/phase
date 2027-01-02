//! CR 601.1a + CR 305.1 + CR 601.2a + CR 702.34a (#13260): Shadow of the
//! Goblin's "Whenever you play a land or cast a spell from anywhere other than
//! your hand" is one play-a-card trigger whose origin clause covers both the
//! land play and the cast. Through the whole-card parser the line used to split
//! at " or cast" into an origin-less `LandPlayed` half (firing on every land
//! played from hand) plus a `SpellCast` half.
//!
//! Every card under test is built from its verbatim Oracle text, or read from
//! the committed card fixture.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{OriginConstraint, PlayCastObject, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastingVariant, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SHADOW_VERBATIM: &str = "Unreliable Visions — At the beginning of your first main phase, discard a card. If you do, draw a card.\nUndying Vengeance — Whenever you play a land or cast a spell from anywhere other than your hand, this enchantment deals 1 damage to each opponent.";
const CRUCIBLE_OF_WORLDS: &str = "You may play lands from your graveyard.";
const THINK_TWICE: &str = "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn scenario_with_shadow() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shadow = scenario
        .add_enchantment_from_oracle(P0, "Shadow of the Goblin", SHADOW_VERBATIM)
        .id();
    // Library cards so Think Twice's draw never empties the library.
    for i in 0..3 {
        scenario.add_card_to_library_top(P0, &format!("Library Card {i}"));
    }
    (scenario, shadow)
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("the land is playable");
}

fn triggers_on_stack(state: &GameState, source: ObjectId) -> usize {
    state
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn fund(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .unwrap()
        .mana_pool;
    for m in mana {
        pool.add(ManaUnit::new(*m, ObjectId(0), false, vec![]));
    }
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .unwrap()
        .life
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack drained");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
}

/// W1: the full card through the card-data export's parse entry (ability-word
/// route) yields the phase trigger and ONE `PlayCard` trigger carrying the
/// non-hand origin — no `LandPlayed` / `SpellCast` halves.
#[test]
fn shadow_full_card_parses_one_play_card_trigger() {
    let parsed = parse_oracle_text(
        SHADOW_VERBATIM,
        "Shadow of the Goblin",
        &[],
        &["Enchantment".into()],
        &[],
    );
    assert!(
        parsed
            .triggers
            .iter()
            .all(|t| !matches!(t.mode, TriggerMode::LandPlayed | TriggerMode::SpellCast)),
        "got {:?}",
        parsed.triggers
    );
    assert_eq!(parsed.triggers.len(), 2, "got {:?}", parsed.triggers);
    assert!(parsed.triggers.iter().any(|t| t.mode == TriggerMode::Phase));
    let play = parsed
        .triggers
        .iter()
        .find(|t| t.mode == TriggerMode::PlayCard)
        .expect("one PlayCard trigger");
    assert_eq!(play.valid_target, Some(TargetFilter::Controller));
    assert_eq!(
        play.spell_cast_origin,
        OriginConstraint::NotEquals(Zone::Hand)
    );
    assert_eq!(play.play_cast_object, PlayCastObject::Spell);
}

/// CR 601.1a + CR 707.12 + CR 108.2: the committed card fixture carries Shadow
/// of the Goblin's "play a land or cast a spell" marker, equal to the parse
/// above, while Recycle's "Whenever you play a card" keeps the card-only
/// default. Read through the production fixture loader.
#[test]
fn shadow_fixture_row_carries_the_spell_marker() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let parsed = parse_oracle_text(
        SHADOW_VERBATIM,
        "Shadow of the Goblin",
        &[],
        &["Enchantment".into()],
        &[],
    );
    let parsed_play = parsed
        .triggers
        .iter()
        .find(|t| t.mode == TriggerMode::PlayCard)
        .expect("one parsed PlayCard trigger");
    let sole_play_card = |name: &str| {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the card fixture"));
        let plays: Vec<_> = face
            .triggers
            .iter()
            .filter(|t| t.mode == TriggerMode::PlayCard)
            .collect();
        assert_eq!(plays.len(), 1, "{name}: got {:?}", face.triggers);
        plays[0].clone()
    };
    let shadow = sole_play_card("Shadow of the Goblin");
    assert_eq!(shadow.play_cast_object, PlayCastObject::Spell);
    assert_eq!(
        shadow.spell_cast_origin,
        OriginConstraint::NotEquals(Zone::Hand)
    );
    assert_eq!(shadow.play_cast_object, parsed_play.play_cast_object);
    assert_eq!(shadow.spell_cast_origin, parsed_play.spell_cast_origin);
    let recycle = sole_play_card("Recycle");
    assert_eq!(recycle.play_cast_object, PlayCastObject::Card);
}

/// R1 + R3 + R4: a land played from hand and a spell cast from hand do not
/// trigger (the reported bug is the land half); a flashback cast from the
/// graveyard triggers exactly once and its trigger resolves ahead of the spell
/// (The Endstone ruling: the trigger resolves before the spell that caused it).
#[test]
fn hand_plays_do_not_trigger_but_flashback_cast_does() {
    let (mut scenario, shadow) = scenario_with_shadow();
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let instant = scenario
        .add_spell_to_hand(P0, "Plain Instant", true)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let think_twice = {
        let mut b = scenario.add_spell_to_graveyard(P0, "Think Twice", true);
        b.from_oracle_text(THINK_TWICE);
        b.id()
    };
    let mut runner = scenario.build();
    let p1_start = life(&runner, P1);

    // R1: land from hand — no trigger.
    play_land(&mut runner, forest);
    assert_eq!(runner.state().objects[&forest].zone, Zone::Battlefield);
    assert_eq!(triggers_on_stack(runner.state(), shadow), 0);
    runner.advance_until_stack_empty();
    assert_eq!(life(&runner, P1), p1_start, "land from hand must not ping");
    assert_settled(&runner);

    // R3: spell from hand — no trigger.
    let commit = runner.cast(instant).commit();
    assert_eq!(triggers_on_stack(commit.state(), shadow), 0);
    commit.resolve();
    assert_eq!(life(&runner, P1), p1_start, "cast from hand must not ping");
    assert_settled(&runner);

    // R4 (positive reach-guard): flashback {2}{U} from the graveyard.
    fund(
        &mut runner,
        P0,
        &[ManaType::Blue, ManaType::Colorless, ManaType::Colorless],
    );
    let commit = runner
        .cast(think_twice)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    assert_eq!(triggers_on_stack(commit.state(), shadow), 1);
    // CR 405.2: the trigger sits above the spell, so it resolves first.
    assert_eq!(
        commit.state().stack.back().map(|e| e.source_id),
        Some(shadow)
    );
    commit.resolve();
    assert_eq!(life(&runner, P1), p1_start - 1, "flashback cast pings once");
    assert_eq!(runner.state().objects[&think_twice].zone, Zone::Exile);
    assert_settled(&runner);
}

/// R2: a land played from the graveyard (Crucible of Worlds) triggers exactly
/// once — the PlayCard land half reads the origin from `LandPlayed.from_zone`.
#[test]
fn land_played_from_graveyard_triggers_once() {
    let (mut scenario, shadow) = scenario_with_shadow();
    scenario.add_artifact_from_oracle(P0, "Crucible of Worlds", CRUCIBLE_OF_WORLDS);
    let forest = scenario.add_land_to_graveyard(P0, "Forest").id();
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    let p1_start = life(&runner, P1);

    play_land(&mut runner, forest);
    assert_eq!(runner.state().objects[&forest].zone, Zone::Battlefield);
    assert_eq!(triggers_on_stack(runner.state(), shadow), 1);
    runner.advance_until_stack_empty();
    assert_eq!(life(&runner, P1), p1_start - 1);
    assert_settled(&runner);
}
