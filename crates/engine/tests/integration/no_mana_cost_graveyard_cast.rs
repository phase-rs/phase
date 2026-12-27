//! CR 118.6 + CR 202.1b + CR 601.2h: a card with no mana cost has an unpayable cost, so neither a
//! permission to cast it from a graveyard nor a granted alternative cost "equal to its mana cost"
//! casts it. A printed {0} (Black Lotus) is payable, and so is an alternative cost of another
//! kind (CR 118.6a).

use crate::support::{restore, save, shared_card_db};
use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::keywords::effective_keyword_instances;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{FlashbackCost, Keyword, KeywordKind};
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Map, Value};

const BLOOM: &str = "Lotus Bloom";
const VISION: &str = "Ancestral Vision";
const LOTUS: &str = "Black Lotus";
const DIVINATION: &str = "Divination";
const ASMOR: &str = "Asmoranomardicadaistinaculdacar";

/// P0's precombat main phase with the named real cards added, each player with
/// a five-card library below them, and no mana in the pools.
fn board(cards: &[(PlayerId, &str, Zone)]) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().expect("the integration card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ids = cards
        .iter()
        .map(|&(player, name, zone)| s.add_real_card(player, name, zone, db))
        .collect();
    for player in [P0, P1] {
        for _ in 0..5 {
            s.add_real_card(player, "Ornithopter", Zone::Library, db);
        }
    }
    let mut r = s.build();
    r.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    rehydrate_game_from_card_db(r.state_mut(), db);
    (r, ids)
}

fn fund(r: &mut GameRunner, mana: &str) {
    for symbol in mana.chars() {
        let mana = match symbol {
            'W' => ManaType::White,
            'U' => ManaType::Blue,
            'B' => ManaType::Black,
            'R' => ManaType::Red,
            'G' => ManaType::Green,
            _ => ManaType::Colorless,
        };
        let unit = ManaUnit::new(mana, ObjectId(0), false, vec![]);
        r.state_mut().players[0].mana_pool.add(unit);
    }
}

fn pool(r: &GameRunner) -> usize {
    r.state().players[0].mana_pool.total()
}

fn offered(r: &GameRunner, card: ObjectId) -> bool {
    legal_actions(r.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::CastSpell { object_id, .. } | GameAction::CastSpellForFree { object_id, .. }
                if *object_id == card
        )
    })
}

fn cast(r: &mut GameRunner, card: ObjectId) -> Result<(), String> {
    let card_id = r.state().objects[&card].card_id;
    r.act(GameAction::CastSpell {
        object_id: card,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .map(|_| ())
    .map_err(|error| format!("{error:?}"))
}

/// `card` is in a graveyard, isn't offered, and a cast of it changes nothing.
fn assert_refused(r: &mut GameRunner, card: ObjectId) {
    let object = &r.state().objects[&card];
    let name = object.name.clone();
    assert_eq!(object.zone, Zone::Graveyard, "{name}");
    assert_eq!(object.mana_cost, ManaCost::NoCost, "{name}");
    let before = pool(r);
    assert!(!offered(r, card), "{name} is offered");
    assert!(cast(r, card).is_err(), "{name} is cast");
    assert_eq!(r.state().objects[&card].zone, Zone::Graveyard, "{name}");
    assert_eq!(pool(r), before, "{name}");
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

/// The control beside a refused card: on a copy of the board, its cast is paid and it
/// resolves. Returns that board and the cards chosen for a cost other than mana.
fn assert_control(r: &GameRunner, card: ObjectId) -> (GameRunner, Vec<ObjectId>) {
    let mut copy = GameRunner::from_state(r.state().clone());
    let paid = assert_resolves(&mut copy, card);
    (copy, paid)
}

/// `card` is cast from the graveyard, paid with its mana value from the pool and the first
/// cards a cost asks for, and resolves: Divination draws two cards, a permanent card enters. Returns those cards.
fn assert_resolves(r: &mut GameRunner, card: ObjectId) -> Vec<ObjectId> {
    let mana = pool(r);
    let mana_value = r.state().objects[&card].mana_cost.mana_value() as usize;
    assert_castable(r, card);
    let mut paid = vec![];
    if let WaitingFor::PayCost { choices, count, .. } = r.state().waiting_for.clone() {
        paid = choices.into_iter().take(count).collect();
        let cards = paid.clone();
        r.act(GameAction::SelectCards { cards })
            .expect("the cost is paid");
    }
    let hand = r.state().players[0].hand.len();
    settle(r, None);
    assert_eq!(pool(r), mana - mana_value);
    let object = &r.state().objects[&card];
    if object.name == DIVINATION {
        assert_eq!(object.zone, Zone::Exile);
        assert_eq!(r.state().players[0].hand.len(), hand + 2);
    } else {
        assert_eq!(object.zone, Zone::Battlefield, "{}", object.name);
    }
    paid
}

/// `card` is in a graveyard, is offered, and P0 begins to cast it: it is on the stack.
fn assert_castable(r: &mut GameRunner, card: ObjectId) {
    let object = &r.state().objects[&card];
    let name = object.name.clone();
    assert_eq!(object.zone, Zone::Graveyard, "{name}");
    assert!(offered(r, card), "{name} isn't offered");
    cast(r, card).unwrap_or_else(|error| panic!("{name}: {error}"));
    let mut stack = r.state().stack.iter();
    assert!(
        stack.any(|entry| entry.id == card && entry.controller == P0),
        "{name} isn't on the stack"
    );
}

/// Passes priority until the stack is empty, taking each optional effect and
/// answering each target prompt with `target`; any other prompt fails.
fn settle(r: &mut GameRunner, target: Option<TargetRef>) {
    for _ in 0..40 {
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } if r.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                assert!(target.is_some(), "an unexpected target prompt");
                GameAction::ChooseTarget {
                    target: target.clone(),
                }
            }
            // CR 702.180a: no creature is tapped for harmonize.
            WaitingFor::HarmonizeTapChoice { .. } => GameAction::HarmonizeTap { creature_id: None },
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).expect("the answer is accepted");
    }
    panic!("the stack didn't empty");
}

