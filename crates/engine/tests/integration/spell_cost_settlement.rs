//! CR 601.2g–i: mixed spell costs through announcement, payment and completion.
use crate::support::tender_mana;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, QuantityExpr, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{
    CastPaymentMode, CostResume, ManaChoice, PayCostKind, ShardChoice, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

fn board(mana: &[ManaType]) -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        mana.iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    s
}

fn announce(r: &mut GameRunner, id: ObjectId, mode: CastPaymentMode) {
    r.act(GameAction::CastSpell {
        object_id: id,
        card_id: r.state().objects[&id].card_id,
        targets: vec![],
        payment_mode: mode,
    })
    .unwrap();
}

fn confirm(r: &mut GameRunner) -> Vec<GameEvent> {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::PassPriority).unwrap().events
}

fn completed(r: &GameRunner, events: &[GameEvent], id: ObjectId, spent: u32) {
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == id))
            .count(),
        1
    );
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().pending_cast.is_none());
    assert_eq!(r.state().objects[&id].mana_spent_to_cast_amount, spent);
    let entry = r
        .state()
        .stack
        .iter()
        .find(|e| e.id == id)
        .expect("spell on stack");
    assert!(
        matches!(entry.kind, StackEntryKind::Spell { actual_mana_spent, .. } if actual_mana_spent == spent)
    );
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}

fn evidence_board(s: &mut GameScenario) -> (ObjectId, ObjectId) {
    let card = s
        .add_creature_to_graveyard(P0, "Griselbrand", 7, 7)
        .with_mana_cost(cost(4, &[ManaCostShard::Black; 4]))
        .id();
    let source = s.add_real_card(
        P0,
        "Cryptex",
        Zone::Battlefield,
        crate::support::shared_card_db().unwrap(),
    );
    (source, card)
}

fn pollen(s: &mut GameScenario) -> ObjectId {
    s.add_real_card(
        P0,
        "Analyze the Pollen",
        Zone::Hand,
        crate::support::shared_card_db().unwrap(),
    )
}

fn announce_evidence(r: &mut GameRunner, id: ObjectId) {
    announce(r, id, CastPaymentMode::Manual);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. }),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
}

#[test]
fn evidence_preserves_green_mana_through_cast() {
    let mut s = board(&[ManaType::Green]);
    s.add_basic_land(P0, ManaColor::Green);
    s.add_real_card(
        P1,
        "Lavinia, Azorius Renegade",
        Zone::Battlefield,
        crate::support::shared_card_db().unwrap(),
    );
    let (_, card) = evidence_board(&mut s);
    let id = pollen(&mut s);
    let mut r = s.build();
    announce_evidence(&mut r, id);
    confirm(&mut r);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::CollectEvidenceChoice {
            minimum_mana_value: 8,
            ..
        }
    ));
    let events = r
        .act(GameAction::SelectCards { cards: vec![card] })
        .unwrap()
        .events;
    completed(&r, &events, id, 1);
    assert_eq!(r.state().objects[&id].colors_spent_to_cast.green, 1);
    assert_eq!(r.state().objects[&card].zone, Zone::Exile);
    assert_eq!(r.state().stack.len(), 1);
}

// CR 734.1: the spell reverses, while the independent mana ability stands.
fn spend_evidence_for_mana(
    r: &mut GameRunner,
    id: ObjectId,
    source: ObjectId,
    card: ObjectId,
    color: ManaType,
) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::CollectEvidenceChoice {
            minimum_mana_value: 3,
            ..
        }
    ));
    r.act(GameAction::SelectCards { cards: vec![card] })
        .unwrap();
    r.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(color),
        count: 1,
    })
    .unwrap();
    let origin = r.state().objects[&id].zone;
    let events = confirm(r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&id].zone, origin);
    assert_eq!(r.state().objects[&card].zone, Zone::Exile);
    let cryptex = &r.state().objects[&source];
    assert!(cryptex.tapped);
    assert_eq!(
        cryptex
            .counters(Reader::Outside)
            .get(&CounterType::Generic("unlock".into())),
        Some(&1)
    );
    assert_eq!(
        r.state().players[0]
            .mana_pool
            .units()
            .filter(|m| m.color == color && m.source_id == source)
            .count(),
        1
    );
}

#[test]
fn cryptex_leaves_too_little_evidence_for_spell() {
    let mut s = board(&[]);
    let (source, card) = evidence_board(&mut s);
    let id = pollen(&mut s);
    let mut r = s.build();
    announce_evidence(&mut r, id);
    spend_evidence_for_mana(&mut r, id, source, card, ManaType::Green);
}

fn exile(r: &mut GameRunner, id: ObjectId, cards: Vec<ObjectId>, spent: u32) {
    let WaitingFor::PayCost {
        choices,
        count,
        resume: CostResume::SpellCost { spell, .. },
        ..
    } = &r.state().waiting_for
    else {
        panic!("{}", r.waiting_for_kind())
    };
    assert_eq!(spell.prepaid_actual_mana_spent, Some(spent));
    assert!(spell.prepaid_finalization.is_some());
    assert_eq!(*count, cards.len());
    assert_eq!(choices.len(), cards.len());
    assert!(cards.iter().all(|c| choices.contains(c)));
    let events = r
        .act(GameAction::SelectCards {
            cards: cards.clone(),
        })
        .unwrap()
        .events;
    completed(r, &events, id, spent);
    assert!(cards
        .iter()
        .all(|c| r.state().objects[c].zone == Zone::Exile));
}

#[test]
fn escape_taps_only_for_confirmed_phyrexian_mana() {
    for (choice, tapped, life) in [
        (ShardChoice::PayLife, false, 18),
        (ShardChoice::PayMana, true, 20),
    ] {
        let mut s = board(&[]);
        let island = s.add_basic_land(P0, ManaColor::Blue);
        s.add_real_card(
            P0,
            "Underworld Breach",
            Zone::Battlefield,
            crate::support::shared_card_db().unwrap(),
        );
        let id = s.add_real_card(
            P0,
            "Gitaxian Probe",
            Zone::Graveyard,
            crate::support::shared_card_db().unwrap(),
        );
        let cards = (0..3)
            .map(|_| s.add_land_to_graveyard(P0, "Island").id())
            .collect();
        let mut r = s.build();
        announce(&mut r, id, CastPaymentMode::Auto);
        if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
        }
        assert!(
            matches!(r.state().waiting_for, WaitingFor::PhyrexianPayment { .. }),
            "{}",
            r.waiting_for_kind()
        );
        r.act(GameAction::SubmitPhyrexianChoices {
            choices: vec![choice],
        })
        .unwrap();
        assert_eq!(r.state().objects[&island].tapped, tapped);
        exile(&mut r, id, cards, u32::from(tapped));
        assert_eq!(r.life(P0), life);
    }
}

/// Casts Dismember ({1}{B/P}{B/P}) from `zone` with `sources` untapped and automatic
/// payment, and pays life for both symbols. Returns the sources.
fn dismember_for_life(
    life: i32,
    zone: Zone,
    sources: &[&str],
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.with_life(P0, life);
    let sources = sources
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    if zone == Zone::Graveyard {
        s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
        for _ in 0..3 {
            s.add_land_to_graveyard(P0, "Island");
        }
    }
    // "Spells your opponents cast that target this creature cost an additional 3 life to cast."
    let creature = if zone == Zone::Hand {
        "Terror of the Peaks"
    } else {
        "Grizzly Bears"
    };
    s.add_real_card(P1, creature, Zone::Battlefield, db);
    let id = s.add_real_card(P0, "Dismember", zone, db);
    let mut r = s.build();
    announce(&mut r, id, CastPaymentMode::Auto);
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.choose_first_legal_target().unwrap();
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::PhyrexianPayment { .. }),
        "{}",
        r.waiting_for_kind()
    );
    assert_eq!(r.life(P0), life);
    r.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![ShardChoice::PayLife; 2],
    })
    .unwrap();
    (r, id, sources)
}

#[test]
fn an_added_life_cost_taps_only_for_the_mana_that_life_leaves() {
    let lands = ["Island", "Swamp", "Swamp"];
    let (r, id, lands) = dismember_for_life(20, Zone::Hand, &lands);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().stack.iter().any(|entry| entry.id == id));
    let tapped = lands.iter().filter(|id| r.state().objects[id].tapped);
    assert_eq!(tapped.count(), 1);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(r.life(P0), 20 - 3 - 4);
}

#[test]
fn an_added_life_cost_keeps_the_life_it_needs() {
    // Ancient Tomb "deals 2 damage to you", which would leave 6 of 8 life for the 4 that
    // the symbols take and the 3 of Terror of the Peaks.
    let (r, id, sources) = dismember_for_life(8, Zone::Hand, &["Ancient Tomb", "Black Lotus"]);
    assert!(r.state().stack.iter().any(|entry| entry.id == id));
    assert!(!r.state().objects[&sources[0]].tapped);
    assert_eq!(r.life(P0), 8 - 3 - 4);
}

#[test]
fn an_added_life_cost_taps_one_source_that_costs_life() {
    // Mana Confluence: "{T}, Pay 1 life: Add one mana of any color." Three of them would
    // leave 7 of 10 life, all of which the symbols and Terror of the Peaks take.
    let (r, id, sources) = dismember_for_life(10, Zone::Hand, &["Mana Confluence"; 3]);
    assert!(r.state().stack.iter().any(|entry| entry.id == id));
    let tapped = sources.iter().filter(|id| r.state().objects[id].tapped);
    assert_eq!(tapped.count(), 1);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(r.life(P0), 10 - 1 - 3 - 4);
}

#[test]
fn escape_taps_only_for_the_mana_that_life_leaves() {
    for sources in [&["Island"][..], &["Island", "Swamp", "Swamp"]] {
        let (mut r, id, lands) = dismember_for_life(20, Zone::Graveyard, sources);
        let tapped = lands.iter().filter(|id| r.state().objects[id].tapped);
        assert_eq!(tapped.count(), 1, "{sources:?}");
        let cards = r.state().players[0].graveyard.iter().copied();
        let cards = cards.filter(|card| *card != id).collect();
        exile(&mut r, id, cards, 1);
        assert_eq!(r.life(P0), 16);
    }
}

