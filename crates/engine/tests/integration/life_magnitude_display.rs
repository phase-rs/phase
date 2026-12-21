//! CR 119.3 + CR 732.2a: `DerivedViews::life_magnitude` — the engine-owned life-readout magnitude.
//! A seat reads `Unbounded` while an accepted shortcut marks its life as rising, under any
//! controller; a drained seat keeps its finite total.

use std::collections::{BTreeMap, BTreeSet};

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::{LoopCertificate, ShortcutResponse};
use engine::analysis::resource::{ResourceAxis, ResourceVector};
use engine::game::derived_views::{
    derive_views, ClientGameStateRef, DisplayMagnitude, UnboundedResourceView,
};
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::LifeProjection;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::loop_shortcut::{
    declare_and_accept, drive_collect, gunzip_dump, restore_dump, setup_2p_blight_priest_drain,
    setup_2p_drain,
};
use crate::play_trace::{
    ability, activate, altar_board_in, altar_board_with, cast, chooses_color, is_offer, names,
    place, settle,
};
use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

fn life(state: &GameState, player: PlayerId) -> i32 {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("seat exists")
        .life
}

fn accept_every_responder(runner: &mut GameRunner) {
    while let WaitingFor::RespondToShortcut { .. } = runner.state().waiting_for {
        runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .expect("accept the shortcut");
    }
}

/// Phyrexian Altar ("Sacrifice a creature: Add one mana of any color."), Gravecrawler ("This
/// creature can't block. You may cast this card from your graveyard as long as you control a
/// Zombie.") and Walking Corpse (a Zombie with no rules text), with Soul Warden ("Whenever another
/// creature enters, you gain 1 life.") under each named seat, driven to P0's loop offer.
fn altar_offer(p0_warden: bool, p1_warden: bool) -> (GameRunner, LoopCertificate) {
    altar_offer_with(p0_warden, p1_warden, |_| {})
}

fn altar_offer_with(
    p0_warden: bool,
    p1_warden: bool,
    customize: impl FnOnce(&mut GameScenario),
) -> (GameRunner, LoopCertificate) {
    let db = shared_card_db().expect("card db");
    let (mut runner, altar, gravecrawler) =
        altar_board_with(p0_warden.then_some("Soul Warden"), db, customize);
    if p1_warden {
        place(runner.state_mut(), P1, "Soul Warden", db);
    }
    let score = |a: &GameAction| 2 * names(&[gravecrawler])(a) + chooses_color(ManaType::Black)(a);
    for _ in 0..6 {
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    let WaitingFor::LoopShortcut {
        proposer,
        certificate,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the loop offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(proposer, P0);
    (runner, certificate)
}

fn pass_to_boundary(runner: &mut GameRunner) {
    let take_phase = runner.state().phase;
    for _ in 0..50 {
        let state = runner.state();
        if state.phase != take_phase || !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        // CR 805.5b: every living member must pass before a shared team yields.
        runner
            .pass_holding_team()
            .expect("the holding team passes priority");
    }
}

fn unbounded(seats: &[PlayerId]) -> BTreeMap<PlayerId, DisplayMagnitude> {
    seats
        .iter()
        .map(|&seat| (seat, DisplayMagnitude::Unbounded))
        .collect()
}

/// The altar loop grows P0's own life, so P0 reads ∞ from the take until the step ends, and P1
/// never does.
#[test]
fn own_life_growth_reads_unbounded_until_the_step_ends() {
    let (mut runner, certificate) = altar_offer(true, false);
    assert_eq!(
        certificate.unbounded,
        vec![ResourceAxis::Life(P0), ResourceAxis::Casts]
    );
    let offer_life = life(runner.state(), P0);

    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            template: None,
        })
        .expect("declare the shortcut");
    accept_every_responder(&mut runner);

    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.phase, Phase::PreCombatMain);
    // CR 732.2c: Soul Warden gains 1 per entering creature; each of the 3 taken repetitions casts
    // one Gravecrawler.
    assert_eq!(life(state, P0), offer_life + 3);
    assert_eq!(
        state.unbounded_resources,
        BTreeMap::from([(
            P0,
            BTreeSet::from([ResourceAxis::Life(P0), ResourceAxis::Casts])
        )])
    );
    let views = derive_views(state, None);
    let wire = serde_json::to_value(&views).expect("derived views serialize");
    let golden = serde_json::json!({
        "life_magnitude": wire
            .get("life_magnitude")
            .expect("the take frame emits life_magnitude")
            .clone(),
    });
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../client/src/test/fixtures/unbounded-life-wire.json"
    );
    if std::env::var_os("UPDATE_WIRE_GOLDEN").is_some() {
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&golden).unwrap()),
        )
        .expect("write the wire golden");
    }
    let unbounded_p0 = BTreeMap::from([(P0, DisplayMagnitude::Unbounded)]);
    assert_eq!(views.life_magnitude, unbounded_p0);
    // A non-Commander table: the unbounded seat keeps its tier and has no bar,
    // while its neighbour is still measured.
    assert_eq!(views.life_projections[&P0], LifeProjection::UNBOUNDED);
    assert!(views.life_projections[&P1].bar.is_some());

    pass_to_boundary(&mut runner);
    let state = runner.state();
    assert_eq!(state.phase, Phase::BeginCombat);
    assert_eq!(life(state, P0), offer_life + 3);
    assert!(state.unbounded_resources.is_empty());
    assert!(derive_views(state, None).life_magnitude.is_empty());
    assert!(derive_views(state, None).life_projections[&P0]
        .bar
        .is_some());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));

    let committed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("committed wire golden"))
            .unwrap();
    assert_eq!(
        golden, committed,
        "the client's life wire golden drifted from engine output — re-run with \
         UPDATE_WIRE_GOLDEN=1"
    );
}