/// Careful Study is cast and `cards` are discarded to it.
fn discard_to_careful_study(r: &mut GameRunner, study: ObjectId, cards: &[ObjectId]) {
    fund(r, "U");
    cast(r, study).expect("Careful Study is cast");
    while matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
        r.act(GameAction::PassPriority).expect("priority passes");
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::DiscardChoice { player: P0, .. }
    ));
    let cards = cards.to_vec();
    r.act(GameAction::SelectCards { cards })
        .expect("the cards are discarded");
    settle(r, None);
}

/// P0 has `source` on the battlefield, a land in hand, and `refused`,
/// `control` and three Ornithopters in the graveyard: `control` is castable
/// and each `refused` is refused. Returns the board after `control` and the cards
/// chosen for its cost.
fn assert_static(source: &str, refused: &[&str], control: &str) -> (GameRunner, Vec<ObjectId>) {
    let mut cards = vec![
        (P0, source, Zone::Battlefield),
        (P0, "Forest", Zone::Hand),
        (P0, control, Zone::Graveyard),
    ];
    cards.extend(["Ornithopter"; 3].map(|name| (P0, name, Zone::Graveyard)));
    cards.extend(refused.iter().map(|&name| (P0, name, Zone::Graveyard)));
    let (mut r, ids) = board(&cards);
    fund(&mut r, "WUBRGCC");
    for &card in &ids[6..] {
        assert_refused(&mut r, card);
    }
    assert_control(&r, ids[2])
}

#[test]
fn yawgmoths_will_does_not_cast_a_card_with_no_mana_cost() {
    let (mut r, ids) = board(&[
        (P0, "Yawgmoth's Will", Zone::Hand),
        (P0, BLOOM, Zone::Graveyard),
        (P0, LOTUS, Zone::Graveyard),
    ]);
    fund(&mut r, "BCCUU");
    cast(&mut r, ids[0]).expect("Yawgmoth's Will is cast");
    settle(&mut r, None);
    assert_control(&r, ids[2]);
    assert_refused(&mut r, ids[1]);
}

#[test]
fn lurrus_does_not_cast_a_card_with_no_mana_cost() {
    assert_static("Lurrus of the Dream-Den", &[BLOOM], LOTUS);
}

#[test]
fn kess_does_not_cast_a_card_with_no_mana_cost() {
    assert_static("Kess, Dissident Mage", &[VISION], DIVINATION);
}

/// CR 702.81a: retrace adds a discard to the mana cost and doesn't replace it.
#[test]
fn six_does_not_retrace_a_card_with_no_mana_cost() {
    assert_static("Six", &[BLOOM], LOTUS);
}

/// CR 702.138a: the granted escape cost includes the card's mana cost.
#[test]
fn underworld_breach_does_not_escape_a_card_with_no_mana_cost() {
    let (r, paid) = assert_static("Underworld Breach", &[BLOOM, VISION], LOTUS);
    assert_eq!(paid.len(), 3, "the escape cost exiles three cards");
    for card in paid {
        assert_eq!(r.state().objects[&card].zone, Zone::Exile);
    }
}

/// CR 702.138a + CR 118.9a: escape casts the card only for the escape cost, here
/// an unpayable one, and World War Hulk's free cast can't replace that cost.
#[test]
fn underworld_breach_opens_no_free_cast_from_the_graveyard() {
    let (mut r, ids) = board(&[
        (P0, "Underworld Breach", Zone::Battlefield),
        (P0, "World War Hulk", Zone::Hand),
        (P0, ASMOR, Zone::Graveyard),
        (P0, "Grizzly Bears", Zone::Hand),
        (P0, "Ornithopter", Zone::Graveyard),
        (P0, "Ornithopter", Zone::Graveyard),
        (P0, "Ornithopter", Zone::Graveyard),
    ]);
    fund(&mut r, "GGCCC");
    cast(&mut r, ids[1]).expect("World War Hulk is cast");
    settle(&mut r, None);
    assert_eq!(pool(&r), 0);
    assert_refused(&mut r, ids[2]);
    cast(&mut r, ids[3]).expect("Grizzly Bears is the free creature spell");
    settle(&mut r, None);
    assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
}

