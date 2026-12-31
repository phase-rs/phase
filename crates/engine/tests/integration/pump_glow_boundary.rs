//! Settled endpoint publication, through real public actions. No parser support claims.
//! CR 613.4a-d: compare final CDA, setting, modifier/counter and switched readings.
//! CR 400.7 + CR 702.26b: a surviving occurrence must exist at both endpoints.
//! CR 704.4: publication is not another mid-resolution state-based-action check.
use engine::database::card_db::CardDatabase;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::engine::{
    apply, apply_for_simulation, resolve_all_ready_prefix_with, resume_restored_stack_automation,
    ResolveAllContinuation,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{GameAction, ResolveAllConsentDecision, ResolveAllScope};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    GameState, PersistedGameState, PriorityPassingMode, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

fn db() -> &'static CardDatabase {
    crate::support::shared_card_db().expect("required integration cards")
}
fn scenario() -> GameScenario {
    let mut s = GameScenario::new_n_player(2, 42);
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        s.with_library_top(player, &["Forest", "Island", "Mountain", "Plains"]);
    }
    s
}
fn mana(s: &mut GameScenario, kinds: &[(ManaType, usize)]) {
    s.with_mana_pool(
        P0,
        kinds
            .iter()
            .flat_map(|&(kind, count)| std::iter::repeat_n(kind, count))
            .enumerate()
            .map(|(i, kind)| ManaUnit::new(kind, ObjectId(9900 + i as u64), false, vec![]))
            .collect(),
    );
}
fn pt(state: &GameState, id: ObjectId) -> (Option<i32>, Option<i32>) {
    (
        state.objects[&id].power(Reader::Outside),
        state.objects[&id].toughness(Reader::Outside),
    )
}
// Decode the serialized observation, so these discriminators compile against base production.
fn glows(events: &[GameEvent]) -> Vec<Value> {
    events
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .filter(|e| {
            e["type"] == "PowerToughnessChanged" && e["data"]["kind"] == "BoundaryPresentation"
        })
        .map(|e| e["data"].clone())
        .collect()
}
fn reading(state: &GameState, id: ObjectId, p: i32, t: i32, dp: i64, dt: i64) -> Value {
    json!({"object_id": id, "incarnation": state.objects[&id].incarnation,
        "kind": "BoundaryPresentation", "power": p, "toughness": t, "power_delta": dp, "toughness_delta": dt})
}
fn only(events: &[GameEvent], state: &GameState, id: ObjectId, values: (i32, i32, i64, i64)) {
    assert_eq!(
        glows(events),
        vec![reading(state, id, values.0, values.1, values.2, values.3)]
    );
}
fn complete(state: &GameState) {
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}
fn save(state: &GameState) -> GameState {
    let bytes = serde_json::to_vec(&PersistedGameState::capture(state.clone())).unwrap();
    serde_json::from_slice::<PersistedGameState>(&bytes)
        .unwrap()
        .into_game_state()
        .unwrap()
}
fn pump_stack() -> (ObjectId, GameState) {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Green, 1)]);
    let mut runner = s.build();
    runner.cast(growth).target_object(bear).commit();
    (bear, runner.state().clone())
}

#[test]
fn giant_growth_and_unchanged_pass_publish_once() {
    // Llanowar Elves: "{T}: Add {G}." Giant Growth: "Target creature gets +3/+3 until end of turn."
    let mut s = scenario();
    let elf = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db());
    let opponent = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Green, 1)]);
    let mut runner = s.build();
    let out = runner.cast(spell).target_object(elf).resolve();
    only(out.events(), out.state(), elf, (4, 4, 3, 3));
    complete(out.state());
    assert_eq!(pt(out.state(), opponent), (Some(2), Some(2)));
    let result = runner.act(GameAction::PassPriority).unwrap();
    assert!(glows(&result.events).is_empty());
}

#[test]
fn shield_wall_uses_effective_dirty_and_clean_anthem_baselines() {
    // Glorious Anthem: "Creatures you control get +1/+1."
    // Shield Wall: "Creatures you control get +0/+2 until end of turn."
    // Llanowar Elves: "{T}: Add {G}."
    for settle in [false, true] {
        let mut s = GameScenario::new_with_format(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        s.at_phase(Phase::PreCombatMain);
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let elf = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db());
        let teammate = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
        let opponent = s.add_real_card(
            engine::types::player::PlayerId(2),
            "Grizzly Bears",
            Zone::Battlefield,
            db(),
        );
        s.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db());
        let wall = s.add_real_card(P0, "Shield Wall", Zone::Hand, db());
        mana(&mut s, &[(ManaType::White, 1), (ManaType::Colorless, 1)]);
        let mut r = s.build();
        if settle {
            engine::game::layers::flush_layers(r.state_mut());
        }
        {
            let cast = r.cast(wall).commit(); // Untargeted: no fabricated Shield Wall targets.
            assert!(
                glows(cast.events()).is_empty(),
                "announcing Shield Wall must not present the existing Anthem bonus (settle={settle})"
            );
            // CR 613.4c: Anthem already modifies both creatures before Wall resolves.
            assert_eq!(pt(cast.state(), bear), (Some(3), Some(3)));
            assert_eq!(pt(cast.state(), elf), (Some(2), Some(2)));
        }
        let mut events = r.pass_holding_team().unwrap();
        events.extend(r.pass_holding_team().unwrap());
        let mut actual = glows(&events);
        actual.sort_by_key(|e| e["object_id"].as_u64());
        assert_eq!(
            actual,
            vec![
                reading(r.state(), bear, 3, 5, 0, 2),
                reading(r.state(), elf, 2, 4, 0, 2)
            ]
        );
        assert_eq!(pt(r.state(), teammate), (Some(2), Some(2)));
        assert_eq!(pt(r.state(), opponent), (Some(2), Some(2)));
        complete(r.state());
    }
}

#[test]
fn overrun_presents_every_occurrence_not_only_an_aggregate() {
    // Overrun: "Creatures you control get +3/+3 and gain trample until end of turn. (Each of those creatures can deal excess combat damage to the player or planeswalker it's attacking.)"
    // Llanowar Elves: "{T}: Add {G}."
    for count in [2, 30] {
        let mut s = scenario();
        let ids: Vec<_> = (0..count)
            .map(|_| s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db()))
            .collect();
        let spell = s.add_real_card(P0, "Overrun", Zone::Hand, db());
        mana(&mut s, &[(ManaType::Green, 3), (ManaType::Colorless, 2)]);
        let mut r = s.build();
        let out = r.cast(spell).resolve();
        let mut actual = glows(out.events());
        actual.sort_by_key(|e| e["object_id"].as_u64());
        assert_eq!(
            actual,
            ids.iter()
                .map(|&id| reading(out.state(), id, 4, 4, 3, 3))
                .collect::<Vec<_>>()
        );
        complete(out.state());
    }
}

