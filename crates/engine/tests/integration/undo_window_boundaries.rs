//! The local Undo's window (`engine::game::undo_window`): which applied
//! actions a player may step back one at a time, and which close the window.
//!
//! Each test drives real actions through the production action boundary and
//! reads `GameState::undo_window`, the counter every applied action that
//! crosses an irreversible boundary advances. A pre-action checkpoint is
//! restorable by Undo only while its window is still the game's, so a run of
//! actions that keeps the window open is a run Undo steps back through one
//! checkpoint at a time.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::undo_window::{
    admit_turn_checkpoint, admit_undo_checkpoint, crossed_boundary, UndoBoundary,
    UndoCheckpointRefusal,
};
use engine::game::visibility::{
    filter_state_for_unseated_viewer, filter_state_for_viewer, HIDDEN_CARD_NAME,
};
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AutoPassMode, CastPaymentMode, GameState, PersistedGameState, TrustedGameStateEnvelope,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::zones::Zone;

/// Chromatic Sphere, verbatim Oracle text (Scryfall).
const CHROMATIC_SPHERE: &str =
    "{1}, {T}, Sacrifice this artifact: Add one mana of any color. Draw a card.";

/// Millikin, verbatim Oracle text (Scryfall).
const MILLIKIN: &str = "{T}, Mill a card: Add {C}.";

/// Lightning Strike, verbatim Oracle text (Scryfall).
const LIGHTNING_STRIKE: &str = "Lightning Strike deals 3 damage to any target.";

/// Lightning Bolt, verbatim Oracle text (Scryfall).
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

/// Fencing Ace, verbatim Oracle text (Scryfall).
const FENCING_ACE: &str =
    "Double strike (This creature deals both first-strike and regular combat damage.)";

/// Man-o'-War, verbatim Oracle text (Scryfall).
const MAN_O_WAR: &str = "When this creature enters, return target creature to its owner's hand.";

/// Inferno Titan, verbatim Oracle text (Scryfall).
const INFERNO_TITAN: &str = "{R}: This creature gets +1/+0 until end of turn.\n\
Whenever this creature enters or attacks, it deals 3 damage divided as you choose among one, two, or three targets.";

/// Deadly Designs, verbatim Oracle text (Scryfall).
const DEADLY_DESIGNS: &str = "{2}: Put a plot counter on this enchantment. Any player may activate this ability.\n\
When there are five or more plot counters on this enchantment, sacrifice it. If you do, destroy up to two target creatures.";

/// Eyes of the Watcher, verbatim Oracle text (Scryfall).
const EYES_OF_THE_WATCHER: &str = "Whenever you cast an instant or sorcery spell, you may pay {1}. If you do, scry 2. (Look at the top two cards of your library, then put any number of them on the bottom and the rest on top in any order.)";

/// Marchesa, Dealer of Death, verbatim Oracle text (Scryfall).
const MARCHESA: &str = "Whenever you commit a crime, you may pay {1}. If you do, look at the top two cards of your library. Put one of them into your hand and the other into your graveyard. (Targeting opponents, anything they control, and/or cards in their graveyards is a crime.)";

/// Cryptic Annelid, verbatim Oracle text (Scryfall).
const CRYPTIC_ANNELID: &str = "When this creature enters, scry 1, then scry 2, then scry 3. (To scry X, look at the top X cards of your library, then put any number of them on the bottom and the rest on top in any order.)";

/// Soul Summons, verbatim Oracle text (Scryfall).
const SOUL_SUMMONS: &str = "Manifest the top card of your library. (Put it onto the battlefield face down as a 2/2 creature. Turn it face up any time for its mana cost if it's a creature card.)";

/// Disenchant, verbatim Oracle text (MTGJSON).
const DISENCHANT: &str = "Destroy target artifact or enchantment.";

/// Ashnod's Altar, verbatim Oracle text (Scryfall).
const ASHNODS_ALTAR: &str = "Sacrifice a creature: Add {C}{C}.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Apply `action` and return the boundary it crossed, checking the counter
/// moved exactly when a boundary was crossed.
#[track_caller]
fn act(runner: &mut GameRunner, action: GameAction) -> Option<UndoBoundary> {
    let before: GameState = runner.state().clone();
    let journal_start = before.resolved_rules_journal.entries().len();
    let label = format!("{action:?}");
    // CR 117.3d: a pass made while holding priority is witnessed by the action
    // boundary itself (`PassPriority` also confirms payments and prompts).
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{label} must be accepted: {error}"));
    let after = runner.state();
    let crossed = crossed_boundary(&before, after, journal_start);
    assert_eq!(
        after.undo_window,
        before.undo_window + u64::from(crossed.is_some()),
        "{label}: the window closes exactly when a boundary is crossed ({crossed:?})"
    );
    assert_eq!(
        after.local_checkpoint_boundary().undo_window,
        after.undo_window,
        "the checkpoint boundary reports the game's window"
    );
    crossed
}

/// The engine-authored manual mana activation for `land` (CR 605.3a).
fn tap_for_mana(runner: &GameRunner, land: ObjectId) -> GameAction {
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    grouped
        .get(&land)
        .into_iter()
        .flatten()
        .find(|action| {
            matches!(
                action,
                GameAction::TapLandForMana { .. }
                    | GameAction::ActivateManaSource { .. }
                    | GameAction::ActivateAbility { .. }
            )
        })
        .cloned()
        .expect("the engine authors the land's mana activation")
}

fn assert_priority(runner: &GameRunner, player: engine::types::player::PlayerId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player),
        "expected {player:?} to hold priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 605.3a + CR 605.3b: mana abilities activated while holding priority are
/// reversible steps, and so is reversing one (`UntapLandForMana`): the window
/// stays open across all of them, so Undo can step back through each tap.
#[test]
fn mana_taps_and_their_reversal_keep_the_window_open() {
    let mut scenario = main_phase();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    assert_priority(&runner, P0);
    let opened = runner.state().undo_window;

    let tap = tap_for_mana(&runner, forest);
    assert_eq!(act(&mut runner, tap), None, "tapping a land is reversible");
    let tap = tap_for_mana(&runner, mountain);
    assert_eq!(act(&mut runner, tap), None, "so is the next tap");
    assert_eq!(
        runner.state().lands_tapped_for_mana.get(&P0),
        Some(&vec![forest, mountain]),
        "reach guard: both taps were recorded"
    );
    assert_eq!(
        act(
            &mut runner,
            GameAction::UntapLandForMana {
                object_id: mountain
            }
        ),
        None,
        "reversing a tap is reversible too"
    );
    assert_eq!(runner.state().undo_window, opened);
    assert_priority(&runner, P0);
}

/// CR 117.3d: passing priority hands the decision on and closes the window.
#[test]
fn passing_priority_closes_the_window() {
    let mut scenario = main_phase();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let tap = tap_for_mana(&runner, forest);
    assert_eq!(act(&mut runner, tap), None);

    let crossed = act(&mut runner, GameAction::PassPriority);
    assert!(
        matches!(
            crossed,
            Some(UndoBoundary::PriorityPassed | UndoBoundary::TurnStructure)
        ),
        "a pass is irreversible: {crossed:?}"
    );
}

/// CR 601.2a + CR 601.2c + CR 733.1: the choices of a spell still being cast
/// are reversible — backing out of the cast keeps the window open — and
/// CR 601.2i: the cast completing commits the spell to the stack and closes it.
#[test]
fn casting_choices_are_reversible_until_the_spell_is_cast() {
    let mut scenario = main_phase();
    let bolt = scenario.add_bolt_to_hand(P0);
    scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&bolt].card_id;
    let cast = || GameAction::CastSpell {
        object_id: bolt,
        card_id,
        targets: Vec::new(),
        payment_mode: Default::default(),
    };

    assert_eq!(
        act(&mut runner, cast()),
        None,
        "announcing a spell from hand is reversible"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the cast stopped at its target choice, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        act(&mut runner, GameAction::CancelCast),
        None,
        "backing out of the cast is reversible"
    );
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    assert_priority(&runner, P0);

    assert_eq!(act(&mut runner, cast()), None);
    let before = runner.state().clone();
    let journal_start = before.resolved_rules_journal.entries().len();
    runner
        .choose_first_legal_target()
        .expect("the target is accepted");
    assert_eq!(
        crossed_boundary(&before, runner.state(), journal_start),
        Some(UndoBoundary::StackCommitted),
        "the cast spell is committed to the stack"
    );
    assert_eq!(runner.state().undo_window, before.undo_window + 1);
    assert_priority(&runner, P0);
}

