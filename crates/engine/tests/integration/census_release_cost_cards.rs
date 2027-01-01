//! Runtime witnesses for the cost-card census release.
//!
//! Boommobile's restricted mana, Firecat Blitz's flashback, Immoral Bargain's
//! additional cost and Gargantuan Leech's two Cave populations are measured
//! at payment. Thelon's Curse separates normal untapping from paid untapping.
//! Origin of Thor tests both targeted chapters. Panoptic Projektor tests both
//! the face-down discount and the cause and controller of doubled triggers.
//! Quicken, Bigger on the Inside, Storm, Force of Nature and TARDIS pair
//! same-turn use with an unused grant carried across a real cleanup.
//!
//! Every card, including library padding and mana sources, comes from the
//! shared printed fixture. Only public GameRunner actions change the board
//! after setup.

use engine::game::combat::AttackTarget;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::planechase::{active_plane, reveal_starting_plane};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{CastChoice, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, CastingVariant, ManaChoice, ManaChoicePrompt, PayCostKind,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn fund(s: &mut GameScenario, player: PlayerId) {
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
    .collect();
    s.with_mana_pool(player, mana);
}

fn table() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    fund(&mut s, P0);
    fund(&mut s, P1);
    s
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn priority(r: &mut GameRunner, player: PlayerId) {
    settled(r);
    for _ in 0..r.state().players.len() {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player: p } if p == player) {
            return;
        }
        // F8-class driver: pass the whole holding team — passing only the
        // parked holder stalls a shared-team window.
        r.pass_holding_team().expect("team pass rotates priority");
    }
    panic!(
        "expected priority for {player:?}, got {:?}",
        r.state().waiting_for
    );
}

fn pool(s: &mut GameScenario, p: PlayerId, kind: ManaType, n: usize) {
    s.with_mana_pool(
        p,
        (0..n)
            .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn mana(r: &GameRunner, p: PlayerId) -> usize {
    r.state().players[p.0 as usize].mana_pool.total()
}

fn counters(r: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn exact<T: PartialEq + std::fmt::Debug>(actual: &[T], expected: &[T]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for item in expected {
        assert!(actual.contains(item), "{item:?} missing from {actual:?}");
    }
}

fn announce(r: &mut GameRunner, id: ObjectId) {
    r.act(GameAction::CastSpell {
        object_id: id,
        card_id: r.state().objects[&id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("begin casting");
}

fn cast_offered(r: &GameRunner, id: ObjectId) -> bool {
    engine::ai_support::legal_actions(r.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    settled(r);
}

// CR 605.3a: Float mana at priority, including after a phase change.
fn tap(r: &mut GameRunner, source: ObjectId) {
    let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
    let action = actions[&source]
        .iter()
        .find(|a| engine::ai_support::activates_mana_ability(r.state(), a))
        .expect("source can produce mana");
    r.act(action.clone()).expect("tap printed mana source");
}

fn choose_color(r: &mut GameRunner, who: PlayerId, color: ManaType, n: usize) {
    let WaitingFor::ChooseManaColor {
        player,
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected a single color choice, got {:?}",
            r.state().waiting_for
        )
    };
    assert_eq!(*player, who);
    exact(
        options,
        &[
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ],
    );
    r.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(color),
        count: 1,
    })
    .expect("choose produced color");
    finish(r);
    assert_eq!(mana(r, who), n);
    assert_eq!(
        r.state().players[who.0 as usize]
            .mana_pool
            .count_color(color),
        n
    );
}

// CR 117.4: Pass through the existing priority window. Re-entering the
// current main phase would give a Saga an extra lore counter.
fn pass_to(r: &mut GameRunner, phase: Phase) {
    for _ in 0..40 {
        if r.state().phase == phase {
            return;
        }
        // CR 508.1 + CR 509.1: The engine submits forced empty declarations
        // itself. Decline combat choices when passing through these steps.
        match &r.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                r.declare_attackers(&[]).expect("no attacks");
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass priority");
            }
            other => panic!("unexpected prompt on the way to {phase:?}: {other:?}"),
        }
    }
    panic!("did not reach {phase:?}");
}

// CR 514.2: Let cleanup end all "this turn" effects.
fn rollover(r: &mut GameRunner) {
    let turn = r.state().turn_number;
    pass_to(r, Phase::End);
    assert_eq!(r.state().phase, Phase::End);
    pass_to(r, Phase::Upkeep);
    assert_eq!(r.state().turn_number, turn + 1);
    assert_eq!(r.state().phase, Phase::Upkeep);
}

fn unblocked(r: &mut GameRunner) {
    pass_to(r, Phase::PostCombatMain);
    assert_eq!(r.state().phase, Phase::PostCombatMain);
    settled(r);
}

// ---- Boommobile: "When this Vehicle enters, add four mana of any one color."
// CR 106.6: The spending restriction follows the mana. ----

#[test]
fn boommobile_four_red_pay_for_exhaust_but_cannot_fund_a_spell() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    pool(&mut s, P0, ManaType::Red, 4);
    let car = card(&mut s, P0, "Boommobile", Zone::Hand);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let vehicle = card(&mut s, P0, "TARDIS", Zone::Hand);
    let fresh = card(&mut s, P0, "Mountain", Zone::Hand);
    let plains = [0, 1, 2].map(|_| card(&mut s, P0, "Plains", Zone::Battlefield));
    let mut r = s.build();
    r.cast(car).commit();
    assert_eq!(mana(&r, P0), 0);
    // CR 603.6a: Casting the Vehicle doesn't trigger its enters ability.
    assert_eq!(zone(&r, car), Zone::Stack);
    assert_eq!(r.state().stack.len(), 1);
    assert!(matches!(
        r.state().stack[0].kind,
        StackEntryKind::Spell { .. }
    ));
    r.pass_holding_team().unwrap();
    r.pass_holding_team().unwrap();
    assert_eq!(zone(&r, car), Zone::Battlefield);
    // CR 605.5a + CR 603.3: This trigger uses the stack. Both players
    // can respond before its controller chooses a color and adds mana.
    for player in [P0, P1] {
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player: p } if p == player));
        assert_eq!(r.state().stack.len(), 1);
        assert!(
            matches!(r.state().stack[0].kind, StackEntryKind::TriggeredAbility { source_id, .. } if source_id == car)
        );
        assert_eq!(mana(&r, P0), 0);
        r.pass_holding_team().unwrap();
    }
    choose_color(&mut r, P0, ManaType::Red, 4);
    assert_eq!(mana(&r, P1), 0);

    assert!(!cast_offered(&r, shock), "only the restricted mana is red");
    settled(&r);
    assert_eq!(zone(&r, shock), Zone::Hand);
    assert_eq!(mana(&r, P0), 4);
    r.activate(car, 0).x(1).target_player(P1).resolve();
    settled(&r);
    assert_eq!(r.life(P1), 19);
    assert_eq!(mana(&r, P0), 0);
    assert_eq!(counters(&r, car, CounterType::Plus1Plus1), 1);

    r.act(GameAction::PlayLand {
        object_id: fresh,
        card_id: r.state().objects[&fresh].card_id,
    })
    .expect("play Mountain");
    for land in plains {
        tap(&mut r, land);
    }
    tap(&mut r, fresh);
    assert_eq!(mana(&r, P0), 4);
    let rejection = r
        .act(GameAction::ActivateAbility {
            source_id: car,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect_err("a second exhaust activation must fail at announcement");
    assert!(matches!(
        rejection,
        EngineError::ActionNotAllowed(reason) if reason == "Activation restriction not satisfied: OnlyOnce"
    ));
    settled(&r);
    assert_eq!(mana(&r, P0), 4);
    assert!(cast_offered(&r, shock));
    r.cast(shock).target_player(P1).resolve();
    settled(&r);
    assert_eq!(r.life(P1), 17);

    // CR 603.6a: A different Vehicle entering must not trigger Boommobile.
    assert_eq!(mana(&r, P0), 3);
    r.cast(vehicle).commit();
    r.resolve_top();
    settled(&r);
    assert_eq!(zone(&r, vehicle), Zone::Battlefield);
    assert_eq!([mana(&r, P0), mana(&r, P1)], [1, 0]);
}

// CR 107.3a + CR 602.2b: Announce X before choosing any target.
// CR 107.4a: The fixed red symbol cannot be paid with white mana.
#[test]
fn boommobile_exhaust_requires_red_and_spends_three_plus_x() {
    for (color, x) in [(ManaType::White, 0), (ManaType::Red, 0), (ManaType::Red, 3)] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        pool(&mut s, P0, color, 6);
        let car = card(&mut s, P0, "Boommobile", Zone::Battlefield);
        let creature = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let mut r = s.build();
        let offered = engine::game::casting::can_activate_ability_now(r.state(), P0, car, 0);
        assert_eq!(offered, color == ManaType::Red);
        if !offered {
            assert_eq!(mana(&r, P0), 6);
            continue;
        }
        r.act(GameAction::ActivateAbility {
            source_id: car,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ChooseXValue {
                player: P0,
                min: 0,
                max: 3,
                ..
            }
        ));
        r.act(GameAction::ChooseX { value: x }).unwrap();
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for);
        };
        assert_eq!(target_slots.len(), 1);
        assert!(!target_slots[0].optional);
        exact(
            &target_slots[0].legal_targets,
            &[
                TargetRef::Player(P0),
                TargetRef::Player(P1),
                TargetRef::Player(P2),
                TargetRef::Object(creature),
            ],
        );
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .unwrap();
        assert_eq!(mana(&r, P0), 3 - x as usize);
        finish(&mut r);
        assert_eq!(
            [r.life(P0), r.life(P1), r.life(P2)],
            [20, 20, 20 - x as i32]
        );
        assert_eq!(counters(&r, car, CounterType::Plus1Plus1), 1);
        assert_eq!(counters(&r, creature, CounterType::Plus1Plus1), 0);
    }
}

