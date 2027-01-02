//! "Lose(s) all unspent mana" (Mana Short, and Worldpurge's third sentence).
//! Power Sink's runtime rows are in `unless_cost_zero_is_acknowledged.rs`.
//!
//! CR 106.4: a player whose mana pool empties "is said to lose this mana".

use std::collections::{BTreeMap, BTreeSet};

use engine::analysis::resource::ResourceAxis;
use engine::game::replacement::replacement_choice_waiting_for;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    EffectKind, QuantityModification, ReplacementDefinition, ReplacementPlayerScope,
};
use engine::types::actions::GameAction;
use engine::types::custom_format::old_school_93_94;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, StepEndManaScanEntry, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    ManaColor, ManaCost, ManaCostShard, ManaExpiry, ManaRestriction, ManaType, ManaUnit,
    StepEndManaAction, UnitDisposition,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::{ProposedEvent, ReplacementId};
use engine::types::replacements::ReplacementEvent;
use engine::types::replay::{ReplayHeader, ReplayLog, UNSPENT_MANA_CHOICE_FORMAT_VERSION};
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const MANA_SHORT: &str =
    "Tap all lands target player controls and that player loses all unspent mana.";
const UPWELLING: &str = "Players don't lose unspent mana as steps and phases end.";
const HORIZON_STONE: &str = "If you would lose unspent mana, that mana becomes colorless instead.";
const OMNATH_LOCUS_OF_ALL: &str = "If you would lose unspent mana, that mana becomes black instead.\nAt the beginning of your first main phase, look at the top card of your library. You may reveal that card if it has three or more colored mana symbols in its mana cost. If you do, add three mana in any combination of its colors and put it into your hand. If you don't reveal it, put it into your hand.";
const OZAI: &str = "Trample, firebending 4, haste\nIf you would lose unspent mana, that mana becomes red instead.\nOzai has flying and indestructible as long as you have six or more unspent mana.";
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";
const DONATE: &str = "Target player gains control of target permanent you control.";
const VEDALKEN_ORRERY: &str = "You may cast spells as though they had flash.";
const MOX_SAPPHIRE: &str = "{T}: Add {U}.";
const OMNATH_LOCUS_OF_MANA: &str = "You don't lose unspent green mana as steps and phases end.\nOmnath gets +1/+1 for each unspent green mana you have.";
const THE_LAST_AGNI_KAI: &str = "Target creature you control fights target creature an opponent controls. If the creature the opponent controls is dealt excess damage this way, add that much {R}.\nUntil end of turn, you don't lose unspent red mana as steps and phases end.";
const YURLOK: &str = "Vigilance\nA player losing unspent mana causes that player to lose that much life.\n{1}, {T}: Each player adds {B}{R}{G}.";
const MAZE_OF_ITH: &str = "{T}: Untap target attacking creature. Prevent all combat damage that would be dealt to and dealt by that creature this turn.";
const SHOCK: &str = "Shock deals 2 damage to any target.";

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(9_999), false, vec![]); count]
}

fn pool(runner: &GameRunner, player: PlayerId) -> Vec<ManaType> {
    runner.state().players[player.0 as usize]
        .mana_pool
        .units()
        .map(|unit| unit.color)
        .collect()
}

/// A two-player main phase with Mana Short in P0's hand.
fn mana_short_board() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mana Short", true, MANA_SHORT)
        .id();
    (scenario, spell)
}

fn cast_at_p1(runner: &mut GameRunner, spell: ObjectId) -> CastOutcome {
    runner.cast(spell).target_player(P1).resolve()
}

fn advance_one_phase(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    engine::game::turns::advance_phase(runner.state_mut(), &mut events);
    events
}

fn units_lost(events: &[GameEvent], player: PlayerId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::ManaPoolEmptied { player_id, .. } if *player_id == player)
        })
        .count()
}

/// The instruction reports its mana, not an `EffectResolved` row, so a loss that pauses
/// and one that doesn't read the same in the log.
fn assert_no_completion_row(events: &[GameEvent]) {
    assert!(!events.iter().any(|event| matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::LoseUnspentMana,
            ..
        }
    )));
}

fn life_changes(events: &[GameEvent], player: PlayerId) -> Vec<i32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *player_id == player => Some(*amount),
            _ => None,
        })
        .collect()
}

fn assert_finished(runner: &GameRunner, spell: ObjectId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution completes, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().pending_phase_transition_progress.is_none());
}

fn replacement_index(runner: &GameRunner, chooser: PlayerId, description: &str) -> usize {
    replacement_index_of(runner, chooser, 2, description)
}

fn replacement_index_of(
    runner: &GameRunner,
    chooser: PlayerId,
    count: usize,
    description: &str,
) -> usize {
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(*player, chooser);
            assert_eq!(candidates.len(), count, "{candidates:?}");
            candidates
                .iter()
                .position(|candidate| candidate.description.contains(description))
                .unwrap_or_else(|| panic!("no {description:?} candidate in {candidates:?}"))
        }
        other => panic!("expected a replacement choice, got {other:?}"),
    }
}

