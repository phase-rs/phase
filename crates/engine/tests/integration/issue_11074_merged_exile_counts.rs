//! Issue #11074 — a merged permanent exiled by an effect counts once, not once
//! per component, for permanent/creature-noun "for each ... exiled this way"
//! counts (CR 730.3: one permanent leaves the battlefield, its components are
//! put into the appropriate zone). Witnesses: Declaration in Stone
//! ("investigates for each nontoken creature exiled this way") and Abdel
//! Adrian ("a Soldier token for each permanent exiled this way"), both with
//! Gemrazer mutated onto another creature. The Declaration board's count
//! reads the event-published tracked set, so it discriminates the collapse
//! guard in `filtered_tracked_set_size`; Abdel's ordinary interactive exile
//! publishes the single selected id, so that board is preservation coverage.
//!
//! The token-order boards pin CR 730.2d: a merged permanent containing a
//! token is a token only if the topmost component is a token — Gemrazer over
//! a Squirrel token is nontoken (one Clue), the Squirrel over Gemrazer is a
//! token (zero Clues).
//!
//! The Gruff Triplets board pins CR 400.7 across rechecks: the original
//! enters trigger rechecks against its OWN departure (the Cloudshift blink,
//! nontoken), never the later token-topped merged pile's departure at the
//! same storage id, while the returned incarnation's trigger rechecks
//! against the pile's token departure and fails its intervening-if.

use engine::game::merge::MergeSide;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{CastingVariant, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::collections::VecDeque;

fn pool(units: &[ManaType]) -> Vec<ManaUnit> {
    units
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

/// Battlefield Clue tokens (CR 111.10f) controlled by `player`.
fn clues_controlled(state: &GameState, player: PlayerId) -> usize {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.controller == player && o.card_types.subtypes.iter().any(|s| s == "Clue"))
        .count()
}

/// Battlefield Soldier tokens controlled by `player`.
fn soldiers_controlled(state: &GameState, player: PlayerId) -> usize {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| {
            o.controller == player
                && o.is_token
                && o.card_types.subtypes.iter().any(|s| s == "Soldier")
        })
        .count()
}

/// Advance the turn structure until `player` holds priority in their
/// precombat main phase, answering combat declarations with empty ones.
fn advance_to_main_of(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..60 {
        let state = runner.state();
        if state.active_player == player && state.phase == Phase::PreCombatMain {
            return;
        }
        match state.waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .declare_attackers(&[])
                    .expect("an empty attack declaration is accepted");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("an empty block declaration is accepted");
            }
            WaitingFor::Priority { .. } => {
                if state.phase == Phase::PreCombatMain {
                    runner.advance_to_phase(Phase::End);
                } else {
                    runner.advance_to_phase(Phase::PreCombatMain);
                }
            }
            other => panic!("unexpected prompt while advancing the turn: {other:?}"),
        }
    }
    panic!("the turn did not reach {player:?}'s precombat main phase");
}

/// Add mana to a player's pool mid-game (CR 106.4 + CR 500.5: pools empty as
/// each step and phase ends, so a pool seeded at build does not survive the
/// turn advance).
fn fund(runner: &mut GameRunner, player: PlayerId, units: &[ManaType]) {
    let seat = player.0 as usize;
    for unit in pool(units) {
        runner.state_mut().players[seat].mana_pool.add(unit);
    }
}

/// Cast Gemrazer (real card, fixture) for its mutate cost onto `host`,
/// answer the merge-placement choice with `side`, and settle to priority.
fn mutate_gemrazer(runner: &mut GameRunner, gemrazer: ObjectId, host: ObjectId, side: MergeSide) {
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(host)
        .commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::MutateMergeChoice { player, .. } if player == runner.state().objects[&gemrazer].controller
        ),
        "the merge placement is the mutating player's choice; got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseMutateMergeSide { side })
        .expect("the merge placement is accepted");
    // Gemrazer's mutate trigger (destroy an artifact or enchantment an
    // opponent controls) has no legal target on these boards.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the merge settles with an empty stack; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&host].merged_components.len(),
        2,
        "reach-guard: host and Gemrazer are one merged permanent"
    );
    assert!(
        runner.state().objects[&host]
            .merged_components
            .contains(&gemrazer),
        "reach-guard: Gemrazer is a component of the pile"
    );
}