// ---- Immoral Bargain: "As an additional cost to cast this spell,
// sacrifice X creatures." CR 601.2b + CR 601.2c + CR 601.2h: announce X,
// choose the targets, then pay the entire cost before resolution. ----

#[test]
fn immoral_bargain_binds_target_and_sacrifice_counts_to_the_same_x() {
    for x in 0usize..=3 {
        let mut s = table();
        let artifact = card(&mut s, P0, "Darksteel Relic", Zone::Battlefield);
        let bargain = card(&mut s, P0, "Immoral Bargain", Zone::Hand);
        let a = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let spare = card(&mut s, P0, "Memnite", Zone::Battlefield);
        let b = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let steal = card(&mut s, P0, "Act of Treason", Zone::Hand);
        let land = card(&mut s, P0, "Forest", Zone::Battlefield);
        let ring = card(&mut s, P1, "Sol Ring", Zone::Battlefield);
        let drake = card(&mut s, P1, "Wind Drake", Zone::Battlefield);
        let other = card(&mut s, P1, "Bronze Sable", Zone::Battlefield);
        let mut r = s.build();
        r.cast(steal).target_object(b).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&b].controller, P0);
        let before = mana(&r, P0);
        announce(&mut r, bargain);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ChooseXValue {
                player: P0,
                min: 0,
                max: 3,
                ..
            }
        ));
        r.act(GameAction::ChooseX { value: 4 })
            .expect_err("seven targets, only three sacrifices");
        r.act(GameAction::ChooseX { value: x as u32 })
            .expect("announce X");
        let targets = [ring, drake, other];
        if x > 0 {
            let WaitingFor::TargetSelection {
                player: P0,
                target_slots,
                ..
            } = &r.state().waiting_for
            else {
                panic!("{:?}", r.state().waiting_for)
            };
            assert_eq!(target_slots.len(), x);
            for slot in target_slots {
                assert!(!slot.optional);
                exact(
                    &slot.legal_targets,
                    &[a, b, spare, ring, drake, other, artifact].map(TargetRef::Object),
                );
            }
            // CR 115.3: One instance of "target" requires distinct objects.
            if x > 1 {
                r.act(GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(ring); x],
                })
                .expect_err("cannot target the Ring twice");
            }
            r.act(GameAction::SelectTargets {
                targets: targets[..x]
                    .iter()
                    .copied()
                    .map(TargetRef::Object)
                    .collect(),
            })
            .expect("X distinct nonlands");
        }
        let WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::Sacrifice,
            choices,
            count,
            min_count,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!((*min_count, *count), (x, x));
        exact(choices, &[a, spare, b]);
        let sacrifices = [b, a, spare];
        r.act(GameAction::SelectCards {
            cards: sacrifices[..x].to_vec(),
        })
        .expect("sacrifice exactly X");
        assert_eq!(before - mana(&r, P0), 3);
        assert_eq!(zone(&r, bargain), Zone::Stack);
        // CR 701.21a: The stolen Giant goes to its owner's graveyard.
        assert_eq!(r.state().players[1].graveyard.contains(&b), x > 0);
        for id in sacrifices {
            assert_eq!(
                zone(&r, id),
                if sacrifices[..x].contains(&id) {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
        }
        for id in targets {
            assert_eq!(zone(&r, id), Zone::Battlefield);
        }
        finish(&mut r);
        assert_eq!(zone(&r, bargain), Zone::Graveyard);
        for id in targets
            .into_iter()
            .chain(sacrifices)
            .chain([land, artifact])
        {
            let gone = targets[..x].contains(&id) || sacrifices[..x].contains(&id);
            assert_eq!(
                zone(&r, id),
                if gone {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
        }
    }
}

// ---- Firecat Blitz: "Flashback—{R}{R}, Sacrifice X Mountains."
// CR 702.34a: Pay the alternative cost and exile the spell as it leaves the stack. ----

// SHAPE — CR 111.3: The creation instruction itself defines haste.
#[test]
fn firecat_blitz_parses_haste_on_the_elemental_cats() {
    use engine::types::ability::{Effect, PtValue};
    use engine::types::keywords::Keyword;
    use engine::types::mana::ManaColor;

    let parsed = engine::parser::oracle::parse_oracle_text(
        "Create X 1/1 red Elemental Cat creature tokens with haste. Exile them at the beginning of the next end step.
Flashback—{R}{R}, Sacrifice X Mountains. (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
        "Firecat Blitz", &[], &["Sorcery".to_string()], &[],
    );
    let Effect::Token {
        name,
        types,
        colors,
        power,
        toughness,
        keywords,
        ..
    } = parsed.abilities[0].effect.as_ref()
    else {
        panic!("expected token creation");
    };
    assert_eq!(name, "Elemental Cat");
    assert_eq!(types.as_slice(), ["Creature", "Elemental", "Cat"]);
    assert_eq!(colors.as_slice(), [ManaColor::Red]);
    assert_eq!((power, toughness), (&PtValue::Fixed(1), &PtValue::Fixed(1)));
    assert_eq!(keywords.as_slice(), [Keyword::Haste]);
}

#[test]
fn firecat_blitz_flashback_sacrifices_chosen_mountains_for_hasty_cats() {
    for x in 0usize..=3 {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        pool(&mut s, P0, ManaType::Red, 4);
        let command = card(&mut s, P0, "Krenko's Command", Zone::Hand);
        let blitz = card(&mut s, P0, "Firecat Blitz", Zone::Graveyard);
        let vents = card(&mut s, P0, "Steam Vents", Zone::Hand);
        let [basic, spare, forest] =
            ["Mountain", "Mountain", "Forest"].map(|n| card(&mut s, P0, n, Zone::Battlefield));
        // CR 305.6: Steam Vents has the Mountain subtype without being basic.
        let lands = [vents, spare, basic, forest];
        let theirs = card(&mut s, P1, "Mountain", Zone::Battlefield);
        let mut r = s.build();
        r.cast(command).resolve();
        settled(&r);
        assert_eq!(mana(&r, P0), 2);
        let goblins: Vec<_> = r
            .state()
            .battlefield
            .iter()
            .copied()
            .filter(|id| r.state().objects[id].is_token)
            .collect();
        assert_eq!(goblins.len(), 2);
        r.act(GameAction::PlayLand {
            object_id: vents,
            card_id: r.state().objects[&vents].card_id,
        })
        .unwrap();
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ReplacementChoice { player: P0, candidates, .. }
            if candidates.len() == 2 && candidates.iter().all(|c| c.source_id == vents))
        );
        r.act(GameAction::ChooseReplacement { index: 0 })
            .expect("pay two life");
        settled(&r);
        assert_eq!(r.life(P0), 18);
        assert!(!r.state().objects[&vents].tapped);
        let order = [basic, vents, spare];
        let chosen = &order[..x];
        announce(&mut r, blitz);
        // A sole legal casting route can be selected automatically.
        if let WaitingFor::CastingVariantChoice {
            player: P0,
            options,
            ..
        } = &r.state().waiting_for
        {
            let index = options
                .iter()
                .position(|o| o.variant == CastingVariant::Flashback)
                .expect("flashback offered");
            r.act(GameAction::ChooseCastingVariant { index })
                .expect("choose flashback");
        }
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::ChooseXValue {
                    player: P0,
                    min: 0,
                    max: 3,
                    ..
                }
            ),
            "{:?}",
            r.state().waiting_for
        );
        r.act(GameAction::ChooseX { value: x as u32 })
            .expect("choose sacrifice count");
        let WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::Sacrifice,
            choices,
            min_count,
            count,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        exact(choices, &lands[..3]);
        assert_eq!((*min_count, *count), (x, x));
        r.act(GameAction::SelectCards {
            cards: chosen.to_vec(),
        })
        .expect("sacrifice the selected Mountains");
        assert_eq!(zone(&r, blitz), Zone::Stack);
        assert_eq!(mana(&r, P0), 0);
        for id in lands.into_iter().chain([theirs]) {
            assert_eq!(
                zone(&r, id),
                if chosen.contains(&id) {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
            assert!(!r.state().objects[&id].tapped);
        }
        finish(&mut r);
        assert_eq!(zone(&r, blitz), Zone::Exile);
        let cats: Vec<_> = r
            .state()
            .battlefield
            .iter()
            .copied()
            .filter(|id| r.state().objects[id].is_token && !goblins.contains(id))
            .collect();
        assert_eq!(cats.len(), x);
        if x == 0 {
            pass_to(&mut r, Phase::End);
            finish(&mut r);
            assert_eq!(r.life(P1), 20);
            assert!(goblins.iter().all(|id| r.state().battlefield.contains(id)));
            continue;
        }
        for id in &cats {
            assert_eq!(r.state().objects[id].controller, P0);
            assert_eq!(r.state().objects[id].name, "Elemental Cat Token");
        }
        // CR 702.10b: The new Cats can attack immediately.
        pass_to(&mut r, Phase::DeclareAttackers);
        let attacks: Vec<_> = cats
            .iter()
            .map(|&id| (id, AttackTarget::Player(P1)))
            .collect();
        r.declare_attackers(&attacks)
            .expect("attack with every new Cat");
        unblocked(&mut r);
        assert_eq!(r.life(P1), 20 - x as i32);
        pass_to(&mut r, Phase::End);
        assert_eq!(r.state().stack.len(), 1);
        // CR 704.5d: Observe exile in the events before the tokens cease to exist.
        let mut exiled = vec![];
        for _ in 0..2 {
            for event in r.pass_holding_team().unwrap() {
                if let GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Exile,
                    ..
                } = event
                {
                    exiled.push(object_id);
                }
            }
        }
        settled(&r);
        exact(&exiled, &cats);
        assert!(goblins.iter().all(|id| r.state().battlefield.contains(id)));
    }
}

