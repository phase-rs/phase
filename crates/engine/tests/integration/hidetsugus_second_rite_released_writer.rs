//! Recordings of Hidetsugu's Second Rite written by the released v0.149.0 engine (replay
//! format 13), read through the production loader.
//!
//! That engine cast "If target player has exactly 10 life, Hidetsugu's Second Rite deals 10
//! damage to that player." without a target, and the spell dealt 10 damage to its caster at
//! any life total. Now it targets a player (CR 601.2c). `TARGET_LIFE_CHECK_FORMAT_VERSION`
//! refuses an older recording at the step where that matters. How the files were
//! produced is recorded in `tests/fixtures/second_rite_v0_149_v13.provenance`; never
//! regenerate them.

use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::combat::AttackTarget;
use engine::game::derived_views::derive_views;
use engine::game::engine::apply;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{CastChoice, GameAction};
use engine::types::game_state::{
    AutoPassRequest, CastOfferKind, CastPaymentMode, GameState, PriorityPassingMode, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{ReplayLog, REPLAY_FORMAT_VERSION, TARGET_LIFE_CHECK_FORMAT_VERSION};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const CAST: &str = include_str!("../fixtures/second_rite_v0_149_v13_cast.json");
const HEXPROOF_OPPONENT: &str =
    include_str!("../fixtures/second_rite_v0_149_v13_hexproof_opponent.json");
const MANUAL_PAYMENT: &str = include_str!("../fixtures/second_rite_v0_149_v13_manual_payment.json");

const SECOND_RITE: &str = "Hidetsugu's Second Rite";

/// The released recording and the step that casts Second Rite, its last cast.
fn released(recording: &str) -> (ReplayLog, u32) {
    let log: ReplayLog = serde_json::from_str(recording).expect("decode the released recording");
    assert_eq!(log.format_version, Some(13), "the released writer's format");
    let cast = log
        .actions
        .iter()
        .rposition(|recorded| matches!(recorded.action, GameAction::CastSpell { .. }))
        .expect("the recording casts Second Rite");
    assert_eq!(cast + 3, log.actions.len(), "both players then pass");
    (log, cast as u32)
}

fn play(log: ReplayLog) -> ReplayPlayer {
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the recording")
}

fn assert_refused(player: &mut ReplayPlayer, step: u32) {
    let error = player
        .seek(step + 1)
        .expect_err("the recording is refused at this step");
    assert!(
        matches!(
            &error,
            ReplayError::Desync { index, message }
                if *index == step
                    && message.contains(&format!("version {TARGET_LIFE_CHECK_FORMAT_VERSION}"))
        ),
        "{error:?}"
    );
}

/// The cast opens a prompt the released engine never had, so it is refused at once: also when
/// the recording ends there, or after the opponent's concession.
#[test]
fn a_cast_without_a_target_is_refused_at_the_cast() {
    let (log, cast) = released(CAST);
    let mut ends_at_cast = log.clone();
    ends_at_cast.actions.truncate(cast as usize + 1);
    let mut ends_at_concession = ends_at_cast.clone();
    ends_at_concession.push_action(P1, GameAction::Concede { player_id: P1 });
    for log in [log.clone(), ends_at_cast, ends_at_concession] {
        let last = log.actions.len() as u32;
        let mut player = play(log);
        player.seek(cast).expect("the prefix replays");
        assert_refused(&mut player, cast);
        assert!(player.seek(last).is_err(), "the last frame is refused too");
    }

    let mut current = log;
    current.format_version = Some(REPLAY_FORMAT_VERSION);
    let mut player = play(current);
    let prompt = player.seek(cast + 1).expect("the current format replays");
    assert!(
        matches!(
            prompt.waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "{:?}",
        prompt.waiting_for
    );
}

/// Aegis of the Gods ("You have hexproof.") leaves P0 as the only legal target. The engine
/// chooses it without a prompt, and both recorded passes would be legal.
#[test]
fn a_cast_with_one_legal_target_is_refused_at_the_cast() {
    let (log, cast) = released(HEXPROOF_OPPONENT);
    let mut player = play(log.clone());
    player.seek(cast).expect("the prefix replays");
    assert_refused(&mut player, cast);

    let mut current = log;
    current.format_version = Some(REPLAY_FORMAT_VERSION);
    let mut player = play(current);
    let state = player.seek(cast + 1).expect("the current format replays");
    let entry = state.stack.back().expect("Second Rite is on the stack");
    assert_eq!(
        entry.ability().expect("a spell ability").targets,
        [TargetRef::Player(P0)]
    );
    let end = player.seek(cast + 3).expect("both players pass");
    assert!(end.stack.is_empty());
}

/// The same board, with P0 paying by hand. The released recording ends at the payment prompt,
/// where Second Rite waits on the stack without a target. Now it has one there (CR 601.2c), so
/// that frame is refused, before the spell counts as cast.
#[test]
fn a_manual_payment_prompt_that_shows_a_target_is_refused() {
    let log: ReplayLog =
        serde_json::from_str(MANUAL_PAYMENT).expect("decode the released recording");
    assert_eq!(log.format_version, Some(13), "the released writer's format");
    let cast = log.actions.len() as u32 - 1;
    assert!(matches!(
        log.actions[cast as usize].action,
        GameAction::CastSpell {
            payment_mode: CastPaymentMode::Manual,
            ..
        }
    ));
    let mut player = play(log.clone());
    player.seek(cast).expect("the prefix replays");
    assert_refused(&mut player, cast);

    let mut current = log;
    current.format_version = Some(REPLAY_FORMAT_VERSION);
    let mut player = play(current);
    let state = player.seek(cast + 1).expect("the current format replays");
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "{:?}",
        state.waiting_for
    );
    let stack = derive_views(state, Some(P0)).stack_entry_details;
    let shown: Vec<_> = stack
        .values()
        .flat_map(|entry| &entry.targets)
        .map(|shown| &shown.target)
        .collect();
    assert_eq!(shown, [&TargetRef::Player(P0)]);
}

/// `actions` recorded from `board` before the spell had a target, and the same in the current
/// format.
fn recorded_from(board: &GameState, actions: &[(PlayerId, GameAction)]) -> [ReplayPlayer; 2] {
    let (released, _) = released(CAST);
    [TARGET_LIFE_CHECK_FORMAT_VERSION - 1, REPLAY_FORMAT_VERSION].map(|version| {
        let mut log = ReplayLog::new(released.header.clone());
        log.format_version = Some(version);
        for (actor, action) in actions {
            log.push_action(*actor, action.clone());
        }
        ReplayPlayer::from_test_checkpoint(log, board.clone())
    })
}

/// Second Rite on top of P0's library, with True Believer ("You have shroud.") on both sides,
/// so no player is a legal target.
fn no_legal_target(phase: Phase) -> (GameScenario, ObjectId) {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    for player in [P0, P1] {
        scenario.add_real_card(player, "True Believer", Zone::Battlefield, db);
    }
    let rite = scenario.add_real_card(P0, SECOND_RITE, Zone::Library, db);
    (scenario, rite)
}

const PASS: GameAction = GameAction::PassPriority;

/// Omen Machine ("… Otherwise, the player casts it without paying its mana cost if able.")
/// exiles Second Rite in P0's draw step. This engine casts no card through Omen Machine. Nor did
/// v0.149.0 (`74f777c6d7`), checked there by hand with the same board. An older recording
/// therefore already shows Second Rite in exile, and replays.
#[test]
fn omen_machine_leaves_second_rite_in_exile_in_both_formats() {
    let db = shared_card_db().expect("the integration card database");
    let (mut scenario, rite) = no_legal_target(Phase::Upkeep);
    scenario.add_real_card(P0, "Omen Machine", Zone::Battlefield, db);
    let board = scenario.build().state().clone();
    let passes = [P0, P1, P0, P1, P0, P1].map(|player| (player, PASS));

    for mut recording in recorded_from(&board, &passes) {
        let trigger = recording.seek(3).expect("the trigger waits");
        assert_eq!(trigger.stack.len(), 1);
        let after = recording.seek(4).expect("the trigger resolves");
        assert_eq!(after.objects[&rite].zone, Zone::Exile);
        assert!(after.stack.is_empty());
        recording.seek(6).expect("the later passes are legal");
    }
}

/// Sunforger ("{R}{W}, Unattach this Equipment: Search your library for a red or white instant
/// card with mana value 4 or less and cast that card without paying its mana cost. …") finds
/// Second Rite. The old engine cast it without a target. Now it is not cast. Drannith Magistrate
/// ("Your opponents can't cast spells from anywhere other than their hands.") stopped the cast
/// in the old engine too, so that recording replays.
#[test]
fn a_mandatory_cast_that_is_now_impossible_is_refused() {
    let db = shared_card_db().expect("the integration card database");
    for magistrate in [false, true] {
        let (mut scenario, rite) = no_legal_target(Phase::PreCombatMain);
        for land in ["Mountain", "Plains"] {
            for _ in 0..4 {
                scenario.add_real_card(P0, land, Zone::Battlefield, db);
            }
        }
        if magistrate {
            scenario.add_real_card(P1, "Drannith Magistrate", Zone::Battlefield, db);
        }
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let sunforger = scenario.add_real_card(P0, "Sunforger", Zone::Battlefield, db);
        let mut state = scenario.build().state().clone();
        let mut act = |player, action| apply(&mut state, player, action).expect("a legal action");
        let ability = |ability_index| GameAction::ActivateAbility {
            source_id: sunforger,
            ability_index,
            payment_mode: Default::default(),
        };
        act(P0, ability(1));
        act(
            P0,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            },
        );
        act(P0, PASS);
        act(P1, PASS);
        act(P0, ability(0));

        let find = GameAction::SelectCards { cards: vec![rite] };
        let actions = [(P0, PASS), (P1, PASS), (P0, find)];
        let [mut older, mut current] = recorded_from(&state, &actions);
        let search = older.seek(2).expect("the search itself replays");
        assert!(
            matches!(search.waiting_for, WaitingFor::SearchChoice { .. }),
            "{:?}",
            search.waiting_for
        );
        if magistrate {
            older.seek(3).expect("the cast was not possible before");
        } else {
            assert_refused(&mut older, 2);
        }
        let after = current.seek(3).expect("the current format replays");
        assert!(after.stack.is_empty(), "Second Rite is not cast");
        assert!(matches!(after.waiting_for, WaitingFor::Priority { .. }));
    }
}

