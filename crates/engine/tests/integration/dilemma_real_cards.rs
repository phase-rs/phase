//! Whole-card witnesses for "face a dilemma" (CR 700.17, edition effective
//! 2026-11-06) with printed cards from the curated card database
//! (`add_real_card`): a random modal trigger's dilemma observers are placed above the
//! whole original trigger batch (CR 603.3b).

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_gaps;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::PlayerActionKind;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::log::LogSegment;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn dilemmas(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .player_actions_this_turn
        .iter()
        .filter(|(actor, kind)| *actor == player && *kind == PlayerActionKind::FaceDilemma)
        .count()
}

fn hand_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

/// The stack, bottom to top, as the object that owns each ability.
fn stack_sources(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .stack
        .iter()
        .map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility { source_id, .. } => *source_id,
            other => panic!("only triggered abilities are expected on this stack: {other:?}"),
        })
        .collect()
}

/// Cult of Skaro ("choose one at random") with Isshin, Two Heavens as One
/// (each attack trigger fires an additional time), Adeline, Resplendent Cathar
/// ("whenever you attack") and Seven of Nine: attacking with Cult triggers four
/// original abilities (Cult twice, Adeline twice). Each Cult trigger faces a
/// dilemma, so Seven triggers twice more. CR 603.3b: abilities that triggered
/// while the original batch is being placed go on the stack after the whole batch,
/// so the two Seven triggers sit above every original sibling, even when the
/// original placement order is Cult, Cult, Adeline, Adeline.
#[test]
fn random_modal_dilemma_observers_sit_above_the_whole_original_batch() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for index in 0..10 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let cult = scenario.add_real_card(P0, "Cult of Skaro", Zone::Battlefield, db);
    let isshin = scenario.add_real_card(P0, "Isshin, Two Heavens as One", Zone::Battlefield, db);
    let adeline = scenario.add_real_card(P0, "Adeline, Resplendent Cathar", Zone::Battlefield, db);
    let seven = scenario.add_real_card(P0, "Seven of Nine", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let hand_before = hand_len(&runner, P0);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(cult, AttackTarget::Player(P1))])
        .expect("Cult of Skaro attacks");

    let WaitingFor::OrderTriggers { player, triggers } = runner.state().waiting_for.clone() else {
        panic!(
            "Cult's and Adeline's doubled triggers need ordering, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(
        triggers.len(),
        4,
        "Cult twice and Adeline twice (Isshin doubles each): {triggers:?}"
    );
    assert!(
        triggers
            .iter()
            .all(|t| t.source_id == cult || t.source_id == adeline),
        "only the attack triggers are being ordered: {triggers:?}"
    );
    // Placement order, bottom first: both Cult triggers, then both Adeline
    // triggers, so a Cult finisher runs while an original sibling is still unplaced.
    let mut order: Vec<usize> = (0..triggers.len())
        .filter(|&i| triggers[i].source_id == cult)
        .collect();
    order.extend((0..triggers.len()).filter(|&i| triggers[i].source_id == adeline));
    assert_eq!(order.len(), 4);
    let ordered = runner
        .act(GameAction::OrderTriggers { order })
        .expect("ordering is accepted");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no prompt is owed after the order: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        stack_sources(&runner),
        vec![cult, cult, adeline, adeline, seven, seven],
        "both dilemma observers go above all four original triggers"
    );
    assert_eq!(
        dilemmas(&runner, P0),
        2,
        "each Cult trigger faced one dilemma"
    );
    let narrated = ordered
        .log_entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.segments.as_slice(),
                [
                    LogSegment::PlayerName { player_id, .. },
                    LogSegment::Text(space),
                    LogSegment::Text(label),
                ] if *player_id == P0 && space == " " && label == "faces a dilemma"
            )
        })
        .count();
    assert_eq!(
        narrated, 2,
        "each placed dilemma is narrated once through the action's event buffer"
    );
    let _ = isshin;

    // Settle: everything resolves, Seven draws once per dilemma.
    for _ in 0..64 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority while the stack resolves");
    }
    assert!(runner.state().stack.is_empty(), "the stack settled");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let drawn = hand_len(&runner, P0) - hand_before;
    assert!(
        drawn >= 2 && drawn % 2 == 0,
        "Seven drew twice, plus two per resolved Caan mode: drew {drawn}"
    );
}

/// Jett Reno attacks (she has no vigilance, so she becomes tapped) with
/// `counters` +1/+1 counters on her. Returns the surveil prompts P0 answered
/// as `(actor, cards offered)` and P0's hand change.
fn jett_taps(counters: u32) -> Option<(Vec<(PlayerId, usize)>, usize)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let jett = scenario.add_real_card(P0, "Jett Reno, Problem Solver", Zone::Battlefield, db);
    scenario.with_counter(jett, CounterType::Plus1Plus1, counters);
    let mut runner = scenario.build();
    let hand_before = hand_len(&runner, P0);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(jett, AttackTarget::Player(P1))])
        .expect("Jett Reno attacks");
    let mut surveils = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::SurveilChoice { player, cards } => {
                surveils.push((player, cards.len()));
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("keep the surveilled card on top");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Jett Reno's trigger resolves");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the stack settled");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    Some((surveils, hand_len(&runner, P0) - hand_before))
}

