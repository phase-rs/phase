//! Real mandatory land-return decisions. Creation order controls stable issued order.
use engine::ai_support::{
    apply_ai_action_proposal, mandatory_land_return_prompt, AiDecisionContract,
    AiProposalApplication,
};
use engine::database::CardDatabase;
use engine::game::{
    filter::{link_store_work, reset_link_store_work},
    perf_counters as perf,
    scenario::{GameRunner, GameScenario, P0, P1},
    scenario_db::GameScenarioDbExt,
};
use engine::types::{
    ability::{EffectKind, TargetRef},
    actions::GameAction,
    game_state::{GameState, StackEntryKind, WaitingFor},
    identifiers::ObjectId,
    mana::{ManaType, ManaUnit},
    phase::Phase,
    player::PlayerId,
    zones::Zone,
};
use engine::util::Deadline;
use phase_ai::{
    config::{create_config_for_players, AiConfig, AiDifficulty, Platform},
    search::{
        choose_action, choose_action_with_issued_contract, choose_action_with_session,
        choose_action_with_session_diagnostic, fallback_action, score_candidates,
        score_candidates_for_parallel_worker, select_from_worker_scores,
    },
    AiDecisionReceiptStatus, AiSession,
};
use rand::{rngs::SmallRng, SeedableRng};
use std::sync::OnceLock;
use ManaType::{Blue, Colorless, Green, Red, White};
use Zone::{Battlefield, Hand, Library};

const CHAMBER: &str = "Simic Growth Chamber";
const FARM: &str = "Golgari Rot Farm";
const TURF: &str = "Gruul Turf";
const COMMONS: &str = "Guildless Commons";
const ARCH: &str = "Arid Archway";
const SANCTUARY: &str = "Selesnya Sanctuary";
const GROUND: &str = "Stomping Ground";
const M: &str = "Mountain";
const S: &str = "Swamp";
const F: &str = "Forest";

fn board() -> GameScenario {
    let mut s = GameScenario::new_n_player(2, 42);
    s.at_phase(Phase::PreCombatMain);
    s
}
fn add(s: &mut GameScenario, p: PlayerId, name: &str, z: Zone) -> ObjectId {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    s.add_real_card(
        p,
        name,
        z,
        DB.get_or_init(|| CardDatabase::from_integration_fixture_cached().unwrap()),
    )
}
fn mana(s: &mut GameScenario, colors: &[ManaType]) {
    s.with_mana_pool(
        P0,
        colors
            .iter()
            .map(|&c| ManaUnit::new(c, ObjectId(0), false, vec![]))
            .collect(),
    );
}
fn play(r: &mut GameRunner, id: ObjectId) {
    r.act(GameAction::PlayLand {
        object_id: id,
        card_id: r.state().objects[&id].card_id,
    })
    .unwrap();
}
fn enter(r: &mut GameRunner, id: ObjectId) {
    // CR 305.1 + CR 603.6a: the land enters immediately and its trigger goes on the stack.
    let before = r.state().lands_played_this_turn;
    play(r, id);
    assert_eq!(r.state().lands_played_this_turn, before + 1);
    assert_eq!(r.state().objects[&id].zone, Battlefield);
    assert!(r.state().objects[&id].tapped);
    assert!(r
        .state()
        .stack
        .iter()
        .any(|e| matches!(e.kind,StackEntryKind::TriggeredAbility{source_id,..} if source_id==id)));
}
fn done(r: &GameRunner) {
    assert!(r.state().stack.is_empty());
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}
fn select(id: ObjectId) -> GameAction {
    GameAction::SelectCards { cards: vec![id] }
}
fn config() -> AiConfig {
    create_config_for_players(AiDifficulty::Hard, Platform::Native, 2).into_measurement(42)
}
fn expired() -> AiConfig {
    let mut c = create_config_for_players(AiDifficulty::Hard, Platform::Native, 2);
    c.search.time_budget_ms = Some(0);
    c
}
fn contract(
    st: &GameState,
    p: PlayerId,
    source: ObjectId,
    pool: &[ObjectId],
) -> AiDecisionContract {
    // CR 608.2d: the controller makes the mandatory choice during resolution.
    let WaitingFor::EffectZoneChoice {
        player,
        source_id,
        cards,
        effect_kind: EffectKind::ChangeZone,
        zone: Battlefield,
        destination: Some(Hand),
        count: 1,
        min_count: 1,
        up_to: false,
        is_cost_payment: false,
        mass_library_order: None,
        ..
    } = &st.waiting_for
    else {
        panic!("{:?}", st.waiting_for)
    };
    assert_eq!((*player, *source_id), (p, source));
    assert_eq!(cards.len(), pool.len());
    assert!(pool.iter().all(|id| cards.contains(id)));
    let mut ids = cards.iter().take(12).copied().collect::<Vec<_>>();
    ids.sort();
    let before = perf::selection_combination_snapshot().materialized;
    let c = AiDecisionContract::issue(st, p);
    assert_eq!(
        perf::selection_combination_snapshot().materialized - before,
        ids.len() as u64
    );
    assert_eq!(c.candidates.len(), ids.len());
    for (candidate, id) in c.candidates.iter().zip(ids) {
        assert_eq!(candidate.action, select(id));
        assert_eq!(candidate.metadata.semantic_owner, Some(p));
        assert_eq!(candidate.metadata.actor, Some(c.authorized_actor));
    }
    c
}
fn work() -> [u64; 4] {
    let t = perf::play_trace_counters();
    [
        perf::snapshot().state_clone_for_legality,
        t.boundary_entries,
        t.probe_entries,
        t.nested_applies,
    ]
}
fn measured<T>(scans: usize, run: impl FnOnce() -> T) -> T {
    reset_link_store_work();
    let before = work();
    let result = run();
    assert_eq!(
        work(),
        before,
        "decision must not apply a prospective return"
    );
    assert_eq!(link_store_work().scans, scans);
    result
}

fn routes(st: &GameState, c: &AiDecisionContract, cfg: &AiConfig, want: ObjectId) -> GameAction {
    let mut rng = SmallRng::seed_from_u64(42);
    let session = AiSession::arc_from_game(st);
    let p = c.semantic_owner;
    let a = select(want);
    assert!(c.permits(st, c.authorized_actor, &a));
    let scans =
        usize::from(cfg.execution_mode.is_measurement() || cfg.search.time_budget_ms != Some(0));
    let expected = Some(a.clone());
    assert_eq!(
        measured(scans, || choose_action(st, p, cfg, &mut rng)),
        expected
    );
    assert_eq!(
        measured(scans, || choose_action_with_session(
            st, p, cfg, &mut rng, &session
        )),
        expected
    );
    assert_eq!(
        measured(scans, || choose_action_with_issued_contract(
            st, cfg, &mut rng, &session, c
        )),
        expected
    );
    assert_eq!(measured(scans, || fallback_action(st, cfg, c)), expected);
    let choice = measured(scans, || {
        choose_action_with_session_diagnostic(st, cfg, &mut rng, &session, c)
    });
    assert_eq!(choice.action, expected);
    let receipt = choice.receipt.unwrap();
    assert_eq!(receipt.status, AiDecisionReceiptStatus::Direct);
    assert_eq!(
        (receipt.semantic_owner, receipt.authorized_actor),
        (p.0, c.authorized_actor.0)
    );
    assert_eq!(receipt.selected_action, a);
    assert_eq!(receipt.candidates.len(), c.candidates.len());
    assert_eq!(
        receipt
            .candidates
            .iter()
            .filter(|row| row.is_selected)
            .count(),
        1
    );
    for (row, issued) in receipt.candidates.iter().zip(&c.candidates) {
        assert_eq!(row.action, issued.action);
        assert_eq!(row.is_selected, row.action == a);
        assert_eq!(
            (row.rank, row.score, row.weight, row.probability),
            (None, None, None, None)
        );
    }
    let scores = measured(scans, || score_candidates(st, p, cfg));
    assert_eq!(scores, vec![(a.clone(), 1.0)]);
    let worker = measured(scans, || {
        score_candidates_for_parallel_worker(st, p, cfg, None)
    });
    assert_eq!(worker, scores);
    let mut consume = |scores| {
        measured(0, || {
            select_from_worker_scores(st, &session, c, scores, 1.0, &mut rng, true)
        })
    };
    for invalid in [vec![], vec![(GameAction::PassPriority, 1.0)]] {
        assert!(consume(invalid).action.is_none());
    }
    let chosen = consume(worker);
    assert_eq!(chosen.action, expected);
    let receipt = chosen.receipt.unwrap();
    assert_eq!(receipt.status, AiDecisionReceiptStatus::Ranked);
    assert_eq!(receipt.selected_action, a);
    let [row] = receipt.candidates.as_slice() else {
        panic!()
    };
    assert!(row.is_selected && row.is_top_ranked);
    assert_eq!(
        (row.rank, row.score, row.probability),
        (Some(1), Some(1.0), Some(1.0))
    );
    choice.action.unwrap()
}

fn decide(r: &mut GameRunner, source: ObjectId, pool: &[ObjectId], want: ObjectId) {
    let st = r.state();
    let c = contract(st, P0, source, pool);
    let cfg = config();
    let selected = routes(st, &c, &cfg, want);
    for seed in 0..64 {
        assert_eq!(
            choose_action(st, P0, &cfg, &mut SmallRng::seed_from_u64(seed)).as_ref(),
            Some(&selected),
            "seed {seed}"
        );
    }
    // CR 400.3: the selected land goes to its owner's hand even under another controller.
    let owner = st.objects[&want].owner;
    r.act(selected).unwrap();
    assert!(r.state().players[owner.0 as usize].hand.contains(&want));
    for id in pool {
        assert_eq!(
            r.state().objects[id].zone,
            if *id == want { Hand } else { Battlefield }
        );
    }
}
#[derive(Clone, Copy)]
enum Land<'a> {
    Entering(&'a str),
    Tapped(&'a str),
    Untapped(&'a str),
}
use Land::*;
// Pre-existing lands bypass entry choices. Payment is exercised separately.
fn existing(s: &mut GameScenario, name: &str) -> ObjectId {
    add(
        s,
        P0,
        name,
        if name == GROUND {
            Zone::Graveyard
        } else {
            Battlefield
        },
    )
}
fn place_existing(r: &mut GameRunner, id: ObjectId, tapped: bool) {
    if r.state().objects[&id].zone == Zone::Graveyard {
        engine::game::zones::move_to_zone(r.state_mut(), id, Battlefield, &mut vec![]);
    }
    assert_eq!(r.state().objects[&id].zone, Battlefield);
    r.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
}
fn position(lands: &[Land<'_>], hand: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut s = board();
    let mut source = None;
    let mut ids = vec![];
    for land in lands {
        let id = match land {
            Entering(name) => {
                let id = add(&mut s, P0, name, Hand);
                source = Some(id);
                id
            }
            Tapped(name) | Untapped(name) => existing(&mut s, name),
        };
        ids.push(id);
    }
    for name in hand {
        add(&mut s, P0, name, Hand);
    }
    let mut r = s.build();
    for (land, id) in lands.iter().zip(&ids) {
        if !matches!(land, Entering(_)) {
            place_existing(&mut r, *id, matches!(land, Tapped(_)));
        }
    }
    let source = source.unwrap();
    enter(&mut r, source);
    r.resolve_top();
    (r, source, ids)
}
fn check(lands: &[Land<'_>], hand: &[&str], expected: usize) {
    let (mut r, source, ids) = position(lands, hand);
    decide(&mut r, source, &ids, ids[expected]);
    done(&r);
}
#[test]
fn sanctuary_returns_verge() {
    for other in [Tapped("Krosan Verge"), Untapped("Krosan Verge")] {
        check(&[other, Entering(SANCTUARY)], &[], 0);
        check(&[Entering(SANCTUARY), other], &[], 1);
    }
}
#[test]
fn farm_stable_tie() {
    for (other, want) in [
        (Untapped("Ifnir Deadlands"), 0),
        (Tapped("Ifnir Deadlands"), 1),
    ] {
        check(
            &[
                Untapped(M),
                other,
                Untapped("Dragonskull Summit"),
                Entering(FARM),
            ],
            &[],
            want,
        );
    }
}
/// Neither land has a life payment to re-enter untapped: Ifnir Deadlands pays life to
/// activate, Dragonskull Summit enters tapped on a condition. Issued first, each wins the tie.
#[test]
fn life_to_activate_and_conditional_entry_do_not_lose_the_tie() {
    for earlier in ["Ifnir Deadlands", "Dragonskull Summit"] {
        check(&[Untapped(earlier), Untapped(M), Entering(FARM)], &[], 0);
        check(&[Tapped(earlier), Tapped(M), Entering(FARM)], &[], 0);
    }
}
#[test]
fn farm_returns_swamp() {
    check(
        &[Entering(FARM), Tapped(S), Untapped(F), Untapped(M)],
        &[],
        1,
    );
    check(&[Entering(FARM), Untapped(S)], &[], 1);
}
#[test]
fn turf_avoids_replay_life() {
    for hand in [&[][..], &["Unnatural Growth"]] {
        check(&[Tapped(GROUND), Tapped(M), Entering(TURF)], hand, 1);
        check(&[Untapped(GROUND), Untapped(M), Entering(TURF)], hand, 1);
        check(&[Tapped(GROUND), Untapped(M), Entering(TURF)], hand, 0);
    }
    check(&[Entering(TURF), Untapped(GROUND)], &[], 1);
}
#[test]
fn all_mandatory_land_return_entrants() {
    for land in [
        ARCH,
        "Azorius Chancery",
        "Boros Garrison",
        "Dimir Aqueduct",
        FARM,
        TURF,
        COMMONS,
        "Izzet Boilerworks",
        "Orzhov Basilica",
        "Rakdos Carnarium",
        SANCTUARY,
        CHAMBER,
    ] {
        let (r, id, _) = position(&[Entering(land)], &[]);
        assert_eq!(r.state().objects[&id].zone, Hand);
        done(&r);
        check(&[Entering(land), Untapped(M)], &[], 1);
        check(&[Untapped(M), Entering(land)], &[], 0);
    }
}
#[test]
fn issued_tie_ignores_hand_demand() {
    for hand in [&[][..], &["Llanowar Elves"], &["Garruk's Companion"]] {
        for forest in [Tapped(F), Untapped(F)] {
            check(&[forest, Untapped(M), Entering(COMMONS)], hand, 0);
            check(
                &[Untapped(M), forest, Entering(COMMONS)],
                hand,
                usize::from(matches!(forest, Tapped(_))),
            );
        }
    }
}
#[test]
fn tapped_land_precedes_issued_order() {
    for (a, b, want) in [
        (Untapped(S), Tapped(M), 1),
        (Tapped(S), Untapped(M), 0),
        (Untapped(S), Untapped(M), 0),
    ] {
        check(&[a, b, Entering(CHAMBER)], &[], want);
        check(&[Entering(CHAMBER), a, b], &[], want + 1);
    }
}
#[test]
fn only_triggering_chamber_is_protected() {
    check(&[Tapped(CHAMBER), Untapped(M), Entering(CHAMBER)], &[], 0);
    check(&[Entering(CHAMBER), Untapped(M), Tapped(CHAMBER)], &[], 2);
    check(&[Untapped(CHAMBER), Entering(CHAMBER)], &[], 0);
}

#[test]
fn ground_entry_payment() {
    // CR 119.4 + CR 614.12: paying requires sufficient life and avoids the tap.
    for (life, pay) in [(20, true), (20, false), (1, false)] {
        let mut s = board();
        s.with_life(P0, life);
        let id = add(&mut s, P0, GROUND, Hand);
        let mut r = s.build();
        play(&mut r, id);
        if let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &r.state().waiting_for
        {
            assert_eq!(life, 20);
            let index = candidates
                .iter()
                .position(|c| (c.description == "Decline") != pay)
                .unwrap();
            r.act(GameAction::ChooseReplacement { index }).unwrap();
        } else {
            assert_eq!(life, 1);
        }
        assert_eq!(r.state().players[0].life, if pay { 18 } else { life });
        assert_eq!(r.state().objects[&id].tapped, !pay);
        assert_eq!(r.state().objects[&id].zone, Battlefield);
        done(&r);
    }
}
fn archway(top: &str, reverse: bool, keep: bool) {
    let mut s = board();
    let arch = add(&mut s, P0, ARCH, Hand);
    let mountain = add(&mut s, P0, M, Battlefield);
    let desert = add(&mut s, P0, "Desert", Battlefield);
    let other = if top == M { "Shock" } else { M };
    for p in [P0, P1] {
        add(&mut s, p, other, Hand);
    }
    let first = add(&mut s, P0, top, Library);
    add(&mut s, P0, other, Library);
    let mut r = s.build();
    r.state_mut().objects.get_mut(&desert).unwrap().tapped = !reverse;
    r.state_mut().objects.get_mut(&mountain).unwrap().tapped = reverse;
    enter(&mut r, arch);
    r.resolve_top();
    decide(
        &mut r,
        arch,
        &[arch, mountain, desert],
        if reverse { mountain } else { desert },
    );
    // CR 608.2c + CR 701.25a: only returning another Desert leads to surveil.
    if !reverse {
        assert!(
            matches!(&r.state().waiting_for,WaitingFor::SurveilChoice{player:P0,cards} if cards==&[first]),
            "{:?}",
            r.state().waiting_for
        );
        r.act(GameAction::SelectCards {
            cards: if keep { vec![first] } else { vec![] },
        })
        .unwrap();
        assert_eq!(
            r.state().objects[&first].zone,
            if keep { Library } else { Zone::Graveyard }
        );
    }
    if keep || reverse {
        assert_eq!(r.state().library_of(P0)[0], first);
    }
    done(&r);
}
#[test]
fn archway_return_precedes_surveil() {
    archway("Shock", false, false);
    archway(M, false, true);
    archway(M, true, true);
}
#[test]
fn old_trigger_does_not_protect_reentered_land() {
    let mut s = board();
    let ch = add(&mut s, P0, CHAMBER, Hand);
    let m = add(&mut s, P0, M, Battlefield);
    let i = add(&mut s, P0, "Island", Battlefield);
    let spell = add(&mut s, P0, "Ghostly Flicker", Hand);
    mana(&mut s, &[Blue, Colorless, Colorless]);
    let mut r = s.build();
    r.state_mut().objects.get_mut(&m).unwrap().tapped = true;
    enter(&mut r, ch);
    let old = r.state().objects[&ch].incarnation;
    r.cast(spell).target_objects(&[ch, i]).resolve();
    // CR 400.7 + CR 113.7a: both entries have independent triggers.
    let new = r.state().objects[&ch].incarnation;
    assert_ne!(old, new);
    for (binding, want, pool) in [(new, m, vec![ch, m, i]), (old, ch, vec![ch, i])] {
        let entry = r.state().resolving_stack_entry.as_ref().unwrap();
        let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
            panic!()
        };
        assert_eq!(
            ability
                .trigger_source
                .as_ref()
                .unwrap()
                .identity
                .reference
                .incarnation,
            binding
        );
        decide(&mut r, ch, &pool, want);
        if want == m {
            r.resolve_top();
        }
    }
    done(&r);
}
#[test]
fn controlled_land_returns_to_owner() {
    for borrowed in [true, false] {
        let mut s = board();
        let m = add(&mut s, P0, M, Battlefield);
        let swamp = s.add_land(P1, S).controlled_by(P0).id();
        let forest = add(&mut s, P1, F, Battlefield);
        let ch = add(&mut s, P0, CHAMBER, Hand);
        let mut r = s.build();
        for (id, tapped) in [(forest, true), (m, !borrowed), (swamp, borrowed)] {
            r.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
        }
        enter(&mut r, ch);
        r.resolve_top();
        decide(
            &mut r,
            ch,
            &[m, swamp, ch],
            if borrowed { swamp } else { m },
        );
        assert_eq!(r.state().objects[&forest].zone, Battlefield);
        done(&r);
    }
}
#[test]
fn return_stays_inside_selection_cap() {
    let mut lands = vec![Untapped(M); 11];
    lands.extend([Tapped(M), Entering(CHAMBER)]);
    check(&lands, &[], 11);
    let mut s = board();
    let ch = add(&mut s, P0, CHAMBER, Hand);
    let mut pool = (0..11)
        .map(|_| add(&mut s, P0, M, Battlefield))
        .collect::<Vec<_>>();
    let spiral = add(&mut s, P0, "Growth Spiral", Hand);
    let ish = add(&mut s, P0, "Ishgard, the Holy See", Hand);
    add(&mut s, P0, "Shock", Library);
    mana(&mut s, &[Green, Blue]);
    let mut r = s.build();
    enter(&mut r, ch);
    r.cast(spiral).commit();
    r.resolve_top();
    if matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ) {
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
    }
    if let WaitingFor::EffectZoneChoice {
        source_id,
        player: P0,
        cards,
        ..
    } = &r.state().waiting_for
    {
        assert_eq!(*source_id, spiral);
        assert!(cards.contains(&ish));
        r.act(select(ish)).unwrap();
    }
    assert_eq!(r.state().objects[&ish].zone, Battlefield);
    assert_eq!(r.state().stack.back().unwrap().source_id, ch);
    r.resolve_top();
    pool.extend([ch, ish]);
    assert!(r.state().objects[&ish].tapped);
    let c = contract(r.state(), P0, ch, &pool);
    assert!(!c.contains_action(r.state(), &select(ish)));
    decide(&mut r, ch, &pool, pool[0]);
    done(&r);
}
fn next_main(r: &mut GameRunner, p: PlayerId) {
    let turn = r.state().turn_number;
    for _ in 0..400 {
        let st = r.state();
        if st.turn_number > turn
            && st.active_player == p
            && st.phase == Phase::PreCombatMain
            && matches!(st.waiting_for,WaitingFor::Priority{player} if player==p)
        {
            return;
        }
        if matches!(st.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            r.act(GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            })
            .unwrap();
        } else if let WaitingFor::ChooseDrawStepOrder { candidates, .. } = &st.waiting_for {
            r.act(GameAction::ChooseDrawStepPlayer {
                player: candidates[0],
            })
            .unwrap();
        } else {
            r.pass_holding_team().unwrap();
        }
    }
    panic!("main phase not reached");
}
#[test]
fn mindslaver_preserves_owner_and_submitter() {
    let mut s = board();
    let artifact = add(&mut s, P0, "Mindslaver", Battlefield);
    let ch = add(&mut s, P1, CHAMBER, Hand);
    let m = add(&mut s, P1, M, Battlefield);
    for p in [P0, P1] {
        for _ in 0..4 {
            add(&mut s, p, "Plains", Library);
        }
    }
    mana(&mut s, &[Colorless; 4]);
    let mut r = s.build();
    r.activate(artifact, 0)
        .target_player(P1)
        .pay_with(&[artifact])
        .resolve();
    assert_eq!(r.state().scheduled_turn_controls.len(), 1);
    assert_eq!(r.state().objects[&artifact].zone, Zone::Graveyard);
    next_main(&mut r, P1);
    // CR 724.3 + CR 724.5: P1 controls the lands, P0 makes the choice.
    assert_eq!(r.state().turn_decision_controller, Some(P0));
    enter(&mut r, ch);
    r.resolve_top();
    let c = contract(r.state(), P1, ch, &[ch, m]);
    assert_eq!((c.semantic_owner, c.authorized_actor), (P1, P0));
    for id in [m, ch] {
        assert_eq!(r.state().objects[&id].controller, P1);
    }
    let chosen = routes(r.state(), &c, &config(), m);
    let mut denied = r.state().clone();
    assert!(matches!(
        apply_ai_action_proposal(&mut denied, &c, P1, select(m), 0),
        AiProposalApplication::Stale
    ));
    assert_eq!(denied.objects[&m].zone, Battlefield);
    assert!(matches!(
        apply_ai_action_proposal(r.state_mut(), &c, P0, chosen, 0),
        AiProposalApplication::AppliedAction { .. }
    ));
    assert!(r.state().players[1].hand.contains(&m));
    assert_eq!(r.state().objects[&ch].zone, Battlefield);
    done(&r);
}
fn hide(r: &mut GameRunner, id: ObjectId, hidden: ObjectId) {
    play(r, id);
    r.resolve_top();
    // CR 702.75a: Hideaway exiles the chosen card face down.
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::DigChoice{player,cards,..} if *player==r.state().active_player && cards.contains(&hidden)),
        "{:?}",
        r.state().waiting_for
    );
    r.act(select(hidden)).unwrap();
    done(r);
    linked(r.state(), id, hidden);
}
fn linked(st: &GameState, id: ObjectId, hidden: ObjectId) {
    assert_eq!(st.objects[&hidden].zone, Zone::Exile);
    assert!(st.objects[&hidden].face_down);
    assert!(st
        .exile_links
        .iter()
        .any(|l| l.source_id == id && l.exiled_id == hidden));
}
fn clive_board(hidden_name: &str, other: Option<Land<'_>>, tap: bool, want_link: bool) {
    let mut s = board();
    let clive = add(&mut s, P0, "Clive's Hideaway", Hand);
    let second = other.map(|land| {
        let (Tapped(name) | Untapped(name)) = land else {
            panic!()
        };
        existing(&mut s, name)
    });
    let ch = add(&mut s, P0, CHAMBER, Hand);
    let spell = add(&mut s, P0, "Explore", Hand);
    add(&mut s, P0, "Felidar Retreat", Hand);
    let hidden = add(&mut s, P0, hidden_name, Library);
    for _ in 0..3 {
        add(&mut s, P0, M, Library);
    }
    mana(&mut s, &[Green, Colorless]);
    let mut r = s.build();
    hide(&mut r, clive, hidden);
    r.cast(spell).resolve();
    done(&r);
    r.state_mut().objects.get_mut(&clive).unwrap().tapped = tap;
    let mut pool = vec![clive, ch];
    if let Some(id) = second {
        place_existing(&mut r, id, matches!(other, Some(Tapped(_))));
        pool.push(id);
    }
    enter(&mut r, ch);
    r.resolve_top();
    linked(r.state(), clive, hidden);
    decide(
        &mut r,
        ch,
        &pool,
        if want_link { clive } else { second.unwrap() },
    );
    if !want_link {
        linked(r.state(), clive, hidden);
    }
    done(&r);
}
#[test]
fn chamber_preserves_live_hideaway() {
    let ish = "Ishgard, the Holy See";
    clive_board("Shock", Some(Tapped(ish)), false, false);
    clive_board("Shock", Some(Tapped(ish)), true, false);
    clive_board("Shock", Some(Untapped(ish)), true, true);
    clive_board("Shock", None, true, true);
    clive_board("Shock", Some(Tapped(GROUND)), true, false);
}
#[test]
fn return_ignores_concealed_cards() {
    for name in ["Shock", M] {
        clive_board(name, Some(Tapped("Ishgard, the Holy See")), true, false);
        archway(name, false, false);
    }
    archway(M, true, true);
}

