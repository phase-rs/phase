//! CR 118.6 + CR 202.1b + CR 601.2h: a card with no mana cost has an unpayable cost, so neither a
//! permission to cast it from a graveyard nor a granted alternative cost "equal to its mana cost"
//! casts it. A printed {0} (Black Lotus) is payable, and so is an alternative cost of another
//! kind (CR 118.6a).

use crate::support::{restore, save, shared_card_db};
use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::keywords::effective_keyword_instances;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AdditionalCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{FlashbackCost, Keyword, KeywordKind};
use engine::types::mana::{ManaCost, ManaRestriction, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Map, Value};

const BLOOM: &str = "Lotus Bloom";
const VISION: &str = "Ancestral Vision";
const LOTUS: &str = "Black Lotus";
const DIVINATION: &str = "Divination";
const ASMOR: &str = "Asmoranomardicadaistinaculdacar";
const LURRUS: &str = "Lurrus of the Dream-Den";
const KENTARO: &str = "Kentaro, the Smiling Cat";
const DRACOGENESIS: &str = "Dracogenesis";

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
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            // CR 702.180a: no creature is tapped for harmonize.
            WaitingFor::HarmonizeTapChoice { .. } => GameAction::HarmonizeTap { creature_id: None },
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).expect("the answer is accepted");
    }
    panic!("the stack didn't empty");
}

/// Yawgmoth's Will is cast for its mana and resolves.
fn open_the_graveyard(r: &mut GameRunner, will: ObjectId) {
    fund(r, "BCC");
    cast(r, will).expect("Yawgmoth's Will is cast");
    settle(r, None);
    assert_eq!(pool(r), 0);
}

/// `card` is chosen for the cost that is being paid.
fn pay_with(r: &mut GameRunner, card: ObjectId) {
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::PayCost { choices, .. }
        if choices.contains(&card))
    );
    r.act(GameAction::SelectCards { cards: vec![card] })
        .expect("the cost is paid");
}

/// Of `count` alternative costs, the one at `index` is chosen.
fn choose_cost(r: &mut GameRunner, count: usize, index: usize) {
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::OptionalCostChoice { player: P0, cost: AdditionalCost::Choice(costs), .. }
            if costs.len() == count));
    r.act(GameAction::DecideOptionalCost { index })
        .expect("the cost is chosen");
}

/// Morophon, the Boundless is cast and enters with `chosen` as its creature type.
fn cast_morophon(r: &mut GameRunner, morophon: ObjectId, chosen: &str) {
    cast_naming(r, morophon, "CCCCCCC", chosen);
}

/// `card` is cast for `mana` and enters with `chosen` as its creature type.
fn cast_naming(r: &mut GameRunner, card: ObjectId, mana: &str, chosen: &str) {
    fund(r, mana);
    cast(r, card).expect("the card is cast");
    while !matches!(r.state().waiting_for, WaitingFor::NamedChoice { .. }) {
        r.act(GameAction::PassPriority).expect("priority passes");
    }
    let choice = chosen.to_string();
    r.act(GameAction::ChooseOption { choice })
        .expect("the type is chosen");
    settle(r, None);
}

/// Secret Arcade's half of its Room is cast for its mana cost and resolves.
fn cast_secret_arcade(r: &mut GameRunner, room: ObjectId) {
    fund(r, "WCCCC");
    cast(r, room).expect("Secret Arcade is cast");
    r.act(GameAction::ChooseModalFace { back_face: false })
        .expect("Secret Arcade's half is chosen");
    if matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. }) {
        choose_cost(r, 2, 1);
    }
    // Convoke, unused here, leaves the payment to the player.
    if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        r.act(GameAction::PassPriority).expect("the mana is paid");
    }
    settle(r, None);
    assert_eq!(pool(r), 0, "Secret Arcade is cast for mana");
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
/// its mana value: 0 for a card with no mana cost. Dracogenesis casts Dragon spells for
/// free. Only Maskwood Nexus makes this one a Samurai and a Dragon.
#[test]
fn a_cost_for_one_creature_type_keeps_the_graveyard_cast_of_that_type() {
    for (source, matches) in [
        (KENTARO, true),
        (KENTARO, false),
        (DRACOGENESIS, true),
        (DRACOGENESIS, false),
    ] {
        let other = if matches {
            "Maskwood Nexus"
        } else {
            "Ornithopter"
        };
        let (mut r, ids) = board(&[
            (P0, LURRUS, Zone::Battlefield),
            (P0, source, Zone::Battlefield),
            (P0, other, Zone::Battlefield),
            (P0, ASMOR, Zone::Graveyard),
        ]);
        if matches {
            assert_castable(&mut r, ids[3]);
            settle(&mut r, None);
            assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
        } else {
            assert_refused(&mut r, ids[3]);
        }
    }
}