#[test]
fn declaration_in_stone_exiling_a_two_card_merged_permanent_investigates_once() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // P0 builds the merged pile on their turn; P1 casts Declaration at it on
    // P1's turn, so "that player" (the pile's controller) is P0.
    let grizzly = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let declaration = scenario.add_real_card(P1, "Declaration in Stone", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Colorless,
        ]),
    );
    scenario.with_mana_pool(
        P1,
        pool(&[ManaType::White, ManaType::Colorless, ManaType::Colorless]),
    );
    scenario.with_library_top(P0, &["P0 Filler A", "P0 Filler B", "P0 Filler C"]);
    scenario.with_library_top(P1, &["P1 Filler A", "P1 Filler B", "P1 Filler C"]);
    let mut runner = scenario.build();

    mutate_gemrazer(&mut runner, gemrazer, grizzly, MergeSide::Top);
    advance_to_main_of(&mut runner, P1);
    fund(
        &mut runner,
        P1,
        &[ManaType::White, ManaType::Colorless, ManaType::Colorless],
    );

    let outcome = runner.cast(declaration).target_object(grizzly).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Declaration in Stone resolves cleanly, got {:?}",
        outcome.final_waiting_for()
    );

    // CR 730.3: both physical cards reach exile…
    for component in [grizzly, gemrazer] {
        assert_eq!(
            runner.state().objects[&component].zone,
            Zone::Exile,
            "each component of the merged permanent is exiled"
        );
    }
    // …but one permanent left the battlefield, so one Clue — not two.
    assert_eq!(
        clues_controlled(runner.state(), P0),
        1,
        "one merged permanent exiled this way investigates once"
    );
    assert_eq!(clues_controlled(runner.state(), P1), 0);
}

/// Build P0's merged pile: a real Squirrel token (Chatter of the Squirrel)
/// with Gemrazer mutated onto it, then advance to P1's main phase.
/// Returns (runner, gemrazer, token, declaration).
fn squirrel_token_pile(side: MergeSide) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chatter = scenario.add_real_card(P0, "Chatter of the Squirrel", Zone::Hand, db);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let declaration = scenario.add_real_card(P1, "Declaration in Stone", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
        ]),
    );
    scenario.with_mana_pool(
        P1,
        pool(&[ManaType::White, ManaType::Colorless, ManaType::Colorless]),
    );
    scenario.with_library_top(P0, &["P0 Filler A", "P0 Filler B", "P0 Filler C"]);
    scenario.with_library_top(P1, &["P1 Filler A", "P1 Filler B", "P1 Filler C"]);
    let mut runner = scenario.build();

    let outcome = runner.cast(chatter).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Chatter of the Squirrel resolves cleanly, got {:?}",
        outcome.final_waiting_for()
    );
    let token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let object = &runner.state().objects[id];
            object.is_token
                && object.controller == P0
                && object.card_types.subtypes.iter().any(|s| s == "Squirrel")
        })
        .expect("reach-guard: the Squirrel token exists");
    assert_eq!(
        runner.state().objects[&token].merged_components.len(),
        0,
        "reach-guard: the token starts unmerged"
    );

    mutate_gemrazer(&mut runner, gemrazer, token, side);
    advance_to_main_of(&mut runner, P1);
    fund(
        &mut runner,
        P1,
        &[ManaType::White, ManaType::Colorless, ManaType::Colorless],
    );
    (runner, gemrazer, token, declaration)
}

#[test]
fn declaration_in_stone_gemrazer_over_squirrel_token_is_nontoken_and_investigates_once() {
    // CR 730.2d: the topmost component (Gemrazer, a card) is not a token, so
    // the merged permanent is nontoken — Declaration investigates for it.
    let (mut runner, gemrazer, token, declaration) = squirrel_token_pile(MergeSide::Top);

    let outcome = runner.cast(declaration).target_object(token).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Declaration in Stone resolves cleanly, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&gemrazer].zone,
        Zone::Exile,
        "the Gemrazer component is exiled"
    );
    assert!(
        !runner.state().battlefield.contains(&token),
        "the merged permanent left the battlefield"
    );
    assert_eq!(
        clues_controlled(runner.state(), P0),
        1,
        "Gemrazer on top makes the pile nontoken: one Clue"
    );
    assert_eq!(clues_controlled(runner.state(), P1), 0);
}

