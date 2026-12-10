//! Production-path witnesses for the past-tense divergent-noun quality gate (CR 608.2c + CR 608.2h +
//! CR 205.4a). Thermokarst and Icequake ("If that land was a snow land") and Feast of Worms ("If that
//! land was legendary") read the declared target land, never another land of the same quality on the
//! battlefield. Each iff test stages an untargeted bystander of the gated quality beside the
//! target, so a gate that scanned the board instead of the target would fire in its negative case.

use super::fixture::*;
use super::oracle::*;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::zones::Zone;

/// P0 casts `card` at the land `stage` puts on P1's battlefield, through the production cast path.
/// `stage` returns the target plus whatever other staged objects the test reads; the result carries
/// the decision the pipeline halted on.
fn cast_at_land<L>(
    card: &Printed,
    stage: impl FnOnce(&mut GameScenario) -> (ObjectId, L),
) -> (GameRunner, ObjectId, L, WaitingFor) {
    let mut sc = scenario();
    sc.with_mana_pool(P0, mana_for(&[card.cost], 0));
    let (target, staged) = stage(&mut sc);
    let spell = add_spell(&mut sc, P0, card);
    let mut runner = sc.build();
    let waiting_for = runner
        .cast(spell)
        .target_object(target)
        .resolve()
        .final_waiting_for()
        .clone();
    (runner, target, staged, waiting_for)
}

/// The spell finished resolving: priority is back and nothing is left on the stack.
fn assert_resolved(runner: &GameRunner, waiting_for: &WaitingFor, case: &str) {
    assert!(
        matches!(waiting_for, WaitingFor::Priority { .. }),
        "{case}: resolution must complete, halted on {waiting_for:?}"
    );
    assert!(
        runner.state().stack.is_empty(),
        "{case}: stack must be empty"
    );
}

/// A textless land on P1's battlefield, snow when `snow`, beside an untargeted textless snow land.
fn snow_target_beside_bystander(
    snow: bool,
) -> impl FnOnce(&mut GameScenario) -> (ObjectId, ObjectId) {
    move |sc| {
        let bystander = sc
            .add_land_from_oracle(P1, "Snow Bystander", "")
            .as_snow()
            .id();
        let mut target = sc.add_land_from_oracle(P1, "Target Land", "");
        if snow {
            target.as_snow();
        }
        (target.id(), bystander)
    }
}

#[test]
fn thermokarst_gains_one_iff_target_was_snow() {
    for (snow, gain) in [(true, 1), (false, 0)] {
        let case = format!("snow target {snow}");
        let (r, target, bystander, waiting_for) =
            cast_at_land(&THERMOKARST, snow_target_beside_bystander(snow));
        assert_eq!(
            zone(r.state(), target),
            Zone::Graveyard,
            "{case}: reach guard, the target was destroyed"
        );
        assert_eq!(
            zone(r.state(), bystander),
            Zone::Battlefield,
            "{case}: the untargeted snow land stays"
        );
        assert_eq!(
            life(r.state(), P0),
            20 + gain,
            "{case}: caster gains 1 iff the target was snow"
        );
        assert_resolved(&r, &waiting_for, &case);
    }
}

/// CR 608.2h + CR 702.12b: an indestructible target is not destroyed, so the gate reads it live on
/// the battlefield (Molten Rain ruling: a legal target that survives still answers the condition).
#[test]
fn thermokarst_indestructible_snow_target_is_read_live() {
    let (r, target, (), waiting_for) = cast_at_land(&THERMOKARST, |sc| {
        let target = sc
            .add_land_from_oracle(P1, "Indestructible Snow Land", "")
            .as_snow()
            .indestructible()
            .id();
        (target, ())
    });
    assert_eq!(
        zone(r.state(), target),
        Zone::Battlefield,
        "reach guard: the indestructible target survived"
    );
    assert_eq!(
        life(r.state(), P0),
        21,
        "the surviving snow target is read live"
    );
    assert_resolved(&r, &waiting_for, "indestructible snow target");
}

#[test]
fn icequake_damages_controller_iff_target_was_snow() {
    for (snow, dmg) in [(true, 1), (false, 0)] {
        let case = format!("snow target {snow}");
        let (r, target, bystander, waiting_for) =
            cast_at_land(&ICEQUAKE, snow_target_beside_bystander(snow));
        assert_eq!(
            zone(r.state(), target),
            Zone::Graveyard,
            "{case}: reach guard, the target was destroyed"
        );
        assert_eq!(
            zone(r.state(), bystander),
            Zone::Battlefield,
            "{case}: the untargeted snow land stays"
        );
        assert_eq!(
            life(r.state(), P1),
            20 - dmg,
            "{case}: the land's controller takes 1 iff the target was snow"
        );
        assert_eq!(life(r.state(), P0), 20, "{case}: the caster takes nothing");
        assert_resolved(&r, &waiting_for, &case);
    }
}