/// CR 106.4 + CR 608.2c: the targeted player, and only that player, loses the mana.
/// Ruling: "It even taps lands that do not produce mana."
#[test]
fn mana_short_taps_the_targets_lands_and_empties_their_pool() {
    let (mut scenario, spell) = mana_short_board();
    scenario.with_mana_pool(P0, mana(ManaType::Red, 2));
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 1));
    scenario.with_mana_pool(P1, mana(ManaType::Green, 1));
    let caster_land = scenario.add_basic_land(P0, ManaColor::Red);
    let island = scenario.add_basic_land(P1, ManaColor::Blue);
    let maze = scenario
        .add_land_from_oracle(P1, "Maze of Ith", MAZE_OF_ITH)
        .id();
    let mut runner = scenario.build();

    let outcome = cast_at_p1(&mut runner, spell);

    assert_eq!(units_lost(outcome.events(), P1), 2);
    assert_eq!(units_lost(outcome.events(), P0), 0);
    assert_finished(&runner, spell);
    assert!(pool(&runner, P1).is_empty());
    assert_eq!(pool(&runner, P0), vec![ManaType::Red; 2]);
    assert!(runner.state().objects[&island].tapped);
    assert!(runner.state().objects[&maze].tapped);
    assert!(!runner.state().objects[&caster_land].tapped);
}

/// Ruling: "If you play Mana Short in response to a spell, it will have no effect
/// on that spell since the mana has already been paid."
#[test]
fn mana_already_spent_on_a_spell_is_not_affected() {
    let (mut scenario, spell) = mana_short_board();
    scenario.with_mana_pool(P1, mana(ManaType::Red, 1));
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 1));
    let shock = scenario
        .add_spell_to_hand_from_oracle(P1, "Shock", true, SHOCK)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    let mut response = runner.cast(shock).target_player(P0).commit();
    assert_eq!(
        response.state().players[1].mana_pool.total(),
        1,
        "Shock was paid from the pool"
    );
    response
        .act(GameAction::PassPriority)
        .expect("P1 passes back to P0");
    let mana_short = response.cast(spell).target_player(P1).commit();
    assert_eq!(mana_short.state().stack.len(), 2);
    runner.resolve_top();

    assert!(
        pool(&runner, P1).is_empty(),
        "the leftover blue mana is lost"
    );
    assert_eq!(runner.state().stack.len(), 1, "Shock is still on the stack");
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), 18, "Shock still resolves");
}

/// Upwelling protects mana only "as steps and phases end"; an instruction is
/// another event.
#[test]
fn a_retain_static_does_not_stop_an_instructions_loss() {
    let (mut scenario, spell) = mana_short_board();
    scenario.add_enchantment_from_oracle(P1, "Upwelling", UPWELLING);
    scenario.with_mana_pool(P1, mana(ManaType::Green, 2));
    let mut runner = scenario.build();

    advance_one_phase(&mut runner);
    assert_eq!(
        pool(&runner, P1),
        vec![ManaType::Green; 2],
        "Upwelling keeps the mana at a phase end"
    );

    cast_at_p1(&mut runner, spell);

    assert_finished(&runner, spell);
    assert!(pool(&runner, P1).is_empty());
}

/// Klauth, Unrivaled Ancient: "Until end of turn, you don't lose this mana as steps
/// and phases end." The marker those units carry does not stop an instruction.
#[test]
fn mana_kept_until_end_of_turn_is_lost_to_an_instruction() {
    let (mut scenario, spell) = mana_short_board();
    let mut units = mana(ManaType::Red, 2);
    for unit in &mut units {
        unit.expiry = Some(ManaExpiry::EndOfTurn);
    }
    scenario.with_mana_pool(P1, units);
    let mut runner = scenario.build();

    advance_one_phase(&mut runner);
    assert_eq!(
        pool(&runner, P1),
        vec![ManaType::Red; 2],
        "the units survive a phase end"
    );

    cast_at_p1(&mut runner, spell);

    assert_finished(&runner, spell);
    assert!(pool(&runner, P1).is_empty());
}

/// The Last Agni Kai: "Until end of turn, you don't lose unspent red mana as steps and
/// phases end." The rule the spell leaves behind doesn't stop an instruction either.
#[test]
fn mana_a_resolved_spell_retains_is_lost_to_an_instruction() {
    let (mut scenario, spell) = mana_short_board();
    let agni_kai = scenario
        .add_spell_to_hand_from_oracle(P0, "The Last Agni Kai", false, THE_LAST_AGNI_KAI)
        .id();
    let fighter = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let victim = scenario.add_creature(P1, "Raging Goblin", 1, 1).id();
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 1));
    let mut runner = scenario.build();

    runner
        .cast(agni_kai)
        .target_objects(&[fighter, victim])
        .resolve();
    assert_eq!(
        pool(&runner, P0),
        [ManaType::Blue, ManaType::Red, ManaType::Red],
        "two excess damage adds two red mana"
    );
    advance_one_phase(&mut runner);
    assert_eq!(
        pool(&runner, P0),
        vec![ManaType::Red; 2],
        "only the red mana is kept at a phase end"
    );

    let outcome = runner.cast(spell).target_player(P0).resolve();

    assert_eq!(units_lost(outcome.events(), P0), 2);
    assert_finished(&runner, spell);
    assert!(pool(&runner, P0).is_empty());
}

