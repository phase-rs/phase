//! Issue #11477: the post-game board after a 1v1 game shows the game as it
//! ended, rather than with the loser's objects exiled before GameOver.
//!
//! CR 800.1: "A multiplayer game is a game that begins with more than two
//! players." CR 800.4a's departure (owned objects leave the game, control
//! effects giving the leaver control end, the leaver's stack objects that are
//! not cards cease to exist, the rest of what they control is exiled) is a
//! multiplayer rule. In a game that began with two players, a player's leaving
//! ends the game (CR 104.2a, CR 104.3a, CR 104.4a), and "a game ends
//! immediately" (CR 104.1), so no object moves and no control effect ends.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Act of Treason's Oracle text.
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that \
    creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

#[test]
fn two_player_lethal_damage_loss_preserves_loser_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 3);

    let p0_creature = scenario.add_creature(P0, "Attacker", 4, 4).id();
    let p1_creature = scenario.add_creature(P1, "Defender Bear", 2, 2).id();
    let bolt_id = scenario.add_bolt_to_hand(P0);

    let mut runner = scenario.build();

    let bolt_card_id = runner.state().objects[&bolt_id].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: bolt_id,
            card_id: bolt_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should succeed");

    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("select target");
    }

    runner.resolve_top();

    // P1 reaches 0 life and is eliminated, ending the game immediately (CR 104.1).
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(p) } if p == P0
        ),
        "Game should be over with P0 winning. Got: {:?}",
        runner.state().waiting_for
    );

    // CR 800.1 + CR 104.1: the losing player's permanents stay on the
    // battlefield the game ended with; CR 800.4a does not run in a duel.
    assert!(
        runner.state().battlefield.contains(&p1_creature),
        "loser's creature must remain on battlefield after 1v1 game end"
    );
    assert!(
        !runner.state().exile.contains(&p1_creature),
        "loser's creature must not be in exile after 1v1 game end"
    );
    assert!(
        runner.state().battlefield.contains(&p0_creature),
        "winner's creature must remain on battlefield"
    );
}

#[test]
fn two_player_concession_preserves_conceding_player_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let p0_creature = scenario.add_creature(P0, "Player Bear", 2, 2).id();
    let p1_creature = scenario.add_creature(P1, "Conceding Bear", 2, 2).id();

    let mut runner = scenario.build();

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede should succeed");

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(p) } if p == P0
        ),
        "Game should be over with P0 winning after P1 concedes. Got: {:?}",
        runner.state().waiting_for
    );

    assert!(
        runner.state().battlefield.contains(&p1_creature),
        "conceding player's creature must remain on battlefield after 1v1 concession"
    );
    assert!(
        !runner.state().exile.contains(&p1_creature),
        "conceding player's creature must not be in exile after 1v1 concession"
    );
    assert!(runner.state().battlefield.contains(&p0_creature));
}

/// CR 800.1 + CR 104.3a + CR 104.1: P0 resolves Act of Treason on P1's Grizzly
/// Bears, then concedes that turn. The two-player game ends with the Bears under
/// P0's control, and that is how the final state shows them: the control effect
/// does not end (CR 800.4a's second step is a multiplayer rule), and P0's cards
/// stay in P0's graveyard and hand.
///
/// REVERT-FAILING: ending control effects in a duel hands the Bears back to P1,
/// and sweeping the other zones exiles Act of Treason and the card in hand.
#[test]
fn two_player_concession_keeps_a_resolved_control_effect_and_every_zone() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .with_mana_cost(ManaCost::zero())
        .id();
    let in_hand = scenario.add_creature_to_hand(P0, "Spare Bear", 2, 2).id();
    let mut runner = scenario.build();

    runner.cast(treason).target_objects(&[bears]).resolve();
    assert_eq!(
        runner.state().objects[&bears].controller,
        P0,
        "reach: Act of Treason resolved and P0 controls the Bears"
    );
    assert_eq!(runner.state().objects[&treason].zone, Zone::Graveyard);

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes");

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
    assert!(runner.state().battlefield.contains(&bears));
    assert_eq!(
        runner.state().objects[&bears].controller,
        P0,
        "the Bears stay under the control they had when the game ended"
    );
    assert_eq!(runner.state().objects[&treason].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&in_hand].zone, Zone::Hand);
}