#[test]
fn shrink_swap_damage_and_equal_swap_are_distinct() {
    // Infest: "All creatures get -2/-2 until end of turn."
    // Inside Out: "Switch target creature's power and toughness until end of turn.\nDraw a card."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    for name in ["Infest", "Inside Out", "Lightning Bolt"] {
        let mut s = scenario();
        let carp = s.add_real_card(P0, "Ancient Carp", Zone::Battlefield, db());
        let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
        let spell = s.add_real_card(P0, name, Zone::Hand, db());
        mana(
            &mut s,
            &[
                (ManaType::Black, 2),
                (ManaType::Red, 1),
                (ManaType::Colorless, 1),
            ],
        );
        let mut r = s.build();
        let out = if name == "Infest" {
            r.cast(spell).resolve()
        } else {
            r.cast(spell).target_object(carp).resolve()
        };
        match name {
            "Infest" => {
                only(out.events(), out.state(), carp, (0, 3, -2, -2));
                assert_eq!(out.zone_of(bear), Zone::Graveyard);
            }
            "Inside Out" => {
                only(out.events(), out.state(), carp, (5, 2, 3, -3));
                out.assert_hand_drawn(P0, 1);
            }
            "Lightning Bolt" => {
                assert_eq!(pt(out.state(), carp), (Some(2), Some(5)));
                assert_eq!(out.state().objects[&carp].damage_marked(Reader::Outside), 3);
                assert!(glows(out.events()).is_empty());
            }
            _ => unreachable!(),
        }
        complete(out.state());
    }
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let swap = s.add_real_card(P0, "Inside Out", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Red, 1), (ManaType::Colorless, 1)]);
    let mut r = s.build();
    let out = r.cast(swap).target_object(bear).resolve();
    out.assert_hand_drawn(P0, 1);
    assert_eq!(out.zone_of(swap), Zone::Graveyard);
    assert!(glows(out.events()).is_empty());
    complete(out.state());
}

#[test]
fn entries_counters_and_type_animation_need_two_creature_endpoints() {
    // Triskelion: "This creature enters with three +1/+1 counters on it.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target."
    // Hardened Scales: "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead."
    // Sol Ring: "{T}: Add {C}{C}."
    // Karn's Touch: "Target noncreature artifact becomes an artifact creature with power and toughness each equal to its mana value until end of turn. (It retains its abilities.)"
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    for scales in [false, true] {
        let mut s = scenario();
        if scales {
            s.add_real_card(P0, "Hardened Scales", Zone::Battlefield, db());
        }
        let target = s.add_real_card(P0, "Triskelion", Zone::Hand, db());
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        mana(&mut s, &[(ManaType::Colorless, 6), (ManaType::Green, 1)]);
        let mut r = s.build();
        let entry = r.cast(target).resolve();
        assert!(glows(entry.events()).is_empty());
        let base = if scales { 5 } else { 4 };
        assert_eq!(pt(entry.state(), target), (Some(base), Some(base)));
        let out = r.cast(growth).target_object(target).resolve();
        only(
            out.events(),
            out.state(),
            target,
            (base + 3, base + 3, 3, 3),
        );
        complete(out.state());
    }
    let mut s = scenario();
    let ring = s.add_real_card(P0, "Sol Ring", Zone::Battlefield, db());
    let touch = s.add_real_card(P0, "Karn's Touch", Zone::Hand, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Blue, 2), (ManaType::Green, 1)]);
    let mut r = s.build();
    let out = r.cast(touch).target_object(ring).resolve();
    assert_eq!(pt(out.state(), ring), (Some(1), Some(1)));
    assert!(glows(out.events()).is_empty());
    let out = r.cast(growth).target_object(ring).resolve();
    only(out.events(), out.state(), ring, (4, 4, 3, 3));
    complete(out.state());
}

#[test]
fn face_down_preserves_modifiers_in_both_orders_and_repeated_conversion_is_resolved() {
    // Cyber Conversion: "Turn target creature face down. It's a 2/2 Cyberman artifact creature."
    // Willbender: "Morph {1}{U} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)\nWhen this creature is turned face up, change the target of target spell or ability with a single target."
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    for pump_first in [false, true] {
        let mut s = scenario();
        let target = s.add_real_card(P0, "Willbender", Zone::Battlefield, db());
        let first = s.add_real_card(P0, "Cyber Conversion", Zone::Hand, db());
        let second = s.add_real_card(P0, "Cyber Conversion", Zone::Hand, db());
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        mana(&mut s, &[(ManaType::Blue, 4), (ManaType::Green, 1)]);
        let mut r = s.build();
        if pump_first {
            let out = r.cast(growth).target_object(target).resolve();
            only(out.events(), out.state(), target, (4, 5, 3, 3));
        }
        let out = r.cast(first).target_object(target).resolve();
        let base = if pump_first { 5 } else { 2 };
        only(out.events(), out.state(), target, (base, base, 1, 0));
        let out = r.cast(second).target_object(target).resolve();
        assert!(glows(out.events()).is_empty());
        assert!(out.events().iter().any(|e|matches!(e,GameEvent::StackResolved{object_id,outcome:engine::types::events::StackResolutionOutcome::Resolved} if *object_id==second)));
        assert!(out.state().objects[&target].face_down);
        if !pump_first {
            let out = r.cast(growth).target_object(target).resolve();
            only(out.events(), out.state(), target, (5, 5, 3, 3));
        }
        complete(r.state());
    }
}

#[test]
fn maro_announcement_and_counter_resolution_are_separate_boundaries() {
    // Maro: "Maro's power and toughness are each equal to the number of cards in your hand."
    // Battlegrowth: "Put a +1/+1 counter on target creature."
    let mut s = scenario();
    let maro = s.add_real_card(P0, "Maro", Zone::Battlefield, db());
    s.with_cards_in_hand(P0, &["Forest", "Island"]);
    let spell = s.add_real_card(P0, "Battlegrowth", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Green, 1)]);
    let mut r = s.build();
    engine::game::layers::flush_layers(r.state_mut());
    assert_eq!(pt(r.state(), maro), (Some(3), Some(3)));
    let out = r.cast(spell).target_object(maro).resolve();
    assert_eq!(
        glows(out.events()),
        vec![
            reading(out.state(), maro, 2, 2, -1, -1),
            reading(out.state(), maro, 3, 3, 1, 1)
        ]
    );
    complete(out.state());
}

#[test]
fn goyf_reads_the_terminal_graveyard_move() {
    // Tarmogoyf: "Tarmogoyf's power is equal to the number of card types among cards in all graveyards and its toughness is equal to that number plus 1."
    // Duress: "Target opponent reveals their hand. You choose a noncreature, nonland card from it. That player discards that card."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    let mut s = scenario();
    let goyf = s.add_real_card(P0, "Tarmogoyf", Zone::Battlefield, db());
    s.add_real_card(P0, "Duress", Zone::Graveyard, db());
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Red, 1)]);
    let mut r = s.build();
    engine::game::layers::flush_layers(r.state_mut());
    assert_eq!(pt(r.state(), goyf), (Some(1), Some(2)));
    let out = r.cast(bolt).target_player(P1).resolve();
    only(out.events(), out.state(), goyf, (2, 3, 1, 1));
    complete(out.state());
}

