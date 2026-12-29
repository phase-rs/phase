use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::database::CardDatabase;
use engine::game::effects::attach::attach_to;
use engine::game::engine::EngineError;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AdditionalCost, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::{path::Path, sync::OnceLock};

const DISSIDENT: &str = "Dawnhand Dissident";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn dissident_db() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json"),
        )
        .expect("Dissident is in the parser-backed fixture")
    })
}

fn main_phase(mana: &[ManaType]) -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_mana_pool(
        P0,
        mana.iter()
            .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
    s
}

fn activation(r: &GameRunner, source: ObjectId, index: usize) -> Option<GameAction> {
    legal_actions(r.state()).into_iter().find(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index, .. }
                if *source_id == source && *ability_index == index
        )
    })
}

fn assert_blight(r: &GameRunner, recipient: ObjectId, count: u32) -> &[ObjectId] {
    let WaitingFor::BlightChoice {
        player,
        creatures,
        counters,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected Blight {count}, got {:?}", r.state().waiting_for);
    };
    assert_eq!((*player, *counters), (P0, count));
    assert!(creatures.contains(&recipient));
    creatures
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

// CR 701.68a + CR 701.68b: the same creature must be able to receive all the counters.
#[test]
fn printed_blight_activations_are_offered_unless_solemnity_prevents_payment() {
    let mut wrong = Vec::new();
    for (name, zone, index, count) in [
        (DISSIDENT, Zone::Battlefield, 0, 1),
        (DISSIDENT, Zone::Battlefield, 1, 2),
        ("Champion of the Weird", Zone::Battlefield, 0, 2),
        ("Gristle Glutton", Zone::Battlefield, 0, 1),
        ("Spiral into Solitude", Zone::Battlefield, 0, 1),
        ("Sting-Slinger", Zone::Battlefield, 0, 1),
        ("Evershrike's Gift", Zone::Graveyard, 0, 2),
    ] {
        for alone in [false, true] {
            if alone && name != DISSIDENT {
                continue;
            }
            for solemnity in [false, true] {
                let mut s = main_phase(&[ManaType::White, ManaType::Red]);
                let grave = s.add_real_card(P1, "Myr Retriever", Zone::Graveyard, db());
                let other =
                    (!alone).then(|| s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db()));
                let source = s.add_real_card(
                    P0,
                    name,
                    zone,
                    if name == DISSIDENT {
                        dissident_db()
                    } else {
                        db()
                    },
                );
                let recipient = other.unwrap_or(source);
                if solemnity {
                    s.add_real_card(P0, "Solemnity", Zone::Battlefield, db());
                }
                let mut r = s.build();
                if name == "Spiral into Solitude" {
                    attach_to(r.state_mut(), source, recipient);
                }
                evaluate_layers(r.state_mut());
                let offered = activation(&r, source, index);
                if offered.is_some() == solemnity {
                    wrong.push((name, index, alone, solemnity));
                }
                if let Some(action) = offered {
                    r.act(action).unwrap();
                    if matches!(
                        r.state().waiting_for,
                        WaitingFor::TargetSelection { player: P0, .. }
                    ) {
                        let target = if name == DISSIDENT {
                            TargetRef::Object(grave)
                        } else {
                            TargetRef::Player(P1)
                        };
                        r.act(GameAction::ChooseTarget {
                            target: Some(target),
                        })
                        .unwrap();
                    }
                    assert_blight(&r, recipient, count);
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "wrong offers (card, ability, alone, Solemnity): {wrong:?}"
    );
}

fn add_plains_and_pet(s: &mut GameScenario) -> (ObjectId, ObjectId) {
    let plains = s.add_real_card(P0, "Plains", Zone::Battlefield, db());
    let pet = s.add_real_card(P0, "Blood Pet", Zone::Battlefield, db());
    (plains, pet)
}

fn select_offered_creature(r: &mut GameRunner, recipient: ObjectId) {
    let actions = legal_actions(r.state());
    let choice = actions
        .into_iter()
        .find(|a| matches!(a, GameAction::SelectCards { cards } if cards == &[recipient]))
        .expect("offer the remaining creature");
    r.act(choice).unwrap();
}

fn pay_only_blight_choice(r: &mut GameRunner, recipient: ObjectId, count: u32) {
    assert_eq!(assert_blight(r, recipient, count), &[recipient]);
    select_offered_creature(r, recipient);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 1);
}

#[test]
fn taxed_champion_pays_mana_before_blighting_after_target_selection() {
    // Two opponents force an explicit choice instead of a single automatic target.
    const P2: PlayerId = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let champion = s.add_real_card(P0, "Champion of the Weird", Zone::Battlefield, db());
    let (plains, pet) = add_plains_and_pet(&mut s);
    s.add_real_card(P1, "Suppression Field", Zone::Battlefield, db());
    let angel = s.add_real_card(P2, "Serra Angel", Zone::Battlefield, db());
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    let life = r.life(P0);
    r.act(activation(&r, champion, 0).expect("offer the taxed activation"))
        .unwrap();

    // CR 601.2c + CR 602.2b: choose the target before paying costs.
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    assert!(!r.state().objects[&plains].tapped);
    assert_eq!(r.state().objects[&pet].zone, Zone::Battlefield);
    let target = legal_actions(r.state())
        .into_iter()
        .find(|action| {
            matches!(
                action,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P2))
                }
            )
        })
        .expect("offer the second opponent");
    r.act(target).unwrap();

    // CR 601.2g + CR 701.68b: Blood Pet paid for the tax and cannot be blighted.
    assert!(r.state().objects[&plains].tapped);
    assert_eq!(r.state().objects[&pet].zone, Zone::Graveyard);
    pay_only_blight_choice(&mut r, champion, 2);
    // CR 118.3b + CR 701.68a: both remaining costs were paid exactly once.
    assert_eq!(r.life(P0), life - 1);
    assert_eq!(
        r.state().objects[&champion]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&2)
    );

    r.advance_until_stack_empty();
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::EffectZoneChoice {
            player: P2, effect_kind: EffectKind::BlightEffect, count: 1,
            count_param: 2, cards, ..
        } if cards == &[angel]
    ));
    select_offered_creature(&mut r, angel);
    finish(&mut r);
    assert_eq!(r.state().objects[&angel].zone, Zone::Battlefield);
    assert_eq!(
        r.state().objects[&angel]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&2)
    );
}