/// CR 614.1a + CR 614.6: Horizon Stone replaces the loss; the mana keeps its
/// spending restriction.
#[test]
fn a_transform_static_recolors_the_mana_instead() {
    let (mut scenario, spell) = mana_short_board();
    scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
    scenario.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(
                ManaType::Red,
                ObjectId(9_999),
                false,
                vec![ManaRestriction::OnlyForSpell]
            );
            2
        ],
    );
    let island = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();

    let outcome = cast_at_p1(&mut runner, spell);

    assert_eq!(units_lost(outcome.events(), P1), 0);
    assert_finished(&runner, spell);
    assert!(
        runner.state().objects[&island].tapped,
        "Mana Short resolved"
    );
    assert_eq!(pool(&runner, P1), vec![ManaType::Colorless; 2]);
    assert!(runner.state().players[1]
        .mana_pool
        .units()
        .all(|unit| unit.restrictions == vec![ManaRestriction::OnlyForSpell]));
}

/// CR 616.1 + CR 614.5: with two applicable replacements the player losing the mana
/// chooses one, and the changed mana is no longer being lost.
#[test]
fn two_transform_statics_prompt_the_losing_player_once() {
    for (description, color) in [
        ("colorless", ManaType::Colorless),
        ("black", ManaType::Black),
    ] {
        let (mut scenario, spell) = mana_short_board();
        scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
        scenario.add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL);
        scenario.with_mana_pool(P1, mana(ManaType::Red, 2));
        let mut runner = scenario.build();

        let outcome = cast_at_p1(&mut runner, spell);
        let mut events = outcome.events().to_vec();
        let index = replacement_index(&runner, P1, description);
        assert_eq!(
            pool(&runner, P1),
            vec![ManaType::Red; 2],
            "nothing applies before the choice"
        );
        let resumed = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the replacement");
        events.extend(resumed.events);

        assert_finished(&runner, spell);
        assert_eq!(pool(&runner, P1), vec![color; 2]);
        assert_eq!(units_lost(&events, P1), 0);
        assert_no_completion_row(&events);
    }
}

fn concede(runner: &mut GameRunner, player: PlayerId) {
    engine::game::engine::apply(
        runner.state_mut(),
        player,
        GameAction::Concede { player_id: player },
    )
    .expect("a player may concede at any time");
}

/// CR 800.4a + CR 616.1: P1 controls P2's Horizon Stone, as after a Donate. When P2 leaves
/// during P1's choice the Stone leaves too, so Omnath's replacement is the only one left
/// and applies without another prompt.
#[test]
fn a_departed_players_replacement_does_not_apply_to_an_instructions_loss() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mana Short", true, MANA_SHORT)
        .id();
    let stone = scenario
        .add_artifact_from_oracle(P2, "Horizon Stone", HORIZON_STONE)
        .controlled_by(P1)
        .id();
    scenario.add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL);
    scenario.with_mana_pool(P1, mana(ManaType::Red, 2));
    let mut runner = scenario.build();

    cast_at_p1(&mut runner, spell);
    replacement_index(&runner, P1, "colorless");
    concede(&mut runner, P2);

    assert!(!runner.state().battlefield.contains(&stone));
    assert_finished(&runner, spell);
    assert_eq!(pool(&runner, P1), vec![ManaType::Black; 2]);
}

/// CR 800.4a: when the player losing the mana leaves during that choice, the loss goes with
/// them and none of its replacements stay behind.
#[test]
fn the_losing_players_departure_ends_the_loss() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mana Short", true, MANA_SHORT)
        .id();
    scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
    scenario.add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL);
    scenario.with_mana_pool(P1, mana(ManaType::Red, 2));
    let mut runner = scenario.build();

    cast_at_p1(&mut runner, spell);
    replacement_index(&runner, P1, "colorless");
    assert_eq!(runner.state().pending_step_end_mana_handlers.len(), 2);
    concede(&mut runner, P1);

    assert_finished(&runner, spell);
    assert!(runner.state().pending_step_end_mana_handlers.is_empty());
}

/// P1's phase-end choice on the board of [`retained_green_main_phase`].
fn retained_green_board(departing: &str) -> GameRunner {
    let mut runner = retained_green_main_phase(departing);
    advance_one_phase(&mut runner);
    runner
}

/// Horizon Stone, Omnath, Locus of All and Omnath, Locus of Mana in a main phase, with a green
/// and a red mana floating. P1 controls all three, but `departing` belongs to P2.
fn retained_green_main_phase(departing: &str) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let owner = |name| if name == departing { P2 } else { P1 };
    scenario
        .add_artifact_from_oracle(owner("Horizon Stone"), "Horizon Stone", HORIZON_STONE)
        .controlled_by(P1);
    scenario
        .add_creature_from_oracle(
            owner("Omnath, Locus of Mana"),
            "Omnath, Locus of Mana",
            1,
            1,
            OMNATH_LOCUS_OF_MANA,
        )
        .controlled_by(P1);
    scenario.add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL);
    scenario.with_mana_pool(P1, mana(ManaType::Green, 1));
    scenario.with_mana_pool(P1, mana(ManaType::Red, 1));
    scenario.build()
}