#[test]
fn blink_and_bounce_exclude_departed_and_successor_occurrences() {
    // Ephemerate: "Exile target creature you control, then return it to the battlefield under its owner's control.\nRebound (If you cast this spell from your hand, exile it as it resolves. At the beginning of your next upkeep, you may cast this card from exile without paying its mana cost.)"
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Unsummon: "Return target creature to its owner's hand."
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let blink = s.add_real_card(P0, "Ephemerate", Zone::Hand, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    let fresh = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    let bounce = s.add_real_card(P0, "Unsummon", Zone::Hand, db());
    mana(
        &mut s,
        &[
            (ManaType::White, 1),
            (ManaType::Green, 2),
            (ManaType::Blue, 1),
        ],
    );
    let mut r = s.build();
    r.cast(blink).target_object(bear).commit();
    r.cast(growth).target_object(bear).commit();
    let old = r.state().objects[&bear].incarnation;
    let mut pumped = Vec::new();
    for _ in 0..2 {
        pumped.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    only(&pumped, r.state(), bear, (5, 5, 3, 3));
    assert_eq!(r.state().stack.len(), 1);
    let mut returned = Vec::new();
    for _ in 0..2 {
        returned.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert_eq!(pt(r.state(), bear), (Some(2), Some(2)));
    assert_ne!(old, r.state().objects[&bear].incarnation);
    assert!(glows(&returned).is_empty());
    let out = r.cast(fresh).target_object(bear).resolve();
    only(out.events(), out.state(), bear, (5, 5, 3, 3));
    let out = r.cast(bounce).target_object(bear).resolve();
    assert_eq!(out.zone_of(bear), Zone::Hand);
    assert!(glows(out.events()).is_empty());
    complete(out.state());
    // Stop before rebound's next upkeep; phasing and cleanup use fresh runners.
}

#[test]
fn phasing_excludes_the_recipient_but_not_unphased_beneficiaries() {
    // Reality Ripple: "Target artifact, creature, or land phases out. (While it's phased out, it's treated as though it doesn't exist. It phases in before its controller untaps during their next untap step.)"
    // Elesh Norn, Grand Cenobite: "Vigilance\nOther creatures you control get +2/+2.\nCreatures your opponents control get -2/-2."
    // Garruk's Packleader: "Whenever another creature you control with power 3 or greater enters, you may draw a card."
    let mut s = scenario();
    let pack = s.add_real_card(P0, "Garruk's Packleader", Zone::Battlefield, db());
    let norn = s.add_real_card(P1, "Elesh Norn, Grand Cenobite", Zone::Battlefield, db());
    let ripple = s.add_real_card(P0, "Reality Ripple", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Blue, 1), (ManaType::Colorless, 1)]);
    let mut r = s.build();
    engine::game::layers::flush_layers(r.state_mut());
    assert_eq!(pt(r.state(), pack), (Some(2), Some(2)));
    let epoch = r.state().objects[&norn].incarnation;
    let out = r.cast(ripple).target_object(norn).resolve();
    only(out.events(), out.state(), pack, (4, 4, 2, 2));
    assert!(!out.state().objects[&norn].is_phased_in());
    assert_eq!(out.state().objects[&norn].incarnation, epoch);
    complete(out.state());
}

#[test]
fn speculative_growth_has_the_same_rules_but_no_presentation() {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    let (bear, mut live) = pump_stack();
    apply(&mut live, P0, GameAction::PassPriority).unwrap();
    let mut probe = live.clone();
    let simulated = apply_for_simulation(&mut probe, P1, GameAction::PassPriority).unwrap();
    let result = apply(&mut live, P1, GameAction::PassPriority).unwrap();
    assert_eq!(pt(&probe, bear), (Some(5), Some(5)));
    assert_eq!(pt(&live, bear), pt(&probe, bear));
    assert!(glows(&simulated.events).is_empty());
    only(&result.events, &live, bear, (5, 5, 3, 3));
    let rules = |events: &[GameEvent]| {
        events
            .iter()
            .map(|e| serde_json::to_value(e).unwrap())
            .filter(|e| e["data"]["kind"] != "BoundaryPresentation")
            .collect::<Vec<_>>()
    };
    assert_eq!(rules(&result.events), rules(&simulated.events));
    complete(&live);
    complete(&probe);
}

#[test]
fn current_writer_save_resumes_in_the_explicit_runner() {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    let (bear, mut state) = pump_stack();
    for actor in [P0, P1] {
        apply(
            &mut state,
            actor,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::FullControl,
                boundary: None,
            },
        )
        .unwrap();
    }
    apply(
        &mut state,
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 1,
            scope: ResolveAllScope::Shared,
        },
    )
    .unwrap();
    let WaitingFor::ResolveAllConsent { epoch, .. } = state.waiting_for else {
        panic!("shared consent")
    };
    apply(
        &mut state,
        P1,
        GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        },
    )
    .unwrap();
    assert_eq!(state.stack.len(), 1);
    assert!(state.stack_resolution_session.is_some());
    let mut restored = save(&state);
    assert_eq!(pt(&restored, bear), (Some(2), Some(2)));
    assert_eq!(restored.stack, state.stack);
    let blocked = resume_restored_stack_automation(&mut restored).unwrap();
    assert!(glows(&blocked.action_result().events).is_empty());
    assert_eq!(restored.stack.len(), 1);
    for actor in [P0, P1] {
        let result = apply(
            &mut restored,
            actor,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::Standard,
                boundary: None,
            },
        )
        .unwrap();
        assert!(glows(&result.events).is_empty());
        assert_eq!(restored.stack.len(), 1);
    }
    let result = resume_restored_stack_automation(&mut restored).unwrap();
    only(
        &result.action_result().events,
        &restored,
        bear,
        (5, 5, 3, 3),
    );
    complete(&restored);
    let next = resume_restored_stack_automation(&mut restored).unwrap();
    assert!(glows(&next.action_result().events).is_empty());
}

