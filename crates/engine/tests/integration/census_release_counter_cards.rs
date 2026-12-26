//! Runtime witnesses for the counter-card census rows.
//!
//! Blue, Green and White Mana Battery spend a chosen number of charges.
//! Brine Seer taxes by blue cards revealed, Bring the Ending checks the spell
//! controller's poison, and Syncopate replaces only a successful counter.
//! Death's Presence reads the dying creature's power and Ravenloft Adventurer
//! marks the exiled creature.
//!
//! Replicating Ring, Rikala, Homarid King, Smoldering Egg and Strixhaven
//! Stadium check their thresholds after adding counters. The Knight of Weeks
//! counts complete groups of seven. Each witness includes the other side of
//! its threshold, a different subject, or a different payment.
//!
//! All cards, including filler, are printed cards from the shared fixture.
//! Scenarios supply starting zones, counters and mana. All subsequent play
//! goes through public GameRunner actions.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AbilityKind, ContinuousModification, Effect, ManaContribution, ManaProduction,
    ObjectSelectionCardinality, QuantityExpr, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ManaChoice, ManaChoicePrompt, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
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
    funded_table(GameScenario::new())
}

fn funded_table(mut s: GameScenario) -> GameScenario {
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

fn marker(name: &str) -> CounterType {
    CounterType::Generic(name.into())
}

fn count(r: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn stats(r: &GameRunner, id: ObjectId) -> (i32, i32) {
    let o = &r.state().objects[&id];
    (
        o.power(Reader::Outside).unwrap(),
        o.toughness(Reader::Outside).unwrap(),
    )
}

fn activation(source_id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn choose(r: &mut GameRunner, target: TargetRef) {
    r.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .expect("choose the legal target");
}

fn respond(r: &mut GameRunner) {
    if matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }) {
        r.pass_holding_team().expect("P0 passes");
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
}

// CR 107.1c + CR 605.3b: zero is a legal choice and the mana is available immediately.
fn battery(name: &str, color: ManaType) {
    for removed in [2, 0] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = card(&mut s, P0, name, Zone::Battlefield);
        s.with_counter(source, marker("charge"), 3)
            .with_counter(source, marker("night"), 1);
        let mut r = s.build();
        r.act(activation(source, 1))
            .expect("activate the mana ability");
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::PayAmountChoice {
                player: P0,
                min: 0,
                max: 3,
                ..
            }
        ));
        r.act(GameAction::SubmitPayAmount { amount: removed })
            .expect("choose charges");
        settled(&r);
        assert!(r.state().objects[&source].tapped);
        assert_eq!(count(&r, source, marker("charge")), 3 - removed);
        assert_eq!(count(&r, source, marker("night")), 1);
        let pool = &r.state().players[0].mana_pool;
        assert_eq!(pool.total() as u32, 1 + removed);
        assert_eq!(pool.count_color(color) as u32, 1 + removed);
    }
}

#[test]
fn blue_mana_battery_spends_the_chosen_charges() {
    battery("Blue Mana Battery", ManaType::Blue);
}

#[test]
fn green_mana_battery_adds_one_green_per_charge() {
    battery("Green Mana Battery", ManaType::Green);
}

#[test]
fn white_mana_battery_adds_one_white_per_charge() {
    battery("White Mana Battery", ManaType::White);
}

// CR 118.12a: the targeted spell's controller may pay the stated cost.
fn payment(r: &mut GameRunner, amount: u32, pay: bool) -> Vec<GameEvent> {
    let WaitingFor::UnlessPayment {
        player: P0,
        cost: AbilityCost::Mana { cost },
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected P0's payment, got {:?}", r.state().waiting_for);
    };
    assert_eq!(*cost, ManaCost::generic(amount));
    let before = r.state().players[0].mana_pool.total();
    let result = r
        .act(GameAction::PayUnlessCost { pay })
        .expect("answer payment");
    assert_eq!(
        (before - r.state().players[0].mana_pool.total()) as u32,
        if pay { amount } else { 0 }
    );
    result.events
}

