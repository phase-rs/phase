use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::ai_support::{
    analyze_land_plays, analyze_land_plays_with_work, candidate_actions, CandidateAction,
    LandAnalysis, LandAnalysisLimits, LandAnalysisWork, LandMana, LandPlayFacts, PaidLand,
};
use engine::game::mana_sources::{activatable_mana_actions_for_player, produced_mana_for_action};
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{mana_action_source_scans, reset_mana_action_source_scans};
use engine::game::scenario::GameRunner;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::ChosenAttribute;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{ManaChoice, PayCostKind, ReplacementChoiceKind, WaitingFor};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::{
    game_state::GameState, identifiers::ObjectId, player::PlayerId, zones::EtbTapState,
};
use engine::util::Deadline;

use engine::types::zones::Zone;

#[test]
fn entry_candidates_and_real_play() {
    for (name, board, opponent, witness, seats, tapped) in [
        ("Clifftop Retreat", vec![], Some("Mountain"), None, 4, true),
        (
            "Clifftop Retreat",
            vec!["Radiant Summit"],
            None,
            None,
            4,
            false,
        ),
        ("Castle Vantress", vec!["Island"], None, None, 4, false),
        ("Castle Vantress", vec![], None, None, 4, true),
        ("Seachrome Coast", vec!["Forest"; 2], None, None, 4, false),
        ("Razorverge Thicket", vec!["Forest"; 3], None, None, 4, true),
        (
            "Prairie Stream",
            vec!["Island", "Radiant Summit"],
            None,
            None,
            4,
            true,
        ),
        (
            "Prairie Stream",
            vec!["Island", "Forest"],
            None,
            None,
            4,
            false,
        ),
        ("Sea of Clouds", vec![], None, None, 2, true),
        ("Spire Garden", vec![], None, None, 3, false),
        ("Undergrowth Stadium", vec![], None, None, 4, false),
        ("Thriving Bluff", vec![], None, None, 4, true),
        ("Thriving Grove", vec![], None, None, 4, true),
        ("Thran Portal", vec!["Island"; 2], None, None, 4, false),
        ("Thran Portal", vec!["Island"; 3], None, None, 4, true),
        ("Forest", vec![], Some("Root Maze"), None, 4, true),
        ("Blood Crypt", vec![], None, None, 4, true),
        (
            "Foreboding Ruins",
            vec![],
            None,
            Some("Blood Crypt"),
            4,
            false,
        ),
        ("Port Town", vec![], None, Some("Prairie Stream"), 4, false),
        ("Port Town", vec![], None, Some("Prairie Stream"), 4, true),
        ("Port Town", vec![], None, Some("Blood Crypt"), 4, true),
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
                assert_no_comparisons(&facts);
                assert_eq!(
                    facts.work,
                    LandAnalysisWork {
                        entry_simulations: 1,
                        ..Default::default()
                    }
                );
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
            // Entry requires either an ordering decision or an untapped named choice.
            let facts = analyze(&root);
            assert!(matches!(facts.lands.as_slice(), [None]));
            assert_eq!(facts.work.entry_simulations, 1);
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
    analyze_land_plays(s, P0, &candidate_actions(s), LIMITS, Deadline::none()).unwrap()
}
fn assert_no_comparisons(a: &LandAnalysis) {
    assert!(a.mana.is_empty() && a.paid.is_empty() && a.outside_sources.is_empty());
}
fn comparison_work(a: &LandAnalysis) -> [u32; 5] {
    let w = a.work;
    [
        w.source_queries,
        w.payment_queries,
        w.mana_scans,
        w.output_reads,
        w.tap_simulations,
    ]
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
fn unforecastable_copy_does_not_block_other_outlooks() {
    for available in [true, false] {
        let (basic, _) = copy_land_analysis(available);
        assert_eq!(
            basic.tapped_left_behind,
            Some(0),
            "graveyard land: {available}"
        );
    }
}

#[test]
fn modal_face_first_drop_is_unsupported() {
    let (mut r, ids) = position(&[], &["Branchloft Pathway"]);
    let analysis = analyze(r.state());
    assert!(matches!(analysis.lands.as_slice(), [None]));
    assert_eq!(analysis.work.entry_simulations, 1);
    assert_eq!(analysis.work.continuation_submissions, 0);
    play(&mut r, ids[0]);
    // CR 712.9: the player chooses a land face before it enters.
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
fn entrant_facts() {
    use ManaType::{Black as B, Blue as U, Colorless as C, Green as G, Red as R, White as W};

    const H: &str = "Hydroelectric Specimen";
    const F: &str = "Fell the Profane";
    const T: &str = "Stump Stomp";
    const DUAL: &str = "Morphic Pool";

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Setup {
        Basic,
        Plain,
        Funded,
        Haste,
        Coffers,
        Urborg,
        TapTrigger(&'static str, Option<&'static str>),
        ManaTrigger(&'static str, i32),
        ManaReplacement(&'static str, PlayerId),
        Ultima,
        Snowfall,
        GremlinUntapped,
        GremlinTapped,
        Throne,
        Sun(ManaColor),
        Tide,
        Encampment,
        Grotto,
        Commander,
        Outside(usize),
    }
    use Setup::*;

    fn casts(state: &GameState) -> Vec<ObjectId> {
        candidate_actions(state)
            .into_iter()
            .filter_map(|c| match c.action {
                GameAction::CastSpell { object_id, .. } => Some(object_id),
                _ => None,
            })
            .collect()
    }

    fn sorted(mut bundles: Vec<Vec<ManaType>>) -> Vec<Vec<ManaType>> {
        bundles.sort();
        bundles
    }

    fn check_entry(state: &GameState, id: ObjectId, name: &str, tapped: bool, life: i32) {
        // CR 712.12 + CR 117.3c: the elected face enters and the actor regains priority.
        let obj = &state.objects[&id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.controller, P0);
        assert_eq!(obj.name, name);
        assert_eq!(obj.tapped, tapped);
        assert_eq!(state.players[0].life, life);
        assert!(state.stack.is_empty());
        assert_eq!(state.priority_player, P0);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
    }

    let db = shared_card_db().unwrap();
    let mut failures = Vec::new();
    // Each inner vector is one action. A missing ALL can still have readable siblings.
    let blue = vec![vec![U]];
    let double_blue = vec![vec![U, U]];
    let dual = vec![vec![U], vec![B]];
    let colorless = vec![vec![C]];
    let filter = vec![vec![C], vec![U, U], vec![U, R], vec![R, R]];
    let pain = vec![vec![C], vec![U], vec![R]];
    let rainbow = vec![vec![W], vec![U], vec![B], vec![R], vec![G]];
    let black = vec![vec![B]];
    let green = vec![vec![G]];
    let empty = vec![];
    let cc = vec![vec![C, C]];
    let uc = vec![vec![U, C]];
    let gc = vec![vec![G, C]];
    let gg = vec![vec![G, G]];
    let ggg = vec![vec![G, G, G]];
    let uuu = vec![vec![U, U, U]];
    let red = vec![vec![R]];
    let rr = vec![vec![R, R]];
    let xc = vec![vec![W, C], vec![U, C], vec![B, C], vec![R, C], vec![G, C]];
    let any = [colorless.clone(), rainbow.clone()].concat();
    let grotto = [cc.clone(), xc.clone()].concat();
    let grotto_pool = [cc.clone(), rainbow.clone()].concat();
    type Rows = Vec<Vec<ManaType>>;
    #[derive(Clone, Copy)]
    enum TapEffect {
        Damage,
        Wind,
    }
    #[derive(Clone, Copy)]
    struct Face<'a> {
        effect: Option<TapEffect>,
        raw: &'a Rows,
        all: Option<&'a Rows>,
        free: &'a Rows,
        real: &'a Rows,
    }
    fn known<'a>(raw: &'a Rows, real: &'a Rows, free: &'a Rows) -> Face<'a> {
        Face {
            effect: None,
            raw,
            all: Some(real),
            free,
            real,
        }
    }
    fn unknown<'a>(raw: &'a Rows, real: &'a Rows, free: &'a Rows) -> Face<'a> {
        Face {
            effect: None,
            raw,
            all: None,
            free,
            real,
        }
    }
    fn clean(rows: &Rows) -> Face<'_> {
        known(rows, rows, rows)
    }
    let lab = clean(&blue);
    let ultima_lab = known(&uc, &blue, &blue);
    let blocked = known(&blue, &blue, &empty);
    let decree = TapTrigger("Royal Decree", None);
    let decree_flare = TapTrigger("Royal Decree", Some("Mana Flare"));
    let winds = TapTrigger("Freyalise's Winds", None);
    let hit = Face {
        effect: Some(TapEffect::Damage),
        ..known(&red, &red, &empty)
    };
    let double_hit = Face {
        effect: Some(TapEffect::Damage),
        ..known(&rr, &rr, &empty)
    };
    let wind = Face {
        effect: Some(TapEffect::Wind),
        ..blocked
    };
    let flare = clean(&double_blue);
    let damage = known(&double_blue, &double_blue, &empty);
    let reflection = unknown(&blue, &double_blue, &empty);
    let contamination = unknown(&blue, &black, &empty);
    let no_tap = clean(&empty);
    let snow = unknown(&double_blue, &double_blue, &empty);
    let sun_blue = known(&blue, &double_blue, &double_blue);
    let sun_green = known(&green, &gg, &gg);
    let ziggurat = known(&xc, &rainbow, &empty);
    let encampment = unknown(&any, &any, &colorless);
    let shimmering = unknown(&grotto, &grotto_pool, &cc);
    let reef = known(&pain, &pain, &colorless);
    let funded = unknown(&filter, &filter, &colorless);
    let restricted = known(&rainbow, &rainbow, &empty);
    let coffers = unknown(&black, &black, &empty);
    let pools = unknown(&colorless, &colorless, &colorless);
    // CR 106.12a + CR 106.12b: check the produced type and replacements on both faces.
    for (name, setup, ordinary_face, back_face, reads) in [
        ("Island", Basic, lab, lab, 2),
        ("Island", ManaTrigger("Overabundance", 1), damage, damage, 2),
        ("Island", ManaTrigger("Mana Flare", 0), flare, flare, 2),
        ("Mountain", decree, hit, lab, 2),
        ("Forest", decree, clean(&green), lab, 2),
        ("Mountain", decree_flare, double_hit, flare, 2),
        ("Island", winds, wind, wind, 2),
        (
            "Island",
            ManaReplacement("Mana Reflection", P0),
            reflection,
            reflection,
            2,
        ),
        (
            "Island",
            ManaReplacement("Contamination", P1),
            contamination,
            contamination,
            2,
        ),
        ("Wastes", Ultima, clean(&cc), ultima_lab, 2),
        ("Forest", Ultima, known(&gc, &green, &green), ultima_lab, 2),
        ("Island", Snowfall, snow, blocked, 2),
        // CR 603.4 + CR 603.2d: check the condition before counting extra occurrences.
        (
            "Forest",
            GremlinUntapped,
            known(&gg, &green, &empty),
            known(&double_blue, &blue, &empty),
            2,
        ),
        ("Forest", GremlinTapped, known(&gg, &gg, &empty), damage, 2),
        (
            "Forest",
            Throne,
            known(&gg, &ggg, &empty),
            known(&double_blue, &uuu, &empty),
            2,
        ),
        ("Forest", Sun(ManaColor::Green), sun_green, lab, 2),
        ("Forest", Sun(ManaColor::Blue), clean(&green), sun_blue, 2),
        ("Mountain", Tide, known(&red, &rr, &rr), lab, 2),
        ("Forest", Tide, clean(&green), lab, 2),
        ("Ancient Ziggurat", Ultima, ziggurat, ultima_lab, 6),
        ("Survivors' Encampment", Encampment, encampment, lab, 7),
        ("Shimmering Grotto", Grotto, shimmering, ultima_lab, 7),
        (DUAL, Plain, clean(&dual), lab, 3),
        ("Shivan Reef", Plain, reef, lab, 4),
        ("Cascade Bluffs", Plain, clean(&colorless), lab, 2),
        ("Cascade Bluffs", Funded, funded, lab, 5),
        // CR 302.6 + CR 702.10c: only haste permits the new creature to tap.
        ("Dryad Arbor", Plain, no_tap, lab, 1),
        ("Dryad Arbor", Haste, clean(&green), lab, 2),
        ("Ancient Ziggurat", Plain, restricted, lab, 6),
        ("Cabal Coffers", Coffers, coffers, clean(&black), 2),
        ("Calciform Pools", Funded, pools, lab, 3),
        // CR 305.6 + CR 305.7: both lands gain the Swamp ability and keep blue.
        ("Island", Urborg, clean(&dual), clean(&dual), 4),
        ("Island", Commander, lab, no_tap, 1),
        ("Dryad Arbor", Outside(5), no_tap, no_tap, 0),
        ("Dryad Arbor", Outside(4), no_tap, no_tap, 0),
    ] {
        for reverse in [false, true] {
            let label = format!("{name} {setup:?} reverse={reverse}");
            let (front, back) = match setup {
                Commander | Outside(_) => (T, "Burnwillow Clearing"),
                Coffers => (F, "Fell Mire"),
                Urborg | TapTrigger(..) | ManaTrigger(..) | ManaReplacement(..) | Basic | Plain
                | Funded | Haste | Ultima | Snowfall | GremlinUntapped | GremlinTapped | Throne
                | Sun(_) | Tide | Encampment | Grotto => (H, "Hydroelectric Laboratory"),
            };
            let seats = if name == DUAL || setup == Commander {
                4
            } else {
                2
            };
            let mut s = if setup == Commander {
                GameScenario::new_with_format(
                    engine::types::format::FormatConfig::commander(),
                    seats,
                    42,
                )
            } else {
                GameScenario::new_n_player(seats, 42)
            };
            s.at_phase(Phase::PreCombatMain);
            for p in (0..seats).map(PlayerId) {
                s.with_life(p, 40);
                for _ in 0..3 {
                    s.add_real_card(p, "Wastes", Zone::Library, db);
                }
            }
            let mut taps = Vec::new();
            let mut commander = None;
            let mut outside = Vec::new();
            let mut cast = None;
            let mut helper = None;
            let mut damage = 0;
            let fund = |color, n| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); n];
            match setup {
                Basic | Plain => {}
                Ultima | Grotto => {
                    s.add_real_card(P0, "Ultima, Origin of Oblivion", Zone::Battlefield, db);
                    if setup == Grotto {
                        helper = Some(s.add_real_card(P0, "Sol Ring", Zone::Battlefield, db));
                    } else if name == "Forest" {
                        s.with_mana_pool(P0, fund(W, 1));
                    }
                }
                Snowfall => {
                    helper = Some(s.add_real_card(P0, "Snowfall", Zone::Battlefield, db));
                }
                Encampment => {
                    helper = Some(s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db));
                }
                GremlinUntapped | GremlinTapped | Throne => {
                    let gremlin = s.add_real_card(P0, "Barbflare Gremlin", Zone::Battlefield, db);
                    if setup != GremlinUntapped {
                        helper = Some(gremlin);
                        damage = 1;
                    }
                    if setup == Throne {
                        damage = 2;
                        s.with_mana_pool(P0, fund(C, 4));
                        cast = Some((
                            s.add_real_card(P0, "Roaming Throne", Zone::Hand, db),
                            Some((
                                "Gremlin".to_owned(),
                                ChosenAttribute::CreatureType("Gremlin".into()),
                            )),
                        ));
                    }
                }
                Sun(color) => {
                    s.with_mana_pool(P0, fund(C, 6));
                    cast = Some((
                        s.add_real_card(P0, "Caged Sun", Zone::Hand, db),
                        Some((format!("{color:?}"), ChosenAttribute::Color(color))),
                    ));
                }
                Tide => {
                    s.with_mana_pool(P0, fund(R, 1));
                    cast = Some((s.add_real_card(P0, "Molten Tide", Zone::Hand, db), None));
                }
                Funded | Coffers => {
                    if setup == Coffers {
                        taps.push((s.add_real_card(P0, "Swamp", Zone::Battlefield, db), B));
                    }
                    taps.push((s.add_real_card(P0, "Island", Zone::Battlefield, db), U));
                }
                Haste => {
                    s.add_real_card(P0, "Fervor", Zone::Battlefield, db);
                }
                Urborg => {
                    s.add_real_card(P1, "Urborg, Tomb of Yawgmoth", Zone::Battlefield, db);
                }
                TapTrigger(card, companion) => {
                    helper = Some(s.add_real_card(P1, card, Zone::Battlefield, db));
                    if let Some(other) = companion {
                        s.add_real_card(P1, other, Zone::Battlefield, db);
                    }
                }
                ManaTrigger(card, loss) => {
                    damage = loss;
                    s.add_real_card(P1, card, Zone::Battlefield, db);
                }
                ManaReplacement(card, controller) => {
                    s.add_real_card(controller, card, Zone::Battlefield, db);
                }
                Commander => {
                    // CR 106.7 + CR 903.8: Pool can copy tapped Clearing's green for Animar.
                    for card in ["Island", "Mountain", "Reflecting Pool"] {
                        s.add_real_card(P0, card, Zone::Battlefield, db);
                    }
                    let id = s.add_real_card(P0, "Animar, Soul of Elements", Zone::Command, db);
                    s.with_commander(id);
                    commander = Some(id);
                }
                Outside(n) => {
                    // CR 702.138a + CR 101.2: Ward bars escape after Arbor, and
                    // four other cards cannot pay the cost even after Clearing.
                    s.add_real_card(P1, "Ward of Bones", Zone::Battlefield, db);
                    let id = s.add_real_card(P0, "Lunar Hatchling", Zone::Graveyard, db);
                    for _ in 0..n {
                        s.add_real_card(P0, "Wastes", Zone::Graveyard, db);
                    }
                    if n == 5 {
                        outside.push(id);
                    }
                    s.with_mana_pool(
                        P0,
                        [C, C, C, C, G, U]
                            .map(|m| ManaUnit::new(m, ObjectId(0), false, vec![]))
                            .into(),
                    );
                }
            }
            let mut hand = vec![name, front];
            if setup == Basic {
                hand.push("Preordain");
            }
            if reverse {
                hand.reverse();
            }
            let mut ids = hand
                .iter()
                .map(|card| s.add_real_card(P0, card, Zone::Hand, db))
                .collect::<Vec<_>>();
            if reverse {
                ids.reverse();
            }
            let (real, spell) = (ids[0], ids[1]);
            let preordain = &ids[2..];
            let mut r = s.build();
            if matches!(setup, GremlinTapped | Throne) {
                r.state_mut()
                    .objects
                    .get_mut(&helper.unwrap())
                    .unwrap()
                    .tapped = true;
            }
            if setup == Throne {
                r.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
            }
            if let Some((source, choice)) = cast {
                r.cast(source).resolve();
                if let Some((choice, attribute)) = choice {
                    // CR 614.12: bind the as-enters choice to this permanent.
                    assert!(
                        matches!(&r.state().waiting_for, WaitingFor::NamedChoice { player: P0, options, .. } if options.contains(&choice)),
                        "{label} {:?}",
                        r.state().waiting_for
                    );
                    r.act(GameAction::ChooseOption { choice }).unwrap();
                    r.advance_until_stack_empty();
                    assert_eq!(r.state().objects[&source].chosen_attributes, [attribute]);
                } else {
                    // CR 603.7: Tide registers a delayed trigger before the land enters.
                    assert_eq!(r.state().delayed_triggers.len(), 1);
                }
                assert!(r.state().stack.is_empty());
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));
            }
            for (id, color) in taps {
                let tap = activatable_mana_actions_for_player(r.state(), P0)
                    .into_iter()
                    .find(|action| action.source_object() == Some(id))
                    .unwrap();
                let units = produced_mana_for_action(r.state(), &tap).unwrap();
                assert_eq!(
                    units.iter().map(|u| u.mana_type).collect::<Vec<_>>(),
                    [color]
                );
                r.act(tap).unwrap();
                assert!(r.state().objects[&id].tapped);
            }
            let root = r.state();
            assert!(casts(root).is_empty(), "{label}");
            let plays = issued(root);
            assert_eq!(plays.len(), 2);
            let mut a = analyze(root);
            assert_eq!(a.lands.len(), 2);
            assert_eq!(a.mana.len(), 2);
            let pays = front != T;
            let mut expected_paid = Vec::new();
            for id in [real, spell] {
                let slot = plays
                    .iter()
                    .position(|c| c.action.source_object() == Some(id))
                    .unwrap();
                let mut replay = GameRunner::from_state(root.clone());
                play(&mut replay, id);
                let payment = id == spell && pays;
                if payment {
                    // CR 614.12 + CR 119.4: compare both branches of the same life payment.
                    assert!(matches!(&replay.state().waiting_for,
                        WaitingFor::ReplacementChoice { player: P0, kind: ReplacementChoiceKind::OptionalBranch,
                            candidate_count: 2, candidates, .. }
                        if candidates.len() == 2 && candidates.iter().all(|c| c.source_id == id)));
                    if setup == Basic {
                        let mut decline = GameRunner::from_state(replay.state().clone());
                        decline
                            .act(GameAction::ChooseReplacement { index: 1 })
                            .unwrap();
                        check_entry(decline.state(), id, back, true, 40);
                    }
                    replay
                        .act(GameAction::ChooseReplacement { index: 0 })
                        .unwrap();
                }
                let next = replay.state();
                let tapped = id == spell && !pays;
                let face = if id == spell { back } else { name };
                check_entry(next, id, face, tapped, if payment { 37 } else { 40 });
                let mut enabled = preordain.to_vec();
                let mut offers = enabled.clone();
                if id == spell {
                    enabled.extend(commander);
                    offers.extend(commander);
                    offers.extend(&outside);
                }
                assert_eq!(casts(next), offers, "{label} {face}");

                let expected_face = if id == spell {
                    back_face
                } else {
                    ordinary_face
                };
                let mut readable = Vec::new();
                let mut settled = Vec::new();
                let mut unreadable = 0;
                for action in activatable_mana_actions_for_player(next, P0)
                    .into_iter()
                    .filter(|action| action.source_object() == Some(id))
                {
                    let Some(units) = produced_mana_for_action(next, &action) else {
                        assert!(matches!(action, GameAction::ActivateAbility { .. }));
                        unreadable += 1;
                        continue;
                    };
                    assert!(matches!(action, GameAction::TapLandForMana { .. }));
                    // CR 106.6: only Ziggurat's own unit has a spending restriction.
                    assert_eq!(
                        units.iter().filter(|u| !u.restrictions.is_empty()).count(),
                        usize::from(face == "Ancient Ziggurat")
                    );
                    let colored = units[0].mana_type != C;
                    readable.push(units.iter().map(|u| u.mana_type).collect());
                    let mut tap = GameRunner::from_state(next.clone());
                    tap.act(action).unwrap();
                    if setup == Snowfall && id == real {
                        // CR 603.5 + CR 605.4a: both answers finish the optional bonus.
                        assert!(
                            matches!(tap.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if Some(source_id) == helper)
                        );
                        let mut decline = GameRunner::from_state(tap.state().clone());
                        decline
                            .act(GameAction::DecideOptionalEffect { accept: false })
                            .unwrap();
                        check_entry(decline.state(), id, face, true, 40);
                        assert_eq!(
                            decline.state().players[0]
                                .mana_pool
                                .units()
                                .map(|u| u.color)
                                .collect::<Vec<_>>(),
                            [U]
                        );
                        tap.act(GameAction::DecideOptionalEffect { accept: true })
                            .unwrap();
                    }
                    // CR 602.1a: the colored activation also taps the chosen creature.
                    if setup == Encampment && id == real && colored {
                        let elves = helper.unwrap();
                        assert!(
                            matches!(&tap.state().waiting_for, WaitingFor::PayCost { player: P0, kind: PayCostKind::TapCreatures { .. }, choices, .. } if choices.contains(&elves))
                        );
                        tap.act(GameAction::SelectCards { cards: vec![elves] })
                            .unwrap();
                        assert!(tap.state().objects[&elves].tapped);
                    }
                    // CR 120.3a: each point of damage costs one life.
                    let mut loss = damage + i32::from(face == "Shivan Reef" && colored);
                    if let Some(effect) = expected_face.effect {
                        // CR 605.3b + CR 605.4a: mana arrives before the ordinary trigger resolves.
                        let state = tap.state();
                        let mana: Vec<_> = state.players[0]
                            .mana_pool
                            .units()
                            .map(|u| u.color)
                            .collect();
                        assert_eq!(&[mana], expected_face.real.as_slice(), "{label} {face}");
                        // CR 603.3 + CR 603.3a: the watcher's controller puts its trigger on the stack.
                        assert_eq!(state.stack.len(), 1);
                        assert_eq!(state.stack[0].source_id, helper.unwrap());
                        assert_eq!(state.stack[0].controller, P1);
                        assert_eq!(state.players[0].life, next.players[0].life);
                        tap.advance_until_stack_empty();
                        assert_eq!(tap.state().players[1].life, next.players[1].life);
                        match effect {
                            TapEffect::Damage => loss += 1,
                            TapEffect::Wind => {
                                // CR 122.1: the wind counter marks the permanent that tapped.
                                let wind = CounterType::Generic("wind".into());
                                assert_eq!(
                                    tap.state().objects[&id]
                                        .counters(Reader::Outside)
                                        .get(&wind),
                                    Some(&1)
                                );
                            }
                        }
                    }
                    check_entry(tap.state(), id, face, true, next.players[0].life - loss);
                    let pool = &tap.state().players[0].mana_pool;
                    let mut added = pool
                        .units()
                        .filter(|u| !next.players[0].mana_pool.contains_pip(u.pip_id))
                        .collect::<Vec<_>>();
                    if setup == Grotto && id == real && colored {
                        // CR 601.2g + CR 602.2b: Sol Ring funds the cost and leaves one C.
                        let ring = helper.unwrap();
                        assert!(tap.state().objects[&ring].tapped);
                        let index = added.iter().position(|u| u.source_id == ring).unwrap();
                        assert_eq!(added.remove(index).color, C);
                    }
                    if face == "Ancient Ziggurat" {
                        assert!(added.iter().all(|u| !u.restrictions.is_empty()));
                    }
                    settled.push(added.iter().map(|u| u.color).collect());
                }
                assert_eq!(
                    unreadable,
                    usize::from(face == "Calciform Pools"),
                    "{label}"
                );
                assert_eq!(
                    sorted(readable),
                    sorted(expected_face.raw.clone()),
                    "{label} {face}"
                );
                assert_eq!(
                    sorted(settled),
                    sorted(expected_face.real.clone()),
                    "{label} {face}"
                );
                let expected = LandMana {
                    all: expected_face.all.cloned().map(sorted),
                    free: sorted(expected_face.free.clone()),
                };
                let entry = if tapped {
                    EtbTapState::Tapped
                } else {
                    EtbTapState::Untapped
                };
                if payment {
                    assert!(a.lands[slot].is_none() && a.mana[slot].is_none());
                    expected_paid.push(PaidLand {
                        land: id,
                        amount: 3,
                        entry,
                        enabled_now: Some(enabled),
                        mana: Some(expected),
                    });
                } else {
                    let ordinary = a.lands[slot].as_ref().unwrap();
                    assert_eq!((ordinary.land, ordinary.entry), (id, entry));
                    if ordinary.enabled_now.as_ref() != Some(&enabled) {
                        failures.push(format!(
                            "{label} {face} enabled {:?}, expected {enabled:?}",
                            ordinary.enabled_now
                        ));
                    }
                    let mana = a.mana[slot].as_mut().unwrap();
                    if let Some(rows) = &mut mana.all {
                        rows.sort();
                    }
                    mana.free.sort();
                    if *mana != expected {
                        failures.push(format!("{label} {face} {mana:?}, expected {expected:?}"));
                    }
                }
            }
            for mana in a.paid.iter_mut().filter_map(|p| p.mana.as_mut()) {
                if let Some(rows) = &mut mana.all {
                    rows.sort();
                }
                mana.free.sort();
            }
            if a.paid != expected_paid {
                failures.push(format!(
                    "{label} paid {:?}, expected {expected_paid:?}",
                    a.paid
                ));
            }
            if a.outside_sources != [(spell, outside.clone())] {
                failures.push(format!(
                    "{label} outside {:?}, expected {spell:?} {outside:?}",
                    a.outside_sources
                ));
            }
            let w = a.work;
            let work = [
                w.entry_simulations,
                w.continuation_submissions,
                w.cast_probes,
                w.cast_checks,
                w.outlook_queries,
                w.source_queries,
                w.payment_queries,
                w.mana_scans,
                w.output_reads,
                w.tap_simulations,
            ];
            let expected = match setup {
                Basic => [2, 1, 2, 6, 1, 1, 1, 2, 2, 2],
                Commander => [2, 0, 2, 6, 2, 1, 0, 2, 1, 1],
                Outside(_) => [2, 0, 2, 4, 2, 1, 0, 2, 0, 0],
                Coffers => [2, 1, 2, 4, 1, 1, 1, 2, reads, 1],
                ManaReplacement(..) => [2, 1, 2, 4, 1, 1, 1, 2, 0, 0],
                Plain | Haste | Urborg | TapTrigger(..) | ManaTrigger(..) | Ultima | Snowfall
                | GremlinUntapped | GremlinTapped | Throne | Sun(_) | Tide => {
                    [2, 1, 2, 4, 1, 1, 1, 2, reads, reads]
                }
                Funded | Encampment | Grotto => [2, 1, 2, 4, 1, 1, 1, 2, reads, 2],
            };
            if work != expected {
                failures.push(format!("{label} work {work:?}, expected {expected:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn measured_entrant_scans(board: &[&str]) -> (LandAnalysis, u64) {
    let (r, _) = position(board, &["Island", "Fell the Profane"]);
    let candidates = candidate_actions(r.state());
    reset_mana_action_source_scans();
    let a = analyze_land_plays(r.state(), P0, &candidates, LIMITS, Deadline::none()).unwrap();
    (a, mana_action_source_scans())
}

#[test]
fn entrant_scans_exclude_unrelated_sources() {
    let (baseline, scans) = measured_entrant_scans(&[]);
    let (busy, busy_scans) = measured_entrant_scans(&[
        "Island",
        "Mountain",
        "Cascade Bluffs",
        "Sol Ring",
        "Llanowar Elves",
    ]);
    assert_eq!(baseline.mana, busy.mana);
    assert_eq!(baseline.paid[0].mana, busy.paid[0].mana);
    for a in [&baseline, &busy] {
        assert_eq!(a.work.mana_scans, 2);
        assert!(a
            .lands
            .iter()
            .flatten()
            .all(|f| f.enabled_now == Some(vec![])));
        assert_eq!(a.paid[0].enabled_now, Some(vec![]));
    }
    assert_eq!((scans, busy_scans), (2, 2));
}

#[test]
fn entrant_replacement_skips_enumeration() {
    let (control, scans) = measured_entrant_scans(&[]);
    let (veto, veto_scans) = measured_entrant_scans(&["Mana Reflection"]);
    assert_eq!((scans, control.work.output_reads), (2, 2));
    assert_eq!(veto.work.mana_scans, 2);
    let facts: Vec<_> = veto
        .mana
        .iter()
        .flatten()
        .chain(veto.paid.iter().filter_map(|p| p.mana.as_ref()))
        .collect();
    assert_eq!(facts.len(), 2);
    assert!(facts.iter().all(|m| m.all.is_none() && m.free.is_empty()));
    assert_eq!(
        (
            veto_scans,
            veto.work.output_reads,
            veto.work.tap_simulations
        ),
        (0, 0, 0)
    );
}

#[test]
fn thriving_bluff_castability_requires_agreement_across_entry_colors() {
    let db = shared_card_db().unwrap();
    for board in ["Reflecting Pool", "Island"] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s.add_real_card(P0, board, Zone::Battlefield, db);
        let bluff = s.add_real_card(P0, "Thriving Bluff", Zone::Hand, db);
        let island = s.add_real_card(P0, "Island", Zone::Hand, db);
        let ponder = s.add_real_card(P0, "Ponder", Zone::Hand, db);
        let root = s.build();
        for color in ["White", "Blue", "Black", "Green"] {
            let mut r = GameRunner::from_state(root.state().clone());
            play(&mut r, bluff);
            // CR 614.12a: choose the color before the Bluff enters.
            let WaitingFor::NamedChoice {
                player: P0,
                options,
                ..
            } = &r.state().waiting_for
            else {
                panic!("expected the Bluff's color choice");
            };
            assert_eq!(options.len(), 4);
            assert!(options.iter().any(|option| option == color));
            r.act(GameAction::ChooseOption {
                choice: color.into(),
            })
            .unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            assert!(r.state().stack.is_empty());
            let entrant = &r.state().objects[&bluff];
            assert_eq!(entrant.zone, Zone::Battlefield);
            assert_eq!(entrant.controller, P0);
            // CR 110.5b + CR 106.7: the Bluff enters tapped, but the Pool
            // can produce its chosen color regardless of the tap cost.
            assert!(entrant.tapped);
            assert!(!r.state().objects[&source].tapped);
            let offered = candidate_actions(r.state()).iter().any(
                |c| matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == ponder)
            );
            assert_eq!(
                offered,
                board == "Island" || color == "Blue",
                "{board}, {color}"
            );
        }
        let a = analyze(root.state());
        assert_eq!(fact(&a, bluff).entry, EtbTapState::Tapped);
        assert_eq!(fact(&a, island).enabled_now, Some(vec![ponder]));
        assert_eq!(
            fact(&a, bluff).enabled_now,
            (board == "Island").then_some(vec![ponder]),
            "{board}"
        );
        assert_eq!(a.work.entry_simulations, 2);
        assert_eq!(a.work.continuation_submissions, 4);
        // One probe for the Island. The Bluff's stop once two colors disagree.
        let probes = if board == "Island" { 5 } else { 3 };
        assert_eq!(a.work.cast_probes, probes);
        assert_eq!(a.work.cast_checks, probes * 3);
    }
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
        assert_eq!(
            analysis.work.continuation_submissions,
            if tapped { 4 } else { 1 }
        );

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
        ("Lair of the Hydra", vec![]),
        ("Lair of the Hydra", vec!["Forest"; 2]),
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
    for name in ["Blood Crypt", "Branchloft Pathway", "Unclaimed Territory"] {
        let (r, ids) = position(&[], &["Swamp", name, "Dimir Guildgate"]);
        let a = analyze(r.state());
        assert_eq!(a.lands.iter().flatten().count(), 2, "{name}");
        assert_eq!(fact(&a, ids[0]).tapped_left_behind, Some(1), "{name}");
        assert_eq!(fact(&a, ids[2]).tapped_left_behind, Some(0), "{name}");
    }
    // These enter as forecast now, but a later entry isn't forecast.
    for name in ["Bala Ged Recovery", "Gemstone Mine"] {
        let (r, ids) = position(&[], &["Swamp", name, "Dimir Guildgate"]);
        let a = analyze(r.state());
        assert_eq!(fact(&a, ids[0]).tapped_left_behind, Some(1), "{name}");
        assert_eq!(fact(&a, ids[1]).tapped_left_behind, None, "{name}");
        assert_eq!(fact(&a, ids[2]).tapped_left_behind, Some(0), "{name}");
        if name == "Bala Ged Recovery" {
            assert_eq!(comparison_work(&a), [1, 0, 3, 1, 1]);
        }
    }
    let (r, ids) = position(&["Root Maze"], &["Swamp", "Forest"]);
    assert_eq!(fact(&analyze(r.state()), ids[0]).tapped_left_behind, None);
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
fn pending_entry_trigger_skips_cast_probe() {
    let (mut r, ids) = position(
        &["Island"],
        &["Temple of Enlightenment", "Island", "Ponder"],
    );
    let a = analyze(r.state());
    assert_eq!(a.work.cast_probes, 1);
    assert_eq!(fact(&a, ids[0]).entry, EtbTapState::Tapped);
    assert!(fact(&a, ids[0]).enabled_now.as_ref().unwrap().is_empty());
    assert_eq!(fact(&a, ids[1]).enabled_now, Some(vec![ids[2]]));
    play(&mut r, ids[0]);
    // CR 603.3: the entry trigger goes on the stack before priority.
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, ids[0]);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn cobra_color_choice_leaves_castability_unknown() {
    let (mut r, ids) = position(
        &["Forest", "Forest", "Lotus Cobra"],
        &["Forest", "Simic Guildgate", "Cultivate"],
    );
    let a = analyze(r.state());
    for &land in &ids[..2] {
        assert_eq!(fact(&a, land).enabled_now, None);
    }
    assert_eq!(a.work.cast_probes, 0);
    play(&mut r, ids[1]);
    assert!(r.state().objects[&ids[1]].tapped);
    assert_eq!(r.state().stack.len(), 1);
    // CR 117.4: pass around the table to resolve the landfall trigger.
    for _ in 0..4 {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    r.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(ManaType::Green),
        count: 1,
    })
    .unwrap();
    assert!(r.state().stack.is_empty());
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    // CR 106.4: the added mana is available immediately for Cultivate.
    assert!(candidate_actions(r.state()).iter().any(
        |c| matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == ids[2])
    ));
}