/// CR 400.2: playing a land moves a card out of a hidden zone.
#[test]
fn playing_a_land_closes_the_window() {
    let mut scenario = main_phase();
    let land = scenario.add_land_to_hand(P0, "Forest").id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&land].card_id;

    assert_eq!(
        act(
            &mut runner,
            GameAction::PlayLand {
                object_id: land,
                card_id
            }
        ),
        Some(UndoBoundary::HiddenInformation)
    );
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
}

/// CR 605.1a + CR 400.2: Chromatic Sphere's draw moves a card from a library, so
/// it is not a mana ability; its activation goes on the stack, which Undo cannot
/// step back across.
#[test]
fn activating_chromatic_sphere_closes_the_window() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Forest"]);
    scenario.add_basic_land(P0, ManaColor::Green);
    let sphere = scenario
        .add_artifact_from_oracle(P0, "Chromatic Sphere", CHROMATIC_SPHERE)
        .id();
    let mut runner = scenario.build();
    let opened = runner.state().undo_window;

    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: sphere,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    // A cost payment the activation stops at is confirmed like any other.
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            break;
        }
        act(&mut runner, GameAction::PassPriority);
    }
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == sphere),
        "CR 605.1a: the activation is on the stack: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().undo_window > opened,
        "committing the activation to the stack closed the window"
    );
}

/// CR 605.1a + CR 400.2: Millikin's mill cost moves a card from a library; the
/// activation that pays it cannot be stepped back.
#[test]
fn activating_millikin_closes_the_window() {
    let mut scenario = main_phase();
    let milled = scenario.add_card_to_library_top(P0, "Forest");
    let millikin = scenario
        .add_artifact_from_oracle(P0, "Millikin", MILLIKIN)
        .as_artifact_creature()
        .id();
    let mut runner = scenario.build();

    let crossed = act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: millikin,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert_eq!(
        runner.state().objects[&milled].zone,
        Zone::Graveyard,
        "reach guard: the activation milled the card, {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            crossed,
            Some(UndoBoundary::HiddenInformation | UndoBoundary::StackCommitted)
        ),
        "milling a card is irreversible: {crossed:?}"
    );
}

/// CR 601.2c + CR 601.2g + CR 601.2h + CR 605.3a: every choice of a cast paid
/// by hand — its target, each land tapped for its cost, and reversing a tap —
/// is a step Undo can take back; CR 601.2i: confirming the payment completes
/// the cast, commits the spell to the stack and closes the window.
#[test]
fn a_manually_paid_cast_is_reversible_until_its_payment_completes() {
    let mut scenario = main_phase();
    let strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Strike", true, LIGHTNING_STRIKE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let target = scenario.add_vanilla(P1, 2, 2);
    let mountains = [
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
    ];
    let mut runner = scenario.build();
    let opened = runner.state().undo_window;
    let card_id = runner.state().objects[&strike].card_id;

    assert_eq!(
        act(
            &mut runner,
            GameAction::CastSpell {
                object_id: strike,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            }
        ),
        None
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            }
        ),
        None,
        "choosing the target is reversible"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        runner.state().waiting_for
    );

    let tap = tap_for_mana(&runner, mountains[0]);
    assert_eq!(
        act(&mut runner, tap),
        None,
        "a tap mid-payment is reversible"
    );
    assert_eq!(
        act(
            &mut runner,
            GameAction::UntapLandForMana {
                object_id: mountains[0]
            }
        ),
        None,
        "and so is reversing it"
    );
    let tap = tap_for_mana(&runner, mountains[0]);
    assert_eq!(act(&mut runner, tap), None);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach guard: half the cost is paid, {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().undo_window,
        opened,
        "every step so far is reversible"
    );

    let tap = tap_for_mana(&runner, mountains[1]);
    assert_eq!(act(&mut runner, tap), None);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach guard: a manual payment waits for its confirmation, {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().undo_window,
        opened,
        "every step so far is reversible"
    );

    // CR 601.2h + CR 601.2i: confirming the payment pays the cost, and the spell becomes cast.
    assert_eq!(
        act(&mut runner, GameAction::PassPriority),
        Some(UndoBoundary::StackCommitted),
        "the payment that completes the cast commits the spell"
    );
    assert_eq!(runner.state().objects[&strike].zone, Zone::Stack);
    assert_priority(&runner, P0);
}

/// Give `player` `count` units of `mana` in their pool.
fn add_mana(runner: &mut GameRunner, player: PlayerId, mana: ManaType, count: usize) {
    for _ in 0..count {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(mana, ObjectId(0), false, vec![]));
    }
}

/// Answer every prompt the way a player who wants the stack resolved would —
/// pass priority, accept an optional "you may pay", confirm a payment — until
/// `stop` holds. Returns the state each optional acceptance was made from, the
/// pre-payment checkpoints a player would Undo to.
#[track_caller]
fn drive(runner: &mut GameRunner, stop: impl Fn(&WaitingFor) -> bool) -> Vec<GameState> {
    let mut offers = Vec::new();
    for _ in 0..64 {
        let waiting_for = runner.state().waiting_for.clone();
        if stop(&waiting_for) {
            return offers;
        }
        let action = match waiting_for {
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                offers.push(runner.state().clone());
                GameAction::DecideOptionalEffect { accept: true }
            }
            other => panic!("unexpected prompt while driving: {other:?}"),
        };
        act(runner, action);
    }
    panic!("the drive never stopped: {:?}", runner.state().waiting_for);
}

/// Cast `spell` from P0's hand with its cost paid from the pool, targeting
/// `targets`.
fn cast(runner: &mut GameRunner, spell: ObjectId, targets: Vec<TargetRef>) {
    let card_id = runner.state().objects[&spell].card_id;
    act(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if let Some(target) = targets.first() {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            act(
                runner,
                GameAction::ChooseTarget {
                    target: Some(target.clone()),
                },
            );
        }
    }
}

/// Engine admission of a checkpoint taken at `checkpoint` over the installed game.
fn admit(runner: &GameRunner, checkpoint: &GameState) -> Result<(), UndoCheckpointRefusal> {
    admit_undo_checkpoint(
        &runner.state().local_checkpoint_boundary(),
        &checkpoint.local_checkpoint_boundary(),
    )
}