#[test]
fn brine_seer_taxes_only_the_blue_cards_revealed() {
    for (n, pay) in [(3, true), (3, false), (2, true), (2, false), (0, true)] {
        let mut s = table();
        let spell = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let seer = card(&mut s, P1, "Brine Seer", Zone::Battlefield);
        let blue = ["Cancel", "Air Elemental", "Ancient Carp"]
            .map(|name| card(&mut s, P1, name, Zone::Hand));
        let red = card(&mut s, P1, "Shock", Zone::Hand);
        let mut r = s.build();
        r.cast(spell).commit();
        respond(&mut r);
        r.activate(seer, 0).target_object(spell).resolve();
        let WaitingFor::RevealChoice {
            player: P1,
            cards,
            cardinality: ObjectSelectionCardinality::AnyNumber,
            ..
        } = &r.state().waiting_for
        else {
            panic!("expected Seer's reveal, got {:?}", r.state().waiting_for);
        };
        assert_eq!(cards.len(), 3);
        assert!(blue.iter().all(|id| cards.contains(id)));
        assert!(!cards.contains(&red));
        // CR 107.1c + CR 701.20b: even the empty selection is legal. Revealed cards stay in hand.
        let selected = &[blue[0], blue[2], blue[1]][..n];
        let result = r
            .act(GameAction::SelectCards {
                cards: selected.to_vec(),
            })
            .expect("reveal a subset");
        let reveals: Vec<_> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardsRevealed {
                    player, card_ids, ..
                } => Some((*player, card_ids.as_slice())),
                _ => None,
            })
            .collect();
        if selected.is_empty() {
            assert!(reveals.is_empty());
        } else {
            assert_eq!(reveals, [(P1, selected)]);
        }
        payment(&mut r, n as u32, pay);
        r.advance_until_stack_empty();
        settled(&r);
        assert!(blue.iter().all(|&id| zone(&r, id) == Zone::Hand));
        assert_eq!(
            zone(&r, spell),
            if pay {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
    }
}

#[test]
fn brine_seer_with_an_empty_hand_still_offers_zero_payment() {
    for pay in [true, false] {
        let mut s = table();
        let spell = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let seer = card(&mut s, P1, "Brine Seer", Zone::Battlefield);
        let mut r = s.build();
        r.cast(spell).commit();
        respond(&mut r);
        assert!(r.state().players[1].hand.is_empty());
        r.activate(seer, 0).target_object(spell).resolve();
        // CR 107.1c + CR 118.12a: zero is the only reveal count, but paying {0} is optional.
        payment(&mut r, 0, pay);
        r.advance_until_stack_empty();
        settled(&r);
        assert_eq!(
            zone(&r, spell),
            if pay {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
    }
}

#[test]
fn bring_the_ending_checks_only_the_spell_controllers_poison() {
    for (poison, other, third) in [
        (2, 0, None),
        (2, 3, None),
        (3, 0, None),
        (4, 0, None),
        (2, 1, Some(3)),
    ] {
        // Each Prologue hits both opponents. Only P2 reaches three in the multiplayer case.
        let mut s = if third.is_some() {
            funded_table(GameScenario::new_n_player(3, 42))
        } else {
            table()
        };
        let spell = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let counter = card(&mut s, P1, "Bring the Ending", Zone::Hand);
        let mut casts = vec![];
        for (player, copies) in [(P0, other), (P1, poison)] {
            for _ in 0..copies {
                card(&mut s, player, "Island", Zone::Library);
                casts.push((
                    player,
                    card(&mut s, player, "Prologue to Phyresis", Zone::Hand),
                ));
            }
        }
        let mut r = s.build();
        for (player, prologue) in casts {
            if player == P1 {
                respond(&mut r);
            }
            r.cast(prologue).resolve();
            settled(&r);
        }
        assert_eq!(r.state().players[0].poison_counters, poison);
        assert_eq!(r.state().players[1].poison_counters, other);
        if let Some(expected) = third {
            assert_eq!(r.state().players[2].poison_counters, expected);
        }
        r.cast(spell).commit();
        respond(&mut r);
        r.cast(counter).target_object(spell).resolve();
        if poison < 3 {
            payment(&mut r, 2, true);
            r.advance_until_stack_empty();
            assert_eq!(zone(&r, spell), Zone::Battlefield);
        } else {
            // CR 701.6a: the unconditional counter prevents resolution.
            assert_eq!(zone(&r, spell), Zone::Graveyard);
        }
        settled(&r);
    }
}

#[test]
fn syncopate_exiles_directly_only_when_it_counters() {
    for (name, pay, exiled) in [
        ("Grizzly Bears", false, true),
        ("Grizzly Bears", true, false),
        ("Carnage Tyrant", false, false),
    ] {
        let mut s = table();
        let spell = card(&mut s, P0, name, Zone::Hand);
        let sync = card(&mut s, P1, "Syncopate", Zone::Hand);
        let mut r = s.build();
        r.cast(spell).commit();
        respond(&mut r);
        r.cast(sync).x(2).target_object(spell).resolve();
        assert_eq!(zone(&r, spell), Zone::Stack);
        let events = payment(&mut r, 2, pay);
        // CR 614.6: the replaced graveyard move never happens.
        if exiled {
            assert_direct_move(&events, spell, Zone::Stack, Zone::Exile);
        } else {
            assert_eq!(zone(&r, spell), Zone::Stack);
        }
        r.advance_until_stack_empty();
        settled(&r);
        assert_eq!(
            zone(&r, spell),
            if exiled {
                Zone::Exile
            } else {
                Zone::Battlefield
            }
        );
    }
}

fn assert_direct_move(events: &[GameEvent], id: ObjectId, origin: Zone, destination: Zone) {
    let moves: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } if *object_id == id => Some((*from, *to)),
            _ => None,
        })
        .collect();
    assert_eq!(moves, [(Some(origin), destination)]);
}