/// CR 601.2a + CR 112.2: the player who casts another player's card controls the
/// spell, so that player's Maskwood Nexus makes it a Samurai and a Dragon spell. In the
/// graveyard the card is neither.
#[test]
fn a_cost_for_one_creature_type_keeps_the_cast_from_an_opponents_graveyard() {
    for (source, matches) in [
        (KENTARO, true),
        (KENTARO, false),
        (DRACOGENESIS, true),
        (DRACOGENESIS, false),
    ] {
        let other = if matches {
            "Maskwood Nexus"
        } else {
            "Ornithopter"
        };
        let (mut r, ids) = board(&[
            (P0, "Grizzly Bears", Zone::Battlefield),
            (P0, "Whispersteel Dagger", Zone::Battlefield),
            (P0, source, Zone::Battlefield),
            (P0, other, Zone::Battlefield),
            (P1, ASMOR, Zone::Graveyard),
            (P1, "Grizzly Bears", Zone::Graveyard),
        ]);
        let [attacker, dagger, _, _, asmor, bears] = ids[..] else {
            unreachable!()
        };
        fund(&mut r, "CCC");
        r.activate(dagger, 0).target_object(attacker).resolve();
        attack(&mut r, attacker, asmor);
        assert_eq!(r.state().players[1].life, 16, "the Dagger's bearer hits");
        let subtypes = &r.state().objects[&asmor].card_types.subtypes;
        assert_eq!(subtypes, &["Human", "Wizard"]);
        fund(&mut r, "CC");
        assert_control(&r, bears);
        if matches {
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

/// CR 118.6: Chandra's emblem lets one spell be cast for free "Once during each of your
/// turns", so after that the missing mana cost is unpayable again.
#[test]
fn chandras_emblem_used_this_turn_changes_nothing() {
    let (mut r, ids) = board(&[
        (P0, LURRUS, Zone::Battlefield),
        (P0, "Chandra, Pride of Avishkar", Zone::Battlefield),
        (P0, BLOOM, Zone::Graveyard),
        (P0, "Grizzly Bears", Zone::Hand),
    ]);
    let [_, chandra, bloom, bears] = ids[..] else {
        unreachable!()
    };
    let object = r.state_mut().objects.get_mut(&chandra).expect("Chandra");
    object.set_loyalty(Some(7));
    object
        .counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, 7);
    assert_refused(&mut r, bloom);
    r.activate(chandra, 3).resolve();
    assert_eq!(r.state().objects[&chandra].zone, Zone::Graveyard);
    assert_control(&r, bloom);
    let mut actions = legal_actions(r.state()).into_iter();
    let free = actions
        .find(|action| {
            matches!(action, GameAction::CastSpellForFree { object_id, .. } if *object_id == bears)
        })
        .expect("the emblem casts Grizzly Bears");
    r.act(free).expect("Grizzly Bears is cast");
    settle(&mut r, None);
    assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
    assert_refused(&mut r, bloom);
}

/// CR 109.5 + CR 609.4b: in P1's graveyard, Asmoranomardicadaistinaculdacar costs P0 its own
/// {B/R} if P0 has discarded a card this turn, not if only P1 has. Whispersteel Dagger lets
/// P0 pay with mana of any color, also for Fist of Suns.
#[test]
fn whispersteel_dagger_casts_an_opponents_card_for_its_alternative_costs() {
    const FIST: &str = "Fist of Suns";
    for (source, discards, short, mana) in [
        ("Ornithopter", P0, "", "G"),
        ("Ornithopter", P1, "BR", ""),
        (FIST, P1, "WWWW", "W"),
        (FIST, P0, "", "WWWWW"),
    ] {
        let zone = if discards == P0 {
            Zone::Graveyard
        } else {
            Zone::Hand
        };
        let (mut r, ids) = board(&[
            (P0, "Grizzly Bears", Zone::Battlefield),
            (P0, "Whispersteel Dagger", Zone::Battlefield),
            (P0, source, Zone::Battlefield),
            (P0, "Careful Study", Zone::Hand),
            (P0, "Mind Rot", Zone::Hand),
            (P0, "Forest", Zone::Hand),
            (P0, "Forest", Zone::Hand),
            (P1, ASMOR, zone),
            (P1, "Forest", Zone::Hand),
        ]);
        let [attacker, dagger, _, study, rot, forest, other_forest, asmor, _] = ids[..] else {
            unreachable!()
        };
        if discards == P0 {
            discard_to_careful_study(&mut r, study, &[forest, other_forest]);
        } else {
            fund(&mut r, "BCC");
            cast(&mut r, rot).expect("Mind Rot is cast");
            settle(&mut r, Some(TargetRef::Player(P1)));
        }
        assert_eq!(r.state().objects[&asmor].zone, Zone::Graveyard);
        fund(&mut r, "CCC");
        r.activate(dagger, 0).target_object(attacker).resolve();
        attack(&mut r, attacker, asmor);
        fund(&mut r, short);
        assert_refused(&mut r, asmor);
        if mana.is_empty() {
            continue;
        }
        fund(&mut r, mana);
        assert_castable(&mut r, asmor);
        if (source, discards) == (FIST, P0) {
            choose_cost(&mut r, 2, 1);
        }
        settle(&mut r, None);
        let object = &r.state().objects[&asmor];
        assert_eq!((object.zone, object.controller), (Zone::Battlefield, P0));
        assert_eq!(pool(&r), 0);
    }
}

/// CR 702.188a + CR 118.6a: Amazing Spider-Man gives the legendary black and red spell
/// web-slinging {G}{W}{U}, an alternative cost that also returns a tapped creature.
#[test]
fn amazing_spider_mans_web_slinging_pays_for_the_graveyard_cast() {
    let (mut r, ids) = board(&[
        (P0, LURRUS, Zone::Battlefield),
        (P0, "Amazing Spider-Man", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, ASMOR, Zone::Graveyard),
        (P0, BLOOM, Zone::Graveyard),
    ]);
    let [_, _, bears, asmor, bloom] = ids[..] else {
        unreachable!()
    };
    fund(&mut r, "GWU");
    assert_refused(&mut r, asmor);
    r.state_mut().players[0].mana_pool.clear();
    attack(&mut r, bears, asmor);
    assert!(r.state().objects[&bears].tapped);
    fund(&mut r, "GW");
    assert_refused(&mut r, asmor);
    fund(&mut r, "U");
    assert_refused(&mut r, bloom);
    assert_castable(&mut r, asmor);
    pay_with(&mut r, bears);
    settle(&mut r, None);
    assert_eq!(r.state().objects[&bears].zone, Zone::Hand);
    assert_eq!(r.state().objects[&asmor].zone, Zone::Battlefield);
    assert_eq!(pool(&r), 0);
}

/// CR 702.173a + CR 702.76a + CR 118.6a: Ezio gives Assassin spells freerunning {B}{B}, and
/// Hunting Velociraptor gives Dinosaur spells prowl {2}{R}. With Maskwood Nexus,
/// Asmoranomardicadaistinaculdacar is both, and a Cleric that two Edgewalkers make cost
/// {W}{B} less each. Each is payable only after that creature's combat damage.
#[test]
fn freerunning_and_prowl_pay_for_the_graveyard_cast() {
    const EZIO: &str = "Ezio Auditore da Firenze";
    const RAPTOR: &str = "Hunting Velociraptor";
    for (source, edgewalkers, short, mana) in [
        (EZIO, 0, "B", "B"),
        (EZIO, 2, "", ""),
        (RAPTOR, 0, "RC", "C"),
    ] {
        let mut cards = vec![
            (P0, LURRUS, Zone::Battlefield),
            (P0, "Maskwood Nexus", Zone::Battlefield),
            (P0, source, Zone::Battlefield),
            (P0, ASMOR, Zone::Graveyard),
        ];
        cards.extend(vec![(P0, "Edgewalker", Zone::Battlefield); edgewalkers]);
        let (mut r, ids) = board(&cards);
        let asmor = ids[3];
        fund(&mut r, &format!("{short}{mana}"));
        assert_refused(&mut r, asmor);
        r.state_mut().players[0].mana_pool.clear();
        attack(&mut r, ids[2], asmor);
        fund(&mut r, short);
        if edgewalkers == 0 {
            assert_refused(&mut r, asmor);
        }
        fund(&mut r, mana);
        assert_castable(&mut r, asmor);
        settle(&mut r, None);
        assert_eq!(
            r.state().objects[&asmor].zone,
            Zone::Battlefield,
            "{source}"
        );
        assert_eq!(pool(&r), 0, "{source}");
    }
}

/// CR 601.2a + CR 601.2f: Maskwood Nexus gives P1's card every creature type only as the spell
/// P0 casts. Morophon with Dragon chosen then makes Fist of Suns' cost {0}, mana for Dragon
/// spells pays that cost, and Hunting Velociraptor gives the spell prowl.
#[test]
fn an_opponents_card_costs_what_its_types_on_the_stack_make_it_cost() {
    const MOROPHON: &str = "Morophon, the Boundless";
    const RAPTOR: &str = "Hunting Velociraptor";
    for (nexus, source, mana, dragon_mana) in [
        (true, MOROPHON, "", 0),
        (false, MOROPHON, "", 0),
        (true, "Ornithopter", "WWWW", 1),
        (false, "Ornithopter", "WWWW", 1),
        (true, RAPTOR, "WWW", 0),
        (false, RAPTOR, "WWW", 0),
    ] {
        let raptor = source == RAPTOR;
        let (mut r, ids) = board(&[
            (
                P0,
                if raptor { RAPTOR } else { "Grizzly Bears" },
                Zone::Battlefield,
            ),
            (P0, "Whispersteel Dagger", Zone::Battlefield),
            (P0, "Fist of Suns", Zone::Battlefield),
            (P0, MOROPHON, Zone::Hand),
            (P0, "Mind Rot", Zone::Hand),
            (P1, ASMOR, Zone::Hand),
            (P1, "Forest", Zone::Hand),
            (
                P0,
                if nexus {
                    "Maskwood Nexus"
                } else {
                    "Ornithopter"
                },
                Zone::Battlefield,
            ),
        ]);
        let [attacker, dagger, _, morophon, rot, asmor, ..] = ids[..] else {
            unreachable!()
        };
        fund(&mut r, "BCC");
        cast(&mut r, rot).expect("Mind Rot is cast");
        settle(&mut r, Some(TargetRef::Player(P1)));
        if source == MOROPHON {
            cast_morophon(&mut r, morophon, "Dragon");
        }
        fund(&mut r, "CCC");
        r.activate(dagger, 0).target_object(attacker).resolve();
        attack(&mut r, attacker, asmor);
        if let Some(short) = mana.strip_suffix('W') {
            fund(&mut r, short);
            assert_refused(&mut r, asmor);
            fund(&mut r, "W");
        }
        for _ in 0..dragon_mana {
            assert_refused(&mut r, asmor);
            let only_dragons = vec![ManaRestriction::OnlyForCreatureType("Dragon".into())];
            let unit = ManaUnit::new(ManaType::Red, ObjectId(0), false, only_dragons);
            r.state_mut().players[0].mana_pool.add(unit);
        }
        if !nexus {
            assert_refused(&mut r, asmor);
            continue;
        }
        assert_castable(&mut r, asmor);
        settle(&mut r, None);
        let object = &r.state().objects[&asmor];
        assert_eq!((object.zone, object.controller), (Zone::Battlefield, P0));
        assert_eq!(pool(&r), 0, "{source}");
    }
}

/// CR 601.2a + CR 702.51a: Secret Arcade makes Lotus Bloom an enchantment only as a spell.
/// Mothlight Processionist then gives it convoke, and Grizzly Bears pays Fist of Suns' {G}.
#[test]
fn convoke_for_the_type_on_the_stack_pays_for_the_graveyard_cast() {
    for arcade in [true, false] {
        let (mut r, ids) = board(&[
            (P0, LURRUS, Zone::Battlefield),
            (P0, "Fist of Suns", Zone::Battlefield),
            (P0, "Mothlight Processionist", Zone::Battlefield),
            (P0, "Grizzly Bears", Zone::Battlefield),
            (P0, "Secret Arcade", Zone::Hand),
            (P0, BLOOM, Zone::Graveyard),
        ]);
        let [_, _, _, bears, room, bloom] = ids[..] else {
            unreachable!()
        };
        if arcade {
            cast_secret_arcade(&mut r, room);
        }
        fund(&mut r, "WUBR");
        if !arcade {
            assert_refused(&mut r, bloom);
            continue;
        }
        assert_castable(&mut r, bloom);
        r.act(GameAction::TapForConvoke {
            object_id: bears,
            mana_type: ManaType::Green,
        })
        .expect("Grizzly Bears pays {G}");
        r.act(GameAction::PassPriority).expect("the cost is paid");
        settle(&mut r, None);
        assert_eq!(r.state().objects[&bloom].zone, Zone::Battlefield);
        assert_eq!(pool(&r), 0);
    }
}

/// CR 118.6a: an alternative cost for a cast from the hand, or for another player's cast,
/// doesn't cast it from the graveyard. P0's cards do cast another Lotus Bloom from the
/// hand.
#[test]
fn an_alternative_cost_for_another_cast_opens_no_graveyard_cast() {
    for (player, other) in [
        (P0, "Omniscience"),
        (P0, "Darksteel Monolith"),
        (P1, "As Foretold"),
        (P1, "Fist of Suns"),
        (P1, "Fires of Invention"),
    ] {
        let (mut r, ids) = board(&[
            (P0, LURRUS, Zone::Battlefield),
            (player, other, Zone::Battlefield),
            (P0, BLOOM, Zone::Graveyard),
            (P0, BLOOM, Zone::Hand),
        ]);
        assert_refused(&mut r, ids[2]);
        if other == "Fist of Suns" {
            fund(&mut r, "WUBRG");
            assert_refused(&mut r, ids[2]);
        }
        let from_hand = cast(&mut r, ids[3]);
        assert_eq!(from_hand.is_ok(), player == P0, "{other}: {from_hand:?}");
        if player == P0 {
            settle(&mut r, None);
            assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
        }
    }
}

/// CR 118.6a: Chainer's "You may cast a creature spell from your graveyard this turn" casts
/// Asmoranomardicadaistinaculdacar, the card discarded to Chainer, for its own {B/R}. Nothing
/// casts it without that mana, or for {B/R} with nothing discarded.
#[test]
fn chainer_casts_asmoranomardicadaistinaculdacar_for_its_own_cost() {
    let (mut r, ids) = board(&[
        (P0, "Chainer, Nightmare Adept", Zone::Battlefield),
        (P0, ASMOR, Zone::Hand),
        (P0, "Ornithopter", Zone::Hand),
    ]);
    let [chainer, asmor, _] = ids[..] else {
        unreachable!()
    };
    r.act(GameAction::ActivateAbility {
        source_id: chainer,
        ability_index: 0,
        payment_mode: Default::default(),
    })
    .expect("Chainer is activated");
    pay_with(&mut r, asmor);
    settle(&mut r, None);
    assert_refused(&mut r, asmor);
    fund(&mut r, "G");
    assert_refused(&mut r, asmor);
    fund(&mut r, "BB");
    assert_castable(&mut r, asmor);
    settle(&mut r, None);
    assert_eq!(r.state().objects[&asmor].zone, Zone::Battlefield);
    assert_eq!(pool(&r), 2, "exactly {{B/R}} is paid");

    let (mut r, ids) = board(&[
        (P0, LURRUS, Zone::Battlefield),
        (P0, ASMOR, Zone::Graveyard),
    ]);
    fund(&mut r, "BR");
    assert_refused(&mut r, ids[1]);
}

/// CR 118.6a + CR 601.2f: the {W}{U}{B}{R}{G} of Jodah or Fist of Suns casts a card with no
/// mana cost from the graveyard, and Morophon, with Human chosen, reduces it to {0}.
#[test]
fn a_five_color_cost_is_paid_and_reduced_by_morophon() {
    const JODAH: &str = "Jodah, Archmage Eternal";
    const FIST: &str = "Fist of Suns";
    for (source, morophon) in [(JODAH, true), (JODAH, false), (FIST, true), (FIST, false)] {
        let (mut r, ids) = board(&[
            (P0, LURRUS, Zone::Battlefield),
            (P0, source, Zone::Battlefield),
            (P0, "Morophon, the Boundless", Zone::Hand),
            (P0, ASMOR, Zone::Graveyard),
        ]);
        assert_refused(&mut r, ids[3]);
        if morophon {
            cast_morophon(&mut r, ids[2], "Human");
        } else {
            fund(&mut r, "WUBR");
            assert_refused(&mut r, ids[3]);
            fund(&mut r, "G");
        }
        assert_eq!(pool(&r), if morophon { 0 } else { 5 });
        assert_castable(&mut r, ids[3]);
        settle(&mut r, None);
        assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
        assert_eq!(pool(&r), 0);
    }
}

/// CR 611.2f + CR 601.2f: a spell cast with The Tomb of Aclazotz "is a Vampire in addition to
/// its other types" as its cost is determined, so Morophon with Vampire chosen makes each
/// alternative cost's mana free. With Elf chosen, the whole cost is paid.
#[test]
fn the_tomb_of_aclazotz_makes_the_spell_a_vampire_for_morophon() {
    const FIST: &str = "Fist of Suns";
    const SPIDER: &str = "Amazing Spider-Man";
    for (source, chosen, short, mana, spent) in [
        (FIST, "Vampire", None, "", 0),
        (FIST, "Vampire", None, "WUBRG", 0),
        (FIST, "Elf", Some("WUBR"), "G", 5),
        ("Ornithopter", "Vampire", None, "", 0),
        ("Ornithopter", "Vampire", None, "B", 0),
        ("Ornithopter", "Elf", Some("G"), "B", 1),
        (SPIDER, "Vampire", None, "", 0),
        (SPIDER, "Elf", Some("GW"), "U", 3),
    ] {
        let (mut r, ids) = board(&[
            (P0, "The Tomb of Aclazotz", Zone::Battlefield),
            (P0, source, Zone::Battlefield),
            (P0, "Grizzly Bears", Zone::Battlefield),
            (P0, "Morophon, the Boundless", Zone::Hand),
            (P0, "Careful Study", Zone::Hand),
            (P0, "Forest", Zone::Hand),
            (P0, "Forest", Zone::Hand),
            (P0, ASMOR, Zone::Graveyard),
        ]);
        let [tomb, _, bears, morophon, study, forest, other_forest, asmor] = ids[..] else {
            unreachable!()
        };
        cast_morophon(&mut r, morophon, chosen);
        if source == "Ornithopter" {
            discard_to_careful_study(&mut r, study, &[forest, other_forest]);
        }
        assert_refused(&mut r, asmor);
        r.activate(tomb, 1).resolve();
        if source == SPIDER {
            attack(&mut r, bears, asmor);
        }
        if let Some(short) = short {
            assert_refused(&mut r, asmor);
            fund(&mut r, short);
            assert_refused(&mut r, asmor);
        }
        fund(&mut r, mana);
        let before = pool(&r);
        assert_castable(&mut r, asmor);
        if source == SPIDER {
            pay_with(&mut r, bears);
        }
        settle(&mut r, None);
        let object = &r.state().objects[&asmor];
        assert_eq!(object.zone, Zone::Battlefield, "{source}, {chosen}");
        assert!(object.card_types.subtypes.iter().any(|s| s == "Vampire"));
        assert_eq!(before - pool(&r), spent, "{source}, {chosen}, {mana}");
    }
}

/// CR 611.2f + CR 601.2f: the type The Tomb of Aclazotz adds counts for the total with a kicker
/// too. Morophon makes Kavu Titan, {1}{G} with kicker {2}{G}, cost {3}{G} with Vampire chosen.
#[test]
fn the_tomb_of_aclazotz_makes_a_kicked_spell_a_vampire_for_morophon() {
    for (chosen, mana) in [("Vampire", "CCCG"), ("Elf", "CCCGG")] {
        let (mut r, ids) = board(&[
            (P0, "The Tomb of Aclazotz", Zone::Battlefield),
            (P0, "Morophon, the Boundless", Zone::Hand),
            (P0, "Kavu Titan", Zone::Graveyard),
        ]);
        let [tomb, morophon, titan] = ids[..] else {
            unreachable!()
        };
        cast_morophon(&mut r, morophon, chosen);
        r.activate(tomb, 1).resolve();
        fund(&mut r, mana);
        assert_castable(&mut r, titan);
        assert!(matches!(
            &r.state().waiting_for,
            WaitingFor::OptionalCostChoice { player: P0, .. }
        ));
        r.act(GameAction::DecideOptionalCost { index: 0 })
            .expect("the kicker is paid");
        settle(&mut r, None);
        let object = &r.state().objects[&titan];
        assert_eq!(object.zone, Zone::Battlefield, "{chosen}");
        let counters = object
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1);
        assert_eq!(counters, Some(&3), "{chosen}: kicked");
        assert_eq!(pool(&r), 0, "{chosen}");
    }
}

/// CR 611.2f + CR 702.76a: Hunting Velociraptor gives Dinosaur spells prowl {2}{R}. Arcane
/// Adaptation makes the card a Dinosaur, which didn't deal combat damage this turn; Vampire
/// Nighthawk did, so only The Tomb of Aclazotz's permission, not Lurrus's, can pay that cost.
#[test]
fn the_tomb_of_aclazotz_makes_the_spell_a_vampire_for_prowl() {
    for tomb in [true, false] {
        let (mut r, ids) = board(&[
            (P0, "The Tomb of Aclazotz", Zone::Battlefield),
            (P0, "Hunting Velociraptor", Zone::Battlefield),
            (P0, "Vampire Nighthawk", Zone::Battlefield),
            (P0, "Arcane Adaptation", Zone::Hand),
            (P0, ASMOR, Zone::Graveyard),
            (P0, LURRUS, Zone::Battlefield),
        ]);
        let [source, _, nighthawk, adaptation, asmor, _] = ids[..] else {
            unreachable!()
        };
        attack(&mut r, nighthawk, asmor);
        cast_naming(&mut r, adaptation, "UCC", "Dinosaur");
        assert_eq!(pool(&r), 0);
        if tomb {
            r.activate(source, 1).resolve();
        }
        fund(&mut r, "RC");
        assert_refused(&mut r, asmor);
        fund(&mut r, "C");
        if !tomb {
            assert_refused(&mut r, asmor);
            continue;
        }
        assert_castable(&mut r, asmor);
        settle(&mut r, None);
        assert_eq!(r.state().objects[&asmor].zone, Zone::Battlefield);
        assert_eq!(pool(&r), 0);
    }
}

/// CR 118.6a + CR 601.2f: where two permissions reach the card, the menu shows for each the
/// alternative cost that is charged: Fist of Suns' {W}{U}{B}{R}{G} also under Emry's
/// permission, As Foretold's {0}, and web-slinging's returned creature beside its mana.
#[test]
fn the_menu_of_permissions_shows_the_alternative_cost() {
    const EMRY: &str = "Emry, Lurker of the Loch";
    const SPIDER: &str = "Amazing Spider-Man";
    for (source, creature, card, short, last) in [
        ("Fist of Suns", EMRY, BLOOM, "WUBR", "G"),
        ("As Foretold", EMRY, BLOOM, "", ""),
        (SPIDER, "Grizzly Bears", ASMOR, "GW", "U"),
    ] {
        let (mut r, ids) = board(&[
            (P0, LURRUS, Zone::Battlefield),
            (P0, source, Zone::Battlefield),
            (P0, creature, Zone::Battlefield),
            (P0, card, Zone::Graveyard),
            (P0, "Yawgmoth's Will", Zone::Hand),
        ]);
        let [_, _, creature, card, will] = ids[..] else {
            unreachable!()
        };
        if source == SPIDER {
            attack(&mut r, creature, card);
            open_the_graveyard(&mut r, will);
        } else {
            r.activate(creature, 0).target_object(card).resolve();
        }
        if !last.is_empty() {
            fund(&mut r, short);
            assert_refused(&mut r, card);
            fund(&mut r, last);
        }
        let mana = pool(&r);
        for index in 0..2 {
            let mut r = GameRunner::from_state(r.state().clone());
            assert!(offered(&r, card), "{source}");
            cast(&mut r, card).expect("the cast begins");
            let WaitingFor::CastingVariantChoice { options, .. } = &r.state().waiting_for else {
                panic!("{source}: no menu, but {:?}", r.state().waiting_for);
            };
            assert_eq!(options.len(), 2, "{source}");
            for option in options {
                assert_ne!(option.mana_cost, ManaCost::NoCost, "{source}");
                assert_eq!(option.mana_cost.mana_value() as usize, mana, "{source}");
                let returned = matches!(
                    option.additional_cost,
                    Some(AbilityCost::ReturnToHand { count: 1, .. })
                );
                assert_eq!(returned, source == SPIDER);
            }
            r.act(GameAction::ChooseCastingVariant { index })
                .expect("the permission is chosen");
            if source == SPIDER {
                pay_with(&mut r, creature);
            }
            settle(&mut r, None);
            assert_eq!(r.state().objects[&card].zone, Zone::Battlefield, "{source}");
            assert_eq!(pool(&r), 0, "{source}");
        }
    }
}

/// CR 202.3a + CR 118.6a: Demon of Fate's Design casts an enchantment spell for life equal to
/// its mana value, 0 for Lotus Bloom, "once during each of your turns". Secret Arcade makes
/// the spell an enchantment.
#[test]
fn demon_of_fates_design_casts_lotus_bloom_for_no_life() {
    for (permission, arcade) in [
        (LURRUS, true),
        (LURRUS, false),
        ("Yawgmoth's Will", true),
        ("Yawgmoth's Will", false),
    ] {
        let will = permission != LURRUS;
        let zone = if will { Zone::Hand } else { Zone::Battlefield };
        let (mut r, ids) = board(&[
            (P0, permission, zone),
            (P0, "Demon of Fate's Design", Zone::Battlefield),
            (P0, "Secret Arcade", Zone::Hand),
            (P0, BLOOM, Zone::Graveyard),
            (P0, BLOOM, Zone::Graveyard),
        ]);
        if will {
            open_the_graveyard(&mut r, ids[0]);
        }
        if arcade {
            cast_secret_arcade(&mut r, ids[2]);
            assert_castable(&mut r, ids[3]);
            settle(&mut r, None);
            assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
            assert_eq!(r.state().players[0].life, 20);
        } else {
            assert_refused(&mut r, ids[3]);
        }
        // Yawgmoth's Will would allow a second cast; the Demon doesn't pay for it.
        assert_refused(&mut r, ids[4]);
    }
}

/// CR 118.9a: with two ways to pay, the player chooses one, and pays only that one.
#[test]
fn the_player_chooses_between_two_alternative_costs() {
    for (index, mana_left) in [(0, 5), (1, 0)] {
        let (mut r, ids) = board(&[
            (P0, LURRUS, Zone::Battlefield),
            (P0, "As Foretold", Zone::Battlefield),
            (P0, "Fist of Suns", Zone::Battlefield),
            (P0, BLOOM, Zone::Graveyard),
            (P0, VISION, Zone::Hand),
        ]);
        fund(&mut r, "WUBRG");
        assert_castable(&mut r, ids[3]);
        choose_cost(&mut r, 2, index);
        settle(&mut r, None);
        assert_eq!(r.state().objects[&ids[3]].zone, Zone::Battlefield);
        assert_eq!(pool(&r), mana_left);
        r.state_mut().players[0].mana_pool.clear();
        assert_eq!(offered(&r, ids[4]), index == 1, "As Foretold's use");
    }
}

/// CR 118.6: As Foretold says "Once each turn", so after that use the missing mana
/// cost is unpayable again.
#[test]
fn as_foretold_used_this_turn_changes_nothing() {
    let (mut r, ids) = board(&[
        (P0, LURRUS, Zone::Battlefield),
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

/// CR 118.9a + CR 601.2i: a graveyard cast is As Foretold's one use of the turn as soon as
/// the spell is cast, before it resolves. A canceled cast is no use.
#[test]
fn a_graveyard_cast_uses_as_foretold_up() {
    let (mut r, ids) = board(&[
        (P0, "Yawgmoth's Will", Zone::Hand),
        (P0, "As Foretold", Zone::Battlefield),
        (P0, VISION, Zone::Graveyard),
        (P0, BLOOM, Zone::Graveyard),
        (P0, VISION, Zone::Hand),
    ]);
    open_the_graveyard(&mut r, ids[0]);
    assert_castable(&mut r, ids[2]);
    r.act(GameAction::CancelCast).expect("the cast is canceled");
    assert!(r.state().stack.is_empty());
    assert_castable(&mut r, ids[2]);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P0)),
    })
    .expect("Ancestral Vision is cast");
    let foretold = ids[1];
    let used = |r: &GameRunner| {
        let used = &r.state().alt_cost_grant_permissions_used;
        used.contains(&foretold)
    };
    assert_eq!(r.state().stack.len(), 1);
    assert!(used(&r), "the use is spent while the spell is on the stack");
    settle(&mut r, None);
    assert_eq!(r.state().objects[&ids[2]].zone, Zone::Exile);
    assert_refused(&mut r, ids[3]);
    assert!(!offered(&r, ids[4]), "spent for the hand as well");
}