fn assert_combat_begins(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().phase, Phase::BeginCombat);
}

/// CR 101.2 + CR 614.17c: P1 can't lose the green mana, so no choice is about it. The two
/// "becomes" replacements are offered for the red mana, and either leaves the green alone.
#[test]
fn mana_that_cant_be_lost_is_not_offered_to_a_replacement() {
    for (description, color) in [
        ("colorless", ManaType::Colorless),
        ("black", ManaType::Black),
    ] {
        let mut runner = retained_green_board("Horizon Stone");
        let index = replacement_index(&runner, P1, description);
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the replacement for the red mana");
        assert_combat_begins(&runner);
        assert_eq!(pool(&runner, P1), [ManaType::Green, color]);
    }
}

/// CR 800.4a + CR 616.1: when Horizon Stone leaves with its owner during that choice, only
/// Omnath, Locus of All still replaces the loss of the red mana. The phase goes on with
/// green and black mana and without another choice.
#[test]
fn a_departure_at_a_phase_end_leaves_the_retained_mana_alone() {
    let mut runner = retained_green_board("Horizon Stone");
    replacement_index(&runner, P1, "colorless");
    concede(&mut runner, P2);

    assert_combat_begins(&runner);
    assert_eq!(pool(&runner, P1), [ManaType::Green, ManaType::Black]);
}

/// CR 614.17a + CR 800.4a: the mana isn't lost until the choice is made, so green mana that
/// Omnath, Locus of Mana no longer protects is changed with the rest.
#[test]
fn mana_whose_protection_departs_is_lost_with_the_rest() {
    let mut runner = retained_green_board("Omnath, Locus of Mana");
    replacement_index(&runner, P1, "colorless");
    concede(&mut runner, P2);

    let index = replacement_index(&runner, P1, "colorless");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the replacement for both mana");
    assert_combat_begins(&runner);
    assert_eq!(pool(&runner, P1), vec![ManaType::Colorless; 2]);
}

/// CR 614.17c: a game saved while this choice was open, before "you don't lose unspent mana"
/// left the menu, still lists it as a third entry over mana about to be lost. The state here
/// is built in that shape. Whichever entry is answered first, and also when a player leaves
/// after it, the green mana is kept and only the red mana changes.
#[test]
fn a_choice_saved_with_a_retention_entry_still_keeps_that_mana() {
    let saved = || {
        let mut runner = retained_green_board("Horizon Stone");
        let state = runner.state_mut();
        let source = *state
            .battlefield
            .iter()
            .find(|id| state.objects[*id].name == "Omnath, Locus of Mana")
            .expect("Omnath, Locus of Mana is on the battlefield");
        state
            .pending_step_end_mana_handlers
            .push(StepEndManaScanEntry {
                source,
                controller: P1,
                filter: Some(ManaColor::Green),
                action: StepEndManaAction::Retain,
                description: "You don't lose unspent green mana".to_string(),
            });
        let pending = state.pending_replacement.as_mut().expect("the open choice");
        pending.candidates.push(ReplacementId {
            source: ObjectId(0),
            index: 2,
        });
        let ProposedEvent::EmptyManaPool { units, .. } = &mut pending.proposed else {
            panic!("the open choice is about unspent mana");
        };
        for unit in units {
            unit.disposition = UnitDisposition::Drop;
        }
        state.waiting_for = replacement_choice_waiting_for(P1, state);
        runner
    };

    let mut runner = saved();
    let index = replacement_index_of(&runner, P1, 3, "colorless");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("answer with Horizon Stone");
    assert_combat_begins(&runner);
    assert_eq!(pool(&runner, P1), [ManaType::Green, ManaType::Colorless]);

    let mut runner = saved();
    let index = replacement_index_of(&runner, P1, 3, "green");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("answer with the retention entry");
    replacement_index(&runner, P1, "colorless");
    concede(&mut runner, P2);
    assert_combat_begins(&runner);
    assert_eq!(pool(&runner, P1), [ManaType::Green, ManaType::Black]);
}

/// A game recorded from a main phase to its end, where a choice about unspent mana opens.
struct ManaChoiceRecording {
    runner: GameRunner,
    initial: GameState,
    log: ReplayLog,
}

impl ManaChoiceRecording {
    fn new(runner: GameRunner) -> Self {
        let initial = runner.state().clone();
        let log = ReplayLog::new(ReplayHeader {
            format_config: initial.format_config.clone(),
            match_config: initial.match_config,
            player_count: initial.players.len().try_into().unwrap(),
            first_player: Some(0),
            seed: initial.rng_seed,
            deck_data: None,
            accepted_registrations: None,
        });
        let mut recording = Self {
            runner,
            initial,
            log,
        };
        for _ in 0..recording.initial.players.len() {
            let holder = recording.runner.state().waiting_for.acting_player();
            recording.act(holder.expect("a priority holder"), GameAction::PassPriority);
        }
        recording
    }