#[test]
fn unbounded_life_omits_totals_from_entry_payment() {
    let db = shared_card_db().expect("card db");
    let mut vents = None;
    let (mut runner, _) = altar_offer_with(true, false, |scenario| {
        vents = Some(scenario.add_real_card(P0, "Steam Vents", Zone::Hand, db));
    });
    let object_id = vents.expect("Steam Vents in hand");
    declare_and_accept(&mut runner, IterationCount::Fixed(3));
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::PlayLand { object_id, card_id })
        .expect("play Steam Vents");

    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(P0))).unwrap();
    let derived = &wire["derived"];
    assert_eq!(derived["life_magnitude"]["0"], "Unbounded");
    let prompt = &derived["choice_presentation"];
    assert_eq!(
        prompt["question"],
        serde_json::json!({"type":"PayLifeForEntry","amount":2,"entry":"Untapped"})
    );
    for (index, entry) in ["Untapped", "Tapped"].into_iter().enumerate() {
        assert_eq!(
            prompt["outcomes"][index]["label"],
            serde_json::json!({"type":"PayLifeForEntry","amount":2,"entry":entry,"life":null})
        );
    }

    let before = life(runner.state(), P0);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("pay 2 life");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(life(runner.state(), P0), before - 2);
    let land = &runner.state().objects[&object_id];
    assert_eq!(land.zone, Zone::Battlefield);
    assert!(!land.tapped);
}