/// CR 118.9d + CR 702.81a: with Six's retrace, the land is discarded beside the alternative
/// cost, also when the player chooses between two.
#[test]
fn retrace_discards_a_land_beside_the_alternative_cost() {
    for two_costs in [false, true] {
        let (mut r, ids) = board(&[
            (P0, "Six", Zone::Battlefield),
            (P0, "As Foretold", Zone::Battlefield),
            (P0, "Fist of Suns", Zone::Battlefield),
            (P0, "Forest", Zone::Hand),
            (P0, "Ornithopter", Zone::Hand),
            (P0, BLOOM, Zone::Graveyard),
        ]);
        if two_costs {
            fund(&mut r, "WUBRG");
        }
        assert_castable(&mut r, ids[5]);
        if two_costs {
            choose_cost(&mut r, 2, 1);
        }
        pay_with(&mut r, ids[3]);
        settle(&mut r, None);
        assert_eq!(r.state().objects[&ids[3]].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&ids[4]].zone, Zone::Hand);
        assert_eq!(r.state().objects[&ids[5]].zone, Zone::Battlefield);
        assert_eq!(pool(&r), 0);
    }
}

/// CR 118.6a: Emry lets the chosen card be cast for its mana cost. Lotus Bloom has none, so
/// only As Foretold's {0} casts it, once each turn.
#[test]
fn as_foretold_pays_for_a_card_chosen_by_emry() {
    for foretold in [true, false] {
        let other = if foretold {
            "As Foretold"
        } else {
            "Ornithopter"
        };
        let (mut r, ids) = board(&[
            (P0, "Emry, Lurker of the Loch", Zone::Battlefield),
            (P0, other, Zone::Battlefield),
            (P0, BLOOM, Zone::Graveyard),
            (P0, VISION, Zone::Hand),
        ]);
        r.activate(ids[0], 0).target_object(ids[2]).resolve();
        assert_eq!(offered(&r, ids[3]), foretold);
        if foretold {
            assert_castable(&mut r, ids[2]);
            settle(&mut r, None);
            assert_eq!(r.state().objects[&ids[2]].zone, Zone::Battlefield);
            r.state_mut().players[0].mana_pool.clear();
            assert!(!offered(&r, ids[3]), "As Foretold's use is spent");
        } else {
            assert_refused(&mut r, ids[2]);
        }
    }
}