#[test]
fn escape_sacrifices_a_source_that_nothing_else_replaces() {
    let (r, _, petal) = dismember_for_life(20, Zone::Graveyard, &["Lotus Petal"]);
    assert!(matches!(r.state().waiting_for, WaitingFor::PayCost { .. }));
    assert_eq!(r.state().objects[&petal[0]].zone, Zone::Graveyard);
    assert_eq!(r.life(P0), 16);
}

#[test]
fn escape_keeps_the_life_that_was_elected() {
    // Phyrexian Metamorph is {3}{U/P}. For the {1} that is left, auto-tap would prefer
    // Ancient Tomb, which "deals 2 damage to you", to sacrificing Black Lotus. At 3 life
    // that would leave too little for {U/P}, and at 4 life none.
    let db = crate::support::shared_card_db().unwrap();
    for life in [3, 4] {
        let mut s = board(&[ManaType::Colorless; 2]);
        s.with_life(P0, life);
        let [_, tomb, lotus] = ["Underworld Breach", "Ancient Tomb", "Black Lotus"]
            .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db));
        let id = s.add_real_card(P0, "Phyrexian Metamorph", Zone::Graveyard, db);
        let cards: Vec<_> = (0..3)
            .map(|_| s.add_land_to_graveyard(P0, "Island").id())
            .collect();
        let mut r = s.build();
        announce(&mut r, id, CastPaymentMode::Auto);
        r.act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        })
        .unwrap();
        assert_eq!(r.state().objects[&lotus].zone, Zone::Graveyard);
        assert!(!r.state().objects[&tomb].tapped);
        r.act(GameAction::SelectCards {
            cards: cards.clone(),
        })
        .unwrap();
        assert!(r.state().stack.iter().any(|entry| entry.id == id));
        assert!(cards
            .iter()
            .all(|card| r.state().objects[card].zone == Zone::Exile));
        assert_eq!(r.life(P0), life - 2);
    }
}

fn pyre(s: &mut GameScenario) -> ObjectId {
    s.add_creature(P1, "Grizzly Bears", 2, 2);
    let oracle = "As an additional cost to cast this spell, exile X cards from your graveyard.\nHarvest Pyre deals X damage to target creature.";
    s.add_spell_to_hand_from_oracle(P0, "Harvest Pyre", true, oracle)
        .with_mana_cost(cost(1, &[ManaCostShard::Red]))
        .id()
}

fn announce_pyre(r: &mut GameRunner, id: ObjectId, x: u32) {
    announce(r, id, CastPaymentMode::Manual);
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.choose_first_legal_target().unwrap();
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::ChooseX { value: x }).unwrap();
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.choose_first_legal_target().unwrap();
    }
}

#[test]
fn harvest_pyre_exiles_announced_count_after_mana() {
    let mut s = board(&[ManaType::Red; 2]);
    let cards = (0..3)
        .map(|_| s.add_land_to_graveyard(P0, "Mountain").id())
        .collect();
    let id = pyre(&mut s);
    let mut r = s.build();
    announce_pyre(&mut r, id, 3);
    confirm(&mut r);
    exile(&mut r, id, cards, 2);
}

#[test]
fn cryptex_consumes_harvest_pyre_payment() {
    let mut s = board(&[ManaType::Colorless]);
    let (source, card) = evidence_board(&mut s);
    let id = pyre(&mut s);
    let mut r = s.build();
    announce_pyre(&mut r, id, 1);
    spend_evidence_for_mana(&mut r, id, source, card, ManaType::Red);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
}

#[test]
fn force_of_will_pitch_filters_hand_and_pays_once() {
    let mut s = board(&[]);
    let target = s.add_real_card(
        P0,
        "Memnite",
        Zone::Hand,
        crate::support::shared_card_db().unwrap(),
    );
    let id = s.add_real_card(
        P0,
        "Force of Will",
        Zone::Hand,
        crate::support::shared_card_db().unwrap(),
    );
    let blue = s.add_real_card(
        P0,
        "Opt",
        Zone::Hand,
        crate::support::shared_card_db().unwrap(),
    );
    let red = s.add_real_card(
        P0,
        "Lightning Bolt",
        Zone::Hand,
        crate::support::shared_card_db().unwrap(),
    );
    let mut r = s.build();
    announce(&mut r, target, CastPaymentMode::Auto);
    assert_eq!(r.state().objects[&target].zone, Zone::Stack);
    announce_force(&mut r, id, CastPaymentMode::Auto);
    exile(&mut r, id, vec![blue], 0);
    assert_eq!(r.life(P0), 19);
    assert_eq!(r.state().objects[&red].zone, Zone::Hand);
}

#[test]
fn skaab_ruinator_exiles_only_creatures() {
    let mut s = board(&[ManaType::Blue; 3]);
    let cards = (0..3)
        .map(|_| s.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2).id())
        .collect();
    s.add_land_to_graveyard(P0, "Island");
    let id = skaab(&mut s);
    let mut r = s.build();
    announce(&mut r, id, CastPaymentMode::Manual);
    confirm(&mut r);
    exile(&mut r, id, cards, 3);
}

// CR 118.3 + CR 734.1: no ordering of 65 life payments can replace
// escape material spent on Cryptex. Trying each position would exceed
// the 4,096-leg search budget before the spell could be reversed.
#[test]
fn repeated_taxes_cannot_rescue_an_impossible_escape() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Colorless; 129]);
    s.with_life(P0, 200);
    s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let (source, card) = evidence_board(&mut s);
    for _ in 0..2 {
        s.add_real_card(P0, "Island", Zone::Graveyard, db);
    }
    let targets: Vec<_> = (0..65)
        .map(|_| s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db))
        .collect();
    let id = s.add_real_card(P0, "Fireball", Zone::Graveyard, db);
    let mut r = s.build();
    announce(&mut r, id, CastPaymentMode::Manual);
    r.act(GameAction::ChooseX { value: 65 }).unwrap();
    for &t in &targets {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(t)),
        })
        .unwrap();
    }
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.act(GameAction::ChooseTarget { target: None }).unwrap();
    }
    r.act(GameAction::DistributeAmong {
        distribution: targets.iter().map(|&t| (TargetRef::Object(t), 1)).collect(),
    })
    .unwrap();
    assert_eq!(
        r.state()
            .pending_cast
            .as_ref()
            .unwrap()
            .unpaid_spell_costs
            .len(),
        66
    );
    spend_evidence_for_mana(&mut r, id, source, card, ManaType::Red);
    assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    assert_eq!(r.life(P0), 200);
    assert_eq!(r.state().players[0].mana_pool.total(), 130);
}

#[test]
fn fireball_pays_each_target_tax_once() {
    let mut s = board(&[ManaType::Red; 12]);
    let targets: Vec<_> = (0..6)
        .map(|_| {
            s.add_real_card(
                P1,
                "Terror of the Peaks",
                Zone::Battlefield,
                crate::support::shared_card_db().unwrap(),
            )
        })
        .collect();
    let id = s.add_real_card(
        P0,
        "Fireball",
        Zone::Hand,
        crate::support::shared_card_db().unwrap(),
    );
    let mut r = s.build();
    announce(&mut r, id, CastPaymentMode::Auto);
    r.act(GameAction::ChooseX { value: 6 }).unwrap();
    for &t in &targets {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(t)),
        })
        .unwrap();
    }
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.act(GameAction::ChooseTarget { target: None }).unwrap();
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::DistributeAmong { .. }),
        "{}",
        r.waiting_for_kind()
    );
    let events = r
        .act(GameAction::DistributeAmong {
            distribution: targets.iter().map(|&t| (TargetRef::Object(t), 1)).collect(),
        })
        .unwrap()
        .events;
    completed(&r, &events, id, 12);
    assert_eq!(r.life(P0), 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                GameEvent::LifeChanged {
                    player_id: P0,
                    amount: -3,
                    ..
                }
            ))
            .count(),
        6
    );
}

fn confluence_red(r: &mut GameRunner, source: ObjectId) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
    let red = actions[&source]
        .iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.mana_type == ManaType::Red)
        })
        .unwrap();
    r.act(red.clone()).unwrap();
    assert!(r.state().objects[&source].tapped);
}

// CR 734.1: the shuffle belongs to the mana ability. The later mana
// expenditure and escape payment belong to the abandoned spell.
#[test]
fn payment_reversal_after_shuffle_and_exile_prompt() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Black, ManaType::Colorless]);
    s.with_life(P0, 3);
    let spell = s.add_real_card(P0, "Fumarole", Zone::Graveyard, db);
    let fuel: Vec<_> = (0..3)
        .map(|_| s.add_real_card(P0, "Island", Zone::Graveyard, db))
        .collect();
    s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    s.add_real_card(P0, "Island", Zone::Library, db);
    let altar = s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let colossus = s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    // Keep a life-loss replacement on the board so settlement must check
    // individual payments. Bloodletter affects only opponents, so the
    // caster still loses exactly one life to Confluence.
    let creature = s.add_real_card(P0, "Bloodletter of Aclazotz", Zone::Battlefield, db);
    s.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let land = s.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let confluence = s.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db);
    s.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    for id in [creature, land] {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        })
        .unwrap();
    }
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
        matches!(&r.state().waiting_for, WaitingFor::PayCost {player:P0,choices,..} if choices.contains(&colossus))
    );
    r.act(GameAction::SelectCards {
        cards: vec![colossus],
    })
    .unwrap();
    let library = r.state().players[0].library.clone();
    assert!(library.contains(&colossus));
    confluence_red(&mut r, confluence);
    let pool = r.state().players[0].mana_pool.clone();
    assert_eq!(pool.total(), 5);
    assert_eq!(r.life(P0), 2);
    confirm(&mut r);
    let WaitingFor::PayCost {
        player: P0,
        count: 3,
        choices,
        resume: CostResume::SpellCost { spell: pending, .. },
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected escape payment, got {}", r.waiting_for_kind());
    };
    assert_eq!(pending.object_id, spell);
    assert_eq!(pending.prepaid_actual_mana_spent, Some(5));
    assert_eq!(choices.len(), 3);
    assert!(fuel.iter().all(|id| choices.contains(id)));
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    r = GameRunner::from_state(crate::support::restore(&crate::support::save(&r)).unwrap());
    let events = r
        .act(GameAction::SelectCards {
            cards: fuel.clone(),
        })
        .unwrap()
        .events;
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    for id in fuel.into_iter().chain([spell]) {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        assert!(r.state().players[0].graveyard.contains(&id));
    }
    assert_eq!(r.state().players[0].library, library);
    assert_eq!(r.state().objects[&colossus].zone, Zone::Library);
    assert!(r.state().objects[&confluence].tapped);
    assert_eq!(r.life(P0), 2);
    assert_eq!(r.state().players[0].mana_pool, pool);
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