/// CR 117.3d + CR 117.4 + CR 510.4: the opponent's standing auto-pass answers
/// the active player's pass in the window between the combat damage steps, so
/// one action completes the round, deals the regular damage, and gives the
/// active player priority again in the same step with no pass recorded. The
/// endpoints look alike; the pass still closes the window.
#[test]
fn a_round_completing_pass_closes_the_window_even_when_the_endpoints_match() {
    let mut scenario = main_phase();
    let ace = scenario
        .add_creature(P0, "Fencing Ace", 1, 1)
        .from_oracle_text_with_keywords(&["Double strike"], FENCING_ACE)
        .id();
    let mut runner = scenario.build();
    assert!(runner.state().objects[&ace].has_keyword(&Keyword::DoubleStrike));
    super::rules::run_combat_first_damage_step(&mut runner, vec![ace], vec![], &[]);
    assert!(
        runner.between_combat_damage_steps(),
        "reach guard: P0 holds priority between the damage steps"
    );
    assert_eq!(
        runner.life(P1),
        19,
        "reach guard: the first-strike hit landed"
    );
    runner.state_mut().auto_pass.insert(
        P1,
        AutoPassMode::UntilTurnBoundary {
            until: Default::default(),
        },
    );

    let before = runner.state().clone();
    let journal_start = before.resolved_rules_journal.entries().len();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes in the window");
    assert_eq!(
        runner.life(P1),
        18,
        "the auto-pass let the regular step deal damage"
    );
    assert_priority(&runner, P0);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    // Reach guard: every endpoint the pre-witness scan compared (phase, pass
    // records, acting player, stack) is unchanged, so only the completed-round
    // witness distinguishes the endpoints.
    assert!(before.priority_passes.is_empty() && runner.state().priority_passes.is_empty());
    assert_eq!(before.phase, runner.state().phase);
    assert_eq!(
        crossed_boundary(&before, runner.state(), journal_start),
        Some(UndoBoundary::PriorityPassed),
        "reach guard: the completed-round witness carries the boundary"
    );
    assert_eq!(
        runner.state().undo_window,
        before.undo_window + 1,
        "the pass the action made closed the window"
    );
    assert_eq!(
        admit(&runner, &before),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 603.3d: Man-o'-War's trigger is put on the stack before its target is
/// chosen. Choosing the target completes its placement, which commits it to
/// the stack: Undo cannot reopen the target prompt.
#[test]
fn choosing_a_triggers_target_commits_it_to_the_stack() {
    let mut scenario = main_phase();
    let man_o_war = scenario
        .add_creature_to_hand_from_oracle(P0, "Man-o'-War", 2, 2, MAN_O_WAR)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    let bear = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Blue, 3);
    cast(&mut runner, man_o_war, Vec::new());
    drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::TriggerTargetSelection { .. })
    });
    let entry = runner
        .state()
        .pending_trigger_entry
        .expect("reach guard: the trigger is on the stack, under construction");
    let prompt = runner.state().clone();

    assert_eq!(
        act(
            &mut runner,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Object(bear)],
            }
        ),
        Some(UndoBoundary::StackCommitted),
        "completing the trigger's placement commits it"
    );
    assert_eq!(runner.state().pending_trigger_entry, None);
    let committed = runner
        .state()
        .stack
        .iter()
        .find(|item| item.id == entry)
        .expect("the same entry is on the stack");
    assert_eq!(
        committed.ability().map(|ability| ability.targets.clone()),
        Some(vec![TargetRef::Object(bear)]),
        "with its chosen target"
    );
    assert_eq!(
        admit(&runner, &prompt),
        Err(UndoCheckpointRefusal::WindowClosed)
    );

    // A checkpoint captured after the placement is a readable save that keeps
    // the window it was captured in.
    let saved = serde_json::to_string(&TrustedGameStateEnvelope::capture(runner.state().clone()))
        .expect("the board saves");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the saved board decodes")
        .into_game_state()
        .expect("the saved board restores");
    assert_eq!(restored.undo_window, runner.state().undo_window);
    assert_eq!(restored.stack.len(), runner.state().stack.len());
    assert_eq!(admit(&runner, &restored), Ok(()));
}

/// CR 605.3b + CR 603.3d: sacrificing Blood Artist to Ashnod's Altar resolves
/// the mana ability at once, and the Artist's dies trigger is put on the stack
/// with its target still to choose. That placement is not complete, so the
/// Altar action stays reversible until the target is chosen.
#[test]
fn a_trigger_awaiting_its_target_keeps_the_mana_ability_reversible() {
    let mut scenario = main_phase();
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let artist = scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    let altar = scenario
        .add_artifact_from_oracle(P0, "Ashnod's Altar", ASHNODS_ALTAR)
        .id();
    let mut runner = scenario.build();
    let before_altar = runner.state().clone();

    let mut crossed = act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        panic!("reach guard: the Artist's trigger needs a target");
    }
    if !matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        crossed = crossed.or(act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![artist],
            },
        ));
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "reach guard: the trigger's target is pending, {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&artist].zone, Zone::Graveyard);
    let entry = runner
        .state()
        .pending_trigger_entry
        .expect("reach guard: the trigger is on the stack, under construction");
    assert!(runner.state().stack.iter().any(|item| item.id == entry));
    assert_eq!(crossed, None, "nothing irreversible happened yet");
    assert_eq!(
        admit(&runner, &before_altar),
        Ok(()),
        "Undo can take the sacrifice back"
    );

    assert_eq!(
        act(
            &mut runner,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            }
        ),
        Some(UndoBoundary::StackCommitted),
        "choosing the target completes the placement"
    );
    assert_eq!(
        admit(&runner, &before_altar),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 601.2d + CR 603.3d: Inferno Titan's trigger announces its division after
/// its targets. Choosing the targets is a step of the trigger's construction
/// that Undo can take back; announcing the division completes the placement
/// and commits it.
#[test]
fn a_divided_triggers_targets_stay_reversible_until_its_division_is_announced() {
    let mut scenario = main_phase();
    let titan = scenario
        .add_creature_to_hand_from_oracle(P0, "Inferno Titan", 6, 6, INFERNO_TITAN)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 4,
        })
        .id();
    let bear = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Red, 6);
    cast(&mut runner, titan, Vec::new());
    drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::TriggerTargetSelection { .. })
    });
    let prompt = runner.state().clone();

    assert_eq!(
        act(
            &mut runner,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Object(bear), TargetRef::Player(P1)],
            }
        ),
        None,
        "choosing the targets leaves the trigger under construction"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DistributeAmong { .. }
        ),
        "reach guard: the division is pending, {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().pending_trigger_entry.is_some());
    assert_eq!(
        admit(&runner, &prompt),
        Ok(()),
        "Undo can reopen the target prompt"
    );

    assert_eq!(
        act(
            &mut runner,
            GameAction::DistributeAmong {
                distribution: vec![(TargetRef::Object(bear), 2), (TargetRef::Player(P1), 1)],
            }
        ),
        Some(UndoBoundary::StackCommitted),
        "announcing the division completes the placement"
    );
    assert_eq!(runner.state().pending_trigger_entry, None);
    assert_eq!(
        admit(&runner, &prompt),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 603.8: Deadly Designs' state trigger has no triggering event. Choosing
/// its target completes its placement and commits it like any other trigger.
#[test]
fn a_state_triggers_target_commits_it_without_an_event() {
    let mut scenario = main_phase();
    let designs = scenario
        .add_enchantment_from_oracle(P0, "Deadly Designs", DEADLY_DESIGNS)
        .id();
    scenario.with_counter(designs, CounterType::Generic("plot".into()), 4);
    let bear = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Colorless, 2);
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: designs,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::TriggerTargetSelection { .. })
    });

    assert_eq!(
        act(
            &mut runner,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Object(bear)],
            }
        ),
        Some(UndoBoundary::StackCommitted)
    );
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&designs].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
}

/// The top `count` cards of P0's library, top first.
fn library_top(runner: &GameRunner, count: usize) -> Vec<ObjectId> {
    let library = &runner.state().players[0].library;
    library.iter().take(count).copied().collect()
}