// CR 603.3d: the trigger's controller chooses a target as it goes on the stack.
fn trigger_targets(r: &GameRunner, expected: &[ObjectId]) {
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected P0's trigger targets, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), expected.len());
    assert!(expected
        .iter()
        .all(|&id| legal.contains(&TargetRef::Object(id))));
}

#[test]
fn deaths_presence_uses_the_dead_creatures_last_power() {
    let mut s = table();
    card(&mut s, P0, "Death's Presence", Zone::Battlefield);
    let victim = card(&mut s, P0, "Ancient Carp", Zone::Battlefield);
    s.with_counter(victim, CounterType::Plus1Plus1, 1);
    let elf = card(&mut s, P0, "Llanowar Elves", Zone::Battlefield);
    let other = card(&mut s, P0, "Air Elemental", Zone::Battlefield);
    let enemy = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let bystander = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let first = card(&mut s, P0, "Murder", Zone::Hand);
    let second = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();
    r.cast(first).target_object(enemy).commit();
    r.pass_both_players();
    settled(&r);
    assert_eq!(zone(&r, enemy), Zone::Graveyard);
    assert_eq!(stats(&r, victim), (3, 6));
    assert_eq!(stats(&r, elf), (1, 1));
    r.cast(second).target_object(victim).commit();
    r.pass_both_players();
    assert_eq!(zone(&r, victim), Zone::Graveyard);
    assert_eq!(zone(&r, bystander), Zone::Battlefield);
    trigger_targets(&r, &[elf, other]);
    choose(&mut r, TargetRef::Object(elf));
    r.advance_until_stack_empty();
    settled(&r);
    // CR 603.10a + CR 608.2h: use the 3/6 Carp's power immediately before death.
    assert_eq!(count(&r, elf, CounterType::Plus1Plus1), 3);
    assert_eq!(count(&r, other, CounterType::Plus1Plus1), 0);
}

