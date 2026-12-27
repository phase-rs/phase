//! CR 608.2c: the play trace records a resolution zone pick as declinable only when the card's
//! instruction lets its chooser pick none.

use std::collections::BTreeSet;

use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{play_trace_view, AnswerOptionality, EntryKind};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// The recorded optionality of `seat`'s answer `action`, and whether a trigger asked it.
fn recorded(
    state: &GameState,
    seat: PlayerId,
    action: &GameAction,
) -> Option<(AnswerOptionality, bool)> {
    play_trace_view(state)?
        .entries
        .iter()
        .rev()
        .find_map(|entry| match &entry.kind {
            EntryKind::Answer {
                action: answered,
                optional,
                asked_by,
                ..
            } => {
                (entry.seat == seat && answered == action).then(|| (*optional, asked_by.is_some()))
            }
            EntryKind::Play { .. }
            | EntryKind::Resolution { .. }
            | EntryKind::Remembered { .. } => None,
        })
}

fn cast(runner: &mut GameRunner, object: ObjectId) {
    let card_id = runner.state().objects[&object].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: object,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is castable");
}

/// Passes priority until something other than a non-empty-stack priority window is asked.
fn pass_until_asked(runner: &mut GameRunner) {
    for _ in 0..20 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().stack.is_empty()
        {
            return;
        }
        runner.pass_holding_team().expect("passing priority");
    }
    panic!("the stack never asked: {:?}", runner.state().waiting_for);
}

fn select(cards: &[ObjectId]) -> GameAction {
    GameAction::SelectCards {
        cards: cards.to_vec(),
    }
}

/// The zone pick asked of `seat`, as `(cards, count, min_count, up_to, kind)`.
fn zone_pick(
    state: &GameState,
    seat: PlayerId,
) -> (BTreeSet<ObjectId>, usize, usize, bool, EffectKind) {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        effect_kind,
        ..
    } = &state.waiting_for
    else {
        panic!("expected a zone pick, got {:?}", state.waiting_for);
    };
    assert_eq!(*player, seat);
    (
        cards.iter().copied().collect(),
        *count,
        *min_count,
        *up_to,
        *effect_kind,
    )
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn settled(runner: &GameRunner) -> bool {
    runner.state().stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
}

/// CR 608.2c: "return a creature or Spacecraft card from your graveyard to your hand" has no
/// "may" and no "up to", so the pick cannot be declined.
#[test]
fn fell_gravship_return_is_recorded_as_a_required_answer() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gravship = scenario.add_real_card(P0, "Fell Gravship", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    let bears = [
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db),
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db),
    ];
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;

    cast(&mut runner, gravship);
    pass_until_asked(&mut runner);
    let (cards, count, ..) = zone_pick(runner.state(), P0);
    assert_eq!((cards, count), (BTreeSet::from(bears), 1));
    assert!(runner.act(select(&[])).is_err());
    zone_pick(runner.state(), P0);

    runner
        .act(select(&bears[..1]))
        .expect("one Bear is a legal pick");
    assert_eq!(
        recorded(runner.state(), P0, &select(&bears[..1])),
        Some((AnswerOptionality::Mandatory, true))
    );
    assert_eq!(zone_of(&runner, bears[0]), Zone::Hand);
    assert_eq!(zone_of(&runner, bears[1]), Zone::Graveyard);
    assert!(settled(&runner));
}

/// CR 608.2c: "Put up to one enchantment card milled this way into your hand" admits none.
#[test]
fn terra_up_to_one_pick_is_recorded_as_an_optional_answer() {
    let Some(db) = shared_card_db() else { return };
    for take in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let terra = scenario.add_real_card(P0, "Terra, Magical Adept", Zone::Hand, db);
        for land in ["Mountain", "Forest", "Forest"] {
            scenario.add_real_card(P0, land, Zone::Battlefield, db);
        }
        let pacifisms = [
            scenario.add_real_card(P0, "Pacifism", Zone::Library, db),
            scenario.add_real_card(P0, "Pacifism", Zone::Library, db),
        ];
        for _ in 0..3 {
            scenario.add_real_card(P0, "Island", Zone::Library, db);
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;

        cast(&mut runner, terra);
        pass_until_asked(&mut runner);
        let (cards, count, ..) = zone_pick(runner.state(), P0);
        assert_eq!((cards, count), (BTreeSet::from(pacifisms), 1));

        let picked = if take { &pacifisms[..1] } else { &[][..] };
        runner
            .act(select(picked))
            .expect("up to one Pacifism is a legal pick");
        assert_eq!(
            recorded(runner.state(), P0, &select(picked)),
            Some((AnswerOptionality::Optional, true)),
            "take = {take}"
        );
        let expected_first = if take { Zone::Hand } else { Zone::Graveyard };
        assert_eq!(zone_of(&runner, pacifisms[0]), expected_first);
        assert_eq!(zone_of(&runner, pacifisms[1]), Zone::Graveyard);
        assert!(settled(&runner));
    }
}