#[test]
fn firecat_blitz_sacrifices_an_annexed_mountain_to_its_owners_graveyard() {
    let mut s = table();
    let annex = card(&mut s, P0, "Annex", Zone::Hand);
    let blitz = card(&mut s, P0, "Firecat Blitz", Zone::Graveyard);
    let stolen = card(&mut s, P1, "Mountain", Zone::Battlefield);
    let theirs = card(&mut s, P1, "Mountain", Zone::Battlefield);
    let mut r = s.build();
    r.cast(annex).target_object(stolen).resolve();
    settled(&r);
    assert_eq!(r.state().objects[&stolen].owner, P1);
    assert_eq!(r.state().objects[&stolen].controller, P0);
    // CR 701.21a: Control permits the sacrifice, ownership determines the graveyard.
    r.cast(blitz)
        .casting_variant(CastingVariant::Flashback)
        .x(1)
        .sacrifice_with(&[stolen])
        .resolve();
    settled(&r);
    assert_eq!(zone(&r, blitz), Zone::Exile);
    assert_eq!(zone(&r, theirs), Zone::Battlefield);
    assert_eq!(zone(&r, stolen), Zone::Graveyard);
    assert!(r.state().players[1].graveyard.contains(&stolen));
    assert!(!r.state().players[0].graveyard.contains(&stolen));
}

#[test]
fn firecat_blitz_flashback_needs_two_red_even_with_enough_total_mana() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let blitz = card(&mut s, P0, "Firecat Blitz", Zone::Graveyard);
    let tapped = card(&mut s, P0, "Mountain", Zone::Battlefield);
    let second = card(&mut s, P0, "Mountain", Zone::Hand);
    card(&mut s, P0, "Mountain", Zone::Battlefield);
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let mut r = s.build();
    tap(&mut r, tapped);
    pass_to(&mut r, Phase::PostCombatMain);
    assert_eq!(mana(&r, P0), 0);
    assert!(
        !cast_offered(&r, blitz),
        "one red and one white cannot pay the cost"
    );
    r.act(GameAction::PlayLand {
        object_id: second,
        card_id: r.state().objects[&second].card_id,
    })
    .expect("play a second untapped Mountain");
    assert!(cast_offered(&r, blitz));
    r.cast(blitz)
        .casting_variant(CastingVariant::Flashback)
        .x(1)
        .sacrifice_with(&[tapped])
        .resolve();
    settled(&r);
    assert_eq!(zone(&r, tapped), Zone::Graveyard);
    assert_eq!(zone(&r, blitz), Zone::Exile);
}

// CR 107.4a + CR 601.2f: Generic reductions never pay a colored symbol.
#[test]
fn cost_card_spells_require_each_printed_color() {
    use ManaType::{Black, Green, Red, White};
    for (name, colors, payable) in [
        ("Gargantuan Leech", &[White; 7][..], false),
        ("Gargantuan Leech", &[Black; 7][..], true),
        ("Immoral Bargain", &[Black, White, White][..], false),
        ("Immoral Bargain", &[Green, White, White][..], false),
        ("Immoral Bargain", &[Black, Green, White][..], true),
        ("Boommobile", &[Red, White, White, White][..], false),
        ("Boommobile", &[Red, Red, White, White][..], true),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_mana_pool(
            P0,
            colors
                .iter()
                .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
                .collect(),
        );
        card(&mut s, P0, "Cavernous Maw", Zone::Graveyard);
        card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P1, "Wind Drake", Zone::Battlefield);
        let spell = card(&mut s, P0, name, Zone::Hand);
        let r = s.build();
        assert_eq!(cast_offered(&r, spell), payable, "{name} with {colors:?}");
    }
}

// ---- Gargantuan Leech: "each Cave you control and each Cave card in your
// graveyard." CR 601.2f: Measure the reduction in the total cost paid. ----

