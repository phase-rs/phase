use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::database::CardDatabase;
use engine::game::effects::attach::attach_to;
use engine::game::engine::EngineError;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::mana_sources::activatable_mana_actions_for_player;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AdditionalCost, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    ActionDisposition, ActionResult, CastPaymentMode, ManaChoice, PersistedGameState,
    PersistedRestoreFinalization, ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::ResolvedRulesCommand;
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

struct GiftBoard {
    runner: GameRunner,
    gift: ObjectId,
    borrowed: ObjectId,
    aura: ObjectId,
    lands: [ObjectId; 2],
}

fn gift_board<const N: usize>(extras: [&str; N]) -> (GiftBoard, [ObjectId; N]) {
    let (board, ids, _) = gift_with_borrowed(3, [(P1, "Grizzly Bears")], extras);
    (board, ids)
}

fn gift_with_borrowed<const B: usize, const N: usize>(
    players: u8,
    borrowed_names: [(PlayerId, &str); B],
    extras: [&str; N],
) -> (GiftBoard, [ObjectId; N], [ObjectId; B]) {
    let mut s = GameScenario::new_n_player(players, 684);
    s.at_phase(Phase::PreCombatMain);
    let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, db());
    // Every Aura enters while there's only one creature it can enchant.
    let mut auras = vec![];
    let creatures = borrowed_names.map(|(owner, name)| {
        let creature = s.add_real_card(owner, name, Zone::Battlefield, db());
        while auras.len() < B {
            auras.push(s.add_real_card(P0, "Control Magic", Zone::Battlefield, db()));
        }
        creature
    });
    let (borrowed, aura) = (creatures[0], auras[0]);
    let lands = ["Plains", "Swamp"].map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()));
    s.add_real_card(P0, "Island", Zone::Library, db());
    let ids = extras.map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()));
    s.add_real_card(P0, "Forest", Zone::Graveyard, db());
    let mut runner = s.build();
    for (&creature, &aura) in creatures.iter().zip(&auras) {
        attach_to(runner.state_mut(), aura, creature);
    }
    evaluate_layers(runner.state_mut());
    for creature in creatures {
        assert_eq!(runner.state().objects[&creature].controller, P0);
    }
    (
        GiftBoard {
            runner,
            gift,
            borrowed,
            aura,
            lands,
        },
        ids,
        creatures,
    )
}

fn holds_inverse(r: &GameRunner) -> bool {
    serde_json::to_value(r.state())
        .unwrap()
        .get("activation_reversal")
        .is_some()
}

fn tap_for_gift(r: &mut GameRunner, land: ObjectId) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let action = activatable_mana_actions_for_player(r.state(), P0)
        .into_iter()
        .find(|a| {
            matches!(a, GameAction::TapLandForMana { selection, .. }
            if selection.source.object_id == land)
        })
        .expect("land offered for manual payment");
    r.act(action).unwrap();
}

impl GiftBoard {
    fn announce(&mut self, payment_mode: CastPaymentMode) {
        assert!(activation(&self.runner, self.gift, 0).is_some());
        self.runner
            .act(GameAction::ActivateAbility {
                source_id: self.gift,
                ability_index: 0,
                payment_mode,
            })
            .unwrap();
    }

    fn activate(&mut self, payment_mode: CastPaymentMode) {
        self.announce(payment_mode);
        let r = &mut self.runner;
        if matches!(payment_mode, CastPaymentMode::Manual) {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            assert!(holds_inverse(r), "record the proposal before the first tap");
            for land in self.lands {
                tap_for_gift(r, land);
            }
            r.act(GameAction::PassPriority).unwrap();
        }
        assert_blight(r, self.borrowed, 2);
        assert!(self.lands.iter().all(|id| r.state().objects[id].tapped));
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        assert!(!r.state().allows_cancel_cast);
        assert!(holds_inverse(r));
    }

    fn concede(&mut self) -> ActionResult {
        let result = self
            .runner
            .act(GameAction::Concede { player_id: P1 })
            .unwrap();
        let state = self.runner.state();
        assert!(state.players[1].is_eliminated);
        assert_eq!(state.objects[&self.borrowed].zone, Zone::Exile);
        result
    }

    fn assert_retired(&self) {
        let state = self.runner.state();
        assert!(state.stack.is_empty());
        assert!(state.pending_cast.is_none());
        assert!(state.pending_replacement.is_none());
        assert!(!holds_inverse(&self.runner));
        assert_eq!(state.objects[&self.gift].zone, Zone::Graveyard);
        // CR 704.5m: the departure's unattached Aura is put into the graveyard.
        assert_eq!(state.objects[&self.aura].zone, Zone::Graveyard);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(legal_actions(state).contains(&GameAction::PassPriority));
    }

    fn concede_and_check_payment(&mut self, tapped: bool) {
        self.concede();
        self.assert_retired();
        let state = self.runner.state();
        assert_eq!(state.players[0].mana_pool.total(), 0);
        for land in self.lands {
            assert_eq!(state.objects[&land].tapped, tapped);
        }
    }
}

#[test]
fn gift_reverses_automatic_payment_when_the_only_recipient_leaves() {
    let (mut board, _) = gift_board([]);
    board.activate(CastPaymentMode::Auto);
    assert_eq!(
        assert_blight(&board.runner, board.borrowed, 2),
        &[board.borrowed]
    );
    board.concede_and_check_payment(false);
}

// CR 603.3b: the surviving controller orders both leaves-the-battlefield triggers.
#[test]
fn gift_reversal_preserves_the_departure_trigger_order_prompt() {
    let (mut board, _, borrowed) =
        gift_with_borrowed(3, [(P1, "Thragtusk"), (P1, "Slogurk, the Overslime")], []);
    board.activate(CastPaymentMode::Auto);
    let result = board.concede();
    let r = &mut board.runner;
    assert_eq!(result.waiting_for, r.state().waiting_for);
    order_departure_triggers(r, P0, P0, borrowed);
}

fn order_departure_triggers(
    r: &mut GameRunner,
    controller: PlayerId,
    activator: PlayerId,
    sources: [ObjectId; 2],
) {
    assert!(r.state().stack.is_empty());
    let WaitingFor::OrderTriggers { player, triggers } = &r.state().waiting_for else {
        panic!(
            "expected departure ordering, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(*player, controller);
    assert_eq!(triggers.len(), 2);
    let expected = [triggers[1].source_id, triggers[0].source_id];
    assert!(sources.iter().all(|id| expected.contains(id)));
    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    for _ in 0..3 {
        if !matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == controller
        ) {
            break;
        }
        r.choose_first_legal_target().unwrap();
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player } if player == activator
    ));
    assert!(r.state().pending_trigger_order.is_none());
    assert_eq!(
        r.state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .collect::<Vec<_>>(),
        expected
    );
}

// CR 704.5m + CR 603.3b: the unattached Aura and the departing creature
// trigger in the same placement batch.
#[test]
fn gift_orders_the_departure_with_the_aura_lost_to_state_based_actions() {
    let (mut board, [rancor], [tusk]) = gift_with_borrowed(3, [(P1, "Thragtusk")], ["Rancor"]);
    attach_to(board.runner.state_mut(), rancor, tusk);
    evaluate_layers(board.runner.state_mut());
    board.activate(CastPaymentMode::Auto);
    board.concede();
    assert_eq!(board.runner.state().objects[&rancor].zone, Zone::Graveyard);
    order_departure_triggers(&mut board.runner, P0, P0, [tusk, rancor]);
}