/// Verified Scryfall Oracle text for Door to Nothingness.
const DOOR_TO_NOTHINGNESS: &str = "This artifact enters tapped.\n\
    {W}{W}{U}{U}{B}{B}{R}{R}{G}{G}, {T}, Sacrifice this artifact: Target player loses the game.";

/// CR 109.1 + CR 608.2n + CR 104.1: When an activated ability ends a duel
/// during its resolution (Door to Nothingness targeting P1), the terminal stack
/// and board projection retain the resolving activated ability while retiring
/// its live carrier, and P1's battlefield stays intact.
#[test]
fn two_player_activated_ability_loss_preserves_ability_on_terminal_stack() {
    use engine::types::game_state::StackEntryKind;
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::{ManaType, ManaUnit};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let door = scenario
        .add_artifact_from_oracle(P0, "Door to Nothingness", DOOR_TO_NOTHINGNESS)
        .id();
    let p1_bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.with_mana_pool(
        P0,
        [
            ManaType::White,
            ManaType::White,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Black,
            ManaType::Red,
            ManaType::Red,
            ManaType::Green,
            ManaType::Green,
        ]
        .into_iter()
        .map(|mt| ManaUnit::new(mt, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    // Door to Nothingness enters tapped; start it untapped so P0 can activate it immediately.
    runner.state_mut().objects.get_mut(&door).unwrap().tapped = false;

    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: door,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating Door to Nothingness must succeed");
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("select P1 as Door to Nothingness target");
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: Door to Nothingness activation is on the stack"
    );
    let ability_entry_id = runner.state().stack[0].id;

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");

    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert!(
        state.battlefield.contains(&p1_bear),
        "CR 800.1 + CR 104.1: loser's creature stays on the battlefield"
    );
    assert_eq!(
        state.stack.len(),
        1,
        "CR 109.1 + CR 608.2n + CR 104.1: terminal stack preserves the resolving activated ability"
    );
    assert_eq!(state.stack[0].id, ability_entry_id);
    assert!(matches!(
        state.stack[0].kind,
        StackEntryKind::ActivatedAbility { source_id, .. } if source_id == door
    ));
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty());

    let views = engine::game::derived_views::derive_views(state, None);
    assert_eq!(views.stack_display_groups.len(), 1);
    assert_eq!(
        views.stack_display_groups[0].representative,
        ability_entry_id
    );
    assert_eq!(
        views.stack_entry_details[&ability_entry_id].source_name,
        "Door to Nothingness"
    );
    assert!(matches!(
        views.stack_entry_details[&ability_entry_id].ability_kind,
        Some(engine::game::derived_views::StackAbilityKindView::Activated { .. })
    ));
}

/// Verified Scryfall Oracle texts for Rhystic Study, Opt, and Laboratory Maniac.
const RHYSTIC_STUDY: &str =
    "Whenever an opponent casts a spell, you may draw a card unless that player pays {1}.";
const OPT: &str =
    "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";
const LABORATORY_MANIAC: &str =
    "If you would draw a card while your library has no cards in it, you win the game instead.";

fn setup_rhystic_study_unless_prompt(
    with_lab_maniac: bool,
) -> (
    engine::game::scenario::GameRunner,
    engine::types::identifiers::ObjectId,
    engine::types::identifiers::ObjectId,
    engine::types::identifiers::ObjectId,
) {
    use engine::types::mana::{ManaColor, ManaCostShard};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let study = scenario
        .add_enchantment_from_oracle(P0, "Rhystic Study", RHYSTIC_STUDY)
        .id();
    if with_lab_maniac {
        scenario.add_creature_from_oracle(P0, "Laboratory Maniac", 2, 2, LABORATORY_MANIAC);
    }
    let opt = scenario
        .add_spell_to_hand_from_oracle(P1, "Opt", true, OPT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    scenario.add_basic_land(P1, ManaColor::Blue);
    scenario.add_basic_land(P1, ManaColor::Blue);

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
    }

    runner.cast(opt).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "reach guard: [Opt, Rhystic Study trigger] on the stack"
    );
    let trigger_id = runner.state().stack[1].id;

    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes on Rhystic Study trigger");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes on Rhystic Study trigger");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("P0 accepts Rhystic Study optional draw");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::UnlessPayment { player, .. } if player == P1
        ),
        "reach guard: Rhystic Study trigger pauses on UnlessPayment for P1, got {:?}",
        runner.state().waiting_for
    );
    (runner, opt, study, trigger_id)
}