#[test]
fn declaration_in_stone_squirrel_token_over_gemrazer_is_a_token_and_never_investigates() {
    // CR 730.2d: the topmost component (the Squirrel token) is a token, so
    // the merged permanent is a token — "nontoken creature" never counts it.
    let (mut runner, gemrazer, token, declaration) = squirrel_token_pile(MergeSide::Bottom);

    let outcome = runner.cast(declaration).target_object(token).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Declaration in Stone resolves cleanly, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&gemrazer].zone,
        Zone::Exile,
        "the Gemrazer component is exiled"
    );
    assert!(
        !runner.state().battlefield.contains(&token),
        "the merged permanent left the battlefield"
    );
    assert_eq!(
        clues_controlled(runner.state(), P0),
        0,
        "the Squirrel on top makes the pile a token: no Clue"
    );
    assert_eq!(clues_controlled(runner.state(), P1), 0);
}

#[test]
fn abdel_adrian_exiling_a_merged_permanent_creates_one_soldier() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let grizzly = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let abdel = scenario.add_real_card(P0, "Abdel Adrian, Gorion's Ward", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::White,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();

    mutate_gemrazer(&mut runner, gemrazer, grizzly, MergeSide::Bottom);

    let outcome = runner.cast(abdel).resolve();
    let offered = match outcome.final_waiting_for() {
        WaitingFor::EffectZoneChoice { cards, .. } => cards.clone(),
        other => {
            panic!("Abdel Adrian's enters trigger must park on its exile choice, got {other:?}")
        }
    };
    // CR 730.2b: The merged pile is one permanent. Select its survivor.
    assert!(
        offered.contains(&grizzly),
        "the choice offers the merged permanent's survivor: {offered:?}"
    );

    // Exiling the survivor exiles the whole merged permanent (CR 730.3).
    runner
        .act(GameAction::SelectCards {
            cards: vec![grizzly],
        })
        .expect("exiling the merged permanent is a legal answer");
    runner.advance_until_stack_empty();

    for component in [grizzly, gemrazer] {
        assert_eq!(
            runner.state().objects[&component].zone,
            Zone::Exile,
            "each component of the merged permanent is exiled"
        );
    }
    assert_eq!(
        soldiers_controlled(runner.state(), P0),
        1,
        "one permanent exiled this way makes one Soldier (CR 730.3)"
    );
    assert_eq!(
        runner.state().objects[&abdel].zone,
        Zone::Battlefield,
        "Abdel Adrian stays on the battlefield"
    );
}

/// Pass priority (answering merge-placement and trigger-ordering prompts)
/// until `done` holds. Panics on any other prompt.
fn drive_until(
    runner: &mut GameRunner,
    what: &str,
    mut done: impl FnMut(&GameRunner) -> bool,
    sides: &mut VecDeque<MergeSide>,
) {
    for _ in 0..400 {
        if done(runner) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("a priority pass is accepted");
            }
            WaitingFor::MutateMergeChoice { .. } => {
                let side = sides
                    .pop_front()
                    .unwrap_or_else(|| panic!("{what}: unexpected merge placement prompt"));
                runner
                    .act(GameAction::ChooseMutateMergeSide { side })
                    .expect("the merge placement is accepted");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("ordering the triggers is accepted");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .declare_attackers(&[])
                    .expect("an empty attack declaration is accepted");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("an empty block declaration is accepted");
            }
            other => panic!("{what}: unexpected prompt {other:?}"),
        }
    }
    panic!("{what}: drive did not reach its stop condition");
}

fn top_trigger_id(state: &GameState) -> Option<ObjectId> {
    state.stack.last().and_then(|entry| {
        matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }).then_some(entry.id)
    })
}

/// Count ALL tokens controlled by P0.
fn count_all_tokens(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.is_token && o.controller == P0)
        .count()
}

/// Count Gruff Triplets tokens controlled by P0.
fn count_triplets_tokens(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.name == "Gruff Triplets" && o.is_token && o.controller == P0)
        .count()
}