// CR 118.3 + CR 734.1: 65 + 65 × 3 exceeds 259 in every order.
// Enumerating the 66 possible positions exceeds the payment search budget.
#[test]
fn payment_reversal_mixed_life_shortfall() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Black, ManaType::Colorless]);
    s.with_life(P0, 260);
    let spell = s.add_real_card(P0, "Fire Covenant", Zone::Hand, db);
    let confluence = s.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db);
    s.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let targets: Vec<_> = (0..65)
        .map(|_| s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db))
        .collect();
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::ChooseX { value: 65 }).unwrap();
    for &id in &targets {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        })
        .unwrap();
    }
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.act(GameAction::ChooseTarget { target: None }).unwrap();
    }
    r.act(GameAction::DistributeAmong {
        distribution: targets
            .iter()
            .map(|&id| (TargetRef::Object(id), 1))
            .collect(),
    })
    .unwrap();
    let pending = r.state().pending_cast.as_ref().unwrap();
    let mut amounts: Vec<_> = pending
        .unpaid_spell_costs
        .iter()
        .map(|leg| {
            let AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value },
            } = leg.cost
            else {
                panic!("expected a locked life cost, got {leg:?}");
            };
            value
        })
        .collect();
    amounts.sort_unstable();
    assert_eq!(amounts, [vec![3; 65], vec![65]].concat());
    confluence_red(&mut r, confluence);
    assert_eq!(r.life(P0), 259);
    let pool = r.state().players[0].mana_pool.clone();
    assert_eq!(pool.total(), 3);
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert!(r.state().objects[&confluence].tapped);
    assert_eq!(r.life(P0), 259);
    assert_eq!(r.state().players[0].mana_pool, pool);
}

// CR 601.2g–h + CR 734.1: Defiler pays at declaration, so a failed spell
// is reversed whole: its life comes back and its mana abilities are reversed.
fn defiler_window(mode: CastPaymentMode, fifth: &str) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.with_life(P0, 5);
    s.add_real_card(P0, "Defiler of Flesh", Zone::Battlefield, db);
    let mut lands: Vec<_> = (0..4)
        .map(|_| s.add_real_card(P0, "Swamp", Zone::Battlefield, db))
        .collect();
    let source = s.add_real_card(P0, fifth, Zone::Battlefield, db);
    if fifth == "Mana Confluence" {
        lands.push(source);
    }
    let terror = s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Enslave", Zone::Hand, db);
    let mut r = s.build();
    announce(&mut r, spell, mode);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(terror)),
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::DefilerPayment { .. }
    ));
    r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
    assert_eq!(r.life(P0), 3);
    (r, spell, lands)
}

fn manual_defiler_failure(fifth: &str) {
    let (mut r, spell, lands) = defiler_window(CastPaymentMode::Manual, fifth);
    for land in &lands {
        let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
        let tap = actions[land].iter().find(|action| matches!(action, GameAction::TapLandForMana {selection, ..} if selection.mana_type == ManaType::Black)).unwrap();
        r.act(tap.clone()).unwrap();
    }
    r = GameRunner::from_state(crate::support::restore(&crate::support::save(&r)).unwrap());
    let mut events = confirm(&mut r);
    if lands.len() == 4 {
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::PhyrexianPayment { .. }
        ));
        events.extend(
            r.act(GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayLife],
            })
            .unwrap()
            .events,
        );
    }
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().stack.is_empty() && r.state().pending_cast.is_none());
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert!(lands.iter().all(|id| !r.state().objects[id].tapped));
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(r.life(P0), 5);
    assert_eq!(r.state().players[0].life_lost_this_turn, 0);
}
#[test]
fn defiler_refund_after_swamps() {
    manual_defiler_failure("K'rrik, Son of Yawgmoth");
}
#[test]
fn defiler_refund_after_confluence() {
    manual_defiler_failure("Mana Confluence");
}

fn untouched_fallback(r: &GameRunner, lands: &[ObjectId]) {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "{}",
        r.waiting_for_kind()
    );
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().payment_mode,
        CastPaymentMode::Manual
    );
    assert!(lands.iter().all(|id| !r.state().objects[id].tapped));
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(r.life(P0), 3);
}
#[test]
fn phyrexian_auto_fallback() {
    let (mut r, _, lands) = defiler_window(CastPaymentMode::Auto, "K'rrik, Son of Yawgmoth");
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::PhyrexianPayment { .. }
    ));
    r.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![ShardChoice::PayLife],
    })
    .unwrap();
    untouched_fallback(&r, &lands);
}
#[test]
fn except_sacrificial_auto_fallback() {
    let (r, _, lands) = defiler_window(
        CastPaymentMode::AutoExceptSacrificialMana,
        "Mana Confluence",
    );
    untouched_fallback(&r, &lands);
}

fn convoke_two(r: &mut GameRunner, creatures: [ObjectId; 2]) {
    for object_id in creatures {
        r.act(GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::Colorless,
        })
        .unwrap();
    }
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().payment_mode,
        CastPaymentMode::Auto
    );
}
#[test]
fn escaped_convoke_auto_pass() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Venerated Loxodon", Zone::Graveyard, db);
    let cards = (0..3)
        .map(|_| s.add_land_to_graveyard(P0, "Island").id())
        .collect();
    let creatures = [(); 2].map(|_| s.add_real_card(P0, "Memnite", Zone::Battlefield, db));
    let lands = [(); 3].map(|_| s.add_basic_land(P0, ManaColor::White));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Auto);
    convoke_two(&mut r, creatures);
    confirm(&mut r);
    assert!(lands.iter().all(|id| r.state().objects[id].tapped));
    exile(&mut r, spell, cards, 3);
}
#[test]
fn taxed_convoke_auto_pass_and_ai_continuation() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let terror = s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Stoke the Flames", Zone::Hand, db);
    let creatures = [(); 2].map(|_| s.add_real_card(P0, "Memnite", Zone::Battlefield, db));
    let lands = [(); 2].map(|_| s.add_basic_land(P0, ManaColor::Red));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Auto);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(terror)),
    })
    .unwrap();
    convoke_two(&mut r, creatures);
    assert!(
        engine::ai_support::witness_payment_continuation(r.state(), &GameAction::PassPriority)
            .is_some()
    );
    let events = confirm(&mut r);
    completed(&r, &events, spell, 2);
    assert_eq!(r.life(P0), 17);
    assert!(lands.iter().all(|id| r.state().objects[id].tapped));
}

#[test]
fn filtered_graveyard_exile_failure() {
    let mut s = board(&[ManaType::Blue; 3]);
    let (source, card) = evidence_board(&mut s);
    for _ in 0..2 {
        s.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
        s.add_land_to_graveyard(P0, "Island");
    }
    let id = skaab(&mut s);
    let mut r = s.build();
    announce(&mut r, id, CastPaymentMode::Manual);
    spend_evidence_for_mana(&mut r, id, source, card, ManaType::Blue);
    assert_eq!(r.state().players[0].mana_pool.total(), 4);
}

#[test]
fn filtered_hand_exile_failure() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.add_real_card(P1, "Thalia, Guardian of Thraben", Zone::Battlefield, db);
    let familiar = s.add_real_card(P0, "Skirge Familiar", Zone::Battlefield, db);
    let target = s.add_real_card(P0, "Memnite", Zone::Hand, db);
    let spell = s.add_real_card(P0, "Force of Will", Zone::Hand, db);
    let blue = s.add_real_card(P0, "Opt", Zone::Hand, db);
    let red = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut r = s.build();
    announce(&mut r, target, CastPaymentMode::Auto);
    announce_force(&mut r, spell, CastPaymentMode::Manual);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::ActivateAbility {
        source_id: familiar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::PayCost { player: P0, .. }
    ));
    r.act(GameAction::SelectCards { cards: vec![blue] })
        .unwrap();
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none());
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, target);
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert_eq!(r.state().objects[&red].zone, Zone::Hand);
    assert_eq!(r.state().objects[&blue].zone, Zone::Graveyard);
    assert_eq!(r.life(P0), 20);
    assert_eq!(r.state().players[0].mana_pool.total(), 1);
}

fn announce_force(r: &mut GameRunner, id: ObjectId, mode: CastPaymentMode) {
    announce(r, id, mode);
    if matches!(
        r.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        r.act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .unwrap();
    }
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.choose_first_legal_target().unwrap();
    }
    if matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. }) {
        r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
    }
}

fn skaab(s: &mut GameScenario) -> ObjectId {
    let oracle = "As an additional cost to cast this spell, exile three creature cards from your graveyard.\nFlying\nYou may cast this card from your graveyard.";
    s.add_creature_to_hand_from_oracle(P0, "Skaab Ruinator", 5, 6, oracle)
        .with_mana_cost(cost(1, &[ManaCostShard::Blue; 2]))
        .id()
}

// CR 601.2g–h + CR 734.1: the target imposes three life. Pay a
// declaration cost, then spend one of those three life for mana. The failed
// spell is reversed whole, Mana Confluence's activation included.
fn declaration_failure(name: &str, mana: &[ManaType]) -> (GameRunner, ObjectId) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(mana);
    s.with_life(P0, 3);
    // Leave a legal route beside the target's life tax at declaration.
    // The player deliberately chooses Confluence instead during payment.
    s.add_basic_land(P0, ManaColor::Red);
    let spell = s.add_real_card(P0, name, Zone::Hand, db);
    let terror = s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db);
    let confluence = s.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db);
    let creature = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let pitch = s.add_real_card(P0, "Swords to Plowshares", Zone::Hand, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    for _ in 0..6 {
        let action = match r.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 5 },
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(terror)),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            WaitingFor::BlightChoice { .. } => GameAction::SelectCards {
                cards: vec![creature],
            },
            WaitingFor::PayCost { .. } => GameAction::SelectCards { cards: vec![pitch] },
            WaitingFor::ManaPayment { .. } => break,
            _ => panic!("{}", r.waiting_for_kind()),
        };
        r.act(action).unwrap();
    }
    let paid = if mana.is_empty() {
        assert_eq!(
            r.state().objects[&creature]
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1),
            Some(&1)
        );
        creature
    } else {
        assert_eq!(r.state().objects[&pitch].zone, Zone::Exile);
        pitch
    };
    confluence_red(&mut r, confluence);
    assert_eq!(r.life(P0), 2);
    confirm(&mut r);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().stack.is_empty() && r.state().pending_cast.is_none());
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert!(!r.state().objects[&confluence].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), mana.len());
    assert_eq!(r.life(P0), 3);
    assert_eq!(r.state().players[0].life_lost_this_turn, 0);
    (r, paid)
}

