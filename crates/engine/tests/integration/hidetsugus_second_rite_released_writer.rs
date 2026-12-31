//! Recordings of Hidetsugu's Second Rite written by the released v0.149.0 engine (replay
//! format 13), read through the production loader.
//!
//! That engine cast "If target player has exactly 10 life, Hidetsugu's Second Rite deals 10
//! damage to that player." without a target, and the spell dealt 10 damage to its caster at
//! any life total. Now it targets a player (CR 601.2c). `TARGET_LIFE_CHECK_FORMAT_VERSION`
//! refuses an older recording at the step where that matters.
//!
//! It also put the copy of an exiled card (Spellbinder, Isochron Scepter) onto the stack before
//! the copy was cast. Now the copy is made in exile (CR 707.12), and
//! `EXILE_CARD_COPY_FORMAT_VERSION`, the same number, refuses an older recording at the step
//! that makes it.
//!
//! And it went on casting copies of cards for a player who had left the game. The same number
//! refuses an older recording at that concession, or at the later step in which the copy was
//! offered.
//!
//! Tests built on `recorded_from` record their own boards with printed cards, for steps that no
//! file covers. What they say about earlier formats comes from reading the v0.149.0 source.
//!
//! How the files were produced is recorded in `tests/fixtures/second_rite_v0_149_v13.provenance`;
//! never regenerate them.

use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::derived_views::derive_views;
use engine::game::engine::apply;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, CastChoice, GameAction};
use engine::types::format::GameFormat;
use engine::types::game_state::{
    AutoPassRequest, CastOfferKind, CastPaymentMode, GameState, PriorityPassingMode,
    StoredFaceCleanupRules, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayLog, DEPARTED_CARD_COPY_FORMAT_VERSION, REPLAY_FORMAT_VERSION,
    RESOLUTION_LOSS_TIMING_FORMAT_VERSION, STORED_FACE_CLEANUP_FORMAT_VERSION,
    TARGET_LIFE_CHECK_FORMAT_VERSION,
};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const CAST: &str = include_str!("../fixtures/second_rite_v0_149_v13_cast.json");
const HEXPROOF_OPPONENT: &str =
    include_str!("../fixtures/second_rite_v0_149_v13_hexproof_opponent.json");
const MANUAL_PAYMENT: &str = include_str!("../fixtures/second_rite_v0_149_v13_manual_payment.json");
const RESOLVE_ALL: &str = include_str!("../fixtures/second_rite_v0_149_v13_resolve_all.json");
const SPELLBINDER: &str = include_str!("../fixtures/card_copy_v0_149_v13_spellbinder.json");
const ISOCHRON_SCEPTER: &str =
    include_str!("../fixtures/card_copy_v0_149_v13_isochron_scepter.json");
const WILDFIRE_DEVILS: &str = include_str!("../fixtures/card_copy_v0_149_v13_wildfire_devils.json");
const WILDFIRE_DEVILS_AGAIN: &str =
    include_str!("../fixtures/card_copy_v0_149_v13_wildfire_devils_again.json");
const WILDFIRE_DEVILS_PAIN_LAND: &str =
    include_str!("../fixtures/card_copy_v0_149_v13_wildfire_devils_pain_land.json");
const WILDFIRE_DEVILS_LANDS: &str =
    include_str!("../fixtures/card_copy_v0_149_v13_wildfire_devils_lands.json");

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

/// Aegis of the Gods, Spellbinder and Isochron Scepter are not legal in Standard. The released
/// initializer admitted every deck here in Modern (see the provenance).
#[test]
fn every_released_two_player_recording_is_a_modern_game() {
    for recording in [
        CAST,
        HEXPROOF_OPPONENT,
        MANUAL_PAYMENT,
        RESOLVE_ALL,
        SPELLBINDER,
        ISOCHRON_SCEPTER,
    ] {
        let log: ReplayLog = serde_json::from_str(recording).expect("decode the recording");
        assert_eq!(log.header.format_config.format, GameFormat::Modern);
    }
}

fn play(log: ReplayLog) -> ReplayPlayer {
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the recording")
}

fn assert_refused(player: &mut ReplayPlayer, step: u32) {
    assert_refused_for(player, step, "needed no target");
}