/// The cards of `looker`'s newest journaled private look.
fn last_private_look(state: &GameState, looker: PlayerId) -> Vec<ObjectId> {
    state
        .resolved_rules_journal
        .entries()
        .iter()
        .rev()
        .find_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::PrivateLook(look)) if look.player == looker => {
                Some(look.card_ids.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{looker:?} made no private look"))
}

/// CR 701.20e: `cards` were shown only to `looker`. They are in neither public
/// reveal set, every other seat and an unseated spectator see hidden cards,
/// the looker sees them, and the look is journaled as the Undo boundary.
#[track_caller]
fn assert_shown_only_to(state: &GameState, cards: &[ObjectId], looker: PlayerId) {
    assert!(!cards.is_empty(), "reach guard: some cards were looked at");
    assert!(
        cards.iter().all(|card| !state.revealed_cards.contains(card)
            && !state.public_revealed_cards.contains(card)),
        "a private look must not enter either public reveal set"
    );
    let looked = last_private_look(state, looker);
    assert!(
        cards.iter().all(|card| looked.contains(card)),
        "the look is journaled for {looker:?}: {looked:?} covers {cards:?}"
    );
    let others = state
        .players
        .iter()
        .map(|player| player.id)
        .filter(|&player| player != looker)
        .map(|player| filter_state_for_viewer(state, player))
        .chain([filter_state_for_unseated_viewer(state)]);
    for view in others {
        for card in cards {
            assert_eq!(
                view.objects[card].name, HIDDEN_CARD_NAME,
                "another viewer sees {card:?} hidden"
            );
        }
    }
    let own = filter_state_for_viewer(state, looker);
    assert!(
        cards
            .iter()
            .all(|card| own.objects[card].name != HIDDEN_CARD_NAME),
        "the looker sees the cards"
    );
}

/// CR 701.22a: paying for Eyes of the Watcher's scry shows P0 the top two cards
/// of their library. The checkpoint from before the payment would let P0 take
/// the payment back having seen them, so the look closes the window.
#[test]
fn a_scry_look_closes_the_window() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Island", "Swamp", "Plains"]);
    scenario.add_enchantment_from_oracle(P0, "Eyes of the Watcher", EYES_OF_THE_WATCHER);
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Red, 2);
    let seen = library_top(&runner, 2);
    cast(&mut runner, bolt, vec![TargetRef::Player(P1)]);
    let offers = drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::ScryChoice { .. })
    });
    let WaitingFor::ScryChoice { cards, .. } = &runner.state().waiting_for else {
        unreachable!()
    };
    assert_eq!(
        cards, &seen,
        "the production prompt shows the top two cards"
    );
    assert_eq!(library_top(&runner, 2), seen, "they are still on top");
    assert_shown_only_to(runner.state(), &seen, P0);
    let offer = offers.last().expect("P0 was offered the payment");
    assert_eq!(
        admit(&runner, offer),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 701.20e: paying for Marchesa's trigger looks at the top two cards. The
/// look closes the window while both cards are still on top.
#[test]
fn a_private_dig_look_closes_the_window() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Island", "Swamp", "Plains"]);
    scenario.add_creature_from_oracle(P0, "Marchesa, Dealer of Death", 3, 4, MARCHESA);
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Red, 2);
    let seen = library_top(&runner, 2);
    cast(&mut runner, bolt, vec![TargetRef::Player(P1)]);
    let offers = drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::DigChoice { .. })
    });
    let WaitingFor::DigChoice { cards, .. } = &runner.state().waiting_for else {
        unreachable!()
    };
    let mut shown = cards.clone();
    shown.sort();
    let mut expected = seen.clone();
    expected.sort();
    assert_eq!(
        shown, expected,
        "the production prompt shows the top two cards"
    );
    assert_eq!(library_top(&runner, 2), seen, "they are still on top");
    assert_shown_only_to(runner.state(), &seen, P0);
    let offer = offers.last().expect("P0 was offered the payment");
    assert_eq!(
        admit(&runner, offer),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 701.22a: each of Cryptic Annelid's scries is its own look. Answering the
/// first shows P0 new cards, so Undo cannot take the first answer back.
#[test]
fn each_scry_of_a_sequence_closes_the_window() {
    let mut scenario = main_phase();
    scenario.with_library_top(
        P0,
        &["Island", "Swamp", "Plains", "Forest", "Mountain", "Wastes"],
    );
    let annelid = scenario
        .add_creature_to_hand_from_oracle(P0, "Cryptic Annelid", 1, 4, CRYPTIC_ANNELID)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Blue, 4);
    cast(&mut runner, annelid, Vec::new());
    drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::ScryChoice { .. })
    });
    let first = runner.state().clone();
    let WaitingFor::ScryChoice { cards, .. } = &first.waiting_for else {
        unreachable!()
    };
    assert_eq!(cards.len(), 1, "reach guard: scry 1");

    assert_eq!(
        act(&mut runner, GameAction::SelectCards { cards: Vec::new() }),
        Some(UndoBoundary::HiddenInformation),
        "the second look shows new cards"
    );
    let WaitingFor::ScryChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("reach guard: scry 2, {:?}", runner.state().waiting_for)
    };
    assert_eq!(cards.len(), 2);
    assert_shown_only_to(runner.state(), cards, P0);
    assert_eq!(
        admit(&runner, &first),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 708.9: a manifested permanent sacrificed to Ashnod's Altar is revealed
/// to every player as it leaves. The Altar's mana ability puts nothing on the
/// stack, and the reveal still closes the window.
#[test]
fn a_face_down_permanent_revealed_as_it_leaves_closes_the_window() {
    let mut scenario = main_phase();
    let mountain = scenario.add_land_to_library_top(P0, "Mountain").id();
    let summons = scenario
        .add_spell_to_hand_from_oracle(P0, "Soul Summons", false, SOUL_SUMMONS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    let altar = scenario
        .add_artifact_from_oracle(P0, "Ashnod's Altar", ASHNODS_ALTAR)
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::White, 2);
    cast(&mut runner, summons, Vec::new());
    runner.advance_until_stack_empty();
    assert_priority(&runner, P0);
    assert_eq!(runner.state().objects[&mountain].zone, Zone::Battlefield);
    assert!(
        runner.state().objects[&mountain].face_down,
        "reach guard: the Mountain was manifested"
    );
    let before_altar = runner.state().clone();

    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![mountain],
            },
        );
    }
    assert_priority(&runner, P0);
    assert!(
        runner.state().stack.is_empty(),
        "the Altar's mana ability uses no stack"
    );
    let revealed = &runner.state().objects[&mountain];
    assert_eq!(revealed.zone, Zone::Graveyard);
    assert!(
        !revealed.face_down,
        "the Mountain is revealed in the graveyard"
    );
    assert_eq!(
        crossed_boundary(
            &before_altar,
            runner.state(),
            before_altar.resolved_rules_journal.entries().len()
        ),
        Some(UndoBoundary::HiddenInformation)
    );
    assert_eq!(
        admit(&runner, &before_altar),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 605.3a + CR 708.9 + CR 734.1: while paying for Grizzly Bears after paying
/// Defiler of Vigor's 2-life additional cost (setting `cost_mutations`), P0
/// sacrifices its manifested Mountain to Ashnod's Altar. The departure reveals
/// the card to every player, so ordinary Undo cannot step back over it. It is
/// no library reveal, so canceling the cast still reverses the whole cast —
/// refunding the life, returning the sacrificed permanent face down, and
/// removing Ashnod's Altar's mana.
#[test]
fn a_face_down_sacrifice_during_payment_closes_undo_but_not_cast_cancellation() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let mountain = scenario.add_land_to_library_top(P0, "Mountain").id();
    let summons = scenario
        .add_spell_to_hand_from_oracle(P0, "Soul Summons", false, SOUL_SUMMONS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    let _defiler = scenario.add_real_card(P0, "Defiler of Vigor", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let altar = scenario
        .add_artifact_from_oracle(P0, "Ashnod's Altar", ASHNODS_ALTAR)
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::White, 2);
    cast(&mut runner, summons, Vec::new());
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&mountain].face_down,
        "reach guard: the Mountain was manifested"
    );

    let card_id = runner.state().objects[&bears].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: bears,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DefilerPayment { .. }
        ),
        "reach guard: Defiler of Vigor offers its 2-life payment for Grizzly Bears, got {:?}",
        runner.state().waiting_for
    );
    act(&mut runner, GameAction::DecideOptionalCost { index: 0 });
    assert_eq!(runner.life(P0), 18, "Defiler of Vigor paid 2 life");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach guard: the cast waits for its remaining {{1}} mana, got {:?}",
        runner.state().waiting_for
    );
    let before_altar = runner.state().clone();

    let sacrifice = tap_for_mana(&runner, altar);
    act(&mut runner, sacrifice);
    if !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![mountain],
            },
        );
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "the Altar is activated during the payment, got {:?}",
        runner.state().waiting_for
    );
    let revealed = &runner.state().objects[&mountain];
    assert_eq!(revealed.zone, Zone::Graveyard);
    assert!(!revealed.face_down, "the Mountain is revealed as it leaves");
    assert_eq!(
        crossed_boundary(
            &before_altar,
            runner.state(),
            before_altar.resolved_rules_journal.entries().len()
        ),
        Some(UndoBoundary::HiddenInformation)
    );
    assert!(
        !runner.state().players[0].mana_pool.is_empty(),
        "reach guard: Ashnod's Altar added mana during payment"
    );
    assert!(
        !runner.state().public_revealed_cards.contains(&mountain),
        "CR 708.9 departure does not install a persistent public reveal marker"
    );
    assert_eq!(
        admit(&runner, &before_altar),
        Err(UndoCheckpointRefusal::WindowClosed)
    );

    runner
        .act(GameAction::CancelCast)
        .expect("a face-down departure does not bar canceling the cast");
    assert_eq!(runner.life(P0), 20, "the Defiler life payment is refunded");
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    let restored_mountain = &runner.state().objects[&mountain];
    assert_eq!(
        restored_mountain.zone,
        Zone::Battlefield,
        "the sacrificed permanent is returned to the battlefield"
    );
    assert!(
        restored_mountain.face_down,
        "the restored permanent is face down again"
    );
    assert_ne!(
        filter_state_for_viewer(runner.state(), P1).objects[&mountain].name,
        "Mountain",
        "the restored face-down permanent stays hidden from the opponent"
    );
    assert!(
        runner.state().players[0].mana_pool.is_empty(),
        "the mana generated by Ashnod's Altar is removed"
    );
    assert_priority(&runner, P0);
}