/// CR 118.6a + CR 118.9a: a permission or retrace leaves the mana cost in place,
/// so World War Hulk's free cast replaces it.
#[test]
fn world_war_hulk_casts_a_card_with_no_mana_cost_for_free() {
    for permission in ["Lurrus of the Dream-Den", "Six"] {
        let (mut r, ids) = board(&[
            (P0, permission, Zone::Battlefield),
            (P0, "World War Hulk", Zone::Hand),
            (P0, ASMOR, Zone::Graveyard),
            (P0, "Forest", Zone::Hand),
        ]);
        assert_refused(&mut r, ids[2]);
        fund(&mut r, "GGCCC");
        cast(&mut r, ids[1]).expect("World War Hulk is cast");
        settle(&mut r, None);
        assert_eq!(pool(&r), 0);
        assert_castable(&mut r, ids[2]);
        let forest_zone = match permission {
            "Six" => Zone::Graveyard,
            _ => Zone::Hand,
        };
        assert_eq!(r.state().objects[&ids[3]].zone, forest_zone, "{permission}");
        settle(&mut r, None);
        assert_eq!(r.state().objects[&ids[2]].zone, Zone::Battlefield);
    }
}

/// CR 118.6a: As Foretold's {0} or Fires of Invention's free cast may be paid
/// instead, so this cast is legal.
#[test]
fn a_free_alternative_cost_keeps_the_graveyard_cast() {
    for other in ["As Foretold", "Fires of Invention"] {
        let (mut r, ids) = board(&[
            (P0, "Lurrus of the Dream-Den", Zone::Battlefield),
            (P0, other, Zone::Battlefield),
            (P0, BLOOM, Zone::Graveyard),
        ]);
        assert_castable(&mut r, ids[2]);
        settle(&mut r, None);
        assert_eq!(
            r.state().objects[&ids[2]].zone,
            Zone::Battlefield,
            "{other}"
        );

        // A cast with a target is judged again when its cost is paid.
        let (mut r, ids) = board(&[
            (P0, "Kess, Dissident Mage", Zone::Battlefield),
            (P0, other, Zone::Battlefield),
            (P0, VISION, Zone::Graveyard),
        ]);
        assert_castable(&mut r, ids[2]);
        settle(&mut r, Some(TargetRef::Player(P0)));
        assert_eq!(r.state().players[0].hand.len(), 3, "{other}");
        assert_eq!(r.state().objects[&ids[2]].zone, Zone::Exile);
    }
}

/// CR 118.9a: As Foretold's cost can't replace an unpayable escape, flashback or
/// harmonize cost.
#[test]
fn as_foretold_replaces_no_unpayable_alternative_cost() {
    const OTHER: &str = "As Foretold";
    for (granter, card) in [
        ("Underworld Breach", BLOOM),
        ("Lier, Disciple of the Drowned", VISION),
    ] {
        let mut cards = vec![
            (P0, granter, Zone::Battlefield),
            (P0, OTHER, Zone::Battlefield),
            (P0, card, Zone::Graveyard),
        ];
        cards.extend(["Ornithopter"; 3].map(|name| (P0, name, Zone::Graveyard)));
        let (mut r, ids) = board(&cards);
        assert_refused(&mut r, ids[2]);
    }
    granted_by_mage(
        "Snapcaster Mage",
        "UC",
        OTHER,
        VISION,
        KeywordKind::Flashback,
    );
    granted_by_mage(
        "Songcrafter Mage",
        "GUR",
        OTHER,
        VISION,
        KeywordKind::Harmonize,
    );
}

/// CR 202.3a + CR 118.6a: Kentaro lets {X} be paid for a Samurai spell, where X is
/// its mana value: 0 for a card with no mana cost. Only Maskwood Nexus makes this
/// one a Samurai.
#[test]
fn kentaro_keeps_the_graveyard_cast_of_a_samurai() {
    for samurai in [true, false] {
        let other = if samurai {
            "Maskwood Nexus"
        } else {
            "Ornithopter"
        };
        let (mut r, ids) = board(&[
            (P0, "Lurrus of the Dream-Den", Zone::Battlefield),
            (P0, "Kentaro, the Smiling Cat", Zone::Battlefield),
            (P0, other, Zone::Battlefield),
            (P0, ASMOR, Zone::Graveyard),
        ]);
        if samurai {
            assert_castable(&mut r, ids[3]);
            settle(&mut r, None);
            assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
        } else {
            assert_refused(&mut r, ids[3]);
        }
    }
}