#[test]
fn declaration_blight_refund() {
    let (r, creature) = declaration_failure("Cinder Strike", &[]);
    assert!(r.state().objects[&creature]
        .counters(Reader::Outside)
        .is_empty());
}

#[test]
fn declaration_exile_refund() {
    let (r, pitch) = declaration_failure("March of Otherworldly Light", &[ManaType::White; 5]);
    assert_eq!(r.state().objects[&pitch].zone, Zone::Hand);
    assert!(r.state().players[0].hand.contains(&pitch));
}

// CR 601.2g: a pass that the automatic payer cannot complete is judged on
// the payer's own activations. It keeps the window and taps nothing.
fn rejected_auto_pass(r: &mut GameRunner, creatures: [ObjectId; 2], unused: [ObjectId; 2]) {
    convoke_two(r, creatures);
    let pool = r.state().players[0].mana_pool.clone();
    let error = r.act(GameAction::PassPriority).unwrap_err();
    assert!(
        format!("{error:?}").contains("Cannot pay mana cost"),
        "{error:?}"
    );
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().payment_mode,
        CastPaymentMode::Auto
    );
    assert!(creatures.iter().all(|id| r.state().objects[id].tapped));
    assert!(unused.iter().all(|id| !r.state().objects[id].tapped));
    assert_eq!(r.state().players[0].mana_pool, pool);
}
#[test]
fn short_escaped_convoke_auto_pass_keeps_window() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    crate::support::add_breach(&mut s);
    let spell = s.add_real_card(P0, "Venerated Loxodon", Zone::Graveyard, db);
    let creatures = [(); 2].map(|_| s.add_real_card(P0, "Memnite", Zone::Battlefield, db));
    let lands = [(); 2].map(|_| s.add_basic_land(P0, ManaColor::White));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Auto);
    rejected_auto_pass(&mut r, creatures, lands);
}

// CR 702.51a: an untapped creature can still pay for a convoke spell, so
// a short pass is retryable with or without a cost waiting for settlement.
#[test]
fn short_convoke_pass_without_lands_keeps_window() {
    let db = crate::support::shared_card_db().unwrap();
    for breach in [false, true] {
        let mut s = board(&[]);
        if breach {
            crate::support::add_breach(&mut s);
        }
        let zone = if breach { Zone::Graveyard } else { Zone::Hand };
        let spell = s.add_real_card(P0, "Venerated Loxodon", zone, db);
        let creatures = [(); 4].map(|_| s.add_real_card(P0, "Memnite", Zone::Battlefield, db));
        let white = s.add_real_card(P0, "Savannah Lions", Zone::Battlefield, db);
        let mut r = s.build();
        announce(&mut r, spell, CastPaymentMode::Auto);
        rejected_auto_pass(
            &mut r,
            [creatures[0], creatures[1]],
            [creatures[2], creatures[3]],
        );
        assert_eq!(r.state().pending_cast.as_ref().unwrap().object_id, spell);
        for (object_id, mana_type) in [
            (creatures[2], ManaType::Colorless),
            (creatures[3], ManaType::Colorless),
            (white, ManaType::White),
        ] {
            r.act(GameAction::TapForConvoke {
                object_id,
                mana_type,
            })
            .unwrap();
        }
        let events = confirm(&mut r);
        if breach {
            assert!(matches!(r.state().waiting_for, WaitingFor::PayCost { .. }));
        } else {
            completed(&r, &events, spell, 0);
        }
    }
}

// CR 702.126a + CR 734.1: an artifact tapped for improvise paid part of the
// cost, so a failed spell untaps it. The whole cast is reversed.
#[test]
fn improvise_taps_are_undone_when_a_later_cost_fails() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.with_life(P0, 3);
    let terror = s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Bottle-Cap Blast", Zone::Hand, db);
    // The Mountain makes the spell payable. Mana Confluence is the wrong source.
    let mountain = s.add_basic_land(P0, ManaColor::Red);
    let confluence = s.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db);
    let artifacts = [(); 4].map(|_| s.add_real_card(P0, "Ornithopter", Zone::Battlefield, db));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(terror)),
    })
    .unwrap();
    for object_id in artifacts {
        r.act(GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::Colorless,
        })
        .unwrap();
    }
    assert!(artifacts.iter().all(|id| r.state().objects[id].tapped));
    let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
    let red = actions[&confluence]
        .iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.mana_type == ManaType::Red)
        })
        .unwrap();
    r.act(red.clone()).unwrap();
    assert_eq!(r.life(P0), 2);
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert!(artifacts.iter().all(|id| !r.state().objects[id].tapped));
    assert!(!r.state().objects[&confluence].tapped && !r.state().objects[&mountain].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(r.life(P0), 3);
}

// CR 601.2h + CR 734.1: the automatic payment spends mana and then asks for
// the evidence. Taking Griselbrand with a land leaves too few cards for
// escape, so the cast is reversed whole: Defiler's life comes back and the
// engine's own land taps are reversed.
#[test]
fn defiler_life_is_refunded_when_a_later_prompt_starves_escape() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let lands = crate::support::add_breach(&mut s);
    s.add_real_card(P0, "Defiler of Dreams", Zone::Battlefield, db);
    let islands = [(); 3].map(|_| s.add_basic_land(P0, ManaColor::Blue));
    let big = s
        .add_creature_to_graveyard(P0, "Griselbrand", 7, 7)
        .with_mana_cost(cost(4, &[ManaCostShard::Black; 4]))
        .id();
    let oracle = "As an additional cost to cast this spell, you may collect evidence 6. (Exile cards with total mana value 6 or greater from your graveyard.)\nFlying\nWhen this creature enters, tap target creature. If evidence was collected, put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)";
    let spell = s
        .add_creature_to_graveyard(P0, "Crimestopper Sprite", 2, 2)
        .from_oracle_text(oracle)
        .with_mana_cost(cost(2, &[ManaCostShard::Blue]))
        .id();
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Auto);
    for prompt in ["DefilerPayment", "OptionalCostChoice"] {
        assert_eq!(r.waiting_for_kind(), prompt);
        r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
    }
    assert_eq!(r.life(P0), 18);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::CollectEvidenceChoice { .. }
        ),
        "{}",
        r.waiting_for_kind()
    );
    assert!(islands.iter().any(|id| r.state().objects[id].tapped));
    let error = r
        .act(GameAction::SelectCards {
            cards: vec![big, lands[0]],
        })
        .unwrap_err();
    assert!(format!("{error:?}").contains("leaves the spell's other costs unpayable"));
    assert_eq!(r.waiting_for_kind(), "CollectEvidenceChoice");
    let events = r.act(GameAction::CancelCast).unwrap().events;
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    for id in [spell, big].into_iter().chain(lands) {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_eq!(r.life(P0), 20);
    assert!(islands.iter().all(|id| !r.state().objects[id].tapped));
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}

// CR 601.2g: this payer taps its non-sacrificial sources before the shard
// choice, and those legal mana abilities stand when the chosen route fails.
// The untouched pool still pays the all-mana route.
#[test]
fn except_sacrificial_taps_stand_across_a_failed_phyrexian_route() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.with_life(P0, 4);
    let terror = s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Dismember", Zone::Hand, db);
    let lands = [(); 3].map(|_| s.add_real_card(P0, "Swamp", Zone::Battlefield, db));
    let mut r = s.build();
    // The only creature is chosen as the target without a prompt.
    announce(&mut r, spell, CastPaymentMode::AutoExceptSacrificialMana);
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().ability.targets,
        [TargetRef::Object(terror)]
    );
    assert!(
        matches!(r.state().waiting_for, WaitingFor::PhyrexianPayment { .. }),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![ShardChoice::PayMana, ShardChoice::PayLife],
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().payment_mode,
        CastPaymentMode::Manual
    );
    assert!(lands.iter().all(|id| r.state().objects[id].tapped));
    assert_eq!((r.life(P0), r.state().players[0].mana_pool.total()), (4, 3));
    confirm(&mut r);
    let events = r
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayMana, ShardChoice::PayMana],
        })
        .unwrap()
        .events;
    completed(&r, &events, spell, 3);
    assert_eq!(r.life(P0), 1);
}

// CR 734.1: a shuffle can't be reversed, so Defiler's earlier life payment
// rules out reversing the whole cast. The spell itself is still reversed.
// Defiler's life stays paid here because it is paid before the mana window.
#[test]
fn library_shuffle_after_an_earlier_payment_does_not_trap_the_cast() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.with_life(P0, 5);
    s.add_real_card(P0, "Defiler of Flesh", Zone::Battlefield, db);
    s.add_real_card(P0, "Island", Zone::Library, db);
    let altar = s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let colossus = s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    let mut lands: Vec<_> = (0..4)
        .map(|_| s.add_real_card(P0, "Swamp", Zone::Battlefield, db))
        .collect();
    lands.push(s.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db));
    let terror = s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Enslave", Zone::Hand, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(terror)),
    })
    .unwrap();
    r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
    assert_eq!(r.life(P0), 3);
    r.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::SelectCards {
        cards: vec![colossus],
    })
    .unwrap();
    for land in &lands {
        let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
        let tap = actions[land]
            .iter()
            .find(|action| {
                matches!(action, GameAction::TapLandForMana { selection, .. }
                    if selection.mana_type == ManaType::Black)
            })
            .unwrap();
        r.act(tap.clone()).unwrap();
    }
    let pool = r.state().players[0].mana_pool.clone();
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert_eq!(r.state().objects[&colossus].zone, Zone::Library);
    assert!(lands.iter().all(|id| r.state().objects[id].tapped));
    assert_eq!(r.state().players[0].mana_pool, pool);
    assert_eq!(r.life(P0), 2);
}