#[test]
fn hidden_mill_target_does_not_change_land_facts() {
    let db = shared_card_db().unwrap();
    let forecast = |board: &str, basic: &str, spell: &str, top: &str, bottom: &str| {
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::PreCombatMain);
        s.add_real_card(P0, board, Zone::Battlefield, db);
        let altar = s.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db);
        let land = s.add_real_card(P0, basic, Zone::Hand, db);
        let gate = s.add_real_card(P0, "Dimir Guildgate", Zone::Hand, db);
        let spell = s.add_real_card(P0, spell, Zone::Hand, db);
        let milled = s.add_real_card(P1, top, Zone::Library, db);
        s.add_real_card(P1, bottom, Zone::Library, db);
        let mut r = s.build();
        assert_eq!(r.state().players[1].library.front(), Some(&milled));
        assert!(r.state().players.iter().all(|p| p.graveyard.is_empty()));
        let a = analyze(r.state());

        play(&mut r, land);
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].source_id, altar);
        for id in [land, gate] {
            assert_eq!(fact(&a, id).enabled_now, None);
        }
        assert_eq!(a.work.cast_probes, 0);
        assert_eq!(a.work.continuation_submissions, 0);
        (a.lands, r, milled, spell)
    };
    let reanimate = |top, bottom, has_target: bool| {
        let (lands, mut r, milled, spell) = forecast("Island", "Swamp", "Reanimate", top, bottom);
        // CR 117.4 + CR 701.17a: both players pass and Altar mills the top card.
        for _ in 0..2 {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert!(r.state().stack.is_empty());
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(r.state().players[1].graveyard.contains(&milled));
        assert_eq!(candidate_actions(r.state()).iter().any(
            |c| matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == spell)
        ), has_target);

        lands
    };
    assert_eq!(
        reanimate("Grizzly Bears", "Forest", true),
        reanimate("Forest", "Grizzly Bears", false)
    );
    let ponder = |top, bottom| forecast("Swamp", "Island", "Ponder", top, bottom).0;
    assert_eq!(
        ponder("Forest", "Progenitus"),
        ponder("Progenitus", "Forest")
    );
}