/// Soul Warden's controller ("you") gains on every Gravecrawler P0's loop recasts, so each
/// Warden controller's life rises under P0's mark and reads ∞ until the step ends.
fn warden_gains_read_unbounded(p0_warden: bool, gaining: &[PlayerId]) {
    let (mut runner, certificate) = altar_offer(p0_warden, true);
    let axes: Vec<ResourceAxis> = gaining
        .iter()
        .map(|&p| ResourceAxis::Life(p))
        .chain([ResourceAxis::Casts])
        .collect();
    assert_eq!(certificate.unbounded, axes);
    assert_eq!(certificate.rising, axes);
    let offer_lives = [P0, P1].map(|p| life(runner.state(), p));

    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            template: None,
        })
        .expect("declare the shortcut");
    accept_every_responder(&mut runner);

    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.phase, Phase::PreCombatMain);
    let marked = BTreeMap::from([(P0, axes.iter().copied().collect::<BTreeSet<_>>())]);
    assert_eq!(state.unbounded_resources, marked);
    assert_eq!(state.unbounded_rising, marked);
    // CR 732.2c: each of the 3 taken repetitions casts one Gravecrawler.
    for (seat, offer_life) in [P0, P1].into_iter().zip(offer_lives) {
        let gained = if gaining.contains(&seat) { 3 } else { 0 };
        assert_eq!(life(state, seat), offer_life + gained, "{seat:?}");
    }
    let views = derive_views(state, None);
    for &seat in gaining {
        assert!(views.unbounded_resources.contains(&UnboundedResourceView {
            player: seat,
            axis: ResourceAxis::Life(seat),
        }));
    }
    assert_eq!(views.life_magnitude, unbounded(gaining));

    pass_to_boundary(&mut runner);
    let state = runner.state();
    assert_eq!(state.phase, Phase::BeginCombat);
    for (seat, offer_life) in [P0, P1].into_iter().zip(offer_lives) {
        let gained = if gaining.contains(&seat) { 3 } else { 0 };
        assert_eq!(life(state, seat), offer_life + gained, "{seat:?}");
    }
    assert!(derive_views(state, None).life_magnitude.is_empty());
    assert!(state.unbounded_rising.is_empty());
}

#[test]
fn an_opponents_warden_gain_reads_unbounded_under_the_loop_controllers_mark() {
    warden_gains_read_unbounded(false, &[P1]);
}

#[test]
fn both_wardens_gains_read_unbounded_under_one_mark() {
    warden_gains_read_unbounded(true, &[P0, P1]);
}

/// A certificate saved before `rising` existed loads with an empty subset.
#[test]
fn a_pre_field_certificate_loads_with_no_rising_seat() {
    let mut dump: serde_json::Value = serde_json::from_str(&gunzip_dump(include_bytes!(
        "../fixtures/tenacity_exquisite_blood_4p.json.gz"
    )))
    .expect("dump parses");
    let rising = |dump: &serde_json::Value| {
        let state = restore_dump(&dump.to_string());
        let WaitingFor::LoopShortcut { certificate, .. } = state.waiting_for else {
            panic!("expected the restored offer, got {:?}", state.waiting_for);
        };
        certificate.rising
    };
    assert_eq!(
        rising(&dump),
        vec![ResourceAxis::Life(P0)],
        "reach: the save states a rising seat"
    );
    dump["gameState"]["waiting_for"]["data"]["certificate"]
        .as_object_mut()
        .expect("the dump stores the offer's certificate")
        .remove("rising")
        .expect("the save carries the field");
    assert!(rising(&dump).is_empty());
}

/// Marauding Blight-Priest and Exquisite Blood with no answer in P1's hand: P0's life rises and
/// P1's falls (CR 704.5a), so on the mandatory crown only P0 reads ∞. A counted take of the same
/// drain beside P1's Lightning Bolt ends the game with nothing marked unbounded.
#[test]
fn crowned_drains_read_only_the_gaining_seat_as_unbounded() {
    let (mut runner, kickoff) = setup_2p_drain(LoopDetectionMode::Interactive);
    let _ = runner.cast(kickoff).resolve();
    let _ = drive_collect(&mut runner, 500);
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    let marked = state
        .unbounded_resources
        .get(&P0)
        .cloned()
        .unwrap_or_default();
    assert!(
        marked.contains(&ResourceAxis::Life(P0)) && marked.contains(&ResourceAxis::Life(P1)),
        "{marked:?}"
    );
    assert_eq!(
        state.unbounded_rising,
        BTreeMap::from([(P0, BTreeSet::from([ResourceAxis::Life(P0)]))])
    );
    assert_eq!(derive_views(state, None).life_magnitude, unbounded(&[P0]));

    let (mut runner, wine, _bolt, _priest) = setup_2p_blight_priest_drain();
    let _ = runner.cast(wine).resolve();
    let (_events, offer) = drive_collect(&mut runner, 500);
    assert!(
        matches!(offer, WaitingFor::LoopShortcut { .. }),
        "{offer:?}"
    );
    declare_and_accept(&mut runner, IterationCount::Fixed(19));
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert!(state.unbounded_resources.is_empty() && state.unbounded_rising.is_empty());
    assert!(derive_views(state, None).life_magnitude.is_empty());
}