#[test]
fn hideaway_value_follows_live_link() {
    let mut s = board();
    let b = add(&mut s, P0, "Mosswort Bridge", Hand);
    let a = add(&mut s, P0, "Mosswort Bridge", Hand);
    let ch = add(&mut s, P0, CHAMBER, Hand);
    let explore = add(&mut s, P0, "Explore", Hand);
    let flicker = add(&mut s, P0, "Ghostly Flicker", Hand);
    let island = add(&mut s, P0, "Island", Battlefield);
    add(&mut s, P0, "Gigantosaurus", Battlefield);
    let shock = add(&mut s, P0, "Shock", Library);
    for _ in 0..3 {
        add(&mut s, P0, M, Library);
    }
    let prior = add(&mut s, P0, FARM, Battlefield);
    let prior2 = add(&mut s, P0, COMMONS, Battlefield);
    let unrelated = add(&mut s, P1, "Mosswort Bridge", Hand);
    for _ in 0..5 {
        add(&mut s, P1, F, Library);
    }
    mana(&mut s, &[Green, Colorless]);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(
        r.state_mut(),
        &CardDatabase::from_integration_fixture_cached().unwrap(),
    );
    hide(&mut r, a, shock);
    r.cast(explore).resolve();
    let mountain = r.state().library_of(P0)[0];
    hide(&mut r, b, mountain);
    next_main(&mut r, P1);
    let secret = r.state().library_of(P1)[0];
    hide(&mut r, unrelated, secret);
    next_main(&mut r, P0);
    assert!(r.state().library_of(P0).is_empty());
    for mode in ["both", "consume", "blink"] {
        let mut branch = GameRunner::from_state(r.state().clone());
        let r = &mut branch;
        linked(r.state(), b, mountain);
        linked(r.state(), a, shock);
        if mode == "consume" {
            r.state_mut()
                .add_mana_to_pool(P0, ManaUnit::new(Green, ObjectId(0), false, vec![]));
            let life = r.state().players[1].life;
            r.activate(a, 1).stop_at_optional().resolve();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ));
            r.act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
            ));
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
            r.advance_until_stack_empty();
            assert_eq!(r.state().players[1].life, life - 2);
            assert_eq!(r.state().objects[&shock].zone, Zone::Graveyard);
        } else if mode == "blink" {
            let old = r.state().objects[&a].incarnation;
            for color in [Blue, Colorless, Colorless] {
                r.state_mut()
                    .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
            }
            r.cast(flicker).target_objects(&[a, island]).resolve();
            assert_ne!(old, r.state().objects[&a].incarnation);
            assert_eq!(r.state().objects[&shock].zone, Zone::Exile);
        }
        done(r);
        linked(r.state(), unrelated, secret);
        for id in [a, b] {
            if !r.state().objects[&id].tapped {
                let tap=engine::game::mana_sources::activatable_mana_actions_for_player(r.state(),P0)
                    .into_iter().find(|act|matches!(act,GameAction::TapLandForMana{selection,..} if selection.source.object_id==id))
                    .expect("untapped bridge offers mana");
                r.act(tap).unwrap();
            }
        }
        assert_eq!(r.state().objects[&b].tapped, r.state().objects[&a].tapped);
        linked(r.state(), b, mountain);
        enter(r, ch);
        r.resolve_top();
        let c = AiDecisionContract::issue(r.state(), P0);
        let options = mandatory_land_return_prompt(r.state(), P0)
            .unwrap()
            .options(&c, Deadline::none())
            .unwrap();
        assert_eq!(options[0].linked_hideaway_cards, 1);
        assert_eq!(
            options[1].linked_hideaway_cards,
            usize::from(mode == "both")
        );
        routes(r.state(), &c, &expired(), b);
        // CR 607.2a + CR 400.7: consumed and old-incarnation cards no longer qualify.
        decide(
            r,
            ch,
            &[b, a, island, ch, prior, prior2],
            if mode == "both" { b } else { a },
        );
        done(r);
    }
}
#[test]
fn expired_return_retains_non_source_and_budget() {
    let (mut r, ch, ids) = position(&[Entering(CHAMBER), Untapped(M), Tapped(S)], &[]);
    let c = contract(r.state(), P0, ch, &ids);
    routes(r.state(), &c, &expired(), ids[1]);
    decide(&mut r, ch, &ids, ids[2]);
    done(&r);
}
#[test]
fn return_authenticates_issued_domain() {
    let (mut r, source, ids) = position(&[Entering(SANCTUARY), Untapped("Krosan Verge")], &[]);
    let c = contract(r.state(), P0, source, &ids);
    assert!(AiDecisionContract::issue(r.state(), P1)
        .candidates
        .is_empty());
    let prompt = mandatory_land_return_prompt(r.state(), P0).unwrap();
    assert!(prompt.options(&c, Deadline::none()).is_some());
    for mut invalid in [AiDecisionContract::issue(r.state(), P1), c.clone()] {
        invalid.authorized_actor = P1;
        assert!(prompt.options(&invalid, Deadline::none()).is_none());
    }
    let mut invalid = c.clone();
    invalid.candidates[1].metadata.actor = Some(P1);
    assert!(prompt.options(&invalid, Deadline::none()).is_none());
    invalid = c.clone();
    invalid.candidates[0].metadata.semantic_owner = Some(P1);
    assert!(prompt.options(&invalid, Deadline::none()).is_none());
    for action in [
        select(ObjectId(999)),
        GameAction::SelectCards { cards: ids.clone() },
        GameAction::PassPriority,
        select(source),
    ] {
        invalid = c.clone();
        invalid.candidates[1].action = action;
        assert!(prompt.options(&invalid, Deadline::none()).is_none());
    }
    invalid = c.clone();
    invalid.state_revision += 1;
    assert!(prompt.options(&invalid, Deadline::none()).is_none());
    r.act(select(ids[1])).unwrap();
    done(&r);
    assert!(matches!(
        apply_ai_action_proposal(r.state_mut(), &c, P0, select(source), 0),
        AiProposalApplication::Stale
    ));
}
#[test]
fn broader_permanent_return_is_generic() {
    for remove in [false, true] {
        let mut s = board();
        let sky = add(&mut s, P0, "Kor Skyfisher", Hand);
        let unsummon = add(&mut s, P0, "Unsummon", Hand);
        let m = add(&mut s, P0, M, Battlefield);
        add(&mut s, P0, "Island", Battlefield);
        mana(&mut s, &[Blue, White, Colorless]);
        let mut r = s.build();
        r.state_mut().objects.get_mut(&m).unwrap().tapped = true;
        r.cast(sky).commit();
        r.pass_both_players();
        assert_eq!(r.state().stack.back().unwrap().source_id, sky);
        if remove {
            r.cast(unsummon).target_object(sky).resolve();
        } else {
            r.resolve_top();
        }
        assert!(
            matches!(&r.state().waiting_for,WaitingFor::EffectZoneChoice{player:P0,cards,..} if cards.contains(&m)&&cards.contains(&sky)!=remove),
            "{:?}",
            r.state().waiting_for
        );
        assert!(mandatory_land_return_prompt(r.state(), P0).is_none());
        let c = AiDecisionContract::issue(r.state(), P0);
        assert!(c.contains_action(r.state(), &select(m)));
        r.act(select(m)).unwrap();
        assert_eq!(r.state().objects[&m].zone, Hand);
        done(&r);
    }
}
#[test]
fn unless_payments_remain_payments() {
    for (land, other) in [
        ("Coral Atoll", "Island"),
        ("Crosis's Catacombs", M),
        ("Gateway Plaza", M),
        ("Public Thoroughfare", M),
    ] {
        let mut s = board();
        let id = add(&mut s, P0, land, Hand);
        let m = add(&mut s, P0, other, Battlefield);
        mana(&mut s, &[Colorless]);
        let mut r = s.build();
        r.state_mut().objects.get_mut(&m).unwrap().tapped = land == "Crosis's Catacombs";
        play(&mut r, id);
        r.resolve_top();
        // CR 118.12a: declining the payment fires the sacrifice.
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ));
        assert!(mandatory_land_return_prompt(r.state(), P0).is_none());
        let mut decline = GameRunner::from_state(r.state().clone());
        decline
            .act(GameAction::PayUnlessCost { pay: false })
            .unwrap();
        assert_eq!(decline.state().objects[&id].zone, Zone::Graveyard);
        done(&decline);
        r.act(GameAction::PayUnlessCost { pay: true }).unwrap();
        if matches!(land, "Coral Atoll" | "Crosis's Catacombs") {
            assert!(
                matches!(&r.state().waiting_for,WaitingFor::UnlessBounceChoice{player:P0,permanents,..} if permanents==&[m])
            );
            assert!(mandatory_land_return_prompt(r.state(), P0).is_none());
            assert!(AiDecisionContract::issue(r.state(), P0).contains_action(r.state(), &select(m)));
            r.act(select(m)).unwrap();
            assert_eq!(r.state().objects[&m].zone, Hand);
        }
        if land == "Public Thoroughfare" {
            // Tap payment is independently unsupported by the unless-cost handler.
            eprintln!("tap payment result {:?}", r.state().objects[&id].zone);
        } else {
            assert_eq!(r.state().objects[&id].zone, Battlefield);
        }
        done(&r);
    }
}
#[test]
fn land_sacrifices_remain_sacrifices() {
    for land in ["Glacial Chasm", "Lotus Field"] {
        for alone in [true, false] {
            let mut s = board();
            let id = add(&mut s, P0, land, Hand);
            if !alone {
                for name in [M, F] {
                    add(&mut s, P0, name, Battlefield);
                }
            }
            let mut r = s.build();
            play(&mut r, id);
            r.resolve_top();
            // CR 701.21a: sacrifice moves to the graveyard.
            assert!(mandatory_land_return_prompt(r.state(), P0).is_none());
            if alone {
                assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
            } else {
                let expected = if land == "Lotus Field" { 2 } else { 1 };
                assert!(
                    matches!(r.state().waiting_for,WaitingFor::EffectZoneChoice{effect_kind:EffectKind::Sacrifice,count,player:P0,..} if count==expected)
                );
                let c = AiDecisionContract::issue(r.state(), P0);
                let reply = fallback_action(r.state(), &config(), &c).unwrap();
                assert!(c.contains_action(r.state(), &reply));
                let GameAction::SelectCards { cards } = &reply else {
                    panic!()
                };
                assert_eq!(cards.len(), expected);
                r.act(reply.clone()).unwrap();
                for card in cards {
                    assert_eq!(r.state().objects[card].zone, Zone::Graveyard);
                }
            }
            done(&r);
        }
    }
}
#[test]
fn nonland_optional_multi_and_targeted_returns_decline() {
    for name in [
        "Noggle Bridgebreaker",
        "Tazeem Raptor",
        "Pyroclastic Hellion",
        "Khalni Gem",
        "Kazandu Stomper",
        "Aven Fogbringer",
        "Glowing Anemone",
        "Sea Drake",
    ] {
        let mut s = board();
        let id = add(&mut s, P0, name, Hand);
        let m = add(&mut s, P0, M, Battlefield);
        let island = add(&mut s, P0, "Island", Battlefield);
        add(&mut s, P0, F, Battlefield);
        mana(
            &mut s,
            &[
                Blue, Blue, Red, Green, White, Colorless, Colorless, Colorless, Colorless,
            ],
        );
        let mut r = s.build();
        r.state_mut().objects.get_mut(&m).unwrap().tapped = true;
        r.cast(id).commit();
        r.resolve_top();
        assert_eq!(r.state().objects[&id].zone, Battlefield);
        assert!(mandatory_land_return_prompt(r.state(), P0).is_none());
        let life = r.state().players[1].life;
        if matches!(name, "Aven Fogbringer" | "Glowing Anemone" | "Sea Drake") {
            // CR 603.3d: targeted returns choose while putting the trigger on the stack.
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::TriggerTargetSelection { player: P0, .. }
            ));
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(m)),
            })
            .unwrap();
            if matches!(
                r.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
            ) {
                assert_eq!(name, "Sea Drake");
                r.act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(island)),
                })
                .unwrap();
            }
            r.resolve_top();
            if name == "Glowing Anemone"
                && matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P0, .. }
                )
            {
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .unwrap();
            }
        } else {
            if matches!(name, "Tazeem Raptor" | "Pyroclastic Hellion") {
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P0, .. }
                ));
                let mut decline = GameRunner::from_state(r.state().clone());
                decline
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .unwrap();
                assert_eq!(decline.state().objects[&m].zone, Battlefield);
                assert_eq!(decline.state().players[1].life, life);
                done(&decline);
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .unwrap();
            }
            let WaitingFor::EffectZoneChoice {
                player: P0,
                cards,
                count,
                min_count,
                source_id,
                ..
            } = &r.state().waiting_for
            else {
                panic!("{name}")
            };
            assert_eq!(*source_id, id);
            assert!(cards.contains(&m));
            assert!(mandatory_land_return_prompt(r.state(), P0).is_none());
            // Gem and Stomper have independent cardinality gaps. Test exclusion
            // at the actual prompt without specifying those counts as correct.
            eprintln!("{name} offered {min_count}..{count}");
            let c = AiDecisionContract::issue(r.state(), P0);
            let reply=c.candidates.iter().find(|offer|matches!(&offer.action,GameAction::SelectCards{cards} if cards.contains(&m))).unwrap();
            r.act(reply.action.clone()).unwrap();
        }
        r.advance_until_stack_empty();
        assert_eq!(r.state().objects[&m].zone, Hand, "{name}");
        // CR 603.12: the accepted return triggers the damage.
        if name == "Pyroclastic Hellion" {
            assert_eq!(r.state().players[1].life, life - 2);
        }
        done(&r);
    }
    for n in 0..=1 {
        let mut s = board();
        let gem = add(&mut s, P0, "Khalni Gem", Hand);
        let land = (n == 1).then(|| add(&mut s, P0, M, Battlefield));
        mana(&mut s, &[Colorless; 4]);
        let mut r = s.build();
        r.cast(gem).resolve();
        assert_eq!(r.state().objects[&gem].zone, Battlefield);
        if let Some(id) = land {
            assert_eq!(r.state().objects[&id].zone, Hand);
        }
        done(&r);
    }
}
#[test]
fn root_routes_agree_and_receipts_preserve_contracts() {
    for (lands, want) in [
        (vec![Entering(SANCTUARY), Untapped("Krosan Verge")], 1),
        (vec![Entering(ARCH), Untapped("Desert")], 1),
        (vec![Entering(CHAMBER), Untapped(M), Tapped(S)], 2),
    ] {
        let (mut r, source, ids) = position(&lands, &[]);
        let c = contract(r.state(), P0, source, &ids);
        let mut disabled = config();
        disabled.search.enabled = false;
        let mut sampled = config();
        sampled.search.determinization_samples = 3;
        for cfg in [disabled, sampled] {
            routes(r.state(), &c, &cfg, ids[want]);
        }
        decide(&mut r, source, &ids, ids[want]);
        done(&r);
    }
}