    /// Records `action` and returns its index.
    fn act(&mut self, actor: PlayerId, action: GameAction) -> u32 {
        engine::game::engine::apply(self.runner.state_mut(), actor, action.clone())
            .expect("a legal action");
        self.log.push_action(actor, action);
        self.log.actions.len() as u32 - 1
    }

    fn player(&self, version: u32) -> ReplayPlayer {
        let mut log = self.log.clone();
        log.format_version = Some(version);
        ReplayPlayer::from_test_checkpoint(log, self.initial.clone())
    }

    /// A recording made in format `version` replays to the same game.
    fn assert_replays(&self, version: u32) {
        let mut player = self.player(version);
        let replayed = player.seek(player.len()).expect("the recording replays");
        let live = self.runner.state();
        for (replayed, live) in replayed.players.iter().zip(&live.players) {
            assert_eq!(replayed.mana_pool, live.mana_pool);
        }
        assert_eq!(replayed.waiting_for, live.waiting_for);
        assert_eq!(replayed.phase, live.phase);
    }

    /// Only a recording in the current format replays. An older one replays up to `index`,
    /// where its choice had other options.
    fn assert_older_refused_at(&self, index: u32) {
        self.assert_replays(UNSPENT_MANA_CHOICE_FORMAT_VERSION);

        let mut older = self.player(UNSPENT_MANA_CHOICE_FORMAT_VERSION - 1);
        older.seek(index).expect("the actions before it replay");
        let error = older.seek(index + 1).expect_err("the options changed");
        assert!(
            matches!(&error, ReplayError::Desync { index: at, message }
                if *at == index
                    && message.contains(&format!("version {UNSPENT_MANA_CHOICE_FORMAT_VERSION}"))),
            "{error:?}"
        );
    }
}

/// CR 614.17c: recorded when the green mana's protection was still one of the options, the same
/// index names another replacement today.
#[test]
fn an_older_recording_stops_at_a_choice_that_offered_the_protected_mana() {
    let mut recording = ManaChoiceRecording::new(retained_green_main_phase("Horizon Stone"));
    let opened = recording.log.actions.len() as u32 - 1;
    let index = replacement_index(&recording.runner, P1, "black");
    recording.act(P1, GameAction::ChooseReplacement { index });
    assert_eq!(
        pool(&recording.runner, P1),
        [ManaType::Green, ManaType::Black]
    );
    recording.assert_older_refused_at(opened);
}

/// Omnath, Locus of Mana and Horizon Stone in P1's play, with one floating mana.
fn omnath_and_stone_with(color: ManaType) -> ManaChoiceRecording {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Omnath, Locus of Mana", 1, 1, OMNATH_LOCUS_OF_MANA);
    scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
    scenario.with_mana_pool(P1, mana(color, 1));
    let recording = ManaChoiceRecording::new(scenario.build());
    assert_combat_begins(&recording.runner);
    recording
}

/// CR 614.17c: with only protected mana, the choice an older game asked never opens today. The
/// recording stops there, even when nothing follows, instead of running on.
#[test]
fn an_older_recording_stops_where_its_choice_no_longer_opens() {
    let recording = omnath_and_stone_with(ManaType::Green);
    assert_eq!(pool(&recording.runner, P1), [ManaType::Green]);
    recording.assert_older_refused_at(recording.log.actions.len() as u32 - 1);
}

/// Red mana is not protected, so an older game asked nothing either.
#[test]
fn an_older_recording_without_protected_mana_replays() {
    let recording = omnath_and_stone_with(ManaType::Red);
    assert_eq!(pool(&recording.runner, P1), [ManaType::Colorless]);
    recording.assert_replays(UNSPENT_MANA_CHOICE_FORMAT_VERSION - 1);
}

/// A phase end at which P1 chooses between Horizon Stone and Omnath, Locus of All, with no
/// protected mana. An older game asked the same.
fn unchanged_choice(mut scenario: GameScenario, stone_owner: PlayerId) -> ManaChoiceRecording {
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_artifact_from_oracle(stone_owner, "Horizon Stone", HORIZON_STONE)
        .controlled_by(P1);
    scenario.add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL);
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 1));
    let recording = ManaChoiceRecording::new(scenario.build());
    replacement_index(&recording.runner, P1, "colorless");
    recording
}

#[test]
fn an_older_answer_to_an_unchanged_choice_replays() {
    let mut recording = unchanged_choice(GameScenario::new_n_player(3, 42), P1);
    let index = replacement_index(&recording.runner, P1, "black");
    recording.act(P1, GameAction::ChooseReplacement { index });
    assert_eq!(pool(&recording.runner, P1), [ManaType::Black]);
    recording.assert_replays(UNSPENT_MANA_CHOICE_FORMAT_VERSION - 1);
}

