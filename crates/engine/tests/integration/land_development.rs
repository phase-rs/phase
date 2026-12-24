use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::ai_support::{
    analyze_land_plays, analyze_land_plays_with_work, candidate_actions, CandidateAction,
    LandAnalysis, LandAnalysisLimits, LandAnalysisWork, LandPlayFacts, LandSideEffects,
    SelfEntryTrigger,
};
use engine::game::scenario::GameRunner;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::{
    game_state::GameState, identifiers::ObjectId, player::PlayerId, zones::EtbTapState,
};
use engine::util::Deadline;

use engine::types::zones::Zone;

#[test]
fn entry_candidates_and_real_play() {
    for (name, board, opponent, witness, seats, _expected, tapped) in [
        (
            "Clifftop Retreat",
            vec![],
            Some("Mountain"),
            None,
            4,
            1,
            true,
        ),
        (
            "Clifftop Retreat",
            vec!["Radiant Summit"],
            None,
            None,
            4,
            0,
            false,
        ),
        ("Castle Vantress", vec!["Island"], None, None, 4, 0, false),
        ("Castle Vantress", vec![], None, None, 4, 1, true),
        (
            "Seachrome Coast",
            vec!["Forest"; 2],
            None,
            None,
            4,
            0,
            false,
        ),
        (
            "Razorverge Thicket",
            vec!["Forest"; 3],
            None,
            None,
            4,
            1,
            true,
        ),
        (
            "Prairie Stream",
            vec!["Island", "Radiant Summit"],
            None,
            None,
            4,
            1,
            true,
        ),
        (
            "Prairie Stream",
            vec!["Island", "Forest"],
            None,
            None,
            4,
            0,
            false,
        ),
        ("Sea of Clouds", vec![], None, None, 2, 1, true),
        ("Spire Garden", vec![], None, None, 3, 0, false),
        ("Undergrowth Stadium", vec![], None, None, 4, 0, false),
        ("Thriving Bluff", vec![], None, None, 4, 2, true),
        ("Thriving Grove", vec![], None, None, 4, 2, true),
        ("Thran Portal", vec!["Island"; 2], None, None, 4, 1, false),
        ("Thran Portal", vec!["Island"; 3], None, None, 4, 2, true),
        ("Forest", vec![], Some("Root Maze"), None, 4, 1, true),
        ("Blood Crypt", vec![], None, None, 4, 1, true),
        (
            "Foreboding Ruins",
            vec![],
            None,
            Some("Blood Crypt"),
            4,
            1,
            false,
        ),
        (
            "Port Town",
            vec![],
            None,
            Some("Prairie Stream"),
            4,
            1,
            false,
        ),
        (
            "Port Town",
            vec![],
            None,
            Some("Prairie Stream"),
            4,
            1,
            true,
        ),
        ("Port Town", vec![], None, Some("Blood Crypt"), 4, 1, true),
    ] {
        let db = shared_card_db().unwrap();
        let mut s = GameScenario::new_n_player(seats, 42);
        s.at_phase(Phase::PreCombatMain).with_life(P0, 40);
        for card in board {
            s.add_real_card(P0, card, Zone::Battlefield, db);
        }
        if let Some(card) = opponent {
            s.add_real_card(P1, card, Zone::Battlefield, db);
        }
        let id = s.add_real_card(P0, name, Zone::Hand, db);
        let other = witness.map(|card| s.add_real_card(P0, card, Zone::Hand, db));
        let mut r = s.build();
        let root = r.state().clone();
        let play = legal_actions(r.state())
            .into_iter()
            .find(|a| matches!(a,GameAction::PlayLand{object_id,..} if *object_id==id))
            .unwrap();
        r.act(play).unwrap();
        match name {
            "Blood Crypt" => {
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::ReplacementChoice { player: P0, .. }
                ));
                let facts = analyze(&root);
                assert!(matches!(facts.lands.as_slice(), [None]));
                assert_eq!(facts.work.continuation_submissions, 0);
                continue;
            }
            "Thriving Grove" | "Thriving Bluff" | "Thran Portal" => {
                if name == "Thran Portal" && tapped {
                    assert!(matches!(
                        r.state().waiting_for,
                        WaitingFor::ReplacementChoice {
                            kind: engine::types::game_state::ReplacementChoiceKind::Order,
                            player: P0,
                            candidate_count: 2,
                            ..
                        }
                    ));
                    let mut alt = engine::game::scenario::GameRunner::from_state(r.state().clone());
                    alt.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
                    assert!(matches!(
                        alt.state().waiting_for,
                        WaitingFor::NamedChoice { player: P0, .. }
                    ));
                    alt.act(legal_actions(alt.state()).into_iter().next().unwrap())
                        .unwrap();
                    assert!(matches!(
                        alt.state().waiting_for,
                        WaitingFor::Priority { player: P0 }
                    ));
                    assert_eq!(alt.state().objects[&id].zone, Zone::Battlefield);
                    assert!(alt.state().objects[&id].tapped);
                    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
                }
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::NamedChoice { player: P0, .. }
                ));
                let answer = legal_actions(r.state()).into_iter().next().unwrap();
                r.act(answer).unwrap();
            }
            "Foreboding Ruins" | "Port Town"
                if !(name == "Port Town" && witness == Some("Blood Crypt")) =>
            {
                let WaitingFor::RevealChoice {
                    player: P0,
                    cards,
                    optional: true,
                    ..
                } = &r.state().waiting_for
                else {
                    panic!()
                };
                assert_eq!(cards, &[other.unwrap()]);
                r.act(GameAction::SelectCards {
                    cards: if tapped { vec![] } else { cards.clone() },
                })
                .unwrap();
            }
            _ => {}
        }
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&id].tapped, tapped, "{name}");
        assert_eq!(r.state().players[0].life, 40);
        if name == "Thran Portal" {
            // The chosen-type static excludes either entry before any choice.
            let facts = analyze(&root);
            assert!(matches!(facts.lands.as_slice(), [None]));
            assert_eq!(facts.work.entry_simulations, 0);
            assert_eq!(facts.work.continuation_submissions, 0);
        } else if !(name == "Port Town" && witness == Some("Prairie Stream") && tapped) {
            let facts = analyze(&root);
            assert_eq!(
                fact(&facts, id).entry,
                if tapped {
                    EtbTapState::Tapped
                } else {
                    EtbTapState::Untapped
                },
                "{name}"
            );
        }
    }
}