// CR 702.126a + CR 734.1: Darksteel Colossus's shuffle rules out reversing
// the whole cast. The artifacts tapped for improvise paid for the spell, so
// they untap.
#[test]
fn improvise_taps_are_undone_after_a_library_shuffle() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.with_life(P0, 3);
    let terror = s.add_real_card(P1, "Terror of the Peaks", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Bottle-Cap Blast", Zone::Hand, db);
    s.add_real_card(P0, "Island", Zone::Library, db);
    s.add_basic_land(P0, ManaColor::Red);
    let confluence = s.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db);
    let altar = s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let colossus = s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    let artifacts = [(); 2].map(|_| s.add_real_card(P0, "Ornithopter", Zone::Battlefield, db));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(terror)),
    })
    .unwrap();
    for object_id in artifacts {
        r.act(GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::Colorless,
        })
        .unwrap();
    }
    r.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::SelectCards {
        cards: vec![colossus],
    })
    .unwrap();
    confluence_red(&mut r, confluence);
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert_eq!(r.state().objects[&colossus].zone, Zone::Library);
    assert!(artifacts.iter().all(|id| !r.state().objects[id].tapped));
    assert!(r.state().objects[&confluence].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 3);
    assert_eq!(r.life(P0), 2);
}

// CR 702.132a + CR 734.1: the assisting player's mana pays for the spell, so a
// failed spell gives it back. The caster's own mana ability stands.
#[test]
fn assist_mana_is_refunded_when_a_later_cost_fails() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let fuel = crate::support::add_breach(&mut s);
    let spell = s.add_real_card(P0, "Huddle Up", Zone::Graveyard, db);
    s.add_basic_land(P0, ManaColor::Blue);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let helper_lands = [(); 2].map(|_| s.add_basic_land(P1, ManaColor::Red));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    let mut targets = [P0, P1].into_iter();
    for _ in 0..6 {
        let action = match &r.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: targets.next().map(TargetRef::Player),
            },
            WaitingFor::AssistChoosePlayer { .. } => {
                GameAction::ChooseAssistPlayer { player: Some(P1) }
            }
            WaitingFor::AssistPayment { .. } => GameAction::CommitAssistPayment { generic: 2 },
            _ => break,
        };
        r.act(action).unwrap();
    }
    tender_mana(&mut r, tender, fuel[0], ManaType::Blue);
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert!(helper_lands.iter().all(|id| !r.state().objects[id].tapped));
    assert_eq!(r.state().players[1].mana_pool.total(), 0);
    assert!(r.state().objects[&tender].tapped);
    assert_eq!(r.state().objects[&fuel[0]].zone, Zone::Exile);
    assert_eq!(r.state().players[0].mana_pool.total(), 1);
}

// CR 734.1: each discard would shuffle Darksteel Colossus into the library and
// still leave two cards for escape, which needs three. The answer is rejected
// with its shuffle and the cast is reversed, so the caster isn't stuck.
#[test]
fn library_shuffle_by_the_spells_own_payment_does_not_trap_the_cast() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let fuel = crate::support::add_breach(&mut s);
    s.add_real_card(P0, "Island", Zone::Library, db);
    let spell = s.add_real_card(P0, "Thrill of Possibility", Zone::Graveyard, db);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let altar = s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let sacrificed = s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    let hand = [(); 2].map(|_| s.add_real_card(P0, "Darksteel Colossus", Zone::Hand, db));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    tender_mana(&mut r, tender, fuel[0], ManaType::Red);
    r.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::SelectCards {
        cards: vec![sacrificed],
    })
    .unwrap();
    let pool = r.state().players[0].mana_pool.clone();
    assert_eq!(pool.total(), 3);
    confirm(&mut r);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::PayCost { choices, .. }
            if hand.iter().all(|id| choices.contains(id))),
        "{}",
        r.waiting_for_kind()
    );
    let library = r.state().players[0].library.clone();
    let events = r
        .act(GameAction::SelectCards {
            cards: vec![hand[0]],
        })
        .unwrap()
        .events;
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert!(hand
        .iter()
        .all(|id| r.state().objects[id].zone == Zone::Hand));
    assert_eq!(r.state().players[0].library, library);
    assert_eq!(r.state().objects[&sacrificed].zone, Zone::Library);
    assert!(r.state().objects[&tender].tapped);
    assert_eq!(r.state().players[0].mana_pool, pool);
}

// CR 118.3 + CR 702.66a: Treasure Cruise escapes with seven other cards in the
// graveyard. A card chosen for delve can't also be exiled for escape.
fn delved_cruise(mana: &[ManaType]) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(mana);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Treasure Cruise", Zone::Graveyard, db);
    let fuel: Vec<_> = (0..7)
        .map(|_| s.add_real_card(P0, "Island", Zone::Graveyard, db))
        .collect();
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    for &object_id in &fuel[..4] {
        r.act(GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::Colorless,
        })
        .unwrap();
    }
    (r, spell, fuel, tender)
}
#[test]
fn escape_offers_only_cards_not_chosen_for_delve() {
    let (mut r, spell, fuel, _) = delved_cruise(&[
        ManaType::Blue,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    confirm(&mut r);
    exile(&mut r, spell, fuel[4..].to_vec(), 4);
    assert!(fuel
        .iter()
        .all(|id| r.state().objects[id].zone == Zone::Exile));
}
#[test]
fn delve_that_starves_escape_reverses_before_the_prompt() {
    let (mut r, spell, fuel, tender) = delved_cruise(&[ManaType::Colorless; 3]);
    assert!(r
        .act(GameAction::TapForConvoke {
            object_id: fuel[4],
            mana_type: ManaType::Colorless,
        })
        .is_err());
    tender_mana(&mut r, tender, fuel[4], ManaType::Blue);
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    // CR 734.1: the legal mana ability stands. Only the spell's payments reverse.
    for id in fuel.iter().chain([&spell]).filter(|&&id| id != fuel[4]) {
        assert_eq!(r.state().objects[id].zone, Zone::Graveyard);
    }
    assert!(r.state().objects[&tender].tapped);
    assert_eq!(r.state().objects[&fuel[4]].zone, Zone::Exile);
    assert_eq!(r.state().players[0].mana_pool.total(), 4);
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Blue),
        1
    );
}

// CR 702.51a + CR 734.1: the convoke tap is an earlier payment, so the whole
// cast is reversed, Molt Tender's ability included, once the discard that would
// shuffle Darksteel Colossus is rejected.
#[test]
fn library_shuffle_by_the_spells_own_payment_reverses_a_convoked_cast() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let fuel = crate::support::add_breach(&mut s);
    s.add_real_card(P0, "Island", Zone::Library, db);
    let spell = s.add_real_card(P0, "Thrill of Possibility", Zone::Graveyard, db);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    s.add_real_card(P0, "Caetus, Sea Tyrant of Segovia", Zone::Battlefield, db);
    // The Mountain makes the cast payable. Molt Tender is the wrong source.
    s.add_basic_land(P0, ManaColor::Red);
    let memnite = s.add_real_card(P0, "Memnite", Zone::Battlefield, db);
    let hand = [(); 2].map(|_| s.add_real_card(P0, "Darksteel Colossus", Zone::Hand, db));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    tender_mana(&mut r, tender, fuel[0], ManaType::Red);
    r.act(GameAction::TapForConvoke {
        object_id: memnite,
        mana_type: ManaType::Colorless,
    })
    .unwrap();
    confirm(&mut r);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::PayCost { choices, .. }
            if hand.iter().all(|id| choices.contains(id))),
        "{}",
        r.waiting_for_kind()
    );
    let library = r.state().players[0].library.clone();
    r.act(GameAction::SelectCards {
        cards: vec![hand[0]],
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    for id in fuel.iter().chain([&spell]) {
        assert_eq!(r.state().objects[id].zone, Zone::Graveyard);
    }
    assert!(hand
        .iter()
        .all(|id| r.state().objects[id].zone == Zone::Hand));
    assert!(!r.state().objects[&memnite].tapped && !r.state().objects[&tender].tapped);
    assert_eq!(r.state().players[0].library, library);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}

#[test]
fn mana_window_escape_delve_x() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    for _ in 0..6 {
        s.add_basic_land(P0, ManaColor::Black);
    }
    s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Empty the Pits", Zone::Graveyard, db);
    let fuel: Vec<_> = (0..7)
        .map(|_| s.add_real_card(P0, "Island", Zone::Graveyard, db))
        .collect();
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Auto);
    let WaitingFor::ChooseXValue { max, .. } = r.state().waiting_for else {
        panic!("{}", r.waiting_for_kind())
    };
    assert_eq!(max, 3);
    r.act(GameAction::ChooseX { value: 3 }).unwrap();
    for &object_id in &fuel[..4] {
        r.act(GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::Colorless,
        })
        .unwrap();
    }
    confirm(&mut r);
    exile(&mut r, spell, fuel[4..].to_vec(), 6);
}

// CR 601.2h + CR 702.66a: the sacrifice frees one of the three cards for delve.
#[test]
fn delve_counts_a_card_the_spell_will_sacrifice() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Black]);
    let fuel = crate::support::add_breach(&mut s);
    s.add_real_card(P0, "Teval, Arbiter of Virtue", Zone::Battlefield, db);
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Altar's Reap", Zone::Graveyard, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::SelectCards { cards: vec![bear] })
        .unwrap();
    assert!(r.state().is_delve_selectable(P0, fuel[0]));
    r.act(GameAction::TapForConvoke {
        object_id: fuel[0],
        mana_type: ManaType::Colorless,
    })
    .unwrap();
    assert!(!r.state().is_delve_selectable(P0, fuel[1]));
    confirm(&mut r);
    exile(&mut r, spell, vec![fuel[1], fuel[2], bear], 1);
    assert_eq!(r.state().objects[&fuel[0]].zone, Zone::Exile);
}

fn spite_with_borrowed_tenders(hand_card: &str) -> (GameRunner, ObjectId, [ObjectId; 3]) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let breach = s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let tenders = [(); 3].map(|_| s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db));
    let hand = s.add_real_card(P0, hand_card, Zone::Hand, db);
    let spell = s.add_real_card(P0, "Kaervek's Spite", Zone::Graveyard, db);
    let fuel = [(); 3].map(|_| s.add_real_card(P0, "Island", Zone::Graveyard, db));
    let mut r = s.build();
    // Two borrowed Tenders go to their owner's graveyard.
    for id in &tenders[1..] {
        r.state_mut().objects.get_mut(id).unwrap().owner = P1;
    }
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.choose_first_legal_target().unwrap();
    for (tender, island) in tenders.into_iter().zip(fuel) {
        tender_mana(&mut r, tender, island, ManaType::Black);
    }
    (r, spell, [tenders[0], breach, hand])
}