// CR 734.2: a third player orders the triggers and chooses their targets, but
// the nonactive activator keeps priority.
#[test]
fn dissident_reversal_returns_priority_to_the_nonactive_activator() {
    const P2: PlayerId = PlayerId(2);
    let owner = PlayerId(3);
    let mut s = GameScenario::new_n_player(4, 686);
    s.at_phase(Phase::PreCombatMain);
    let dissident = s.add_real_card(owner, DISSIDENT, Zone::Battlefield, dissident_db());
    let controls =
        [P1, P2, P2].map(|p| s.add_real_card(p, "Control Magic", Zone::Battlefield, db()));
    let tusk = s.add_real_card(owner, "Thragtusk", Zone::Battlefield, db());
    let slogurk = s.add_real_card(owner, "Slogurk, the Overslime", Zone::Battlefield, db());
    let land = s.add_real_card(P2, "Forest", Zone::Graveyard, db());
    let mut r = s.build();
    for (aura, creature) in controls.into_iter().zip([dissident, tusk, slogurk]) {
        attach_to(r.state_mut(), aura, creature);
    }
    evaluate_layers(r.state_mut());
    // B has controlled the Dissident since before B's last turn.
    r.state_mut()
        .objects
        .get_mut(&dissident)
        .unwrap()
        .summoning_sick = false;
    r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    r.act(activation(&r, dissident, 1).expect("offer exile"))
        .unwrap();
    if matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P1, .. }
    ) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(land)),
        })
        .unwrap();
    }
    assert!(matches!(&r.state().waiting_for, WaitingFor::BlightChoice {
        player: P1, counters: 2, creatures, ..
    } if creatures == &[dissident]));
    r.act(GameAction::Concede { player_id: owner }).unwrap();
    assert_eq!(r.state().active_player, P0);
    order_departure_triggers(&mut r, P2, P1, [tusk, slogurk]);
}

fn successive_departures(second: &str) -> (GameRunner, [ObjectId; 2], ActionResult) {
    let owner = PlayerId(2);
    let (mut board, _, creatures) = gift_with_borrowed(4, [(P1, "Thragtusk"), (owner, second)], []);
    board.activate(CastPaymentMode::Auto);
    let first = board.concede();
    assert!(holds_inverse(&board.runner));
    assert!(!first
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::StackPushed { .. })));
    let mut r = board.runner;
    assert!(r.state().stack.is_empty());
    assert!(!r.state().deferred_triggers.is_empty());
    assert_eq!(assert_blight(&r, creatures[1], 2), &[creatures[1]]);
    let result = r.act(GameAction::Concede { player_id: owner }).unwrap();
    let state = r.state();
    assert!(state.players[1].is_eliminated && state.players[2].is_eliminated);
    // CR 734.1: the payment made before both departures is refunded.
    assert!(board.lands.iter().all(|id| !state.objects[id].tapped));
    assert_eq!(state.players[0].mana_pool.total(), 0);
    assert!(state.pending_cast.is_none() && !holds_inverse(&r));
    (r, creatures, result)
}

#[test]
fn gift_publishes_the_first_departures_trigger_on_the_second_concession() {
    let (mut r, [tusk, bears], result) = successive_departures("Grizzly Bears");
    assert_departures(&result, &[bears]);
    assert!(!result.events.iter().any(|event| matches!(event,
        GameEvent::ZoneChanged { object_id, .. } if *object_id == tusk)));
    assert_one_beast(&mut r, tusk, &result);
}

#[test]
fn gift_orders_triggers_from_both_departures_together() {
    let (mut r, creatures, _) = successive_departures("Slogurk, the Overslime");
    order_departure_triggers(&mut r, P0, P0, creatures);
}

#[test]
fn gift_reversal_publishes_the_settled_departure_once() {
    let (mut board, _, [tusk]) = gift_with_borrowed(3, [(P1, "Thragtusk")], []);
    board.activate(CastPaymentMode::Auto);
    let result = board.concede();
    assert_departures(&result, &[tusk, board.aura]);
    assert_one_beast(&mut board.runner, tusk, &result);
}

// CR 734.1: the sacrifice for mana is undone, so the creature leaves the game
// from the battlefield, not from the graveyard, and triggers only for that.
#[test]
fn gift_reversal_publishes_the_departure_of_a_creature_sacrificed_for_mana() {
    let (mut board, [altar], [bears, tusk]) = gift_with_borrowed(
        3,
        [(P1, "Grizzly Bears"), (P1, "Thragtusk")],
        ["Ashnod's Altar"],
    );
    board.announce(CastPaymentMode::Manual);
    let r = &mut board.runner;
    tap_for_gift(r, board.lands[0]);
    r.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::SelectCards { cards: vec![tusk] })
        .unwrap();
    assert_eq!(r.state().objects[&tusk].zone, Zone::Graveyard);
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(assert_blight(r, bears, 2), &[bears]);
    let result = board.concede();
    let r = &mut board.runner;
    assert!(!r.state().objects[&board.lands[0]].tapped);
    assert_departures(&result, &[bears, tusk]);
    assert_one_beast(r, tusk, &result);
}

fn assert_replacement_order(r: &GameRunner, replacements: [ObjectId; 2]) {
    let WaitingFor::ReplacementChoice {
        player: P0,
        kind: ReplacementChoiceKind::Order,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected ordering for the blight counters, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    for id in replacements {
        assert!(candidates.iter().any(|candidate| candidate.source_id == id));
    }
}

// CR 704.5m + CR 734.1: a blight cost without mana isn't committed yet when
// its counters wait for the replacement order.
#[test]
fn dissident_reversal_during_replacement_ordering_settles_the_lost_aura() {
    let mut s = GameScenario::new_n_player(3, 687);
    s.at_phase(Phase::PreCombatMain);
    let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let aura = s.add_real_card(P0, "Control Magic", Zone::Battlefield, db());
    let dissident = s.add_real_card(P0, DISSIDENT, Zone::Battlefield, dissident_db());
    let replacements = ["Vorinclex, Monstrous Raider", "Winding Constrictor"]
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()));
    let mut r = s.build();
    attach_to(r.state_mut(), aura, bears);
    evaluate_layers(r.state_mut());
    r.act(activation(&r, dissident, 0).expect("offer surveil"))
        .unwrap();
    select_offered_creature(&mut r, bears);
    assert_replacement_order(&r, replacements);
    r.act(GameAction::Concede { player_id: P1 }).unwrap();
    let state = r.state();
    assert_eq!(state.objects[&aura].zone, Zone::Graveyard);
    assert!(!state.objects[&dissident].tapped);
    assert!(state.stack.is_empty() && state.pending_cast.is_none());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(activation(&r, dissident, 0).is_some());
}