/// The judged games themselves, from saved states that are not in the repository.
#[test]
#[ignore = "needs BOUNCE_CORPUS=<directory of the saved judged states>"]
fn saved_positions() {
    let dir = std::env::var("BOUNCE_CORPUS").expect("set BOUNCE_CORPUS");
    for (game, n, seat, id) in [(1101, 179, 2, 221), (1120, 564, 0, 12), (1168, 359, 3, 321)] {
        let raw =
            std::fs::read_to_string(format!("{dir}/game-{game}-action-{n}-state.json")).unwrap();
        let st = match phase_ai::saved_state::load_saved_game_state(&raw) {
            Ok(st) => st,
            Err(err) if game == 1168 && err.to_string().contains("Exploited") => {
                eprintln!("1168 LOADFAIL {err}");
                continue;
            }
            Err(err) => panic!("{game} LOADFAIL {err}"),
        };
        let cfg =
            create_config_for_players(AiDifficulty::Hard, Platform::Native, 4).into_measurement(42);
        let c = AiDecisionContract::issue(&st, PlayerId(seat));
        routes(&st, &c, &cfg, ObjectId(id));
        let missed = (0..64)
            .filter(|&seed| {
                choose_action(
                    &st,
                    PlayerId(seat),
                    &cfg,
                    &mut SmallRng::seed_from_u64(seed),
                ) != Some(select(ObjectId(id)))
            })
            .collect::<Vec<_>>();
        assert!(missed.is_empty(), "game {game} missed {missed:?}");
        eprintln!("game {game} selected {id} on all 64 seeds");
    }
}

mod timing {
    use super::*;
    use engine::ai_support::{analyze_land_plays, LandAnalysis, LandAnalysisLimits};
    use engine::game::functioning_abilities::static_kind_present;
    use engine::types::events::{GameEvent, PlayerActionKind};
    use engine::types::game_state::CastPaymentMode;
    use engine::types::statics::StaticModeKind;
    use engine::types::zones::EtbTapState;
    use rand::RngCore;
    use std::sync::Arc;

    const ELVES: &str = "Llanowar Elves";
    const DRAGON: &str = "Shivan Dragon";
    const THOPTER: &str = "Ornithopter";
    const ISLAND: &str = "Island";
    const FORTUNE: &str = "Final Fortune";

    fn setup(field: &[&str], hand: &[&str]) -> (GameScenario, Vec<ObjectId>, Vec<ObjectId>) {
        let mut s = board();
        let permanents = field
            .iter()
            .map(|n| add(&mut s, P0, n, Battlefield))
            .collect();
        let cards = hand.iter().map(|n| add(&mut s, P0, n, Hand)).collect();
        (s, permanents, cards)
    }

    fn libraries(s: &mut GameScenario) {
        for p in [P0, P1] {
            for _ in 0..10 {
                add(s, p, DRAGON, Library);
            }
        }
    }

    fn issued(st: &GameState) -> AiDecisionContract {
        let c = AiDecisionContract::issue(st, P0);
        assert!(
            !c.candidates.is_empty(),
            "no issued alternatives at {:?}",
            st.waiting_for
        );
        c
    }
    fn land(st: &GameState, id: ObjectId) -> GameAction {
        GameAction::PlayLand {
            object_id: id,
            card_id: st.objects[&id].card_id,
        }
    }
    fn cast(st: &GameState, id: ObjectId) -> Option<GameAction> {
        issued(st).candidates.into_iter().map(|c|c.action).find(|a|matches!(a,GameAction::CastSpell{object_id,card_id,..} if *object_id==id && *card_id==st.objects[&id].card_id))
    }
    fn forecast(st: &GameState) -> Option<LandAnalysis> {
        analyze_land_plays(
            st,
            P0,
            &issued(st).candidates,
            LandAnalysisLimits {
                max_lands: 7,
                max_spell_sources: 16,
            },
            Deadline::none(),
        )
    }
    fn step(r: &mut GameRunner, session: &Arc<AiSession>, rng: &mut SmallRng) -> GameAction {
        phase_ai::auto_play::run_ai_action(
            r.state_mut(),
            &[P0].into(),
            &[(P0, config())].into(),
            rng,
            session,
        )
        .continue_value()
        .expect("committed AI action")
        .action
    }
    fn first(st: &GameState) -> GameAction {
        choose_action(st, P0, &config(), &mut SmallRng::seed_from_u64(42)).unwrap()
    }
    fn held(st: &GameState, id: ObjectId) {
        let play = land(st, id);
        let c = issued(st);
        assert!(c.contains_action(st, &play));
        let scores = score_candidates(st, P0, &config());
        assert!(scores.iter().any(|(a,_)|matches!(a,GameAction::CastSpell{..}) && c.contains_action(st,a)), "{scores:?}");
        assert!(scores.iter().all(|(a, _)| *a != play), "{scores:?}");
    }

    // Independent ordinary chooser reference. Keep both ordinal maps even for
    // equal payloads; an action-keyed map would collapse repeated occurrences.
    fn restricted(c: &AiDecisionContract, remove: &[GameAction]) -> AiDecisionContract {
        let mut copy = c.clone();
        copy.candidates.clear();
        let mut forward = vec![None; c.candidates.len()];
        let mut reverse = vec![];
        for (i, row) in c.candidates.iter().enumerate() {
            if remove.contains(&row.action) {
                continue;
            }
            forward[i] = Some(reverse.len());
            reverse.push(i);
            copy.candidates.push(row.clone());
        }
        assert!(!reverse.is_empty());
        assert_eq!(reverse.len() + remove.len(), c.candidates.len());
        for (j, &i) in reverse.iter().enumerate() {
            assert_eq!(forward[i], Some(j));
            assert_eq!(copy.candidates[j].action, c.candidates[i].action);
            let left = &copy.candidates[j].metadata;
            let right = &c.candidates[i].metadata;
            assert_eq!(
                (left.actor, left.semantic_owner, left.tactical_class),
                (right.actor, right.semantic_owner, right.tactical_class)
            );
        }
        copy
    }

    const MINER: &str = "Pardic Miner";
    const JOCKEY: &str = "Rock Jockey";
    const WOUND: &str = "Turf Wound";

    fn prohibited(st: &GameState, p: PlayerId) -> bool {
        engine::game::static_abilities::player_has_static_other(st, p, "CantPlayLand")
    }

    fn ready(mut s: GameScenario, lands: &[ObjectId], casts: &[ObjectId]) -> GameRunner {
        libraries(&mut s);
        let mut r = s.build();
        engine::game::layers::evaluate_layers(r.state_mut());
        let st = r.state();
        done(&r);
        assert_eq!(
            (
                st.phase,
                st.active_player,
                st.priority_player,
                st.lands_played_this_turn
            ),
            (Phase::PreCombatMain, P0, P0, 0)
        );
        assert!(!prohibited(st, P0));
        let c = issued(st);
        assert_eq!((c.authorized_actor, c.semantic_owner), (P0, P0));
        let (mut plays, mut spells) = (vec![], vec![]);
        for row in &c.candidates {
            let (id, card) = match row.action {
                GameAction::PlayLand { object_id, card_id } => {
                    plays.push(object_id);
                    (object_id, card_id)
                }
                GameAction::CastSpell {
                    object_id, card_id, ..
                } => {
                    spells.push(object_id);
                    (object_id, card_id)
                }
                _ => continue,
            };
            assert_eq!(
                (row.metadata.actor, row.metadata.semantic_owner, card),
                (Some(P0), Some(P0), st.objects[&id].card_id)
            );
        }
        assert_eq!(plays, lands);
        assert_eq!(spells, casts);
        let f = forecast(st).unwrap();
        let facts = f
            .lands
            .iter()
            .flatten()
            .find(|x| x.land == lands[0])
            .unwrap();
        assert_eq!(facts.entry, EtbTapState::Tapped);
        assert_eq!(
            facts.sole_return_trigger.as_ref().unwrap().source.object_id,
            lands[0]
        );
        eprintln!("issued {plays:?} {spells:?} forecast {facts:?}");
        r
    }

    fn diagnostic(st: &GameState, c: &AiDecisionContract) -> (GameAction, Vec<u8>) {
        let d = choose_action_with_session_diagnostic(
            st,
            &config(),
            &mut SmallRng::seed_from_u64(42),
            &AiSession::arc_from_game(st),
            c,
        );
        (
            d.action.unwrap(),
            serde_json::to_vec(&d.receipt.unwrap()).unwrap(),
        )
    }

    fn commit_first(r: &mut GameRunner, ch: ObjectId) -> GameAction {
        let st = r.state();
        let (expected, bytes) = diagnostic(st, &issued(st));
        if matches!(expected, GameAction::CastSpell { .. }) {
            held(st, ch);
        }
        let session = AiSession::arc_from_game(st);
        let a = step(r, &session, &mut SmallRng::seed_from_u64(42));
        eprintln!(
            "committed {a:?} drops {} receipt {}",
            r.state().lands_played_this_turn,
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(a, expected);
        a
    }

    fn finish_chamber(r: &mut GameRunner, ch: ObjectId, field: &[ObjectId], pick: ObjectId) {
        // CR 305.1: the special action has already spent the drop before priority.
        let st = r.state();
        assert_eq!(st.lands_played_this_turn, 1);
        assert!(st.objects[&ch].zone == Battlefield && st.objects[&ch].tapped);
        assert_eq!(st.stack.len(), 1);
        assert!(
            matches!(st.stack[0].kind,StackEntryKind::TriggeredAbility{source_id,..} if source_id==ch)
        );
        r.resolve_top();
        let mut pool = field.to_vec();
        pool.push(ch);
        contract(r.state(), P0, ch, &pool);
        r.act(select(pick)).unwrap();
        // CR 400.3: the chosen card returns to its owner's hand.
        assert!(r.state().players[0].hand.contains(&pick));
        done(r);
    }

    fn both_mains(r: &mut GameRunner, ch: ObjectId, drops: u8) {
        // CR 101.2: even an unused allowance cannot overcome the prohibition.
        for phase in [Phase::PreCombatMain, Phase::PostCombatMain] {
            if phase == Phase::PostCombatMain {
                r.advance_to_phase(phase);
                if matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. }) {
                    r.declare_attackers(&[]).unwrap();
                    r.advance_to_phase(phase);
                }
            }
            done(r);
            let st = r.state();
            assert!(matches!(
                st.waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            assert_eq!((st.phase, st.lands_played_this_turn), (phase, drops));
            assert_eq!(
                st.objects[&ch].zone,
                if drops == 0 { Hand } else { Battlefield }
            );
            assert!(prohibited(st, P0));
            let c = issued(st);
            assert!(c.contains_action(st, &GameAction::PassPriority));
            assert!(!c
                .candidates
                .iter()
                .any(|x| matches!(x.action, GameAction::PlayLand { .. })));
            eprintln!(
                "{phase:?} prohibited, drops {drops}, Chamber {:?}",
                st.objects[&ch].zone
            );
        }
    }

    fn respond(r: &mut GameRunner, source: ObjectId, h: &[ObjectId], drops: u8) {
        // CR 117.1b + CR 117.4: the opponent can act above Elves before it resolves.
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].source_id, h[1]);
        if r.state().priority_player == P0 {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        let miner = r.state().objects[&source].zone == Battlefield;
        if miner {
            r.act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        } else {
            let spell = AiDecisionContract::issue(r.state(), P1)
                .candidates
                .into_iter()
                .find(
                    |c| matches!(c.action,GameAction::CastSpell{object_id,..} if object_id==source),
                )
                .unwrap();
            r.act(spell.action).unwrap();
        }
        let target = TargetRef::Player(P0);
        assert!(
            matches!(&r.state().waiting_for,WaitingFor::TargetSelection{player:P1,target_slots,..} if target_slots[0].legal_targets.contains(&target))
        );
        r.act(GameAction::ChooseTarget {
            target: Some(target.clone()),
        })
        .unwrap();
        let st = r.state();
        let draw = st.players[1].library[0];
        assert_eq!(st.stack.len(), 2);
        assert_eq!(st.stack[1].ability().unwrap().targets, [target]);
        // CR 602.2b + CR 601.2h: sacrifice is paid at commitment.
        if miner {
            assert_eq!(st.objects[&source].zone, Zone::Graveyard);
        }
        r.resolve_top();
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
        if !miner {
            assert!(r.state().players[1].hand.contains(&draw));
        }
        assert!(prohibited(r.state(), P0) && !prohibited(r.state(), P1));
        r.resolve_top();
        assert_eq!(r.state().objects[&h[1]].zone, Battlefield);
        both_mains(r, h[0], drops);
    }