/// CR 702.37a + CR 702.37e: Willbender cast face down for {3} is a 2/2 its
/// opponent cannot identify. Turning it face up pays its morph cost {1}{U} and
/// shows it to every player, so the checkpoint from just before the flip is
/// refused.
#[test]
fn a_face_down_permanent_turned_face_up_closes_the_window() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let willbender = scenario.add_real_card(P0, "Willbender", Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Colorless, 3);
    let card_id = runner.state().objects[&willbender].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: willbender,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            },
        );
    }
    runner.advance_until_stack_empty();
    assert_priority(&runner, P0);
    let face_down = &runner.state().objects[&willbender];
    assert_eq!(face_down.zone, Zone::Battlefield);
    assert!(face_down.face_down, "reach guard: cast face down");
    assert_eq!(
        (
            face_down.power(engine::game::object_reads::Reader::Outside),
            face_down.toughness(engine::game::object_reads::Reader::Outside)
        ),
        (Some(2), Some(2))
    );
    assert!(
        runner.state().players[0].mana_pool.is_empty(),
        "the face-down cast spent {{3}}"
    );
    assert_ne!(
        filter_state_for_viewer(runner.state(), P1).objects[&willbender].name,
        "Willbender",
        "the opponent cannot identify the face-down creature"
    );
    add_mana(&mut runner, P0, ManaType::Blue, 1);
    add_mana(&mut runner, P0, ManaType::Colorless, 1);
    let before_turn_up = runner.state().clone();

    runner
        .act(GameAction::TurnFaceUp {
            object_id: willbender,
            x: Some(0),
        })
        .expect("Willbender turns face up for its morph cost");
    let turned = &runner.state().objects[&willbender];
    assert!(!turned.face_down, "Willbender is face up");
    assert!(
        runner.state().players[0].mana_pool.is_empty(),
        "turning it up paid {{1}}{{U}}"
    );
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&willbender].name,
        "Willbender",
        "the opponent can identify it"
    );
    assert_eq!(
        crossed_boundary(
            &before_turn_up,
            runner.state(),
            before_turn_up.resolved_rules_journal.entries().len()
        ),
        Some(UndoBoundary::HiddenInformation)
    );
    assert!(
        !runner.state().public_revealed_cards.contains(&willbender),
        "turning face up on the battlefield does not add a persistent public reveal marker"
    );
    assert_eq!(
        admit(&runner, &before_turn_up),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 708.9 + CR 402.3: returning a face-down creature directly from the
/// battlefield to its owner's hand reveals it as it leaves (closing local Undo),
/// without leaving a persistent public reveal marker in hand: the owner sees
/// the card, while opponents and unseated spectators see a hidden hand card.
#[test]
fn returning_a_face_down_creature_directly_to_hand_redacts_hand_and_records_disclosure() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let craghorn = scenario.add_real_card(P0, "Willbender", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    let mut runner = scenario.build();

    // Cast Willbender face down for {3}.
    add_mana(&mut runner, P0, ManaType::Colorless, 3);
    let craghorn_card_id = runner.state().objects[&craghorn].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: craghorn,
            card_id: craghorn_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            },
        );
    }
    runner.advance_until_stack_empty();
    assert_priority(&runner, P0);
    assert_eq!(runner.state().objects[&craghorn].zone, Zone::Battlefield);
    assert!(
        runner.state().objects[&craghorn].face_down,
        "reach guard: Willbender is face down on the battlefield"
    );

    // Bounce the face-down creature directly to P0's hand with Unsummon.
    add_mana(&mut runner, P0, ManaType::Blue, 1);
    let unsummon_card_id = runner.state().objects[&unsummon].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: unsummon,
            card_id: unsummon_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(craghorn)),
            },
        );
    }
    let journal_before_resolve = runner.state().resolved_rules_journal.entries().len();
    runner.advance_until_stack_empty();

    let returned = runner
        .state()
        .objects
        .values()
        .find(|obj| obj.zone == Zone::Hand && obj.name == "Willbender")
        .expect("Unsummon returned Willbender to P0's hand")
        .id;
    assert!(!runner.state().objects[&returned].face_down);
    assert!(
        !runner.state().public_revealed_cards.contains(&returned),
        "CR 708.9 departure must not leave a persistent public reveal marker in hand"
    );
    assert!(
        !runner.state().revealed_cards.contains(&returned),
        "CR 708.9 departure must not leave a transient reveal marker in hand"
    );
    assert_eq!(
        filter_state_for_viewer(runner.state(), P0).objects[&returned].name,
        "Willbender",
        "the owner sees the returned card in hand"
    );
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&returned].name,
        HIDDEN_CARD_NAME,
        "CR 402.3: the opponent cannot see the returned card's identity in hand"
    );
    assert_eq!(
        filter_state_for_unseated_viewer(runner.state()).objects[&returned].name,
        HIDDEN_CARD_NAME,
        "CR 402.3: an unseated spectator cannot see the returned card's identity in hand"
    );
    assert!(
        runner
            .state()
            .resolved_rules_journal
            .entries_since(journal_before_resolve)
            .iter()
            .any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::FaceDownDisclosure(cmd)) if cmd.object_id == returned
            )),
        "CR 708.9 departure journals a FaceDownDisclosure for local Undo"
    );
}