// CR 601.2h + CR 734.1: the Angel can take the counter, but the departed
// source can't pay its {T}.
#[test]
fn slinger_reversal_when_the_source_leaves_owing_its_tap() {
    let vorinclex = "Vorinclex, Monstrous Raider";
    let constrictor = "Winding Constrictor";
    for (borrowed_names, extras) in [
        (vec!["Sting-Slinger"], vec![]),
        // The counters wait for A to order two replacements.
        (vec!["Sting-Slinger"], vec![vorinclex, constrictor]),
        // One replacement leaves too, so no order is left to choose.
        (vec!["Sting-Slinger", constrictor], vec![vorinclex]),
    ] {
        let mut s = GameScenario::new_n_player(3, 688);
        s.at_phase(Phase::PreCombatMain);
        let mut auras = vec![];
        let borrowed: Vec<_> = borrowed_names
            .iter()
            .map(|name| {
                let creature = s.add_real_card(P1, name, Zone::Battlefield, db());
                while auras.len() < borrowed_names.len() {
                    auras.push(s.add_real_card(P0, "Control Magic", Zone::Battlefield, db()));
                }
                creature
            })
            .collect();
        let lands = [0; 2].map(|_| s.add_real_card(P0, "Mountain", Zone::Battlefield, db()));
        let angel = s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
        for name in &extras {
            s.add_real_card(P0, name, Zone::Battlefield, db());
        }
        let mut r = s.build();
        for (&creature, &aura) in borrowed.iter().zip(&auras) {
            attach_to(r.state_mut(), aura, creature);
        }
        evaluate_layers(r.state_mut());
        // A has controlled the Sting-Slinger since before this turn.
        r.state_mut()
            .objects
            .get_mut(&borrowed[0])
            .unwrap()
            .summoning_sick = false;
        r.act(activation(&r, borrowed[0], 0).expect("offer the damage ability"))
            .unwrap();
        assert!(lands.iter().all(|id| r.state().objects[id].tapped));
        assert_blight(&r, angel, 1);
        assert!(!r.state().objects[&borrowed[0]].tapped);
        if borrowed_names.len() + extras.len() > 1 {
            select_offered_creature(&mut r, angel);
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ));
        }
        r.act(GameAction::Concede { player_id: P1 }).unwrap();
        let state = r.state();
        assert!(state.players[1].is_eliminated);
        assert_eq!(state.objects[&borrowed[0]].zone, Zone::Exile);
        assert!(lands.iter().all(|id| !state.objects[id].tapped));
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert!(state.objects[&angel].counters(Reader::Outside).is_empty());
        assert!(state.stack.is_empty() && state.pending_cast.is_none());
        assert!(state.pending_replacement.is_none() && !holds_inverse(&r));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
    }
}

// CR 701.21a + CR 734.1: the Angel can take the counter, but A can't sacrifice
// Spiral once it is back under C's control.
#[test]
fn spiral_reversal_when_its_control_goes_back_to_its_owner() {
    const P2: PlayerId = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 689);
    s.at_phase(Phase::PreCombatMain);
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 2],
    );
    let angel = s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    let spiral = s.add_real_card(P2, "Spiral into Solitude", Zone::Battlefield, db());
    let theirs = s.add_real_card(P1, "Steal Enchantment", Zone::Battlefield, db());
    let ours = s.add_real_card(P0, "Steal Enchantment", Zone::Hand, db());
    let lands = [0; 2].map(|_| s.add_real_card(P0, "Plains", Zone::Battlefield, db()));
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    assert_eq!(r.state().objects[&spiral].controller, P1);
    cast_offered(&mut r, ours);
    if matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(theirs)),
        })
        .unwrap();
    }
    finish(&mut r);
    assert_eq!(
        r.state().objects[&ours].attached_to,
        Some(AttachTarget::Object(theirs))
    );
    assert_eq!(r.state().objects[&spiral].controller, P0);
    r.act(activation(&r, spiral, 0).expect("offer Spiral"))
        .unwrap();
    assert_eq!(assert_blight(&r, angel, 1), &[angel]);
    assert!(lands.iter().all(|id| r.state().objects[id].tapped));
    r.act(GameAction::Concede { player_id: P1 }).unwrap();
    let state = r.state();
    assert!(state.players[1].is_eliminated);
    let aura = &state.objects[&spiral];
    assert_eq!((aura.zone, aura.controller), (Zone::Battlefield, P2));
    assert_eq!(aura.attached_to, Some(AttachTarget::Object(angel)));
    assert_eq!(state.objects[&ours].zone, Zone::Graveyard);
    assert!(state.objects[&angel].counters(Reader::Outside).is_empty());
    assert!(lands.iter().all(|id| !state.objects[id].tapped));
    assert!(state.stack.is_empty() && state.pending_cast.is_none());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