/// Enlisted Wurm's cascade offers Second Rite. An accepted offer is no longer cast. A declined
/// one reaches the same game as before.
#[test]
fn only_an_accepted_cascade_into_second_rite_is_refused() {
    let db = shared_card_db().expect("the integration card database");
    let (mut scenario, rite) = no_legal_target(Phase::PreCombatMain);
    for land in ["Forest", "Plains"] {
        for _ in 0..3 {
            scenario.add_real_card(P0, land, Zone::Battlefield, db);
        }
    }
    let wurm = scenario.add_real_card(P0, "Enlisted Wurm", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(wurm).commit();
    let board = runner.state().clone();

    for (choice, refused) in [(CastChoice::Cast, true), (CastChoice::Decline, false)] {
        let actions = [
            (P0, PASS),
            (P1, PASS),
            (P0, GameAction::CascadeChoice { choice }),
        ];
        let [mut older, mut current] = recorded_from(&board, &actions);
        let offer = older.seek(2).expect("the offer itself replays");
        assert!(
            matches!(offer.waiting_for, WaitingFor::CastOffer { player: P0, .. }),
            "{:?}",
            offer.waiting_for
        );
        if refused {
            assert_refused(&mut older, 2);
        } else {
            older.seek(3).expect("a declined offer replays");
        }
        let after = current.seek(3).expect("the current format replays");
        assert_eq!(after.objects[&rite].zone, Zone::Library);
    }
}

/// Memory Plunder ("You may cast target instant or sorcery card from an opponent's graveyard
/// without paying its mana cost. …") no longer offers Second Rite.
#[test]
fn an_offer_that_is_no_longer_made_is_refused_where_it_was_made() {
    let db = shared_card_db().expect("the integration card database");
    let (mut scenario, _) = no_legal_target(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    let rite = scenario.add_real_card(P1, SECOND_RITE, Zone::Graveyard, db);
    let plunder = scenario.add_real_card(P0, "Memory Plunder", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(plunder).target_object(rite).commit();

    let [mut older, mut current] = recorded_from(runner.state(), &[(P0, PASS), (P1, PASS)]);
    older.seek(1).expect("the first pass replays");
    assert_refused(&mut older, 1);
    let after = current.seek(2).expect("the current format replays");
    assert!(matches!(after.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(after.objects[&rite].zone, Zone::Graveyard);
}

/// Invoke Calamity ("You may cast up to two instant and/or sorcery spells …") still opens its
/// window for Reach Through Mists, but no longer lists Second Rite in it.
#[test]
fn a_window_that_no_longer_lists_second_rite_is_refused() {
    let db = shared_card_db().expect("the integration card database");
    let (mut scenario, _) = no_legal_target(Phase::PreCombatMain);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let rite = scenario.add_real_card(P0, SECOND_RITE, Zone::Hand, db);
    let mists = scenario.add_real_card(P0, "Reach Through Mists", Zone::Hand, db);
    let calamity = scenario.add_real_card(P0, "Invoke Calamity", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(calamity).commit();

    let [mut older, mut current] = recorded_from(runner.state(), &[(P0, PASS), (P1, PASS)]);
    let WaitingFor::CastOffer {
        kind: CastOfferKind::FreeCastWindow { candidates, .. },
        ..
    } = &current.seek(2).expect("the current format").waiting_for
    else {
        panic!("Invoke Calamity opens its window");
    };
    assert!(candidates.contains(&mists) && !candidates.contains(&rite));
    older.seek(1).expect("the first pass replays");
    assert_refused(&mut older, 1);
}

/// The next window can look the same: Reach Through Mists ("Draw a card.") resolves in the pass
/// P0 no longer gets, and Psychosis Crawler ("Whenever you draw a card, each opponent loses 1
/// life.") puts one trigger in its place. P0 stops there with the Lightning Bolt just drawn.
#[test]
fn a_window_skipped_for_one_like_it_is_refused() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.add_real_card(player, "True Believer", Zone::Battlefield, db);
    }
    for _ in 0..5 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let crawler = scenario.add_real_card(P0, "Psychosis Crawler", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    scenario.add_real_card(P0, SECOND_RITE, Zone::Hand, db);
    let mists = scenario.add_real_card(P0, "Reach Through Mists", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(mists).commit();
    runner.cast(bolt).target_object(bears).commit();
    let request = GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilStackEmpty,
    };

    let [mut older, mut current] = recorded_from(runner.state(), &[(P0, PASS), (P1, request)]);
    let after = current.seek(2).expect("the current format");
    assert!(matches!(
        after.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    let sources: Vec<_> = after.stack.iter().map(|entry| entry.source_id).collect();
    assert_eq!(sources, [crawler], "Reach Through Mists has resolved");
    assert_refused(&mut older, 1);
}

/// P1's request to pass until the stack is empty stops for a player who can cast something.
/// P0 could cast Second Rite between the two Lightning Bolts. Now P0 cannot, and is passed.
#[test]
fn a_window_kept_only_by_second_rite_is_refused_when_it_is_passed() {
    let db = shared_card_db().expect("the integration card database");
    for (believers, refused) in [(2, true), (0, false)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1].into_iter().take(believers) {
            scenario.add_real_card(player, "True Believer", Zone::Battlefield, db);
        }
        for _ in 0..6 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        scenario.add_real_card(P0, SECOND_RITE, Zone::Hand, db);
        let bolts = [(); 2].map(|()| scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db));
        let mut runner = scenario.build();
        for bolt in bolts {
            runner.cast(bolt).target_object(bears).commit();
        }
        let request = GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        };

        let actions = [(P0, PASS), (P1, request)];
        let [mut older, mut current] = recorded_from(runner.state(), &actions);
        let left = current.seek(2).expect("the current format").stack.len();
        assert_eq!(
            left,
            if refused { 0 } else { 1 },
            "{believers} True Believers"
        );
        if refused {
            assert_refused(&mut older, 1);
        } else {
            older.seek(2).expect("the same window as before");
        }
    }
}

/// Both players pass automatically, so the cast, with its only legal target, also resolves
/// within one action. Nothing is left on the stack to refuse.
#[test]
fn a_cast_that_also_resolves_by_auto_pass_is_refused_at_the_cast() {
    let with_auto_pass = |format_version| {
        let (mut log, cast) = released(HEXPROOF_OPPONENT);
        let board = play(log.clone())
            .seek(cast)
            .expect("the prefix replays")
            .clone();
        let mut rest = log.actions.split_off(cast as usize);
        for player in [P0, P1] {
            log.push_action(
                player,
                GameAction::pick_priority_passing_mode(
                    &board,
                    player,
                    PriorityPassingMode::AutoPass,
                ),
            );
        }
        let spell = rest.remove(0);
        log.push_action(spell.actor, spell.action);
        log.format_version = Some(format_version);
        (play(log), cast + 2)
    };

    let (mut current, cast) = with_auto_pass(REPLAY_FORMAT_VERSION);
    let after = current.seek(cast + 1).expect("the current format replays");
    assert!(after.stack.is_empty(), "the spell also resolved");
    assert_eq!(after.players[0].life, 20);

    let (mut older, cast) = with_auto_pass(17);
    older.seek(cast).expect("the prefix replays");
    assert_refused(&mut older, cast);
}

/// Spellbinder ("Imprint — When this Equipment enters, you may exile an instant card from your
/// hand. Whenever equipped creature deals combat damage to a player, you may copy the exiled
/// card. If you do, you may cast the copy without paying its mana cost.") played from hand:
/// Second Rite is imprinted, and Grizzly Bears deals combat damage to P1.
#[test]
fn a_spellbinder_copy_is_refused_once_it_is_on_the_stack() {
    let db = shared_card_db().expect("the integration card database");
    // The copy goes to the chosen player, and only a total of exactly 10 counts: P1 is at 10
    // after the combat damage, P0 at 20.
    for (chosen, life) in [(P1, [20, 0]), (P0, [20, 10])] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain).with_life(P1, 12);
        for _ in 0..7 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let spellbinder = scenario.add_real_card(P0, "Spellbinder", Zone::Hand, db);
        let rite = scenario.add_real_card(P0, SECOND_RITE, Zone::Hand, db);
        let board = scenario.build().state().clone();

        let mut state = board.clone();
        let mut actions = Vec::new();
        let mut copied_at = None;
        let mut asked = false;
        while !matches!(state.waiting_for, WaitingFor::GameOver { .. })
            && state.phase != Phase::PostCombatMain
        {
            assert!(actions.len() < 80, "{:?}", state.waiting_for);
            let actor = state.waiting_for.acting_player().expect("a decision");
            let equipped = state.objects[&spellbinder].attached_to.is_some();
            let action = match &state.waiting_for {
                WaitingFor::Priority { player: P0 } if state.stack.is_empty() => {
                    match state.objects[&spellbinder].zone {
                        Zone::Hand => GameAction::CastSpell {
                            object_id: spellbinder,
                            card_id: state.objects[&spellbinder].card_id,
                            targets: vec![],
                            payment_mode: Default::default(),
                        },
                        _ if !equipped => GameAction::ActivateAbility {
                            source_id: spellbinder,
                            ability_index: 0,
                            payment_mode: Default::default(),
                        },
                        _ => PASS,
                    }
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::EffectZoneChoice { .. } => {
                    GameAction::SelectCards { cards: vec![rite] }
                }
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![(bears, AttackTarget::Player(P1))],
                    bands: vec![],
                },
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                WaitingFor::CopyRetarget { .. } => {
                    asked = true;
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(chosen)),
                    }
                }
                WaitingFor::Priority { .. } => PASS,
                other => panic!("unexpected prompt {other:?}"),
            };
            apply(&mut state, actor, action.clone()).expect("a legal action");
            actions.push((actor, action));
            let copy_waits = state.stack.iter().any(|entry| {
                entry.id != rite
                    && state
                        .objects
                        .get(&entry.id)
                        .is_some_and(|o| o.name == SECOND_RITE)
            });
            if copy_waits && copied_at.is_none() {
                assert!(!asked, "the copy is on the stack before it is cast");
                copied_at = Some(actions.len() as u32 - 1);
            }
        }
        assert!(asked, "the copy's caster chose a target");
        assert_eq!(state.objects[&rite].zone, Zone::Exile);

        let [mut older, mut current] = recorded_from(&board, &actions);
        let end = current
            .seek(actions.len() as u32)
            .expect("the current format");
        assert_eq!([end.players[0].life, end.players[1].life], life);
        let copied_at = copied_at.expect("a copy was made");
        older
            .seek(copied_at)
            .expect("the imprint and the combat replay");
        assert_refused(&mut older, copied_at);
    }
}

/// A recording made now holds the target and replays to the end.
#[test]
fn a_current_recording_with_the_target_replays() {
    let (mut log, cast) = released(CAST);
    log.format_version = Some(REPLAY_FORMAT_VERSION);
    let passes = log.actions.split_off(cast as usize + 1);
    log.push_action(
        P0,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        },
    );
    for pass in passes {
        log.push_action(pass.actor, pass.action);
    }
    let mut player = play(log);
    let end = player.seek(cast + 4).expect("the recording replays");
    assert!(end.stack.is_empty());
    assert_eq!(end.players[1].life, 20, "P1 was not at 10 life");
}