/// CR 118.9a: two As Foretolds cost the same {0}, so the older one pays without a choice, as
/// for a cast from the hand, and the other one still pays for the next cast.
#[test]
fn the_older_of_two_as_foretolds_pays_first() {
    let (mut r, ids) = board(&[
        (P0, "Yawgmoth's Will", Zone::Hand),
        (P0, "As Foretold", Zone::Battlefield),
        (P0, "As Foretold", Zone::Battlefield),
        (P0, BLOOM, Zone::Graveyard),
        (P0, BLOOM, Zone::Graveyard),
        (P0, BLOOM, Zone::Graveyard),
    ]);
    open_the_graveyard(&mut r, ids[0]);
    for (card, spent) in [(ids[3], [true, false]), (ids[4], [true, true])] {
        assert_castable(&mut r, card);
        settle(&mut r, None);
        assert_eq!(r.state().objects[&card].zone, Zone::Battlefield);
        let used = &r.state().alt_cost_grant_permissions_used;
        assert_eq!([ids[1], ids[2]].map(|source| used.contains(&source)), spent);
    }
    assert_refused(&mut r, ids[5]);
}

/// CR 118.9a + CR 202.3a: Kentaro's {X} is {0} too, and it isn't once each turn, so As Foretold
/// is kept.
#[test]
fn an_equal_cost_that_is_not_once_each_turn_pays_first() {
    let (mut r, ids) = board(&[
        (P0, LURRUS, Zone::Battlefield),
        (P0, "Maskwood Nexus", Zone::Battlefield),
        (P0, "As Foretold", Zone::Battlefield),
        (P0, KENTARO, Zone::Battlefield),
        (P0, ASMOR, Zone::Graveyard),
        (P0, BLOOM, Zone::Hand),
    ]);
    assert_castable(&mut r, ids[4]);
    settle(&mut r, None);
    assert_eq!(r.state().objects[&ids[4]].zone, Zone::Battlefield);
    assert!(offered(&r, ids[5]), "As Foretold is unused");
}