// CR 601.2g + CR 602.2b + CR 701.68b: Blood Pet cannot both produce the
// second mana and receive the counters.
#[test]
fn gift_is_not_offered_when_mana_consumes_the_only_creature() {
    let mut s = main_phase(&[]);
    let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, db());
    add_plains_and_pet(&mut s);
    let r = s.build();
    assert!(activation(&r, gift, 0).is_none());
}

#[test]
fn gift_only_offers_the_angel_after_blood_pet_pays_for_mana() {
    let mut s = main_phase(&[]);
    let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, db());
    let (plains, pet) = add_plains_and_pet(&mut s);
    let angel = s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    let mut r = s.build();
    r.act(activation(&r, gift, 0).expect("offer Gift with a surviving creature"))
        .unwrap();
    // CR 601.2g + CR 602.2b: mana abilities precede the blight payment.
    assert!(r.state().objects[&plains].tapped);
    assert_eq!(r.state().objects[&pet].zone, Zone::Graveyard);
    assert_blight(&r, angel, 2);
    // Like a sacrifice prompt after mana payment, this choice is committed.
    let before = r.state().waiting_for.clone();
    assert!(!r.state().allows_cancel_cast);
    assert!(!legal_actions(r.state()).contains(&GameAction::CancelCast));
    assert!(matches!(
        r.act(GameAction::CancelCast),
        Err(EngineError::ActionNotAllowed(message))
            if message == "Cannot cancel an activation after a cost is paid"
    ));
    assert_eq!(r.state().waiting_for, before);
    pay_only_blight_choice(&mut r, angel, 2);
    finish(&mut r);
    assert!(r.state().players[0].hand.contains(&gift));
    assert_eq!(
        r.state().objects[&angel]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&2)
    );
}

#[test]
fn gift_can_blight_blood_pet_when_lands_pay_for_mana() {
    let mut s = main_phase(&[]);
    let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, db());
    let (plains, pet) = add_plains_and_pet(&mut s);
    let swamp = s.add_real_card(P0, "Swamp", Zone::Battlefield, db());
    let mut r = s.build();
    r.act(activation(&r, gift, 0).expect("offer Gift with independent mana"))
        .unwrap();
    assert!(r.state().objects[&plains].tapped);
    assert!(r.state().objects[&swamp].tapped);
    assert_eq!(r.state().objects[&pet].zone, Zone::Battlefield);
    pay_only_blight_choice(&mut r, pet, 2);
    // CR 704.5f: the counters reduce Blood Pet's toughness below zero.
    assert_eq!(r.state().objects[&pet].zone, Zone::Graveyard);
    finish(&mut r);
    assert!(r.state().players[0].hand.contains(&gift));
}