/// CR 732.2a: the rising subset is `unbounded_axes_for` minus every axis the delta drives down.
#[test]
fn rising_axes_are_the_unbounded_axes_the_delta_drives_up() {
    let state = GameState::new(FormatConfig::free_for_all(), 3, 7);
    let delta = ResourceVector {
        life: BTreeMap::from([(P0, 1), (P1, 1), (P2, -1)]),
        library_delta: BTreeMap::from([(P1, -2), (P2, 3)]),
        ..Default::default()
    };
    let all: BTreeSet<ResourceAxis> = delta.unbounded_axes_for(P0).into_iter().collect();
    let rising: BTreeSet<ResourceAxis> = delta
        .rising_unbounded_axes_for(P0, &state)
        .into_iter()
        .collect();
    assert_eq!(
        all,
        BTreeSet::from([
            ResourceAxis::Life(P0),
            ResourceAxis::Life(P1),
            ResourceAxis::Life(P2),
            ResourceAxis::LibraryDelta(P1),
            ResourceAxis::LibraryDelta(P2),
        ])
    );
    assert_eq!(
        rising,
        BTreeSet::from([
            ResourceAxis::Life(P0),
            ResourceAxis::Life(P1),
            ResourceAxis::LibraryDelta(P2),
        ])
    );
    assert_eq!(
        all.difference(&rising).copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([ResourceAxis::Life(P2), ResourceAxis::LibraryDelta(P1)])
    );

    let own_loss = ResourceVector {
        life: BTreeMap::from([(P0, -1), (P1, 1)]),
        ..Default::default()
    };
    assert_eq!(
        own_loss.unbounded_axes_for(P0),
        vec![ResourceAxis::Life(P1)]
    );
    assert_eq!(
        own_loss.rising_unbounded_axes_for(P0, &state),
        vec![ResourceAxis::Life(P1)]
    );
}

/// CR 119.3 + CR 732.2a: a seat reads ∞ iff some controller's mark records its life as rising.
#[test]
fn a_seat_reads_unbounded_iff_some_mark_records_its_life_rising() {
    let [l0, l1] = [P0, P1].map(ResourceAxis::Life);
    let fresh = || GameState::new(FormatConfig::standard(), 3, 42);

    let mut state = fresh();
    state.mark_unbounded_loop(P0, &[l0, l1], &[l0, l1]);
    assert_eq!(
        derive_views(&state, None).life_magnitude,
        unbounded(&[P0, P1])
    );

    let mut state = fresh();
    state.mark_unbounded_loop(P0, &[l0, l1], &[l0]);
    assert_eq!(derive_views(&state, None).life_magnitude, unbounded(&[P0]));

    let mut state = fresh();
    state.mark_unbounded_loop(P0, &[l1], &[]);
    state.mark_unbounded_loop(P2, &[l1], &[l1]);
    assert_eq!(derive_views(&state, None).life_magnitude, unbounded(&[P1]));

    let mut state = fresh();
    state.mark_unbounded_loop(P0, &[l1], &[]);
    state.mark_unbounded_loop(P2, &[l1], &[]);
    assert!(derive_views(&state, None).life_magnitude.is_empty());
}

/// A mark saved before `unbounded_rising` existed loads with no rising entry, so its badge row
/// stays and no readout claims ∞.
#[test]
fn a_pre_field_mark_keeps_its_badge_and_claims_no_unbounded_life() {
    let l0 = ResourceAxis::Life(P0);
    let mut state = GameState::new(FormatConfig::standard(), 3, 42);
    state.mark_unbounded_loop(P0, &[l0], &[l0]);
    let saved = serde_json::to_value(&state).expect("state serializes");

    let restored: GameState = serde_json::from_value(saved.clone()).expect("state deserializes");
    assert_eq!(
        derive_views(&restored, None).life_magnitude,
        unbounded(&[P0])
    );

    let mut stripped = saved;
    assert!(stripped
        .as_object_mut()
        .expect("state serializes as an object")
        .remove("unbounded_rising")
        .is_some());
    let restored: GameState = serde_json::from_value(stripped).expect("state deserializes");
    let views = derive_views(&restored, None);
    assert!(views.unbounded_resources.contains(&UnboundedResourceView {
        player: P0,
        axis: l0,
    }));
    assert!(views.life_magnitude.is_empty());
}