#[test]
fn ravenloft_adventurer_marks_only_the_redirected_creature() {
    let mut s = table();
    let adventurer = card(&mut s, P0, "Ravenloft Adventurer", Zone::Battlefield);
    let treason = card(&mut s, P0, "Act of Treason", Zone::Hand);
    let victims = [(P1, P1), (P0, P0), (P1, P0)].map(|(owner, controller)| {
        (
            owner,
            controller,
            card(&mut s, owner, "Grizzly Bears", Zone::Battlefield),
            card(&mut s, P0, "Murder", Zone::Hand),
        )
    });
    let mut r = s.build();
    for (owner, controller, victim, murder) in victims {
        if owner != controller {
            r.cast(treason).target_object(victim).resolve();
            settled(&r);
        }
        assert_eq!(r.state().objects[&victim].owner, owner);
        assert_eq!(r.state().objects[&victim].controller, controller);
        let out = r.cast(murder).target_object(victim).resolve();
        settled(&r);
        // CR 614.6: only creatures controlled by an opponent are exiled.
        let destination = if controller == P1 {
            Zone::Exile
        } else {
            Zone::Graveyard
        };
        assert_direct_move(out.events(), victim, Zone::Battlefield, destination);
        assert_eq!(zone(&r, victim), destination);
        assert_eq!(
            count(&r, victim, marker("hit")),
            u32::from(controller == P1)
        );
        if destination == Zone::Graveyard {
            // CR 400.3: even a stolen creature goes to its owner's graveyard.
            assert!(r.state().players[owner.0 as usize]
                .graveyard
                .contains(&victim));
        }
        assert_eq!(count(&r, adventurer, marker("hit")), 0);
    }
}

// CR 503.1 + CR 603.2: enter upkeep and resolve the printed phase trigger.
fn upkeep(mut s: GameScenario, source: ObjectId) -> GameRunner {
    let stone = card(&mut s, P0, "Oblivion Stone", Zone::Battlefield);
    let mana = [0, 1].map(|_| card(&mut s, P0, "Sol Ring", Zone::Battlefield));
    let mut r = s.build();
    r.advance_to_upkeep();
    assert_eq!(r.state().phase, Phase::Upkeep);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, source);

    // CR 405.5: resolve the Stone above the upkeep trigger so the fate counter
    // is already present when the trigger checks its threshold.
    for ring in mana {
        r.act(activation(ring, 0)).expect("tap Sol Ring");
    }
    r.act(activation(stone, 0))
        .expect("activate Oblivion Stone");
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, target_slots, .. }
            if target_slots[0].legal_targets.contains(&TargetRef::Object(source))
    ));
    choose(&mut r, TargetRef::Object(source));
    r.pass_both_players();
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, source);
    assert_eq!(count(&r, source, marker("fate")), 1);
    r.advance_until_stack_empty();
    settled(&r);
    r
}