fn legacy_ready(state: &mut GameState) {
    apply(
        state,
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 2,
            scope: ResolveAllScope::Shared,
        },
    )
    .unwrap();
    let WaitingFor::ResolveAllConsent { epoch, .. } = state.waiting_for else {
        panic!("consent")
    };
    // Deliberate legacy reader fixture, not a current-writer session.
    state
        .resolve_all_consent_run
        .as_mut()
        .unwrap()
        .auto_pass_baseline = None;
    apply(
        state,
        P1,
        GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        },
    )
    .unwrap();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ResolveAllReady { .. }
    ));
}
#[test]
fn accepted_legacy_prefix_publishes_after_its_terminal_event() {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Green, 1), (ManaType::Red, 1)]);
    let mut r = s.build();
    r.cast(growth).target_object(bear).commit();
    r.cast(bolt).target_player(P1).commit();
    let state = r.state_mut();
    legacy_ready(state);
    let result =
        resolve_all_ready_prefix_with(state, P0, ResolveAllContinuation::StopAtPriority).unwrap();
    assert_eq!(result.items_resolved, 2);
    only(&result.events, state, bear, (5, 5, 3, 3));
    complete(state);
    assert_eq!(state.players[1].life, 17);
    let terminal = result
        .events
        .iter()
        .position(|e| matches!(e,GameEvent::StackResolved{object_id,..} if *object_id==growth))
        .unwrap();
    let glow = result
        .events
        .iter()
        .position(|e| !glows(std::slice::from_ref(e)).is_empty())
        .unwrap();
    assert!(terminal < glow);
}
#[test]
fn refused_stand_firm_proof_is_published_only_by_the_parked_remainder() {
    // Stand Firm: "Target creature gets +1/+1 until end of turn. Scry 2. (Look at the top two cards of your library, then put any number of them on the bottom and the rest on top in any order.)"
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let firm = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Stand Firm",
            true,
            "Target creature gets +1/+1 until end of turn. Scry 2. (Look at the top two cards of your library, then put any number of them on the bottom and the rest on top in any order.)",
        )
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            generic: 0,
            shards: vec![engine::types::mana::ManaCostShard::White],
        })
        .id();
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    mana(&mut s, &[(ManaType::White, 1), (ManaType::Red, 1)]);
    let mut r = s.build();
    r.cast(firm).target_object(bear).commit();
    r.cast(bolt).target_player(P1).commit();
    let state = r.state_mut();
    legacy_ready(state);
    let mut stopped = state.clone();
    let prefix =
        resolve_all_ready_prefix_with(&mut stopped, P0, ResolveAllContinuation::StopAtPriority)
            .unwrap();
    assert_eq!(prefix.items_resolved, 1);
    assert_eq!(pt(&stopped, bear), (Some(2), Some(2)));
    assert!(glows(&prefix.events).is_empty());
    let result =
        resolve_all_ready_prefix_with(state, P0, ResolveAllContinuation::AutoPassRemainder)
            .unwrap();
    let WaitingFor::ScryChoice { player, cards } = state.waiting_for.clone() else {
        panic!("Stand Firm ScryChoice")
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 2);
    only(&result.events, state, bear, (3, 3, 1, 1));
    let mut restored = save(state);
    for board in [state, &mut restored] {
        let done = apply(
            board,
            player,
            GameAction::SelectCards {
                cards: cards.clone(),
            },
        )
        .unwrap();
        assert!(glows(&done.events).is_empty());
        assert_eq!(board.objects[&firm].zone, Zone::Graveyard);
        complete(board);
    }
}

#[test]
fn debug_anthem_creation_publishes_only_the_preexisting_bear() {
    // Glorious Anthem: "Creatures you control get +1/+1."
    use engine::game::{create_debug_cards, debug_card_entry_source, DebugCardCreateRequest};
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let mut r = s.build();
    let state = r.state_mut();
    state.format_config = state.format_config.clone().with_sandbox();
    state.debug_mode = true;
    for (count, zone) in [
        (0, Zone::Battlefield),
        (1, Zone::Hand),
        (1, Zone::Battlefield),
    ] {
        let result = create_debug_cards(
            state,
            DebugCardCreateRequest {
                actor: P0,
                owner: P0,
                zone,
                count,
                source: debug_card_entry_source(
                    db(),
                    db().get_face_by_name("Glorious Anthem").unwrap(),
                ),
                attach_to: None,
                run_etb: true,
                nonlegendary: false,
                creation_kind: engine::types::actions::DebugCardCreationKind::Card,
            },
        )
        .unwrap();
        if zone == Zone::Battlefield && count == 1 {
            only(&result.events, state, bear, (3, 3, 1, 1));
        } else {
            if zone == Zone::Hand {
                // The card really arrived, so the empty glow list is the card's doing, not a no-op's.
                let anthems = state
                    .players
                    .iter()
                    .find(|p| p.id == P0)
                    .unwrap()
                    .hand
                    .iter()
                    .filter(|id| state.objects[id].name == "Glorious Anthem")
                    .count();
                assert_eq!(anthems, 1, "one Glorious Anthem must reach P0's hand");
            }
            assert!(glows(&result.events).is_empty());
        }
    }
}

#[test]
fn brave_kin_activation_and_simultaneous_cleanup_publish_final_readings() {
    // Brave-Kin Duo: "{1}, {T}: Target creature gets +1/+1 until end of turn. Activate only as a sorcery."
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    for damage in [false, true] {
        let mut s = scenario();
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let duo = s.add_real_card(P0, "Brave-Kin Duo", Zone::Battlefield, db());
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        mana(
            &mut s,
            &[
                (ManaType::Green, 1),
                (ManaType::Red, 1),
                (ManaType::Colorless, 1),
            ],
        );
        let mut r = s.build();
        if damage {
            let out = r.cast(growth).target_object(bear).resolve();
            only(out.events(), out.state(), bear, (5, 5, 3, 3));
            let out = r.cast(bolt).target_object(bear).resolve();
            assert!(glows(out.events()).is_empty());
            assert_eq!(out.state().objects[&bear].damage_marked(Reader::Outside), 3);
        } else {
            let out = r.activate(duo, 0).target_object(bear).resolve();
            only(out.events(), out.state(), bear, (3, 3, 1, 1));
            assert!(out.state().objects[&duo].tapped);
        }
        for _ in 0..64 {
            if r.state().phase == Phase::End {
                break;
            }
            match r.state().waiting_for.clone() {
                WaitingFor::Priority { player } => {
                    apply(r.state_mut(), player, GameAction::PassPriority).unwrap();
                }
                WaitingFor::DeclareAttackers { .. } => {
                    r.declare_attackers(&[]).unwrap();
                }
                WaitingFor::DeclareBlockers { .. } => {
                    r.declare_blockers(&[]).unwrap();
                }
                other => panic!("end-step progression: {other:?}"),
            }
        }
        assert_eq!(r.state().phase, Phase::End);
        let bonus = if damage { 3 } else { 1 };
        assert_eq!(pt(r.state(), bear), (Some(2 + bonus), Some(2 + bonus)));
        let turn = r.state().turn_number;
        let mut events = Vec::new();
        for _ in 0..16 {
            if r.state().turn_number > turn {
                break;
            }
            let WaitingFor::Priority { player } = r.state().waiting_for else {
                panic!("cleanup progression: {:?}", r.state().waiting_for)
            };
            events.extend(
                apply(r.state_mut(), player, GameAction::PassPriority)
                    .unwrap()
                    .events,
            );
        }
        assert!(
            r.state().turn_number > turn,
            "normal cleanup reached the next turn"
        );
        // CR 514.2: damage removal and end-of-turn expiry happen simultaneously.
        assert_eq!(r.state().objects[&bear].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&bear].damage_marked(Reader::Outside), 0);
        only(
            &events,
            r.state(),
            bear,
            (2, 2, -i64::from(bonus), -i64::from(bonus)),
        );
    }
}