/// Blood Artist: "Whenever this creature or another creature dies, target player
/// loses 1 life and you gain 1 life." Soul Warden: "Whenever another creature
/// enters, you gain 1 life." The real Altar/Gravecrawler drive is shared by both.
fn shared_altar_offer(payoff: &str, victim: Option<PlayerId>) -> (GameRunner, LoopCertificate) {
    shared_altar_offer_in(two_headed_giant(), payoff, victim)
}

fn two_headed_giant() -> GameScenario {
    GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 7)
}

fn shared_altar_offer_in(
    scenario: GameScenario,
    payoff: &str,
    victim: Option<PlayerId>,
) -> (GameRunner, LoopCertificate) {
    use engine::types::ability::TargetRef;
    let (mut runner, altar, crawler) = altar_board_in(
        scenario,
        Some(payoff),
        shared_card_db().expect("required integration fixture"),
    );
    let score = |a: &GameAction| {
        2 * names(&[crawler])(a)
            + chooses_color(ManaType::Black)(a)
            + 4 * i32::from(matches!(a, GameAction::ChooseTarget {
                target: Some(TargetRef::Player(p))
            } if Some(*p) == victim))
    };
    for _ in 0..6 {
        cast(&mut runner, crawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    let WaitingFor::LoopShortcut {
        proposer,
        certificate,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a real shared Altar offer: {:?}",
            runner.state().waiting_for
        )
    };
    assert_eq!(proposer, P0);
    (runner, certificate)
}

/// CR 810.9 + CR 810.9a: individual gross gain/loss remains attributed even
/// when Blood Artist's teammate target leaves the displayed pool unchanged.
#[test]
fn blood_artist_loop_counts_the_signed_change_to_the_shared_pool() {
    use engine::types::game_state::PersistedGameState;
    for victim in [P1, P2] {
        let (mut runner, certificate) = shared_altar_offer("Blood Artist", Some(victim));
        // CR 810.9a: P0's life total is the team's, which draining the teammate leaves unchanged.
        assert_eq!(
            certificate.unbounded.contains(&ResourceAxis::Life(P0)),
            victim == P2
        );
        assert_eq!(
            certificate.rising.contains(&ResourceAxis::Life(P0)),
            victim == P2
        );
        let mut marked = runner.state().clone();
        marked.mark_unbounded_loop(P0, &certificate.unbounded, &certificate.rising);
        assert_eq!(
            derive_views(&marked, None).life_magnitude,
            if victim == P2 {
                unbounded(&[P0, P1])
            } else {
                BTreeMap::new()
            }
        );
        let totals = |state: &GameState| {
            [P0, P2].map(|seat| engine::game::players::team_life_total(state, seat))
        };
        let before = totals(runner.state());
        let gained = runner.state().players[0].life_gained_this_turn;
        let lost = runner.state().players[usize::from(victim.0)].life_lost_this_turn;
        let WaitingFor::LoopShortcut { declaration, .. } = &runner.state().waiting_for else {
            unreachable!()
        };
        let template = declaration.clone();
        runner
            .act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(3),
                template,
            })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
        accept_every_responder(&mut runner);
        let saved =
            serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
        let restored = serde_json::from_slice::<PersistedGameState>(&saved)
            .unwrap()
            .into_game_state()
            .unwrap();
        let swing = if victim == P2 { 3 } else { 0 };
        for state in [runner.state(), &restored] {
            assert_eq!(totals(state), [before[0] + swing, before[1] - swing]);
            assert_eq!(state.players[0].life_gained_this_turn, gained + 3);
            assert_eq!(
                state.players[usize::from(victim.0)].life_lost_this_turn,
                lost + 3
            );
            assert!(derive_views(state, None).life_magnitude.is_empty());
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
        pass_to_boundary(&mut runner);
        assert!(derive_views(runner.state(), None).life_magnitude.is_empty());
    }
}