/// CR 702.37e + CR 402.3: turning a morph creature face up closes local Undo,
/// and later returning that face-up creature to its owner's hand redacts it for
/// opponents and unseated spectators.
#[test]
fn turning_morph_face_up_closes_undo_and_later_bounce_to_hand_redacts_identity() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let craghorn = scenario.add_real_card(P0, "Willbender", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    let mut runner = scenario.build();

    add_mana(&mut runner, P0, ManaType::Colorless, 3);
    let craghorn_card_id = runner.state().objects[&craghorn].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: craghorn,
            card_id: craghorn_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            },
        );
    }
    runner.advance_until_stack_empty();
    assert_priority(&runner, P0);

    // Turn Willbender face up for its morph cost {1}{U}.
    add_mana(&mut runner, P0, ManaType::Colorless, 1);
    add_mana(&mut runner, P0, ManaType::Blue, 1);
    let before_turn_up = runner.state().clone();
    act(
        &mut runner,
        GameAction::TurnFaceUp {
            object_id: craghorn,
            x: Some(0),
        },
    );
    assert!(!runner.state().objects[&craghorn].face_down);
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&craghorn].name,
        "Willbender",
        "the opponent sees the turned-up permanent on the battlefield"
    );
    assert_eq!(
        admit(&runner, &before_turn_up),
        Err(UndoCheckpointRefusal::WindowClosed),
        "turning a morph permanent face up closes local Undo"
    );

    // Bounce the now-face-up Willbender to hand with Unsummon.
    add_mana(&mut runner, P0, ManaType::Blue, 1);
    let unsummon_card_id = runner.state().objects[&unsummon].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: unsummon,
            card_id: unsummon_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(craghorn)),
            },
        );
    }
    runner.advance_until_stack_empty();

    let returned = runner
        .state()
        .objects
        .values()
        .find(|obj| obj.zone == Zone::Hand && obj.name == "Willbender")
        .expect("Unsummon returned Willbender to P0's hand")
        .id;
    assert_eq!(
        filter_state_for_viewer(runner.state(), P0).objects[&returned].name,
        "Willbender"
    );
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&returned].name,
        HIDDEN_CARD_NAME,
        "CR 402.3: opponent projection redacts the bounced card in hand"
    );
    assert_eq!(
        filter_state_for_unseated_viewer(runner.state()).objects[&returned].name,
        HIDDEN_CARD_NAME,
        "CR 402.3: spectator projection redacts the bounced card in hand"
    );
}

/// CR 708.8 + CR 402.3: Turning a face-down permanent face up via a resolving
/// `Effect::TurnFaceUp` journals a transient `FaceDownDisclosure`, closes local
/// Undo without installing a persistent reveal marker, and stays redacted for
/// opponents and spectators if later bounced to hand.
#[test]
fn effect_turn_face_up_journals_disclosure_closes_undo_and_redacts_on_later_bounce() {
    use engine::types::ability::{Effect, ResolvedAbility, TargetFilter, TargetRef};

    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let willbender = scenario.add_real_card(P0, "Willbender", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    let mut runner = scenario.build();

    add_mana(&mut runner, P0, ManaType::Colorless, 3);
    let willbender_card_id = runner.state().objects[&willbender].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: willbender,
            card_id: willbender_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            },
        );
    }
    runner.advance_until_stack_empty();
    assert_priority(&runner, P0);
    assert!(runner.state().objects[&willbender].face_down);
    assert_ne!(
        filter_state_for_viewer(runner.state(), P1).objects[&willbender].name,
        "Willbender",
        "reach guard: opponent cannot identify the face-down permanent before turn-up"
    );

    let before_effect = runner.state().clone();
    let journal_before = before_effect.resolved_rules_journal.entries().len();
    let ability = ResolvedAbility::new(
        Effect::TurnFaceUp {
            target: TargetFilter::Any,
        },
        vec![TargetRef::Object(willbender)],
        willbender,
        P0,
    );
    let mut events = Vec::new();
    engine::game::effects::turn_face_up::resolve(runner.state_mut(), &ability, &mut events)
        .expect("Effect::TurnFaceUp resolves");

    assert!(!runner.state().objects[&willbender].face_down);
    assert!(
        !runner.state().public_revealed_cards.contains(&willbender),
        "Effect::TurnFaceUp must not install a persistent public reveal marker"
    );
    assert!(
        runner
            .state()
            .resolved_rules_journal
            .entries_since(journal_before)
            .iter()
            .any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::FaceDownDisclosure(cmd)) if cmd.object_id == willbender
            )),
        "Effect::TurnFaceUp journals a FaceDownDisclosure for local Undo"
    );
    assert_eq!(
        crossed_boundary(&before_effect, runner.state(), journal_before),
        Some(UndoBoundary::HiddenInformation),
        "turning a permanent face up via Effect::TurnFaceUp closes local Undo"
    );
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&willbender].name,
        "Willbender"
    );

    // Bounce the now-face-up Willbender to hand with Unsummon and confirm redaction.
    add_mana(&mut runner, P0, ManaType::Blue, 1);
    let unsummon_card_id = runner.state().objects[&unsummon].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: unsummon,
            card_id: unsummon_card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(willbender)),
            },
        );
    }
    runner.advance_until_stack_empty();

    let returned = runner
        .state()
        .objects
        .values()
        .find(|obj| obj.zone == Zone::Hand && obj.name == "Willbender")
        .expect("Unsummon returned Willbender to P0's hand")
        .id;
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&returned].name,
        HIDDEN_CARD_NAME,
        "CR 402.3: opponent projection redacts the bounced card in hand"
    );
    assert_eq!(
        filter_state_for_unseated_viewer(runner.state()).objects[&returned].name,
        HIDDEN_CARD_NAME,
        "CR 402.3: spectator projection redacts the bounced card in hand"
    );
}

/// Whether the rules journal, from `journal_start` on, records a public
/// disclosure of the face-down `card`.
fn journals_disclosure(state: &GameState, journal_start: usize, card: ObjectId) -> bool {
    state
        .resolved_rules_journal
        .entries_since(journal_start)
        .iter()
        .any(|entry| {
            matches!(
                &entry.command,
                Some(ResolvedRulesCommand::FaceDownDisclosure(cmd)) if cmd.object_id == card
            )
        })
}

/// CR 406.3 + CR 406.3a: a land played from a face-down exile (Praetor's Grasp) is
/// shown to every player as it enters the battlefield face up. The player keeps
/// priority and nothing uses the stack, so this disclosure alone closes the window.
/// The counterpart of a manifested pile, which enters face down and shows nothing
/// (`game_log_correctness`).
#[test]
fn playing_a_land_from_face_down_exile_closes_undo() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let forest = scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let grasp = scenario.add_real_card(P0, "Praetor's Grasp", Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Black, 3);
    runner
        .cast(grasp)
        .target_player(P1)
        .search_first_legal()
        .accept_optional()
        .resolve();
    assert_priority(&runner, P0);
    let exiled = &runner.state().objects[&forest];
    assert!(
        exiled.zone == Zone::Exile && exiled.face_down,
        "reach guard: Praetor's Grasp exiled the Forest face down"
    );
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&forest].name,
        HIDDEN_CARD_NAME,
        "reach guard: P1 does not know which card was exiled"
    );
    assert!(
        !journals_disclosure(runner.state(), 0, forest),
        "exiling the Forest face down shows it to nobody else"
    );

    let checkpoint = runner.state().clone();
    let journal_start = checkpoint.resolved_rules_journal.entries().len();
    let card_id = checkpoint.objects[&forest].card_id;
    assert_eq!(
        act(
            &mut runner,
            GameAction::PlayLand {
                object_id: forest,
                card_id,
            },
        ),
        Some(UndoBoundary::HiddenInformation),
        "playing the face-down exiled land shows it to every player"
    );
    assert_priority(&runner, P0);
    let played = &runner.state().objects[&forest];
    assert!(played.zone == Zone::Battlefield && !played.face_down);
    assert!(journals_disclosure(runner.state(), journal_start, forest));
    assert_eq!(
        admit(&runner, &checkpoint),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
}