#[test]
fn gruff_triplets_original_trigger_rechecks_its_own_incarnation_not_the_later_pile() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let triplets = scenario.add_real_card(P0, "Gruff Triplets", Zone::Hand, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    let dirge_bat = scenario.add_real_card(P0, "Dirge Bat", Zone::Hand, db);
    let double_major = scenario.add_real_card(P0, "Double Major", Zone::Hand, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Blue,
        ]),
    );
    scenario.with_mana_pool(
        P1,
        pool(&[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    let mut sides: VecDeque<MergeSide> = VecDeque::new();

    // Gruff Triplets enters; its "if it isn't a token" trigger goes on the
    // stack (T1) and stays there while the rest of the turn happens.
    runner.cast(triplets).commit();
    drive_until(
        &mut runner,
        "Triplets spell resolution",
        |r| r.state().stack.len() == 1 && top_trigger_id(r.state()).is_some(),
        &mut sides,
    );
    let t1 = top_trigger_id(runner.state()).expect("the original enters trigger is on the stack");

    // Blink Triplets in response to T1; the returned incarnation's own
    // enters trigger (T2) goes on the stack above T1.
    runner.cast(cloudshift).target_object(triplets).commit();
    drive_until(
        &mut runner,
        "Cloudshift resolution",
        |r| r.state().stack.len() == 2 && top_trigger_id(r.state()).is_some_and(|id| id != t1),
        &mut sides,
    );
    let t2 = top_trigger_id(runner.state()).expect("the returned incarnation's trigger is on top");
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == t1),
        "the original trigger is still on the stack under T2"
    );

    // Dirge Bat for mutate onto the returned Triplets, copied by Double
    // Major. The copy merges on top (token-topped pile, CR 730.2d), the
    // original underneath.
    runner
        .cast(dirge_bat)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(triplets)
        .commit();
    runner.cast(double_major).target_object(dirge_bat).commit();
    sides.push_back(MergeSide::Top);
    sides.push_back(MergeSide::Bottom);
    drive_until(
        &mut runner,
        "mutate merges",
        |r| {
            let ids: Vec<ObjectId> = r.state().stack.iter().map(|entry| entry.id).collect();
            ids == vec![t1, t2] && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        },
        &mut sides,
    );

    let pile = runner.state().objects[&triplets].merged_components.clone();
    assert_eq!(
        pile.len(),
        3,
        "copy + original + Triplets are one pile: {pile:?}"
    );
    let copy = pile[0];
    assert_ne!(copy, dirge_bat, "the topmost component is the spell copy");
    assert_ne!(copy, triplets, "the topmost component is the spell copy");
    assert!(
        runner.state().objects[&copy].is_token,
        "the copied spell's component is token-marked"
    );

    // The opponent destroys the pile before either Triplets trigger resolves.
    drive_until(
        &mut runner,
        "priority to the opponent",
        |r| matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        &mut sides,
    );
    runner.cast(murder).target_object(triplets).commit();

    // Resolve T2 (returned incarnation's trigger) first — it must create 0 tokens.
    drive_until(
        &mut runner,
        "T2 resolves",
        |r| r.state().stack.len() == 1 && r.state().stack[0].id == t1,
        &mut sides,
    );
    let t2_tokens = count_all_tokens(runner.state());
    assert_eq!(
        t2_tokens, 0,
        "T2 (returned incarnation) rechecks the token-topped pile and fails: 0 tokens"
    );

    // Resolve T1 (original incarnation's trigger) — it must create 2 tokens,
    // both named Gruff Triplets.
    drive_until(
        &mut runner,
        "T1 resolves",
        |r| r.state().stack.is_empty(),
        &mut sides,
    );
    let t1_all_tokens = count_all_tokens(runner.state());
    let t1_triplets_tokens = count_triplets_tokens(runner.state());
    assert_eq!(
        t1_all_tokens, 2,
        "T1 (original incarnation) creates exactly two tokens total"
    );
    assert_eq!(
        t1_triplets_tokens, 2,
        "T1 (original incarnation) rechecks its Cloudshift departure and passes: 2 Gruff Triplets tokens"
    );

    // Both printed components of the destroyed pile are in the graveyard.
    for component in [triplets, dirge_bat] {
        assert_eq!(
            runner.state().objects[&component].zone,
            Zone::Graveyard,
            "each printed component reaches the graveyard"
        );
    }
}