/// CR 601.2a + CR 112.2: the player who casts another player's card controls the
/// spell, so that player's Maskwood Nexus makes it a Samurai spell. In the graveyard
/// the card is none.
#[test]
fn kentaro_keeps_the_cast_from_an_opponents_graveyard() {
    for samurai in [true, false] {
        let other = if samurai {
            "Maskwood Nexus"
        } else {
            "Ornithopter"
        };
        let (mut r, ids) = board(&[
            (P0, "Kentaro, the Smiling Cat", Zone::Battlefield),
            (P0, "Whispersteel Dagger", Zone::Battlefield),
            (P0, other, Zone::Battlefield),
            (P1, ASMOR, Zone::Graveyard),
            (P1, "Grizzly Bears", Zone::Graveyard),
        ]);
        let [kentaro, dagger, _, asmor, bears] = ids[..] else {
            unreachable!()
        };
        fund(&mut r, "CCC");
        r.activate(dagger, 0).target_object(kentaro).resolve();
        attack(&mut r, kentaro, asmor);
        assert_eq!(r.state().players[1].life, 16, "Kentaro and the Dagger hit");
        let subtypes = &r.state().objects[&asmor].card_types.subtypes;
        assert!(!subtypes.iter().any(|subtype| subtype == "Samurai"));
        fund(&mut r, "CC");
        assert_control(&r, bears);
        if samurai {
            assert_castable(&mut r, asmor);
            settle(&mut r, None);
            let object = &r.state().objects[&asmor];
            assert_eq!((object.zone, object.controller), (Zone::Battlefield, P0));
            assert_eq!(pool(&r), 2, "the cast is free");
        } else {
            assert_refused(&mut r, asmor);
        }
    }
}

/// CR 118.6a: an alternative cost with something to pay, for a cast from the
/// hand, or for another player's cast doesn't make this cast free. P0's cards do cast
/// another Lotus Bloom from the hand.
#[test]
fn another_alternative_cost_makes_no_graveyard_cast_free() {
    for (player, other) in [
        (P0, "Fist of Suns"),
        (P0, "Omniscience"),
        (P0, "Darksteel Monolith"),
        (P1, "As Foretold"),
        (P1, "Fires of Invention"),
    ] {
        let (mut r, ids) = board(&[
            (P0, "Lurrus of the Dream-Den", Zone::Battlefield),
            (player, other, Zone::Battlefield),
            (P0, BLOOM, Zone::Graveyard),
            (P0, BLOOM, Zone::Hand),
        ]);
        assert_refused(&mut r, ids[2]);
        let to_pay = other == "Fist of Suns";
        if to_pay {
            fund(&mut r, "WUBRG");
            assert_refused(&mut r, ids[2]);
        }
        let from_hand = cast(&mut r, ids[3]);
        assert_eq!(from_hand.is_ok(), player == P0, "{other}: {from_hand:?}");
        if player == P0 {
            settle(&mut r, None);
            assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
            assert_eq!(pool(&r), 0, "{other}");
        }
    }
}

/// CR 118.6: As Foretold says "Once each turn", so after that use the missing mana
/// cost is unpayable again.
#[test]
fn as_foretold_used_this_turn_changes_nothing() {
    let (mut r, ids) = board(&[
        (P0, "Lurrus of the Dream-Den", Zone::Battlefield),
        (P0, "As Foretold", Zone::Battlefield),
        (P0, BLOOM, Zone::Graveyard),
        (P0, VISION, Zone::Hand),
    ]);
    assert_control(&r, ids[2]);
    cast(&mut r, ids[3]).expect("As Foretold pays for Ancestral Vision");
    settle(&mut r, Some(TargetRef::Player(P0)));
    assert_eq!(r.state().objects[&ids[3]].zone, Zone::Graveyard);
    assert_refused(&mut r, ids[2]);
}

/// CR 702.34a: the granted flashback cost is the card's mana cost.
#[test]
fn lier_does_not_flash_back_a_card_with_no_mana_cost() {
    assert_static("Lier, Disciple of the Drowned", &[VISION], DIVINATION);
}

/// `mage`, cast for `mana` beside `other`, gives its keyword to `card` in the
/// graveyard.
fn granted_by_mage(mage: &str, mana: &str, other: &str, card: &str, keyword: KeywordKind) {
    let (mut r, ids) = board(&[
        (P0, card, Zone::Graveyard),
        (P0, mage, Zone::Hand),
        (P0, other, Zone::Battlefield),
    ]);
    fund(&mut r, mana);
    cast(&mut r, ids[1]).expect("the Mage is cast");
    settle(&mut r, Some(TargetRef::Object(ids[0])));
    assert_eq!(
        effective_keyword_instances(r.state(), ids[0], keyword).len(),
        1,
        "{mage} grants its keyword to {card}"
    );
    fund(&mut r, "UCC");
    if card == VISION {
        assert_refused(&mut r, ids[0]);
    } else {
        assert_resolves(&mut r, ids[0]);
    }
}