fn assert_terminal_rhystic_stack_preserved(
    runner: &engine::game::scenario::GameRunner,
    opt: engine::types::identifiers::ObjectId,
    study: engine::types::identifiers::ObjectId,
    trigger_id: engine::types::identifiers::ObjectId,
) {
    use engine::types::game_state::{PersistedGameState, StackEntryKind};

    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(
        state.stack.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![opt, trigger_id],
        "CR 109.1 + CR 405.2 + CR 104.1: terminal stack preserves [Opt, Rhystic Study trigger]"
    );
    assert!(matches!(
        state.stack[1].kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if source_id == study
    ));
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty());

    let views = engine::game::derived_views::derive_views(state, None);
    assert_eq!(
        views
            .stack_display_groups
            .iter()
            .map(|g| g.representative)
            .collect::<Vec<_>>(),
        vec![opt, trigger_id]
    );
    assert_eq!(
        views.stack_entry_details[&trigger_id].source_name,
        "Rhystic Study"
    );
    assert_eq!(
        views.stack_entry_details[&trigger_id].ability_kind,
        Some(engine::game::derived_views::StackAbilityKindView::Triggered)
    );

    let encoded = serde_json::to_string(&PersistedGameState::capture(state.clone()))
        .expect("terminal state with preserved trigger encodes");
    let decoded = serde_json::from_str::<PersistedGameState>(&encoded)
        .expect("terminal state with preserved trigger decodes")
        .into_game_state()
        .expect("terminal state with preserved trigger passes checked restore");
    assert_eq!(
        decoded.stack.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![opt, trigger_id]
    );
}

/// CR 109.1 + CR 104.3a + CR 104.1: Conceding while Rhystic Study's triggered
/// ability is paused at `WaitingFor::UnlessPayment` preserves `[Opt, Rhystic
/// Study trigger]` in exact stack order and board projection, and round-trips.
#[test]
fn rhystic_study_concession_during_unless_payment_preserves_trigger_above_spell() {
    let (mut runner, opt, study, trigger_id) = setup_rhystic_study_unless_prompt(false);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at Rhystic Study prompt");

    assert_terminal_rhystic_stack_preserved(&runner, opt, study, trigger_id);
}

/// CR 109.1 + CR 608.2n + CR 104.1: Resuming a paused triggered ability
/// (P1 declines Rhystic Study's {1}, P0 accepts the draw with Laboratory Maniac
/// and an empty library) ends the duel mid-resolution and preserves `[Opt,
/// Rhystic Study trigger]` in exact stack order and board projection.
#[test]
fn rhystic_study_resumed_trigger_laboratory_maniac_win_preserves_trigger_above_spell() {
    let (mut runner, opt, study, trigger_id) = setup_rhystic_study_unless_prompt(true);
    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .expect("P1 declines Rhystic Study {1}");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("P0 accepts Rhystic Study draw");
    }

    assert_terminal_rhystic_stack_preserved(&runner, opt, study, trigger_id);
}