// CR 404.3 + CR 601.2h: arrange the determined sacrifice and pay the
// whole-hand discard. All three cards can then pay for escape.
#[test]
fn escape_uses_determined_sacrifices_and_whole_hand() {
    let (mut r, spell, [tender, breach, hand]) = spite_with_borrowed_tenders("Island");
    confirm(&mut r);
    let WaitingFor::PayCost {
        choices, count: 2, ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected sacrifice arrangement, got {}",
            r.waiting_for_kind()
        );
    };
    assert!(choices.contains(&tender) && choices.contains(&breach));
    let mut r = GameRunner::from_state(crate::support::restore(&crate::support::save(&r)).unwrap());
    r.act(GameAction::SelectCards {
        cards: vec![tender, breach],
    })
    .unwrap();
    let cards = vec![tender, breach, hand];
    let WaitingFor::PayCost {
        choices, count: 3, ..
    } = &r.state().waiting_for
    else {
        panic!("expected escape, got {}", r.waiting_for_kind());
    };
    assert!(cards.iter().all(|id| choices.contains(id)));
    let events = r.act(GameAction::SelectCards { cards }).unwrap().events;
    completed(&r, &events, spell, 3);
    for id in [tender, breach, hand] {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
}

// CR 601.2h: Teval gives Thrill of Possibility delve. The costs can be paid in
// any order, so the discarded card can be the third card exiled for escape.
#[test]
fn delve_counts_a_card_the_spell_will_discard() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Red]);
    let fuel = crate::support::add_breach(&mut s);
    s.add_real_card(P0, "Teval, Arbiter of Virtue", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Thrill of Possibility", Zone::Graveyard, db);
    let discarded = s.add_real_card(P0, "Island", Zone::Hand, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::TapForConvoke {
        object_id: fuel[0],
        mana_type: ManaType::Colorless,
    })
    .unwrap();
    confirm(&mut r);
    for _ in 0..2 {
        let WaitingFor::PayCost { choices, count, .. } = &r.state().waiting_for else {
            break;
        };
        assert!(!choices.contains(&fuel[0]));
        let cards = choices[..*count].to_vec();
        r.act(GameAction::SelectCards { cards }).unwrap();
    }
    assert!(r.state().pending_cast.is_none(), "{}", r.waiting_for_kind());
    assert!(r.state().stack.iter().any(|entry| entry.id == spell));
    for id in fuel.iter().chain([&discarded]) {
        assert_eq!(r.state().objects[id].zone, Zone::Exile);
    }
}

// CR 601.2h + CR 702.66a: delving the Bears leaves eight of the evidence
// ten. The discard isn't paid yet, so delve leaves that to settlement.
#[test]
fn delve_can_rely_on_a_discard_for_evidence() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.add_real_card(P0, "Teval, Arbiter of Virtue", Zone::Battlefield, db);
    s.add_real_card(P0, "Conspiracy Unraveler", Zone::Battlefield, db);
    s.add_real_card(P0, "Sphere of Resistance", Zone::Battlefield, db);
    let crusher = s.add_real_card(P0, "Ulamog's Crusher", Zone::Graveyard, db);
    let fuel = s.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let discard = s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let spell = s.add_real_card(P0, "Thrill of Possibility", Zone::Hand, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    let WaitingFor::OptionalCostChoice {
        cost: engine::types::ability::AdditionalCost::Choice(costs),
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected the cost choice, got {}", r.waiting_for_kind());
    };
    let index = costs
        .iter()
        .position(|cost| matches!(cost, AbilityCost::CollectEvidence { amount: 10 }))
        .unwrap();
    r.act(GameAction::DecideOptionalCost { index }).unwrap();
    assert!(r.state().is_delve_selectable(P0, fuel));
    r.act(GameAction::TapForConvoke {
        object_id: fuel,
        mana_type: ManaType::Colorless,
    })
    .unwrap();
    let mut events = confirm(&mut r);
    // The other Bears are the only card in hand, so their discard is forced.
    let WaitingFor::CollectEvidenceChoice {
        minimum_mana_value: 10,
        cards,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected evidence, got {}", r.waiting_for_kind());
    };
    assert_eq!(cards, &[crusher, discard]);
    events.extend(
        r.act(GameAction::SelectCards {
            cards: vec![crusher, discard],
        })
        .unwrap()
        .events,
    );
    assert!(r.state().pending_cast.is_none(), "{}", r.waiting_for_kind());
    assert!(r.state().stack.iter().any(|entry| entry.id == spell));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == spell))
            .count(),
        1
    );
    for id in [fuel, crusher, discard] {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
}

// CR 118.3 + CR 701.59a: sixty other cards, three of them worth the evidence.
// Escape takes three lands, so a land can still be chosen for delve.
#[test]
fn delve_reserves_evidence_in_a_large_graveyard() {
    let db = crate::support::shared_card_db().unwrap();
    for bears_first in [true, false] {
        let mut s = board(&[ManaType::Black; 2]);
        s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
        s.add_real_card(P0, "Teval, Arbiter of Virtue", Zone::Battlefield, db);
        let spell = s.add_real_card(P0, "Deadly Cover-Up", Zone::Graveyard, db);
        // The engine currently asks for this card during casting. Oracle makes it an
        // untargeted choice on resolution (CR 115.1a + CR 608.2d).
        s.add_real_card(P1, "Forest", Zone::Graveyard, db);
        let mut names = vec!["Grizzly Bears"; 3];
        names.extend(["Island"; 57]);
        if !bears_first {
            names.reverse();
        }
        let cards: Vec<_> = names
            .iter()
            .map(|name| (*name, s.add_real_card(P0, name, Zone::Graveyard, db)))
            .collect();
        let of = |wanted: &str| -> Vec<ObjectId> {
            cards
                .iter()
                .filter(|(name, _)| *name == wanted)
                .map(|(_, id)| *id)
                .collect()
        };
        let (bears, lands) = (of("Grizzly Bears"), of("Island"));
        let mut r = s.build();
        announce(&mut r, spell, CastPaymentMode::Manual);
        assert_eq!(r.waiting_for_kind(), "OptionalCostChoice");
        r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
        assert!(!r.state().is_delve_selectable(P0, bears[0]));
        for &object_id in &lands[..3] {
            r.act(GameAction::TapForConvoke {
                object_id,
                mana_type: ManaType::Colorless,
            })
            .unwrap();
        }
        confirm(&mut r);
        for _ in 0..2 {
            let cards = match &r.state().waiting_for {
                WaitingFor::CollectEvidenceChoice { .. } => bears.clone(),
                WaitingFor::PayCost { .. } => lands[3..6].to_vec(),
                _ => break,
            };
            r.act(GameAction::SelectCards { cards }).unwrap();
        }
        assert!(r.state().pending_cast.is_none(), "{}", r.waiting_for_kind());
        assert!(r.state().stack.iter().any(|entry| entry.id == spell));
    }
}

// CR 601.2g–h + CR 701.59a: after the Tender spends the Bears, a
// discarded Bear supplies both missing points. A discarded Tender needs
// the battlefield Tender as well.
fn discard_funds_evidence(
    name: &str,
    tender_zone: Zone,
    other_hand_card: Option<&str>,
    observer: Option<&str>,
) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let observer = observer.map(|name| s.add_real_card(P0, name, Zone::Battlefield, db));
    let unraveler = s.add_real_card(P0, "Conspiracy Unraveler", Zone::Battlefield, db);
    s.add_real_card(P0, "Sphere of Resistance", Zone::Battlefield, db);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let crusher = s.add_real_card(P0, "Ulamog's Crusher", Zone::Graveyard, db);
    let fuel = s.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let needs_both = tender_zone == Zone::Exile;
    let discard = s.add_real_card(
        P0,
        if needs_both {
            "Molt Tender"
        } else {
            "Grizzly Bears"
        },
        Zone::Hand,
        db,
    );
    let other = other_hand_card.map(|card| s.add_real_card(P0, card, Zone::Hand, db));
    let spell = s.add_real_card(P0, name, Zone::Hand, db);
    let mut r = s.build();
    let mut events = r
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: r.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap()
        .events;
    let mut evidence_announced = false;
    let mut sacrificed = None;
    for _ in 0..3 {
        let action = match &r.state().waiting_for {
            WaitingFor::OptionalCostChoice {
                cost: engine::types::ability::AdditionalCost::Choice(costs),
                ..
            } => {
                let index = costs
                    .iter()
                    .position(|cost| matches!(cost, AbilityCost::CollectEvidence { amount: 10 }))
                    .unwrap();
                evidence_announced = true;
                GameAction::DecideOptionalCost { index }
            }
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: [unraveler, tender].map(TargetRef::Object).to_vec(),
            },
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                choices,
                count: 1,
                ..
            } => {
                assert!(choices.contains(&tender));
                sacrificed = Some(tender);
                GameAction::SelectCards {
                    cards: vec![tender],
                }
            }
            WaitingFor::ManaPayment { .. } => break,
            _ => panic!("unexpected declaration prompt: {}", r.waiting_for_kind()),
        };
        events.extend(r.act(action).unwrap().events);
    }
    assert!(evidence_announced);
    assert_eq!(
        sacrificed,
        (tender_zone != Zone::Battlefield).then_some(tender)
    );
    events.extend(tender_mana(&mut r, tender, fuel, ManaType::Blue));
    assert_eq!(r.state().objects[&discard].zone, Zone::Hand);
    assert_eq!(r.state().players[0].mana_pool.total(), 1);
    events.extend(confirm(&mut r));
    if let Some(other) = other {
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::PayCost {
            kind: PayCostKind::Discard, count: 1, choices, ..
        } if choices == &[discard, other]),
            "{}",
            r.waiting_for_kind()
        );
        events.extend(
            r.act(GameAction::SelectCards {
                cards: vec![discard],
            })
            .unwrap()
            .events,
        );
        assert_eq!(r.state().objects[&other].zone, Zone::Hand);
    }
    let WaitingFor::CollectEvidenceChoice {
        minimum_mana_value: 10,
        cards,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected evidence after discard, got {}",
            r.waiting_for_kind()
        );
    };
    let mut expected = vec![crusher, discard];
    if needs_both {
        expected.push(tender);
    }
    assert_eq!(cards, &expected);
    assert_eq!(r.state().objects[&discard].zone, Zone::Graveyard);
    assert_eq!(
        r.state().objects[&tender].zone,
        if needs_both {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        }
    );
    events.extend(
        r.act(GameAction::SelectCards {
            cards: expected.clone(),
        })
        .unwrap()
        .events,
    );
    completed(&r, &events, spell, 1);
    if let Some(source) = observer {
        assert_eq!(
            r.state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == source
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))
                .count(),
            1
        );
    }
    assert!(!r.state().objects[&island].tapped);
    assert_eq!(r.state().objects[&tender].zone, tender_zone);
    let mut exiled = Vec::new();
    let mut discards = Vec::new();
    let mut sacrifices = Vec::new();
    let mut evidence = 0;
    for event in events {
        match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Graveyard),
                to: Zone::Exile,
                ..
            } => exiled.push(object_id),
            GameEvent::Discarded { object_id, .. } => discards.push(object_id),
            GameEvent::PermanentSacrificed { object_id, .. } => sacrifices.push(object_id),
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::CollectEvidence,
                ..
            } => evidence += 1,
            _ => {}
        }
    }
    assert_eq!(discards, [discard]);
    assert_eq!(sacrifices, sacrificed.as_slice());
    assert_eq!(evidence, 1);
    expected.insert(0, fuel);
    assert_eq!(exiled, expected);
    for id in exiled {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
}