/// CR 400.7 + CR 601.2h: As Foretold, a creature through Opalescence, is sacrificed to Maestros
/// Ascendancy for the very cast its {0} pays for. Replenish returns it as a new object, which
/// hasn't been used this turn. An As Foretold that stayed has been.
#[test]
fn as_foretold_sacrificed_for_its_cast_returns_unused() {
    for foretold_leaves in [true, false] {
        let (mut r, ids) = board(&[
            (P0, "Maestros Ascendancy", Zone::Battlefield),
            (P0, "Opalescence", Zone::Battlefield),
            (P0, "As Foretold", Zone::Battlefield),
            (P0, "Grizzly Bears", Zone::Battlefield),
            (P0, VISION, Zone::Graveyard),
            (P0, VISION, Zone::Hand),
            (P0, "Replenish", Zone::Hand),
        ]);
        let [_, _, foretold, bears, vision, in_hand, replenish] = ids[..] else {
            unreachable!()
        };
        assert!(offered(&r, in_hand));
        let sacrificed = if foretold_leaves { foretold } else { bears };
        assert_castable(&mut r, vision);
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("the target is chosen");
        pay_with(&mut r, sacrificed);
        settle(&mut r, None);
        assert_eq!(r.state().objects[&vision].zone, Zone::Exile);
        assert_eq!(r.state().objects[&sacrificed].zone, Zone::Graveyard);
        assert!(!offered(&r, in_hand));
        fund(&mut r, "WCCC");
        cast(&mut r, replenish).expect("Replenish is cast");
        settle(&mut r, None);
        assert_eq!(r.state().objects[&foretold].zone, Zone::Battlefield);
        assert_eq!(offered(&r, in_hand), foretold_leaves);
    }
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
/// payable cost casts the card, whichever was granted last. As Foretold's cost can't
/// replace it.
#[test]
fn the_fugitive_doctors_flashback_stays_payable_beside_liers() {
    let lier_grant = Keyword::Flashback(FlashbackCost::Mana(ManaCost::SelfManaCost));
    for lier_zone in [Zone::Battlefield, Zone::Hand] {
        let (mut r, ids) = board(&[
            (P0, "The Fugitive Doctor", Zone::Battlefield),
            (P0, "Lier, Disciple of the Drowned", lier_zone),
            (P0, VISION, Zone::Graveyard),
            (P0, "Thraben Inspector", Zone::Hand),
            (P0, "As Foretold", Zone::Battlefield),
        ]);
        let [doctor, lier, vision, inspector, _] = ids[..] else {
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
/// cost casts the card, whichever was granted last. As Foretold's cost can't replace it.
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
        cards.push((P0, "As Foretold", Zone::Battlefield));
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

/// CR 118.6 + CR 601.2h + CR 734.1: an older version announced a graveyard cast for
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