// SHAPE — CR 111.3: the creating effect defines the token's text. The token
// catalog can supply the same ability at resolution even if the parse lost it.
#[test]
fn replicating_ring_token_effect_grants_tap_for_one_mana_of_any_color() {
    let parsed = engine::parser::oracle::parse_oracle_text(
        r#"{T}: Add one mana of any color.
At the beginning of your upkeep, put a night counter on this artifact. Then if it has eight or more night counters on it, remove all of them and create eight colorless snow artifact tokens named Replicated Ring with "{T}: Add one mana of any color.""#,
        "Replicating Ring",
        &[],
        &["Artifact".to_string()],
        &[],
    );
    let upkeep = parsed.triggers[0]
        .execute
        .as_deref()
        .expect("upkeep effect");
    let statics = std::iter::successors(Some(upkeep), |a| a.sub_ability.as_deref())
        .find_map(|a| match a.effect.as_ref() {
            Effect::Token {
                name,
                static_abilities,
                ..
            } if name == "Replicated Ring" => Some(static_abilities),
            _ => None,
        })
        .expect("creation of Replicated Ring");
    let grant = statics
        .iter()
        .filter(|s| s.affected == Some(TargetFilter::SelfRef) && s.condition.is_none())
        .flat_map(|s| &s.modifications)
        .find_map(|m| match m {
            ContinuousModification::GrantAbility { definition } => Some(definition.as_ref()),
            _ => None,
        })
        .expect("explicit ability on the token");
    assert_eq!(grant.kind, AbilityKind::Activated);
    assert_eq!(grant.cost, Some(AbilityCost::Tap));
    assert!(grant.condition.is_none() && grant.sub_ability.is_none());
    assert_eq!(
        grant.effect.as_ref(),
        &Effect::Mana {
            produced: ManaProduction::AnyOneColor {
                count: QuantityExpr::Fixed { value: 1 },
                color_options: ManaColor::ALL.to_vec(),
                contribution: ManaContribution::Base,
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        }
    );
}

#[test]
fn replicating_ring_creates_eight_functional_snow_artifacts_at_eight_or_more() {
    for nights in [6, 7, 8] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::Untap);
        let ring = card(&mut s, P0, "Replicating Ring", Zone::Battlefield);
        s.with_counter(ring, marker("night"), nights);
        let mut r = upkeep(s, ring);
        let tokens: Vec<_> = r
            .state()
            .objects
            .values()
            .filter(|o| o.zone == Zone::Battlefield && o.is_token)
            .map(|o| o.id)
            .collect();
        // CR 608.2c: check after the increment, then remove all night counters at eight or more.
        assert_eq!(
            count(&r, ring, marker("night")),
            if nights == 6 { 7 } else { 0 }
        );
        assert_eq!(count(&r, ring, marker("fate")), 1);
        assert_eq!(tokens.len(), if nights == 6 { 0 } else { 8 });
        let colors = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ];
        for (id, color) in tokens.into_iter().zip(colors.into_iter().cycle()) {
            // CR 111.3 + CR 105.2c: check the token's own characteristics.
            let token = &r.state().objects[&id];
            assert_eq!(token.name, "Replicated Ring");
            assert_eq!(token.controller, P0);
            assert!(token.card_types.core_types.contains(&CoreType::Artifact));
            assert!(token.card_types.supertypes.contains(&Supertype::Snow));
            assert!(token.color.is_empty());
            let before = r.state().players[0].mana_pool.count_color(color);
            r.act(activation(id, 0)).expect("tap a replica");
            let WaitingFor::ChooseManaColor {
                player: P0,
                choice: ManaChoicePrompt::SingleColor { options },
                ..
            } = &r.state().waiting_for
            else {
                panic!("expected a choice of mana color");
            };
            // CR 105.1 + CR 105.4: all five colors must be offered.
            assert_eq!(options.len(), 5);
            assert!(colors.iter().all(|c| options.contains(c)));
            r.act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(color),
                count: 1,
            })
            .expect("choose a color");
            settled(&r);
            assert!(r.state().objects[&id].tapped);
            assert_eq!(
                r.state().players[0].mana_pool.count_color(color),
                before + 1
            );
        }
        assert_eq!(
            r.state().players[0].mana_pool.total(),
            if nights == 6 { 0 } else { 8 }
        );
    }
}

#[test]
fn rikala_removes_all_tides_at_four_or_more_and_resets_bonuses() {
    for (start, tides, blue) in [(1, 2, 1), (2, 3, 2), (3, 0, 1), (4, 0, 1)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::Untap);
        let king = card(&mut s, P0, "Rikala, Homarid King", Zone::Battlefield);
        s.with_counter(king, marker("tide"), start);
        let mine = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let theirs = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let island = card(&mut s, P0, "Island", Zone::Battlefield);
        let forest = card(&mut s, P0, "Forest", Zone::Battlefield);
        let mut r = upkeep(s, king);
        // CR 608.2c + CR 613.4c: the power modification tracks the post-upkeep count.
        assert_eq!(count(&r, king, marker("tide")), tides);
        assert_eq!(count(&r, king, marker("fate")), 1);
        assert_eq!(stats(&r, king), (tides as i32, 4));
        assert_eq!(stats(&r, mine), (2 + tides as i32, 2));
        assert_eq!(stats(&r, theirs), (2, 2));
        for land in [forest, island] {
            let (_, _, grouped) = engine::ai_support::legal_actions_full(r.state());
            let tap = grouped[&land]
                .iter()
                .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
                .cloned()
                .expect("tap the basic land");
            r.act(tap).expect("produce mana");
            settled(&r);
            assert_eq!(
                r.state().players[0].mana_pool.count_color(ManaType::Blue),
                if land == forest { 0 } else { blue }
            );
        }
        assert_eq!(
            r.state().players[0].mana_pool.count_color(ManaType::Green),
            1
        );
    }
}