#[test]
fn thrill_of_possibility_discards_to_fund_evidence_after_mana() {
    discard_funds_evidence("Thrill of Possibility", Zone::Battlefield, None, None);
}

#[test]
fn ruthless_disposal_discards_to_fund_evidence_before_sacrifice() {
    discard_funds_evidence("Ruthless Disposal", Zone::Graveyard, None, None);
}

#[test]
fn forced_discard_and_sacrifice_together_fund_evidence() {
    discard_funds_evidence("Ruthless Disposal", Zone::Exile, None, None);
}

#[test]
fn prompted_discard_and_sacrifice_together_fund_evidence() {
    discard_funds_evidence("Ruthless Disposal", Zone::Exile, Some("Island"), None);
}

#[test]
fn prompted_discard_alone_funds_evidence() {
    discard_funds_evidence(
        "Thrill of Possibility",
        Zone::Battlefield,
        Some("Island"),
        None,
    );
}

#[test]
fn forced_discard_trigger_survives_sacrifice_and_evidence_prompt_once() {
    discard_funds_evidence("Ruthless Disposal", Zone::Exile, None, Some("Drake Haven"));
}

// CR 601.2g–h + CR 702.138a: after two mana activations the discard
// supplies one escape card. Only bring the sacrifice forward if needed.
fn escaped_disposal(
    islands: usize,
    bears_at_exile: Zone,
    alternative: Option<&str>,
    discard: (&str, Zone),
) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Colorless; 3]);
    s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Ruthless Disposal", Zone::Graveyard, db);
    let fuel: Vec<_> = (0..islands)
        .map(|_| s.add_real_card(P0, "Island", Zone::Graveyard, db))
        .collect();
    let discarded = s.add_real_card(P0, discard.0, Zone::Hand, db);
    let other = alternative.map(|name| s.add_real_card(P0, name, Zone::Hand, db));
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let tenders = [(); 2].map(|_| s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db));
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::SelectTargets {
        targets: tenders.map(TargetRef::Object).to_vec(),
    })
    .unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice, count: 1, choices, ..
    } if choices.contains(&bears)),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::SelectCards { cards: vec![bears] })
        .unwrap();
    for (tender, &island) in tenders.into_iter().zip(&fuel) {
        tender_mana(&mut r, tender, island, ManaType::Black);
    }
    assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&discarded].zone, Zone::Hand);
    let mut events = confirm(&mut r);
    if let Some(other) = other {
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::PayCost {
            kind: PayCostKind::Discard, count: 1, choices, ..
        } if choices == &[discarded, other]),
            "{}",
            r.waiting_for_kind()
        );
        events.extend(
            r.act(GameAction::SelectCards {
                cards: vec![discarded],
            })
            .unwrap()
            .events,
        );
        assert_eq!(r.state().objects[&other].zone, Zone::Hand);
    }
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast { .. })));
    assert!(
        matches!(
            &r.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone {
                    zone: engine::types::zones::ExileCostSourceZone::Graveyard
                },
                count: 3,
                min_count: 3,
                ..
            }
        ),
        "expected escape, got {}",
        r.waiting_for_kind()
    );
    assert_eq!(r.state().objects[&discarded].zone, discard.1);
    assert_eq!(r.state().objects[&bears].zone, bears_at_exile);
    let mut cards = fuel[2..].to_vec();
    if discard.1 == Zone::Graveyard {
        cards.push(discarded);
    }
    if bears_at_exile == Zone::Graveyard {
        cards.push(bears);
    }
    assert_eq!(cards.len(), 3);
    exile(&mut r, spell, cards, 5);
    if discard.1 == Zone::Library {
        assert_eq!(r.state().objects[&discarded].zone, Zone::Library);
    }
    assert!(fuel
        .iter()
        .all(|id| r.state().objects[id].zone == Zone::Exile));
    assert_eq!(
        r.state().objects[&bears].zone,
        if bears_at_exile == Zone::Graveyard {
            Zone::Exile
        } else {
            Zone::Graveyard
        }
    );
}

#[test]
fn ruthless_disposal_funds_escape_with_discard_and_sacrifice() {
    escaped_disposal(3, Zone::Graveyard, None, ("Island", Zone::Graveyard));
}

#[test]
fn ruthless_disposal_sacrifices_last_when_discard_funds_escape() {
    escaped_disposal(4, Zone::Battlefield, None, ("Island", Zone::Graveyard));
}

#[test]
fn prompted_discard_funds_escape_with_and_without_an_early_sacrifice() {
    escaped_disposal(
        3,
        Zone::Graveyard,
        Some("Swamp"),
        ("Island", Zone::Graveyard),
    );
    escaped_disposal(
        4,
        Zone::Battlefield,
        Some("Swamp"),
        ("Island", Zone::Graveyard),
    );
}

// CR 614.6 + CR 601.2h: the Colossus goes to the library. The Bears
// must now be sacrificed before escape, even with four original Islands.
#[test]
fn replaced_discard_brings_sacrifice_forward_for_escape() {
    for alternative in [None, Some("Swamp")] {
        escaped_disposal(
            4,
            Zone::Graveyard,
            alternative,
            ("Darksteel Colossus", Zone::Library),
        );
    }
}

#[derive(Clone, Copy)]
enum RitesPayment {
    Bears,
    Token,
    RestInPeace,
}

// CR 601.2h + CR 701.21a: after Molt Tender, escape may need the sacrifice.
fn escaped_rites(
    payment: RitesPayment,
    islands: usize,
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Village Rites", Zone::Graveyard, db);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    if matches!(payment, RitesPayment::RestInPeace) {
        s.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    }
    s.add_real_card(P0, "Island", Zone::Library, db);
    let fuel: Vec<_> = (0..islands)
        .map(|_| s.add_real_card(P0, "Island", Zone::Graveyard, db))
        .collect();
    let mut r = s.build();
    if matches!(payment, RitesPayment::Token) {
        r.state_mut().objects.get_mut(&bears).unwrap().is_token = true;
    }
    announce(&mut r, spell, CastPaymentMode::Manual);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::PayCost {
        player: P0, kind: PayCostKind::Sacrifice, choices, count: 1, ..
    } if choices.contains(&bears)),
        "{}",
        r.waiting_for_kind()
    );
    r.act(GameAction::SelectCards { cards: vec![bears] })
        .unwrap();
    tender_mana(&mut r, tender, fuel[0], ManaType::Black);
    assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
    if islands == 3 && !matches!(payment, RitesPayment::Bears) {
        confirm_escape_shortfall(&mut r, spell);
        return (r, spell, bears, fuel);
    }
    let events = confirm(&mut r);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { .. })));
    if matches!(payment, RitesPayment::Bears) {
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e,
                    GameEvent::PermanentSacrificed { object_id, .. } if *object_id == bears
                ))
                .count(),
            1
        );
    }
    (r, spell, bears, fuel)
}

fn rites_escape_prompt() -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let (r, spell, bears, fuel) = escaped_rites(RitesPayment::Bears, 3);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::PayCost {
        player: P0, kind: PayCostKind::ExileFromZone { .. }, choices, count: 3, ..
    } if choices.contains(&bears)),
        "{}",
        r.waiting_for_kind()
    );
    assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);
    (r, spell, vec![fuel[1], fuel[2], bears])
}

#[test]
fn village_rites_sacrifice_pays_for_escape() {
    let (mut r, spell, cards) = rites_escape_prompt();
    exile(&mut r, spell, cards, 1);
}

#[test]
fn village_rites_resumes_escape_after_save() {
    let (r, spell, cards) = rites_escape_prompt();
    let mut restored =
        GameRunner::from_state(crate::support::restore(&crate::support::save(&r)).unwrap());
    exile(&mut restored, spell, cards, 1);
}

// CR 734.1: neither cancellation nor a short payment leaves the sacrifice paid.
fn rites_reversed(r: &GameRunner, spell: ObjectId, bears: ObjectId) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
}

#[test]
fn village_rites_cancel_at_escape_restores_the_sacrifice() {
    let (mut r, spell, cards) = rites_escape_prompt();
    r.act(GameAction::CancelCast).unwrap();
    rites_reversed(&r, spell, cards[2]);
    for id in &cards[..2] {
        assert_eq!(r.state().objects[id].zone, Zone::Graveyard);
    }
}

// CR 111.6 + CR 601.2h: a token or an exiled card adds no escape fuel.
// With a spare Island, escape is paid before the sacrifice.
fn rites_without_new_fuel(payment: RitesPayment) {
    let (r, spell, bears, _) = escaped_rites(payment, 3);
    rites_reversed(&r, spell, bears);
    let (mut r, spell, bears, fuel) = escaped_rites(payment, 4);
    assert!(r.state().battlefield.contains(&bears));
    exile(&mut r, spell, fuel[1..].to_vec(), 1);
    if matches!(payment, RitesPayment::RestInPeace) {
        assert_eq!(r.state().objects[&bears].zone, Zone::Exile);
    }
}

#[test]
fn village_rites_token_cannot_fund_escape() {
    rites_without_new_fuel(RitesPayment::Token);
}