const LIMITS: LandAnalysisLimits = LandAnalysisLimits {
    max_lands: 4,
    max_spell_sources: 16,
};
fn issued(s: &GameState) -> Vec<CandidateAction> {
    candidate_actions(s)
        .into_iter()
        .filter(|c| matches!(c.action, GameAction::PlayLand { .. }))
        .collect()
}
fn analyze(s: &GameState) -> LandAnalysis {
    analyze_land_plays(s, P0, &issued(s), LIMITS, Deadline::none()).unwrap()
}
fn fact(a: &LandAnalysis, id: ObjectId) -> &LandPlayFacts {
    a.lands
        .iter()
        .flatten()
        .find(|f| f.land == id)
        .unwrap_or_else(|| panic!("{id:?} missing from {a:?}"))
}
fn position(board: &[&str], hand: &[&str]) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(Phase::PreCombatMain);
    for p in (0..4).map(PlayerId) {
        s.with_life(p, 40);
        for _ in 0..3 {
            s.add_real_card(p, "Wastes", Zone::Library, db);
        }
    }
    for name in board {
        s.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let ids = hand
        .iter()
        .map(|n| s.add_real_card(P0, n, Zone::Hand, db))
        .collect();
    (s.build(), ids)
}
fn play(r: &mut GameRunner, id: ObjectId) {
    let a = issued(r.state())
        .into_iter()
        .find(|c| matches!(c.action,GameAction::PlayLand{object_id,..} if object_id==id))
        .unwrap();
    r.act(a.action).unwrap();
}
fn next_main(r: &mut GameRunner) {
    let turn = r.state().turn_number;
    for _ in 0..400 {
        let s = r.state();
        if s.turn_number > turn
            && s.active_player == P0
            && s.phase == Phase::PreCombatMain
            && matches!(s.waiting_for, WaitingFor::Priority { player: P0 })
        {
            return;
        }
        let action = match &s.waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::ScryChoice { player: P0, .. } => GameAction::SelectCards { cards: vec![] },
            w => panic!("{w:?}"),
        };
        r.act(action).unwrap();
    }
    panic!("next main not reached")
}

#[test]
fn e1_thresholds_and_e2_witnesses() {
    let check = |board: &[&str], name: &str, eliminated: usize, tapped: bool| {
        let (mut r, ids) = position(board, &[name]);
        for p in r.state_mut().players.iter_mut().rev().take(eliminated) {
            p.is_eliminated = true;
        }
        let root = r.state().clone();
        play(&mut r, ids[0]);
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(
            r.state().objects[&ids[0]].tapped,
            tapped,
            "{name} {board:?}"
        );
        assert_eq!(
            fact(&analyze(&root), ids[0]).entry == EtbTapState::Tapped,
            tapped
        );
    };
    for n in 0..=3 {
        for name in ["Seachrome Coast", "Razorverge Thicket"] {
            check(&vec!["Island"; n], name, 0, n > 2);
        }
        if n <= 2 {
            check(&vec!["Forest"; n], "Prairie Stream", 0, n < 2);
            for name in ["Sea of Clouds", "Spire Garden", "Undergrowth Stadium"] {
                check(&[], name, n, n == 2);
            }
        }
    }
    check(&[], "Clifftop Retreat", 0, true);
    check(&["Plains"], "Clifftop Retreat", 0, false);
    for (name, witness) in [("Port Town", "Island"), ("Foreboding Ruins", "Swamp")] {
        check(&[], name, 0, true);
        for owner in [P0, P1] {
            let db = shared_card_db().unwrap();
            let mut s = GameScenario::new_n_player(4, 42);
            s.at_phase(Phase::PreCombatMain);
            let id = s.add_real_card(P0, name, Zone::Hand, db);
            let card = s.add_real_card(owner, witness, Zone::Hand, db);
            let mut r = s.build();
            let root = r.state().clone();
            play(&mut r, id);
            if owner == P0 {
                assert!(
                    matches!(&r.state().waiting_for,WaitingFor::RevealChoice{player:P0,cards,..} if cards==&[card])
                );
                r.act(GameAction::SelectCards { cards: vec![card] })
                    .unwrap();
            }
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(r.state().objects[&id].tapped, owner != P0);
            assert_eq!(
                fact(&analyze(&root), id).entry == EtbTapState::Tapped,
                owner != P0
            );
        }
    }
}

fn copy_land_analysis(graveyard_land: bool) -> (LandPlayFacts, Option<LandPlayFacts>) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(Phase::PreCombatMain);
    if graveyard_land {
        s.add_real_card(P1, "Island", Zone::Graveyard, db);
    }
    let forest = s.add_real_card(P0, "Forest", Zone::Hand, db);
    let deeps = s.add_real_card(P0, "Echoing Deeps", Zone::Hand, db);
    let mut r = s.build();
    let lands = issued(r.state());
    assert_eq!(lands.len(), 2);
    let index = lands
        .iter()
        .position(
            |c| matches!(c.action, GameAction::PlayLand { object_id, .. } if object_id == deeps),
        )
        .unwrap();
    let mut a = analyze_land_plays(r.state(), P0, &lands, LIMITS, Deadline::none()).unwrap();
    assert_eq!(a.work.entry_simulations, 1);
    let copy = a.lands.swap_remove(index);
    let basic = a.lands.pop().unwrap().unwrap();
    assert_eq!(basic.land, forest);
    assert_eq!(basic.entry, EtbTapState::Untapped);
    // CR 707.5: the optional copy is chosen during entry, if a source exists.
    play(&mut r, deeps);
    if graveyard_land {
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ));
        r.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().stack.is_empty());
    assert_eq!(r.state().objects[&deeps].zone, Zone::Battlefield);
    assert!(!r.state().objects[&deeps].tapped);
    (basic, copy)
}

#[test]
fn e4_copy_land_outlook() {
    for available in [true, false] {
        let (basic, _) = copy_land_analysis(available);
        assert_eq!(
            basic.tapped_left_behind, None,
            "graveyard land: {available}"
        );
    }
}

#[test]
fn modal_face_first_drop_is_unsupported() {
    let (mut r, ids) = position(&[], &["Branchloft Pathway"]);
    let analysis = analyze(r.state());
    assert!(matches!(analysis.lands.as_slice(), [None]));
    assert_eq!(analysis.work.timing_checks, 0);
    assert_eq!(analysis.work.entry_simulations, 1);
    assert_eq!(analysis.work.continuation_submissions, 0);
    play(&mut r, ids[0]);
    // CR 712.12: the player chooses a land face before it enters.
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ModalFaceChoice { player: P0, .. }
    ));
    r.act(GameAction::ChooseModalFace { back_face: true })
        .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().stack.is_empty());
    assert_eq!(r.state().objects[&ids[0]].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&ids[0]].name, "Boulderloft Pathway");
}