/// CR 800.4a: the choice leaves with the player making it, as it did in an older game.
#[test]
fn an_older_concession_by_the_choosing_player_replays() {
    let mut recording = unchanged_choice(GameScenario::new_n_player(3, 42), P1);
    recording.act(P1, GameAction::Concede { player_id: P1 });
    let state = recording.runner.state();
    assert!(state.pending_step_end_mana_handlers.is_empty());
    recording.assert_replays(UNSPENT_MANA_CHOICE_FORMAT_VERSION - 1);
}

/// CR 104.2a: with one player left the game is over, whatever the choice would hold.
#[test]
fn an_older_concession_that_ends_the_game_replays() {
    let mut recording = unchanged_choice(GameScenario::new(), P0);
    recording.act(P0, GameAction::Concede { player_id: P0 });
    assert!(matches!(
        recording.runner.state().waiting_for,
        WaitingFor::GameOver { .. }
    ));
    recording.assert_replays(UNSPENT_MANA_CHOICE_FORMAT_VERSION - 1);
}

/// CR 800.4a: an older recording kept the replacements of a player who left during the choice.
/// It replays past a concession that changes no option, and stops at the one that does.
#[test]
fn an_older_recording_stops_when_a_departure_changes_the_choice() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_artifact_from_oracle(P2, "Horizon Stone", HORIZON_STONE)
        .controlled_by(P1);
    scenario.add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL);
    scenario.add_creature_from_oracle(P1, "Ozai, the Phoenix King", 7, 7, OZAI);
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 1));
    let mut recording = ManaChoiceRecording::new(scenario.build());
    for description in ["colorless", "black", "red"] {
        replacement_index_of(&recording.runner, P1, 3, description);
    }

    recording.act(P3, GameAction::Concede { player_id: P3 });
    replacement_index_of(&recording.runner, P1, 3, "colorless");
    let changed = recording.act(P2, GameAction::Concede { player_id: P2 });
    let index = replacement_index(&recording.runner, P1, "red");
    recording.act(P1, GameAction::ChooseReplacement { index });
    assert_eq!(pool(&recording.runner, P1), [ManaType::Red]);
    recording.assert_older_refused_at(changed);
}

fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            _ => runner
                .act(GameAction::PassPriority)
                .expect("the priority holder passes"),
        };
    }
    panic!("{player:?} never got priority");
}

/// CR 616.1 + CR 614.5: a replacement that stops applying during the choice and later applies
/// again is offered again, because it has not modified the event.
///
/// Omnath is P1's. P3 and then P2 enchant it with Control Magic, and P2 donates the newer
/// Aura to P1, so P1 controls Omnath. When P2 leaves, the older Aura gives Omnath to P3; when
/// P3 leaves too, it is P1's again.
#[test]
fn a_replacement_that_applies_again_is_offered_again() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mana Short", true, MANA_SHORT)
        .id();
    let omnath = scenario
        .add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL)
        .id();
    scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
    scenario.add_creature_from_oracle(P1, "Ozai, the Phoenix King", 7, 7, OZAI);
    let mox = scenario
        .add_artifact_from_oracle(P1, "Mox Sapphire", MOX_SAPPHIRE)
        .id();
    let auras = [P3, P2].map(|player| {
        scenario.add_artifact_from_oracle(player, "Vedalken Orrery", VEDALKEN_ORRERY);
        let aura = scenario
            .add_enchantment_to_hand_from_oracle(player, "Control Magic", "")
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant"], CONTROL_MAGIC)
            .id();
        (player, aura)
    });
    let donate = scenario
        .add_spell_to_hand_from_oracle(P2, "Donate", false, DONATE)
        .id();
    let mut runner = scenario.build();

    for (player, aura) in auras {
        pass_priority_to(&mut runner, player);
        runner.cast(aura).target_object(omnath).resolve();
        assert_eq!(runner.state().objects[&omnath].controller, player);
    }
    pass_priority_to(&mut runner, P2);
    runner
        .cast(donate)
        .target_player(P1)
        .target_object(auras[1].1)
        .resolve();
    assert_eq!(runner.state().objects[&omnath].controller, P1);

    pass_priority_to(&mut runner, P0);
    runner.cast(spell).target_player(P1).commit();
    pass_priority_to(&mut runner, P1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: mox,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 adds blue mana in response");
    assert_eq!(pool(&runner, P1), [ManaType::Blue]);
    runner.resolve_top();
    for description in ["black", "colorless", "red"] {
        replacement_index_of(&runner, P1, 3, description);
    }

    concede(&mut runner, P2);
    assert_eq!(runner.state().objects[&omnath].controller, P3);
    for description in ["colorless", "red"] {
        replacement_index(&runner, P1, description);
    }

    concede(&mut runner, P3);
    assert_eq!(runner.state().objects[&omnath].controller, P1);
    for description in ["colorless", "red"] {
        replacement_index_of(&runner, P1, 3, description);
    }
    let index = replacement_index_of(&runner, P1, 3, "black");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the replacement that applies again");
    assert_finished(&runner, spell);
    assert_eq!(pool(&runner, P1), [ManaType::Black]);
}