#[test]
fn snapcaster_mage_does_not_flash_back_a_card_with_no_mana_cost() {
    for card in [DIVINATION, VISION] {
        granted_by_mage(
            "Snapcaster Mage",
            "UC",
            "Forest",
            card,
            KeywordKind::Flashback,
        );
    }
}

/// CR 702.180a: the granted harmonize cost is the card's mana cost.
#[test]
fn songcrafter_mage_does_not_harmonize_a_card_with_no_mana_cost() {
    for card in [DIVINATION, VISION] {
        granted_by_mage(
            "Songcrafter Mage",
            "GUR",
            "Forest",
            card,
            KeywordKind::Harmonize,
        );
    }
}

/// CR 702.187b + CR 118.9a: the granted mayhem cost is the card's mana cost, for a card
/// discarded this turn, and As Foretold's cost can't replace it.
#[test]
fn green_goblin_does_not_mayhem_a_card_with_no_mana_cost() {
    for other in ["Forest", "As Foretold"] {
        let (mut r, ids) = board(&[
            (P0, "Green Goblin", Zone::Battlefield),
            (P0, "Careful Study", Zone::Hand),
            (P0, BLOOM, Zone::Hand),
            (P0, LOTUS, Zone::Hand),
            (P0, other, Zone::Battlefield),
        ]);
        discard_to_careful_study(&mut r, ids[1], &ids[2..4]);
        fund(&mut r, "CC");
        assert_control(&r, ids[3]);
        assert_refused(&mut r, ids[2]);
    }
}

/// CR 701.17c: Ark of Hunger's permission applies to the card in the graveyard.
#[test]
fn ark_of_hunger_does_not_cast_a_milled_card_with_no_mana_cost() {
    for card in [LOTUS, BLOOM] {
        let (mut r, ids) = board(&[
            (P0, "Ark of Hunger", Zone::Battlefield),
            (P0, card, Zone::Library),
        ]);
        assert_eq!(r.state().players[0].library.front(), Some(&ids[1]));
        fund(&mut r, "UCC");
        r.activate(ids[0], 0).resolve();
        assert!(!r.state().objects[&ids[1]].casting_permissions.is_empty());
        if card == BLOOM {
            assert_refused(&mut r, ids[1]);
        } else {
            assert_resolves(&mut r, ids[1]);
        }
    }
}

/// `attacker` attacks alone and its trigger targets `card`, paying every
/// optional cost; the turn goes on to the postcombat main phase.
fn attack(r: &mut GameRunner, attacker: ObjectId, card: ObjectId) {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attack is declared");
    for _ in 0..40 {
        let state = r.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } if state.phase == Phase::PostCombatMain => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::PayCost { choices, .. } => GameAction::SelectCards {
                cards: choices.clone(),
            },
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            },
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).expect("the answer is accepted");
    }
    panic!("the postcombat main phase didn't begin");
}

/// CR 702.133a: jump-start adds a discard to the mana cost and doesn't replace
/// it.
#[test]
fn filigree_racer_does_not_jump_start_a_card_with_no_mana_cost() {
    for card in [DIVINATION, VISION] {
        let (mut r, ids) = board(&[
            (P0, "Filigree Racer", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, "Forest", Zone::Hand),
            (P0, card, Zone::Graveyard),
            (P0, "Lathnu Hellion", Zone::Hand),
        ]);
        fund(&mut r, "RCC");
        cast(&mut r, ids[4]).expect("Lathnu Hellion is cast");
        settle(&mut r, None);
        assert_eq!(r.state().players[0].energy, 2);
        for creature_ids in [vec![], vec![ids[1]]] {
            r.act(GameAction::CrewVehicle {
                vehicle_id: ids[0],
                creature_ids,
            })
            .expect("Memnite crews the Racer");
        }
        settle(&mut r, None);
        attack(&mut r, ids[0], ids[3]);
        assert_eq!(r.state().players[0].energy, 0);
        assert_eq!(
            effective_keyword_instances(r.state(), ids[3], KeywordKind::JumpStart).len(),
            1,
            "{card} has jump-start"
        );
        fund(&mut r, "UCC");
        if card == VISION {
            assert_refused(&mut r, ids[3]);
        } else {
            assert_resolves(&mut r, ids[3]);
        }
    }
}