#[test]
fn named_choice_first_drop_requires_tapped_entry() {
    for (name, tapped) in [("Unclaimed Territory", false), ("Thriving Grove", true)] {
        let (mut r, ids) = position(&[], &[name]);
        let id = ids[0];
        let lands = issued(r.state());
        assert_eq!(lands.len(), 1);
        assert!(
            matches!(lands[0].action, GameAction::PlayLand { object_id, .. } if object_id == id)
        );
        let analysis = analyze_land_plays(r.state(), P0, &lands, LIMITS, Deadline::none()).unwrap();
        assert_eq!(analysis.lands.len(), 1);
        assert_eq!(analysis.work.continuation_submissions, 1);

        r.act(lands[0].action.clone()).unwrap();
        // CR 614.12a: the choice belongs to this pending entry.
        let WaitingFor::NamedChoice {
            player: P0,
            source: Some(src),
            ..
        } = &r.state().waiting_for
        else {
            panic!("{name}: expected a named choice");
        };
        assert_eq!(
            src.binding,
            engine::types::game_state::NamedChoiceSourceBinding::PendingEntry
        );
        assert_eq!(src.prompt.identity.reference.object_id, id);
        let answer = legal_actions(r.state())
            .into_iter()
            .find(|a| matches!(a, GameAction::ChooseOption { .. }))
            .unwrap();
        r.act(answer).unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(r.state().stack.is_empty());
        let entrant = &r.state().objects[&id];
        assert_eq!(entrant.zone, Zone::Battlefield);
        assert_eq!(entrant.controller, P0);
        // CR 110.5b: only Grove overrides the default untapped entry.
        assert_eq!(entrant.tapped, tapped, "{name}");
        if tapped {
            let facts = analysis.lands[0].as_ref().unwrap();
            assert_eq!(facts.land, id);
            assert_eq!(facts.entry, EtbTapState::Tapped);
        } else {
            assert!(
                analysis.lands[0].is_none(),
                "{name}: {:?}",
                analysis.lands[0]
            );
        }
    }
}

#[test]
fn e4_copy_land_first_drop() {
    for available in [true, false] {
        let (_, copy) = copy_land_analysis(available);
        assert!(copy.is_none(), "graveyard land: {available}, got {copy:?}");
    }
}

#[test]
fn e4_outlook_and_e5_consumed_witness() {
    for (name, board) in [
        ("Clifftop Retreat", vec![]),
        ("Castle Vantress", vec![]),
        ("Seachrome Coast", vec!["Island"; 2]),
        ("Razorverge Thicket", vec![]),
        ("Prairie Stream", vec!["Forest"]),
        ("Sea of Clouds", vec![]),
        ("Spire Garden", vec![]),
        ("Undergrowth Stadium", vec![]),
        ("Thriving Bluff", vec![]),
        ("Thriving Grove", vec![]),
        ("Unclaimed Territory", vec![]),
        ("Mistvault Bridge", vec![]),
        ("Prairie Stream", vec![]),
        ("Port Town", vec![]),
        ("Foreboding Ruins", vec![]),
        ("Forest", vec![]),
    ] {
        let (mut r, ids) = position(&board, &["Swamp", name]);
        let root = r.state().clone();
        play(&mut r, ids[0]);
        next_main(&mut r);
        play(&mut r, ids[1]);
        match name {
            "Thriving Bluff" | "Thriving Grove" | "Unclaimed Territory" => {
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::NamedChoice { player: P0, .. }
                ));
                r.act(legal_actions(r.state()).into_iter().next().unwrap())
                    .unwrap();
            }
            _ => {}
        }
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        let a = analyze(&root);
        assert_eq!(
            fact(&a, ids[0]).tapped_left_behind,
            Some(u8::from(r.state().objects[&ids[1]].tapped)),
            "{name}"
        );
        if name == "Foreboding Ruins" {
            assert_eq!(fact(&a, ids[0]).tapped_left_behind, Some(1));
            assert_eq!(fact(&a, ids[1]).tapped_left_behind, Some(0));
        }
    }
    for (board, name) in [
        (vec!["Island"], "Thran Portal"),
        (vec!["Island"; 2], "Thran Portal"),
        (vec![], "Blood Crypt"),
        (vec![], "Tangled Florahedron"),
        (vec![], "Branchloft Pathway"),
        (vec!["Root Maze"], "Forest"),
    ] {
        let (r, ids) = position(&board, &["Swamp", name]);
        assert_eq!(issued(r.state()).len(), 2, "{name}");
        assert_eq!(
            fact(&analyze(r.state()), ids[0]).tapped_left_behind,
            None,
            "{name}"
        );
    }
    let (mut r, ids) = position(
        &[],
        &["Temple of Enlightenment", "Island", "Prairie Stream"],
    );
    let root = r.state().clone();
    play(&mut r, ids[0]);
    assert!(!r.state().stack.is_empty());
    next_main(&mut r);
    let mut count = 0;
    for &id in &ids[1..] {
        let mut fork = GameRunner::from_state(r.state().clone());
        play(&mut fork, id);
        count += u8::from(fork.state().objects[&id].tapped);
    }
    assert_eq!(count, 1);
    assert_eq!(
        fact(&analyze(&root), ids[0]).tapped_left_behind,
        Some(count)
    );
}

#[test]
fn land_front_with_an_adventure_refuses_before_entry() {
    let (mut r, ids) = position(&["Forest"; 5], &["Zanarkand, Ancient Metropolis", "Forest"]);
    assert_timing_refusal(r.state(), 0);
    play_to_priority(&mut r, ids[1]);
    // CR 715.3a: the casting authority still offers Lasting Fayth after the sixth land.
    assert!(candidate_actions(r.state())
        .iter()
        .any(|c| matches!(c.action, GameAction::CastSpell {object_id, ..} if object_id == ids[0])));
}

#[test]
fn self_entry_definitions_survive_an_empty_stack() {
    for (land, suppress) in [("Teetering Peaks", false), ("Simic Growth Chamber", true)] {
        let db = shared_card_db().unwrap();
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        if suppress {
            scenario.add_real_card(P1, "Elesh Norn, Mother of Machines", Zone::Battlefield, db);
        }
        let id = scenario.add_real_card(P0, land, Zone::Hand, db);
        let basic = scenario.add_real_card(P0, "Island", Zone::Hand, db);
        let mut runner = scenario.build();
        let analysis = analyze(runner.state());
        let facts = fact(&analysis, id);
        assert_eq!(facts.self_entry_trigger, SelfEntryTrigger::Present);
        assert_eq!(
            fact(&analysis, basic).self_entry_trigger,
            SelfEntryTrigger::Absent
        );
        // CR 603.3d + CR 603.10: no legal target or suppression at entry
        // leaves no pending trigger despite the land's definition.
        assert!(facts.pending.is_empty());
        play(&mut runner, id);
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
    }
}

#[test]
fn review_domain_pending() {
    let (r, ids) = position(
        &["Forest"; 6],
        &["Undercity Sewers", "Forest", "Scion of Draco"],
    );
    let a = analyze(r.state());
    let sewers = fact(&a, ids[0]);
    assert!(
        matches!(sewers.pending.as_slice(), [trigger] if trigger.source_id == ids[0] && matches!(trigger.effect, engine::types::ability::Effect::Surveil { .. }))
    );
    assert_eq!(sewers.self_entry_trigger, SelfEntryTrigger::Present);
    assert_eq!(
        fact(&a, ids[1]).self_entry_trigger,
        SelfEntryTrigger::Absent
    );
    assert_eq!(sewers.offered, None);
    assert_eq!(sewers.enabled_now, None);
    assert_eq!(fact(&a, ids[1]).enabled_now, Some(vec![]));
}