/// Jett Reno, Problem Solver (printed 1/2): "Whenever Jett Reno becomes tapped,
/// surveil 1. If her power is 4 or greater, instead draw a card." CR 701.25a +
/// CR 608.2c: at power 1 P0 surveils 1 and draws nothing; at power 4 (three
/// +1/+1 counters) the draw replaces the surveil.
#[test]
fn jett_reno_surveils_or_draws_instead_at_power_four() {
    let Some((surveils, drawn)) = jett_taps(0) else {
        return;
    };
    assert_eq!(surveils, vec![(P0, 1)], "power 1: P0 surveils 1");
    assert_eq!(drawn, 0, "power 1: no draw");
    let Some((surveils, drawn)) = jett_taps(3) else {
        return;
    };
    assert!(surveils.is_empty(), "power 4: no surveil: {surveils:?}");
    assert_eq!(drawn, 1, "power 4: she draws a card instead");
}

/// Jett Reno's printed boundary ("If her power is 4 or greater"): at power 3
/// (two +1/+1 counters) she still surveils and draws nothing. CR 701.25a +
/// CR 608.2c.
#[test]
fn jett_reno_at_power_three_still_surveils() {
    let Some((surveils, drawn)) = jett_taps(2) else {
        return;
    };
    assert_eq!(surveils, vec![(P0, 1)], "power 3: P0 surveils 1");
    assert_eq!(drawn, 0, "power 3: no draw");
}

/// Cast `spell` (already in hand, mana sources untapped) at `target`, resolving
/// only that spell: stop once the stack falls back to `stack_floor` so the
/// trigger underneath survives for the next step. `CastPaymentMode::Auto`
/// auto-taps the sources for the printed cost (CR 601.2g).
fn cast_targeting_leaving_the_stack_below(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: ObjectId,
    stack_floor: usize,
) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the response spell");
    let mut pending_target = Some(TargetRef::Object(target));
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: pending_target.take(),
                    })
                    .expect("answer the response spell's target");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("finalize the response spell's mana payment");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.len() == stack_floor {
                    return;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while the response spell resolves");
            }
            other => panic!("unexpected prompt while casting the response: {other:?}"),
        }
    }
    panic!("the response spell did not resolve within the window budget");
}

/// Open-defect witness for `jett reno, problem solver` (`Misparse:other`):
/// CR 608.2h and the card's 2026-10-07 ruling ("If she's not on the battlefield
/// at that time, use her power as she last existed on the battlefield") require
/// the power check to read last-known information after she leaves. P0 attacks
/// with the printed 1/2 Jett so her tap trigger is on the stack, casts Giant
/// Growth on her (+3/+3, now power 4) and resolves it, then returns her to hand
/// with Unsummon and resolves it, and finally lets the trigger resolve. She
/// should draw: her last battlefield power was 4. The engine instead reads the
/// trigger-time power (1), so it offers a surveil and draws nothing. This test
/// asserts the CURRENT wrong outcome and must be inverted when the
/// last-known-information follow-up lands.
#[test]
fn jett_reno_leaving_after_a_pump_surveils_instead_of_drawing() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let jett = scenario.add_real_card(P0, "Jett Reno, Problem Solver", Zone::Battlefield, db);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    // CR 500.5: mana in a pool empties as a step or phase ends, so mana seeded
    // during this precombat main would be gone by the combat step that casts the
    // responses. Untapped basics let the Auto payment route tap a source for
    // each printed cost: Forest for Giant Growth's {G}, Island for Unsummon's {U}.
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(jett, AttackTarget::Player(P1))])
        .expect("Jett Reno attacks");
    assert_eq!(
        stack_sources(&runner),
        vec![jett],
        "REACH: Jett's tap trigger is on the stack"
    );
    let trigger_floor = runner.state().stack.len();
    cast_targeting_leaving_the_stack_below(&mut runner, growth, jett, trigger_floor);
    assert_eq!(
        runner.state().objects[&jett].power,
        Some(4),
        "REACH: Giant Growth resolved on her (power 4)"
    );
    cast_targeting_leaving_the_stack_below(&mut runner, unsummon, jett, trigger_floor);
    assert_eq!(
        runner.state().objects[&jett].zone,
        Zone::Hand,
        "REACH: Unsummon resolved"
    );
    let hand_before = hand_len(&runner, P0);
    let mut surveils = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::SurveilChoice { player, cards } => {
                surveils.push((player, cards.len()));
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("keep the surveilled card on top");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Jett's trigger resolves");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the stack settled");
    assert_eq!(
        surveils,
        vec![(P0, 1)],
        "open defect: the trigger reads trigger-time power (1) and surveils \
         instead of drawing from last-known power 4 (CR 608.2h)"
    );
    assert_eq!(
        hand_len(&runner, P0),
        hand_before,
        "open defect: the trigger draws nothing; it surveilled instead"
    );
}