/// CR 406.3: Knowledge Vault exiles the top card of a library face down. Destroying
/// the Vault puts that card into its owner's graveyard, where every player sees it:
/// the disclosure is recorded at that move and not before, and it installs no
/// persistent reveal marker.
#[test]
fn a_face_down_exiled_card_put_into_a_graveyard_is_disclosed() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let vault = scenario.add_real_card(P0, "Knowledge Vault", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let disenchant = scenario
        .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT)
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Colorless, 2);
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: vault,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    runner.advance_until_stack_empty();
    let exiled = &runner.state().objects[&bears];
    assert!(
        exiled.zone == Zone::Exile && exiled.face_down,
        "reach guard: Knowledge Vault exiled the top card face down"
    );
    assert!(
        !journals_disclosure(runner.state(), 0, bears),
        "exiling a card face down shows it to nobody"
    );

    let journal_start = runner.state().resolved_rules_journal.entries().len();
    runner.cast(disenchant).target_object(vault).resolve();
    runner.advance_until_stack_empty();
    let state = runner.state();
    let arrived = &state.objects[&bears];
    assert!(
        arrived.zone == Zone::Graveyard && !arrived.face_down,
        "reach guard: the leaving Vault put its card into the graveyard"
    );
    assert!(journals_disclosure(state, journal_start, bears));
    assert!(
        !state.public_revealed_cards.contains(&bears),
        "the disclosure installs no persistent reveal marker"
    );
}

/// CR 701.20e: Sibling hidden-zone look prompts (`Heist` over opponent's
/// library and `ArrangePlanarDeckTop` over the face-down planar deck) journal
/// `PrivateLook`, close local Undo as `HiddenInformation`, and never expose the
/// looked-at cards to opponents or spectators.
#[test]
fn sibling_private_look_prompts_journal_private_look_and_redact_opponents() {
    use engine::game::game_object::GameObject;
    use engine::types::ability::{Effect, QuantityExpr, ResolvedAbility};
    use engine::types::card_type::CardType;
    use engine::types::format::FormatConfig;
    use engine::types::identifiers::CardId;

    // 1. Heist (ChooseFromZoneChoice over opponent's library).
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    let opp_a = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let opp_b = scenario.add_real_card(P1, "Runeclaw Bear", Zone::Library, db);
    let source = scenario.add_creature(P0, "Heist Source", 2, 2).id();
    let mut runner = scenario.build();

    let before_heist = runner.state().clone();
    let journal_before = before_heist.resolved_rules_journal.entries().len();
    let heist = ResolvedAbility::new(
        Effect::Heist {
            target: engine::types::ability::TargetFilter::Any,
            look_count: 2,
        },
        vec![TargetRef::Player(P1)],
        source,
        P0,
    );
    let mut events = Vec::new();
    engine::game::effects::heist::resolve(runner.state_mut(), &heist, &mut events)
        .expect("heist resolves");

    let WaitingFor::ChooseFromZoneChoice {
        player, ref cards, ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 2);
    assert!(cards.contains(&opp_a) && cards.contains(&opp_b));
    assert_eq!(
        crossed_boundary(&before_heist, runner.state(), journal_before),
        Some(UndoBoundary::HiddenInformation),
        "heist closes local Undo as HiddenInformation"
    );
    assert!(
        runner
            .state()
            .resolved_rules_journal
            .entries_since(journal_before)
            .iter()
            .any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::PrivateLook(cmd))
                    if cmd.player == P0 && cmd.card_ids.len() == 2
            )),
        "heist journals a PrivateLook for the heister"
    );
    for card in [opp_a, opp_b] {
        assert!(!runner.state().revealed_cards.contains(&card));
        assert!(!runner.state().public_revealed_cards.contains(&card));
        assert_eq!(
            filter_state_for_viewer(runner.state(), P1).objects[&card].name,
            HIDDEN_CARD_NAME,
            "opponent cannot see which library cards were heisted"
        );
        assert_eq!(
            filter_state_for_unseated_viewer(runner.state()).objects[&card].name,
            HIDDEN_CARD_NAME,
            "spectator cannot see heisted library cards"
        );
    }

    // 2. ArrangePlanarDeckTop (ArrangePlanarDeckTopChoice over face-down planar deck).
    let mut state = GameState::new(FormatConfig::planechase(), 2, 13);
    state.waiting_for = WaitingFor::Priority { player: P0 };
    let plane_a = ObjectId(701);
    let plane_b = ObjectId(702);
    for (id, name) in [(plane_a, "Plane Alpha"), (plane_b, "Plane Beta")] {
        let mut obj = GameObject::new(id, CardId(id.0), P0, name.into(), Zone::Command);
        obj.card_types = CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Plane],
            subtypes: Vec::new(),
        };
        obj.face_down = true;
        state.objects.insert(id, obj);
        state.planar_deck.push_back(id);
    }
    let before_planar = state.clone();
    let journal_before = before_planar.resolved_rules_journal.entries().len();
    let arrange = ResolvedAbility::new(
        Effect::ArrangePlanarDeckTop {
            count: QuantityExpr::Fixed { value: 2 },
            keep_on_top: QuantityExpr::Fixed { value: 1 },
        },
        vec![],
        ObjectId(700),
        P0,
    );
    let mut planar_events = Vec::new();
    engine::game::effects::arrange_planar_deck::resolve(&mut state, &arrange, &mut planar_events)
        .expect("arrange_planar_deck resolves");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ArrangePlanarDeckTopChoice { player: P0, .. }
    ));
    assert_eq!(
        crossed_boundary(&before_planar, &state, journal_before),
        Some(UndoBoundary::HiddenInformation),
        "ArrangePlanarDeckTop closes local Undo as HiddenInformation"
    );
    assert!(
        state
            .resolved_rules_journal
            .entries_since(journal_before)
            .iter()
            .any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::PrivateLook(cmd))
                    if cmd.player == P0 && cmd.card_ids == vec![plane_a, plane_b]
            )),
        "ArrangePlanarDeckTop journals a PrivateLook for its controller"
    );
    for id in [plane_a, plane_b] {
        assert!(!state.revealed_cards.contains(&id));
        assert_eq!(
            filter_state_for_viewer(&state, P1).objects[&id].name,
            HIDDEN_CARD_NAME
        );
        assert_eq!(
            filter_state_for_unseated_viewer(&state).objects[&id].name,
            HIDDEN_CARD_NAME
        );
    }
}

/// The debug panel's turn restore is not an Undo step: it may restore a
/// checkpoint of the same game across any number of boundaries, while a step
/// back stays fenced to the live window. Neither reaches another game.
#[test]
fn a_turn_restore_crosses_closed_windows_but_a_step_back_does_not() {
    let mut scenario = main_phase();
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let turn_start = runner.state().clone();
    act(&mut runner, GameAction::PassPriority);
    act(&mut runner, GameAction::PassPriority);
    assert!(runner.state().undo_window > turn_start.undo_window);

    let installed = runner.state().local_checkpoint_boundary();
    let checkpoint = turn_start.local_checkpoint_boundary();
    assert_eq!(
        admit_undo_checkpoint(&installed, &checkpoint),
        Err(UndoCheckpointRefusal::WindowClosed)
    );
    assert_eq!(admit_turn_checkpoint(&installed, &checkpoint), Ok(()));
    let mut other_game = checkpoint;
    other_game.game_number += 1;
    assert_eq!(
        admit_undo_checkpoint(&installed, &other_game),
        Err(UndoCheckpointRefusal::OutsideGame)
    );
}

/// Recognizes the production prompt a look opens.
type PromptMatcher = fn(&WaitingFor) -> bool;