#[test]
fn review_affinity_enabled() {
    let (r, ids) = position(
        &["Forest"; 3],
        &["Mistvault Bridge", "Evolving Wilds", "Frogmite"],
    );
    let a = analyze(r.state());
    // CR 702.41a: the tapped artifact still reduces the cost by one.
    assert_eq!(fact(&a, ids[0]).enabled_now.as_deref(), Some(&ids[2..3]));
    assert_eq!(fact(&a, ids[1]).enabled_now, Some(vec![]));
}

#[test]
fn review_filter_work() {
    let (r, ids) = position(
        &["Island", "Cascade Bluffs", "Sunken Ruins"],
        &["Forest", "Mistvault Bridge", "Unnatural Growth"],
    );
    let a = analyze(r.state());
    for id in &ids[..2] {
        assert_eq!(fact(&a, *id).enabled_now, Some(vec![]));
    }
    assert_eq!(
        a.work,
        LandAnalysisWork {
            entry_simulations: 2,
            cast_probes: 2,
            cast_checks: 6,
            timing_checks: 1,
            priority_queries: 3,
            outlook_queries: 2,
            ..Default::default()
        }
    );
}

fn prohibited_hand(n: usize, card: &str, named: &str) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let plains = s.add_real_card(P0, "Plains", Zone::Battlefield, db);
    s.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    let ban = s.add_real_card(P0, "Conjurer's Ban", Zone::Hand, db);
    let land = s.add_real_card(P0, card, Zone::Hand, db);
    for _ in 1..n {
        s.add_real_card(P0, "Island", Zone::Hand, db);
    }
    s.add_real_card(P0, "Frogmite", Zone::Library, db);
    let mut r = s.build();
    r.state_mut().all_card_names = db.card_names();
    // Isolate the hand-land limit from the root cast of Conjurer's Ban.
    let mut control = r.state().clone();
    control.objects.get_mut(&plains).unwrap().tapped = true;
    let before = issued(&control);
    assert_eq!(before.len(), n);
    assert_eq!(
        analyze_land_plays(&control, P0, &before, LIMITS, Deadline::none()).is_some(),
        n <= 4
    );
    if n <= 4 {
        assert_root_cast_refusal(r.state(), ban);
    }
    let outcome = r.cast(ban).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::NamedChoice {player: P0, choice_type: engine::types::ability::ChoiceType::CardName {..}, options, ..} if options.is_empty() || options.iter().any(|name| name == named))
    );
    r.act(GameAction::ChooseOption {
        choice: named.into(),
    })
    .unwrap();
    assert!(r.state().stack.is_empty());
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    // CR 101.2: the named land stays in hand but cannot be played.
    assert!(r.state().players[0].hand.contains(&land));
    let after = issued(r.state());
    assert_eq!(after.len(), n - 1);
    assert!(!after
        .iter()
        .any(|c| matches!(c.action,GameAction::PlayLand {object_id,..} if object_id == land)));
    let mut work = LandAnalysisWork::default();
    assert!(analyze_land_plays_with_work(
        r.state(),
        P0,
        &after,
        LIMITS,
        Deadline::none(),
        &mut work
    )
    .is_none());
    assert_eq!(work, LandAnalysisWork::default());
}

#[test]
fn review_four_prohibited() {
    prohibited_hand(4, "Forest", "Forest");
}
#[test]
fn review_five_prohibited() {
    prohibited_hand(5, "Forest", "Forest");
}

#[test]
fn review_prohibited_modal_back() {
    prohibited_hand(4, "Tangled Florahedron", "Tangled Vale");
}

fn assert_timing_refusal(state: &GameState, checks: u32) {
    let lands = issued(state);
    assert_eq!(lands.len(), 2);
    let mut work = LandAnalysisWork::default();
    assert!(
        analyze_land_plays_with_work(state, P0, &lands, LIMITS, Deadline::none(), &mut work)
            .is_none()
    );
    assert_eq!(work.timing_checks, checks);
    assert_eq!(work.entry_simulations, 0);
    assert_eq!(work.priority_queries, 0);
}

#[test]
fn timing_refuses_second_spell_faces_before_entry() {
    for name in [
        "Counterspell",
        "Ambush Viper",
        "Hypnotic Sprite",
        "Horn of Valhalla",
        "Delver of Secrets",
        "Discovery",
        "Flamescroll Celebrant",
    ] {
        let (r, _) = position(&["Island"; 2], &["Island", "Dimir Guildgate", name]);
        assert_timing_refusal(r.state(), 1);
    }
    let (r, _) = position(
        &["Teferi, Mage of Zhalfir", "Island"],
        &["Island", "Dimir Guildgate", "Air Elemental"],
    );
    assert_timing_refusal(r.state(), 1);
    let (r, _) = position(&["Island"], &["Island", "Dimir Guildgate", "Air Elemental"]);
    let analysis = analyze(r.state());
    assert_eq!(analysis.work.entry_simulations, 2);
    assert_eq!(analysis.work.timing_checks, 1);
}

#[test]
fn timing_only_includes_the_actors_own_commanders() {
    let db = shared_card_db().unwrap();
    for owner in [P0, P1] {
        let mut scenario =
            GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for land in ["Island", "Dimir Guildgate"] {
            scenario.add_real_card(P0, land, Zone::Hand, db);
        }
        let id = scenario.add_real_card(owner, "Teferi, Mage of Zhalfir", Zone::Command, db);
        let mut runner = scenario.build();
        // CR 903.8: only the owner can cast this commander from the command zone.
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .unwrap()
            .is_commander = true;
        if owner == P0 {
            assert_timing_refusal(runner.state(), 1);
        } else {
            assert_eq!(analyze(runner.state()).work.entry_simulations, 2);
        }
    }
}

#[test]
fn remaining_land_offer_refuses_the_whole_forecast() {
    let hand = &["Forest", "Forest", "Simic Guildgate", "Cultivate"];
    let (control, _) = position(&["Forest"], hand);
    let analysis = analyze(control.state());
    assert_eq!(analysis.work.priority_queries, 4);
    assert!(analysis
        .lands
        .iter()
        .all(|slot| slot.as_ref().unwrap().offered == Some(vec![])));

    // CR 305.2: Exploration allows a second play before Cultivate.
    let (mut runner, ids) = position(&["Forest", "Exploration"], hand);
    let lands = issued(runner.state());
    assert_eq!(lands.len(), 3);
    let mut work = LandAnalysisWork::default();
    assert!(analyze_land_plays_with_work(
        runner.state(),
        P0,
        &lands,
        LIMITS,
        Deadline::none(),
        &mut work
    )
    .is_none());
    assert_eq!(work.priority_queries, 2);
    for (i, &id) in ids[..2].iter().enumerate() {
        play(&mut runner, id);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(issued(runner.state()).len(), if i == 0 { 2 } else { 0 });
        assert_eq!(
            candidate_actions(runner.state()).iter().any(
                |c| matches!(c.action, GameAction::CastSpell {object_id,..} if object_id == ids[3])
            ),
            i == 1
        );
    }
}