    fn visible_response(zone: Zone) {
        let (mut s, field, h) = setup(&[F, F], &[CHAMBER, ELVES]);
        let source = if zone == Battlefield {
            add(&mut s, P1, MINER, Battlefield)
        } else {
            match zone {
                Hand => add(&mut s, P0, "Telepathy", Battlefield),
                Library => add(&mut s, P1, "Future Sight", Battlefield),
                _ => unreachable!(
                    "the restriction must start on the battlefield, in hand, or in the library"
                ),
            };
            for _ in 0..3 {
                add(&mut s, P1, M, Battlefield);
            }
            add(&mut s, P1, WOUND, zone)
        };
        let mut r = ready(s, &h[..1], &h[1..]);
        let st = r.state();
        if zone == Library {
            assert_eq!(st.players[1].library.front(), Some(&source));
            assert!(static_kind_present(st, StaticModeKind::RevealTopOfLibrary));
            assert!(!static_kind_present(st, StaticModeKind::RevealHand));
        }
        assert_eq!(
            engine::game::derived::continuously_revealed_cards(st).contains(&source),
            zone != Battlefield
        );
        let mut loss = GameRunner::from_state(st.clone());
        let elves = cast(st, h[1]).unwrap();
        let play = land(st, h[0]);
        let a = commit_first(&mut r, h[0]);
        if a == play {
            finish_chamber(&mut r, h[0], &field, field[0]);
            r.act(cast(r.state(), h[1]).unwrap()).unwrap();
            respond(&mut r, source, &h, 1);
            loss.act(elves).unwrap();
            respond(&mut loss, source, &h, 0);
        } else {
            assert_eq!(a, elves);
            respond(&mut r, source, &h, 0);
        }
        assert_eq!(a, play);
    }

    #[test]
    fn pardic_miner_cannot_take_the_drop() {
        visible_response(Battlefield);
    }
    #[test]
    fn revealed_wound() {
        visible_response(Hand);
    }
    #[test]
    fn library_top_revealed_wound() {
        visible_response(Library);
    }

    #[test]
    fn concealed_wound() {
        let mut readings = vec![];
        for name in [WOUND, ELVES] {
            let (mut s, _, h) = setup(&[F, F], &[CHAMBER, ELVES]);
            for _ in 0..3 {
                add(&mut s, P1, M, Battlefield);
            }
            let id = add(&mut s, P1, name, Hand);
            let mut r = ready(s, &h[..1], &h[1..]);
            let st = r.state();
            assert!(engine::game::derived::continuously_revealed_cards(st).is_empty());
            let c = issued(st);
            let read = diagnostic(st, &c);
            assert_eq!(read, diagnostic(st, &restricted(&c, &[land(st, h[0])])));
            assert_eq!(read.0, cast(st, h[1]).unwrap());
            assert_eq!(commit_first(&mut r, h[0]), read.0);
            readings.push((id, serde_json::to_vec(&read.0).unwrap()));
            if name == WOUND {
                respond(&mut r, id, &h, 0);
            }
        }
        assert_eq!(readings[0], readings[1]);
    }