#[test]
fn spiral_requires_a_surviving_creature_and_exiles_its_host_after_its_sacrifice() {
    for with_angel in [true, false] {
        let mut s = main_phase(&[]);
        let host = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
        let aura = s.add_real_card(P0, "Spiral into Solitude", Zone::Battlefield, db());
        let (plains, pet) = add_plains_and_pet(&mut s);
        let angel = with_angel.then(|| s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db()));
        let mut r = s.build();
        attach_to(r.state_mut(), aura, host);
        evaluate_layers(r.state_mut());
        assert_eq!(
            r.state().objects[&aura].attached_to,
            Some(AttachTarget::Object(host))
        );
        let offered = activation(&r, aura, 0);
        // CR 701.68a + CR 701.68b: the opponent's creature cannot receive our counters.
        let Some(angel) = angel else {
            assert!(offered.is_none());
            continue;
        };
        r.act(offered.expect("offer Spiral with a surviving creature"))
            .unwrap();
        assert!(r.state().objects[&plains].tapped);
        assert_eq!(r.state().objects[&pet].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&aura].zone, Zone::Battlefield);
        pay_only_blight_choice(&mut r, angel, 1);
        assert_eq!(
            r.state().objects[&angel]
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1),
            Some(&1)
        );
        // CR 701.21a: the Aura itself is sacrificed to complete the activation.
        assert_eq!(r.state().objects[&aura].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&host].zone, Zone::Battlefield);
        finish(&mut r);
        // CR 608.2h: the sacrificed Aura's last known information names its host.
        assert_eq!(r.state().objects[&host].zone, Zone::Exile);
    }
}

#[test]
fn dissident_surveils_the_top_card_into_the_graveyard() {
    let mut s = main_phase(&[]);
    let source = s.add_real_card(P0, DISSIDENT, Zone::Battlefield, dissident_db());
    let top = s.add_real_card(P0, "Island", Zone::Library, db());
    let mut r = s.build();
    r.act(activation(&r, source, 0).expect("offer surveil"))
        .unwrap();
    assert_blight(&r, source, 1);
    r.act(GameAction::SelectCards {
        cards: vec![source],
    })
    .unwrap();
    r.advance_until_stack_empty();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::SurveilChoice { player: P0, cards } if cards == &[top])
    );
    // CR 701.25a: keep nothing on top and put the card into the graveyard.
    r.act(GameAction::SelectCards { cards: vec![] }).unwrap();
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().stack.is_empty());
    assert_eq!(r.state().objects[&top].zone, Zone::Graveyard);
}

#[test]
fn dissident_exiles_its_target_after_blighting_itself_to_death() {
    let mut s = main_phase(&[]);
    let source = s.add_real_card(P0, DISSIDENT, Zone::Battlefield, dissident_db());
    let card = s.add_real_card(P1, "Myr Retriever", Zone::Graveyard, db());
    let mut r = s.build();
    r.act(activation(&r, source, 1).expect("offer exile"))
        .unwrap();
    if matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(card)),
        })
        .unwrap();
    }
    assert_blight(&r, source, 2);
    r.act(GameAction::SelectCards {
        cards: vec![source],
    })
    .unwrap();
    // CR 704.5f + CR 113.7a: zero toughness kills the source before its ability resolves.
    assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().objects[&card].zone, Zone::Graveyard);
    finish(&mut r);
    assert_eq!(r.state().objects[&card].zone, Zone::Exile);
}

fn cast_offered(r: &mut GameRunner, spell: ObjectId) {
    let action = legal_actions(r.state())
        .into_iter()
        .find(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == spell))
        .unwrap_or_else(|| panic!("no cast offered for {}", r.state().objects[&spell].name));
    r.act(action).unwrap();
}