#[test]
fn automatic_landfall_leaves_castability_unknown_without_continuations() {
    let (r, ids) = position(
        &["Forest", "Forest", "Kazandu Nectarpot"],
        &["Forest", "Simic Guildgate", "Cultivate"],
    );
    let a = analyze(r.state());
    assert_eq!(a.work.continuation_submissions, 0);
    assert_eq!(a.work.cast_probes, 0);
    for land in [ids[0], ids[1]] {
        assert_eq!(fact(&a, land).enabled_now, None);
    }
}

#[test]
fn review_affinity_enabled() {
    let (r, ids) = position(
        &["Forest"; 3],
        &["Mistvault Bridge", "Evolving Wilds", "Frogmite"],
    );
    let a = analyze(r.state());
    // CR 702.41a: the tapped artifact still reduces the cost by one.
    assert_eq!(fact(&a, ids[0]).enabled_now, Some(vec![ids[2]]));
    assert!(fact(&a, ids[1]).enabled_now.as_ref().unwrap().is_empty());
}

#[test]
fn review_filter_work() {
    let (r, ids) = position(
        &["Island", "Cascade Bluffs", "Sunken Ruins"],
        &["Forest", "Mistvault Bridge", "Unnatural Growth"],
    );
    let a = analyze(r.state());
    assert_no_comparisons(&a);
    for id in &ids[..2] {
        assert!(fact(&a, *id).enabled_now.as_ref().unwrap().is_empty());
    }
    assert_eq!(
        a.work,
        LandAnalysisWork {
            entry_simulations: 2,
            cast_probes: 2,
            cast_checks: 6,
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
    let forecast = analyze_land_plays(&control, P0, &before, LIMITS, Deadline::none());
    assert_eq!(forecast.is_some(), n <= 4);
    if n <= 4 {
        let root = analyze(r.state());
        assert!(
            matches!(root.other_root_action, Some(GameAction::CastSpell {object_id, ..}) if object_id == ban)
        );
        if card == "Tangled Florahedron" {
            assert_eq!(comparison_work(&forecast.unwrap()), [1, 0, 4, 3, 3]);
            assert_eq!(comparison_work(&root), [1, 0, 4, 3, 3]);
        }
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

#[test]
fn remaining_land_offer_refuses_the_whole_forecast() {
    let hand = &["Forest", "Forest", "Simic Guildgate", "Cultivate"];
    let (control, _) = position(&["Forest"], hand);
    let analysis = analyze(control.state());
    assert!(analysis.other_root_action.is_none());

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
    assert_eq!(work.entry_simulations, 1);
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
        let analysis = analyze(runner.state());
        assert_eq!(
            fact(&analysis, ruins)
                .enabled_now
                .as_ref()
                .unwrap()
                .contains(&spell),
            target
        );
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
        assert!(fact(&a, ids[0]).enabled_now.as_ref().unwrap().is_empty());
    }
    let (r, ids) = position(
        &["Island", "Island"],
        &["Forest", "Rain-Slicked Copse", "Arcane Signet"],
    );
    let a = analyze(r.state());
    assert!(
        matches!(a.other_root_action, Some(GameAction::CastSpell { object_id, .. }) if object_id == ids[2])
    );
    for id in &ids[..2] {
        assert_eq!(fact(&a, *id).enabled_now, Some(vec![ids[2]]));
    }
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
            Some(own.into_iter().collect::<Vec<_>>())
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
                let analysis = analyze(r.state());
                assert!(analysis.other_root_action.is_some());
                assert_eq!(fact(&analysis, land).enabled_now, Some(vec![hand]));
                assert!(candidate_actions(r.state()).iter().any(
                    |c| matches!(c.action, GameAction::CastSpell {object_id,..} if object_id == library)
                ));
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
    assert_no_comparisons(&a);
    assert_eq!(
        a.work,
        LandAnalysisWork {
            entry_simulations: 4,
            continuation_submissions: 1,
            cast_probes: 2,
            cast_checks: 10,
            outlook_queries: 9,
            ..Default::default()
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
            assert_eq!(facts.lands.iter().flatten().any(|f| f.land == id), !blessed);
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
        assert_eq!(facts.lands.iter().flatten().any(|f| f.land == id), !storied);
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
            facts.lands.iter().flatten().any(|f| f.land == id),
            id != ids[0]
        );
    }
}