#[test]
fn mutate_compares_only_the_survivor_and_rejection_cannot_publish() {
    use engine::game::merge::MergeSide;
    use engine::types::actions::AlternativeCastDecision;
    use engine::types::game_state::CastingVariant;
    // Gemrazer: "Mutate {1}{G}{G} (If you cast this spell for its mutate cost, put it over or under target non-Human creature you own. They mutate into the creature on top plus all abilities from under it.)\nReach, trample\nWhenever this creature mutates, destroy target artifact or enchantment an opponent controls."
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    for side in [MergeSide::Top, MergeSide::Bottom] {
        let mut s = scenario();
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let gem = s.add_real_card(P0, "Gemrazer", Zone::Hand, db());
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        mana(&mut s, &[(ManaType::Green, 4)]);
        let mut r = s.build();
        let epoch = r.state().objects[&bear].incarnation;
        let out = r
            .cast(gem)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .casting_variant(CastingVariant::Mutate)
            .target_object(bear)
            .resolve();
        assert!(
            matches!(out.final_waiting_for(),WaitingFor::MutateMergeChoice{merging_id,target_id,..} if *merging_id==gem && *target_id==bear)
        );
        let done = r.act(GameAction::ChooseMutateMergeSide { side }).unwrap();
        assert_eq!(r.state().objects[&bear].incarnation, epoch);
        if side == MergeSide::Top {
            only(&done.events, r.state(), bear, (4, 4, 2, 2));
        } else {
            assert!(glows(&done.events).is_empty());
        }
        let base = if side == MergeSide::Top { 4 } else { 2 };
        let out = r.cast(growth).target_object(bear).resolve();
        only(out.events(), out.state(), bear, (base + 3, base + 3, 3, 3));
        complete(out.state());
        let before = r.state().clone();
        assert!(r.act(GameAction::ChooseMutateMergeSide { side }).is_err());
        assert_eq!(r.state(), &before);
    }
}

#[test]
fn lapsed_rubinia_baseline_is_read_settled_without_mutating_the_saved_input() {
    // Rubinia Soulsinger: "You may choose not to untap Rubinia Soulsinger during your untap step.\n{T}: Gain control of target creature for as long as you control Rubinia Soulsinger and Rubinia Soulsinger remains tapped."
    // Glorious Anthem: "Creatures you control get +1/+1."
    let mut s = scenario();
    let rubinia = s.add_real_card(P0, "Rubinia Soulsinger", Zone::Battlefield, db());
    s.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db());
    let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let mut r = s.build();
    let out = r.activate(rubinia, 0).target_object(bear).resolve();
    only(out.events(), out.state(), bear, (3, 3, 1, 1));
    assert_eq!(out.state().objects[&bear].controller, P0);
    let mut saved = r.state().clone();
    saved.objects.get_mut(&rubinia).unwrap().tapped = false;
    assert!(!saved.layers_dirty.is_dirty());
    let serialized = serde_json::to_value(&saved).unwrap();
    let mut live = saved.clone();
    let result = apply(&mut live, P0, GameAction::PassPriority).unwrap();
    assert_eq!(live.objects[&bear].controller, P1);
    assert_eq!(pt(&live, bear), (Some(2), Some(2)));
    assert!(glows(&result.events).is_empty());
    assert_eq!(serde_json::to_value(&saved).unwrap(), serialized);
}

#[test]
fn real_phasing_excludes_both_single_and_mass_recipients() {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Llanowar Elves: "{T}: Add {G}."
    // Reality Ripple: "Target artifact, creature, or land phases out. (While it's phased out, it's treated as though it doesn't exist. It phases in before its controller untaps during their next untap step.)"
    // Teferi's Protection: "Until your next turn, your life total can't change and you gain protection from everything. All permanents you control phase out. (While they're phased out, they're treated as though they don't exist. They phase in before you untap during your untap step.)\nExile Teferi's Protection."
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let elf = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    let ripple = s.add_real_card(P0, "Reality Ripple", Zone::Hand, db());
    let protection = s.add_real_card(P0, "Teferi's Protection", Zone::Hand, db());
    mana(
        &mut s,
        &[
            (ManaType::Green, 1),
            (ManaType::Blue, 1),
            (ManaType::White, 1),
            (ManaType::Colorless, 3),
        ],
    );
    let mut r = s.build();
    let epoch = r.state().objects[&bear].incarnation;
    let out = r.cast(growth).target_object(bear).resolve();
    only(out.events(), out.state(), bear, (5, 5, 3, 3));
    let out = r.cast(ripple).target_object(bear).resolve();
    assert!(!out.state().objects[&bear].is_phased_in());
    assert!(glows(out.events()).is_empty());
    let out = r.cast(protection).resolve();
    assert!(!out.state().objects[&bear].is_phased_in());
    assert!(!out.state().objects[&elf].is_phased_in());
    assert_eq!(out.state().objects[&bear].incarnation, epoch);
    assert!(glows(out.events()).is_empty());
    complete(out.state());
}

#[test]
fn horde_late_counter_cost_is_settled_in_the_remainder_and_on_the_wire() {
    use engine::types::format::{ChallengeDeck, FormatConfig, HordePostCombatActivation};
    // Bottle Gnomes: "Sacrifice this creature: You gain 3 life."
    // Spike Feeder: "This creature enters with two +1/+1 counters on it.\n{2}, Remove a +1/+1 counter from this creature: Put a +1/+1 counter on target creature.\nRemove a +1/+1 counter from this creature: You gain 2 life."
    let mut rules = ChallengeDeck::CybermanHorde.default_ruleset();
    rules.post_combat_activation = HordePostCombatActivation::OncePerPermanent;
    let mut s = GameScenario::new_with_format(FormatConfig::horde(rules), 2, 42);
    s.at_phase(Phase::EndCombat);
    let gnomes = s.add_real_card(P0, "Bottle Gnomes", Zone::Battlefield, db());
    let feeder = s.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db());
    s.with_library_top(P0, &["Forest", "Island"]);
    let mut r = s.build();
    r.state_mut().active_player = P0;
    r.state_mut().priority_player = P0;
    r.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    for _ in 0..4 {
        if !r.state().stack.is_empty() {
            break;
        }
        r.pass_holding_team().unwrap();
    }
    assert_eq!(r.state().phase, Phase::PostCombatMain);
    assert_eq!(r.state().stack.back().unwrap().source_id, gnomes);
    assert_eq!(pt(r.state(), feeder), (Some(2), Some(2)));
    // CR 117.4 + CR 805.5b: record P0's pass before requesting as P1.
    // The legacy fallback owns only the requester's durable pass; in this
    // shared-turn format it cannot also pass the other side. P1's remainder
    // pass must finish the existing round, resolving Gnomes and announcing
    // the queued Feeder activation within that same priority pipeline.
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    let passed = r.pass_holding_team().unwrap();
    assert!(glows(&passed).is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P1));
    assert!(r.state().priority_passes.contains(&P0));
    assert!(!r.state().priority_passes.contains(&P1));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack.back().unwrap().source_id, gnomes);
    assert_eq!(r.state().horde_postcombat_activation_queue, vec![feeder]);
    // CR 122.1a + CR 613.4c: Feeder's two entered counters make its printed 0/0 a 2/2.
    assert_eq!(
        r.state().objects[&feeder]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2),
    );
    let state = r.state_mut();
    let requester = P1;
    apply(
        state,
        requester,
        GameAction::BeginResolveAll {
            max_resolutions: 1,
            scope: ResolveAllScope::Shared,
        },
    )
    .unwrap();
    let WaitingFor::ResolveAllConsent { epoch, .. } = state.waiting_for else {
        panic!("Horde shared consent")
    };
    state
        .resolve_all_consent_run
        .as_mut()
        .unwrap()
        .auto_pass_baseline = None;
    apply(
        state,
        if requester == P0 { P1 } else { P0 },
        GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        },
    )
    .unwrap();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ResolveAllReady { .. }
    ));
    assert!(state.auto_pass.is_empty());
    let gnomes_entry = state.stack.back().unwrap().id;
    let mut stopped = state.clone();
    let prefix = resolve_all_ready_prefix_with(
        &mut stopped,
        requester,
        ResolveAllContinuation::StopAtPriority,
    )
    .unwrap();
    assert_eq!(prefix.items_resolved, 0);
    assert_eq!(pt(&stopped, feeder), (Some(2), Some(2)));
    let result =
        resolve_all_ready_prefix_with(state, requester, ResolveAllContinuation::AutoPassRemainder)
            .unwrap();
    // CR 602.2b + CR 601.2h: the late activation pays its counter cost before resolution.
    assert!(
        result.events.iter().any(|event| matches!(
            event,
            GameEvent::CounterRemoved {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 1,
                ..
            } if *object_id == feeder
        )),
        "the remainder must pay Feeder's late counter cost: {:?}; wait={:?}; stack={:?}; queue={:?}",
        result.events, state.waiting_for, state.stack, state.horde_postcombat_activation_queue,
    );
    assert_eq!(
        state.objects[&feeder]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1),
    );
    only(&result.events, state, feeder, (1, 1, -1, -1));
    assert_eq!(pt(state, feeder), (Some(1), Some(1)));
    assert_eq!(result.items_resolved, 1);
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Resolved }
            if *object_id == gnomes_entry
    )));
    assert_eq!(state.objects[&gnomes].zone, Zone::Graveyard);
    assert!(state.horde_postcombat_activation_queue.is_empty());
    assert_eq!(state.stack.len(), 1);
    assert!(matches!(
        &state.stack.back().unwrap().kind,
        StackEntryKind::ActivatedAbility { source_id, .. } if *source_id == feeder
    ));
    assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0));
    for viewer in [Some(P0), Some(P1), None] {
        let wire = serde_json::to_value(engine::game::derived_views::ClientGameStateRef::wrap(
            state, viewer,
        ))
        .unwrap();
        assert_eq!(wire["state"]["objects"][feeder.0.to_string()]["power"], 1);
        assert_eq!(
            wire["state"]["objects"][feeder.0.to_string()]["toughness"],
            1
        );
    }
    let next = apply(state, P1, GameAction::SetPhaseStops { stops: Vec::new() }).unwrap();
    assert!(glows(&next.events).is_empty());
}