/// CR 113.2c + CR 118.9a: of two flashback instances, only the one with a
/// payable cost casts the card, whichever was granted last.
#[test]
fn the_fugitive_doctors_flashback_stays_payable_beside_liers() {
    let lier_grant = Keyword::Flashback(FlashbackCost::Mana(ManaCost::SelfManaCost));
    for lier_zone in [Zone::Battlefield, Zone::Hand] {
        let (mut r, ids) = board(&[
            (P0, "The Fugitive Doctor", Zone::Battlefield),
            (P0, "Lier, Disciple of the Drowned", lier_zone),
            (P0, VISION, Zone::Graveyard),
            (P0, "Thraben Inspector", Zone::Hand),
        ]);
        let [doctor, lier, vision, inspector] = ids[..] else {
            unreachable!()
        };
        fund(&mut r, "W");
        cast(&mut r, inspector).expect("Thraben Inspector is cast");
        settle(&mut r, None);
        attack(&mut r, doctor, vision);
        if lier_zone == Zone::Hand {
            fund(&mut r, "UUCCC");
            cast(&mut r, lier).expect("Lier is cast");
            settle(&mut r, None);
        }
        let instances = effective_keyword_instances(r.state(), vision, KeywordKind::Flashback);
        assert_eq!(instances.len(), 2, "{instances:?}");
        let lier_last = instances[1] == lier_grant;
        assert_eq!(lier_last, lier_zone == Zone::Hand, "{instances:?}");

        assert_eq!(pool(&r), 0);
        assert!(!offered(&r, vision), "nothing pays {{2}}{{R}}{{G}}");
        let mut unfunded = GameRunner::from_state(r.state().clone());
        cast(&mut unfunded, vision).expect("the Doctor's flashback is announced");
        let target = Some(TargetRef::Player(P0));
        let paid = unfunded.act(GameAction::ChooseTarget { target });
        assert!(paid.is_err(), "the cast is free");
        fund(&mut r, "RGCC");
        // An older version charged the latest grant's cost: Lier's is taken back.
        let mut older = GameRunner::from_state(r.state().clone());
        assert_castable(&mut older, vision);
        let mut older = resume_older_save(&older, lier_last, false, true);
        let target = Some(TargetRef::Player(P0));
        older
            .act(GameAction::ChooseTarget { target })
            .expect("the target is chosen");
        assert_eq!(older.state().stack.is_empty(), lier_last);
        if lier_last {
            assert_eq!(older.state().objects[&vision].zone, Zone::Graveyard);
        } else {
            assert_eq!(pool(&older), 0, "{{2}}{{R}}{{G}} is paid");
        }
        let hand = r.state().players[0].hand.len();
        assert_castable(&mut r, vision);
        settle(&mut r, Some(TargetRef::Player(P0)));
        assert_eq!(pool(&r), 0, "{{2}}{{R}}{{G}} is paid");
        assert_eq!(r.state().players[0].hand.len(), hand + 3);
        assert_eq!(r.state().objects[&vision].zone, Zone::Exile);
    }
}

/// CR 113.2c + CR 118.9a: of two escape instances, only the one with a payable
/// cost casts the card, whichever was granted last.
#[test]
fn the_grim_captains_locker_escape_stays_payable_beside_underworld_breachs() {
    let escapes =
        |r: &GameRunner, card| effective_keyword_instances(r.state(), card, KeywordKind::Escape);
    for breach_zone in [Zone::Battlefield, Zone::Hand] {
        let mut cards = vec![
            (P0, "The Grim Captain's Locker", Zone::Battlefield),
            (P0, "Underworld Breach", breach_zone),
            (P0, ASMOR, Zone::Graveyard),
        ];
        cards.extend(["Ornithopter"; 5].map(|name| (P0, name, Zone::Graveyard)));
        let (mut r, ids) = board(&cards);
        assert_refused(&mut r, ids[2]);
        let first_grant;
        if breach_zone == Zone::Battlefield {
            first_grant = escapes(&r, ids[2]);
            r.activate(ids[0], 1).resolve();
        } else {
            r.activate(ids[0], 1).resolve();
            first_grant = escapes(&r, ids[2]);
            fund(&mut r, "RC");
            cast(&mut r, ids[1]).expect("Underworld Breach is cast");
            settle(&mut r, None);
        }
        let both = escapes(&r, ids[2]);
        assert_eq!((first_grant.len(), both.len()), (1, 2), "{both:?}");
        assert_eq!(first_grant[0], both[0], "the second grant is the later one");
        assert!(!offered(&r, ids[2]), "nothing pays {{3}}{{B}}");
        fund(&mut r, "BCCC");
        assert_castable(&mut r, ids[2]);
        let WaitingFor::PayCost { choices, count, .. } = r.state().waiting_for.clone() else {
            panic!("the escape cost exiles cards: {:?}", r.state().waiting_for);
        };
        assert_eq!(count, 4, "the Locker's escape exiles four cards");
        let cards: Vec<_> = choices.into_iter().take(count).collect();
        r.act(GameAction::SelectCards {
            cards: cards.clone(),
        })
        .expect("four cards are exiled");
        settle(&mut r, None);
        assert_eq!(pool(&r), 0, "{{3}}{{B}} is paid");
        assert_eq!(r.state().objects[&ids[2]].zone, Zone::Battlefield);
        for card in &ids[3..] {
            let exiled = r.state().objects[card].zone == Zone::Exile;
            assert_eq!(exiled, cards.contains(card));
        }
    }
}