// CR 601.2g + CR 601.2h: a source tapped for mana can't also pay its {T}, so
// the payment is refused while the activation can still be cancelled.
#[test]
fn slinger_tapped_for_its_own_mana_cannot_reach_the_blight_choice() {
    let mut s = main_phase(&[]);
    let slinger = s.add_real_card(P0, "Sting-Slinger", Zone::Battlefield, db());
    let mountain = s.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    s.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    s.add_real_card(P0, "Cryptolith Rite", Zone::Battlefield, db());
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    assert!(activation(&r, slinger, 0).is_some());
    r.act(GameAction::ActivateAbility {
        source_id: slinger,
        ability_index: 0,
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
    tap_for_gift(&mut r, mountain);
    let rite = activatable_mana_actions_for_player(r.state(), P0)
        .into_iter()
        .find(
            |a| matches!(a, GameAction::ActivateAbility { source_id, .. } if *source_id == slinger),
        )
        .expect("offer the granted mana ability");
    r.act(rite).unwrap();
    if matches!(r.state().waiting_for, WaitingFor::ChooseManaColor { .. }) {
        r.act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .unwrap();
    }
    assert!(r.state().objects[&slinger].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    assert!(r.act(GameAction::PassPriority).is_err());
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    r.act(GameAction::CancelCast).unwrap();
    assert!(r.state().pending_cast.is_none());
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn assert_departures(result: &ActionResult, objects: &[ObjectId]) {
    for &id in objects {
        let departures = result.events.iter().filter(|event| {
            matches!(event, GameEvent::ZoneChanged {
                object_id, from: Some(Zone::Battlefield), ..
            } if *object_id == id)
        });
        assert_eq!(departures.count(), 1, "departure of {id:?}");
    }
}

fn assert_one_beast(r: &mut GameRunner, tusk: ObjectId, result: &ActionResult) {
    assert_eq!(r.state().stack.len(), 1);
    let trigger = &r.state().stack[0];
    assert_eq!(trigger.source_id, tusk);
    assert_eq!(
        result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::StackPushed { object_id } => Some(*object_id),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [trigger.id]
    );
    finish(r);
    assert_eq!(
        r.state()
            .battlefield
            .iter()
            .filter(|id| {
                let object = &r.state().objects[*id];
                object.is_token && object.controller == P0 && object.name == "Beast"
            })
            .count(),
        1
    );
}

#[test]
fn gift_refreshes_the_surviving_blight_choice_after_concession() {
    let (mut board, [angel]) = gift_board(["Serra Angel"]);
    board.activate(CastPaymentMode::Auto);
    assert_eq!(assert_blight(&board.runner, angel, 2).len(), 2);
    board.concede();
    let r = &mut board.runner;
    assert!(holds_inverse(r));
    pay_only_blight_choice(r, angel, 2);
    assert_eq!(
        r.state().objects[&angel]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&2)
    );
    finish(r);
    assert!(r.state().players[0].hand.contains(&board.gift));
}

#[test]
fn gift_reverses_manual_payment_back_to_before_the_first_tap() {
    let (mut board, _) = gift_board([]);
    board.activate(CastPaymentMode::Manual);
    board.concede_and_check_payment(false);
}

#[test]
fn gift_reverses_when_the_chosen_recipient_leaves_during_replacement_ordering() {
    let (mut board, replacements) =
        gift_board(["Vorinclex, Monstrous Raider", "Winding Constrictor"]);
    board.activate(CastPaymentMode::Auto);
    let r = &mut board.runner;
    select_offered_creature(r, board.borrowed);
    assert_replacement_order(r, replacements);
    assert!(holds_inverse(r));
    board.concede_and_check_payment(false);
    assert!(activation(&board.runner, board.gift, 0).is_some());
}

fn stolen_dreadmaw(s: &mut GameScenario) -> ObjectId {
    let dreadmaw = s.add_real_card(PlayerId(2), "Colossal Dreadmaw", Zone::Battlefield, db());
    s.add_real_card(P1, "Control Magic", Zone::Battlefield, db());
    s.add_real_card(P0, "Steal Enchantment", Zone::Battlefield, db());
    dreadmaw
}

fn blight_replacements(s: &mut GameScenario) -> [ObjectId; 2] {
    ["Vorinclex, Monstrous Raider", "Winding Constrictor"]
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()))
}

fn abandon_parked_blight(
    r: &mut GameRunner,
    recipient: ObjectId,
    replacements: [ObjectId; 2],
    final_controller: PlayerId,
) {
    concede_during_blight(r, recipient, replacements, final_controller);
    assert!(r.state().stack.is_empty());
}

fn concede_during_blight(
    r: &mut GameRunner,
    recipient: ObjectId,
    replacements: [ObjectId; 2],
    final_controller: PlayerId,
) {
    assert_eq!(r.state().objects[&recipient].controller, P0);
    select_offered_creature(r, recipient);
    assert_replacement_order(r, replacements);
    r.act(GameAction::Concede { player_id: P1 }).unwrap();
    let state = r.state();
    assert!(state.players[1].is_eliminated);
    let object = &state.objects[&recipient];
    assert_eq!(
        (object.zone, object.controller),
        (Zone::Battlefield, final_controller)
    );
    assert!(object.counters(Reader::Outside).is_empty());
    assert!(state.pending_replacement.is_none() && state.pending_cast.is_none());
    assert!(!state.replacement_may_cost_paused);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn gift_reverses_when_the_chosen_creature_can_no_longer_take_the_counters() {
    use engine::types::card_type::CoreType;

    // It goes back to its owner, stops being a creature, or can't have counters again.
    for (controller, creature) in [(PlayerId(2), true), (P0, false), (P0, true)] {
        let mut s = GameScenario::new_n_player(3, 684);
        s.at_phase(Phase::PreCombatMain);
        let recipient = if controller != P0 {
            stolen_dreadmaw(&mut s)
        } else if creature {
            let keepers = s.add_real_card(P0, "Melira's Keepers", Zone::Battlefield, db());
            s.add_real_card(P1, "Darksteel Mutation", Zone::Battlefield, db());
            keepers
        } else {
            s.add_real_card(P1, "March of the Machines", Zone::Battlefield, db());
            s.add_real_card(P0, "Sol Ring", Zone::Battlefield, db())
        };
        let replacements = blight_replacements(&mut s);
        let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, db());
        let lands =
            ["Plains", "Swamp"].map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()));
        let mut r = s.build();
        evaluate_layers(r.state_mut());
        assert!(activation(&r, gift, 0).is_some());
        r.act(GameAction::ActivateAbility {
            source_id: gift,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap();
        for land in lands {
            tap_for_gift(&mut r, land);
        }
        r.act(GameAction::PassPriority).unwrap();
        assert_blight(&r, recipient, 2);
        assert!(lands.iter().all(|id| r.state().objects[id].tapped));
        abandon_parked_blight(&mut r, recipient, replacements, controller);
        let state = r.state();
        assert_eq!(
            state.objects[&recipient]
                .card_types
                .core_types
                .contains(&CoreType::Creature),
            creature
        );
        assert!(lands.iter().all(|id| !state.objects[id].tapped));
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert!(!holds_inverse(&r));
        assert_eq!(state.objects[&gift].zone, Zone::Graveyard);
        assert!(activation(&r, gift, 0).is_some());
    }
}

#[test]
fn hatchet_bully_refunds_manual_payment_when_its_counter_recipient_changes_controller() {
    let mut s = GameScenario::new_n_player(3, 684);
    s.at_phase(Phase::PreCombatMain);
    let recipient = stolen_dreadmaw(&mut s);
    let replacements = blight_replacements(&mut s);
    let bully = s.add_real_card(P0, "Hatchet Bully", Zone::Battlefield, db());
    let lands = [(); 3].map(|_| s.add_real_card(P0, "Mountain", Zone::Battlefield, db()));
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    r.act(GameAction::ActivateAbility {
        source_id: bully,
        ability_index: 0,
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(PlayerId(2))),
    })
    .unwrap();
    for land in lands {
        tap_for_gift(&mut r, land);
    }
    r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::PayCost { player: P0, choices, .. } if choices.contains(&recipient)
    ));
    assert!(lands.iter().all(|id| r.state().objects[id].tapped));
    abandon_parked_blight(&mut r, recipient, replacements, PlayerId(2));
    assert!(lands.iter().all(|id| !r.state().objects[id].tapped));
    assert!(!r.state().objects[&bully].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}

#[test]
fn soul_immolation_is_cancelled_when_the_chosen_creature_changes_controller() {
    let mut s = GameScenario::new_n_player(3, 684);
    s.at_phase(Phase::PreCombatMain);
    let recipient = stolen_dreadmaw(&mut s);
    let replacements = blight_replacements(&mut s);
    let spell = s.add_real_card(P0, "Soul Immolation", Zone::Hand, db());
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 5],
    );
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    let before = r.state().players[0].mana_pool.clone();
    cast_offered(&mut r, spell);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    r.act(GameAction::ChooseX { value: 2 }).unwrap();
    assert_blight(&r, recipient, 2);
    abandon_parked_blight(&mut r, recipient, replacements, PlayerId(2));
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert_eq!(r.state().players[0].mana_pool, before);
}

// The engine asks for the blight before it opens the mana window or makes the
// casualty sacrifice, so the spell goes back with nothing else paid (CR 734.1).
#[test]
fn a_spell_pays_nothing_else_before_an_abandoned_blight() {
    for (name, casualty) in [("Soul Immolation", false), ("Requiting Hex", true)] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        let recipient = stolen_dreadmaw(&mut s);
        let replacements = blight_replacements(&mut s);
        let spell = s.add_real_card(P0, name, Zone::Hand, db());
        let [altar, colossus, a, b, c] = [
            "Ashnod's Altar",
            "Darksteel Colossus",
            "Swamp",
            "Mountain",
            "Mountain",
        ]
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()));
        if casualty {
            s.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db());
        }
        let mut r = s.build();
        evaluate_layers(r.state_mut());
        r.act(GameAction::CastSpell {
            object_id: spell,
            card_id: r.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap();
        let mut chosen_for_casualty = false;
        loop {
            let action = match &r.state().waiting_for {
                WaitingFor::BlightChoice { .. } => break,
                WaitingFor::OptionalCostChoice { player: P0, .. } => {
                    GameAction::DecideOptionalCost { index: 0 }
                }
                WaitingFor::PayCost { player: P0, .. } => {
                    assert!(!chosen_for_casualty);
                    chosen_for_casualty = true;
                    GameAction::SelectCards {
                        cards: vec![colossus],
                    }
                }
                WaitingFor::ChooseXValue { player: P0, .. } => GameAction::ChooseX { value: 2 },
                other => panic!("unexpected casting prompt: {other:?}"),
            };
            r.act(action).unwrap();
        }
        assert_eq!(chosen_for_casualty, casualty);
        assert_blight(&r, recipient, if casualty { 1 } else { 2 });
        let activate = GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        assert!(r.act(activate).is_err());
        abandon_parked_blight(&mut r, recipient, replacements, PlayerId(2));
        let state = r.state();
        assert!(state.players[0].hand.contains(&spell));
        assert_eq!(state.objects[&colossus].zone, Zone::Battlefield);
        assert!([a, b, c].iter().all(|id| !state.objects[id].tapped));
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert_colossus_shuffles(&r, &[]);
    }
}