#[test]
fn gargantuan_leech_counts_controlled_and_buried_caves_independently() {
    for (field, grave) in [(0, 0), (1, 0), (0, 1), (1, 1), (2, 2)] {
        let mut s = table();
        let leech = card(&mut s, P0, "Gargantuan Leech", Zone::Hand);
        for z in [Zone::Battlefield, Zone::Graveyard] {
            card(&mut s, P1, "Cavernous Maw", z);
            card(&mut s, P0, "Forest", z);
        }
        for z in [Zone::Hand, Zone::Exile, Zone::Library] {
            card(&mut s, P0, "Cavernous Maw", z);
        }
        for _ in 0..field {
            card(&mut s, P0, "Cavernous Maw", Zone::Battlefield);
        }
        for _ in 0..grave {
            card(&mut s, P0, "Cavernous Maw", Zone::Graveyard);
        }
        let mut r = s.build();
        let before = mana(&r, P0);
        r.cast(leech).resolve();
        settled(&r);
        assert_eq!(zone(&r, leech), Zone::Battlefield);
        assert_eq!(
            before - mana(&r, P0),
            8 - field - grave,
            "field {field}, grave {grave}"
        );
    }
}

#[test]
fn gargantuan_leech_still_costs_one_black_at_and_beyond_seven_caves() {
    // CR 118.7a: Generic reductions cannot remove the black symbol.
    for caves in [7, 8] {
        for color in [ManaType::White, ManaType::Black] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            pool(&mut s, P0, color, 1);
            for _ in 0..caves {
                card(&mut s, P0, "Cavernous Maw", Zone::Graveyard);
            }
            let leech = card(&mut s, P0, "Gargantuan Leech", Zone::Hand);
            let mut r = s.build();
            assert_eq!(cast_offered(&r, leech), color == ManaType::Black);
            if color == ManaType::Black {
                r.cast(leech).resolve();
                settled(&r);
                assert_eq!(zone(&r, leech), Zone::Battlefield);
                assert_eq!(mana(&r, P0), 0);
            }
        }
    }
}

#[test]
fn gargantuan_leech_counts_an_annexed_cave_for_its_controller() {
    for thief in [P0, P1] {
        let mut s = table();
        let owner = if thief == P0 { P1 } else { P0 };
        let cave = card(&mut s, owner, "Cavernous Maw", Zone::Battlefield);
        let annex = card(&mut s, thief, "Annex", Zone::Hand);
        let leech = card(&mut s, P0, "Gargantuan Leech", Zone::Hand);
        // Let P1 take the land on its own turn in the reciprocal case.
        for p in [P0, P1] {
            card(&mut s, p, "Island", Zone::Library);
        }
        for _ in 0..4 {
            card(&mut s, P1, "Island", Zone::Battlefield);
        }
        for _ in 0..8 {
            card(&mut s, P0, "Swamp", Zone::Battlefield);
        }
        let mut r = s.build();
        if thief == P1 {
            next_main(&mut r);
        }
        r.cast(annex).target_object(cave).resolve();
        settled(&r);
        if thief == P1 {
            next_main(&mut r);
            let swamps: Vec<_> = r
                .state()
                .battlefield
                .iter()
                .copied()
                .filter(|id| r.state().objects[id].name == "Swamp")
                .collect();
            for swamp in swamps {
                tap(&mut r, swamp);
            }
        }
        assert_eq!(r.state().objects[&cave].controller, thief);
        assert_eq!(r.state().objects[&cave].owner, owner);
        let before = mana(&r, P0);
        r.cast(leech).resolve();
        settled(&r);
        assert_eq!(before - mana(&r, P0), if thief == P0 { 7 } else { 8 });
    }
}

fn next_main(r: &mut GameRunner) {
    rollover(r);
    pass_to(r, Phase::PreCombatMain);
    assert_eq!(r.state().phase, Phase::PreCombatMain);
}

// ---- Thelon's Curse: "Blue creatures don't untap during their controllers'
// untap steps." CR 502.3: The untap step precedes the upkeep choice. ----

// CR 702.122a: Crew taps the chosen creatures even when they exceed the cost.
fn crew(r: &mut GameRunner, vehicle_id: ObjectId, crew: &[ObjectId]) {
    r.act(GameAction::CrewVehicle {
        vehicle_id,
        creature_ids: vec![],
    })
    .expect("open crew");
    assert!(matches!(&r.state().waiting_for,
            WaitingFor::CrewVehicle { player, vehicle_id: id, crew_power: 2, eligible_creatures, .. }
            if *player == r.state().objects[&vehicle_id].controller && *id == vehicle_id && crew.iter().all(|c| eligible_creatures.contains(c))));
    r.act(GameAction::CrewVehicle {
        vehicle_id,
        creature_ids: crew.to_vec(),
    })
    .expect("tap crew");
    finish(r);
    for id in crew {
        assert!(r.state().objects[id].tapped);
    }
}

#[test]
fn thelons_curse_skips_blue_creatures_then_charges_the_upkeep_player_for_their_selection() {
    // CR 107.1c + CR 107.4a: Choose none, a subset, or all. With
    // only two blue mana, a third mana of another color cannot pay for all.
    for (count, enough_blue) in [(0, true), (2, true), (3, true), (3, false)] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PostCombatMain);
        fund(&mut s, P0);
        let control = card(&mut s, P0, "Control Magic", Zone::Hand);
        let curse = card(&mut s, P0, "Thelon's Curse", Zone::Battlefield);
        if count == 0 {
            card(&mut s, P1, "Seedborn Muse", Zone::Battlefield);
        }
        let ours = card(&mut s, P1, "Wind Drake", Zone::Battlefield);
        let other = card(&mut s, P2, "Air Elemental", Zone::Battlefield);
        let [a, b, c, green] = [
            "Wind Drake",
            "Coral Merfolk",
            "Air Elemental",
            "Grizzly Bears",
        ]
        .map(|n| card(&mut s, P1, n, Zone::Battlefield));
        let untapped = card(
            &mut s,
            P1,
            "Merfolk of the Pearl Trident",
            Zone::Battlefield,
        );
        let island = card(&mut s, P1, "Island", Zone::Battlefield);
        let last = card(
            &mut s,
            P1,
            if enough_blue { "Island" } else { "Plains" },
            Zone::Battlefield,
        );
        let elves = card(&mut s, P1, "Llanowar Elves", Zone::Battlefield);
        let orb = card(&mut s, P1, "Lapis Orb of Dragonkind", Zone::Battlefield);
        for p in [P1, P2] {
            card(&mut s, p, "Forest", Zone::Library);
        }
        let vehicles = [P0, P1, P2].map(|p| card(&mut s, p, "TARDIS", Zone::Battlefield));
        let mut r = s.build();
        r.cast(control).target_object(ours).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&ours].controller, P0);
        crew(&mut r, vehicles[0], &[ours]);
        priority(&mut r, P1);
        tap(&mut r, orb);
        assert!(r.state().objects[&orb].tapped);
        crew(&mut r, vehicles[1], &[a, b, c, green]);
        priority(&mut r, P2);
        crew(&mut r, vehicles[2], &[other]);
        rollover(&mut r);
        for id in [ours, other, a, b, c] {
            assert!(r.state().objects[&id].tapped);
        }
        for id in [green, untapped, orb] {
            assert!(!r.state().objects[&id].tapped);
        }
        assert_eq!(r.state().stack.len(), 1);
        for source in [island, last, orb, elves] {
            tap(&mut r, source);
        }
        assert_eq!(mana(&r, P1), 4);
        assert_eq!(
            r.state().players[1].mana_pool.count_color(ManaType::Blue),
            if enough_blue { 3 } else { 2 }
        );
        r.advance_until_stack_empty();
        assert!(matches!(r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == curse));
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .expect("take the upkeep option");
        let WaitingFor::ChooseObjectsSelection {
            player: P1,
            eligible,
            min: 0,
            max: None,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        exact(eligible, &[a, b, c].map(TargetRef::Object));
        let selected = &[c, a, b][..count];
        r.act(GameAction::SelectTargets {
            targets: selected.iter().copied().map(TargetRef::Object).collect(),
        })
        .expect("choose tapped blue creatures");
        finish(&mut r);
        // CR 118.3 + CR 118.12: No partial payment and no partial untap.
        let paid = if enough_blue { count } else { 0 };
        assert_eq!(mana(&r, P1), 4 - paid);
        assert_eq!(
            r.state().players[1].mana_pool.count_color(ManaType::Blue),
            if enough_blue { 3 - paid } else { 2 }
        );
        for id in [a, b, c, ours, other, elves, orb] {
            assert_eq!(
                r.state().objects[&id].tapped,
                !(enough_blue && selected.contains(&id))
            );
        }
        for id in [green, untapped] {
            assert!(!r.state().objects[&id].tapped);
        }
        // CR 502.3: The restriction also applies on the Curse controller's turn.
        for (player, locked) in [(P2, other), (P0, ours)] {
            rollover(&mut r);
            assert_eq!(r.state().active_player, player);
            // CR 502.3: The Curse left these tapped on P1's turn. Only
            // Seedborn Muse untaps them during P2's untap step.
            if player == P2 && count == 0 {
                for id in [a, b, c] {
                    assert!(!r.state().objects[&id].tapped);
                }
            }
            assert!(r.state().objects[&locked].tapped);
            r.advance_until_stack_empty();
            assert!(
                matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player: p, source_id, .. }
            if p == player && source_id == curse)
            );
            r.act(GameAction::DecideOptionalEffect { accept: false })
                .unwrap();
            settled(&r);
            assert!(r.state().objects[&locked].tapped);
        }
    }
}