/// CR 608.2c: "Each player sacrifices a creature of their choice" asks each seat a pick it
/// cannot decline.
#[test]
fn innocent_blood_sacrifices_are_recorded_as_required_answers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blood = scenario.add_real_card(P0, "Innocent Blood", Zone::Hand, db);
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    let bears = [P0, P1].map(|seat| {
        [
            scenario.add_real_card(seat, "Grizzly Bears", Zone::Battlefield, db),
            scenario.add_real_card(seat, "Grizzly Bears", Zone::Battlefield, db),
        ]
    });
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;

    cast(&mut runner, blood);
    pass_until_asked(&mut runner);
    for (seat, own) in [P0, P1].into_iter().zip(bears) {
        let (cards, count, _, _, kind) = zone_pick(runner.state(), seat);
        assert_eq!(
            (cards, count, kind),
            (BTreeSet::from(own), 1, EffectKind::Sacrifice)
        );
        runner
            .act(select(&own[..1]))
            .expect("one Bear is a legal sacrifice");
        assert_eq!(
            recorded(runner.state(), seat, &select(&own[..1])).map(|(optional, _)| optional),
            Some(AnswerOptionality::Mandatory),
            "{seat:?}"
        );
    }
    for own in bears {
        assert_eq!(zone_of(&runner, own[0]), Zone::Graveyard);
        assert_eq!(zone_of(&runner, own[1]), Zone::Battlefield);
    }
    assert!(settled(&runner));
}

/// CR 608.2c: "you may sacrifice one or more Treasures" is declinable at the "may", but once
/// accepted the "one or more" pick cannot be declined to none.
#[test]
fn swashbuckler_one_or_more_treasures_is_recorded_as_a_required_answer() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let swashbuckler =
        scenario.add_real_card(P0, "Swashbuckler Extraordinaire", Zone::Battlefield, db);
    let treasures = [0, 1].map(|_| {
        scenario
            .add_creature(P0, "Treasure", 0, 0)
            .as_artifact()
            .with_subtypes(vec!["Treasure"])
            .id()
    });
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(swashbuckler, AttackTarget::Player(P1))])
        .expect("Swashbuckler can attack");
    pass_until_asked(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ));
    let accept = GameAction::DecideOptionalEffect { accept: true };
    runner.act(accept.clone()).expect("accepting the may");

    let (cards, count, min_count, up_to, kind) = zone_pick(runner.state(), P0);
    assert_eq!(
        (cards, count, min_count, up_to, kind),
        (BTreeSet::from(treasures), 2, 1, true, EffectKind::Sacrifice)
    );
    assert!(matches!(
        runner.act(select(&[])),
        Err(EngineError::InvalidAction(message)) if message == "Must select at least 1 card(s), got 0"
    ));

    runner
        .act(select(&treasures[..1]))
        .expect("one Treasure is a legal pick");
    assert_eq!(
        recorded(runner.state(), P0, &select(&treasures[..1])),
        Some((AnswerOptionality::Mandatory, true))
    );
    assert_eq!(
        recorded(runner.state(), P0, &accept),
        Some((AnswerOptionality::Optional, true))
    );
    // CR 701.21a: only the chosen Treasure is sacrificed.
    assert_eq!(zone_of(&runner, treasures[0]), Zone::Graveyard);
    assert_eq!(zone_of(&runner, treasures[1]), Zone::Battlefield);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, source_id: Some(source), .. }
            if source == swashbuckler
    ));
}