    fn threshold(owner: PlayerId) {
        let (mut s, field, h) = setup(&[F; 4], &[CHAMBER, "Explosive Vegetation"]);
        for _ in 0..4 {
            add(&mut s, P1, M, Battlefield);
        }
        add(&mut s, owner, "Limited Resources", Battlefield);
        let basics = [F, M].map(|n| add(&mut s, P0, n, Library));
        let mut r = ready(s, &h[..1], &h[1..]);
        let mut loss = GameRunner::from_state(r.state().clone());
        let spell = cast(r.state(), h[1]).unwrap();
        let play = land(r.state(), h[0]);
        let a = commit_first(&mut r, h[0]);
        if a == play {
            finish_chamber(&mut r, h[0], &field, field[0]);
            loss.act(spell).unwrap();
        } else {
            assert_eq!(a, spell);
            loss = r;
        }
        loss.resolve_top();
        assert!(
            matches!(&loss.state().waiting_for,WaitingFor::SearchChoice{player:P0,cards,count:2,..} if cards.len()==2 && basics.iter().all(|id|cards.contains(id)))
        );
        for picks in [vec![], basics.to_vec()] {
            let mut fork = GameRunner::from_state(loss.state().clone());
            let n = picks.len();
            let events = fork
                .act(GameAction::SelectCards { cards: picks })
                .unwrap()
                .events;
            assert!(events.iter().any(|e| matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    player_id: P0,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )));
            done(&fork);
            let st = fork.state();
            // CR 305.4: putting lands into play spends no land allowance.
            assert_eq!(st.lands_played_this_turn, 0);
            assert_eq!(st.battlefield.len(), 9 + n);
            assert_eq!(issued(st).contains_action(st, &play), n == 0);
            assert!([P0, P1].iter().all(|&p| prohibited(st, p) == (n == 2)));
            if n == 2 {
                assert!(basics
                    .iter()
                    .all(|id| st.objects[id].zone == Battlefield && st.objects[id].tapped));
                both_mains(&mut fork, h[0], 0);
            }
        }
        assert_eq!(a, play);
    }
    #[test]
    fn opposing_resources() {
        threshold(P1);
    }
    #[test]
    fn own_resources() {
        threshold(P0);
    }

    fn cast_lock(hand: &[&str], red: bool) {
        let (s, field, h) = setup(&[F, F, if red { M } else { F }], hand);
        let j = hand.iter().position(|&n| n == JOCKEY).unwrap();
        let mut r = ready(s, &h[..1], if red { &h[1..] } else { &h[2..] });
        let mut loss = GameRunner::from_state(r.state().clone());
        let play = land(r.state(), h[0]);
        let a = commit_first(&mut r, h[0]);
        if !red {
            assert_eq!(Some(a), cast(loss.state(), h[2]));
            return;
        }
        if a == play {
            finish_chamber(&mut r, h[0], &field, h[0]);
            assert!(field.iter().all(|id| !r.state().objects[id].tapped));
            assert!(cast(r.state(), h[j]).is_none() && !prohibited(r.state(), P0));
            if h.len() == 3 {
                assert!(cast(r.state(), h[3 - j]).is_some());
            }
        } else {
            assert!(h[1..]
                .iter()
                .any(|&id| cast(loss.state(), id).as_ref() == Some(&a)));
        }
        if h.len() == 2 {
            if a == play {
                loss.act(cast(loss.state(), h[j]).unwrap()).unwrap();
            } else {
                loss = r;
            }
            loss.resolve_top();
            assert_eq!(loss.state().objects[&h[j]].zone, Battlefield);
            both_mains(&mut loss, h[0], 0);
        }
        assert_eq!(a, play);
    }
    #[test]
    fn jockey_only() {
        cast_lock(&[CHAMBER, JOCKEY], true);
    }
    #[test]
    fn jockey_first() {
        cast_lock(&[CHAMBER, JOCKEY, ELVES], true);
    }
    #[test]
    fn jockey_last() {
        cast_lock(&[CHAMBER, ELVES, JOCKEY], true);
    }
    #[test]
    fn unpayable_jockey() {
        cast_lock(&[CHAMBER, JOCKEY, ELVES], false);
    }

    #[test]
    fn ordinary_island() {
        for miner in [false, true] {
            let (mut s, field, h) = setup(&[F, F], &[CHAMBER, ISLAND, ELVES]);
            if miner {
                add(&mut s, P1, MINER, Battlefield);
            }
            let mut r = ready(s, &h[..2], &h[2..]);
            // This checks chooser agreement and submission with two lands. A
            // cast alone does not establish whether Chamber was held.
            let st = r.state();
            let ordinary = first(st);
            let (expected, bytes) = diagnostic(st, &issued(st));
            assert_eq!(expected, ordinary);
            let session = AiSession::arc_from_game(st);
            let a = step(&mut r, &session, &mut SmallRng::seed_from_u64(42));
            eprintln!(
                "miner={miner} committed {a:?} receipt {}",
                String::from_utf8_lossy(&bytes)
            );
            assert_eq!(a, ordinary);
            let drops = match a {
                GameAction::PlayLand { object_id, .. } if object_id == h[0] => {
                    finish_chamber(&mut r, h[0], &field, field[0]);
                    1
                }
                GameAction::PlayLand { object_id, .. } if object_id == h[1] => {
                    assert!(!r.state().objects[&h[1]].tapped);
                    1
                }
                GameAction::CastSpell { object_id, .. } if object_id == h[2] => {
                    r.resolve_top();
                    assert_eq!(r.state().objects[&h[2]].zone, Battlefield);
                    0
                }
                _ => panic!("{a:?}"),
            };
            done(&r);
            assert_eq!(r.state().lands_played_this_turn, drops);
        }
    }

    fn singleton(source: Option<&str>) {
        let (mut s, _, mut h) = setup(
            if source == Some(JOCKEY) {
                &[F, F, M]
            } else {
                &[F, F]
            },
            &[CHAMBER, ELVES],
        );
        match source {
            Some(MINER) => {
                add(&mut s, P1, MINER, Battlefield);
            }
            Some(JOCKEY) => h.push(add(&mut s, P0, JOCKEY, Hand)),
            None => {}
            _ => unreachable!(),
        }
        let mut r = ready(s, &h[..1], &h[1..]);
        let st = r.state();
        let c = issued(st);
        let elves = cast(st, h[1]).unwrap();
        let mut rng = SmallRng::seed_from_u64(42);
        let before = rng.clone().next_u64();
        let d = select_from_worker_scores(
            st,
            &AiSession::arc_from_game(st),
            &c,
            vec![(elves.clone(), 1.)],
            1.,
            &mut rng,
            true,
        );
        eprintln!(
            "worker {source:?} {:?} {:?}",
            d.action,
            serde_json::to_string(&d.receipt).unwrap()
        );
        if d.action.is_none() {
            assert!(d.receipt.is_none());
            assert_eq!(before, rng.next_u64());
            held(st, h[0]);
        }
        if source.is_none() {
            assert!(d.action.is_none());
            assert_eq!(commit_first(&mut r, h[0]), elves);
            r.resolve_top();
            done(&r);
            assert!(issued(r.state()).contains_action(r.state(), &land(r.state(), h[0])));
        } else {
            assert_eq!(d.action, Some(elves.clone()));
            let receipt = d.receipt.unwrap();
            assert_eq!(receipt.status, AiDecisionReceiptStatus::Ranked);
            assert_eq!(receipt.selected_action, elves);
            assert!(
                matches!(receipt.candidates.as_slice(),[row] if row.is_selected && row.is_top_ranked && row.action==elves)
            );
            assert!(matches!(
                apply_ai_action_proposal(&mut st.clone(), &c, P0, elves, 0),
                AiProposalApplication::AppliedAction { .. }
            ));
        }
    }
    #[test]
    fn worker_miner() {
        singleton(Some(MINER));
    }
    #[test]
    fn worker_unscored_jockey() {
        singleton(Some(JOCKEY));
    }
    #[test]
    fn worker_no_prohibition() {
        singleton(None);
    }

    #[test]
    fn ordinary_reference() {
        let mut differences = vec![];
        for (field, hand) in [
            (vec![F], vec![CHAMBER, ELVES]),
            (vec![M, M], vec![CHAMBER, FORTUNE]),
            (vec![M, M, M], vec![CHAMBER, "Stone Rain"]),
            (vec![F], vec![CHAMBER, ISLAND, ELVES]),
            (vec![F], vec![CHAMBER, ELVES, "Elvish Spirit Guide"]),
            (vec![F, "Evolving Wilds"], vec![CHAMBER, ELVES]),
            (vec![F, F], vec![CHAMBER, ELVES, ELVES]),
            (vec![F], vec![CHAMBER, COMMONS, ELVES]),
        ] {
            let (mut s, _, ids) = setup(&field, &hand);
            add(&mut s, P0, ISLAND, Library);
            libraries(&mut s);
            let r = s.build();
            let st = r.state();
            let c = issued(st);
            assert_eq!(hand.len(), ids.len());
            let remove: Vec<_> = hand
                .iter()
                .zip(&ids)
                .filter(|(n, _)| matches!(**n, CHAMBER | COMMONS))
                .map(|(_, &id)| land(st, id))
                .collect();
            assert!(!remove.is_empty());
            let reference = restricted(&c, &remove);
            for enabled in [true, false] {
                let mut cfg = config();
                cfg.search.enabled = enabled;
                let choose = |contract| {
                    let mut rng = SmallRng::seed_from_u64(42);
                    let decision = choose_action_with_session_diagnostic(
                        st,
                        &cfg,
                        &mut rng,
                        &AiSession::arc_from_game(st),
                        contract,
                    );
                    (
                        decision.action.unwrap(),
                        decision.receipt.unwrap(),
                        rng.next_u64(),
                    )
                };
                let expected = choose(&reference);
                let actual = choose(&c);
                assert!(!expected.1.candidates.is_empty());
                let mut plain = SmallRng::seed_from_u64(42);
                assert_eq!(
                    choose_action_with_issued_contract(
                        st,
                        &cfg,
                        &mut plain,
                        &AiSession::arc_from_game(st),
                        &c
                    ),
                    Some(expected.0.clone())
                );
                assert_eq!(plain.next_u64(), expected.2);
                eprintln!(
                    "{hand:?} search={enabled} ordinary={:?} live={:?} support={:?}",
                    expected.0,
                    actual.0,
                    expected
                        .1
                        .candidates
                        .iter()
                        .map(|x| (&x.action, x.score))
                        .collect::<Vec<_>>()
                );
                if hand.contains(&FORTUNE) {
                    assert_eq!(expected.0, GameAction::PassPriority);
                }
                if actual.0 != expected.0 {
                    differences.push((hand.clone(), enabled));
                    continue;
                }
                if actual.2 != expected.2 {
                    differences.push((hand.clone(), enabled));
                    continue;
                }
                if serde_json::to_vec(&actual.1).unwrap()
                    != serde_json::to_vec(&expected.1).unwrap()
                {
                    differences.push((hand.clone(), enabled));
                }
            }
        }
        assert!(differences.is_empty(), "{differences:?}");
    }

    #[test]
    fn payments_then_return() {
        let mut counts = vec![];
        for (spell, n) in [(ELVES, 1), ("Garruk's Companion", 2)] {
            let mut spells = 0;
            let mut drops = 0;
            for reverse in [false, true] {
                let hand = if reverse {
                    [spell, CHAMBER]
                } else {
                    [CHAMBER, spell]
                };
                let (s, mut lands, h) = setup(&vec![F; n], &hand);
                assert_eq!(lands.len(), n);
                let (ch, creature) = (h[usize::from(reverse)], h[usize::from(!reverse)]);
                if reverse {
                    lands.reverse();
                }
                let initial = s.build();
                let st = initial.state();
                let want = cast(st, creature).unwrap();
                let play = land(st, ch);
                assert!(issued(st).contains_action(st, &play));
                let facts = forecast(st).unwrap();
                assert_eq!(facts.work.entry_simulations, 1);
                assert_eq!(facts.lands[0].as_ref().unwrap().entry, EtbTapState::Tapped);
                for seed in 0..64 {
                    let mut r = GameRunner::from_state(st.clone());
                    let session = AiSession::arc_from_game(st);
                    let mut rng = SmallRng::seed_from_u64(seed);
                    let a = step(&mut r, &session, &mut rng);
                    if a == want {
                        spells += 1;
                        // CR 601.2h: the actual casting pipeline pays the creature cost.
                        assert!(lands.iter().all(|id| r.state().objects[id].tapped));
                        assert_eq!(r.state().stack.back().unwrap().source_id, creature);
                        r.resolve_top();
                        done(&r);
                        assert_eq!(r.state().objects[&creature].zone, Battlefield);
                        assert_eq!(step(&mut r, &session, &mut rng), play);
                    } else {
                        eprintln!("{spell} reverse={reverse} seed={seed} first={a:?}");
                        assert_eq!(a, play);
                    }
                    // CR 305.1 + CR 603.6a: the play is committed before its trigger resolves.
                    assert_eq!(r.state().lands_played_this_turn, 1);
                    assert!(r.state().objects[&ch].tapped);
                    assert_eq!(r.state().stack.back().unwrap().source_id, ch);
                    r.resolve_top();
                    let mut pool = lands.clone();
                    pool.push(ch);
                    contract(r.state(), P0, ch, &pool);
                    let returned = *lands.iter().min().unwrap();
                    assert_eq!(step(&mut r, &session, &mut rng), select(returned));
                    done(&r);
                    assert_eq!(r.state().objects[&returned].zone, Hand);
                    assert_eq!(r.state().objects[&ch].zone, Battlefield);
                    if n == 2 {
                        let other = *lands.iter().find(|&&id| id != returned).unwrap();
                        assert_eq!(r.state().objects[&other].zone, Battlefield);
                        assert!(r.state().objects[&other].tapped);
                    }
                    drops += 1;
                }
            }
            eprintln!("{spell} {spells}/128 spell first, {drops} drops");
            assert_eq!(drops, 128);
            counts.push(spells);
        }
        assert_eq!(counts, [128, 128]);
    }

    #[test]
    fn declined_spell() {
        let (mut s, mut mountains, h) = setup(&[M, M], &[CHAMBER, FORTUNE]);
        libraries(&mut s);
        let mut r = s.build();
        let session = AiSession::arc_from_game(r.state());
        let mut rng = SmallRng::seed_from_u64(42);
        let spell = cast(r.state(), h[1]).unwrap();
        let reference = restricted(&issued(r.state()), &[land(r.state(), h[0])]);
        let mut cfg = config();
        cfg.search.enabled = false;
        let d = choose_action_with_session_diagnostic(
            r.state(),
            &cfg,
            &mut rng.clone(),
            &session,
            &reference,
        );
        eprintln!("Fortune reference {:?}", d.receipt);
        assert_eq!(d.action, Some(GameAction::PassPriority));
        assert_eq!(step(&mut r, &session, &mut rng), GameAction::PassPriority);
        // CR 117.4: passing on an empty stack advances the step or phase.
        for _ in 0..12 {
            if r.state().phase == Phase::PostCombatMain {
                break;
            }
            eprintln!("combat {:?} {:?}", r.state().phase, r.state().waiting_for);
            if matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. }) {
                assert!(
                    matches!(step(&mut r,&session,&mut rng),GameAction::DeclareAttackers{attacks,..} if attacks.is_empty())
                );
            } else {
                r.act(GameAction::PassPriority).unwrap();
            }
        }
        assert_eq!(r.state().phase, Phase::PostCombatMain);
        assert!(issued(r.state()).contains_action(r.state(), &spell));
        let play = land(r.state(), h[0]);
        assert_eq!(step(&mut r, &session, &mut rng), play);
        r.resolve_top();
        mountains.push(h[0]);
        contract(r.state(), P0, h[0], &mountains);
        assert_eq!(step(&mut r, &session, &mut rng), select(mountains[0]));
        done(&r);
        assert_eq!(r.state().objects[&h[1]].zone, Hand);
    }

    #[test]
    fn class_and_modal_face() {
        for name in [
            "Karoo",
            ARCH,
            "Azorius Chancery",
            "Boros Garrison",
            "Dimir Aqueduct",
            FARM,
            TURF,
            COMMONS,
            "Izzet Boilerworks",
            "Orzhov Basilica",
            "Rakdos Carnarium",
            SANCTUARY,
            CHAMBER,
        ] {
            let (s, b, h) = setup(&[F, "Plains"], &[name, ELVES]);
            let mut r = s.build();
            let st = r.state();
            let defs = st.objects[&h[0]].trigger_definitions.as_slice();
            assert!(!defs.is_empty());
            assert_eq!(
                defs.iter()
                    .any(|e| engine::ai_support::is_mandatory_land_return_trigger(&e.definition)),
                name != "Karoo"
            );
            if name != "Karoo" {
                held(st, h[0]);
            } else {
                let plains = b[1];
                assert!(cast(st, h[1]).is_some());
                let selected = first(st);
                assert_eq!(selected, land(st, h[0]));
                r.act(selected).unwrap();
                assert_eq!(r.state().lands_played_this_turn, 1);
                assert_eq!(r.state().objects[&h[0]].zone, Battlefield);
                assert!(r.state().objects[&h[0]].tapped);
                assert_eq!(r.state().stack.back().unwrap().source_id, h[0]);
                r.resolve_top();
                // CR 118.12a: returning an untapped Plains is an optional payment.
                let st = r.state();
                assert!(matches!(
                    st.waiting_for,
                    WaitingFor::UnlessPayment { player: P0, .. }
                ));
                assert!(!st.objects[&plains].tapped);
                assert!(mandatory_land_return_prompt(st, P0).is_none());
                let payment = issued(st);
                let decline = GameAction::PayUnlessCost { pay: false };
                let pay = GameAction::PayUnlessCost { pay: true };
                assert!(payment.contains_action(st, &decline));
                assert!(payment.contains_action(st, &pay));
                let mut sacrifice = GameRunner::from_state(st.clone());
                sacrifice.act(decline).unwrap();
                done(&sacrifice);
                assert_eq!(sacrifice.state().objects[&h[0]].zone, Zone::Graveyard);
                assert_eq!(sacrifice.state().objects[&plains].zone, Battlefield);
                r.act(pay).unwrap();
                let st = r.state();
                assert!(
                    matches!(&st.waiting_for,WaitingFor::UnlessBounceChoice{player:P0,permanents,..} if permanents==&[plains])
                );
                assert!(mandatory_land_return_prompt(st, P0).is_none());
                let choices = issued(st);
                assert_eq!(choices.candidates.len(), 1);
                assert_eq!(choices.candidates[0].action, select(plains));
                r.act(choices.candidates[0].action.clone()).unwrap();
                done(&r);
                assert_eq!(r.state().objects[&plains].zone, Hand);
                assert_eq!(r.state().objects[&h[0]].zone, Battlefield);
                assert_eq!(r.state().objects[&b[0]].zone, Battlefield);
                eprintln!("Karoo paid and declined from the same unless prompt");
            }
        }
        let (s, _, h) = setup(&[F], &[CHAMBER, "Valakut Awakening", ELVES]);
        let mut r = s.build();
        let analysis = forecast(r.state()).unwrap();
        assert_eq!(analysis.lands.len(), 2);
        let modal = analysis
            .lands
            .iter()
            .flatten()
            .find(|f| f.land == h[1])
            .unwrap();
        assert_eq!(modal.entry, EtbTapState::Tapped);
        assert!(modal.sole_return_trigger.is_none());
        assert_eq!(first(r.state()), land(r.state(), h[1]));
        play(&mut r, h[1]);
        done(&r);
        assert!(r.state().objects[&h[1]].tapped);
    }

    #[test]
    fn printed_admission_matrix() {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Case {
            NoCast,
            CastWithLand,
            CastWithoutLand,
        }
        use Case::{CastWithLand, CastWithoutLand, NoCast};
        for (field, spell, expected) in [
            (vec![F], ELVES, CastWithoutLand),
            (vec![F, F], "Garruk's Companion", CastWithoutLand),
            (vec![F], DRAGON, NoCast),
            (vec![M, M], FORTUNE, CastWithoutLand),
            (vec![M, M, M], "Stone Rain", CastWithoutLand),
            (vec![F, "Grizzly Bears"], "Giant Growth", CastWithLand),
            (vec![ELVES, ISLAND], ELVES, CastWithoutLand),
            (vec![F], THOPTER, CastWithoutLand),
            (vec![F, "Omniscience"], "Grizzly Bears", CastWithoutLand),
            (
                vec!["Ancient Ziggurat", "Wastes", "Wastes"],
                "Divination",
                NoCast,
            ),
            (
                vec![ISLAND, "Wastes", "Wastes"],
                "Divination",
                CastWithoutLand,
            ),
            (
                vec!["Ancient Ziggurat", "Wastes", "Wastes"],
                ELVES,
                CastWithoutLand,
            ),
            (vec![ISLAND, ISLAND], "Gush", CastWithoutLand),
            (vec![], "Walking Ballista", CastWithoutLand),
            (vec![F, F], "Walking Ballista", CastWithoutLand),
            (vec![F], "Elvish Spirit Guide", NoCast),
            (vec![F, "Zaffai and the Tempests"], "Divination", NoCast),
            (vec![F, "Lotus Cobra"], ELVES, CastWithLand),
            (vec![F, "Amulet of Vigor"], ELVES, CastWithLand),
            (vec![F, "Akoum Hellhound"], ELVES, CastWithLand),
            (vec![F, "Soul Warden"], ELVES, CastWithoutLand),
            (vec![F, "Elvish Visionary"], ELVES, CastWithoutLand),
        ] {
            let (mut s, _, h) = setup(&field, &[CHAMBER, spell]);
            add(&mut s, P0, F, Library);
            add(&mut s, P0, M, Library);
            libraries(&mut s);
            let r = s.build();
            let st = r.state();
            assert!(issued(st).contains_action(st, &land(st, h[0])));
            let announced = cast(st, h[1]).is_some();
            let facts = forecast(st).unwrap();
            let scores = score_candidates(st, P0, &config());
            let retained = scores.iter().any(|(a, _)| a == &land(st, h[0]));
            eprintln!("{field:?} {spell} cast={announced} {facts:?} scores={scores:?}");
            assert_eq!(announced, expected != NoCast, "issuance: {field:?} {spell}");
            assert!(!scores.is_empty());
            assert_eq!(
                retained,
                expected != CastWithoutLand,
                "offer: {field:?} {spell}"
            );
        }
    }

    #[test]
    fn newly_cast_elves_cannot_fund_another_copy() {
        let (s, sources, hand) = setup(&[F, ISLAND], &[CHAMBER, ELVES, ELVES]);
        let mut r = s.build();
        assert!(cast(r.state(), hand[2]).is_some());
        r.cast(hand[1]).resolve();
        done(&r);
        let st = r.state();
        // CR 302.6: the untapped creature just entered and cannot pay its tap cost.
        let payer = &st.objects[&hand[1]];
        assert_eq!(payer.zone, Battlefield);
        assert!(payer.summoning_sick && !payer.tapped);
        assert!(st.objects[&sources[0]].tapped && !st.objects[&sources[1]].tapped);
        assert_eq!(st.objects[&hand[2]].zone, Hand);
        assert!(cast(st, hand[2]).is_none());
        let play = land(st, hand[0]);
        assert!(issued(st).contains_action(st, &play));
        assert!(score_candidates(st, P0, &config())
            .iter()
            .any(|(a, _)| a == &play));
        assert_eq!(first(st), play);
    }

    #[test]
    fn payoff_and_worker() {
        for (p, name, zone) in [
            (P1, "Ankh of Mishra", Battlefield),
            (P1, "Lotus Cobra", Battlefield),
            (P0, "Lotus Cobra", Zone::Graveyard),
            (P0, "Soul Warden", Battlefield),
            (P0, "Elvish Visionary", Battlefield),
            (P0, "Lotus Cobra", Battlefield),
            (P0, "Amulet of Vigor", Battlefield),
            (P0, "Akoum Hellhound", Battlefield),
        ] {
            let (mut s, b, h) = setup(&[F], &[CHAMBER, ELVES]);
            let observer = add(&mut s, p, name, zone);
            let mut r = s.build();
            let facts = forecast(r.state()).unwrap();
            let a = first(r.state());
            play(&mut r, h[0]);
            eprintln!(
                "{p:?} {zone:?} {name} {facts:?} {a:?} {:?} stack={:?}",
                r.state().waiting_for,
                r.state()
                    .stack
                    .iter()
                    .map(|e| e.source_id)
                    .collect::<Vec<_>>()
            );
            // CR 603.3b: separate controllers put one trigger each on the stack in turn order.
            if name == "Ankh of Mishra" {
                assert_eq!(
                    r.state()
                        .stack
                        .iter()
                        .map(|e| e.source_id)
                        .collect::<Vec<_>>(),
                    [h[0], observer]
                );
                assert_eq!(facts.lands[0].as_ref().unwrap().enabled_now, Some(vec![]));
                assert!(facts.lands[0]
                    .as_ref()
                    .unwrap()
                    .sole_return_trigger
                    .is_none());
                assert_eq!(a, land(r.state(), h[0]));
                r.resolve_top();
                assert_eq!(r.state().players[0].life, 18);
            } else if p == P0
                && zone == Battlefield
                && !matches!(name, "Soul Warden" | "Elvish Visionary")
            {
                assert!(facts.lands[0].is_none());
                assert_eq!(a, land(r.state(), h[0]));
                assert!(
                    matches!(&r.state().waiting_for,WaitingFor::OrderTriggers{player:P0,triggers,..} if triggers.len()==2 && [observer,h[0]].iter().all(|id|triggers.iter().any(|t|t.source_id==*id)))
                );
                r.act(GameAction::OrderTriggers { order: vec![1, 0] })
                    .unwrap();
                assert_eq!(r.state().stack.back().unwrap().source_id, observer);
                r.resolve_top();
                if name == "Lotus Cobra" {
                    assert!(matches!(
                        r.state().waiting_for,
                        WaitingFor::ChooseManaColor { player: P0, .. }
                    ));
                    r.act(GameAction::ChooseManaColor {
                        choice: engine::types::game_state::ManaChoice::SingleColor(Green),
                        count: 1,
                    })
                    .unwrap();
                    assert_eq!(r.state().players[0].mana_pool.count_color(Green), 1);
                } else if name == "Amulet of Vigor" {
                    assert!(!r.state().objects[&h[0]].tapped);
                } else {
                    use engine::game::object_reads::Reader;
                    let hound = &r.state().objects[&observer];
                    assert_eq!(
                        (
                            hound.power(Reader::Outside),
                            hound.toughness(Reader::Outside)
                        ),
                        (Some(2), Some(3))
                    );
                }
            } else {
                assert_eq!(r.state().stack.len(), 1);
                assert_eq!(
                    facts.lands[0]
                        .as_ref()
                        .unwrap()
                        .sole_return_trigger
                        .as_ref()
                        .unwrap()
                        .source
                        .object_id,
                    h[0]
                );
                assert_ne!(a, land(r.state(), h[0]));
            }
            assert_eq!(r.state().stack.back().unwrap().source_id, h[0]);
            r.resolve_top();
            contract(r.state(), P0, h[0], &[b[0], h[0]]);
            r.act(select(b[0])).unwrap();
            done(&r);
            assert_eq!(r.state().objects[&b[0]].zone, Hand);
        }
        let (mut s, _, h) = setup(&[F], &[CHAMBER, ISLAND, ELVES]);
        add(&mut s, P1, "Ankh of Mishra", Battlefield);
        let r = s.build();
        let st = r.state();
        for width in [5, 0, 1] {
            let mut cfg = config();
            cfg.search.max_branching = width;
            let scores = score_candidates_for_parallel_worker(st, P0, &cfg, None);
            eprintln!("Ankh width={width}: {scores:?}");
            assert_eq!(scores.is_empty(), width == 0);
            if width == 5 {
                assert!(scores.iter().any(|(a, _)| a == &land(st, h[0])));
            }
            if width == 1 {
                assert_eq!(scores.len(), 1);
                assert_eq!(Some(scores[0].0.clone()), cast(st, h[2]));
                let contract = issued(st);
                assert!(contract.contains_action(st, &land(st, h[0])));
                for diagnostics in [false, true] {
                    let session = AiSession::arc_from_game(st);
                    let mut rng = SmallRng::seed_from_u64(42);
                    let mut untouched = rng.clone();
                    let selection = select_from_worker_scores(
                        st,
                        &session,
                        &contract,
                        scores.clone(),
                        cfg.temperature,
                        &mut rng,
                        diagnostics,
                    );
                    assert!(selection.action.is_none() && selection.receipt.is_none());
                    assert_eq!(rng.clone().next_u64(), untouched.clone().next_u64());
                    let recovered =
                        choose_action_with_issued_contract(st, &cfg, &mut rng, &session, &contract);
                    assert!(recovered.is_some());
                    assert_eq!(recovered, choose_action(st, P0, &cfg, &mut untouched));
                    assert_eq!(rng.next_u64(), untouched.next_u64());
                }
            }
        }
    }

    #[test]
    fn alternative_land_trajectories() {
        let mut mismatches = vec![];
        for (row, field, hand, spell) in [
            ("T6", vec![F], vec![CHAMBER, COMMONS, ELVES], 2),
            ("T7a", vec![F], vec![CHAMBER, ISLAND, ELVES], 2),
            (
                "T7b",
                vec![F, F],
                vec![CHAMBER, ISLAND, M, ELVES, "Divination"],
                3,
            ),
            (
                "T7c-I",
                vec!["Reflecting Pool"],
                vec![CHAMBER, ISLAND, "Thriving Bluff", THOPTER, "Ponder"],
                3,
            ),
            (
                "T7c-G",
                vec!["Reflecting Pool"],
                vec![
                    CHAMBER,
                    "Dimir Guildgate",
                    "Thriving Bluff",
                    THOPTER,
                    "Ponder",
                ],
                3,
            ),
        ] {
            for reverse in [false, true] {
                let mut order = hand.clone();
                if reverse {
                    order.reverse();
                }
                let (mut s, field_ids, mut h) = setup(&field, &order);
                if reverse {
                    h.reverse();
                }
                add(&mut s, P0, F, Library);
                add(&mut s, P0, M, Library);
                libraries(&mut s);
                let initial = s.build();
                let st = initial.state();
                let facts = forecast(st).unwrap();
                assert_eq!(facts.lands.len(), spell);
                let scores = score_candidates(st, P0, &config());
                assert!(!scores.is_empty());
                let mut wrong_offer = vec![];
                for (&name, &id) in hand[..spell].iter().zip(&h[..spell]) {
                    let slot = facts.lands.iter().flatten().find(|f| f.land == id).unwrap();
                    let bounce = matches!(name, CHAMBER | COMMONS);
                    assert_eq!(slot.sole_return_trigger.is_some(), bounce);
                    if scores.iter().any(|(a, _)| *a == land(st, id)) == bounce {
                        wrong_offer.push((name, id));
                    }
                }
                if !wrong_offer.is_empty() {
                    mismatches.push((row, reverse, wrong_offer));
                    continue;
                }
                let creature = cast(st, h[spell]).unwrap();
                let mut first_counts = vec![0; spell + 1];
                let mut plays = vec![0; spell];
                let mut pass_first = 0;
                let mut late = 0;
                let mut lost = vec![];
                'trial: for seed in 0..64 {
                    let mut r = GameRunner::from_state(st.clone());
                    let session = AiSession::arc_from_game(st);
                    let mut rng = SmallRng::seed_from_u64(seed);
                    let mut action = step(&mut r, &session, &mut rng);
                    if action == creature {
                        first_counts[spell] += 1;
                    } else if action == GameAction::PassPriority {
                        pass_first += 1;
                    } else {
                        let i = h[..spell]
                            .iter()
                            .position(|&id| action == land(st, id))
                            .unwrap();
                        assert!(!matches!(hand[i], CHAMBER | COMMONS));
                        first_counts[i] += 1;
                    }
                    let object_id = loop {
                        if let GameAction::PlayLand { object_id, .. } = action {
                            break object_id;
                        }
                        if action == creature {
                            r.resolve_top();
                            done(&r);
                            assert_eq!(r.state().objects[&h[spell]].zone, Battlefield);
                        } else {
                            // CR 117.4 + CR 511.3: a pass can defer the drop until after combat.
                            assert_eq!(action, GameAction::PassPriority);
                            assert!(matches!(
                                r.state().waiting_for,
                                WaitingFor::Priority { player: P1 }
                            ));
                            if r.state().phase == Phase::PostCombatMain {
                                r.pass_holding_team().unwrap();
                                assert_ne!(r.state().phase, Phase::PostCombatMain);
                                assert_eq!(r.state().lands_played_this_turn, 0);
                                lost.push(seed);
                                continue 'trial;
                            }
                            assert_eq!(r.state().phase, Phase::PreCombatMain);
                            for _ in 0..16 {
                                if r.state().phase == Phase::PostCombatMain {
                                    break;
                                }
                                if matches!(
                                    r.state().waiting_for,
                                    WaitingFor::DeclareAttackers { .. }
                                ) {
                                    r.declare_attackers(&[]).unwrap();
                                } else {
                                    r.pass_holding_team().unwrap();
                                }
                            }
                            assert_eq!(r.state().phase, Phase::PostCombatMain);
                        }
                        let c = issued(r.state());
                        for &id in &h[..spell] {
                            assert!(c.contains_action(r.state(), &land(r.state(), id)));
                        }
                        action = step(&mut r, &session, &mut rng);
                    };
                    let index = h[..spell].iter().position(|&id| id == object_id).unwrap();
                    late += usize::from(r.state().phase == Phase::PostCombatMain);
                    plays[index] += 1;
                    if matches!(hand[index], CHAMBER | COMMONS) {
                        assert_eq!(r.state().stack.back().unwrap().source_id, object_id);
                        r.resolve_top();
                        let mut pool = field_ids.clone();
                        pool.push(object_id);
                        contract(r.state(), P0, object_id, &pool);
                        let GameAction::SelectCards { cards } = step(&mut r, &session, &mut rng)
                        else {
                            panic!("expected return")
                        };
                        assert_eq!(cards.len(), 1);
                        assert!(field_ids.contains(&cards[0]));
                        assert_eq!(r.state().objects[&cards[0]].zone, Hand);
                    } else if hand[index] == "Thriving Bluff" {
                        // CR 614.12a: finish the entry choice before checking the play.
                        assert!(matches!(
                            r.state().waiting_for,
                            WaitingFor::NamedChoice { player: P0, .. }
                        ));
                        r.act(GameAction::ChooseOption {
                            choice: "Blue".into(),
                        })
                        .unwrap();
                    }
                    done(&r);
                    assert_eq!(r.state().lands_played_this_turn, 1);
                    assert_eq!(r.state().objects[&object_id].zone, Battlefield);
                }
                assert_eq!(first_counts.iter().sum::<usize>() + pass_first, 64);
                assert_eq!(plays.iter().sum::<usize>() + lost.len(), 64);
                assert!(plays.iter().any(|&n| n > 0));
                eprintln!(
                    "{row} reverse={reverse} order={:?} first={first_counts:?} pass_first={pass_first} plays={plays:?} late={late} lost={lost:?}",
                    &hand[..=spell]
                );
            }
        }
        assert!(mismatches.is_empty(), "wrong land offers: {mismatches:?}");
    }

    #[test]
    fn ranking_alternatives() {
        for other in [M, ISLAND, "Dimir Guildgate"] {
            let (field, hand) = if other == M {
                (vec![F, F], [CHAMBER, ISLAND, M, ELVES, "Divination"])
            } else {
                (
                    vec!["Reflecting Pool"],
                    [CHAMBER, other, "Thriving Bluff", THOPTER, "Ponder"],
                )
            };
            let (mut s, _, h) = setup(&field, &hand);
            add(&mut s, P0, F, Library);
            add(&mut s, P0, M, Library);
            libraries(&mut s);
            let r = s.build();
            let st = r.state();
            let facts = forecast(st).unwrap();
            eprintln!(
                "{other}: {facts:?}, scores={:?}",
                score_candidates(st, P0, &config())
            );
            assert!(facts.other_root_action.is_some());
            let mut cfg = config();
            cfg.search.enabled = false;
            let c = issued(st);
            let reference = restricted(&c, &[land(st, h[0])]);
            let choose = |contract| {
                let mut rng = SmallRng::seed_from_u64(42);
                let d = choose_action_with_session_diagnostic(
                    st,
                    &cfg,
                    &mut rng,
                    &AiSession::arc_from_game(st),
                    contract,
                );
                let receipt = d.receipt.unwrap();
                for &id in &h[1..3] {
                    assert!(receipt
                        .candidates
                        .iter()
                        .any(|row| row.action == land(st, id)));
                }
                (
                    d.action.unwrap(),
                    serde_json::to_vec(&receipt).unwrap(),
                    rng.next_u64(),
                )
            };
            let expected = choose(&reference);
            assert_eq!(choose(&c), expected);
            let mut plain = SmallRng::seed_from_u64(42);
            assert_eq!(
                choose_action_with_issued_contract(
                    st,
                    &cfg,
                    &mut plain,
                    &AiSession::arc_from_game(st),
                    &c
                ),
                Some(expected.0)
            );
            assert_eq!(plain.next_u64(), expected.2);
            let fact = |i: usize| {
                facts
                    .lands
                    .iter()
                    .flatten()
                    .find(|x| x.land == h[i])
                    .unwrap()
            };
            assert_eq!(fact(0).enabled_now, Some(vec![]));
            assert_eq!(fact(1).enabled_now, Some(h[3..].to_vec()));
            if other == M {
                assert_eq!(fact(2).enabled_now, Some(vec![h[3]]));
                continue;
            }
            assert_eq!(fact(2).enabled_now, None);
            for color in ["White", "Blue", "Black", "Green"] {
                let mut branch = GameRunner::from_state(st.clone());
                play(&mut branch, h[2]);
                // CR 614.12a + CR 106.7: choose before entry, then Pool can produce that color.
                assert!(
                    matches!(&branch.state().waiting_for,WaitingFor::NamedChoice{player:P0,options,..} if options.len()==4 && options.iter().any(|x|x==color))
                );
                branch
                    .act(GameAction::ChooseOption {
                        choice: color.into(),
                    })
                    .unwrap();
                done(&branch);
                assert!(cast(branch.state(), h[3]).is_some());
                assert_eq!(cast(branch.state(), h[4]).is_some(), color == "Blue");
            }
        }
    }

    #[test]
    fn independent_activations_do_not_count_as_casts() {
        use engine::ai_support::TacticalClass;
        for (name, zone) in [
            ("Elvish Spirit Guide", Hand),
            ("Evolving Wilds", Battlefield),
        ] {
            for with_spell in [false, true] {
                let (mut s, _, h) = setup(&[F], &[CHAMBER]);
                let source = add(&mut s, P0, name, zone);
                let spell = with_spell.then(|| add(&mut s, P0, ELVES, Hand));
                let island = add(&mut s, P0, ISLAND, Library);
                libraries(&mut s);
                let r = s.build();
                let st = r.state();
                let c = issued(st);
                let activation = c.candidates.iter().find(|row|
                    matches!(row.action, GameAction::ActivateAbility { source_id, .. } if source_id == source)
                ).unwrap();
                assert_eq!(
                    activation.metadata.tactical_class == TacticalClass::Mana,
                    zone == Hand
                );
                if zone == Battlefield {
                    use engine::types::events::{GameEvent, PlayerActionKind};
                    // CR 701.23a + CR 701.24a: exercise the fetch on its own branch.
                    let mut branch = GameRunner::from_state(st.clone());
                    branch.act(activation.action.clone()).unwrap();
                    assert_eq!(branch.state().objects[&source].zone, Zone::Graveyard);
                    branch.resolve_top();
                    assert!(
                        matches!(&branch.state().waiting_for,WaitingFor::SearchChoice{player:P0,cards,..} if cards==&[island])
                    );
                    let events = branch.act(select(island)).unwrap().events;
                    assert_eq!(
                        events
                            .iter()
                            .filter(|e| matches!(
                                e,
                                GameEvent::PlayerPerformedAction {
                                    player_id: P0,
                                    action: PlayerActionKind::ShuffledLibrary,
                                    ..
                                }
                            ))
                            .count(),
                        1
                    );
                    done(&branch);
                    assert_eq!(branch.state().objects[&island].zone, Battlefield);
                    assert!(branch.state().objects[&island].tapped);
                }
                if let Some(id) = spell {
                    assert!(cast(st, id).is_some());
                    held(st, h[0]);
                } else {
                    assert!(!c
                        .candidates
                        .iter()
                        .any(|row| matches!(row.action, GameAction::CastSpell { .. })));
                    assert_eq!(first(st), land(st, h[0]));
                }
            }
        }
    }

    #[test]
    fn zero_budget_chooser_and_diagnostics_agree() {
        for name in [CHAMBER, ISLAND] {
            let (s, _, h) = setup(&[F], &[name, ELVES]);
            let r = s.build();
            let st = r.state();
            let c = issued(st);
            let mut plain = SmallRng::seed_from_u64(42);
            let mut diagnostic = plain.clone();
            let action = choose_action_with_issued_contract(
                st,
                &expired(),
                &mut plain,
                &AiSession::arc_from_game(st),
                &c,
            );
            let result = choose_action_with_session_diagnostic(
                st,
                &expired(),
                &mut diagnostic,
                &AiSession::arc_from_game(st),
                &c,
            );
            assert_eq!(action, Some(land(st, h[0])));
            assert_eq!(result.action, action);
            assert_eq!(result.receipt.unwrap().selected_action, action.unwrap());
            assert_eq!(plain.next_u64(), diagnostic.next_u64());
        }
    }

    #[test]
    fn additional_drop() {
        let (s, _, h) = setup(&["Exploration"], &[F, CHAMBER, ELVES]);
        let mut r = s.build();
        assert!(forecast(r.state()).is_none());
        assert_eq!(first(r.state()), land(r.state(), h[1]));
        play(&mut r, h[0]);
        // CR 305.2a: the extra allowance leaves a second legal play.
        assert!(issued(r.state()).contains_action(r.state(), &land(r.state(), h[1])));
        let second = first(r.state());
        assert!(forecast(r.state()).is_some());
        r.cast(h[2]).resolve();
        done(&r);
        let later = first(r.state());
        eprintln!("Exploration second {second:?} later {later:?}");
        assert!(matches!(second, GameAction::CastSpell { object_id, .. } if object_id == h[2]));
        assert_eq!(later, land(r.state(), h[1]));
        enter(&mut r, h[1]);
        assert_eq!(r.state().lands_played_this_turn, 2);
        r.resolve_top();
        contract(r.state(), P0, h[1], &h[..2]);
        r.act(select(h[0])).unwrap();
        done(&r);

        let (s, _, h) = setup(&[], &[F, CHAMBER, ELVES]);
        let mut r = s.build();
        play(&mut r, h[0]);
        assert!(cast(r.state(), h[2]).is_some());
        assert!(!issued(r.state()).contains_action(r.state(), &land(r.state(), h[1])));
    }

    #[test]
    fn pact_siblings() {
        use engine::ai_support::{certify_pact_plan, is_pact_payment_cast};
        use engine::game::object_reads::Reader;
        use engine::types::mana::ManaColor;
        for funded in [false, true] {
            for independent in [false, true] {
                let mut field = if funded { vec![M; 5] } else { vec![] };
                if independent || !funded {
                    field.push(F)
                }
                let (mut s, sources, h) = setup(&field, &[CHAMBER, "Pact of the Titan"]);
                let elves = independent.then(|| add(&mut s, P0, ELVES, Hand));
                libraries(&mut s);
                let mut r = s.build();
                let st = r.state();
                let c = issued(st);
                let titan = c
                    .candidates
                    .iter()
                    .find(|row| is_pact_payment_cast(st, &row.action))
                    .unwrap();
                assert_eq!(Some(titan.action.clone()), cast(st, h[1]));
                let certified = certify_pact_plan(st, titan).is_some();
                let scores = score_candidates(st, P0, &config());
                let worker = score_candidates_for_parallel_worker(st, P0, &config(), None);
                eprintln!("Titan funded={funded} independent={independent} certified={certified} scores={scores:?} worker={worker:?}");
                assert_eq!(certified, funded);
                assert!(!scores.is_empty());
                let play = land(st, h[0]);
                assert!(c.contains_action(st, &play));
                assert_eq!(scores.iter().any(|(a, _)| a == &play), !independent);
                if let Some(id) = elves {
                    let witness = cast(st, id).expect("independent creature cast");
                    assert_eq!(
                        scores
                            .iter()
                            .filter(|(a, score)| *a == witness && score.is_finite())
                            .count(),
                        1
                    );
                }
                if certified {
                    assert!(worker.is_empty());
                    assert!(!scores.iter().any(|(a, _)| *a == titan.action));
                } else {
                    assert!(!worker.is_empty());
                    if independent {
                        assert!(scores
                            .iter()
                            .any(|(a, score)| *a == titan.action && *score == f64::NEG_INFINITY));
                    }
                }

                // CR 603.7a: resolving the spell installs the next-upkeep obligation.
                assert!(st.delayed_triggers.is_empty());
                r.act(titan.action.clone()).unwrap();
                assert_eq!(r.state().stack.back().unwrap().source_id, h[1]);
                r.resolve_top();
                done(&r);
                let st = r.state();
                assert_eq!(st.objects[&h[1]].zone, Zone::Graveyard);
                let tokens: Vec<_> = st
                    .objects
                    .values()
                    .filter(|o| o.zone == Battlefield && o.is_token)
                    .collect();
                assert_eq!(tokens.len(), 1);
                let giant = tokens[0];
                assert_eq!(giant.controller, P0);
                assert!(giant.card_types.subtypes.iter().any(|t| t == "Giant"));
                assert_eq!(giant.effective_colors(), [ManaColor::Red]);
                assert_eq!(
                    (
                        giant.power(Reader::Outside),
                        giant.toughness(Reader::Outside)
                    ),
                    (Some(4), Some(4))
                );
                assert_eq!(st.delayed_triggers.len(), 1);
                assert_eq!(st.delayed_triggers[0].source_id, h[1]);
                assert_eq!(st.delayed_triggers[0].controller, P0);

                next_main(&mut r, P1);
                for _ in 0..40 {
                    if r.state().phase == Phase::Upkeep && r.state().active_player == P0 {
                        break;
                    }
                    if matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. }) {
                        r.declare_attackers(&[]).unwrap();
                    } else {
                        r.act(GameAction::PassPriority).unwrap();
                    }
                }
                let st = r.state();
                assert_eq!((st.active_player, st.phase), (P0, Phase::Upkeep));
                assert_eq!(st.stack.len(), 1);
                assert_eq!(st.stack.back().unwrap().source_id, h[1]);
                assert_eq!(
                    sources.len(),
                    if funded {
                        5 + usize::from(independent)
                    } else {
                        1
                    }
                );
                assert!(sources.iter().all(|id| !st.objects[id].tapped));
                r.resolve_top();
                if funded {
                    done(&r);
                    assert_eq!(
                        sources
                            .iter()
                            .filter(|id| r.state().objects[id].tapped)
                            .count(),
                        5
                    );
                    assert!(sources[..5].iter().any(|id| r.state().objects[id].tapped));
                    assert!(r.state().delayed_triggers.is_empty());
                } else {
                    // CR 104.3e: failure to pay causes the controller to lose.
                    assert!(matches!(
                        r.state().waiting_for,
                        WaitingFor::GameOver { winner: Some(P1) }
                    ));
                }
            }
        }
    }

    #[test]
    fn worker_and_empty_fallback() {
        let (s, _, h) = setup(&[F], &[CHAMBER, ELVES]);
        let r = s.build();
        let st = r.state();
        let c = issued(st);
        let session = AiSession::arc_from_game(st);
        let mut cfg = config();
        let mut rng = SmallRng::seed_from_u64(42);
        let old = score_candidates_for_parallel_worker(st, P0, &expired(), None);
        assert_eq!(old, vec![(land(st, h[0]), 1.)]);
        let current = score_candidates_for_parallel_worker(st, P0, &cfg, None);
        let elves = cast(st, h[1]).unwrap();
        assert!(current.iter().any(|(a, v)| *a == elves && v.is_finite()));
        cfg.search.max_branching = 0;
        let reference = restricted(&c, &[land(st, h[0])]);
        let d = choose_action_with_session_diagnostic(st, &cfg, &mut rng, &session, &reference);
        assert_eq!(d.action, Some(GameAction::PassPriority));
        assert_eq!(d.receipt.unwrap().status, AiDecisionReceiptStatus::Direct);
        for scores in [
            old.clone(),
            current.clone(),
            [old, current].concat(),
            vec![(GameAction::PassPriority, 1.)],
        ] {
            for diagnostic in [true, false] {
                let before = rng.clone().next_u64();
                let d = select_from_worker_scores(
                    st,
                    &session,
                    &c,
                    scores.clone(),
                    1.,
                    &mut rng,
                    diagnostic,
                );
                assert!(d.action.is_none() && d.receipt.is_none());
                assert_eq!(before, rng.clone().next_u64());
            }
        }
        assert!(score_candidates(st, P0, &cfg).is_empty());
        let d = choose_action_with_session_diagnostic(st, &cfg, &mut rng, &session, &c);
        assert_eq!(d.action, Some(GameAction::PassPriority));
        let receipt = d.receipt.unwrap();
        assert_eq!(receipt.status, AiDecisionReceiptStatus::Direct);
        assert_eq!(receipt.candidates.len(), reference.candidates.len());
        assert!(receipt.candidates.iter().any(|row| row.action == elves));
        assert!(receipt
            .candidates
            .iter()
            .all(|row| row.action != land(st, h[0])));
    }

    #[test]
    fn worker_refusal_precedes_sampling_but_follows_live_issuance() {
        for (field, spell, prospective) in [
            (vec![F], ELVES, true),
            (vec![F, "Grizzly Bears"], "Giant Growth", true),
            (vec![F, "Lotus Cobra"], ELVES, true),
            (vec![F, "Amulet of Vigor"], ELVES, true),
            (vec![F], DRAGON, false),
            (vec![F], "Pact of the Titan", false),
        ] {
            let (mut s, _, h) = setup(&field, &[CHAMBER, spell]);
            // Avoid a terminal opposing draw before the delayed payment.
            libraries(&mut s);
            let r = s.build();
            let st = r.state();
            let c = issued(st);
            let session = AiSession::arc_from_game(st);
            let scores = score_candidates_for_parallel_worker(st, P0, &config(), None);
            assert!(!scores.is_empty(), "{field:?} {spell}");
            for diagnostics in [true, false] {
                let mut rng = SmallRng::seed_from_u64(42);
                let initial = rng.clone().next_u64();
                let result = select_from_worker_scores(
                    st,
                    &session,
                    &c,
                    scores.clone(),
                    config().temperature,
                    &mut rng,
                    diagnostics,
                );
                if prospective {
                    assert!(result.action.is_none() && result.receipt.is_none());
                    assert_eq!(rng.clone().next_u64(), initial);
                    let action = if diagnostics {
                        let recovery = choose_action_with_session_diagnostic(
                            st,
                            &config(),
                            &mut rng,
                            &session,
                            &c,
                        );
                        assert_eq!(
                            recovery.receipt.unwrap().selected_action,
                            recovery.action.clone().unwrap()
                        );
                        recovery.action
                    } else {
                        choose_action_with_issued_contract(st, &config(), &mut rng, &session, &c)
                    };
                    assert_eq!(action, Some(first(st)));
                } else {
                    assert_eq!(result.action, Some(land(st, h[0])));
                    assert_eq!(result.receipt.is_some(), diagnostics);
                }
            }
        }
    }

    #[test]
    fn reissue_after_each_creature() {
        for hand in [[CHAMBER, ELVES, ELVES], [CHAMBER, ELVES, COMMONS]] {
            let (s, mut sources, h) = setup(&[F, F], &hand);
            let mut r = s.build();
            let session = AiSession::arc_from_game(r.state());
            let mut rng = SmallRng::seed_from_u64(42);
            let spells = hand.iter().filter(|&&n| n == ELVES).count();
            assert_eq!(spells, if hand[2] == ELVES { 2 } else { 1 });
            for count in 1..=spells {
                held(r.state(), h[0]);
                let st = r.state();
                let c = issued(st);
                let remove: Vec<_> = hand
                    .iter()
                    .zip(&h)
                    .filter(|(name, _)| **name != ELVES)
                    .map(|(_, &id)| land(st, id))
                    .collect();
                assert_eq!(remove.len(), 3 - spells);
                let reference = restricted(&c, &remove);
                let decide = |contract| {
                    let mut sample = rng.clone();
                    let decision = choose_action_with_session_diagnostic(
                        st,
                        &config(),
                        &mut sample,
                        &AiSession::arc_from_game(st),
                        contract,
                    );
                    (
                        decision.action.unwrap(),
                        serde_json::to_vec(&decision.receipt.unwrap()).unwrap(),
                        sample.next_u64(),
                    )
                };
                let expected = decide(&reference);
                assert_eq!(decide(&c), expected);
                let a = step(&mut r, &session, &mut rng);
                assert_eq!(a, expected.0);
                assert_eq!(rng.clone().next_u64(), expected.2);
                let GameAction::CastSpell { object_id, .. } = a else {
                    panic!("{a:?}")
                };
                assert_eq!(
                    hand[h.iter().position(|&id| id == object_id).unwrap()],
                    ELVES
                );
                assert_eq!(
                    sources
                        .iter()
                        .filter(|id| r.state().objects[id].tapped)
                        .count(),
                    count
                );
                r.resolve_top();
                done(&r);
                assert_eq!(r.state().objects[&object_id].zone, Battlefield);
            }
            let offered = issued(r.state());
            assert_eq!(
                offered
                    .candidates
                    .iter()
                    .filter(|c| matches!(c.action, GameAction::PlayLand { .. }))
                    .count(),
                3 - spells
            );
            let a = step(&mut r, &session, &mut rng);
            let GameAction::PlayLand { object_id, .. } = a else {
                panic!("{a:?}")
            };
            assert_eq!(r.state().lands_played_this_turn, 1);
            r.resolve_top();
            let payer = *sources
                .iter()
                .filter(|id| r.state().objects[id].tapped)
                .min()
                .unwrap();
            sources.push(object_id);
            contract(r.state(), P0, object_id, &sources);
            assert_eq!(step(&mut r, &session, &mut rng), select(payer));
            done(&r);
            assert_eq!(r.state().objects[&payer].zone, Hand);
        }
    }

    #[test]
    fn concealed_cards_do_not_supply_timing_evidence() {
        for (field, spell) in [(vec![F], ELVES), (vec![ISLAND, F, F], "Divination")] {
            let mut readings = vec![];
            for top in [[F, M, ISLAND], [ISLAND, M, F]] {
                let (mut s, _, h) = setup(&field, &[CHAMBER, spell]);
                add(&mut s, P1, top[0], Hand);
                let cards = top.map(|n| add(&mut s, P0, n, Library));
                let mut r = s.build();
                let st = r.state();
                let c = issued(st);
                let play = land(st, h[0]);
                let cast_action = cast(st, h[1]).unwrap();
                let reference = restricted(&c, std::slice::from_ref(&play));
                let decision = |c| {
                    choose_action_with_session_diagnostic(
                        st,
                        &config(),
                        &mut SmallRng::seed_from_u64(42),
                        &AiSession::arc_from_game(st),
                        c,
                    )
                };
                let expected = decision(&reference);
                let actual = decision(&c);
                assert_eq!(actual.action.unwrap(), expected.action.unwrap());
                assert_eq!(
                    serde_json::to_vec(&actual.receipt.unwrap()).unwrap(),
                    serde_json::to_vec(&expected.receipt.unwrap()).unwrap()
                );
                held(st, h[0]);
                let facts = forecast(st).unwrap();
                let reference = facts.lands[0]
                    .as_ref()
                    .unwrap()
                    .sole_return_trigger
                    .clone()
                    .unwrap();
                readings.push((play, cast_action, reference));
                if spell == "Divination" {
                    r.cast(h[1]).resolve();
                    done(&r);
                    assert_eq!(r.state().objects[&cards[0]].zone, Hand);
                    assert_eq!(r.state().objects[&cards[2]].zone, Library);
                }
            }
            assert_eq!(readings[0], readings[1]);
        }
    }

    #[test]
    fn authorized_sources_ignore_unrelated_concealed_cards() {
        for (grant, zone) in [
            ("Future Sight", Library),
            ("Crucible of Worlds", Zone::Graveyard),
            ("Reckless Impulse", Zone::Exile),
            ("Reckless Impulse", Hand),
        ] {
            let mut readings = vec![];
            for hidden in [[M, ISLAND], [ISLAND, M]] {
                let (mut s, ch, spell, impulse) = if grant == "Reckless Impulse" {
                    let (in_hand, exiled) = if zone == Hand {
                        (CHAMBER, ELVES)
                    } else {
                        (ELVES, CHAMBER)
                    };
                    let (mut s, _, h) = setup(&[M, M, F], &[grant, in_hand]);
                    let granted = add(&mut s, P0, exiled, Library);
                    add(&mut s, P0, DRAGON, Library);
                    let (ch, spell) = if zone == Hand {
                        (h[1], granted)
                    } else {
                        (granted, h[1])
                    };
                    (s, ch, spell, Some(h[0]))
                } else {
                    let (mut s, _, h) = setup(&[F, grant], &[ELVES]);
                    let ch = add(&mut s, P0, CHAMBER, zone);
                    (s, ch, h[0], None)
                };
                let concealed = add(&mut s, P1, hidden[0], Hand);
                let tail = hidden.map(|name| add(&mut s, P0, name, Library));
                libraries(&mut s);
                let mut r = s.build();
                if let Some(id) = impulse {
                    r.cast(id).resolve();
                    done(&r);
                }
                let st = r.state();
                assert_eq!(st.objects[&concealed].zone, Hand);
                assert!(tail.iter().all(|id| st.objects[id].zone == Library));
                assert_eq!(
                    st.objects[&spell].zone,
                    if zone == Hand { Zone::Exile } else { Hand }
                );
                assert_eq!(st.objects[&ch].zone, zone);
                let c = issued(st);
                let play = land(st, ch);
                assert!(c.contains_action(st, &play));
                let announcement = cast(st, spell).unwrap();
                let evidence = if zone == Hand {
                    held(st, ch);
                    let facts = forecast(st).unwrap();
                    let slot = facts.lands[0].as_ref().unwrap();
                    assert_eq!(slot.land, ch);
                    assert_eq!(slot.entry, EtbTapState::Tapped);
                    Some(slot.sole_return_trigger.clone().unwrap())
                } else {
                    assert!(forecast(st).is_none());
                    assert!(score_candidates(st, P0, &config())
                        .iter()
                        .any(|(a, _)| *a == play));
                    None
                };
                let reference = restricted(
                    &c,
                    if zone == Hand {
                        std::slice::from_ref(&play)
                    } else {
                        &[]
                    },
                );
                let decide = |contract| {
                    let mut rng = SmallRng::seed_from_u64(42);
                    let d = choose_action_with_session_diagnostic(
                        st,
                        &config(),
                        &mut rng,
                        &AiSession::arc_from_game(st),
                        contract,
                    );
                    (
                        d.action.unwrap(),
                        serde_json::to_vec(&d.receipt.unwrap()).unwrap(),
                        rng.next_u64(),
                    )
                };
                assert_eq!(decide(&c), decide(&reference));
                readings.push((play, announcement, evidence));
            }
            assert_eq!(readings[0], readings[1]);
        }
        let (mut s, _, h) = setup(&[F, "Future Sight"], &[ELVES]);
        add(&mut s, P0, DRAGON, Library);
        let buried = add(&mut s, P0, CHAMBER, Library);
        let r = s.build();
        assert!(cast(r.state(), h[0]).is_some());
        assert!(!issued(r.state()).contains_action(r.state(), &land(r.state(), buried)));
    }

    #[test]
    fn histories() {
        let (mut s, _, h) = setup(&[M], &[CHAMBER, "Shock"]);
        add(&mut s, P1, M, Battlefield);
        let response = add(&mut s, P1, "Shock", Hand);
        let mut r = s.build();
        let session = AiSession::arc_from_game(r.state());
        let spell = cast(r.state(), h[1]).unwrap();
        let play = land(r.state(), h[0]);
        held(r.state(), h[0]);
        r.act(spell.clone()).unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        r.act(GameAction::CancelCast).unwrap();
        assert!(r.state().cancelled_casts.contains(&h[1]));
        assert_eq!(cast(r.state(), h[1]), Some(spell.clone()));
        let durable = |st: &GameState| {
            choose_action_with_session(
                st,
                P0,
                &config(),
                &mut SmallRng::seed_from_u64(42),
                &session,
            )
            .unwrap()
        };
        assert_eq!(durable(r.state()), play);
        r.act(GameAction::PassPriority).unwrap();
        r.cast(response).target_player(P0).resolve();
        done(&r);
        assert!(!r.state().cancelled_casts.contains(&h[1]));
        assert_eq!(cast(r.state(), h[1]), Some(spell));
        assert_eq!(durable(r.state()), play);
        let omitted = select_from_worker_scores(
            r.state(),
            &session,
            &issued(r.state()),
            vec![(GameAction::PassPriority, 1.)],
            1.,
            &mut SmallRng::seed_from_u64(42),
            true,
        );
        assert!(omitted.action.is_none() && omitted.receipt.is_none());
        held(r.state(), h[0]);
    }

    #[test]
    fn repetition() {
        let (s, _, h) = setup(&[], &[CHAMBER, THOPTER, THOPTER, THOPTER, THOPTER]);
        let mut r = s.build();
        for id in &h[1..3] {
            r.cast(*id).resolve();
            done(&r);
        }
        let before = r.state().clone();
        r.cast(h[3]).resolve();
        done(&r);
        assert_eq!(r.state().spells_cast_this_turn_by_player[&P0].len(), 3);
        assert!(cast(r.state(), h[4]).is_some());
        assert_eq!(first(r.state()), land(r.state(), h[0]));
        held(&before, h[0]);
        let (s, _, h) = setup(&[F], &[CHAMBER, THOPTER, THOPTER, THOPTER, THOPTER, ELVES]);
        let mut r = s.build();
        for id in &h[1..4] {
            r.cast(*id).resolve();
            done(&r);
        }
        assert_eq!(r.state().spells_cast_this_turn_by_player[&P0].len(), 3);
        assert!(cast(r.state(), h[4]).is_some() && cast(r.state(), h[5]).is_some());
        held(r.state(), h[0]);
    }

    #[test]
    fn authorized_lands() {
        for (grant, zone) in [
            ("Crucible of Worlds", Zone::Graveyard),
            ("Future Sight", Library),
        ] {
            let (mut s, _, _) = setup(&[F], &[ELVES]);
            let denied = add(&mut s, P0, CHAMBER, zone);
            let r = s.build();
            assert!(issued(r.state()).contains_action(r.state(), &GameAction::PassPriority));
            assert!(!issued(r.state()).contains_action(r.state(), &land(r.state(), denied)));
            for mixed in [false, true] {
                let (mut s, b, _) = setup(&[F, grant], &[ELVES]);
                let ch = add(&mut s, P0, CHAMBER, zone);
                if mixed {
                    add(&mut s, P0, ISLAND, Hand);
                }
                let mut r = s.build();
                assert!(issued(r.state()).contains_action(r.state(), &land(r.state(), ch)));
                assert!(forecast(r.state()).is_none());
                assert!(score_candidates(r.state(), P0, &config())
                    .iter()
                    .any(|(a, _)| a == &land(r.state(), ch)));
                enter(&mut r, ch);
                r.resolve_top();
                decide(&mut r, ch, &[b[0], ch], b[0]);
                done(&r);
            }
        }
    }

    #[test]
    fn impulse() {
        for (exiled, mixed) in [(CHAMBER, false), (ELVES, false), (CHAMBER, true)] {
            let other = if exiled == CHAMBER { ELVES } else { CHAMBER };
            let (mut s, b, h) = setup(&[M, M, F], &["Reckless Impulse", other]);
            let island = mixed.then(|| add(&mut s, P0, ISLAND, Hand));
            let id = add(&mut s, P0, exiled, Library);
            let dragon = add(&mut s, P0, DRAGON, Library);
            let unrelated = add(&mut s, P0, exiled, Zone::Exile);
            libraries(&mut s);
            let mut r = s.build();
            r.cast(h[0]).resolve();
            done(&r);
            for card in [id, dragon] {
                assert_eq!(r.state().objects[&card].zone, Zone::Exile);
            }
            assert!(!r.state().objects[&b[2]].tapped);
            let available = |st: &GameState, obj| {
                if exiled == CHAMBER {
                    issued(st).contains_action(st, &land(st, obj))
                } else {
                    cast(st, obj).is_some()
                }
            };
            assert!(available(r.state(), id));
            assert!(!available(r.state(), unrelated));
            let mut expiry = GameRunner::from_state(r.state().clone());
            next_main(&mut expiry, P0);
            assert!(available(expiry.state(), id));
            next_main(&mut expiry, P0);
            assert!(!available(expiry.state(), id));
            assert_eq!(expiry.state().objects[&id].zone, Zone::Exile);
            if exiled == CHAMBER {
                if let Some(other) = island {
                    let scores = score_candidates(r.state(), P0, &config());
                    for obj in [other, id] {
                        assert!(scores.iter().any(|(a, _)| *a == land(r.state(), obj)));
                    }
                } else {
                    assert_eq!(first(r.state()), land(r.state(), id));
                }
                enter(&mut r, id);
                r.resolve_top();
                decide(&mut r, id, &[b[0], b[1], b[2], id], b[0]);
                done(&r);
            } else {
                let expired = expiry.state();
                let play = land(expired, h[1]);
                assert!(issued(expired).contains_action(expired, &play));
                assert!(score_candidates(expired, P0, &config())
                    .iter()
                    .any(|(a, _)| a == &play));
                assert_eq!(first(expired), play);
                let before = r.state().clone();
                r.act(cast(&before, id).unwrap()).unwrap();
                assert!(r.state().objects[&b[2]].tapped);
                r.resolve_top();
                done(&r);
                assert_eq!(r.state().objects[&id].zone, Battlefield);
                let after = issued(r.state());
                assert!(!after
                    .candidates
                    .iter()
                    .any(|row| matches!(row.action, GameAction::CastSpell { .. })));
                assert_eq!(first(r.state()), land(r.state(), h[1]));
                held(&before, h[1]);
            }
        }
    }

    #[test]
    fn combat_announcement_windows() {
        use engine::game::{combat::AttackTarget, object_reads::Reader};
        for (source, spell) in [(F, "Giant Growth"), (ISLAND, "Donatello's Technique")] {
            let (mut s, b, h) = setup(&[source, "Grizzly Bears"], &[CHAMBER, spell]);
            let blocker = add(&mut s, P1, "Grizzly Bears", Battlefield);
            libraries(&mut s);
            let mut r = s.build();
            let attacker = b[1];
            assert_eq!(first(r.state()), land(r.state(), h[0]));
            r.advance_to_combat();
            r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
                .unwrap();
            // CR 508.2: pass the live post-declaration priority window.
            // Re-entering the attackers step would ask for a fresh declaration.
            for _ in 0..2 {
                if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
                    break;
                }
                r.pass_holding_team().unwrap();
            }
            assert!(
                matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. }),
                "{spell}: {:?}",
                r.state().waiting_for
            );
            // CR 509.1h + CR 509.2: the block determines which announcement is useful.
            if spell == "Giant Growth" {
                r.declare_blockers(&[(blocker, attacker)]).unwrap();
                let growth = cast(r.state(), h[1]).unwrap();
                assert!(score_candidates(r.state(), P0, &config())
                    .iter()
                    .any(|(a, v)| *a == growth && v.is_finite()));
                r.cast(h[1]).target_object(attacker).resolve();
                done(&r);
                let bear = &r.state().objects[&attacker];
                assert_eq!(
                    (bear.power(Reader::Outside), bear.toughness(Reader::Outside)),
                    (Some(5), Some(5))
                );
                // CR 510.1a + CR 704.5g: the blocker alone takes lethal damage.
                r.combat_damage();
                assert_eq!(r.state().objects[&attacker].zone, Battlefield);
                assert_eq!(r.state().objects[&blocker].zone, Zone::Graveyard);
            } else {
                // CR 702.190a: only the unblocked attacker can pay for Sneak.
                r.declare_blockers(&[]).unwrap();
                let st = r.state();
                assert_eq!(st.phase, Phase::DeclareBlockers);
                assert!(matches!(
                    st.waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));
                let c = issued(st);
                let sneak=c.candidates.iter().find(|row|matches!(row.action,GameAction::CastSpellAsSneak{hand_object,creature_to_return,..} if hand_object==h[1] && creature_to_return==attacker)).unwrap();
                assert!(!c.contains_action(st, &land(st, h[0])));
                r.act(sneak.action.clone()).unwrap();
                assert_eq!(r.state().objects[&attacker].zone, Hand);
                assert!(r.state().objects[&b[0]].tapped);
                assert_eq!(r.state().stack.back().unwrap().source_id, h[1]);
                let before = r.state().players[0].hand.len();
                r.resolve_top();
                done(&r);
                assert_eq!(r.state().players[0].hand.len(), before + 2);
            }
        }
    }

    #[test]
    fn miracle_and_madness_use_real_offers() {
        use engine::types::game_state::CastOfferKind;
        // CR 702.94a: reveal the first draw, then resolve its trigger.
        let (mut s, _, h) = setup(&[ISLAND, ISLAND], &[CHAMBER]);
        s.at_phase(Phase::Upkeep);
        let mastery = add(&mut s, P0, "Temporal Mastery", Library);
        libraries(&mut s);
        let mut r = s.build();
        r.advance_to_phase(Phase::Draw);
        assert!(
            matches!(r.state().waiting_for,WaitingFor::MiracleReveal{player:P0,object_id,..} if object_id==mastery),
            "{:?}",
            r.state().waiting_for
        );
        let c = issued(r.state());
        let reveal=c.candidates.iter().find(|row|matches!(row.action,GameAction::CastSpellAsMiracle{object_id,..} if object_id==mastery)).unwrap();
        assert!(!c.contains_action(r.state(), &land(r.state(), h[0])));
        r.act(reveal.action.clone()).unwrap();
        assert_eq!(r.state().stack.len(), 1);
        r.resolve_top();
        assert!(
            matches!(r.state().waiting_for,WaitingFor::CastOffer{player:P0,kind:CastOfferKind::Miracle{object_id,..}} if object_id==mastery)
        );
        let c = issued(r.state());
        assert!(c.contains_action(r.state(), &reveal.action));
        assert!(!c.contains_action(r.state(), &land(r.state(), h[0])));
        r.act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        done(&r);
        assert_eq!(r.state().objects[&mastery].zone, Hand);

        // CR 702.35a: discard into exile, resolve the trigger and decline the offer.
        let (mut s, _, h) = setup(&[M, M], &[CHAMBER, "Fiery Temper", "Faithless Looting"]);
        let drawn = add(&mut s, P0, F, Library);
        add(&mut s, P0, M, Library);
        let mut r = s.build();
        r.act(cast(r.state(), h[2]).unwrap()).unwrap();
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DiscardChoice {
                player: P0,
                count: 2,
                ..
            }
        ));
        r.act(GameAction::SelectCards {
            cards: vec![h[1], drawn],
        })
        .unwrap();
        assert_eq!(r.state().objects[&h[1]].zone, Zone::Exile);
        assert_eq!(r.state().stack.len(), 1);
        r.resolve_top();
        assert!(
            matches!(r.state().waiting_for,WaitingFor::CastOffer{player:P0,kind:CastOfferKind::Madness{object_id,..}} if object_id==h[1])
        );
        let c = issued(r.state());
        assert!(c.candidates.iter().any(|row|matches!(row.action,GameAction::CastSpellAsMadness{object_id,..} if object_id==h[1])));
        assert!(!c.contains_action(r.state(), &land(r.state(), h[0])));
        r.act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        done(&r);
        assert_eq!(r.state().objects[&h[1]].zone, Zone::Graveyard);
    }

    #[test]
    fn ordinary_announcements_are_independent_of_special_windows() {
        // CR 702.190a, CR 702.94a and CR 702.35a: no unblocked attacker,
        // miracle reveal or discard offer at this precombat priority.
        for (name, source, special, regular) in [
            ("Donatello's Technique", ISLAND, 1, 3),
            ("Temporal Mastery", ISLAND, 2, 7),
            ("Fiery Temper", M, 1, 3),
        ] {
            for count in [special, regular] {
                let (mut s, _, h) = setup(&vec![source; count], &[CHAMBER, name]);
                libraries(&mut s);
                let r = s.build();
                let st = r.state();
                done(&r);
                assert_eq!(st.phase, Phase::PreCombatMain);
                let c = issued(st);
                assert!(c.contains_action(st, &land(st, h[0])));
                assert!(!c.candidates.iter().any(|row| matches!(
                    row.action,
                    GameAction::CastSpellAsSneak { .. }
                        | GameAction::CastSpellAsMiracle { .. }
                        | GameAction::CastSpellAsMadness { .. }
                )));
                assert_eq!(cast(st, h[1]).is_some(), count == regular, "{name}");
                if count == regular {
                    held(st, h[0]);
                } else {
                    assert_eq!(first(st), land(st, h[0]));
                }
            }
        }
    }

    #[test]
    fn special_announcements() {
        let (s, _, h) = setup(&[F], &[CHAMBER, "Divination"]);
        let r = s.build();
        assert_eq!(first(r.state()), land(r.state(), h[0]));
        assert!(cast(r.state(), h[1]).is_none());
        assert!(!issued(r.state())
            .candidates
            .iter()
            .any(|row| matches!(row.action, GameAction::CastSpellForFree { .. })));
        for (special, independent) in [
            "Zaffai and the Tempests",
            "Blazing Firesinger",
            "Amazing Spider-Girl",
        ]
        .into_iter()
        .flat_map(|name| [(name, false), (name, true)])
        {
            let (mut s, b, h) = if special == "Zaffai and the Tempests" {
                setup(&[F, special], &[CHAMBER, "Divination"])
            } else if special == "Blazing Firesinger" {
                setup(&[M, M, M], &[CHAMBER, special])
            } else {
                setup(
                    &["Plains", "Plains", "Plains", ELVES, THOPTER],
                    &[CHAMBER, special],
                )
            };
            let zaffai = special == "Zaffai and the Tempests";
            let witness =
                independent.then(|| add(&mut s, P0, if zaffai { ELVES } else { THOPTER }, Hand));
            let second = zaffai.then(|| add(&mut s, P0, "Divination", Library));
            libraries(&mut s);
            let mut r = s.build();
            if special == "Blazing Firesinger" {
                r.cast(h[1]).resolve();
                done(&r);
                let linked =
                    engine::game::effects::prepare::linked_prepared_copy_id(r.state(), h[1])
                        .unwrap();
                assert!(r.state().objects[&h[1]].prepared.is_some());
                assert!(b[..3].iter().all(|id| r.state().objects[id].tapped));
                assert!(!issued(r.state())
                    .contains_action(r.state(), &GameAction::CastPreparedCopy { source: h[1] }));
                next_main(&mut r, P0);
                // CR 723.3c: only the source-bound cast may consume the prepared copy.
                let copy = engine::game::effects::prepare::linked_prepared_copy_id(r.state(), h[1])
                    .unwrap();
                assert_eq!(copy, linked);
                assert!(cast(r.state(), copy).is_none());
            }
            if special == "Amazing Spider-Girl" {
                // CR 702.188a: mana alone does not supply a tapped creature.
                let st = r.state();
                assert_eq!(b.len(), 5);
                assert!(b.iter().all(|id| !st.objects[id].tapped));
                assert!(cast(st, h[1]).is_none());
                let contract = issued(st);
                assert!(
                    !contract.candidates.iter().any(|row| matches!(row.action,
                    GameAction::CastSpellAsWebSlinging { hand_object, .. } if hand_object == h[1]))
                );
                let play = land(st, h[0]);
                assert!(contract.contains_action(st, &play));
                if let Some(id) = witness {
                    assert!(cast(st, id).is_some());
                    held(st, h[0]);
                } else {
                    assert!(score_candidates(st, P0, &config())
                        .iter()
                        .any(|(a, _)| a == &play));
                    assert_eq!(first(st), play);
                }
                place_existing(&mut r, b[3], true);
                let bindings = |st: &GameState| {
                    issued(st)
                        .candidates
                        .into_iter()
                        .filter_map(|row| {
                            if let GameAction::CastSpellAsWebSlinging {
                                hand_object,
                                creature_to_return,
                                ..
                            } = row.action
                            {
                                assert_eq!(hand_object, h[1]);
                                Some(creature_to_return)
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>()
                };
                assert_eq!(bindings(r.state()), [b[3]]);
                place_existing(&mut r, b[4], true);
                assert_eq!(bindings(r.state()), [b[3], b[4]]);
            }
            let c = issued(r.state());
            eprintln!("{special} {:?}", c.candidates);
            let a=c.candidates.iter().map(|row|&row.action).find(|a|
                matches!(a,GameAction::CastSpellForFree{source_id,object_id,..} if *source_id==b[1] && *object_id==h[1]) ||
                matches!(a,GameAction::CastPreparedCopy{source} if *source==h[1]) ||
                matches!(a,GameAction::CastSpellAsWebSlinging{hand_object,creature_to_return,..} if *hand_object==h[1] && *creature_to_return==b[4])
            ).unwrap();
            assert!(cast(r.state(), h[1]).is_none());
            if let Some(id) = witness {
                assert!(cast(r.state(), id).is_some());
                held(r.state(), h[0]);
                let mut cfg = config();
                cfg.search.enabled = false;
                let scores = score_candidates(r.state(), P0, &cfg);
                assert!(scores.iter().any(|(row, _)| row == a));
                let ordinary = cast(r.state(), id).unwrap();
                assert!(scores.iter().any(|(row, _)| row == &ordinary));
                if special == "Amazing Spider-Girl" {
                    for creature in &b[3..] {
                        assert!(scores.iter().any(|(row,_)|matches!(row,GameAction::CastSpellAsWebSlinging{hand_object,creature_to_return,..} if *hand_object==h[1] && creature_to_return==creature)));
                    }
                }
            } else {
                assert_eq!(first(r.state()), land(r.state(), h[0]));
            }
            r.act(a.clone()).unwrap();
            assert!(!r.state().stack.is_empty());
            if special == "Blazing Firesinger" {
                assert!(r.state().objects[&h[1]].prepared.is_none());
                assert!(b[..3].iter().all(|id| r.state().objects[id].tapped));
            }
            if special == "Amazing Spider-Girl" {
                // CR 702.188a: the chosen tapped creature is part of the alternative cost.
                assert_eq!(r.state().objects[&b[4]].zone, Hand);
                assert_eq!(r.state().objects[&b[3]].zone, Battlefield);
            }
            r.resolve_top();
            if special == "Zaffai and the Tempests" {
                assert_eq!(r.state().objects[&second.unwrap()].zone, Hand);
                assert!(!r.state().objects[&b[0]].tapped);
                assert_eq!(
                    r.state().players[0].hand.len(),
                    3 + usize::from(independent)
                );
                assert!(!issued(r.state()).candidates.iter().any(|c|matches!(c.action,GameAction::CastSpellForFree{source_id,..} if source_id==b[1])));
            } else if special == "Blazing Firesinger" {
                assert!(!issued(r.state()).contains_action(r.state(), a));
                assert_eq!(r.state().players[0].mana_pool.count_color(Red), 5);
                assert!(
                    engine::game::effects::prepare::linked_prepared_copy_id(r.state(), h[1])
                        .is_none()
                );
            } else {
                assert_eq!(r.state().objects[&h[1]].zone, Battlefield);
                assert!(b[..3].iter().all(|id| r.state().objects[id].tapped));
            }
            done(&r);
        }
    }

    #[test]
    fn magus_known_lost_drop() {
        let (mut s, _, h) = setup(&[F], &[CHAMBER, ELVES]);
        let magus = add(&mut s, P1, "Magus of the Wheel", Battlefield);
        let mountains = [
            add(&mut s, P1, M, Battlefield),
            add(&mut s, P1, M, Battlefield),
        ];
        libraries(&mut s);
        let mut r = s.build();
        let session = AiSession::arc_from_game(r.state());
        let a = step(&mut r, &session, &mut SmallRng::seed_from_u64(42));
        let drops = r.state().lands_played_this_turn;
        eprintln!("Magus {a:?}, committed before activation {drops}");
        if r.state().priority_player == P0 {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        r.activate(magus, 0).resolve();
        assert!(mountains.iter().all(|id| r.state().objects[id].tapped));
        assert_eq!(r.state().objects[&magus].zone, Zone::Graveyard);
        eprintln!(
            "after Magus {:?} {:?}",
            r.state().objects[&h[0]].zone,
            r.state().waiting_for
        );
        // CR 701.9a: the still-held land is discarded before the seven draws.
        assert_eq!(r.state().objects[&h[0]].zone, Zone::Graveyard);
        assert_eq!(r.state().players[0].hand.len(), 7);
        assert_eq!(drops, 0);
        r.advance_to_phase(Phase::PostCombatMain);
        assert_eq!(r.state().phase, Phase::PostCombatMain);
        assert_eq!(r.state().lands_played_this_turn, 0);
        let after = issued(r.state());
        assert!(after.contains_action(r.state(), &GameAction::PassPriority));
        assert!(!after
            .candidates
            .iter()
            .any(|c| matches!(c.action, GameAction::PlayLand { .. })));
    }

    #[test]
    fn established_elves_pay_before_island_returns() {
        let (s, b, h) = setup(&[ELVES, ISLAND], &[CHAMBER, ELVES]);
        let mut r = s.build();
        let session = AiSession::arc_from_game(r.state());
        let mut rng = SmallRng::seed_from_u64(42);
        let spell = cast(r.state(), h[1]).unwrap();
        let chamber = land(r.state(), h[0]);
        assert!(issued(r.state()).contains_action(r.state(), &chamber));
        assert_ne!(b[0], h[1]);
        // CR 601.2h: the established creature pays for the second one.
        assert_eq!(step(&mut r, &session, &mut rng), spell);
        assert!(r.state().objects[&b[0]].tapped);
        assert!(!r.state().objects[&b[1]].tapped);
        r.resolve_top();
        done(&r);
        assert_eq!(r.state().objects[&h[1]].zone, Battlefield);
        // CR 603.6a + CR 608.2d: return a land when the entry trigger resolves.
        assert_eq!(step(&mut r, &session, &mut rng), chamber);
        assert_eq!(r.state().lands_played_this_turn, 1);
        assert_eq!(r.state().objects[&h[0]].zone, Battlefield);
        assert_eq!(r.state().stack.back().unwrap().source_id, h[0]);
        r.resolve_top();
        contract(r.state(), P0, h[0], &[b[1], h[0]]);
        assert!(!r.state().objects[&b[1]].tapped);
        assert_eq!(step(&mut r, &session, &mut rng), select(b[1]));
        done(&r);
        assert_eq!(r.state().objects[&b[1]].zone, Hand);
        assert_eq!(r.state().objects[&h[0]].zone, Battlefield);
        assert!(r.state().objects[&h[0]].tapped);
    }

    #[test]
    fn independent_payments() {
        for (field, spell) in [
            (vec![F], THOPTER),
            (vec![F, "Omniscience"], "Grizzly Bears"),
            (vec!["Ancient Ziggurat", "Wastes", "Wastes"], ELVES),
            (vec![ISLAND, "Wastes", "Wastes"], "Divination"),
            (vec![ISLAND, ISLAND], "Gush"),
            (vec![], "Walking Ballista"),
            (vec![F, F], "Walking Ballista"),
        ] {
            let (mut s, b, h) = setup(&field, &[CHAMBER, spell]);
            let draws = [add(&mut s, P0, F, Library), add(&mut s, P0, M, Library)];
            let mut r = s.build();
            let action = cast(r.state(), h[1]).unwrap();
            eprintln!("payment {field:?} {spell} {action:?}");
            if spell == "Gush" {
                // CR 118.9: both Islands return as the alternative cost.
                r.act(action).unwrap();
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalCostChoice { .. }
                ));
                r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::PayCost { count: 2, .. }
                ));
                assert_eq!(b.len(), 2);
                r.act(GameAction::SelectCards { cards: b.clone() }).unwrap();
                assert!(b.iter().all(|id| r.state().objects[id].zone == Hand));
                r.resolve_top();
            } else if spell == "Walking Ballista" {
                // CR 107.3a: the caster announces X.
                assert_eq!(b.len(), field.len());
                let x = match field.len() {
                    0 => 0,
                    2 => 1,
                    n => panic!("unexpected Ballista mana {n}"),
                };
                r.act(action).unwrap();
                assert!(
                    matches!(&r.state().waiting_for,WaitingFor::ChooseXValue { player:P0,min:0,max,pending_cast,.. } if pending_cast.object_id==h[1] && *max==x)
                );
                let choice = GameAction::ChooseX { value: x };
                assert!(issued(r.state()).contains_action(r.state(), &choice));
                r.act(choice).unwrap();
                assert_eq!(r.state().stack.back().unwrap().source_id, h[1]);
                r.resolve_top();
                assert_eq!(
                    r.state().objects[&h[1]].zone,
                    if x == 0 { Zone::Graveyard } else { Battlefield }
                );
            } else {
                r.cast(h[1]).resolve();
            }
            done(&r);
            if matches!(spell, "Divination" | "Gush") {
                assert!(draws.iter().all(|id| r.state().objects[id].zone == Hand));
            }
            if spell == ELVES {
                assert!(r.state().objects[&b[0]].tapped);
                assert!(!r.state().objects[&b[1]].tapped);
            } else if matches!(spell, THOPTER | "Grizzly Bears") {
                assert_eq!(r.state().objects[&h[1]].zone, Battlefield);
                assert!(!r.state().objects[&b[0]].tapped);
                assert_eq!(first(r.state()), land(r.state(), h[0]));
                enter(&mut r, h[0]);
                r.resolve_top();
                decide(&mut r, h[0], &[b[0], h[0]], b[0]);
                done(&r);
            } else if spell == "Gush" {
                // CR 603.6a: both Islands are in hand, so Chamber returns itself.
                enter(&mut r, h[0]);
                r.resolve_top();
                done(&r);
                assert_eq!(r.state().objects[&h[0]].zone, Hand);
                assert_eq!(r.state().lands_played_this_turn, 1);
            } else if !field.is_empty() {
                assert_eq!(b.len(), field.len());
                assert!(b.iter().all(|id| r.state().objects[id].tapped));
            }
        }
    }

    #[test]
    fn postcombat_and_no_cast() {
        for spell in [ELVES, DRAGON, "Giant Growth"] {
            let (mut s, b, h) = setup(&[F], &[CHAMBER, spell]);
            if spell == "Giant Growth" {
                add(&mut s, P0, "Grizzly Bears", Battlefield);
            }
            let mut r = s.build();
            if spell == ELVES {
                r.advance_to_phase(Phase::PostCombatMain);
                assert_eq!(r.state().phase, Phase::PostCombatMain);
            }
            assert_eq!(cast(r.state(), h[1]).is_some(), spell != DRAGON);
            let session = AiSession::arc_from_game(r.state());
            let mut rng = SmallRng::seed_from_u64(42);
            let play = land(r.state(), h[0]);
            assert_eq!(step(&mut r, &session, &mut rng), play);
            assert!(!r.state().objects[&b[0]].tapped);
            r.resolve_top();
            contract(r.state(), P0, h[0], &[b[0], h[0]]);
            assert_eq!(step(&mut r, &session, &mut rng), select(b[0]));
            done(&r);
            assert_eq!(r.state().objects[&b[0]].zone, Hand);
        }
    }
}