#[test]
fn village_rites_rest_in_peace_cannot_fund_escape() {
    rites_without_new_fuel(RitesPayment::RestInPeace);
}

// CR 616.1 + CR 601.2h: the sacrifice replacement follows the paid escape exile.
#[test]
fn village_rites_resumes_a_saved_sacrifice_replacement_after_escape() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Black]);
    let fuel = crate::support::add_breach(&mut s);
    let rest = s.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    let colossus = s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Village Rites", Zone::Graveyard, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::SelectCards {
        cards: vec![colossus],
    })
    .unwrap();
    confirm(&mut r);
    r.act(GameAction::SelectCards {
        cards: fuel.to_vec(),
    })
    .unwrap();
    assert_eq!(r.waiting_for_kind(), "ReplacementChoice");
    let mut r = GameRunner::from_state(crate::support::restore(&crate::support::save(&r)).unwrap());
    let WaitingFor::ReplacementChoice { candidates, .. } = &r.state().waiting_for else {
        panic!("{}", r.waiting_for_kind());
    };
    let index = candidates.iter().position(|c| c.source_id == rest).unwrap();
    let events = r
        .act(GameAction::ChooseReplacement { index })
        .unwrap()
        .events;
    assert_eq!(r.state().objects[&colossus].zone, Zone::Exile);
    completed(&r, &events, spell, 1);
}

// CR 601.2h + CR 603.10a: Tormod must still see the three cards leave together.
#[test]
fn escape_before_sacrifice_keeps_tormods_trigger() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Black]);
    let fuel = crate::support::add_breach(&mut s);
    let tormod = s.add_real_card(P0, "Tormod, the Desecrator", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Village Rites", Zone::Graveyard, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.act(GameAction::SelectCards {
        cards: vec![tormod],
    })
    .unwrap();
    confirm(&mut r);
    assert_eq!(r.state().objects[&tormod].zone, Zone::Battlefield);
    r.act(GameAction::SelectCards {
        cards: fuel.to_vec(),
    })
    .unwrap();
    assert_eq!(r.state().objects[&tormod].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().stack[1].source_id, tormod);
    r.resolve_top();
    let zombies = r
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let obj = &r.state().objects[*id];
            obj.is_token && obj.tapped && obj.card_types.subtypes.iter().any(|s| s == "Zombie")
        })
        .count();
    assert_eq!(zombies, 1);
}

// CR 734.1: reverse the spell at confirmation. Molt Tender's legal mana
// ability stands and the deferred costs never touch the library.
fn confirm_escape_shortfall(r: &mut GameRunner, spell: ObjectId) {
    let before = r.state().clone();
    let events = confirm(r);
    assert_eq!(r.waiting_for_kind(), "Priority");
    assert!(r.state().pending_cast.is_none() && r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(r.state().battlefield, before.battlefield);
    assert_eq!(r.state().players[0].hand, before.players[0].hand);
    assert_eq!(r.state().players[0].library, before.players[0].library);
    assert_eq!(r.state().rng.high_water(), before.rng.high_water());
    assert_eq!(
        r.state().players[0].mana_pool.total(),
        before.players[0].mana_pool.total()
    );
    for (&id, object) in &before.objects {
        if id != spell {
            assert_eq!(r.state().objects[&id].zone, object.zone);
            assert_eq!(r.state().objects[&id].tapped, object.tapped);
        }
    }
    assert!(!events.iter().any(|e| matches!(
        e,
        GameEvent::PlayerPerformedAction {
            action: PlayerActionKind::ShuffledLibrary,
            ..
        } | GameEvent::PermanentSacrificed { .. }
            | GameEvent::SpellCast { .. }
    )));
}

#[test]
fn escape_shortfall_reverses_before_spite_arrangement() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[ManaType::Black; 2]);
    let fuel = crate::support::add_breach(&mut s);
    s.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
    s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    for _ in 0..2 {
        s.add_real_card(P0, "Island", Zone::Hand, db);
    }
    s.add_real_card(P0, "Island", Zone::Library, db);
    let spell = s.add_real_card(P0, "Kaervek's Spite", Zone::Graveyard, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    r.choose_first_legal_target().unwrap();
    tender_mana(&mut r, tender, fuel[0], ManaType::Black);
    confirm_escape_shortfall(&mut r, spell);
}

// CR 601.2h + CR 614.6: the sacrifices are safe, but the hand cannot
// supply the third card. Check it before asking for sacrifice order.
#[test]
fn escape_checks_whole_hand_replacements_before_sacrifice() {
    let (mut r, spell, _) = spite_with_borrowed_tenders("Darksteel Colossus");
    confirm_escape_shortfall(&mut r, spell);
}

// CR 601.2h + CR 734.1: one card left and one discard can't make three, so
// the discard isn't asked for.
#[test]
fn escape_shortfall_beyond_a_queued_discard_reverses_at_confirmation() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let fuel = crate::support::add_breach(&mut s);
    let tenders = [(); 2].map(|_| s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db));
    for name in ["Island", "Swamp"] {
        s.add_real_card(P0, name, Zone::Hand, db);
    }
    let spell = s.add_real_card(P0, "Thrill of Possibility", Zone::Graveyard, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    for (tender, &card) in tenders.into_iter().zip(&fuel) {
        tender_mana(&mut r, tender, card, ManaType::Red);
    }
    confirm_escape_shortfall(&mut r, spell);
}

fn extract_a_confession(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_hand_from_oracle(P0, "Extract a Confession", false,
        "As an additional cost to cast this spell, you may collect evidence 6.\nEach opponent sacrifices a creature of their choice. If evidence was collected, instead each opponent sacrifices a creature with the greatest power among creatures they control.")
        .with_mana_cost(cost(1, &[ManaCostShard::Black])).id()
}

fn elect_evidence_and_casualty(r: &mut GameRunner, sacrifice: ObjectId) {
    for _ in 0..2 {
        assert_eq!(r.waiting_for_kind(), "OptionalCostChoice");
        r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
        if matches!(
            r.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            }
        ) {
            r.act(GameAction::SelectCards {
                cards: vec![sacrifice],
            })
            .unwrap();
        }
    }
}

// CR 701.59a: two eights cannot pay evidence ten and six separately.
#[test]
fn sacrifice_supplies_a_second_evidence_payment() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    s.add_creature_from_oracle(
        P0,
        "Conspiracy Unraveler",
        6,
        6,
        "Flying\nYou may collect evidence 10 rather than pay the mana cost for spells you cast.",
    );
    s.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let sacrifice = s.add_real_card(P0, "Colossal Dreadmaw", Zone::Battlefield, db);
    let pair = [(); 2].map(|_| s.add_real_card(P0, "Griselbrand", Zone::Graveyard, db));
    let spell = extract_a_confession(&mut s);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    assert_eq!(r.waiting_for_kind(), "OptionalCostChoice");
    r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
    elect_evidence_and_casualty(&mut r, sacrifice);
    if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        confirm(&mut r);
    }
    assert_eq!(r.waiting_for_kind(), "CollectEvidenceChoice");
    assert_eq!(r.state().objects[&sacrifice].zone, Zone::Graveyard);
    for _ in 0..2 {
        let WaitingFor::CollectEvidenceChoice {
            minimum_mana_value, ..
        } = r.state().waiting_for
        else {
            panic!("{}", r.waiting_for_kind())
        };
        let cards = match minimum_mana_value {
            10 => pair.to_vec(),
            6 => vec![sacrifice],
            other => panic!("unexpected evidence {other}"),
        };
        r.act(GameAction::SelectCards { cards }).unwrap();
    }
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    for id in [pair[0], pair[1], sacrifice] {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
}

// CR 701.59a + CR 702.66a: only the six-mana sacrifice can replace Dreadmaw.
#[test]
fn delve_reserves_evidence_with_anhelo() {
    let db = crate::support::shared_card_db().unwrap();
    for name in ["Grizzly Bears", "Colossal Dreadmaw"] {
        let mut s = board(&[ManaType::Black]);
        for name in ["Teval, Arbiter of Virtue", "Anhelo, the Painter"] {
            s.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let sacrifice = s.add_real_card(P0, name, Zone::Battlefield, db);
        let dreadmaw = s.add_real_card(P0, "Colossal Dreadmaw", Zone::Graveyard, db);
        let island = s.add_real_card(P0, "Island", Zone::Graveyard, db);
        let spell = extract_a_confession(&mut s);
        let mut r = s.build();
        announce(&mut r, spell, CastPaymentMode::Manual);
        elect_evidence_and_casualty(&mut r, sacrifice);
        assert_eq!(r.waiting_for_kind(), "ManaPayment");
        assert!(r.state().is_delve_selectable(P0, island));
        let (delved, evidence, remaining) = if name == "Grizzly Bears" {
            assert!(!r.state().is_delve_selectable(P0, dreadmaw));
            (island, dreadmaw, sacrifice)
        } else {
            assert!(r.state().is_delve_selectable(P0, dreadmaw));
            (dreadmaw, sacrifice, island)
        };
        r.act(GameAction::TapForConvoke {
            object_id: delved,
            mana_type: ManaType::Colorless,
        })
        .unwrap();
        confirm(&mut r);
        assert_eq!(r.waiting_for_kind(), "CollectEvidenceChoice");
        r.act(GameAction::SelectCards {
            cards: vec![evidence],
        })
        .unwrap();
        assert_eq!(r.state().objects[&delved].zone, Zone::Exile);
        assert_eq!(r.state().objects[&evidence].zone, Zone::Exile);
        assert_eq!(r.state().objects[&remaining].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    }
}

// CR 702.153a + CR 734.1: neither Colossus may start a replacement choice.
#[test]
fn escape_shortfall_reverses_before_casualty_replacements() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = board(&[]);
    let fuel = crate::support::add_breach(&mut s);
    s.add_real_card(P0, "Island", Zone::Library, db);
    s.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
    s.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let colossi = [(); 2].map(|_| s.add_real_card(P0, "Darksteel Colossus", Zone::Battlefield, db));
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Village Rites", Zone::Graveyard, db);
    let mut r = s.build();
    announce(&mut r, spell, CastPaymentMode::Manual);
    for id in colossi {
        if matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. }) {
            r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
        }
        r.act(GameAction::SelectCards { cards: vec![id] }).unwrap();
    }
    tender_mana(&mut r, tender, fuel[0], ManaType::Black);
    confirm_escape_shortfall(&mut r, spell);
}