// CR 702.21a + CR 118.12a + CR 118.12: the choice to pay stands.
#[test]
fn auntie_ward_keeps_the_payment_election_when_the_chosen_creature_changes_controller() {
    let mut s = GameScenario::new_n_player(3, 684);
    s.at_phase(Phase::PreCombatMain);
    let recipient = stolen_dreadmaw(&mut s);
    let replacements = blight_replacements(&mut s);
    let auntie = s.add_real_card(
        PlayerId(2),
        "Auntie Ool, Cursewretch",
        Zone::Battlefield,
        db(),
    );
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    r.cast(bolt).target_object(auntie).commit();
    assert_eq!(r.state().stack.back().unwrap().source_id, auntie);
    for _ in 0..3 {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::UnlessPayment { player: P0, .. }
    ));
    r.act(GameAction::PayUnlessCost { pay: true }).unwrap();
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::UnlessBlightChoice { player: P0, counters: 2, creatures, .. }
            if creatures.contains(&recipient)
    ));
    concede_during_blight(&mut r, recipient, replacements, PlayerId(2));
    assert!(r.state().pending_cost_move_resume.is_none());
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, bolt);
    finish(&mut r);
    assert_eq!(r.state().objects[&auntie].damage_marked(Reader::Outside), 3);
    assert_eq!(r.state().objects[&bolt].zone, Zone::Graveyard);
}

#[test]
fn gift_pays_the_parked_blight_after_an_unrelated_departure() {
    let (mut board, replacements, _) = gift_with_borrowed(
        3,
        [(P1, "Colossal Dreadmaw")],
        ["Vorinclex, Monstrous Raider", "Winding Constrictor"],
    );
    board.activate(CastPaymentMode::Auto);
    let r = &mut board.runner;
    select_offered_creature(r, board.borrowed);
    assert_replacement_order(r, replacements);
    r.act(GameAction::Concede {
        player_id: PlayerId(2),
    })
    .unwrap();
    assert!(r.state().players[2].is_eliminated);
    assert_replacement_order(r, replacements);
    let WaitingFor::ReplacementChoice { candidates, .. } = &r.state().waiting_for else {
        unreachable!()
    };
    let index = candidates
        .iter()
        .position(|entry| entry.source_id == replacements[0])
        .unwrap();
    r.act(GameAction::ChooseReplacement { index }).unwrap();
    assert_eq!(
        r.state().objects[&board.borrowed]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&5)
    );
    finish(r);
    assert!(r.state().players[0].hand.contains(&board.gift));
}

#[test]
fn gift_drops_the_inverse_as_soon_as_the_ability_is_on_the_stack() {
    let (mut board, _) = gift_board([]);
    board.activate(CastPaymentMode::Auto);
    pay_only_blight_choice(&mut board.runner, board.borrowed, 2);
    assert!(!holds_inverse(&board.runner));
    finish(&mut board.runner);
    assert!(board.runner.state().players[0].hand.contains(&board.gift));
}

fn restored_gift(edit: impl FnOnce(&mut serde_json::Value)) -> GiftBoard {
    let (mut board, _) = gift_board([]);
    board.activate(CastPaymentMode::Auto);
    reload(&mut board.runner, edit);
    assert_eq!(
        assert_blight(&board.runner, board.borrowed, 2),
        &[board.borrowed]
    );
    board
}

fn reload(runner: &mut GameRunner, edit: impl FnOnce(&mut serde_json::Value)) {
    let mut save =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    edit(&mut save["state"]);
    let decoded: PersistedGameState =
        serde_json::from_slice(&serde_json::to_vec(&save).unwrap()).unwrap();
    let restored = decoded
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db(state, db());
            Ok(())
        })
        .unwrap();
    *runner = GameRunner::from_state(restored);
}

fn remove_inverse(state: &mut serde_json::Value) {
    assert!(state
        .as_object_mut()
        .unwrap()
        .remove("activation_reversal")
        .is_some());
}

fn elect_unpayable_total(r: &mut GameRunner) -> ActionResult {
    let WaitingFor::OrderCostReductions {
        player: P0,
        outcomes,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected reduction order");
    };
    let order = outcomes
        .iter()
        .find(|o| o.locked_cost.mana_value() == 1)
        .unwrap()
        .order
        .clone();
    let result = r
        .act(GameAction::OrderCostReductions {
            order,
            hybrid_announcement: vec![],
        })
        .unwrap();
    assert_eq!(result.disposition, ActionDisposition::Reversed);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(result.waiting_for, r.state().waiting_for);
    assert!(r.state().pending_cast.is_none());
    assert!(!holds_inverse(r));
    assert!(r.state().deferred_triggers.is_empty());
    result
}

// CR 704.5m + CR 734.2: the concession during the activation still costs the
// Aura its creature after the activation is reversed.
#[test]
fn unpayable_election_after_a_concession_settles_the_lost_aura() {
    let mut s = GameScenario::new_n_player(3, 688);
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let rancor = s.add_real_card(P0, "Rancor", Zone::Battlefield, db());
    for name in ["Professor Hojo", "Training Grounds"] {
        s.add_real_card(P0, name, Zone::Battlefield, db());
    }
    let emiel = s.add_real_card(P0, "Emiel the Blessed", Zone::Battlefield, db());
    let target = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let mut r = s.build();
    attach_to(r.state_mut(), rancor, host);
    evaluate_layers(r.state_mut());
    r.act(GameAction::ActivateAbility {
        source_id: emiel,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(target)],
    })
    .unwrap();
    r.act(GameAction::Concede { player_id: P1 }).unwrap();
    elect_unpayable_total(&mut r);
    assert_eq!(r.state().objects[&rancor].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1);
    finish(&mut r);
    assert!(r.state().players[0].hand.contains(&rancor));
}

// CR 601.2f + CR 601.2h: reduction order makes Emiel cost zero or one.
// Restoring before targeting can undo the target. Restoring at the election
// retains it, including Hojo's trigger.
#[test]
fn unpayable_election_retires_an_activation_loaded_without_its_proposal() {
    for load_before_target in [true, false] {
        let mut s = main_phase(&[]);
        let hojo = s.add_real_card(P0, "Professor Hojo", Zone::Battlefield, db());
        s.add_real_card(P0, "Training Grounds", Zone::Battlefield, db());
        let draw = s.add_real_card(P0, "Island", Zone::Library, db());
        let emiel = s.add_real_card(P0, "Emiel the Blessed", Zone::Battlefield, db());
        let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let mut r = s.build();
        r.act(GameAction::ActivateAbility {
            source_id: emiel,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ));
        if load_before_target {
            reload(&mut r, remove_inverse);
        }
        r.act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bears)],
        })
        .unwrap();
        if !load_before_target {
            reload(&mut r, remove_inverse);
        }
        assert_eq!(holds_inverse(&r), load_before_target);
        let result = elect_unpayable_total(&mut r);
        if load_before_target {
            assert!(result.events.is_empty());
            assert!(r.state().stack.is_empty());
            assert!(r.state().library_of(P0).contains(&draw));
        } else {
            assert_eq!(r.state().stack.len(), 1);
            let trigger = &r.state().stack[0];
            assert_eq!(trigger.source_id, hojo);
            let pushes = result.events.iter().filter(|event| {
                matches!(event, GameEvent::StackPushed { object_id } if *object_id == trigger.id)
            });
            assert_eq!(pushes.count(), 1);
            finish(&mut r);
            assert_eq!(r.state().players[0].hand.len(), 1);
            assert!(r.state().players[0].hand.contains(&draw));
        }
    }
}