// ---- Quicken: "The next sorcery spell you cast this turn can be cast as
// though it had flash." CR 307.1 + CR 702.8a: Test outside a main phase. ----

fn refused_spike(r: &mut GameRunner, spell: ObjectId) {
    assert!(r.cast(spell).target_player(P0).try_resolve().is_err());
    settled(r);
    assert_eq!(zone(r, spell), Zone::Hand);
}

#[test]
fn quicken_draws_and_allows_only_its_casters_next_sorcery_until_cleanup() {
    for use_now in [true, false] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::Upkeep);
        for p in [P0, P1, P2] {
            fund(&mut s, p);
        }
        card(&mut s, P0, "Forest", Zone::Library);
        let [upkeep_land, main_land] =
            [(); 2].map(|_| card(&mut s, P1, "Mountain", Zone::Battlefield));
        let quicken = card(&mut s, P1, "Quicken", Zone::Hand);
        let drawn = card(&mut s, P1, "Lava Spike", Zone::Library);
        card(&mut s, P1, "Forest", Zone::Library);
        let next = card(&mut s, P1, "Lava Spike", Zone::Hand);
        let creature = card(&mut s, P1, "Memnite", Zone::Hand);
        let instant = card(&mut s, P1, "Shock", Zone::Hand);
        let active = card(&mut s, P0, "Lava Spike", Zone::Hand);
        let theirs = card(&mut s, P2, "Lava Spike", Zone::Hand);
        let response = card(&mut s, P2, "Shock", Zone::Hand);
        let mut r = s.build();
        priority(&mut r, P1);
        refused_spike(&mut r, next);
        r.cast(quicken).resolve().assert_hand_drawn(P1, 1);
        settled(&r);
        assert_eq!(zone(&r, drawn), Zone::Hand);
        priority(&mut r, P0);
        refused_spike(&mut r, active);
        priority(&mut r, P2);
        refused_spike(&mut r, theirs);
        r.cast(response).target_player(P1).resolve();
        settled(&r);
        assert_eq!(r.state().phase, Phase::Upkeep);
        priority(&mut r, P1);
        assert!(r.cast(creature).try_resolve().is_err());
        settled(&r);
        r.cast(instant).target_player(P0).resolve();
        settled(&r);
        assert_eq!(r.life(P0), 18);
        if use_now {
            let turn = r.state().turn_number;
            pass_to(&mut r, Phase::Draw);
            assert_eq!((r.state().turn_number, r.state().active_player), (turn, P0));
            priority(&mut r, P1);
            tap(&mut r, upkeep_land);
            tap(&mut r, main_land);
            r.cast(drawn).target_player(P0).resolve();
            settled(&r);
            assert_eq!(r.life(P0), 15);
            priority(&mut r, P1);
            refused_spike(&mut r, next);
        } else {
            rollover(&mut r);
            priority(&mut r, P1);
            tap(&mut r, upkeep_land);
            refused_spike(&mut r, drawn);
            pass_to(&mut r, Phase::PreCombatMain);
            assert_eq!(mana(&r, P1), 0);
            tap(&mut r, main_land);
            r.cast(drawn).target_player(P0).resolve();
            settled(&r);
            assert_eq!(r.life(P0), 15);
        }
    }
}

// ---- Origin of Thor: both chapters require "target creature you control".
// CR 603.3d: Each trigger announces its own target. ----

fn thor_target<const N: usize>(r: &mut GameRunner, ours: [ObjectId; N], pick: ObjectId) {
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected chapter target, got {:?}", r.state().waiting_for)
    };
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    exact(&target_slots[0].legal_targets, &ours.map(TargetRef::Object));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(pick)),
    })
    .expect("choose our creature");
    finish(r);
}

#[test]
fn origin_of_thor_retargets_each_own_cast_then_the_chosen_creature_hits_both_opponents() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    fund(&mut s, P0);
    for p in [P0, P1, P2] {
        for _ in 0..5 {
            card(&mut s, p, "Forest", Zone::Library);
        }
    }
    let saga = card(&mut s, P0, "Origin of Thor", Zone::Hand);
    let angel = card(&mut s, P2, "Baneslayer Angel", Zone::Battlefield);
    let axe = card(&mut s, P0, "Bonesplitter", Zone::Battlefield);
    let control = card(&mut s, P0, "Control Magic", Zone::Hand);
    let giant = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
    let enemy = card(&mut s, P1, "Air Elemental", Zone::Battlefield);
    card(&mut s, P2, "Coral Merfolk", Zone::Battlefield);
    s.with_counter(giant, CounterType::Generic("charge".into()), 3);
    let spells =
        ["Darksteel Relic", "Grizzly Bears"].map(|name| card(&mut s, P0, name, Zone::Hand));
    let forests = [(); 2].map(|_| card(&mut s, P0, "Forest", Zone::Battlefield));
    let instant = card(&mut s, P0, "Quicken", Zone::Hand);
    let island = card(&mut s, P0, "Island", Zone::Battlefield);
    let opposing = card(&mut s, P1, "Shock", Zone::Hand);
    let later = card(&mut s, P0, "Shock", Zone::Hand);
    for p in [P0, P1] {
        card(&mut s, p, "Mountain", Zone::Battlefield);
    }
    let mut r = s.build();
    r.cast(control).target_object(angel).resolve();
    settled(&r);
    assert_eq!(r.state().objects[&angel].controller, P0);
    // CR 613.4c: With the Equipment and chapter II counter, the Angel
    // will have power eight, toughness six and printed power five.
    r.activate(axe, 0).target_object(angel).resolve();
    settled(&r);
    r.cast(saga).decline_optional().resolve();
    settled(&r);
    assert_eq!(counters(&r, saga, CounterType::Lore), 1);
    // CR 715.3c: Each of our precombat main phases adds one lore counter.
    for _ in 0..3 {
        next_main(&mut r);
    }
    assert_eq!(counters(&r, saga, CounterType::Lore), 2);
    assert_eq!(r.state().stack.len(), 1);
    finish(&mut r);
    // CR 603.7b: A stated duration allows repeated delayed triggers.
    announce(&mut r, spells[0]);
    thor_target(&mut r, [angel, giant], giant);
    assert_eq!(counters(&r, giant, CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&r, angel, CounterType::Plus1Plus1), 0);
    priority(&mut r, P1);
    r.cast(opposing).target_player(P2).resolve();
    settled(&r);
    assert_eq!(r.life(P2), 18);
    for forest in forests {
        tap(&mut r, forest);
    }
    announce(&mut r, spells[1]);
    thor_target(&mut r, [angel, giant], angel);
    assert_eq!(counters(&r, angel, CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&r, giant, CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&r, enemy, CounterType::Plus1Plus1), 0);
    // CR 603.7b: An instant also triggers chapter II. The Bears are
    // now on the battlefield and can be chosen independently.
    tap(&mut r, island);
    let library = r.state().players[0].library.len();
    announce(&mut r, instant);
    thor_target(&mut r, [angel, giant, spells[1]], spells[1]);
    assert_eq!(zone(&r, instant), Zone::Graveyard);
    assert_eq!(r.state().players[0].library.len(), library - 1);
    assert_eq!(counters(&r, spells[1], CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&r, angel, CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&r, giant, CounterType::Plus1Plus1), 1);
    next_main(&mut r);
    priority(&mut r, P0);
    r.cast(later).target_player(P1).resolve();
    settled(&r);
    assert_eq!(r.life(P1), 18);
    assert_eq!(counters(&r, angel, CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&r, giant, CounterType::Plus1Plus1), 1);
    next_main(&mut r);
    next_main(&mut r);
    assert_eq!(counters(&r, saga, CounterType::Lore), 3);
    assert_eq!(counters(&r, spells[1], CounterType::Plus1Plus1), 1);
    thor_target(&mut r, [angel, giant, spells[1]], angel);
    // CR 120.3f: Only damage from the Angel gives its controller this life.
    assert_eq!([r.life(P0), r.life(P1), r.life(P2)], [36, 10, 10]);
    assert_eq!(
        counters(&r, giant, CounterType::Generic("charge".into())),
        3
    );
    assert_eq!(zone(&r, saga), Zone::Graveyard);
}