#[test]
fn smoldering_egg_counts_mana_spent_and_transforms_at_seven_or_more() {
    for finisher in ["Shock", "Divination"] {
        let mut s = table();
        let egg = card(&mut s, P0, "Smoldering Egg", Zone::Battlefield);
        let baral = card(&mut s, P0, "Baral, Chief of Compliance", Zone::Hand);
        let opposing = card(&mut s, P1, "Shock", Zone::Hand);
        let draws = [2, 4, 6].map(|total| (total, card(&mut s, P0, "Divination", Zone::Hand)));
        for _ in 0..8 {
            card(&mut s, P0, "Island", Zone::Library);
        }
        let last = card(&mut s, P0, finisher, Zone::Hand);
        let stone = card(&mut s, P0, "Oblivion Stone", Zone::Battlefield);
        let mut r = s.build();
        r.activate(stone, 0).target_object(egg).resolve();
        settled(&r);
        assert_eq!(count(&r, egg, marker("fate")), 1);
        r.cast(baral).resolve();
        settled(&r);
        assert_eq!(zone(&r, baral), Zone::Battlefield);
        assert_eq!(count(&r, egg, marker("ember")), 0);
        respond(&mut r);
        r.cast(opposing)
            .target_player(P0)
            .resolve()
            .assert_life_delta(P0, -2);
        settled(&r);
        assert_eq!(count(&r, egg, marker("ember")), 0);
        for (total, spell) in draws {
            // CR 601.2f + CR 601.2h: Baral reduces each sorcery's total cost to two
            // mana, which the caster pays.
            let before = r.state().players[0].mana_pool.total();
            r.cast(spell).resolve().assert_hand_drawn(P0, 2);
            settled(&r);
            assert_eq!(r.state().players[0].mana_pool.total(), before - 2);
            assert_eq!(count(&r, egg, marker("ember")), total);
            assert_eq!(r.state().objects[&egg].name, "Smoldering Egg");
        }
        // CR 608.2c: add all the embers before checking for seven or more.
        let before = r.state().players[0].mana_pool.total();
        if finisher == "Shock" {
            r.cast(last)
                .target_player(P1)
                .resolve()
                .assert_life_delta(P1, -2);
            assert_eq!(r.state().players[0].mana_pool.total(), before - 1);
        } else {
            r.cast(last).resolve().assert_hand_drawn(P0, 2);
            assert_eq!(r.state().players[0].mana_pool.total(), before - 2);
        }
        settled(&r);
        assert_eq!(count(&r, egg, marker("ember")), 0);
        assert_eq!(count(&r, egg, marker("fate")), 1);
        assert_eq!(r.state().objects[&egg].name, "Ashmouth Dragon");
        assert_eq!(stats(&r, egg), (4, 4));
    }
}

#[test]
fn strixhaven_stadium_eliminates_only_the_damaged_opponent_at_ten_or_more() {
    for start in [8, 9, 10] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        let stadium = card(&mut s, P0, "Strixhaven Stadium", Zone::Battlefield);
        s.with_counter(stadium, marker("point"), start);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let sorcerer = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
        card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        fund(&mut s, P0);
        let stone = card(&mut s, P0, "Oblivion Stone", Zone::Battlefield);
        let mut r = s.build();
        r.activate(stone, 0).target_object(stadium).resolve();
        settled(&r);
        assert_eq!(count(&r, stadium, marker("fate")), 1);
        r.activate(sorcerer, 0)
            .target_player(P1)
            .resolve()
            .assert_life_delta(P1, -1);
        settled(&r);
        assert_eq!(count(&r, stadium, marker("point")), start);
        unblocked(&mut r, bears, P2);
        // CR 608.2c: at ten or more, clear all points and eliminate that defender.
        assert_eq!(
            count(&r, stadium, marker("point")),
            if start >= 9 { 0 } else { 9 }
        );
        assert_eq!(count(&r, stadium, marker("fate")), 1);
        assert!(!r.state().players[0].is_eliminated);
        assert!(!r.state().players[1].is_eliminated);
        assert_eq!(r.state().players[2].is_eliminated, start >= 9);
        assert_eq!(r.life(P1), 19);
        if start == 8 {
            assert_eq!(r.life(P2), 18);
        }
    }
}