fn published_mana_undos(r: &GameRunner) -> Vec<ObjectId> {
    let state = r.state();
    let filtered = engine::game::visibility::filter_state_for_viewer(state, P0);
    engine::game::derived_views::derive_filtered_views(state, &filtered, Some(P0))
        .undoable_mana_taps
}

#[test]
fn gift_loaded_without_an_inverse_keeps_unspent_mana_undo_across_concession() {
    let (mut board, _) = gift_board([]);
    board.announce(CastPaymentMode::Manual);
    let plains = board.lands[0];
    tap_for_gift(&mut board.runner, plains);
    reload(&mut board.runner, remove_inverse);
    assert!(!holds_inverse(&board.runner));
    board.concede();
    let r = &mut board.runner;
    assert_eq!(published_mana_undos(r), [plains]);
    r.act(GameAction::UntapLandForMana { object_id: plains })
        .unwrap();
    assert!(!r.state().objects[&plains].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert!(r.state().players[1].is_eliminated);
}

#[test]
fn gift_loaded_without_an_inverse_refunds_mana_paid_after_loading() {
    let (mut board, _) = gift_board([]);
    board.announce(CastPaymentMode::Manual);
    let r = &mut board.runner;
    for land in board.lands {
        tap_for_gift(r, land);
    }
    reload(&mut board.runner, remove_inverse);
    let r = &mut board.runner;
    assert!(!holds_inverse(r));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    assert_eq!(published_mana_undos(r), board.lands);
    r.act(GameAction::PassPriority).unwrap();
    assert_blight(r, board.borrowed, 2);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    board.concede();
    board.assert_retired();
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 2);
    assert!(board
        .lands
        .iter()
        .all(|id| board.runner.state().objects[id].tapped));
    assert_eq!(published_mana_undos(&board.runner), board.lands);
    for object_id in board.lands {
        board
            .runner
            .act(GameAction::UntapLandForMana { object_id })
            .unwrap();
        assert!(!board.runner.state().objects[&object_id].tapped);
    }
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 0);
    assert!(board.runner.state().players[1].is_eliminated);
}

#[test]
fn gift_loaded_at_blight_refunds_prior_payment_only_with_the_saved_inverse() {
    let mut current = restored_gift(|_| {});
    assert!(holds_inverse(&current.runner));
    current.concede_and_check_payment(false);

    let mut legacy = restored_gift(remove_inverse);
    assert!(!holds_inverse(&legacy.runner));
    legacy.concede_and_check_payment(true);
}

#[test]
fn gift_abandons_payment_when_the_saved_inverse_cannot_be_applied() {
    let mut board = restored_gift(|state| {
        state["activation_reversal"]["undo"] =
            serde_json::json!([{ "Value": { "path": [], "before": null } }]);
    });
    assert!(holds_inverse(&board.runner));
    board.concede_and_check_payment(true);
}

// CR 605.1a: the Colossus replacement does not disqualify the Altar's mana ability.
fn activate_altar(r: &mut GameRunner, altar: ObjectId, colossus: ObjectId) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    r.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::PayCost { player: P0, choices, .. } if choices.contains(&colossus))
    );
}

fn assert_private_mana_replay(r: &GameRunner, actions: usize) {
    use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};

    let state = r.state();
    let saved = serde_json::to_value(state).unwrap();
    assert_eq!(
        saved["activation_reversal"]["mana"]["actions"]
            .as_array()
            .unwrap()
            .len(),
        actions
    );
    for viewer in [Some(P0), Some(P1), Some(PlayerId(2)), None] {
        let view = match viewer {
            Some(player) => filter_state_for_viewer(state, player),
            None => filter_state_for_unseated_viewer(state),
        };
        assert!(serde_json::to_value(view)
            .unwrap()
            .get("activation_reversal")
            .is_none());
    }
}

// CR 734.1: the live inverse cannot cross the shuffle while the Altar awaits a color.
#[test]
fn gift_keeps_the_shuffle_while_the_altar_waits_for_a_color_across_restore() {
    let (mut board, [altar, colossus]) = gift_board(["Phyrexian Altar", "Darksteel Colossus"]);
    board.announce(CastPaymentMode::Manual);
    let r = &mut board.runner;
    tap_for_gift(r, board.lands[0]);
    activate_altar(r, altar, colossus);
    assert_private_mana_replay(r, 1);
    r.act(GameAction::SelectCards {
        cards: vec![colossus],
    })
    .unwrap();
    assert_colossus_shuffles(r, &[colossus]);
    assert_private_mana_replay(r, 2);
    let saved = serde_json::to_value(r.state()).unwrap();
    assert!(saved["activation_reversal"]["undo"]
        .as_array()
        .unwrap()
        .is_empty());
    reload(r, |_| {});
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    r.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(ManaType::Red),
        count: 1,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let pool = &r.state().players[0].mana_pool;
    assert_eq!(pool.count_color(ManaType::White), 1);
    assert_eq!(pool.count_color(ManaType::Red), 1);
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(assert_blight(r, board.borrowed, 2), &[board.borrowed]);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    board.concede();
    board.assert_retired();
    let state = board.runner.state();
    assert!(!state.objects[&board.lands[0]].tapped);
    assert_eq!(state.players[0].mana_pool.total(), 1);
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
    assert_colossus_shuffles(&board.runner, &[colossus]);
}

fn sacrifice_colossus(r: &mut GameRunner, altar: ObjectId, colossus: ObjectId) {
    activate_altar(r, altar, colossus);
    r.act(GameAction::SelectCards {
        cards: vec![colossus],
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert!(r.state().library_of(P0).contains(&colossus));
}

fn assert_colossus_shuffles(r: &GameRunner, cards: &[ObjectId]) {
    let state = r.state();
    assert!(cards.iter().all(|id| state.library_of(P0).contains(id)));
    let shuffles = state.resolved_rules_journal.entries().iter().filter(|entry| {
        matches!(&entry.command, Some(ResolvedRulesCommand::LibraryShuffle(command)) if command.player == P0)
    });
    assert_eq!(shuffles.count(), cards.len());
}

// CR 734.1: the Plains paid only for Gift, so it untaps during reversal.
#[test]
fn gift_reverses_the_plains_but_keeps_the_sacrifice_shuffle_and_altar_mana() {
    let (mut board, [altar, colossus]) = gift_board(["Ashnod's Altar", "Darksteel Colossus"]);
    board.announce(CastPaymentMode::Manual);
    let r = &mut board.runner;
    tap_for_gift(r, board.lands[0]);
    assert!(holds_inverse(r));
    sacrifice_colossus(r, altar, colossus);
    assert_eq!(published_mana_undos(r), [board.lands[0]]);
    let before_payment = r.state().players[0].mana_pool.clone();
    assert_eq!(before_payment.count_color(ManaType::White), 1);
    assert_eq!(before_payment.count_color(ManaType::Colorless), 2);
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(assert_blight(r, board.borrowed, 2), &[board.borrowed]);
    assert_eq!(r.state().players[0].mana_pool.total(), 1);
    board.concede();
    board.assert_retired();
    let state = board.runner.state();
    let plains = board.lands[0];
    assert!(!state.objects[&plains].tapped);
    assert!(!state.objects[&board.lands[1]].tapped);
    let mut expected = before_payment;
    assert_eq!(expected.remove_from_source(plains), 1);
    assert!(published_mana_undos(&board.runner).is_empty());
    assert!(board
        .runner
        .act(GameAction::UntapLandForMana { object_id: altar })
        .is_err());
    let state = board.runner.state();
    assert!(!state.objects[&plains].tapped);
    assert_eq!(state.players[0].mana_pool, expected);
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::White), 0);
    assert_eq!(
        state.players[0].mana_pool.count_color(ManaType::Colorless),
        2
    );
    assert!(state.players[1].is_eliminated);
    assert_colossus_shuffles(&board.runner, &[colossus]);
}