// CR 118.3 + CR 701.68a: verify the actual cost before resolving the spell.
fn cast_with_cost(
    r: &mut GameRunner,
    spell: ObjectId,
    blight: Option<(ObjectId, u32)>,
    targets: &[ObjectId],
) {
    cast_offered(r, spell);
    for _ in 0..12 {
        let action = match &r.state().waiting_for {
            WaitingFor::OptionalCostChoice {
                player: P0, cost, ..
            } => {
                let index = match cost {
                    AdditionalCost::Optional {
                        cost: AbilityCost::Blight { .. },
                        ..
                    } => 0,
                    AdditionalCost::Choice(options) => options
                        .iter()
                        .position(|option| {
                            matches!(
                                (option, blight),
                                (AbilityCost::Mana { .. }, None)
                                    | (AbilityCost::Blight { .. }, Some(_))
                            )
                        })
                        .expect("printed payment option"),
                    other => panic!("unexpected additional cost {other:?}"),
                };
                GameAction::DecideOptionalCost { index }
            }
            WaitingFor::ChooseXValue { player: P0, .. } => GameAction::ChooseX {
                value: blight.expect("Blight X").1,
            },
            WaitingFor::TargetSelection { player: P0, .. } => legal_actions(r.state())
                .into_iter()
                .find(|action| {
                    matches!(
                        action,
                        GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                            if targets.contains(id)
                    )
                })
                .expect("expected target offered"),
            WaitingFor::BlightChoice { .. } => {
                let (creature, count) = blight.expect("mana payment must not prompt for blight");
                assert_blight(r, creature, count);
                GameAction::SelectCards {
                    cards: vec![creature],
                }
            }
            WaitingFor::ManaPayment { player: P0, .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected spell prompt {other:?}"),
        };
        r.act(action).unwrap();
    }
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.back().unwrap().source_id, spell);
    if let Some((creature, count)) = blight {
        assert_eq!(
            r.state().objects[&creature]
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1),
            Some(&count)
        );
    } else {
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
    }
    finish(r);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
}

#[test]
fn bogslithers_embrace_and_wild_unraveling_offer_blight_or_mana() {
    use ManaType::{Black, Blue, Colorless};
    for pay_mana in [false, true] {
        for (name, base, extra, count) in [
            ("Bogslither's Embrace", [Black, Colorless], 3, 1),
            ("Wild Unraveling", [Blue, Blue], 1, 2),
        ] {
            let mut mana = base.to_vec();
            if pay_mana {
                mana.extend(vec![Colorless; extra]);
            }
            let mut s = main_phase(&mana);
            let blight = (!pay_mana).then(|| {
                (
                    s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db()),
                    count,
                )
            });
            let spell = s.add_real_card(P0, name, Zone::Hand, db());
            if name == "Wild Unraveling" {
                let target = s.add_real_card(P0, "Ornithopter", Zone::Hand, db());
                let mut r = s.build();
                cast_offered(&mut r, target);
                assert_eq!(r.state().stack.back().unwrap().source_id, target);
                cast_with_cost(&mut r, spell, blight, &[target]);
                assert_eq!(r.state().objects[&target].zone, Zone::Graveyard);
            } else {
                let target = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
                let mut r = s.build();
                cast_with_cost(&mut r, spell, blight, &[target]);
                assert_eq!(r.state().objects[&target].zone, Zone::Exile);
            }
        }
    }
}

#[test]
fn burning_curiosity_exiles_three_after_blight() {
    let mut s = main_phase(&[ManaType::Red; 3]);
    let bearer = s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Burning Curiosity", Zone::Hand, db());
    for _ in 0..5 {
        s.add_real_card(P0, "Island", Zone::Library, db());
    }
    let mut r = s.build();
    cast_with_cost(&mut r, spell, Some((bearer, 1)), &[]);
    assert_eq!(r.state().exile.len(), 3);
    assert_eq!(r.state().library_of(P0).len(), 2);
}

#[test]
fn cinder_strike_kills_a_four_toughness_creature_after_blight() {
    let mut s = main_phase(&[ManaType::Red]);
    let bearer = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let target = s.add_real_card(P1, "Serra Angel", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Cinder Strike", Zone::Hand, db());
    let mut r = s.build();
    cast_with_cost(&mut r, spell, Some((bearer, 1)), &[target]);
    assert_eq!(r.state().objects[&target].zone, Zone::Graveyard);
}

#[test]
fn requiting_hex_destroys_and_gains_life_after_blight() {
    let mut s = main_phase(&[ManaType::Black]);
    let bearer = s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    let target = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Requiting Hex", Zone::Hand, db());
    let mut r = s.build();
    cast_with_cost(&mut r, spell, Some((bearer, 1)), &[target]);
    assert_eq!(r.state().objects[&target].zone, Zone::Graveyard);
    assert_eq!(r.life(P0), 22);
}

#[test]
fn soul_immolation_deals_the_announced_blight_amount() {
    let mut s = main_phase(&[ManaType::Red; 5]);
    let bearer = s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    let victim = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Soul Immolation", Zone::Hand, db());
    let mut r = s.build();
    cast_with_cost(&mut r, spell, Some((bearer, 3)), &[]);
    assert_eq!(r.life(P1), 17);
    assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
}