/// The changes of version 20 are told apart by `reason`.
fn assert_refused_for(player: &mut ReplayPlayer, step: u32, reason: &str) {
    let error = player
        .seek(step + 1)
        .expect_err("the recording is refused at this step");
    assert!(
        matches!(
            &error,
            ReplayError::Desync { index, message }
                if *index == step
                    && message.contains(&format!("version {TARGET_LIFE_CHECK_FORMAT_VERSION}"))
                    && message.contains(reason)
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

/// The two formats just before this one already clean up a stored face. All three older formats
/// are refused at the cast, and each plays with its own rule up to there.
#[test]
fn the_formats_before_and_after_the_stored_face_rule_are_refused_at_the_cast() {
    assert_eq!(
        RESOLUTION_LOSS_TIMING_FORMAT_VERSION,
        TARGET_LIFE_CHECK_FORMAT_VERSION - 1
    );
    let (log, cast) = released(CAST);
    for (version, rule) in [
        (
            STORED_FACE_CLEANUP_FORMAT_VERSION - 1,
            StoredFaceCleanupRules::StaysInStoredFace,
        ),
        (
            STORED_FACE_CLEANUP_FORMAT_VERSION,
            StoredFaceCleanupRules::EndsWithObject,
        ),
        (
            RESOLUTION_LOSS_TIMING_FORMAT_VERSION,
            StoredFaceCleanupRules::EndsWithObject,
        ),
    ] {
        let mut log = log.clone();
        log.format_version = Some(version);
        let mut player = play(log);
        let state = player.seek(cast).expect("the prefix replays");
        assert_eq!(state.stored_face_cleanup_rules, rule);
        assert_refused(&mut player, cast);
    }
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

/// Memory Plunder resolves by Resolve All, which the released writer records as two ordinary
/// actions: the proposal and P1's consent. The consent stops at the offer to cast Second Rite,
/// which is no longer made.
#[test]
fn an_offer_reached_by_resolve_all_is_refused_at_the_consent() {
    let log: ReplayLog = serde_json::from_str(RESOLVE_ALL).expect("decode the released recording");
    assert_eq!(log.format_version, Some(13), "the released writer's format");
    assert!(log.resolve_all_boundaries.is_empty());
    let consent = position(&log, |action| {
        matches!(action, GameAction::RespondResolveAllConsent { .. })
    })[0];
    let mut player = play(log.clone());
    player.seek(consent).expect("the prefix replays");
    assert_refused(&mut player, consent);

    let mut current = log;
    current.format_version = Some(REPLAY_FORMAT_VERSION);
    let mut player = play(current);
    let after = player
        .seek(consent + 1)
        .expect("the current format replays");
    assert!(after.stack.is_empty(), "Memory Plunder has resolved");
    assert!(
        matches!(after.waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        after.waiting_for
    );
}

/// The steps of `log` whose action is `wanted`.
fn position(log: &ReplayLog, wanted: impl Fn(&GameAction) -> bool) -> Vec<u32> {
    let steps = (0u32..).zip(&log.actions);
    steps
        .filter(|(_, recorded)| wanted(&recorded.action))
        .map(|(step, _)| step)
        .collect()
}

/// The released recording of a copied exiled card, with its answers to "you may": the first one
/// imprints the card.
fn released_copy(recording: &str) -> (ReplayLog, Vec<u32>) {
    let log: ReplayLog = serde_json::from_str(recording).expect("decode the released recording");
    assert_eq!(log.format_version, Some(13), "the released writer's format");
    let answers = position(&log, |action| {
        matches!(action, GameAction::DecideOptionalEffect { .. })
    });
    (log, answers)
}

/// The step at which the older engine put the copy onto the stack, with the frame the current
/// engine reaches there. Refused also when the recording ends there.
fn refused_copy(log: &ReplayLog, copied: u32) -> GameState {
    let mut ends_at_copy = log.clone();
    ends_at_copy.actions.truncate(copied as usize + 1);
    for log in [log.clone(), ends_at_copy] {
        let mut player = play(log);
        let offer = player.seek(copied).expect("the prefix replays");
        assert!(
            matches!(
                offer.waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "{:?}",
            offer.waiting_for
        );
        assert_refused_for(&mut player, copied, "the copy of an exiled card");
    }
    let mut current = log.clone();
    current.format_version = Some(REPLAY_FORMAT_VERSION);
    let after = play(current)
        .seek(copied + 1)
        .expect("the current format replays")
        .clone();
    assert!(after.stack.is_empty(), "the copy is not on the stack");
    after
}

/// Spellbinder imprints Second Rite, and Memnite connects with it. True Believer on both sides
/// leaves the copy no legal target, so now nothing is offered.
#[test]
fn a_spellbinder_copy_is_refused_where_it_is_made() {
    let (log, answers) = released_copy(SPELLBINDER);
    let after = refused_copy(&log, answers[1]);
    assert!(
        matches!(after.waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        after.waiting_for
    );
    let rites = after.objects.values().filter(|o| o.name == SECOND_RITE);
    assert_eq!(
        rites.filter(|rite| rite.zone == Zone::Exile).count(),
        1,
        "the exiled card, and no copy of it"
    );
}

/// Isochron Scepter imprints Lightning Bolt, a spell this version does not change. A declined
/// copy is the same game as before; an accepted one is refused.
#[test]
fn only_an_accepted_isochron_scepter_copy_is_refused() {
    let (log, answers) = released_copy(ISOCHRON_SCEPTER);
    let [_, declined, copied, _] = answers[..] else {
        panic!("imprint, decline, copy, cast: {answers:?}");
    };
    let mut player = play(log.clone());
    let after = player
        .seek(declined + 1)
        .expect("a recording that declines the copy replays");
    assert!(after.stack.is_empty());

    let after = refused_copy(&log, copied);
    assert!(
        matches!(
            after.waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "{:?}",
        after.waiting_for
    );
}

/// Arcane Bombardment ("… exile an instant or sorcery card at random from your graveyard. Then
/// copy each card exiled with this enchantment. You may cast any number of the copies without
/// paying their mana costs.") put its copy onto the stack too. Now the copy is made in exile and
/// offered there, so an older recording is refused at that step.
#[test]
fn an_arcane_bombardment_copy_is_refused_where_it_is_made() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Arcane Bombardment", Zone::Battlefield, db);
    let rite = scenario.add_real_card(P0, SECOND_RITE, Zone::Graveyard, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(bolt).target_player(P1).commit();

    let [mut older, mut current] = recorded_from(runner.state(), &[(P0, PASS), (P1, PASS)]);
    let after = current.seek(2).expect("the current format replays");
    assert_eq!(after.objects[&rite].zone, Zone::Exile);
    assert!(
        matches!(
            &after.waiting_for,
            WaitingFor::ChooseFromZoneChoice { player: P0, cards, .. }
                if cards.iter().all(|id| after.objects[id].is_copy)
        ),
        "{:?}",
        after.waiting_for
    );
    assert_eq!(after.stack.len(), 1, "only Lightning Bolt");
    older.seek(1).expect("the first pass replays");
    assert_refused_for(&mut older, 1, "the copy of an exiled card");
}

/// CR 608.2g + CR 601.2d: Mizzix's Mastery casts a copy of Forked Bolt, which divides its damage.
/// Earlier formats gave priority after the division, before Mizzix's Mastery had exiled itself.
#[test]
fn a_division_during_a_resolution_is_refused_where_the_resolution_now_ends() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let bolt = scenario.add_real_card(P0, "Forked Bolt", Zone::Graveyard, db);
    let mastery = scenario.add_real_card(P0, "Mizzix's Mastery", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(mastery).target_object(bolt).commit();

    let both = [P0, P1].map(TargetRef::Player);
    let [first, second] = both.clone().map(|target| GameAction::ChooseTarget {
        target: Some(target),
    });
    let distribution = both.map(|target| (target, 1)).to_vec();
    let actions = [
        (P0, PASS),
        (P1, PASS),
        (P0, GameAction::SelectCards { cards: vec![bolt] }),
        (P0, first),
        (P0, second),
        (P0, GameAction::DistributeAmong { distribution }),
    ];
    let [mut older, mut current] = recorded_from(runner.state(), &actions);
    let divides = current.seek(5).expect("the current format replays");
    assert!(matches!(
        divides.waiting_for,
        WaitingFor::DistributeAmong { player: P0, .. }
    ));
    let after = current.seek(6).expect("the current format replays");
    assert!(
        after.resolving_stack_entry.is_none(),
        "the resolution ended"
    );
    assert_eq!(after.objects[&mastery].zone, Zone::Exile);
    assert_eq!(after.stack.len(), 1, "the copy of Forked Bolt");
    older.seek(5).expect("the prefix replays");
    assert_refused_for(&mut older, 5, "in the middle of a resolution");
}

/// CR 608.2g: Invoke Calamity goes back to its own window after the first cast, in every format,
/// so an older recording of a division there replays.
#[test]
fn a_division_that_returns_to_the_free_cast_window_replays() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let bolt = scenario.add_real_card(P0, "Forked Bolt", Zone::Hand, db);
    let mists = scenario.add_real_card(P0, "Reach Through Mists", Zone::Hand, db);
    let calamity = scenario.add_real_card(P0, "Invoke Calamity", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(calamity).commit();

    let both = [P0, P1].map(TargetRef::Player);
    let [first, second] = both.clone().map(|target| GameAction::ChooseTarget {
        target: Some(target),
    });
    let distribution = both.map(|target| (target, 1)).to_vec();
    let selection = Some(bolt);
    let actions = [
        (P0, PASS),
        (P1, PASS),
        (P0, GameAction::FreeCastWindowChoice { selection }),
        (P0, first),
        (P0, second),
        (P0, GameAction::DistributeAmong { distribution }),
    ];
    for mut player in recorded_from(runner.state(), &actions) {
        let divides = player.seek(5).expect("the prefix replays");
        assert!(matches!(
            divides.waiting_for,
            WaitingFor::DistributeAmong { player: P0, .. }
        ));
        let after = player.seek(6).expect("the division replays");
        let WaitingFor::CastOffer {
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
            ..
        } = &after.waiting_for
        else {
            panic!("the window opens again: {:?}", after.waiting_for);
        };
        assert_eq!(candidates, &[mists]);
        assert_eq!(after.objects[&bolt].zone, Zone::Stack);
    }
}

/// With no card to exile there is no copy either. v0.149.0 still asked whether to cast "the
/// copies", so its recording has an answer that the current engine never asks for.
#[test]
fn an_arcane_bombardment_without_a_card_is_refused_where_it_resolves() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Arcane Bombardment", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(bolt).target_player(P1).commit();

    let [mut older, mut current] = recorded_from(runner.state(), &[(P0, PASS), (P1, PASS)]);
    let after = current.seek(2).expect("the current format replays");
    assert!(matches!(
        after.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(after.stack.len(), 1, "only Lightning Bolt");
    older.seek(1).expect("the first pass replays");
    assert_refused_for(&mut older, 1, "no card was exiled");
}

/// Whether P0's `player_count`-player recording of `actions` is refused at its last step, P0's
/// concession with copies still to cast. The current format always replays. In a game of three it
/// then goes on to the next player without casting a copy.
fn assert_concession_is_refused_unless_it_ends_the_game(
    player_count: u8,
    board: &GameState,
    mut actions: Vec<(PlayerId, GameAction)>,
) {
    let concession = actions.len() as u32;
    actions.push((P0, GameAction::Concede { player_id: P0 }));
    let [mut older, mut current] = recorded_from(board, &actions);
    let casting = current
        .seek(concession)
        .expect("the current format replays");
    assert!(
        matches!(
            casting.waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "{:?}",
        casting.waiting_for
    );
    let after = current
        .seek(concession + 1)
        .expect("the current format replays")
        .clone();
    if player_count == 2 {
        assert!(after.game_end.is_some());
        older
            .seek(concession + 1)
            .expect("the game ends in both formats");
        return;
    }
    let WaitingFor::Priority { player } = after.waiting_for else {
        panic!("{:?}", after.waiting_for);
    };
    let mut state = after;
    apply(&mut state, player, PASS).expect("the next player passes");
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty(), "no copy is cast for P0");

    older.seek(concession).expect("the prefix replays");
    assert_refused_for(&mut older, concession, "copies of cards still to cast");
}

/// CR 800.4a: P0 leaves while casting the first of two copies of an overloaded Mizzix's Mastery.
/// Earlier formats went on to the second one for P0.
#[test]
fn leaving_with_a_chosen_copy_to_cast_is_refused_at_the_concession() {
    let db = shared_card_db().expect("the integration card database");
    for player_count in [3, 2] {
        let mut scenario = GameScenario::new_n_player(player_count, 5);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..8 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        let shocks = [(); 2].map(|()| scenario.add_real_card(P0, "Shock", Zone::Graveyard, db));
        let mastery = scenario.add_real_card(P0, "Mizzix's Mastery", Zone::Hand, db);
        let runner = scenario.build();

        let mut actions = vec![
            (
                P0,
                GameAction::CastSpell {
                    object_id: mastery,
                    card_id: runner.state().objects[&mastery].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                },
            ),
            (
                P0,
                GameAction::ChooseAlternativeCast {
                    choice: AlternativeCastDecision::Alternative,
                },
            ),
        ];
        actions.extend((0..player_count).map(|seat| (PlayerId(seat), PASS)));
        let cards = shocks.to_vec();
        actions.push((P0, GameAction::SelectCards { cards }));
        assert_concession_is_refused_unless_it_ends_the_game(player_count, runner.state(), actions);
    }
}

/// CR 800.4a: P0 leaves while casting the first of Mnemonic Deluge's three copies ("Copy that card
/// three times."). Earlier formats went on to offer P0 the second one.
#[test]
fn leaving_with_a_repeated_copy_to_cast_is_refused_at_the_concession() {
    let db = shared_card_db().expect("the integration card database");
    for player_count in [3, 2] {
        let mut scenario = GameScenario::new_n_player(player_count, 5);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..9 {
            scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        }
        let shock = scenario.add_real_card(P0, "Shock", Zone::Graveyard, db);
        let deluge = scenario.add_real_card(P0, "Mnemonic Deluge", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(deluge).target_object(shock).commit();

        let mut actions: Vec<_> = (0..player_count)
            .map(|seat| (PlayerId(seat), PASS))
            .collect();
        let cards = vec![shock];
        actions.push((P0, GameAction::SelectCards { cards }));
        assert_concession_is_refused_unless_it_ends_the_game(player_count, runner.state(), actions);
    }
}

/// CR 707.12 + CR 800.4a: P0 casts Flawless Forgery on P1's Shock ("Copy that card. You may cast the
/// copy"), and P1 leaves while P0 is asked. The copy is now made at the departure. An older
/// recording is refused there, even if P0 declined: it gave later objects other ids. When P2
/// leaves instead, or the departure ends the game, both formats replay.
#[test]
fn a_copied_cards_owner_leaving_is_refused_at_the_concession() {
    let db = shared_card_db().expect("the integration card database");
    for (player_count, leaver, refused) in [(3, P1, true), (3, PlayerId(2), false), (2, P1, false)]
    {
        let mut scenario = GameScenario::new_n_player(player_count, 5);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..5 {
            scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
        }
        let shock = scenario.add_real_card(P1, "Shock", Zone::Graveyard, db);
        let forgery = scenario.add_real_card(P0, "Flawless Forgery", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(forgery).target_object(shock).commit();

        let concession = u32::from(player_count);
        let replay = |version| {
            let (released, _) = released(CAST);
            let mut log = ReplayLog::new(released.header);
            log.format_version = Some(version);
            for seat in 0..player_count {
                log.push_action(PlayerId(seat), PASS);
            }
            log.push_action(leaver, GameAction::Concede { player_id: leaver });
            ReplayPlayer::from_test_checkpoint(log, runner.state().clone())
        };
        let mut current = replay(REPLAY_FORMAT_VERSION);
        assert!(
            matches!(
                current
                    .seek(concession)
                    .expect("the prefix replays")
                    .waiting_for,
                WaitingFor::ChooseFromZoneChoice { player: P0, .. }
            ),
            "reach: P0 is asked whether to cast the copy"
        );
        current
            .seek(concession + 1)
            .expect("the current format replays");

        let mut older = replay(DEPARTED_CARD_COPY_FORMAT_VERSION - 1);
        let replayed = older.seek(concession + 1).map(|_| ());
        if refused {
            assert!(
                matches!(
                    &replayed,
                    Err(ReplayError::Desync { index, message })
                        if *index == concession
                            && message.contains(&format!(
                                "version {DEPARTED_CARD_COPY_FORMAT_VERSION}"
                            ))
                ),
                "{replayed:?}"
            );
        } else {
            replayed.expect("both formats replay");
        }
    }
}

/// CR 800.4a: P0 leaves while choosing the card that Wildfire Devils exiles ("That player exiles
/// an instant or sorcery card from their graveyard. Copy that card. You may cast the copy without
/// paying its mana cost."). P1 is the chosen player, but the engine asks P0, in v0.149.0 as well.
/// The choice ends with P0. "Copy that card" still waited there, but found no card at the next
/// pass, not even the Shock that an earlier trigger had exiled. Nobody was offered a copy, and
/// these released recordings replay to their end.
#[test]
fn leaving_at_the_choice_of_the_card_to_copy_replays() {
    for (recording, exiled_before) in [(WILDFIRE_DEVILS, 0), (WILDFIRE_DEVILS_AGAIN, 1)] {
        let log: ReplayLog = serde_json::from_str(recording).expect("decode the recording");
        assert_eq!(log.format_version, Some(13), "the released writer's format");
        assert_eq!(log.header.format_config.format, GameFormat::FreeForAll);
        let leaves = GameAction::Concede { player_id: P0 };
        let concession = log
            .actions
            .iter()
            .position(|recorded| recorded.action == leaves)
            .expect("P0 leaves") as u32;
        let last = log.actions.len() as u32;
        let mut current = log.clone();
        current.format_version = Some(REPLAY_FORMAT_VERSION);

        for log in [log, current] {
            let mut player = play(log);
            let choice = player.seek(concession).expect("the prefix replays");
            let WaitingFor::EffectZoneChoice {
                player: P0, cards, ..
            } = &choice.waiting_for
            else {
                panic!("{:?}", choice.waiting_for);
            };
            assert_eq!(cards.len(), 2);
            for card in cards {
                assert_eq!(choice.objects[card].name, "Shock");
                assert_eq!(choice.objects[card].owner, P1);
            }
            let turn = choice.turn_number;
            for step in concession + 1..=last {
                let state = player.seek(step).expect("the recording replays");
                assert!(
                    matches!(state.waiting_for, WaitingFor::Priority { player } if player != P0),
                    "{:?}",
                    state.waiting_for
                );
                assert!(state.stack.is_empty(), "no copy is cast");
                let exiled = state.exile.iter().map(|id| &state.objects[id]);
                let shocks = exiled.filter(|card| card.owner == P1);
                assert_eq!(shocks.count(), exiled_before, "the choice was dropped");
            }
            let end = player.seek(last).expect("the last frame");
            assert_eq!(end.turn_number, turn + 1, "the game goes on");
        }
    }
}

/// CR 800.4d: P0 leaves at the same choice, but P1 taps Shivan Reef ("{T}: Add {U} or {R}. This
/// land deals 1 damage to you.") before passing. That made the waiting instruction of v0.149.0
/// find the cards that were exiled before, and it offered P0, who had left, copies of them: the
/// Shock of the earlier trigger, or two Mountains exiled with Reckless Impulse, which can't be cast.
/// Each recording ends at that offer and is refused at the pass. Now nobody is asked, and the
/// game goes on.
#[test]
fn an_offer_to_a_player_who_left_is_refused_at_the_step_that_made_it() {
    for (recording, offered) in [
        (WILDFIRE_DEVILS_PAIN_LAND, vec!["Shock"]),
        (WILDFIRE_DEVILS_LANDS, vec!["Mountain", "Mountain"]),
    ] {
        let log: ReplayLog = serde_json::from_str(recording).expect("decode the recording");
        assert_eq!(log.format_version, Some(13), "the released writer's format");
        let [.., concession, tap, pass] = &log.actions[..] else {
            panic!("the recording has actions");
        };
        assert_eq!(concession.action, GameAction::Concede { player_id: P0 });
        assert!(matches!(tap.action, GameAction::TapLandForMana { .. }));
        assert_eq!((pass.actor, &pass.action), (P1, &PASS));
        let last = log.actions.len() as u32 - 1;

        for version in [13, TARGET_LIFE_CHECK_FORMAT_VERSION - 1] {
            let mut older = log.clone();
            older.format_version = Some(version);
            let mut player = play(older);
            let left = player.seek(last - 1).expect("the concession replays");
            let life = left.players[1].life;
            let exiled = left.exile.iter().map(|id| &left.objects[id]);
            let mut names: Vec<_> = exiled
                .filter(|card| card.owner == P1)
                .map(|card| card.name.as_str())
                .collect();
            assert_eq!(names.split_off(names.len() - offered.len()), offered);
            let tapped = player.seek(last).expect("the prefix replays");
            assert_eq!(tapped.players[1].life, life - 1, "Shivan Reef's damage");
            assert_refused_for(&mut player, last, "who had left the game was offered");
        }

        let mut current = log;
        current.format_version = Some(REPLAY_FORMAT_VERSION);
        let mut player = play(current);
        let mut state = player
            .seek(last + 1)
            .expect("the current format replays")
            .clone();
        let turn = state.turn_number;
        for _ in 0..40 {
            if state.turn_number > turn {
                break;
            }
            let WaitingFor::Priority { player } = state.waiting_for else {
                panic!("{:?}", state.waiting_for);
            };
            assert_ne!(player, P0);
            assert!(state.stack.is_empty(), "no copy is cast");
            apply(&mut state, player, PASS).expect("pass priority");
        }
        assert_eq!(state.turn_number, turn + 1, "the game goes on");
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