fn assert_root_cast_refusal(state: &GameState, spell: ObjectId) {
    let lands = issued(state);
    assert!(!lands.is_empty());
    assert!(candidate_actions(state).iter().any(
        |c| matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == spell)
    ));
    let mut work = LandAnalysisWork::default();
    assert!(
        analyze_land_plays_with_work(state, P0, &lands, LIMITS, Deadline::none(), &mut work)
            .is_none()
    );
    assert_eq!(work.priority_queries, 1);
    assert_eq!(work.cast_probes, 0);
    assert_eq!(work.cast_checks, 0);
    assert_eq!(work.entry_simulations, 0);
}

#[test]
fn priority_offers_follow_issued_actions_at_each_mana_threshold() {
    for (board, basic, gate, spell) in [
        (&[][..], "Island", "Dimir Guildgate", "Ancestral Vision"),
        (&["Island"], "Island", "Dimir Guildgate", "Augury Raven"),
        (
            &["Forest"],
            "Forest",
            "Simic Guildgate",
            "Beastbond Outcaster",
        ),
        (
            &["Island", "Island", "Island", "Jayemdae Tome"],
            "Island",
            "Dimir Guildgate",
            "Platinum Angel",
        ),
        (&[], "Swamp", "Dimir Guildgate", "Barren Moor"),
    ] {
        let (mut runner, ids) = position(board, &[basic, gate, spell]);
        let analysis = analyze(runner.state());
        let basic_offers = fact(&analysis, ids[0]).offered.as_deref().unwrap();
        assert!(!basic_offers.is_empty(), "{spell}");
        assert_eq!(fact(&analysis, ids[1]).offered, Some(vec![]), "{spell}");
        play(&mut runner, ids[0]);
        assert!(
            runner.state().stack.is_empty()
                && matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                )
        );
        let issued = candidate_actions(runner.state())
            .into_iter()
            .map(|c| c.action)
            .filter(|action| match action {
                GameAction::ActivateAbility { source_id, .. } => {
                    if spell == "Platinum Angel" {
                        runner.state().objects[source_id].name == "Jayemdae Tome"
                    } else {
                        *source_id == ids[2]
                    }
                }
                GameAction::Foretell { object_id, .. } => *object_id == ids[2],
                _ => false,
            })
            .collect::<Vec<_>>();
        assert_eq!(basic_offers, issued, "{spell}");
    }
    for (name, basic, gate, n) in [
        ("Kavu Titan", "Forest", "Simic Guildgate", 4),
        ("Mulldrifter", "Island", "Dimir Guildgate", 4),
        ("Ponder", "Island", "Dimir Guildgate", 2),
    ] {
        let (r, ids) = position(&vec![basic; n], &[basic, gate, name]);
        assert_root_cast_refusal(r.state(), ids[2]);
    }
}

#[test]
fn untapped_play_can_unlock_an_activation_on_either_land() {
    for (untapped, tapped, source) in [
        ("Spire Garden", "Rain-Slicked Copse", 1),
        ("Command Beacon", "Clifftop Retreat", 0),
    ] {
        let (mut runner, ids) = position(&["Swamp"], &[untapped, tapped, "Cultivate"]);
        let analysis = analyze(runner.state());
        let offers = fact(&analysis, ids[0]).offered.as_deref().unwrap();
        assert!(
            matches!(offers, [GameAction::ActivateAbility {source_id,..}] if *source_id == ids[source])
        );
        assert_eq!(fact(&analysis, ids[1]).offered, Some(vec![]));
        play(&mut runner, ids[0]);
        assert!(
            runner.state().stack.is_empty()
                && matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                )
        );
        assert!(candidate_actions(runner.state()).iter().any(|c|
            matches!(c.action, GameAction::ActivateAbility {source_id,..} if source_id == ids[source])
                && !engine::ai_support::activates_mana_ability(runner.state(), &c.action)
        ));
    }
}

#[test]
fn e6_new_casts() {
    for target in [true, false] {
        let mut s = GameScenario::new_n_player(4, 42);
        s.at_phase(Phase::PreCombatMain);
        let db = shared_card_db().unwrap();
        for n in ["Swamp", "Mountain"] {
            s.add_real_card(P0, n, Zone::Battlefield, db);
        }
        if target {
            s.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
        }
        let mountain = s.add_real_card(P0, "Mountain", Zone::Hand, db);
        let ruins = s.add_real_card(P0, "Foreboding Ruins", Zone::Hand, db);
        let spell = s.add_real_card(P0, "Bedevil", Zone::Hand, db);
        let mut runner = s.build();
        assert_timing_refusal(runner.state(), 1);
        play(&mut runner, ruins);
        assert!(
            matches!(&runner.state().waiting_for,WaitingFor::RevealChoice{player:P0,cards,..} if cards.contains(&mountain))
        );
        runner
            .act(GameAction::SelectCards {
                cards: vec![mountain],
            })
            .unwrap();
        assert!(
            runner.state().stack.is_empty()
                && matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                )
        );
        assert_eq!(
            candidate_actions(runner.state()).iter().any(
                |c| matches!(c.action,GameAction::CastSpell{object_id,..} if object_id==spell)
            ),
            target
        );
    }
    for (board, hand) in [
        (
            vec!["Forest", "Forest", "Forest", "Karplusan Forest"],
            ["Terramorphic Expanse", "Forest", "Unnatural Growth"],
        ),
        (
            vec!["Swamp", "Swamp", "Forest", "Forest", "Forest"],
            ["Evolving Wilds", "Swamp", "Massacre Wurm"],
        ),
    ] {
        let (mut r, ids) = position(&board, &hand);
        r.state_mut().players[0].life = 1;
        let a = analyze(r.state());
        assert_eq!(fact(&a, ids[1]).enabled_now, Some(vec![ids[2]]));
        assert_eq!(fact(&a, ids[0]).enabled_now, Some(vec![]));
    }
    for board in [vec![], vec!["Lotus Cobra"], vec!["Icetill Explorer"]] {
        let (r, ids) = position(&board, &["Forest"]);
        assert_eq!(
            fact(&analyze(r.state()), ids[0]).enabled_now.is_some(),
            board.is_empty()
        );
    }
    let (r, ids) = position(
        &["Island", "Island"],
        &["Forest", "Rain-Slicked Copse", "Arcane Signet"],
    );
    assert_root_cast_refusal(r.state(), ids[2]);
}