/// CR 732.2a + CR 732.2c + CR 810.9a: actual accepted Warden marks fan out,
/// survive checked restore, and clear when the step ends.
#[test]
fn accepted_shared_warden_mark_reads_unbounded_on_both_members_until_the_step_ends() {
    use engine::types::game_state::PersistedGameState;
    let (mut runner, certificate) = shared_altar_offer("Soul Warden", None);
    assert!(certificate.rising.contains(&ResourceAxis::Life(P0)));
    let before = engine::game::players::team_life_total(runner.state(), P0);
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            template: None,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ));
    accept_every_responder(&mut runner);
    // CR 732.2c + CR 810.9: the take performs the 3 repetitions, and each Gravecrawler's Soul
    // Warden gain applies to the shared total.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        engine::game::players::team_life_total(runner.state(), P0),
        before + 3
    );
    assert!(runner
        .state()
        .unbounded_rising
        .get(&P0)
        .unwrap()
        .contains(&ResourceAxis::Life(P0)));
    let views = derive_views(runner.state(), None);
    assert_eq!(views.life_magnitude, unbounded(&[P0, P1]));
    assert_eq!(views.life_projections[&P0], LifeProjection::UNBOUNDED);
    assert_eq!(views.life_projections[&P1], LifeProjection::UNBOUNDED);
    assert!(views.life_projections[&P2].bar.is_some());
    let saved = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_slice::<PersistedGameState>(&saved)
        .unwrap()
        .into_game_state()
        .unwrap();
    assert_eq!(
        derive_views(&restored, None).life_magnitude,
        unbounded(&[P0, P1])
    );
    runner = GameRunner::from_state(restored);
    pass_to_boundary(&mut runner);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(
        engine::game::players::team_life_total(runner.state(), P0),
        before + 3
    );
    assert!(runner.state().unbounded_resources.is_empty());
    assert!(runner.state().unbounded_rising.is_empty());
    let views = derive_views(runner.state(), None);
    assert!(views.life_magnitude.is_empty());
    assert_eq!(views.shared_life[0].current, before + 3);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn archived_four_player_game_projects_its_established_turn_and_life() {
    let state = restore_dump(&gunzip_dump(include_bytes!(
        "../fixtures/tenacity_exquisite_blood_4p.json.gz"
    )));
    assert_eq!(state.players.len(), 4);
    assert_eq!((state.turn_number, state.active_player), (36, P0));
    for viewer in state.players.iter().map(|p| Some(p.id)).chain([None]) {
        let wire = serde_json::to_value(engine::game::derived_views::ClientGameStateRef::wrap(
            &state, viewer,
        ))
        .unwrap();
        assert_eq!(
            wire["derived"]["turn"]["owner"],
            serde_json::json!({"type":"Individual","data":0})
        );
        for player in &state.players {
            assert_eq!(
                wire["derived"]["starting_life"][player.id.0.to_string()],
                40
            );
        }
    }
}

/// Blood Artist aimed at P2: the offer's published ceiling and team B's shared total at the offer.
fn shared_drain_ceiling(scenario: GameScenario) -> (u32, i32) {
    let (runner, _) = shared_altar_offer_in(scenario, "Blood Artist", Some(P2));
    let WaitingFor::LoopShortcut { schema, .. } = &runner.state().waiting_for else {
        unreachable!()
    };
    (
        schema.deliverable_capacity,
        engine::game::players::team_life_total(runner.state(), P2),
    )
}

/// CR 810.4 + CR 810.9 + CR 810.8c: each repetition takes 1 from team B's shared total, 30 less
/// the drive's one drain, so the 29th repetition ends the game. A repetition aimed at P1 instead
/// moves only P0's own total.
#[test]
fn a_shared_drain_offers_one_repetition_per_life_of_the_drained_team() {
    assert_eq!(shared_drain_ceiling(two_headed_giant()), (29, 29));
}

/// The same drain with team B starting at 7 + 6: 12 at the offer, so 12 repetitions.
#[test]
fn a_shared_drain_ceiling_follows_the_drained_teams_total() {
    let mut scenario = two_headed_giant();
    scenario.with_life(P2, 7).with_life(PlayerId(3), 6);
    assert_eq!(shared_drain_ceiling(scenario), (12, 12));
}