/// CR 616.1 + CR 800.4a: one departure can take a replacement out of the choice and bring
/// another in. The number of options stays the same, and the new one is offered.
///
/// P2 enchants P1's Omnath with Control Magic, and P1 controls P2's Horizon Stone.
#[test]
fn a_departure_that_swaps_an_option_offers_the_new_one() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mana Short", true, MANA_SHORT)
        .id();
    scenario
        .add_artifact_from_oracle(P2, "Horizon Stone", HORIZON_STONE)
        .controlled_by(P1);
    scenario.add_creature_from_oracle(P1, "Ozai, the Phoenix King", 7, 7, OZAI);
    let omnath = scenario
        .add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL)
        .id();
    let mox = scenario
        .add_artifact_from_oracle(P1, "Mox Sapphire", MOX_SAPPHIRE)
        .id();
    scenario.add_artifact_from_oracle(P2, "Vedalken Orrery", VEDALKEN_ORRERY);
    let aura = scenario
        .add_enchantment_to_hand_from_oracle(P2, "Control Magic", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], CONTROL_MAGIC)
        .id();
    let mut runner = scenario.build();
    pass_priority_to(&mut runner, P2);
    runner.cast(aura).target_object(omnath).resolve();

    pass_priority_to(&mut runner, P0);
    runner.cast(spell).target_player(P1).commit();
    pass_priority_to(&mut runner, P1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: mox,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 adds blue mana in response");
    runner.resolve_top();
    for description in ["colorless", "red"] {
        replacement_index(&runner, P1, description);
    }

    concede(&mut runner, P2);
    replacement_index(&runner, P1, "red");
    let index = replacement_index(&runner, P1, "black");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the replacement that came back");
    assert_finished(&runner, spell);
    assert_eq!(pool(&runner, P1), [ManaType::Black]);
}

/// Yurlok ruling: "Multiple Yurloks on the battlefield won't cause additional life
/// loss." Transformed mana is not lost, so it costs no life.
#[test]
fn yurlok_costs_life_equal_to_the_mana_lost() {
    for (yurloks, horizon_stone, expected_life) in [
        (&[P0][..], false, 17),
        (&[P0, P1][..], false, 17),
        (&[P0][..], true, 20),
    ] {
        let (mut scenario, spell) = mana_short_board();
        for controller in yurloks {
            scenario.add_creature_from_oracle(*controller, "Yurlok of Scorch Thrash", 4, 4, YURLOK);
        }
        if horizon_stone {
            scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
        }
        scenario.with_mana_pool(P1, mana(ManaType::Green, 3));
        let mut runner = scenario.build();

        cast_at_p1(&mut runner, spell);

        assert_finished(&runner, spell);
        assert_eq!(runner.life(P1), expected_life);
        assert_eq!(runner.life(P0), 20);
        let expected_pool = if horizon_stone {
            vec![ManaType::Colorless; 3]
        } else {
            Vec::new()
        };
        assert_eq!(pool(&runner, P1), expected_pool);
    }
}

/// CR 616.1: Yurlok's life loss can itself pause on a replacement order, inside the
/// resolution and with no step ending.
///
/// The two replacements are synthetic. Printed cards can compete to replace a life
/// loss (Bloodletter of Aclazotz: "If an opponent would lose life during your turn,
/// they lose twice that much life instead."; Lich's Duel Mastery: "If you would lose
/// life, instead put one of your shields into your hand. If you can't, sacrifice
/// Lich's Duel Mastery."), but that pair ends with no life lost, and the printed
/// doublers commute. The nearest printed card is Bloodletter of Aclazotz.
#[test]
fn yurloks_life_loss_can_pause_and_finish_the_resolution_once() {
    let (mut scenario, spell) = mana_short_board();
    scenario.add_creature_from_oracle(P0, "Yurlok of Scorch Thrash", 4, 4, YURLOK);
    let opponent_loss = |modification, description: &str| {
        let mut definition = ReplacementDefinition::new(ReplacementEvent::LoseLife)
            .quantity_modification(modification)
            .description(description.to_string());
        definition.valid_player = Some(ReplacementPlayerScope::Opponent);
        definition
    };
    scenario
        .add_creature(P0, "Life Loss Replacements", 1, 1)
        .with_replacement_definition(opponent_loss(QuantityModification::DOUBLE, "Double"))
        .with_replacement_definition(opponent_loss(
            QuantityModification::Plus { value: 1 },
            "Plus one",
        ));
    scenario.with_mana_pool(P1, mana(ManaType::Black, 1));
    let mut runner = scenario.build();

    let outcome = cast_at_p1(&mut runner, spell);
    let mut events = outcome.events().to_vec();
    let index = replacement_index(&runner, P1, "Double");
    assert!(runner.state().pending_phase_transition_progress.is_none());
    assert_eq!(runner.life(P1), 20);
    let resumed = runner
        .act(GameAction::ChooseReplacement { index })
        .expect("the choice finishes the resolution");
    events.extend(resumed.events);

    // (1 * 2) + 1 = 3 life.
    assert_finished(&runner, spell);
    assert_eq!(runner.life(P1), 17);
    assert_eq!(life_changes(&events, P1), vec![-3]);
    assert_eq!(units_lost(&events, P1), 1);
    assert_no_completion_row(&events);
    assert!(pool(&runner, P1).is_empty());
}