fn check_land_reader(reader: &str, board: &str, enabling: &str, boosted: (i32, i32)) {
    use engine::game::object_reads::Reader;
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_n_player(2, 42);
    s.at_phase(Phase::PreCombatMain)
        .with_life(P0, 20)
        .with_life(P1, 2);
    s.add_real_card(P0, board, Zone::Battlefield, db);
    let creature = s.add_real_card(P0, reader, Zone::Battlefield, db);
    let land = s.add_real_card(P0, enabling, Zone::Hand, db);
    let gate = s.add_real_card(P0, "Dimir Guildgate", Zone::Hand, db);
    let root = s.build();
    let obj = &root.state().objects[&creature];
    assert!(!obj.tapped && !obj.summoning_sick);
    let stats = |state: &GameState| {
        let obj = &state.objects[&creature];
        (
            obj.power(Reader::Outside).unwrap(),
            obj.toughness(Reader::Outside).unwrap(),
        )
    };
    assert_eq!(stats(root.state()), (1, 1));
    let facts = analyze(root.state());
    for (id, expected) in [(gate, (1, 1)), (land, boosted)] {
        let mut fork = GameRunner::from_state(root.state().clone());
        play(&mut fork, id);
        assert!(fork.state().stack.is_empty());
        assert!(matches!(
            fork.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(fork.state().objects[&id].zone, Zone::Battlefield);
        // CR 613.4c: the conditional bonus changes the creature in layer 7c.
        assert_eq!(stats(fork.state()), expected);
        assert_eq!(
            fact(&facts, id).side_effects,
            LandSideEffects {
                changed_objects: usize::from(id == land),
                changed_statics: usize::from(id == land),
                ..Default::default()
            }
        );
    }
}

fn armor_position(name: &str, zone: Zone) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_n_player(2, 42);
    s.at_phase(Phase::PreCombatMain);
    let creature = s.add_real_card(P1, name, zone, db);
    use engine::types::mana::{ManaType, ManaUnit};
    let armor = s.add_real_card(P0, "Blanchwood Armor", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 3],
    );
    let forest = s.add_real_card(P0, "Forest", Zone::Hand, db);
    let gate = s.add_real_card(P0, "Dimir Guildgate", Zone::Hand, db);
    let mut runner = s.build();
    let state = runner.state_mut();
    if zone == Zone::Library {
        // CR 701.40a: manifest gives either card the same face-down 2/2 body.
        engine::game::morph::manifest(state, P1, &mut vec![]).unwrap();
    }
    // CR 303.4e: the Aura and the enchanted creature have different controllers.
    runner.cast(armor).target_object(creature).resolve();
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.objects[&armor].zone, Zone::Battlefield);
    assert_eq!(state.objects[&armor].controller, P0);
    assert!(state.objects[&creature].attachments.contains(&armor));
    assert_eq!(state.objects[&creature].controller, P1);
    assert_eq!(state.objects[&creature].face_down, zone == Zone::Library);
    (runner, creature, forest, gate)
}