#[test]
fn packleader_observes_entered_counters_not_the_later_presentation() {
    // Garruk's Packleader: "Whenever another creature you control with power 3 or greater enters, you may draw a card."
    // Triskelion: "This creature enters with three +1/+1 counters on it.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target."
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Cyber Conversion: "Turn target creature face down. It's a 2/2 Cyberman artifact creature."
    for accept in [true, false] {
        let mut s = scenario();
        let pack = s.add_real_card(P0, "Garruk's Packleader", Zone::Battlefield, db());
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let trisk = s.add_real_card(P0, "Triskelion", Zone::Hand, db());
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        let conversion = s.add_real_card(P0, "Cyber Conversion", Zone::Hand, db());
        let threshold_bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let bear_growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        mana(
            &mut s,
            &[
                (ManaType::Colorless, 6),
                (ManaType::Green, 2),
                (ManaType::Blue, 2),
            ],
        );
        let mut r = s.build();
        // CR 603.6a + CR 603.6d: entry counters count toward Packleader's threshold.
        // CR 603.5: the optional draw is chosen during the real trigger's resolution.
        // AbilityTriggered is observer-gated bookkeeping, not an unconditional report.
        let entered = r.cast(trisk).commit().stop_at_optional().resolve();
        assert!(glows(entered.events()).is_empty());
        assert_eq!(pt(entered.state(), trisk), (Some(4), Some(4)));
        assert_eq!(
            entered.state().objects[&trisk]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&3)
        );
        assert!(matches!(
            entered.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, source_id, .. } if *player == P0 && *source_id == pack
        ));
        let trigger = entered
            .state()
            .resolving_stack_entry
            .as_ref()
            .expect("Packleader's resolving trigger");
        assert_eq!(trigger.source_id, pack);
        assert_eq!(trigger.controller, P0);
        assert!(
            matches!(&trigger.kind,StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == pack)
        );
        let trigger_id = trigger.id;
        let pushed: Vec<_> = entered
            .events()
            .iter()
            .filter_map(|event| match event {
                GameEvent::StackPushed { object_id } => Some(*object_id),
                _ => None,
            })
            .collect();
        assert_eq!(pushed, vec![trisk, trigger_id]);
        entered.assert_hand_drawn(P0, 0);
        let hand_before = r.state().players[0].hand.len();
        let done = r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
        assert_eq!(done.events.iter().filter(|event|matches!(event,GameEvent::CardDrawn { player_id, .. } if *player_id == P0)).count(),usize::from(accept));
        assert_eq!(
            r.state().players[0].hand.len(),
            hand_before + usize::from(accept)
        );
        assert!(done.events.iter().any(|event|matches!(event,
            GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Resolved } if *object_id == trigger_id
        )));
        assert!(glows(&done.events).is_empty());
        complete(r.state());
        // CR 603.2 + CR 603.6a: later pumps, including crossing 3 power on an
        // already-present Bear, do not create another enters trigger.
        for (spell, target, values) in [
            (growth, trisk, (7, 7, 3, 3)),
            (bear_growth, threshold_bear, (5, 5, 3, 3)),
        ] {
            let out = r
                .cast(spell)
                .target_object(target)
                .commit()
                .stop_at_optional()
                .resolve();
            only(out.events(), out.state(), target, values);
            let pushed: Vec<_> = out
                .events()
                .iter()
                .filter_map(|event| match event {
                    GameEvent::StackPushed { object_id } => Some(*object_id),
                    _ => None,
                })
                .collect();
            assert_eq!(pushed, vec![spell]);
            out.assert_hand_drawn(P0, 0);
            assert_eq!(pt(out.state(), bear), (Some(2), Some(2)));
            complete(out.state());
        }
        let out = r
            .cast(conversion)
            .target_object(pack)
            .commit()
            .stop_at_optional()
            .resolve();
        only(out.events(), out.state(), pack, (2, 2, -2, -2));
        assert_eq!(pt(out.state(), bear), (Some(2), Some(2)));
        out.assert_hand_drawn(P0, 0);
        complete(out.state());
    }
}