/// The printed "face a dilemma" class: nine cards. Captain Benjamin Sisko, The
/// Caretaker, Jett Reno, Problem Solver and Seven of Nine are reported
/// unsupported, each through its typed confirmed-misparse row (`other`):
/// Sisko's activated ability and The Caretaker's resolution-cast never offer a
/// prototype card's alternative mana value (CR 718.3a + CR 702.160a). Jett's
/// condition itself parses correctly, but the quantity reads trigger-time power
/// instead of her last-known power after she leaves the battlefield (CR 608.2h).
/// Seven of Nine is reported unsupported because a concession while the
/// player's trigger target prompt is open can strand the queued observer
/// (CR 603.3d, CR 800.4a). The other five printed cards have no coverage gap;
/// Tell Me What You See's `condition_wrong` row was deleted with the
/// draw-allowance fix. Paired reach-guard: Palantir of Orthanc, a separate
/// marked card in the same database, still reports its own `wrong_object` gap,
/// so the gap query reaches marked faces.
#[test]
fn only_sisko_the_caretaker_jett_reno_seven_of_nine_and_palantir_of_the_dilemma_class_report_a_gap()
{
    let db = CardDatabase::from_integration_fixture().expect("integration fixture loads");
    let gaps_of = |name: &str| {
        card_face_gaps(
            db.get_face_by_name(name)
                .unwrap_or_else(|| panic!("{name} is in the integration fixture")),
        )
    };

    assert_eq!(
        gaps_of("Palantír of Orthanc"),
        vec!["Misparse:wrong_object".to_string()],
        "reach-guard: a marked face reports its typed gap"
    );
    assert_eq!(
        gaps_of("Captain Benjamin Sisko"),
        vec!["Misparse:other".to_string()],
        "Sisko is unsupported through the prototype-admission gap"
    );
    assert_eq!(
        gaps_of("The Caretaker"),
        vec!["Misparse:other".to_string()],
        "The Caretaker is unsupported through the prototype free-cast election gap \
         (CR 702.160a, CR 718.3a)"
    );
    assert_eq!(
        gaps_of("Jett Reno, Problem Solver"),
        vec!["Misparse:other".to_string()],
        "Jett Reno is unsupported: the power condition parses, but the quantity \
         reads trigger-time power instead of last-known power after she leaves \
         the battlefield (CR 608.2h)"
    );
    assert_eq!(
        gaps_of("Seven of Nine"),
        vec!["Misparse:other".to_string()],
        "Seven of Nine is reported unsupported because a concession while the \
         player's trigger target prompt is open can strand the queued observer \
         (CR 603.3d, CR 800.4a)"
    );
    for name in [
        "Tell Me What You See",
        "Elim Garak, Simple Tailor",
        "Gabriel Lorca, Mirror Menace",
        "Melkotian Adjudicator",
        "Obsidian Order Operative",
    ] {
        assert!(
            gaps_of(name).is_empty(),
            "{name} stays supported: {:?}",
            gaps_of(name)
        );
    }
}

/// Open-defect witness for `captain benjamin sisko` (`Misparse:other`):
/// CR 718.3a + CR 702.160a require a free-cast window to evaluate a prototype
/// card with its alternative mana cost. P0 controls Sisko and two other
/// Officers (three total), so the window admits spells with mana value 3 or
/// less. The top five include Combat Thresher (normal mana value 7; prototype
/// {2}{W} is mana value 3) and Grizzly Bears (mana value 2). The engine
/// projects only the front face, so it offers Bears and not Thresher. This
/// test asserts the CURRENT wrong absence and must be inverted when the
/// prototype-admission follow-up lands.
#[test]
fn sisko_free_cast_does_not_offer_a_prototype_spell() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The top five: both spell cards plus three lands.
    scenario.add_real_card(P0, "Combat Thresher", Zone::Library, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    let sisko = scenario.add_real_card(P0, "Captain Benjamin Sisko", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario
            .add_creature(P0, "Officer", 1, 1)
            .with_subtypes(vec!["Officer"]);
    }
    // The activated cost {2}{W}{U}{B}{R}{G} is paid by seven colored lands.
    for color in [
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Red,
        ManaColor::Green,
        ManaColor::White,
        ManaColor::Blue,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: sisko,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Sisko");
    let mut offered: Vec<String> = Vec::new();
    let mut saw_window = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { candidates, .. },
                ..
            } => {
                saw_window = true;
                offered.extend(
                    candidates
                        .iter()
                        .map(|id| runner.state().objects[id].name.clone()),
                );
                runner
                    .act(GameAction::FreeCastWindowChoice { selection: None })
                    .expect("decline the free-cast window");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while the ability resolves");
            }
            other => panic!("unexpected prompt {other:?}; offered {offered:?}"),
        }
    }
    assert!(saw_window, "REACH: the free-cast window opened");
    assert!(runner.state().stack.is_empty(), "the stack settled");
    assert!(
        offered.iter().any(|name| name == "Grizzly Bears"),
        "REACH: a legal non-prototype spell is offered: {offered:?}"
    );
    assert!(
        !offered.iter().any(|name| name == "Combat Thresher"),
        "open defect: the prototype's {{2}}{{W}} form (mana value 3, CR 718.3a) is not projected; offered {offered:?}"
    );
}
