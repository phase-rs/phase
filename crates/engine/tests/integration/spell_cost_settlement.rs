//! CR 601.2g–i: mixed spell costs through announcement, payment and completion.
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, QuantityExpr, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, CostResume, ManaChoice, ShardChoice, StackEntryKind, WaitingFor,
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

// CR 733.1: the spell reverses, while the independent mana ability stands.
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
            .filter(|m| m.color == color)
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
    announce(&mut r, id, CastPaymentMode::Auto);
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
    let oracle = "As an additional cost to cast this spell, exile three creature cards from your graveyard.\nFlying\nYou may cast this card from your graveyard.";
    let id = s
        .add_creature_to_hand_from_oracle(P0, "Skaab Ruinator", 5, 6, oracle)
        .with_mana_cost(cost(1, &[ManaCostShard::Blue; 2]))
        .id();
    let mut r = s.build();
    announce(&mut r, id, CastPaymentMode::Manual);
    confirm(&mut r);
    exile(&mut r, id, cards, 3);
}

// CR 118.3 + CR 733.1: no ordering of 65 life payments can replace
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

// CR 733.1: the shuffle belongs to the mana ability. The later mana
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

// CR 118.3 + CR 733.1: 65 + 65 × 3 exceeds 259 in every order.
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