/// CR 118.6 + CR 601.2h + CR 733.1: an older version announced a graveyard cast for
/// a missing mana cost for nothing. A game it saved at the target prompt, or where escape's
/// cards are chosen, takes the cast back. The same cast for a printed {0} goes on. Older
/// saves don't name the keyword instance.
#[test]
fn a_saved_cast_for_a_missing_mana_cost_is_taken_back() {
    for (granter, mana, name, other) in [
        ("Underworld Breach", "", VISION, "Forest"),
        ("Underworld Breach", "", BLOOM, "Forest"),
        ("Snapcaster Mage", "UC", VISION, "Forest"),
        ("Songcrafter Mage", "GUR", VISION, "Forest"),
        // CR 118.6a: a missing mana cost increased by {1} is still unpayable.
        ("Songcrafter Mage", "GUR", VISION, "Thorn of Amethyst"),
        ("Green Goblin", "", VISION, "Forest"),
        ("Yawgmoth's Will", "BCC", VISION, "Forest"),
    ] {
        for (missing, instance_named) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let mayhem = granter == "Green Goblin";
            let start = if mayhem { Zone::Hand } else { Zone::Graveyard };
            let from = if mana.is_empty() {
                Zone::Battlefield
            } else {
                Zone::Hand
            };
            let (mut r, ids) = board(&[
                (P0, granter, from),
                (P0, name, start),
                (P0, "Careful Study", start),
                (P0, "Ornithopter", start),
                (P0, "Ornithopter", Zone::Graveyard),
                (P0, other, Zone::Battlefield),
            ]);
            let card = ids[1];
            if mayhem {
                discard_to_careful_study(&mut r, ids[2], &[card, ids[3]]);
            } else if !mana.is_empty() {
                fund(&mut r, mana);
                cast(&mut r, ids[0]).expect("the granting spell is cast");
                settle(&mut r, Some(TargetRef::Object(card)));
            }
            assert_refused(&mut r, card);
            let graveyard = r.state().players[0].graveyard.clone();

            // Announced as the older version did: for no mana before a tax.
            if other != "Forest" {
                fund(&mut r, "C");
            }
            set_mana_cost(&mut r, card, ManaCost::zero());
            assert_castable(&mut r, card);
            if missing {
                set_mana_cost(&mut r, card, ManaCost::NoCost);
            }
            let mut r = resume_older_save(&r, missing, instance_named, true);

            let action = match r.state().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } if name == VISION => GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P0)),
                },
                WaitingFor::PayCost { choices, count, .. } if name == BLOOM => {
                    let cards = choices.into_iter().take(count).collect();
                    GameAction::SelectCards { cards }
                }
                other => panic!("unexpected prompt {other:?}"),
            };
            r.act(action).expect("the prompt is answered");
            if missing {
                assert!(r.state().stack.is_empty(), "{granter}: the cast goes on");
                assert_eq!(r.state().players[0].graveyard, graveyard, "{granter}");
                assert_refused(&mut r, card);
            } else {
                let mut stack = r.state().stack.iter();
                assert!(stack.any(|entry| entry.id == card), "{granter}");
            }
        }
    }
}

/// A save without the history to take a cast back can't cancel it either, so it finishes.
#[test]
fn a_saved_cast_without_a_reversal_history_finishes() {
    for granter in ["Underworld Breach", "Yawgmoth's Will"] {
        let will = granter == "Yawgmoth's Will";
        let from = if will { Zone::Hand } else { Zone::Battlefield };
        let mut cards = vec![(P0, granter, from), (P0, VISION, Zone::Graveyard)];
        cards.extend(["Ornithopter"; 3].map(|name| (P0, name, Zone::Graveyard)));
        let (mut r, ids) = board(&cards);
        let vision = ids[1];
        if will {
            fund(&mut r, "BCC");
            cast(&mut r, ids[0]).expect("Yawgmoth's Will is cast");
            settle(&mut r, None);
        }
        set_mana_cost(&mut r, vision, ManaCost::zero());
        assert_castable(&mut r, vision);
        set_mana_cost(&mut r, vision, ManaCost::NoCost);
        let mut r = resume_older_save(&r, true, false, false);
        let target = Some(TargetRef::Player(P0));
        r.act(GameAction::ChooseTarget { target })
            .expect("the target is chosen");
        if !will {
            let WaitingFor::PayCost { choices, count, .. } = r.state().waiting_for.clone() else {
                panic!("escape exiles cards: {:?}", r.state().waiting_for);
            };
            assert_eq!(count, 3);
            let cards: Vec<_> = choices.into_iter().take(count).collect();
            r.act(GameAction::SelectCards {
                cards: cards.clone(),
            })
            .expect("three cards are exiled");
            for card in cards {
                assert_eq!(r.state().objects[&card].zone, Zone::Exile);
            }
        }
        settle(&mut r, None);
        assert_eq!(r.state().players[0].hand.len(), 3, "{granter}");
    }
}