#[test]
fn feast_of_worms_sacrifices_another_land_iff_target_was_legendary() {
    for legendary in [true, false] {
        let case = format!("legendary target {legendary}");
        let (mut r, target, (legend, plain), waiting_for) = cast_at_land(&FEAST_OF_WORMS, |sc| {
            // An untargeted legendary land and a plain land, both P1's: the sacrifice pool.
            let legend = sc
                .add_land_from_oracle(P1, "Legendary Bystander", "")
                .as_legendary()
                .id();
            let plain = sc.add_land_from_oracle(P1, "Plain Bystander", "").id();
            let mut target = sc.add_land_from_oracle(P1, "Target Land", "");
            if legendary {
                target.as_legendary();
            }
            (target.id(), (legend, plain))
        });
        assert_eq!(
            zone(r.state(), target),
            Zone::Graveyard,
            "{case}: reach guard, the target was destroyed"
        );
        if legendary {
            // CR 701.21a: a player sacrifices only permanents they control, so the target
            // land's controller picks one of their own other lands ("of their choice").
            match &waiting_for {
                WaitingFor::EffectZoneChoice {
                    player,
                    cards,
                    count,
                    ..
                } => {
                    assert_eq!(*player, P1, "{case}: the land's controller chooses");
                    let mut offered = cards.clone();
                    offered.sort();
                    let mut expected = vec![legend, plain];
                    expected.sort();
                    assert_eq!(offered, expected, "{case}: exactly the other two lands");
                    assert_eq!(*count, 1, "{case}: one land");
                }
                other => panic!("{case}: expected the sacrifice prompt, halted on {other:?}"),
            }
            r.act(GameAction::SelectCards { cards: vec![plain] })
                .unwrap_or_else(|e| panic!("{case}: sacrifice choice: {e:?}"));
            assert_eq!(
                zone(r.state(), plain),
                Zone::Graveyard,
                "{case}: chosen land"
            );
            assert_eq!(
                zone(r.state(), legend),
                Zone::Battlefield,
                "{case}: unchosen land"
            );
            let resumed = r.state().waiting_for.clone();
            assert_resolved(&r, &resumed, &case);
        } else {
            assert_resolved(&r, &waiting_for, &case);
            for land in [legend, plain] {
                assert_eq!(
                    zone(r.state(), land),
                    Zone::Battlefield,
                    "{case}: nothing is sacrificed"
                );
            }
        }
    }
}

#[test]
fn feast_of_worms_excludes_the_surviving_target_from_the_sacrifice_choice() {
    let (mut r, target, (legend, plain), waiting_for) = cast_at_land(&FEAST_OF_WORMS, |sc| {
        let target = sc
            .add_land_from_oracle(P0, "Indestructible Legendary Land", "")
            .controlled_by(P1)
            .as_legendary()
            .indestructible()
            .id();
        let legend = sc
            .add_land_from_oracle(P1, "Legendary Bystander", "")
            .as_legendary()
            .id();
        let plain = sc.add_land_from_oracle(P1, "Plain Bystander", "").id();
        sc.add_land_from_oracle(P0, "Caster's Land", "");
        sc.add_creature(P1, "Bystander Creature", 2, 2);
        (target, (legend, plain))
    });

    // CR 702.12b + CR 608.2h: The target survives and supplies its live characteristics.
    assert_eq!(zone(r.state(), target), Zone::Battlefield);
    // CR 608.2c + CR 608.2d + CR 701.21a: Its controller chooses one other land they control.
    let WaitingFor::EffectZoneChoice {
        player,
        mut cards,
        count,
        up_to,
        effect_kind: EffectKind::Sacrifice,
        ..
    } = waiting_for
    else {
        panic!("expected a sacrifice prompt, halted on {waiting_for:?}");
    };
    assert_eq!(player, P1, "the target's controller chooses");
    assert_eq!(count, 1, "one land");
    assert!(!up_to, "the sacrifice is required");
    cards.sort();
    let mut expected = vec![legend, plain];
    expected.sort();
    assert_eq!(cards, expected, "exactly the controller's two other lands");

    r.act(GameAction::SelectCards { cards: vec![plain] })
        .expect("choose the plain land to sacrifice");
    assert_eq!(zone(r.state(), plain), Zone::Graveyard);
    assert_eq!(zone(r.state(), legend), Zone::Battlefield);
    assert_eq!(zone(r.state(), target), Zone::Battlefield);
    assert_resolved(&r, &r.state().waiting_for, "surviving legendary target");
}

#[test]
fn feast_of_worms_completes_with_no_other_land_to_sacrifice() {
    let mut sc = scenario();
    sc.with_mana_pool(P0, mana_for(&[FEAST_OF_WORMS.cost], 0));
    let target = sc
        .add_land_from_oracle(P1, "Indestructible Legendary Land", "")
        .as_legendary()
        .indestructible()
        .id();
    let other = sc.add_land_from_oracle(P0, "Caster's Land", "").id();
    let spell = add_spell(&mut sc, P0, &FEAST_OF_WORMS);
    let mut r = sc.build();
    let outcome = r.cast(spell).target_object(target).resolve();

    // CR 609.3 + CR 701.21a: With no other land to sacrifice, the rider completes empty.
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved { kind: EffectKind::Sacrifice, source_id, subject: None }
                if *source_id == spell
        )),
        "reach guard: the sacrifice instruction completed with no subject"
    );
    assert_eq!(zone(r.state(), target), Zone::Battlefield);
    assert_eq!(zone(r.state(), other), Zone::Battlefield);
    assert_resolved(&r, outcome.final_waiting_for(), "no other eligible land");
}