// ---- Panoptic Projektor: "The next face-down creature spell you cast this
// turn costs {3} less to cast." CR 702.37a: Morph normally costs three. ----

// SHAPE — CR 702.37a: Morph always produces a creature spell, so
// payment alone cannot detect a dropped creature qualifier.
#[test]
fn panoptic_projektor_parses_both_restrictions_on_the_discount() {
    use engine::types::ability::{Effect, FilterProp, TargetFilter, TypeFilter};
    let parsed = engine::parser::oracle::parse_oracle_text(
        "{T}: The next face-down creature spell you cast this turn costs {3} less to cast.
If turning a face-down permanent face up causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.",
        "Panoptic Projektor", &[], &["Artifact".to_string()], &[],
    );
    let Effect::ReduceNextSpellCost {
        spell_filter: Some(TargetFilter::Typed(filter)),
        ..
    } = parsed.abilities[0].effect.as_ref()
    else {
        panic!("expected a filtered reduction");
    };
    assert_eq!(filter.type_filters, [TypeFilter::Creature]);
    assert_eq!(filter.properties, [FilterProp::FaceDown]);
}

#[test]
fn panoptic_projektor_cannot_discount_another_players_morph() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    pool(&mut s, P0, ManaType::Red, 3);
    let projector = card(&mut s, P2, "Panoptic Projektor", Zone::Battlefield);
    let creature = card(&mut s, P0, "Glacial Stalker", Zone::Hand);
    let mut r = s.build();
    priority(&mut r, P2);
    r.activate(projector, 0).resolve();
    settled(&r);
    assert!(r.state().objects[&projector].tapped);
    priority(&mut r, P0);
    morph(&mut r, creature, 3);
}

fn morph(r: &mut GameRunner, id: ObjectId, cost: usize) {
    let before = mana(r, P0);
    r.act(GameAction::PlayFaceDown {
        object_id: id,
        card_id: r.state().objects[&id].card_id,
    })
    .expect("cast face down");
    finish(r);
    assert_eq!(zone(r, id), Zone::Battlefield);
    assert!(r.state().objects[&id].face_down);
    assert_eq!(before - mana(r, P0), cost);
}

#[test]
fn panoptic_projektor_discounts_only_the_first_face_down_creature_this_turn() {
    for expire in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        pool(&mut s, P0, ManaType::Red, 10);
        // CR 601.2f: Apply the Sphere increase before the three-mana reduction.
        card(&mut s, P0, "Sphere of Resistance", Zone::Battlefield);
        let projector = card(&mut s, P0, "Panoptic Projektor", Zone::Battlefield);
        let giant = card(&mut s, P0, "Hill Giant", Zone::Hand);
        let [first, second] = [0, 1].map(|_| card(&mut s, P0, "Ashcloud Phoenix", Zone::Hand));
        let lands = [(); 4].map(|_| card(&mut s, P0, "Mountain", Zone::Battlefield));
        for p in [P0, P1] {
            card(&mut s, p, "Forest", Zone::Library);
        }
        let mut r = s.build();
        r.activate(projector, 0).resolve();
        settled(&r);
        assert!(r.state().objects[&projector].tapped);
        r.cast(giant).resolve();
        settled(&r);
        assert_eq!(mana(&r, P0), 5);
        if expire {
            next_main(&mut r);
            next_main(&mut r);
            for land in lands {
                tap(&mut r, land);
            }
            morph(&mut r, first, 4);
        } else {
            morph(&mut r, first, 1);
            morph(&mut r, second, 4);
        }
    }
}

#[test]
fn panoptic_projektor_doubles_only_its_controllers_face_up_trigger() {
    for controller in [P0, P1] {
        let mut s = table();
        card(&mut s, controller, "Panoptic Projektor", Zone::Battlefield);
        card(&mut s, P0, "Soul Warden", Zone::Battlefield);
        let phoenix = card(&mut s, P0, "Ashcloud Phoenix", Zone::Hand);
        let steal = card(&mut s, P1, "Act of Treason", Zone::Hand);
        card(&mut s, P1, "Forest", Zone::Library);
        for _ in 0..9 {
            card(&mut s, P1, "Mountain", Zone::Battlefield);
        }
        let mut r = s.build();
        morph(&mut r, phoenix, 3);
        assert_eq!(r.life(P0), 21, "ordinary entry triggers once");
        next_main(&mut r);
        r.cast(steal).target_object(phoenix).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&phoenix].owner, P0);
        assert_eq!(r.state().objects[&phoenix].controller, P1);
        // CR 702.37e + CR 603.2d: Turning it face up triggers the Phoenix
        // an additional time only for its controller's Projektor.
        r.act(GameAction::TurnFaceUp {
            object_id: phoenix,
            x: Some(0),
        })
        .expect("turn Phoenix face up");
        finish(&mut r);
        assert!(!r.state().objects[&phoenix].face_down);
        let damage = if controller == P1 { 4 } else { 2 };
        assert_eq!([r.life(P0), r.life(P1)], [21 - damage, 20 - damage]);
    }
}

#[test]
fn panoptic_projektor_checks_the_observers_controller_independently_of_the_morph() {
    for controller in [P0, P1] {
        let mut s = table();
        card(&mut s, controller, "Panoptic Projektor", Zone::Battlefield);
        let observer = card(&mut s, P1, "Aphetto Runecaster", Zone::Battlefield);
        let creature = card(&mut s, P0, "Glacial Stalker", Zone::Hand);
        for _ in 0..2 {
            card(&mut s, P1, "Forest", Zone::Library);
        }
        let mut r = s.build();
        morph(&mut r, creature, 3);
        // CR 603.2d: The Stalker has no trigger of its own.
        r.act(GameAction::TurnFaceUp {
            object_id: creature,
            x: Some(0),
        })
        .unwrap();
        assert!(!r.state().objects[&creature].face_down);
        let draws = if controller == P1 { 2 } else { 1 };
        for _ in 0..draws {
            r.advance_until_stack_empty();
            assert!(
                matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == observer)
            );
            r.act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap();
        }
        finish(&mut r);
        assert_eq!(r.state().players[1].hand.len(), draws);
    }
}