/// The game saved at a prompt of a graveyard cast and loaded again, with the save edited
/// to what an older version wrote: the cost it announced for a `missing` mana cost, no
/// keyword instance unless `instance_named`, no history unless `reversible`.
fn resume_older_save(
    r: &GameRunner,
    missing: bool,
    instance_named: bool,
    reversible: bool,
) -> GameRunner {
    let mut saved = save(r);
    let state = &mut saved["state"];
    let edited = edit_pending_cast(&mut state["waiting_for"]["data"], &mut |pending| {
        if missing {
            let base = pending["base_cost"].clone();
            assert_eq!(base["type"], "Cost");
            for cost in ["cost", "base_cost"] {
                if pending[cost] == base {
                    pending.insert(cost.into(), json!({ "type": "NoCost" }));
                }
            }
        }
        if !instance_named {
            let elects = ["Flashback", "Escape"].map(Value::from);
            let elects = elects.contains(&pending["casting_variant"]);
            let named = pending.remove("alternative_cost_keyword").is_some();
            assert_eq!(named, elects);
        }
        if !reversible {
            assert!(pending.remove("alternative_cost_election").is_some());
        }
    });
    assert_eq!(edited, 1, "one cast is pending");
    if !reversible {
        let state = state.as_object_mut().expect("the state");
        assert!(state.remove("spell_cast_reversal").is_some());
    }
    GameRunner::from_state(restore(&saved).expect("the save loads"))
}

/// Applies `edit` to each pending cast in a saved prompt and returns how many there are.
fn edit_pending_cast(value: &mut Value, edit: &mut impl FnMut(&mut Map<String, Value>)) -> usize {
    match value {
        Value::Object(fields) if fields.contains_key("casting_variant") => {
            edit(fields);
            1
        }
        Value::Object(fields) => (fields.values_mut())
            .map(|field| edit_pending_cast(field, edit))
            .sum(),
        Value::Array(items) => (items.iter_mut())
            .map(|item| edit_pending_cast(item, edit))
            .sum(),
        _ => 0,
    }
}

fn set_mana_cost(r: &mut GameRunner, card: ObjectId, cost: ManaCost) {
    let object = r.state_mut().objects.get_mut(&card).expect("the card");
    object.base_mana_cost = cost.clone();
    object.mana_cost = cost;
}

/// CR 118.6a + CR 608.2g + CR 608.2n: "without paying its mana cost" may be paid
/// instead, and the card is cast while Memory Plunder resolves, which goes to the
/// graveyard before the card does anything.
#[test]
fn memory_plunder_casts_a_card_with_no_mana_cost() {
    let (mut r, ids) = board(&[
        (P1, VISION, Zone::Graveyard),
        (P0, "Memory Plunder", Zone::Hand),
    ]);
    let [vision, plunder] = ids[..] else {
        unreachable!()
    };
    let pass_until_a_prompt = |r: &mut GameRunner| {
        for _ in 0..2 {
            if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
                r.act(GameAction::PassPriority).expect("priority passes");
            }
        }
    };
    fund(&mut r, "UUUU");
    cast(&mut r, plunder).expect("Memory Plunder is cast");
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        let target = Some(TargetRef::Object(vision));
        r.act(GameAction::ChooseTarget { target })
            .expect("Vision is the target");
    }
    assert_eq!(pool(&r), 0);
    pass_until_a_prompt(&mut r);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(r.state().objects[&vision].zone, Zone::Graveyard);
    let mut declined = GameRunner::from_state(r.state().clone());
    declined
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("the cast is declined");
    settle(&mut declined, None);
    assert_eq!(declined.state().objects[&vision].zone, Zone::Graveyard);
    assert!(declined.state().players[0].hand.is_empty());

    r.act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the cast is accepted");
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    let resolving = r.state().resolving_stack_entry.as_ref();
    assert_eq!(resolving.map(|entry| entry.id), Some(plunder));
    assert_eq!(r.state().objects[&plunder].zone, Zone::Stack);
    let top = r.state().stack.back().expect("Vision is on the stack");
    assert_eq!((top.id, top.controller), (vision, P0));
    let target = Some(TargetRef::Player(P0));
    r.act(GameAction::ChooseTarget { target })
        .expect("Vision's target");
    assert!(r.state().resolving_stack_entry.is_none());
    assert_eq!(r.state().objects[&plunder].zone, Zone::Graveyard);
    let top = r.state().stack.back().expect("Vision is on the stack");
    assert_eq!((top.id, top.controller), (vision, P0));
    assert_eq!(r.state().objects[&vision].zone, Zone::Stack);
    assert!(r.state().players[0].hand.is_empty(), "nothing is drawn yet");
    settle(&mut r, None);
    assert_eq!(r.state().players[0].hand.len(), 3);
    assert_eq!(r.state().objects[&vision].zone, Zone::Graveyard);
}