/// Mana burn is a rule about a phase ending. An instruction's loss costs no life,
/// even in a format that uses that rule.
#[test]
fn an_instructions_loss_does_not_burn() {
    let burned = |events: &[GameEvent]| {
        events
            .iter()
            .any(|event| matches!(event, GameEvent::ManaBurn { .. }))
    };
    let board = || {
        let (mut scenario, spell) = mana_short_board();
        scenario.with_mana_pool(P1, mana(ManaType::Red, 2));
        let mut runner = scenario.build();
        runner.state_mut().format_config =
            FormatConfig::for_custom_rules(&old_school_93_94().rules);
        (runner, spell)
    };

    let (mut runner, _) = board();
    let life = runner.life(P1);
    let events = advance_one_phase(&mut runner);
    assert!(burned(&events), "this format burns at a phase end");
    assert_eq!(runner.life(P1), life - 2);

    let (mut runner, spell) = board();
    let outcome = cast_at_p1(&mut runner, spell);
    assert!(!burned(outcome.events()));
    assert_eq!(units_lost(outcome.events(), P1), 2);
    assert_finished(&runner, spell);
    assert_eq!(runner.life(P1), life);
    assert!(pool(&runner, P1).is_empty());
}

/// CR 106.4: only the ∞ marks of mana the player no longer has go. Horizon Stone keeps
/// P1's mana as colorless, and P0's mana and other marks are not involved.
#[test]
fn only_the_lost_manas_infinity_marks_are_cleared() {
    let (mut scenario, spell) = mana_short_board();
    scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
    scenario.with_mana_pool(P1, mana(ManaType::Red, 1));
    let mut runner = scenario.build();
    let red = |player| ResourceAxis::Mana(player, ManaType::Red);
    let colorless = ResourceAxis::Mana(P1, ManaType::Colorless);
    let marks = [red(P0), red(P1), colorless, ResourceAxis::TokensCreated];
    runner.state_mut().mark_unbounded_loop(P0, &marks, &marks);
    runner
        .state_mut()
        .mark_unbounded_loop(P1, &[red(P1)], &[red(P1)]);

    cast_at_p1(&mut runner, spell);

    assert_eq!(pool(&runner, P1), vec![ManaType::Colorless]);
    let kept = BTreeMap::from([(
        P0,
        BTreeSet::from([red(P0), colorless, ResourceAxis::TokensCreated]),
    )]);
    assert_eq!(runner.state().unbounded_resources, kept);
    assert_eq!(runner.state().unbounded_rising, kept);
}

/// An ∞ mark on mana P1 has already spent goes too.
#[test]
fn an_empty_pool_loses_nothing_and_the_instruction_completes() {
    let (mut scenario, spell) = mana_short_board();
    let island = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    let blue = [ResourceAxis::Mana(P1, ManaType::Blue)];
    runner.state_mut().mark_unbounded_loop(P1, &blue, &blue);

    let outcome = cast_at_p1(&mut runner, spell);

    assert_eq!(units_lost(outcome.events(), P1), 0);
    assert_no_completion_row(outcome.events());
    assert_finished(&runner, spell);
    assert!(runner.state().objects[&island].tapped);
    assert!(runner.state().unbounded_resources.is_empty());
}

/// CR 616.1: one player's replacement choice pauses an instruction that covers every
/// player. The engine works through the players one at a time, and a player still
/// waiting behind the pause must lose their mana exactly once after it. That is a
/// property of the engine's continuation, not an order the rules give.
///
/// The spell is synthetic. The nearest printed card is Worldpurge, whose last sentence
/// is this one; it first returns Horizon Stone and Omnath to hand, so it never pauses here.
#[test]
fn each_player_loses_mana_across_a_replacement_pause() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic Mana Purge",
            false,
            "Each player loses all unspent mana.",
        )
        .id();
    scenario.add_artifact_from_oracle(P1, "Horizon Stone", HORIZON_STONE);
    scenario.add_creature_from_oracle(P1, "Omnath, Locus of All", 4, 4, OMNATH_LOCUS_OF_ALL);
    scenario.with_mana_pool(P0, mana(ManaType::White, 1));
    scenario.with_mana_pool(P1, mana(ManaType::Red, 2));
    scenario.with_mana_pool(P2, mana(ManaType::Green, 3));
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();
    let mut events = outcome.events().to_vec();
    let index = replacement_index(&runner, P1, "black");
    assert_eq!(pool(&runner, P2), vec![ManaType::Green; 3], "P2 waits");
    let resumed = runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the replacement");
    events.extend(resumed.events);

    assert_finished(&runner, spell);
    assert!(pool(&runner, P0).is_empty());
    assert_eq!(pool(&runner, P1), vec![ManaType::Black; 2]);
    assert!(pool(&runner, P2).is_empty());
    for (player, lost) in [(P0, 1), (P1, 0), (P2, 3)] {
        assert_eq!(units_lost(&events, player), lost, "{player:?}");
    }
}