#[test]
fn game_ending_legacy_remainder_still_publishes_the_final_growth() {
    // Elesh Norn, Grand Cenobite: "Vigilance\nOther creatures you control get +2/+2.\nCreatures your opponents control get -2/-2."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Garruk's Packleader is only a 2/2 body for the Growth to land on (its draw trigger is not used).
    // The last item of the remainder ends the game: the earlier Growth is still published,
    // and the opposing Norn stays in play with its debuff (no change to report from it).
    let mut s = scenario();
    let pack = s.add_real_card(P0, "Garruk's Packleader", Zone::Battlefield, db());
    s.add_real_card(P1, "Elesh Norn, Grand Cenobite", Zone::Battlefield, db());
    s.with_life(P1, 3);
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Red, 1), (ManaType::Green, 1)]);
    let mut r = s.build();
    r.cast(bolt).target_player(P1).commit();
    r.cast(growth).target_object(pack).commit();
    assert_eq!(pt(r.state(), pack), (Some(2), Some(2)));
    legacy_ready(r.state_mut());
    let result =
        resolve_all_ready_prefix_with(r.state_mut(), P0, ResolveAllContinuation::AutoPassRemainder)
            .unwrap();
    assert!(
        matches!(r.state().waiting_for, WaitingFor::GameOver { winner: Some(winner) } if winner == P0),
        "the remainder must end the game for P0, got {:?}",
        r.state().waiting_for
    );
    only(&result.events, r.state(), pack, (5, 5, 3, 3));
}

#[test]
fn phase_in_does_not_pair_across_the_hidden_interval_or_restart_rubinias_duration() {
    // Rubinia Soulsinger: "You may choose not to untap Rubinia Soulsinger during your untap step.\n{T}: Gain control of target creature for as long as you control Rubinia Soulsinger and Rubinia Soulsinger remains tapped."
    // Glorious Anthem: "Creatures you control get +1/+1."
    // Reality Ripple: "Target artifact, creature, or land phases out. (While it's phased out, it's treated as though it doesn't exist. It phases in before its controller untaps during their next untap step.)"
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    for source in [false, true] {
        let mut s = scenario();
        let bear = s.add_real_card(
            if source { P1 } else { P0 },
            "Grizzly Bears",
            Zone::Battlefield,
            db(),
        );
        let rubinia = if source {
            Some(s.add_real_card(P0, "Rubinia Soulsinger", Zone::Battlefield, db()))
        } else {
            None
        };
        if source {
            s.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db());
        }
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        let fresh = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        let ripple = s.add_real_card(P0, "Reality Ripple", Zone::Hand, db());
        s.add_basic_land(P0, engine::types::mana::ManaColor::Green);
        mana(
            &mut s,
            &[
                (ManaType::Green, 1),
                (ManaType::Blue, 1),
                (ManaType::Colorless, 1),
            ],
        );
        let mut r = s.build();
        if let Some(rubinia) = rubinia {
            let out = r.activate(rubinia, 0).target_object(bear).resolve();
            only(out.events(), out.state(), bear, (3, 3, 1, 1));
        } else {
            let out = r.cast(growth).target_object(bear).resolve();
            only(out.events(), out.state(), bear, (5, 5, 3, 3));
        }
        let phased = rubinia.unwrap_or(bear);
        let bear_epoch = r.state().objects[&bear].incarnation;
        let epoch = r.state().objects[&phased].incarnation;
        let out = r.cast(ripple).target_object(phased).resolve();
        assert!(!out.state().objects[&phased].is_phased_in());
        if source {
            only(out.events(), out.state(), bear, (2, 2, -1, -1));
            assert_eq!(out.state().objects[&bear].controller, P1);
        } else {
            assert!(glows(out.events()).is_empty());
        }
        let mut events = Vec::new();
        for _ in 0..100 {
            if r.state().objects[&phased].is_phased_in()
                && matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0)
            {
                break;
            }
            let result = match r.state().waiting_for.clone() {
                WaitingFor::Priority { player } => {
                    apply(r.state_mut(), player, GameAction::PassPriority).unwrap()
                }
                WaitingFor::DeclareAttackers { .. } => r.declare_attackers(&[]).unwrap(),
                WaitingFor::DeclareBlockers { .. } => r.declare_blockers(&[]).unwrap(),
                WaitingFor::UntapChoice { .. } => r
                    .act(GameAction::ChooseUntap {
                        object_id: phased,
                        untap: true,
                    })
                    .unwrap(),
                other => panic!("unexpected normal phase-in prompt: {other:?}"),
            };
            events.extend(result.events);
        }
        assert!(r.state().objects[&phased].is_phased_in());
        assert_eq!(r.state().objects[&phased].incarnation, epoch);
        assert!(
            glows(&events).is_empty(),
            "no cross-phasing recipient pair or resurrected control bonus"
        );
        if source {
            assert_eq!(r.state().objects[&bear].controller, P1);
            assert_eq!(pt(r.state(), bear), (Some(2), Some(2)));
        } else {
            assert_eq!(pt(r.state(), bear), (Some(2), Some(2)));
        }
        let out = r.cast(fresh).target_object(bear).resolve();
        only(out.events(), out.state(), bear, (5, 5, 3, 3));
        assert_eq!(out.state().objects[&bear].incarnation, bear_epoch);
        assert_eq!(
            out.state().objects[&bear].controller,
            if source { P1 } else { P0 }
        );
        complete(out.state());
    }
}

/// The published priority window identity for one viewer, read from the production envelope.
fn window(state: &GameState, viewer: Option<PlayerId>) -> u64 {
    let wire = serde_json::to_value(ClientGameStateRef::wrap(state, viewer))
        .expect("client envelope serializes");
    wire["derived"]["priority_window_identity"]
        .as_u64()
        .expect("reach: ordinary Priority publishes the identity")
}
/// Every seat and the spectator read one value; returns it.
#[track_caller]
fn windows_agree(state: &GameState) -> u64 {
    let spectator = window(state, None);
    for seat in [P0, P1] {
        assert_eq!(window(state, Some(seat)), spectator, "seat {seat:?}");
    }
    assert_eq!(spectator, state.priority_windows_opened);
    spectator
}

#[test]
fn restored_stack_automation_resume_advances_the_identity_when_it_progresses() {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // CR 117.4 + CR 117.3b: the explicit resume's passes resolve the spell and hand priority on.
    let (bear, mut state) = pump_stack();
    for actor in [P0, P1] {
        apply(
            &mut state,
            actor,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::FullControl,
                boundary: None,
            },
        )
        .unwrap();
    }
    apply(
        &mut state,
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 1,
            scope: ResolveAllScope::Shared,
        },
    )
    .unwrap();
    let WaitingFor::ResolveAllConsent { epoch, .. } = state.waiting_for else {
        panic!("shared consent")
    };
    apply(
        &mut state,
        P1,
        GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        },
    )
    .unwrap();
    let mut restored = save(&state);
    // The counter is runtime-only: a restore restarts it, and every viewer reads the same value.
    let w0 = windows_agree(&restored);

    // Blocked (Full Control retains the window): nothing passed, nothing published.
    resume_restored_stack_automation(&mut restored).unwrap();
    assert_eq!(restored.stack.len(), 1, "reach: the stack is still held");
    assert_eq!(windows_agree(&restored), w0);
    for actor in [P0, P1] {
        apply(
            &mut restored,
            actor,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::Standard,
                boundary: None,
            },
        )
        .unwrap();
    }
    assert_eq!(restored.stack.len(), 1, "reach: still unresolved");
    assert_eq!(windows_agree(&restored), w0);

    // Progressed: the spell resolves and ordinary Priority is a new decision for every viewer.
    resume_restored_stack_automation(&mut restored).unwrap();
    assert_eq!(pt(&restored, bear), (Some(5), Some(5)));
    complete(&restored);
    assert_eq!(windows_agree(&restored), w0 + 1);

    // A final no-op resume resolves nothing and publishes nothing.
    resume_restored_stack_automation(&mut restored).unwrap();
    assert_eq!(windows_agree(&restored), w0 + 1);
}