#[test]
fn panoptic_projektor_doubles_a_noncreature_observers_trigger() {
    for controller in [P0, P1] {
        let mut s = table();
        card(&mut s, controller, "Panoptic Projektor", Zone::Battlefield);
        let plans = card(&mut s, P0, "Secret Plans", Zone::Battlefield);
        let creature = card(&mut s, P0, "Glacial Stalker", Zone::Hand);
        for _ in 0..2 {
            card(&mut s, P0, "Forest", Zone::Library);
        }
        let mut r = s.build();
        morph(&mut r, creature, 3);
        assert!(r.state().players[0].hand.is_empty());
        // CR 603.2d: The enchantment observes its controller's morph.
        r.act(GameAction::TurnFaceUp {
            object_id: creature,
            x: Some(0),
        })
        .unwrap();
        assert!(!r.state().objects[&creature].face_down);
        let draws = if controller == P0 { 2 } else { 1 };
        assert_eq!(r.state().stack.len(), draws);
        assert!(r.state().stack.iter().all(|entry| entry.source_id == plans));
        finish(&mut r);
        assert_eq!(r.state().players[0].hand.len(), draws);
    }
}

// ---- Bigger on the Inside and TARDIS: "the next spell ... this turn has
// cascade." CR 702.85a: A land is skipped and only the cheaper nonland is
// offered. A second cheap card makes an extra cascade observable. ----

fn cascade_library(s: &mut GameScenario, p: PlayerId) -> [ObjectId; 3] {
    ["Forest", "Memnite", "Ornithopter"].map(|n| card(s, p, n, Zone::Library))
}

fn shock(
    r: &mut GameRunner,
    p: PlayerId,
    spell: ObjectId,
    target: PlayerId,
    hit: Option<[ObjectId; 3]>,
) {
    priority(r, p);
    let life = r.life(target);
    r.cast(spell).target_player(target).commit();
    resolve_cascade(r, p, hit);
    assert_eq!(r.life(target), life - 2);
    assert_eq!(zone(r, spell), Zone::Graveyard);
}

fn cascading_permanent(r: &mut GameRunner, p: PlayerId, spell: ObjectId, library: [ObjectId; 3]) {
    priority(r, p);
    r.cast(spell).commit();
    resolve_cascade(r, p, Some(library));
    assert_eq!(zone(r, spell), Zone::Battlefield);
    assert_eq!(r.state().objects[&spell].controller, p);
}

fn resolve_cascade(r: &mut GameRunner, p: PlayerId, hit: Option<[ObjectId; 3]>) {
    assert_eq!(r.state().stack.len(), if hit.is_some() { 2 } else { 1 });
    if let Some([land, card, next]) = hit {
        r.advance_until_stack_empty();
        let WaitingFor::CastOffer {
            player,
            kind:
                CastOfferKind::Cascade {
                    hit_card,
                    exiled_misses,
                    ..
                },
        } = &r.state().waiting_for
        else {
            panic!("expected cascade, got {:?}", r.state().waiting_for)
        };
        assert_eq!(*player, p);
        assert_eq!(*hit_card, card);
        assert_eq!(exiled_misses.as_slice(), &[land]);
        assert_eq!(zone(r, next), Zone::Library);
        r.act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the offered Memnite");
        finish(r);
        assert_eq!(zone(r, card), Zone::Battlefield);
        assert_eq!(r.state().objects[&card].controller, p);
        assert_eq!(
            r.state().players[p.0 as usize]
                .library
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![next, land]
        );
    } else {
        finish(r);
    }
}

#[test]
fn bigger_on_the_inside_grants_only_the_mana_recipients_next_spell_cascade_this_turn() {
    for (recipient, bystander, expire, color) in [
        (P1, P2, false, ManaType::Red),
        (P2, P1, false, ManaType::Blue),
        (P1, P2, true, ManaType::Green),
    ] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        fund(&mut s, P0);
        fund(&mut s, bystander);
        let relic = card(&mut s, P0, "Darksteel Relic", Zone::Battlefield);
        let aura = card(&mut s, P0, "Bigger on the Inside", Zone::Hand);
        let ours = card(&mut s, P0, "Shock", Zone::Hand);
        let third = card(&mut s, bystander, "Shock", Zone::Hand);
        // CR 702.8a: Flash lets the recipient cast a creature on P0's turn.
        let (first_name, land) = if color == ManaType::Blue {
            ("Spectral Sailor", "Island")
        } else {
            ("Shock", "Mountain")
        };
        let first = card(&mut s, recipient, first_name, Zone::Hand);
        let second = card(&mut s, recipient, "Shock", Zone::Hand);
        let lands = [land, "Mountain"].map(|name| card(&mut s, recipient, name, Zone::Battlefield));
        let library = cascade_library(&mut s, recipient);
        card(&mut s, bystander, "Grizzly Bears", Zone::Battlefield);
        let other = card(&mut s, bystander, "Sol Ring", Zone::Battlefield);
        let mut r = s.build();
        // CR 303.4a: Both lands and artifacts are legal, including opposing ones.
        let start = mana(&r, P0);
        announce(&mut r, aura);
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(target_slots.len(), 1);
        assert!(!target_slots[0].optional);
        exact(
            &target_slots[0].legal_targets,
            &[relic, other, lands[0], lands[1]].map(TargetRef::Object),
        );
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(relic)),
        })
        .unwrap();
        finish(&mut r);
        assert_eq!(start - mana(&r, P0), 5);
        let third_before = mana(&r, bystander);
        let before = mana(&r, P0);
        r.act(GameAction::ActivateAbility {
            source_id: relic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate enchanted artifact");
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(target_slots.len(), 1);
        assert!(!target_slots[0].optional);
        exact(
            &target_slots[0].legal_targets,
            &[P0, recipient, bystander].map(TargetRef::Player),
        );
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(recipient)),
        })
        .expect("give the chosen player the mana");
        r.advance_until_stack_empty();
        choose_color(&mut r, recipient, color, 2);
        assert_eq!(mana(&r, P0), before);
        assert_eq!(mana(&r, bystander), third_before);
        assert!(r.state().objects[&relic].tapped);
        shock(&mut r, P0, ours, bystander, None);
        shock(&mut r, bystander, third, P0, None);
        if expire {
            rollover(&mut r);
            tap(&mut r, lands[0]);
            shock(&mut r, recipient, first, P0, None);
            assert_eq!(zone(&r, library[1]), Zone::Library);
        } else {
            let turn = r.state().turn_number;
            pass_to(&mut r, Phase::PostCombatMain);
            assert_eq!(r.state().turn_number, turn);
            priority(&mut r, recipient);
            // CR 106.4: The mana is gone but the grant still applies.
            assert_eq!(mana(&r, recipient), 0);
            for land in lands {
                tap(&mut r, land);
            }
            if color == ManaType::Blue {
                cascading_permanent(&mut r, recipient, first, library);
            } else {
                shock(&mut r, recipient, first, P0, Some(library));
            }
            shock(&mut r, recipient, second, P0, None);
            assert_eq!(zone(&r, library[2]), Zone::Library);
        }
    }
}

// ---- TARDIS: "Whenever this Vehicle attacks, if you control a Time Lord ..."
// CR 603.4: The condition must hold at declaration and at resolution. ----