#[test]
fn armor_changes_public_stats_face_up_and_face_down() {
    use engine::game::object_reads::Reader;
    for zone in [Zone::Battlefield, Zone::Library] {
        let (root, creature, forest, gate) = armor_position("Grizzly Bears", zone);
        let stats = |s: &GameState| {
            let obj = &s.objects[&creature];
            (
                obj.power(Reader::Outside).unwrap(),
                obj.toughness(Reader::Outside).unwrap(),
            )
        };
        let facts = analyze(root.state());
        for (land, expected) in [(gate, (2, 2)), (forest, (3, 3))] {
            let mut fork = GameRunner::from_state(root.state().clone());
            assert_eq!(stats(fork.state()), (2, 2));
            play(&mut fork, land);
            assert_eq!(fork.state().objects[&land].zone, Zone::Battlefield);
            assert!(fork.state().stack.is_empty());
            assert!(matches!(
                fork.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            // CR 109.5 + CR 613.4c: Armor counts its controller's Forests in layer 7c.
            assert_eq!(stats(fork.state()), expected);
            assert_eq!(
                fact(&facts, land).side_effects,
                LandSideEffects {
                    changed_objects: usize::from(land == forest),
                    ..Default::default()
                },
                "{zone:?} {land:?}"
            );
        }
    }
}

#[test]
fn concealed_face_does_not_change_land_facts() {
    let (bears, a, forest, gate) = armor_position("Grizzly Bears", Zone::Library);
    let (wastes, b, _, _) = armor_position("Wastes", Zone::Library);
    assert_eq!(a, b);
    assert_ne!(
        bears.state().objects[&a].back_face,
        wastes.state().objects[&b].back_face
    );
    let facts = analyze(bears.state());
    assert_eq!(facts.lands, analyze(wastes.state()).lands);
    assert_eq!(fact(&facts, forest).side_effects.changed_objects, 1);
    assert_eq!(fact(&facts, gate).side_effects.changed_objects, 0);
}

#[test]
fn presence_kird_ape() {
    check_land_reader("Kird Ape", "Mountain", "Forest", (2, 3));
}

#[test]
fn presence_wild_nacatl() {
    check_land_reader("Wild Nacatl", "Forest", "Mountain", (2, 2));
}

fn check_fenced_entrant(name: &str) {
    let (r, ids) = position(&["Island", "Island"], &[name, "Dimir Guildgate"]);
    let plays = issued(r.state());
    let a = analyze(r.state());
    assert_eq!(plays.len(), 2);
    assert_eq!(a.lands.len(), 2);
    assert_eq!(fact(&a, ids[1]).entry, EtbTapState::Tapped);
    let slot = plays
        .iter()
        .position(
            |p| matches!(p.action, GameAction::PlayLand { object_id, .. } if object_id == ids[0]),
        )
        .unwrap();
    assert!(a.lands[slot].is_none(), "{name}");
    assert_eq!(a.work.entry_simulations, 1);
}

#[test]
fn presence_reliquary_tower() {
    check_fenced_entrant("Reliquary Tower");
}

#[test]
fn presence_urborg() {
    check_fenced_entrant("Urborg, Tomb of Yawgmoth");
}

#[test]
fn presence_dryad_arbor() {
    check_fenced_entrant("Dryad Arbor");
}

#[test]
fn side_effects_include_lethal_damage_after_hand_shrinks() {
    use engine::game::object_reads::Reader;
    for damage in [0, 2] {
        let (mut r, ids) = position(&["Maro"], &["Island", "Forest", "Swamp"]);
        let maro = r.state().battlefield[0];
        // CR 613.4a: establish the hand-size characteristic before the land play.
        engine::game::layers::evaluate_layers(r.state_mut());
        assert_eq!(r.state().objects[&maro].toughness(Reader::Outside), Some(3));
        r.state_mut()
            .objects
            .get_mut(&maro)
            .unwrap()
            .set_damage_marked(damage);
        let facts = analyze(r.state());
        assert_eq!(facts.lands.len(), 3);
        // CR 704.5g: lethal damage adds Maro to its owner's graveyard
        // and removes its static definition from the battlefield.
        let dies = usize::from(damage == 2);
        for id in &ids {
            assert_eq!(
                fact(&facts, *id).side_effects,
                LandSideEffects {
                    changed_objects: 1,
                    changed_players: dies,
                    changed_statics: dies,
                    ..Default::default()
                }
            );
        }
        play(&mut r, ids[0]);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(r.state().stack.is_empty());
        if damage == 0 {
            assert_eq!(r.state().objects[&maro].toughness(Reader::Outside), Some(2));
        }
        // CR 704.5g: two marked damage become lethal at two toughness.
        assert_eq!(
            r.state().objects[&maro].zone,
            if damage == 2 {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
    }
}

#[test]
fn attack_trigger_must_watch_the_land_itself() {
    use engine::types::{ability::TargetFilter, triggers::TriggerMode};
    let db = shared_card_db().unwrap();
    for (name, self_only) in [("Cathedral of War", false), ("Restless Ridgeline", true)] {
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_life(P1, 3);
        for n in ["Swamp", "Mountain", "Grizzly Bears"] {
            s.add_real_card(P0, n, Zone::Battlefield, db);
        }
        let land = s.add_real_card(P0, name, Zone::Hand, db);
        let cliffs = s.add_real_card(P0, "Blackcleave Cliffs", Zone::Hand, db);
        let r = s.build();
        let state = r.state();
        assert!(!state.objects[&state.battlefield[2]].tapped);
        // CR 702.83a: exalted can trigger on another creature attacking alone.
        let [trigger] = state.objects[&land].base_trigger_definitions.as_slice() else {
            panic!("expected one attack trigger on {name}")
        };
        assert_eq!(trigger.mode, TriggerMode::Attacks);
        assert_eq!(
            matches!(trigger.valid_card, Some(TargetFilter::SelfRef)),
            self_only
        );
        let facts = analyze(state);
        assert_eq!(fact(&facts, cliffs).entry, EtbTapState::Untapped);
        assert_eq!(
            facts.work.entry_simulations,
            1 + u32::from(self_only),
            "{name}"
        );
        assert_eq!(
            facts.lands.iter().flatten().any(|f| f.land == land),
            self_only
        );
    }
}

#[test]
fn arch_observes_the_blessing_at_ten_permanents() {
    for count in [8, 9] {
        let (mut r, ids) = position(
            &vec!["Island"; count],
            &["Arch of Orazca", "Dimir Guildgate"],
        );
        for id in r.state().battlefield.clone() {
            r.state_mut().objects.get_mut(&id).unwrap().tapped = true;
        }
        assert!(r.state().city_blessing.is_empty());
        let facts = analyze(r.state());
        for id in ids.iter().copied() {
            let mut fork = GameRunner::from_state(r.state().clone());
            play_to_priority(&mut fork, id);
            // CR 702.131b: ascend on a permanent grants the blessing at ten permanents.
            let blessed = id == ids[0] && count == 9;
            assert_eq!(fork.state().city_blessing.contains(&P0), blessed);
            assert_eq!(
                fact(&facts, id).side_effects,
                LandSideEffects {
                    changed_designations: usize::from(blessed),
                    ..Default::default()
                }
            );
        }
    }
}

#[test]
fn artifact_land_can_grant_an_enduring_story() {
    let (r, ids) = position(
        &["Bombur, Gentle Dreamer", "Great Furnace"],
        &["Seat of the Synod", "Island"],
    );
    assert!(r.state().enduring_story.is_empty());
    let facts = analyze(r.state());
    for id in ids.iter().copied() {
        let mut fork = GameRunner::from_state(r.state().clone());
        play_to_priority(&mut fork, id);
        // CR 702.195a: only the artifact land is a third qualifying permanent.
        let storied = id == ids[0];
        assert_eq!(fork.state().enduring_story.contains(&P0), storied);
        assert_eq!(
            fact(&facts, id).side_effects.changed_designations,
            usize::from(storied)
        );
    }
}

#[test]
fn phase_and_inactive_turn_conditions_are_fenced() {
    let (r, ids) = position(&[], &["Glimmervoid", "Restless Ridgeline", "Halls of Mist"]);
    let a = analyze(r.state());
    assert_eq!(a.lands.len(), 3);
    assert_eq!(a.work.entry_simulations, 1);
    assert_eq!(
        a.lands.iter().flatten().map(|f| f.land).collect::<Vec<_>>(),
        [ids[1]]
    );
    let (mut r, ids) = position(&[], &["Starting Town", "Mistvault Bridge"]);
    r.state_mut().players[0].turns_taken = 3;
    let a = analyze(r.state());
    assert_eq!(fact(&a, ids[0]).entry, EtbTapState::Untapped);
    assert_eq!(fact(&a, ids[0]).tapped_left_behind, Some(1));
    assert_eq!(fact(&a, ids[1]).tapped_left_behind, None);
}

#[test]
fn e8_command_and_library_sources() {
    let db = shared_card_db().unwrap();
    for include in [true, false] {
        let mut s =
            GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 4, 42);
        s.at_phase(Phase::PreCombatMain);
        for n in ["Island", "Mountain"] {
            s.add_real_card(P0, n, Zone::Battlefield, db);
        }
        let forest = s.add_real_card(P0, "Forest", Zone::Hand, db);
        let own =
            include.then(|| s.add_real_card(P0, "Animar, Soul of Elements", Zone::Command, db));
        // CR 903.3: each player designates their own legendary creature.
        let foreign = s.add_real_card(P1, "Animar, Soul of Elements", Zone::Command, db);
        let plain = s.add_real_card(P0, "Sol Ring", Zone::Command, db);
        let mut r = s.build();
        for id in own.into_iter().chain([foreign]) {
            r.state_mut().objects.get_mut(&id).unwrap().is_commander = true;
        }
        assert!(r.state().command_zone.contains(&foreign));
        assert_eq!(r.state().objects[&foreign].owner, P1);
        assert!(r.state().command_zone.contains(&plain));
        let a = analyze(r.state());
        assert_eq!(a.work.cast_probes, 1);
        assert_eq!(a.work.cast_checks, if include { 2 } else { 1 });
        assert_eq!(
            fact(&a, forest).enabled_now,
            Some(own.into_iter().collect())
        );
    }
    for top in ["Island", "Ponder"] {
        for spell in ["Sol Ring", "Llanowar Elves"] {
            let mut s = GameScenario::new_n_player(4, 42);
            s.at_phase(Phase::PreCombatMain);
            for n in ["Future Sight", "Island"] {
                s.add_real_card(P0, n, Zone::Battlefield, db);
            }
            let land = s.add_real_card(P0, "Forest", Zone::Hand, db);
            let hand = s.add_real_card(P0, spell, Zone::Hand, db);
            let library = s.add_real_card(P0, top, Zone::Library, db);
            let r = s.build();
            let lands = issued(r.state());
            if top == "Island" {
                assert_eq!(lands.len(), 2);
                assert!(lands.iter().any(
                    |c| matches!(c.action,GameAction::PlayLand{object_id,..} if object_id==library)
                ));
                assert!(
                    analyze_land_plays(r.state(), P0, &lands, LIMITS, Deadline::none()).is_none()
                );
            } else {
                assert_eq!(lands.len(), 1);
                assert!(
                    matches!(lands[0].action, GameAction::PlayLand { object_id, .. } if object_id == land)
                );
                assert_root_cast_refusal(r.state(), library);
                assert_eq!(candidate_actions(r.state()).iter().any(
                    |c| matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == hand)
                ), spell == "Sol Ring");
            }
        }
    }
}

#[test]
fn e9_limits_and_work() {
    for (n, m) in [(0, 0), (1, 0), (4, 0), (5, 0), (1, 15), (1, 16)] {
        let mut hand = vec!["Island"; n];
        hand.extend(vec!["Cultivate"; m]);
        let (r, _) = position(&[], &hand);
        let lands = issued(r.state());
        assert_eq!(lands.len(), n);
        assert_eq!(
            analyze_land_plays(r.state(), P0, &lands, LIMITS, Deadline::none()).is_some(),
            (1..=4).contains(&n) && n + m <= 16
        );
        assert!(analyze_land_plays(r.state(), P0, &lands, LIMITS, Deadline::after(0)).is_none());
    }
    let (r, ids) = position(
        &["Island"],
        &[
            "Blood Crypt",
            "Foreboding Ruins",
            "Gateway Plaza",
            "Swamp",
            "Duress",
        ],
    );
    let a = analyze(r.state());
    for id in [ids[1], ids[3]] {
        assert_eq!(fact(&a, id).enabled_now, Some(vec![ids[4]]));
    }
    assert_eq!(
        a.work,
        LandAnalysisWork {
            entry_simulations: 3,
            continuation_submissions: 1,
            cast_probes: 2,
            cast_checks: 10,
            timing_checks: 1,
            priority_queries: 3,
            outlook_queries: 3
        }
    );
}

#[test]
fn x2_player_control() {
    let (mut r, _) = position(&[], &["Island", "Forest"]);
    assert!(
        analyze_land_plays(r.state(), P0, &issued(r.state()), LIMITS, Deadline::none()).is_some()
    );
    let s = r.state_mut();
    s.turn_decision_controller = Some(P1);
    engine::game::public_state::sync_waiting_for(s, &s.waiting_for.clone());
    assert_eq!(
        engine::game::turn_control::authorized_submitter_for_player(s, P0),
        P1
    );
    let lands = issued(s);
    assert_eq!(lands.len(), 2);
    for actor in [P0, P1] {
        assert!(analyze_land_plays(s, actor, &lands, LIMITS, Deadline::none()).is_none());
    }
}

fn play_to_priority(r: &mut GameRunner, id: ObjectId) {
    play(r, id);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().stack.is_empty());
    assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
}

#[test]
fn animated_land_changes_types_and_can_gain_haste() {
    use engine::types::{card_type::CoreType, keywords::Keyword};
    for (board, name, haste) in [
        (&["Kormus Bell", "Mass Hysteria"][..], "Swamp", true),
        (&["Living Lands", "Island", "Island"], "Forest", false),
    ] {
        let (mut r, ids) = position(board, &[name, "Dimir Guildgate"]);
        let facts = analyze(r.state());
        assert_eq!(facts.work.entry_simulations, 2);
        assert_eq!(
            fact(&facts, ids[1]).side_effects,
            LandSideEffects::default()
        );
        let creature = |s: &GameState| {
            s.objects[&ids[0]]
                .card_types
                .core_types
                .contains(&CoreType::Creature)
        };
        assert!(!creature(r.state()));
        play_to_priority(&mut r, ids[0]);
        // CR 613.1d + CR 613.1f: animation precedes granting haste to creatures.
        assert!(creature(r.state()));
        assert_eq!(
            r.state().objects[&ids[0]]
                .keywords
                .contains(&Keyword::Haste),
            haste
        );
        assert_eq!(facts.lands.iter().flatten().count(), 1);
    }
}

#[test]
fn speed_is_a_player_change_beyond_the_hand_and_land_count() {
    for (name, speed) in [("Mountain", None), ("Amonkhet Raceway", Some(1))] {
        let (mut r, ids) = position(
            &["Mountain", "Mountain", "Grizzly Bears"],
            &[name, "Dimir Guildgate"],
        );
        let facts = analyze(r.state());
        let mut expected = r.state().players.clone();
        assert_eq!(expected[0].speed, None);
        play_to_priority(&mut r, ids[0]);
        // CR 305.1 + CR 305.2a: account for exactly the hand play.
        assert_eq!(expected[0].hand.remove(0), ids[0]);
        expected[0].lands_played_this_turn += 1;
        // CR 702.179a: the Raceway also starts its controller's speed.
        expected[0].speed = speed;
        assert_eq!(r.state().players, expected);
        assert_eq!(
            fact(&facts, ids[0]).side_effects,
            LandSideEffects {
                changed_players: usize::from(speed.is_some()),
                ..Default::default()
            }
        );
        assert_eq!(
            fact(&facts, ids[1]).side_effects,
            LandSideEffects::default()
        );
    }
}

#[test]
fn mountain_switches_off_the_static_attack_restriction() {
    use engine::game::functioning_abilities::active_static_definitions_indexed;
    let mut board = vec!["Island"; 6];
    board.push("Glacial Crasher");
    let (r, ids) = position(&board, &["Mountain", "Dimir Guildgate"]);
    let crasher = r.state().battlefield[6];
    let applying = |s: &GameState| {
        active_static_definitions_indexed(s, &s.objects[&crasher], None)
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    let facts = analyze(r.state());
    // CR 508.1c: the attack restriction applies only without a Mountain.
    assert_eq!(applying(r.state()), [0]);
    for id in ids.iter().copied() {
        let mut fork = GameRunner::from_state(r.state().clone());
        play_to_priority(&mut fork, id);
        assert_eq!(fork.state().objects[&crasher], r.state().objects[&crasher]);
        assert_eq!(
            applying(fork.state()),
            if id == ids[0] { vec![] } else { vec![0] }
        );
        assert_eq!(
            fact(&facts, id).side_effects,
            LandSideEffects {
                changed_statics: usize::from(id == ids[0]),
                ..Default::default()
            }
        );
    }
}