#[test]
fn ready_prefix_publishes_per_applied_boundary_and_a_refusal_publishes_none() {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    let build = || {
        let mut s = scenario();
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        mana(&mut s, &[(ManaType::Green, 1), (ManaType::Red, 1)]);
        let mut r = s.build();
        r.cast(growth).target_object(bear).commit();
        r.cast(bolt).target_player(P1).commit();
        r.state().clone()
    };

    // StopAtPriority: each proven item opens its window through the ordinary writer, so the
    // delta equals the items resolved; the prefix adds nothing of its own.
    let mut state = build();
    legacy_ready(&mut state);
    let c = state.priority_windows_opened;
    let result =
        resolve_all_ready_prefix_with(&mut state, P0, ResolveAllContinuation::StopAtPriority)
            .unwrap();
    assert_eq!(result.items_resolved, 2);
    complete(&state);
    assert_eq!(
        state.priority_windows_opened,
        c + u64::from(result.items_resolved)
    );
    windows_agree(&state);

    // AutoPassRemainder after a refused proof. Bolting Doomed Traveler puts its dies trigger on
    // the stack (CR 603.3), so the engine's proof guard refuses that item and publishes nothing
    // itself; the installed Auto-pass remainder then resolves the Bolt and owes exactly one
    // window.
    // Doomed Traveler: "When this creature dies, create a 1/1 white Spirit creature token with flying."
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let traveler = s.add_real_card(P0, "Doomed Traveler", Zone::Battlefield, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Green, 1), (ManaType::Red, 1)]);
    let mut r = s.build();
    r.cast(growth).target_object(bear).commit();
    r.cast(bolt).target_object(traveler).commit();
    let mut state = r.state().clone();
    legacy_ready(&mut state);
    let mut stopped = state.clone();
    let c = stopped.priority_windows_opened;
    let prefix =
        resolve_all_ready_prefix_with(&mut stopped, P0, ResolveAllContinuation::StopAtPriority)
            .unwrap();
    assert_eq!(
        prefix.items_resolved, 0,
        "reach: the proof refused the dies-trigger item"
    );
    assert_eq!(
        stopped.priority_windows_opened, c,
        "a refused proof publishes nothing"
    );
    let c = state.priority_windows_opened;
    let result =
        resolve_all_ready_prefix_with(&mut state, P0, ResolveAllContinuation::AutoPassRemainder)
            .unwrap();
    // The drive passed for the requester and resolved Lightning Bolt; the dies trigger then
    // ended the standing preference, so the game stops at Priority with the trigger pending.
    assert_eq!(
        result.items_resolved, 1,
        "reach: the remainder's drive resolved the Bolt"
    );
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(
        state.stack.len(),
        2,
        "reach: the trigger and Giant Growth remain"
    );
    assert_eq!(state.priority_windows_opened, c + 1);
    windows_agree(&state);

    // Refusal: a Ready latch whose run is gone resolves nothing and publishes nothing.
    let mut state = build();
    legacy_ready(&mut state);
    state.resolve_all_consent_run = None;
    let c = state.priority_windows_opened;
    let result =
        resolve_all_ready_prefix_with(&mut state, P0, ResolveAllContinuation::AutoPassRemainder)
            .unwrap();
    assert_eq!(
        result.items_resolved, 0,
        "reach: the incoherent latch resolved nothing"
    );
    assert!(!matches!(
        state.waiting_for,
        WaitingFor::ResolveAllReady { .. }
    ));
    assert_eq!(state.priority_windows_opened, c);
}

#[test]
fn ready_prefix_with_accepted_items_owes_one_extra_window_only_if_the_remainder_advances() {
    // Giant Growth: "Target creature gets +3/+3 until end of turn."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    // Doomed Traveler: "When this creature dies, create a 1/1 white Spirit creature token with flying."

    // (a) Accepted prefix, then a remainder that advances. Giant Growth (top of the stack) is
    // proven and resolved by the prefix; the Bolt on Doomed Traveler then queues a dies trigger
    // (CR 603.3), so the engine's proof guard refuses it and the Auto-pass remainder resolves it.
    let mut s = scenario();
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let traveler = s.add_real_card(P0, "Doomed Traveler", Zone::Battlefield, db());
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    mana(&mut s, &[(ManaType::Green, 1), (ManaType::Red, 1)]);
    let mut r = s.build();
    r.cast(bolt).target_object(traveler).commit();
    r.cast(growth).target_object(bear).commit();
    let mut state = r.state().clone();
    legacy_ready(&mut state);

    let mut stopped = state.clone();
    let prefix =
        resolve_all_ready_prefix_with(&mut stopped, P0, ResolveAllContinuation::StopAtPriority)
            .unwrap();
    assert_eq!(
        prefix.items_resolved, 1,
        "reach: the prefix accepted Giant Growth and refused the Bolt"
    );
    assert_eq!(stopped.stack.len(), 1, "reach: the Bolt is still pending");

    let c = state.priority_windows_opened;
    let result =
        resolve_all_ready_prefix_with(&mut state, P0, ResolveAllContinuation::AutoPassRemainder)
            .unwrap();
    assert!(
        result.items_resolved > prefix.items_resolved,
        "reach: the remainder's drive advanced and resolved the Bolt"
    );
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(
        state.priority_windows_opened,
        c + u64::from(prefix.items_resolved) + 1,
        "one window per proven item plus one for the advancing remainder"
    );
    windows_agree(&state);

    // (b) Accepted prefix, then an idle remainder: the prefix resolves the whole stack, so the
    // Auto-pass remainder has nothing to drive and owes no window of its own.
    let build = || {
        let mut s = scenario();
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db());
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        mana(&mut s, &[(ManaType::Green, 1), (ManaType::Red, 1)]);
        let mut r = s.build();
        r.cast(growth).target_object(bear).commit();
        r.cast(bolt).target_player(P1).commit();
        r.state().clone()
    };
    let mut state = build();
    legacy_ready(&mut state);
    let mut stopped = state.clone();
    let prefix =
        resolve_all_ready_prefix_with(&mut stopped, P0, ResolveAllContinuation::StopAtPriority)
            .unwrap();
    assert_eq!(
        prefix.items_resolved, 2,
        "reach: the prefix took both items"
    );
    complete(&stopped);

    let c = state.priority_windows_opened;
    let result =
        resolve_all_ready_prefix_with(&mut state, P0, ResolveAllContinuation::AutoPassRemainder)
            .unwrap();
    assert_eq!(
        result.items_resolved, prefix.items_resolved,
        "reach: the remainder resolved nothing further"
    );
    complete(&state);
    assert_eq!(
        (state.turn_number, state.phase),
        (stopped.turn_number, stopped.phase),
        "reach: the idle remainder did not advance the game"
    );
    assert_eq!(
        state.priority_windows_opened,
        c + u64::from(prefix.items_resolved),
        "an idle remainder adds nothing beyond the per-item windows"
    );
    windows_agree(&state);
}