#[test]
fn tardis_checks_the_time_lord_twice_and_grants_one_cascade_with_either_planeswalk_choice() {
    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        OtherAttacker,
        OpposingDoctor,
        RemovedInResponse,
        Decline,
        Accept,
        NonDoctor,
        Expire,
    }
    use Case::*;
    for case in [
        OtherAttacker,
        OpposingDoctor,
        RemovedInResponse,
        Decline,
        Accept,
        NonDoctor,
        Expire,
    ] {
        let present = case != OpposingDoctor;
        let triggers = present && case != OtherAttacker;
        let remove = case == RemovedInResponse;
        let walk = case == Accept;
        let expire = case == Expire;
        let mut s = GameScenario::new_with_format(FormatConfig::planechase(), 2, 42);
        s.at_phase(Phase::PreCombatMain);
        fund(&mut s, P0);
        let other = card(&mut s, P0, "Wind Drake", Zone::Battlefield);
        let ship = card(&mut s, P0, "TARDIS", Zone::Battlefield);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let name = if case == NonDoctor {
            "The Master, Multiplied"
        } else {
            "The Eleventh Doctor"
        };
        let time_lord = card(&mut s, P1, name, Zone::Battlefield);
        let steal = card(&mut s, P0, "Act of Treason", Zone::Hand);
        let kill = card(&mut s, P1, "Shock", Zone::Hand);
        card(&mut s, P1, "Mountain", Zone::Battlefield);
        for _ in 0..2 {
            card(&mut s, P0, "Mountain", Zone::Battlefield);
        }
        let first = card(
            &mut s,
            P0,
            if case == NonDoctor {
                "Sol Ring"
            } else {
                "Shock"
            },
            Zone::Hand,
        );
        let second = card(&mut s, P0, "Shock", Zone::Hand);
        let library = cascade_library(&mut s, P0);
        let mut r = s.build();
        // CR 901.5: Set up the shared deck and reveal its starting plane before play.
        let db = shared_card_db().unwrap();
        let [start, destination] = ["Academy at Tolaria West", "Agyrem"].map(|name| {
            create_planar_deck_card(r.state_mut(), db.get_face_by_name(name).unwrap(), P0)
        });
        reveal_starting_plane(r.state_mut());
        assert_eq!(active_plane(r.state()), Some(start));
        if present {
            r.cast(steal).target_object(time_lord).resolve();
            settled(&r);
            assert_eq!(r.state().objects[&time_lord].controller, P0);
        }
        crew(&mut r, ship, &[bears]);
        pass_to(&mut r, Phase::DeclareAttackers);
        let attacker = if case == OtherAttacker { other } else { ship };
        r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .unwrap();
        assert_eq!(r.state().stack.len(), usize::from(triggers));
        if remove {
            r.pass_holding_team().unwrap();
            r.cast(kill).target_object(time_lord).commit();
            r.resolve_top();
            assert_eq!(zone(&r, time_lord), Zone::Graveyard);
            assert_eq!(r.state().stack.len(), 1);
        }
        r.advance_until_stack_empty();
        if triggers && !remove {
            assert!(
                matches!(r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == ship),
                "{:?}",
                r.state().waiting_for
            );
            r.act(GameAction::DecideOptionalEffect { accept: walk })
                .expect("answer planeswalk choice");
        }
        finish(&mut r);
        // CR 701.31b: Only acceptance rotates the active plane to the bottom.
        let (active, bottom) = if walk {
            (destination, start)
        } else {
            (start, destination)
        };
        assert_eq!(active_plane(r.state()), Some(active));
        assert_eq!(r.state().planar_deck.back(), Some(&bottom));
        assert!(r.state().objects[&bottom].face_down);
        unblocked(&mut r);
        if triggers && !remove {
            // The Time Lord's owner casts first and must neither receive nor consume cascade.
            shock(&mut r, P1, kill, P0, None);
        }
        if expire {
            rollover(&mut r);
        }
        if case == NonDoctor {
            cascading_permanent(&mut r, P0, first, library);
        } else {
            let cascade = (triggers && !remove && !expire).then_some(library);
            shock(&mut r, P0, first, P1, cascade);
        }
        shock(&mut r, P0, second, P1, None);
        assert_eq!(zone(&r, library[2]), Zone::Library);
    }
}

// ---- Storm, Force of Nature: "Whenever Storm deals combat damage to a
// player, the next instant or sorcery spell you cast this turn has storm."
// CR 702.40a: One copy per earlier spell, including opponents' spells. ----

fn three_damage_spell(r: &mut GameRunner, spell: ObjectId, copies: usize) {
    priority(r, P0);
    let life = r.life(P1);
    r.cast(spell).target_player(P1).commit();
    assert_eq!(r.state().stack.len(), if copies == 0 { 1 } else { 2 });
    for _ in 0..copies {
        r.advance_until_stack_empty();
        assert!(matches!(&r.state().waiting_for,
                WaitingFor::CopyRetarget { player: P0, target_slots, .. }
                if target_slots.len() == 1 && target_slots[0].can_keep));
        r.act(GameAction::KeepAllCopyTargets)
            .expect("keep the copy aimed at P1");
    }
    finish(r);
    assert_eq!(r.life(P1), life - 3 * (1 + copies as i32));
}

#[test]
fn storm_force_of_nature_grants_storm_once_after_her_own_combat_damage_until_cleanup() {
    for (connect, expire, spell) in [
        (false, false, "Lightning Bolt"),
        (true, false, "Lightning Bolt"),
        (true, false, "Lava Spike"),
        (true, true, "Lightning Bolt"),
    ] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        fund(&mut s, P0);
        // Leave room for four copies, the original and the follow-up spell.
        s.with_life(P1, 30);
        let storm = card(&mut s, P2, "Storm, Force of Nature", Zone::Battlefield);
        let steal = card(&mut s, P0, "Act of Treason", Zone::Hand);
        let owners_spell = card(&mut s, P2, "Shock", Zone::Hand);
        card(&mut s, P2, "Mountain", Zone::Battlefield);
        let other = card(&mut s, P0, "Wind Drake", Zone::Battlefield);
        let creature = card(&mut s, P0, "Memnite", Zone::Hand);
        let theirs = card(&mut s, P1, "Shock", Zone::Hand);
        let first = card(&mut s, P0, spell, Zone::Hand);
        let second = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
        for _ in 0..2 {
            card(&mut s, P0, "Mountain", Zone::Battlefield);
        }
        card(&mut s, P1, "Mountain", Zone::Battlefield);
        let mut r = s.build();
        r.cast(steal).target_object(storm).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&storm].controller, P0);
        assert_eq!(r.state().objects[&storm].owner, P2);
        pass_to(&mut r, Phase::DeclareAttackers);
        // CR 510.1b: The unblocked attacker damages the defending player.
        r.declare_attackers(&[(
            if connect { storm } else { other },
            AttackTarget::Player(P1),
        )])
        .unwrap();
        unblocked(&mut r);
        assert_eq!(r.life(P1), if connect { 27 } else { 28 });
        r.cast(creature).resolve();
        settled(&r);
        assert_eq!(zone(&r, creature), Zone::Battlefield);
        if expire {
            rollover(&mut r);
        }
        // A prior spell even on the next turn makes a stale grant observable.
        shock(&mut r, P1, theirs, P0, None);
        shock(&mut r, P2, owners_spell, P0, None);
        // Act of Treason, Memnite and one instant from each opponent.
        three_damage_spell(&mut r, first, if connect && !expire { 4 } else { 0 });
        three_damage_spell(&mut r, second, 0);
    }
}

#[test]
fn storm_force_of_nature_requires_combat_damage_to_a_player() {
    for blocked in [false, true] {
        let mut s = table();
        let storm = card(&mut s, P0, "Storm, Force of Nature", Zone::Battlefield);
        let bow = card(&mut s, P0, "Viridian Longbow", Zone::Battlefield);
        let blocker = card(&mut s, P1, "Wind Drake", Zone::Battlefield);
        let prior = card(&mut s, P0, "Memnite", Zone::Hand);
        let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
        card(&mut s, P0, "Mountain", Zone::Battlefield);
        let mut r = s.build();
        r.cast(prior).resolve();
        settled(&r);
        if blocked {
            // CR 510.1c: Storm deals her combat damage to the blocking Drake.
            pass_to(&mut r, Phase::DeclareAttackers);
            r.declare_attackers(&[(storm, AttackTarget::Player(P1))])
                .unwrap();
            pass_to(&mut r, Phase::DeclareBlockers);
            r.declare_blockers(&[(blocker, storm)]).unwrap();
            pass_to(&mut r, Phase::PostCombatMain);
            settled(&r);
            assert_eq!(zone(&r, blocker), Zone::Graveyard);
            assert_eq!(r.life(P1), 20);
        } else {
            // CR 702.6a: Equip Storm so she can damage a player outside combat.
            r.activate(bow, 0).target_object(storm).resolve();
            settled(&r);
            r.activate(storm, 0).target_player(P1).resolve();
            settled(&r);
            assert!(r.state().objects[&storm].tapped);
            assert_eq!(r.life(P1), 19);
        }
        three_damage_spell(&mut r, bolt, 0);
    }
}