// CR 603.3b: the sacrifice's trigger waits for the departure's, and the active
// player's goes on the stack first.
#[test]
fn gift_orders_a_sacrifice_trigger_with_the_departure_after_a_shuffle() {
    let (mut board, [altar, colossus, mazirek], [tusk]) = gift_with_borrowed(
        3,
        [(P1, "Thragtusk")],
        [
            "Ashnod's Altar",
            "Darksteel Colossus",
            "Mazirek, Kraul Death Priest",
        ],
    );
    let object = board.runner.state_mut().objects.get_mut(&mazirek).unwrap();
    object.owner = PlayerId(2);
    object.controller = PlayerId(2);
    object.base_controller = Some(PlayerId(2));
    evaluate_layers(board.runner.state_mut());
    board.announce(CastPaymentMode::Manual);
    let r = &mut board.runner;
    tap_for_gift(r, board.lands[0]);
    sacrifice_colossus(r, altar, colossus);
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(assert_blight(r, tusk, 2), &[tusk]);
    assert!(r.state().stack.is_empty());
    board.concede();
    let r = &board.runner;
    let sources: Vec<_> = r.state().stack.iter().map(|e| e.source_id).collect();
    assert_eq!(sources, [tusk, mazirek]);
    let pool = &r.state().players[0].mana_pool;
    assert_eq!(pool.count_color(ManaType::Colorless), 2);
    assert_colossus_shuffles(r, &[colossus]);
}

fn activate_gift_with_petal(r: &mut GameRunner, gift: ObjectId, petal: ObjectId, color: ManaType) {
    r.act(GameAction::ActivateAbility {
        source_id: gift,
        ability_index: 0,
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    use_petal(r, petal, color);
}

fn use_petal(r: &mut GameRunner, petal: ObjectId, color: ManaType) {
    r.act(GameAction::ActivateAbility {
        source_id: petal,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    r.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(color),
        count: 1,
    })
    .unwrap();
    assert_eq!(r.state().objects[&petal].zone, Zone::Graveyard);
    assert_eq!(r.state().players[0].mana_pool.count_color(color), 1);
}

// CR 734.1: Petal paid for Gift alone. The Altar and shuffle stand.
#[test]
fn gift_restores_petal_across_a_shuffle_and_a_departure_or_control_change() {
    for control_change in [false, true] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        let (recipient, replacements) = if control_change {
            (stolen_dreadmaw(&mut s), Some(blight_replacements(&mut s)))
        } else {
            let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
            s.add_real_card(P0, "Control Magic", Zone::Battlefield, db());
            (bears, None)
        };
        let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, db());
        let [petal, altar, colossus, swamp] = [
            "Lotus Petal",
            "Ashnod's Altar",
            "Darksteel Colossus",
            "Swamp",
        ]
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()));
        s.add_real_card(P0, "Island", Zone::Library, db());
        let mut runner = s.build();
        evaluate_layers(runner.state_mut());
        activate_gift_with_petal(&mut runner, gift, petal, ManaType::White);
        if !control_change {
            for _ in 0..16 {
                tap_for_gift(&mut runner, swamp);
                runner
                    .act(GameAction::UntapLandForMana { object_id: swamp })
                    .unwrap();
            }
            let saved = serde_json::to_value(runner.state()).unwrap();
            let finished = &saved["activation_reversal"]["mana"]["finished"];
            assert_eq!(finished.as_array().unwrap().len(), 1);
        }
        sacrifice_colossus(&mut runner, altar, colossus);
        for restore in [false, true] {
            let mut r = GameRunner::from_state(runner.state().clone());
            if restore {
                reload(&mut r, |_| {});
            }
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            let pool = &r.state().players[0].mana_pool;
            assert_eq!(pool.count_color(ManaType::White), 1);
            assert_eq!(pool.count_color(ManaType::Colorless), 2);
            r.act(GameAction::PassPriority).unwrap();
            if restore {
                reload(&mut r, |_| {});
            }
            assert_blight(&r, recipient, 2);
            let pool = &r.state().players[0].mana_pool;
            assert_eq!(pool.total(), 1);
            assert_eq!(pool.count_color(ManaType::Colorless), 1);
            if let Some(order) = replacements {
                abandon_parked_blight(&mut r, recipient, order, PlayerId(2));
            } else {
                assert_eq!(assert_blight(&r, recipient, 2), &[recipient]);
                r.act(GameAction::Concede { player_id: P1 }).unwrap();
                assert_eq!(r.state().objects[&recipient].zone, Zone::Exile);
            }
            let state = r.state();
            assert!(state.players[1].is_eliminated);
            assert!(matches!(
                state.waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            assert!(state.stack.is_empty() && state.pending_cast.is_none());
            assert!(!holds_inverse(&r));
            assert_eq!(state.objects[&gift].zone, Zone::Graveyard);
            assert_eq!(state.objects[&petal].zone, Zone::Battlefield);
            assert!(!state.objects[&petal].tapped && !state.objects[&swamp].tapped);
            assert_eq!(state.players[0].mana_pool.total(), 2);
            assert_eq!(
                state.players[0].mana_pool.count_color(ManaType::Colorless),
                2
            );
            assert_colossus_shuffles(&r, &[colossus]);
        }
    }
}

#[test]
fn gift_restores_petal_after_an_unrelated_concession_during_the_altar() {
    for color_prompt in [false, true] {
        let name = if color_prompt {
            "Phyrexian Altar"
        } else {
            "Ashnod's Altar"
        };
        let (mut board, [petal, altar, colossus], _) = gift_with_borrowed(
            4,
            [(P1, "Grizzly Bears")],
            ["Lotus Petal", name, "Darksteel Colossus"],
        );
        let r = &mut board.runner;
        activate_gift_with_petal(r, board.gift, petal, ManaType::White);
        activate_altar(r, altar, colossus);
        let sacrifice = GameAction::SelectCards {
            cards: vec![colossus],
        };
        let depart = GameAction::Concede {
            player_id: PlayerId(3),
        };
        let (color, count) = if color_prompt {
            r.act(sacrifice).unwrap();
            assert_colossus_shuffles(r, &[colossus]);
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ChooseManaColor { player: P0, .. }
            ));
            r.act(depart).unwrap();
            r.act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })
            .unwrap();
            (ManaType::Red, 1)
        } else {
            r.act(depart).unwrap();
            r.act(sacrifice).unwrap();
            (ManaType::Colorless, 2)
        };
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        r.act(GameAction::PassPriority).unwrap();
        assert_eq!(assert_blight(r, board.borrowed, 2), &[board.borrowed]);
        board.concede();
        board.assert_retired();
        let state = board.runner.state();
        assert!(state.players[3].is_eliminated);
        assert_eq!(state.objects[&petal].zone, Zone::Battlefield);
        assert!(!state.objects[&petal].tapped);
        let pool = &state.players[0].mana_pool;
        assert_eq!(pool.total(), count);
        assert!(pool
            .units()
            .all(|u| u.color == color && u.source_id == altar));
        assert_colossus_shuffles(&board.runner, &[colossus]);
    }
}