#[test]
fn strixhaven_stadium_ignores_combat_between_two_opponents() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let stadium = card(&mut s, P1, "Strixhaven Stadium", Zone::Battlefield);
    s.with_counter(stadium, marker("point"), 9);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    card(&mut s, P2, "Hill Giant", Zone::Battlefield);
    let mut r = s.build();
    unblocked(&mut r, bears, P2);
    assert_eq!(r.life(P2), 18);
    assert!(!r.state().players[2].is_eliminated);
    assert_eq!(count(&r, stadium, marker("point")), 9);
}

// CR 510.2: let the unblocked creature actually deal combat damage.
fn unblocked(r: &mut GameRunner, attacker: ObjectId, defender: PlayerId) {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(defender))])
        .expect("attack the chosen defender");
    // Pass the priority window opened by the declaration on either table size.
    for _ in 0..r.state().players.len() {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        r.pass_holding_team().expect("pass after attackers");
    }
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == defender
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.declare_blockers(&[]).expect("no blocks");
    r.combat_damage();
    settled(r);
    assert_eq!(r.state().phase, Phase::EndCombat);
}

#[test]
fn strixhaven_stadium_adds_a_point_for_mana_and_loses_it_to_incoming_combat() {
    let mut s = table();
    let stadium = card(&mut s, P1, "Strixhaven Stadium", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let mut r = s.build();
    respond(&mut r);
    let before = r.state().players[1]
        .mana_pool
        .count_color(ManaType::Colorless);
    r.act(activation(stadium, 0)).expect("tap Stadium");
    settled(&r);
    assert_eq!(
        r.state().players[1]
            .mana_pool
            .count_color(ManaType::Colorless),
        before + 1
    );
    assert_eq!(count(&r, stadium, marker("point")), 1);
    r.pass_holding_team().expect("P1 passes");
    r.cast(shock)
        .target_player(P1)
        .resolve()
        .assert_life_delta(P1, -2);
    settled(&r);
    assert_eq!(count(&r, stadium, marker("point")), 1);
    unblocked(&mut r, bears, P1);
    assert_eq!(r.life(P1), 16);
    assert_eq!(count(&r, stadium, marker("point")), 0);
}

#[test]
fn the_knight_of_weeks_counts_only_complete_groups_of_seven_days() {
    for (days, size, combat_size) in [(6, 1, 8), (7, 8, 8), (13, 8, 15), (14, 15, 15)] {
        let mut s = table();
        let knight = card(&mut s, P0, "The Knight of Weeks", Zone::Battlefield);
        let opposing = card(&mut s, P1, "The Knight of Weeks", Zone::Battlefield);
        s.with_counter(knight, marker("day"), days - 1)
            .with_counter(knight, marker("night"), 1);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let other = card(&mut s, P0, "White Knight", Zone::Hand);
        let mut r = s.build();
        r.cast(bears).resolve();
        settled(&r);
        assert_eq!(zone(&r, bears), Zone::Battlefield);
        assert_eq!(count(&r, knight, marker("day")), days - 1);
        r.cast(other).resolve();
        settled(&r);
        assert_eq!(zone(&r, other), Zone::Battlefield);
        assert_eq!(count(&r, knight, marker("day")), days);
        assert_eq!(count(&r, knight, marker("night")), 1);
        assert_eq!(count(&r, opposing, marker("day")), 0);
        // CR 613.4c: the bonus modifies both power and toughness.
        assert_eq!(stats(&r, knight), (size, size));
        r.advance_to_combat();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ));
        assert_eq!(count(&r, knight, marker("day")), days + 1);
        assert_eq!(count(&r, opposing, marker("day")), 0);
        assert_eq!(stats(&r, knight), (combat_size, combat_size));
    }
}
