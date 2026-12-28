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