/// CR 701.20e: every private-look producer shows the cards only to the looking
/// player, through one authority. Printed cards: Opt (scry, CR 701.22a),
/// Consider (surveil, CR 701.25a), Impulse (a look at the top four cards) and
/// Demonic Tutor (a library search, CR 701.23a). Each look is the one its own
/// production prompt offers.
#[test]
fn every_private_look_is_shown_only_to_the_looking_player() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let looks: [(&str, ManaType, PromptMatcher); 4] = [
        ("Opt", ManaType::Blue, |waiting_for| {
            matches!(waiting_for, WaitingFor::ScryChoice { .. })
        }),
        ("Consider", ManaType::Blue, |waiting_for| {
            matches!(waiting_for, WaitingFor::SurveilChoice { .. })
        }),
        ("Impulse", ManaType::Blue, |waiting_for| {
            matches!(waiting_for, WaitingFor::DigChoice { .. })
        }),
        ("Demonic Tutor", ManaType::Black, |waiting_for| {
            matches!(waiting_for, WaitingFor::SearchChoice { .. })
        }),
    ];
    for (name, mana, prompt) in looks {
        let mut scenario = main_phase();
        scenario.with_library_top(P0, &["Island", "Swamp", "Plains", "Forest", "Mountain"]);
        scenario.with_library_top(P1, &["Island", "Swamp"]);
        let spell = scenario.add_real_card(P0, name, Zone::Hand, db);
        let mut runner = scenario.build();
        add_mana(&mut runner, P0, mana, 2);
        cast(&mut runner, spell, Vec::new());
        drive(&mut runner, prompt);
        let looked = last_private_look(runner.state(), P0);
        assert_shown_only_to(runner.state(), &looked, P0);
    }
}

/// CR 701.23a + CR 701.20e: a scoped group search shows the candidates only
/// to the searching player. They must never enter the public reveal sets
/// (opponents and spectators would read them there), and the look is
/// journaled as a private look, the command the Undo boundary scan reads.
#[test]
fn a_scoped_search_look_is_private_and_journaled() {
    let mut scenario = main_phase();
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let spell = scenario.add_real_card(P0, "Scheming Symmetry", Zone::Hand, db);
    let swamp = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest", "Forest"]);
    scenario.with_library_top(P1, &["Forest", "Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    let tap = tap_for_mana(&runner, swamp);
    runner.act(tap).expect("tap the Swamp for {B}");
    let card_id = runner.state().objects[&spell].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        },
    );
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        },
    );
    drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::SearchChoice { .. })
    });
    let WaitingFor::SearchChoice {
        player: searcher,
        cards: candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("reach guard: a search prompt is open");
    };
    let searcher = *searcher;
    let candidates = candidates.clone();
    assert!(
        !candidates.is_empty(),
        "reach guard: candidates were offered"
    );
    assert_shown_only_to(runner.state(), &candidates, searcher);
}

/// Ajani's Aid, verbatim Oracle text (Scryfall).
const AJANIS_AID: &str = "When this enchantment enters, you may search your library and/or graveyard for a card named Ajani, Valiant Protector, reveal it, and put it into your hand. If you search your library this way, shuffle.\nSacrifice this enchantment: Prevent all combat damage a creature of your choice would deal this turn.";

/// Ajani's Aid resolving for P0, stopped at its "you may search" offer. P0's
/// graveyard holds Ajani, Valiant Protector when `ajani_in_graveyard`, and P1
/// controls Ashiok, Dream Render ("Spells and abilities your opponents control
/// can't cause their controller to search their library.") when `ashiok`.
fn ajanis_aid_offer(ashiok: bool, ajani_in_graveyard: bool) -> (GameRunner, Option<ObjectId>) {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Island", "Swamp", "Plains"]);
    if ajani_in_graveyard {
        scenario.with_graveyard(P0, &["Ajani, Valiant Protector"]);
    }
    if ashiok {
        scenario.add_real_card(P1, "Ashiok, Dream Render", Zone::Battlefield, db);
    }
    let aid = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Ajani's Aid", AJANIS_AID)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::White],
            generic: 2,
        })
        .id();
    let mut runner = scenario.build();
    let ajani = runner.state().players[0].graveyard.iter().copied().next();
    if let Some(ajani) = ajani {
        let card = runner.state_mut().objects.get_mut(&ajani).unwrap();
        card.card_types.core_types = vec![CoreType::Planeswalker];
        card.base_card_types = card.card_types.clone();
    }
    add_mana(&mut runner, P0, ManaType::Green, 2);
    add_mana(&mut runner, P0, ManaType::White, 2);
    cast(&mut runner, aid, Vec::new());
    drive(&mut runner, |waiting_for| {
        matches!(waiting_for, WaitingFor::OptionalEffectChoice { .. })
    });
    (runner, ajani)
}

/// CR 400.2 + CR 701.23a: with Ashiok, Dream Render forbidding P0's library,
/// Ajani's Aid searches only P0's graveyard, a public zone. Accepting the
/// search shows P0 nothing new, so it records no look and Undo stays open.
#[test]
fn a_search_of_public_zones_only_keeps_the_window_open() {
    let (mut runner, ajani) = ajanis_aid_offer(true, true);
    let ajani = ajani.expect("reach guard: Ajani is in the graveyard");
    let offer = runner.state().clone();

    assert_eq!(
        act(
            &mut runner,
            GameAction::DecideOptionalEffect { accept: true }
        ),
        None,
        "searching only a graveyard discloses nothing"
    );
    let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "reach guard: the selection opens, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, &vec![ajani]);
    assert!(
        runner
            .state()
            .resolved_rules_journal
            .entries_since(offer.resolved_rules_journal.entries().len())
            .iter()
            .all(|entry| !matches!(entry.command, Some(ResolvedRulesCommand::PrivateLook(_)))),
        "no private look is journaled"
    );
    assert_eq!(admit(&runner, &offer), Ok(()));
}

/// CR 701.23a + CR 701.20e: without Ashiok, accepting Ajani's Aid's search
/// shows P0 the whole library, matching card or not. The look is journaled
/// for P0 alone and closes the window, before the selection opens and when
/// nothing in the library matches.
#[test]
fn a_library_search_looks_at_the_whole_library_and_closes_the_window() {
    for ajani_in_graveyard in [true, false] {
        let (mut runner, _) = ajanis_aid_offer(false, ajani_in_graveyard);
        let offer = runner.state().clone();
        let mut library = library_top(&runner, 3);

        // Accepting "search your library and/or graveyard" first asks which zones
        // to search; nothing hidden has been looked at yet, so Undo stays open.
        assert_eq!(
            act(
                &mut runner,
                GameAction::DecideOptionalEffect { accept: true }
            ),
            None,
            "the zone-selection prompt itself discloses nothing"
        );
        assert_eq!(admit(&runner, &offer), Ok(()));
        let library_branch = match &runner.state().waiting_for {
            WaitingFor::ChooseOneOfBranch { branches, .. } => branches
                .iter()
                .position(|branch| {
                    matches!(
                        branch.effect.as_ref(),
                        engine::types::ability::Effect::SearchLibrary { source_zones, .. }
                            if source_zones.contains(&Zone::Library)
                    )
                })
                .expect("expected a branch that searches the library"),
            other => panic!("expected zone-selection prompt, got {other:?}"),
        };
        let before_library_search = runner.state().clone();
        assert!(
            act(
                &mut runner,
                GameAction::ChooseBranch {
                    index: library_branch,
                }
            )
            .is_some(),
            "committing to search the library is irreversible"
        );
        assert_eq!(
            admit(&runner, &before_library_search),
            Err(UndoCheckpointRefusal::WindowClosed)
        );
        let mut looked = last_private_look(runner.state(), P0);
        looked.sort();
        library.sort();
        assert_eq!(looked, library, "P0 looked at every library card");
        let state = runner.state();
        for card in &library {
            assert!(
                !state.revealed_cards.contains(card) && !state.public_revealed_cards.contains(card),
                "a searched library card is not publicly revealed"
            );
            for view in [
                filter_state_for_viewer(state, P1),
                filter_state_for_unseated_viewer(state),
            ] {
                assert_eq!(view.objects[card].name, HIDDEN_CARD_NAME);
            }
        }
        assert_eq!(
            admit(&runner, &offer),
            Err(UndoCheckpointRefusal::WindowClosed)
        );
        if ajani_in_graveyard {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::SearchChoice { .. }),
                "reach guard: the look precedes the selection"
            );
        }
    }
}