#[test]
fn gift_restores_only_the_petal_when_swamp_paid_for_the_shuffle() {
    for (restore, undo, depart) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
    ] {
        let (mut board, [petal, altar, colossus], _) = gift_with_borrowed(
            if depart { 4 } else { 3 },
            [(P1, "Grizzly Bears")],
            ["Lotus Petal", "Transmogrant Altar", "Darksteel Colossus"],
        );
        let [plains, swamp] = board.lands;
        let r = &mut board.runner;
        activate_gift_with_petal(r, board.gift, petal, ManaType::White);
        if undo {
            tap_for_gift(r, swamp);
            r.act(GameAction::UntapLandForMana { object_id: swamp })
                .unwrap();
            assert!(!r.state().objects[&swamp].tapped);
        }
        tap_for_gift(r, swamp);
        if depart {
            r.act(GameAction::Concede {
                player_id: PlayerId(3),
            })
            .unwrap();
        }
        if restore {
            reload(r, |_| {});
        }
        sacrifice_colossus(r, altar, colossus);
        assert_eq!(r.state().players[0].mana_pool.total(), 4);
        if restore {
            reload(r, |_| {});
        }
        r.act(GameAction::PassPriority).unwrap();
        assert_eq!(assert_blight(r, board.borrowed, 2), &[board.borrowed]);
        let pool = &r.state().players[0].mana_pool;
        assert_eq!(pool.total(), 2);
        assert_eq!(pool.count_color(ManaType::Colorless), 2);
        board.concede();
        board.assert_retired();
        let r = &mut board.runner;
        assert_colossus_shuffles(r, &[colossus]);
        let state = r.state();
        if depart {
            assert!(state.players[3].is_eliminated);
        }
        assert_eq!(state.objects[&petal].zone, Zone::Battlefield);
        assert!(!state.objects[&petal].tapped);
        assert!(state.objects[&swamp].tapped && state.objects[&altar].tapped);
        let swamp_taps = state.resolved_rules_journal.entries().iter().filter(|entry| {
            matches!(&entry.command, Some(ResolvedRulesCommand::ManaInsert(insert)) if insert.unit.source_id == swamp)
        });
        assert_eq!(swamp_taps.count(), 1);
        let pool = &state.players[0].mana_pool;
        assert_eq!(pool.total(), 3);
        assert!(pool
            .units()
            .all(|u| u.source_id == altar && u.color == ManaType::Colorless));

        // Exercise the restored journal and pool allocators on the next tap.
        let tap = activatable_mana_actions_for_player(r.state(), P0)
            .into_iter()
            .find(|action| action.source_object() == Some(plains))
            .unwrap();
        r.act(tap).unwrap();
        reload(r, |_| {});
        let state = r.state();
        let pips = state.players[0]
            .mana_pool
            .units()
            .map(|u| u.pip_id.0)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(pips.len(), 4);
        assert!(pips.iter().all(|id| *id < state.next_pip_id));
    }
}

#[test]
fn gift_reconsiders_earlier_petal_at_the_second_shuffle() {
    for needed in [false, true] {
        let (mut board, [first, second, altar, other, a, b]) = gift_board([
            "Lotus Petal",
            "Lotus Petal",
            "Ashnod's Altar",
            "Transmogrant Altar",
            "Darksteel Colossus",
            "Darksteel Colossus",
        ]);
        let r = &mut board.runner;
        activate_gift_with_petal(r, board.gift, first, ManaType::Black);
        sacrifice_colossus(r, altar, a);
        reload(r, |_| {});
        use_petal(r, second, ManaType::White);
        sacrifice_colossus(r, if needed { other } else { altar }, b);
        r.act(GameAction::PassPriority).unwrap();
        assert_eq!(assert_blight(r, board.borrowed, 2), &[board.borrowed]);
        board.concede();
        board.assert_retired();
        let state = board.runner.state();
        assert_eq!(
            state.objects[&first].zone,
            if needed {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(state.objects[&second].zone, Zone::Battlefield);
        assert!(!state.objects[&second].tapped);
        assert!(needed || !state.objects[&first].tapped);
        assert_colossus_shuffles(&board.runner, &[a, b]);
        let pool = &state.players[0].mana_pool;
        assert_eq!(pool.total(), if needed { 5 } else { 4 });
        assert_eq!(pool.count_color(ManaType::Colorless), pool.total());
    }
}

// CR 734.1: the unreversed Altar spent Petal's black mana.
#[test]
fn gift_cannot_restore_petal_when_it_paid_for_the_altar_that_shuffled() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    s.add_real_card(P0, "Control Magic", Zone::Battlefield, db());
    let gift = s.add_real_card(P0, "Evershrike's Gift", Zone::Graveyard, db());
    let [petal, altar, colossus, plains] = [
        "Lotus Petal",
        "Transmogrant Altar",
        "Darksteel Colossus",
        "Plains",
    ]
    .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db()));
    s.add_real_card(P0, "Island", Zone::Library, db());
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    activate_gift_with_petal(&mut r, gift, petal, ManaType::Black);
    sacrifice_colossus(&mut r, altar, colossus);
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Black),
        0
    );
    assert_eq!(
        r.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        3
    );
    tap_for_gift(&mut r, plains);
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(assert_blight(&r, bears, 2), &[bears]);
    r.act(GameAction::Concede { player_id: P1 }).unwrap();
    let state = r.state();
    assert!(state.players[1].is_eliminated);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.stack.is_empty() && state.pending_cast.is_none());
    assert_eq!(state.objects[&gift].zone, Zone::Graveyard);
    assert_eq!(state.objects[&petal].zone, Zone::Graveyard);
    assert!(state.objects[&altar].tapped);
    assert!(!state.objects[&plains].tapped);
    assert_eq!(state.players[0].mana_pool.total(), 3);
    assert_eq!(
        state.players[0].mana_pool.count_color(ManaType::Colorless),
        3
    );
    assert_colossus_shuffles(&r, &[colossus]);
}

#[test]
fn spell_blight_refreshes_after_departure_without_an_activation_inverse() {
    let mut s = GameScenario::new_n_player(3, 685);
    s.at_phase(Phase::PreCombatMain);
    s.with_mana_pool(
        P0,
        (0..5)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let spell = s.add_real_card(P0, "Soul Immolation", Zone::Hand, db());
    let borrowed = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let aura = s.add_real_card(P0, "Control Magic", Zone::Battlefield, db());
    let angel = s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    let mut r = s.build();
    attach_to(r.state_mut(), aura, borrowed);
    evaluate_layers(r.state_mut());
    let life = r.life(PlayerId(2));
    cast_offered(&mut r, spell);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    r.act(GameAction::ChooseX { value: 2 }).unwrap();
    assert_eq!(assert_blight(&r, borrowed, 2).len(), 2);
    assert!(!holds_inverse(&r));
    r.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(r.state().players[1].is_eliminated);
    assert_eq!(r.state().objects[&borrowed].zone, Zone::Exile);
    pay_only_blight_choice(&mut r, angel, 2);
    finish(&mut r);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(r.life(PlayerId(2)), life - 2);
}
