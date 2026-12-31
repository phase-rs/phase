//! Printed, keyed one-shot declarations, observed at the wait and finalized spell.
use super::buyback::{assert_binary_answers, keyword_view, optional, pending, project, withheld};
use super::kicker::{
    answer, board, capture, cast, finished, hidden_offer, kicker_with_controller, legacy, offer,
    pool, queue_key, queued, response, select, single, start, typed, zone, BEARS, LION,
};
use super::*;
use engine::types::ability::{
    AdditionalCost, AdditionalCostInstance as Instance, AdditionalCostInstancePayment as Payment,
    AdditionalCostOrigin as Origin, AdditionalCostRepeatability as Repeat, QuantityExpr,
};
use engine::types::game_state::{
    CastingPermissionIndex, CastingVariant, SpellAlternativeCostElection as Election,
    SpellCostSource, StackEntryKind,
};
use engine::types::keywords::{GiftKind, Keyword};
use engine::types::mana::parse_mtgjson_mana_cost as price;

const AGATE: &str = "Agate Instigator";
const VINE: &str = "Iridescent Vinelasher";
const FINCH: &str = "Finch Formation";
const ZINNIA: &str = "Zinnia, Valley's Voice";
const SQUAD: &str = "Arco-Flagellant";

fn prices(ks: &[Keyword]) -> Vec<ManaCost> {
    ks.iter()
        .filter_map(|kw| {
            if let Keyword::Offspring(c) = kw {
                Some(c.clone())
            } else {
                None
            }
        })
        .collect()
}

pub(super) fn presented(r: &GameRunner, id: ObjectId, c: &str) -> Value {
    let state = r.state();
    let (cost, p) = offer(r, id);
    let head = Instance::new(Origin::Offspring, optional(c));
    assert_eq!(queue_key(r, id, Origin::Offspring, 0), head.key());
    assert_eq!(cost, &head.cost);
    assert_eq!(p.additional_cost_queue, [head]);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::OptionalCostChoice {
            gift_kind: None,
            ..
        }
    ));
    assert!(
        p.paying_additional_cost.is_none()
            && !p.additional_cost_decided
            && p.additional_cost_flow.is_none()
    );
    assert!(
        p.declared_mana_additions.is_empty()
            && p.ability.context.additional_cost_payments.is_empty()
    );
    assert!(!p.ability.context.additional_cost_paid);
    assert_eq!(p.ability.context.additional_cost_payment_count, 0);
    assert!(p.ability.targets.is_empty() && !p.deferred_target_selection);
    assert_eq!(p.additional_cost_source, SpellCostSource::Other);
    let o = &state.objects[&id];
    assert_eq!(o.zone, p.origin_zone);
    let face = state
        .card_db
        .as_ref()
        .unwrap()
        .get_face_by_printed_ref(o.printed_ref.as_ref().unwrap())
        .unwrap();
    assert_eq!(face.additional_cost.as_ref(), Some(cost));
    assert_eq!(o.additional_cost.as_ref(), Some(cost));
    for ks in [&face.keywords, &o.keywords, &o.base_keywords] {
        assert_eq!(prices(ks), [price(c)]);
    }
    let mut matches = state.stack.iter().filter(|e| e.id == id);
    let e = matches.next().unwrap();
    assert!(matches.next().is_none());
    assert_eq!((e.controller, e.source_id), (P0, id));
    assert!(
        matches!(e.kind,StackEntryKind::Spell{card_id,ability:None,casting_variant,actual_mana_spent:0} if card_id==p.card_id && casting_variant==p.casting_variant)
    );
    assert_binary_answers(r);
    keyword_view(r, id, c, "Offspring")
}

fn finalized(r: &GameRunner, id: ObjectId, spent: u32, records: &[Payment], costs: &[&str]) {
    if let Some(a) = finished(r, id, &[], spent) {
        assert!(a.targets.is_empty());
    }
    let o = &r.state().objects[&id];
    assert_eq!(o.additional_cost_payments, records);
    assert_eq!(
        prices(&o.cast_spell_keywords),
        costs.iter().map(|c| price(c)).collect::<Vec<_>>()
    );
    assert!(!r.state().objects.values().any(|o| o.is_token));
    legacy(r);
}
fn complete(r: &mut GameRunner, id: ObjectId, c: &str, i: usize, spent: u32) {
    let before = r.state().players[0].mana_pool.total();
    answer(r, i);
    let records = [Payment::new(Origin::Offspring, 1)];
    finalized(r, id, spent, &records[..1 - i], &[c]);
    assert_eq!(
        r.state().players[0].mana_pool.total() + spent as usize,
        before
    );
}

fn spell(name: &str, budget: &str) -> (GameRunner, ObjectId) {
    let (s, id) = board(name, budget);
    (start(s, id), id)
}

#[test]
fn printed_prices() {
    // Prices and text taken independently from AtomicCards. Fund generic with colorless.
    for (name, budget, c, base, text) in [
        (
            "Agate Instigator",
            "CCRR",
            "{1}{R}",
            2,
            "Offspring {1}{R} (You may pay an additional {1}{R} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhenever another creature you control enters, this creature deals 1 damage to each opponent.",
        ),
        (
            "Bushy Bodyguard",
            "CCCG",
            "{2}",
            2,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhen this creature enters, you may forage. If you do, put two +1/+1 counters on it. (To forage, exile three cards from your graveyard or sacrifice a Food.)",
        ),
        (
            "Coruscation Mage",
            "CCCR",
            "{2}",
            2,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhenever you cast a noncreature spell, this creature deals 1 damage to each opponent.",
        ),
        (
            "Darkstar Augur",
            "CCBB",
            "{B}",
            3,
            "Offspring {B} (You may pay an additional {B} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nFlying\nAt the beginning of your upkeep, reveal the top card of your library and put that card into your hand. You lose life equal to its mana value.",
        ),
        (
            "Finch Formation",
            "CCCCCU",
            "{3}",
            3,
            "Offspring {3} (You may pay an additional {3} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nFlying\nWhen this creature enters, target creature you control gains flying until end of turn.",
        ),
        (
            "Flowerfoot Swordmaster",
            "CCW",
            "{2}",
            1,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nValiant — Whenever this creature becomes the target of a spell or ability you control for the first time each turn, Mice you control get +1/+0 until end of turn.",
        ),
        (
            "Fountainport Charmer",
            "CCCG",
            "{2}",
            2,
            "Offspring {2}\nWhen Fountainport Charmer enters, creature cards in your hand perpetually gain \"This spell costs {1} less to cast.\"",
        ),
        (
            "Intrepid Rabbit",
            "CCCW",
            "{1}",
            3,
            "Offspring {1} (You may pay an additional {1} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhen this creature enters, target creature you control gets +1/+1 until end of turn.",
        ),
        (
            "Iridescent Vinelasher",
            "CCB",
            "{2}",
            1,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nLandfall — Whenever a land you control enters, this creature deals 1 damage to target opponent.",
        ),
        (
            "Manifold Mouse",
            "CCCR",
            "{2}",
            2,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nAt the beginning of combat on your turn, target Mouse you control gains your choice of double strike or trample until end of turn.",
        ),
        (
            "Pawpatch Recruit",
            "CCG",
            "{2}",
            1,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nTrample\nWhenever a creature you control becomes the target of a spell or ability an opponent controls, put a +1/+1 counter on target creature you control other than that creature.",
        ),
        (
            "Prosperous Bandit",
            "CCCR",
            "{1}",
            3,
            "Offspring {1} (You may pay an additional {1} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nFirst strike\nWhenever this creature deals combat damage to a player, create that many tapped Treasure tokens.",
        ),
        (
            "Rust-Shield Rampager",
            "CCCCCG",
            "{2}",
            4,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nThis creature can't be blocked by creatures with power 2 or less.",
        ),
        (
            "Splash Lasher",
            "CCCCUU",
            "{1}{U}",
            4,
            "Offspring {1}{U} (You may pay an additional {1}{U} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhen this creature enters, tap up to one target creature and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)",
        ),
        (
            "Starscape Cleric",
            "CCCBB",
            "{2}{B}",
            2,
            "Offspring {2}{B} (You may pay an additional {2}{B} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nFlying\nThis creature can't block.\nWhenever you gain life, each opponent loses 1 life.",
        ),
        (
            "Steampath Charger",
            "CCCR",
            "{2}",
            2,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhen this creature dies, it deals 1 damage to target player.",
        ),
        (
            "Steelburr Champion",
            "CCCWW",
            "{1}{W}",
            3,
            "Offspring {1}{W} (You may pay an additional {1}{W} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nVigilance\nWhenever an opponent casts a noncreature spell, put a +1/+1 counter on this creature.",
        ),
        (
            "Tender Wildguide",
            "CCCG",
            "{2}",
            2,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\n{T}: Add one mana of any color.\n{T}: Put a +1/+1 counter on this creature.",
        ),
        (
            "Thornplate Intimidator",
            "CCCCCCB",
            "{3}",
            4,
            "Offspring {3} (You may pay an additional {3} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhen this creature enters, target opponent loses 3 life unless they sacrifice a nonland permanent of their choice or discard a card.",
        ),
        (
            "Thundertrap Trainer",
            "CCCCCU",
            "{4}",
            2,
            "Offspring {4} (You may pay an additional {4} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhen this creature enters, look at the top four cards of your library. You may reveal a noncreature, nonland card from among them and put it into your hand. Put the rest on the bottom of your library in a random order.",
        ),
        (
            "Warren Warleader",
            "CCCCWW",
            "{2}",
            4,
            "Offspring {2} (You may pay an additional {2} as you cast this spell. If you do, when this creature enters, create a 1/1 token copy of it.)\nWhenever you attack, choose one —\n• Create a 1/1 white Rabbit creature token that's tapped and attacking.\n• Attacking creatures you control get +1/+1 until end of turn.",
        ),
    ]{
        for i in [0,1]{
            let (mut r,id)=spell(name,budget);
            let o=&r.state().objects[&id];
            assert_eq!(o.name,name);
            let face=face(r.state(),id);
            assert_eq!(face.oracle_text.as_deref(),Some(text));
            presented(&r,id,c);
            complete(&mut r,id,c,i,if i==0 {budget.len() as u32}else{base});
        }
    }
}

#[test]
fn finch_target() {
    let (mut s, id) = board(FINCH, "CCCCCU");
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    card(&mut s, P0, LION, Zone::Battlefield);
    let mut r = start(s, id);
    presented(&r, id, "{3}");
    complete(&mut r, id, "{3}", 1, 3);
    r.resolve_top();
    assert_eq!(zone(&r, id), Zone::Battlefield);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(bears)),
    })
    .unwrap();
    r.resolve_top();
    assert!(engine::game::keywords::has_flying(
        &r.state().objects[&bears]
    ));
    super::kicker::resolved(&r);
}

fn citadel() -> (GameRunner, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let id = card(&mut s, P0, AGATE, Zone::Library);
    card(&mut s, P0, "Bolas's Citadel", Zone::Battlefield);
    pool(&mut s, P0, "CR");
    (start(s, id), id)
}
#[test]
fn citadel_offspring() {
    for i in [0, 1] {
        let (mut r, id) = citadel();
        presented(&r, id, "{1}{R}");
        let p = offer(&r, id).1;
        assert_eq!(p.origin_zone, Zone::Library);
        assert_eq!(p.alternative_cost_election, Election::Accepted);
        assert!(p.ability.context.alternative_mana_cost_paid);
        assert!(p.ability.context.top_of_library_cast_latch.is_some());
        assert_eq!(
            p.deferred_required_additional_cost,
            Some(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 }
            })
        );
        assert_eq!(r.state().players[0].life, 20);
        complete(&mut r, id, "{1}{R}", i, if i == 0 { 2 } else { 0 });
        assert_eq!(r.state().players[0].life, 18);
    }
}

#[test]
fn reduced_offer() {
    for i in [0, 1] {
        let (mut s, id) = board(AGATE, "CRR");
        card(&mut s, P0, "Ruby Medallion", Zone::Battlefield);
        let mut r = start(s, id);
        presented(&r, id, "{1}{R}");
        complete(&mut r, id, "{1}{R}", i, if i == 0 { 3 } else { 1 });
    }
    let (r, id) = spell(AGATE, "CRR");
    finalized(&r, id, 2, &[], &["{1}{R}"]);
    assert_eq!(r.state().players[0].mana_pool.total(), 1);
}

#[test]
fn skipped_addition() {
    let (r, id) = spell(VINE, "B");
    finalized(&r, id, 1, &[], &["{2}"]);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    let (r, id) = spell(VINE, "CCB");
    presented(&r, id, "{2}");
    let mut bad = r.state().clone();
    for _ in 0..2 {
        bad.players[0].mana_pool.spend(ManaType::Colorless).unwrap();
    }
    withheld(&bad);
}

#[test]
fn binary_and_abort() {
    use engine::game::interaction::{derive_viewer_interaction, submit_interaction};
    use engine::types::interaction::{InteractionAvailability, InteractionReasonCode};
    let submission = |r: &GameRunner| {
        let view =
            derive_viewer_interaction(r.state(), &filter_state_for_viewer(r.state(), P0), P0);
        let InteractionAvailability::ProgressAvailable { witness } = view.availability else {
            panic!("missing projected response")
        };
        witness
    };
    for i in [0, 1] {
        let (mut r, id) = spell(AGATE, "CCRR");
        let first = presented(&r, id, "{1}{R}");
        let old = submission(&r);
        let before = checkpoint(r.state());
        for (actor, action) in [
            (P0, GameAction::DecideOptionalCost { index: 2 }),
            (P0, GameAction::DecideOptionalCost { index: usize::MAX }),
            (P1, GameAction::DecideOptionalCost { index: i }),
            (P1, GameAction::CancelCast),
        ] {
            assert!(apply(r.state_mut(), actor, action).is_err());
            assert_eq!(before, checkpoint(r.state()));
            assert_eq!(first, presented(&r, id, "{1}{R}"));
        }
        r.act(GameAction::CancelCast).unwrap();
        assert_eq!(zone(&r, id), Zone::Hand);
        assert_eq!(r.state().players[0].mana_pool.total(), 4);
        assert!(r.state().stack.is_empty() && r.state().pending_cast.is_none());
        cast(&mut r, id);
        assert_ne!(first, presented(&r, id, "{1}{R}"));
        let before = checkpoint(r.state());
        assert_eq!(
            submit_interaction(r.state_mut(), P0, old).unwrap_err().code,
            InteractionReasonCode::StaleInteraction
        );
        assert_eq!(before, checkpoint(r.state()));
        let current = submission(&r);
        let mut twin = r.state().clone();
        let applied = submit_interaction(&mut twin, P0, current).unwrap();
        let GameAction::DecideOptionalCost { index } = applied.action else {
            panic!("expected binary response")
        };
        let twin_pool = twin.players[0].mana_pool.total();
        finalized(
            &GameRunner::from_state(twin),
            id,
            if index == 0 { 4 } else { 2 },
            &[Payment::new(Origin::Offspring, 1)][..1 - index],
            &["{1}{R}"],
        );
        assert_eq!(twin_pool, 2 * index);
        complete(&mut r, id, "{1}{R}", i, if i == 0 { 4 } else { 2 });
    }
}

#[test]
fn outstanding_price() {
    for alt in [0, 1] {
        for i in [0, 1] {
            let (mut s, id) = board(VINE, "CCB");
            let grant = card(&mut s, P0, "As Foretold", Zone::Battlefield);
            s.with_counter(grant, engine::types::counter::CounterType::Time, 1);
            let mut r = start(s, id);
            super::casting_cost::zero(&r, id);
            assert_eq!(
                *offer(&r, id).0,
                AdditionalCost::Choice(
                    ["{0}", "{B}"]
                        .map(|c| AbilityCost::Mana { cost: price(c) })
                        .into()
                )
            );
            answer(&mut r, alt);
            presented(&r, id, "{2}");
            assert_eq!(
                offer(&r, id).1.alternative_cost_election,
                if alt == 0 {
                    Election::Accepted
                } else {
                    Election::Declined
                }
            );
            if alt == 1 {
                let mut bad = r.state().clone();
                pending(&mut bad).alternative_cost_election = Election::Undecided;
                withheld(&bad);
            }
            complete(
                &mut r,
                id,
                "{2}",
                i,
                alt as u32 + if i == 0 { 2 } else { 0 },
            );
            assert_eq!(
                r.state().alt_cost_grant_permissions_used.contains(&grant),
                alt == 0
            );
        }
    }
}

#[test]
fn restore_head() {
    let (r, id) = spell(VINE, "CCB");
    let first = presented(&r, id, "{2}");
    let save = checkpoint(r.state());
    assert!(!save.to_string().contains("choice_presentation"));
    let rebound = |save| {
        let mut r = restore(save);
        bind_interaction_authority(r.state_mut(), InteractionSessionId("restored".into())).unwrap();
        r
    };
    for keyless in [false, true] {
        let mut saved = save.clone();
        if keyless {
            let p = &mut saved["state"]["waiting_for"]["data"]["pending_cast"];
            assert!(p
                .as_object_mut()
                .unwrap()
                .remove("additional_cost_prompt")
                .is_some());
        }
        for i in [0, 1] {
            let mut twin = rebound(saved.clone());
            assert_ne!(first, presented(&twin, id, "{2}"));
            complete(&mut twin, id, "{2}", i, if i == 0 { 3 } else { 1 });
        }
        if keyless {
            for head in [true, false] {
                let mut bad = saved.clone();
                let wait = &mut bad["state"]["waiting_for"]["data"];
                let cost = if head {
                    &mut wait["pending_cast"]["additional_cost_queue"][0]["cost"]
                } else {
                    &mut wait["cost"]
                };
                assert_eq!(*cost, json!(optional("{2}")));
                *cost = json!(optional("{1}"));
                let restored = rebound(bad);
                let (cost, p) = offer(&restored, id);
                let h = &p.additional_cost_queue[0];
                assert_eq!(p.additional_cost_prompt, Some(h.key()));
                assert_eq!(*cost, optional(if head { "{2}" } else { "{1}" }));
                assert_eq!(h.cost, optional(if head { "{1}" } else { "{2}" }));
                withheld(restored.state());
            }
        }
    }
}

#[test]
fn active_key_and_effective_match() {
    let (mut s, id) = board(VINE, "CCB");
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    let r = start(s, id);
    presented(&r, id, "{2}");
    let (squad, sid) = spell(SQUAD, "CCCCCCB");
    super::repeatable::admitted(&squad, sid, Origin::Squad, 0);
    let other = &offer(&squad, sid).1.additional_cost_queue[0];
    assert_eq!(other.origin_ordinal, 0);
    assert!(
        matches!(&other.cost,AdditionalCost::Optional{cost:AbilityCost::Mana{cost},repeatability:Repeat::Repeatable,..} if *cost==price("{2}"))
    );
    for change in [
        "prompt",
        "origin",
        "ordinal",
        "grant",
        "empty",
        "head origin",
        "head ordinal",
        "head grant",
        "prepend",
        "duplicate",
        "both ordinal",
        "both grant",
        "both prices",
        "wait origin",
        "gift",
        "count",
        "choice",
        "required",
        "paying",
        "decided",
    ] {
        let mut bad = r.state().clone();
        let WaitingFor::OptionalCostChoice {
            pending_cast: p,
            origin,
            gift_kind,
            times_kicked,
            cost,
            ..
        } = &mut bad.waiting_for
        else {
            panic!()
        };
        let queue = &mut p.additional_cost_queue;
        let key = p.additional_cost_prompt.as_mut().unwrap();
        match change {
            "prompt" => p.additional_cost_prompt = None,
            "origin" => key.origin = Origin::Squad,
            "ordinal" => key.origin_ordinal = 1,
            "grant" => key.grant_source = Some(bears),
            "empty" => queue.clear(),
            "head origin" => queue[0].origin = Origin::Squad,
            "head ordinal" => queue[0].origin_ordinal = 1,
            "head grant" => queue[0].grant_source = Some(bears),
            "prepend" => queue.insert(0, other.clone()),
            "duplicate" => queue.push(queue[0].clone()),
            "both ordinal" => {
                queue[0].origin_ordinal = 1;
                *key = queue[0].key();
            }
            "both grant" => {
                queue[0].grant_source = Some(bears);
                *key = queue[0].key();
            }
            "both prices" => {
                *cost = optional("{1}");
                queue[0].cost = cost.clone();
            }
            "wait origin" => *origin = Origin::Other,
            "gift" => *gift_kind = Some(GiftKind::Card),
            "count" => *times_kicked = 1,
            "choice" => {
                *cost = AdditionalCost::Choice(vec![AbilityCost::Mana { cost: price("{2}") }; 2])
            }
            "required" => {
                *cost = AdditionalCost::Required(AbilityCost::Mana { cost: price("{2}") })
            }
            "paying" => p.paying_additional_cost = Some(*key),
            "decided" => p.additional_cost_decided = true,
            _ => unreachable!(),
        }
        assert_ne!(bad.waiting_for, r.state().waiting_for, "{change}");
        withheld(&bad);
    }
    for i in [0, 1] {
        let mut twin = GameRunner::from_state(r.state().clone());
        complete(&mut twin, id, "{2}", i, if i == 0 { 3 } else { 1 });
    }
}

#[test]
fn distinct_tail() {
    let (r, id) = spell(VINE, "CCB");
    presented(&r, id, "{2}");
    let (squad, sid) = spell(SQUAD, "CCCCCCB");
    super::repeatable::admitted(&squad, sid, Origin::Squad, 0);
    let tail = &offer(&squad, sid).1.additional_cost_queue[0];
    let mut bad = r.state().clone();
    let p = pending(&mut bad);
    assert_ne!(p.additional_cost_prompt, Some(tail.key()));
    p.additional_cost_queue.push(tail.clone());
    assert_eq!(p.additional_cost_queue.len(), 2);
    withheld(&bad);
    for i in [0, 1] {
        let mut twin = GameRunner::from_state(r.state().clone());
        complete(&mut twin, id, "{2}", i, if i == 0 { 3 } else { 1 });
    }
}

fn history_edit(edit: impl Fn(&mut engine::types::game_state::PendingCast)) {
    let (r, id) = spell(VINE, "CCCCB");
    presented(&r, id, "{2}");
    let mut bad = r.state().clone();
    let p = pending(&mut bad);
    edit(p);
    let clean = offer(&r, id).1;
    assert_ne!(p, clean);
    assert_eq!(p.additional_cost_prompt, clean.additional_cost_prompt);
    assert_eq!(p.additional_cost_queue, clean.additional_cost_queue);
    assert!(!p.additional_cost_decided);
    withheld(&bad);
    for i in [0, 1] {
        let mut twin = GameRunner::from_state(r.state().clone());
        presented(&twin, id, "{2}");
        complete(&mut twin, id, "{2}", i, if i == 0 { 3 } else { 1 });
        assert_eq!(
            twin.state().players[0]
                .mana_pool
                .count_color(ManaType::Colorless),
            2 + 2 * i
        );
    }
}

#[test]
fn prior_history() {
    let (mut paid, id) = spell(VINE, "CCB");
    presented(&paid, id, "{2}");
    complete(&mut paid, id, "{2}", 0, 3);
    let ledger = &paid.state().objects[&id].additional_cost_payments;
    history_edit(|p| {
        p.ability
            .context
            .additional_cost_payments
            .clone_from(ledger)
    });
}

#[test]
fn retained_mana() {
    history_edit(|p| p.declared_mana_additions.push(price("{2}")));
}

#[test]
fn aggregate_only() {
    history_edit(|p| p.ability.context.additional_cost_paid = true);
}

#[test]
fn count_only() {
    history_edit(|p| p.ability.context.additional_cost_payment_count = 1);
}

fn granted(name: &str, budget: &str, owner: PlayerId) -> (GameRunner, ObjectId) {
    let (mut s, id) = board(name, budget);
    card(&mut s, owner, ZINNIA, Zone::Battlefield);
    (start(s, id), id)
}
fn legacy_offspring(r: &GameRunner, id: ObjectId, c: &str, ordinal: u32, len: usize) -> Value {
    let key = queued(r, id, Origin::Offspring, 0);
    assert_eq!((key.origin_ordinal, key.grant_source), (ordinal, None));
    let (cost, p) = offer(r, id);
    assert_eq!(cost, &optional(c));
    assert_eq!(p.additional_cost_queue.len(), len);
    assert_binary_answers(r);
    withheld(r.state());
    json!(r.state().active_interaction_slots[0].interaction_id)
}

#[test]
fn grant_only() {
    for i in [0, 1] {
        let (mut r, id) = granted(BEARS, "CCCG", P0);
        assert!(prices(&r.state().objects[&id].base_keywords).is_empty());
        legacy_offspring(&r, id, "{2}", 0, 1);
        complete(&mut r, id, "{2}", i, if i == 0 { 4 } else { 2 });
    }
}

#[test]
fn grant_transition() {
    for i in [0, 1] {
        let (mut r, id) = granted(VINE, "CCCCB", P1);
        presented(&r, id, "{2}");
        complete(&mut r, id, "{2}", i, if i == 0 { 3 } else { 1 });
    }
    for (name, budget, first, base) in [(VINE, "CCCCB", "{2}", 1), (AGATE, "CCCCRR", "{1}{R}", 2)] {
        for i in [0, 1] {
            for j in [0, 1] {
                let (mut r, id) = granted(name, budget, P0);
                let slot = legacy_offspring(&r, id, first, 0, 2);
                answer(&mut r, i);
                assert_ne!(slot, legacy_offspring(&r, id, "{2}", 1, 1));
                assert_eq!(
                    offer(&r, id).1.declared_mana_additions,
                    &[price(first)][..1 - i]
                );
                answer(&mut r, j);
                let records = [i, j]
                    .into_iter()
                    .enumerate()
                    .filter(|(_, action)| *action == 0)
                    .map(|(n, _)| Payment::new_with_ordinal(Origin::Offspring, n as u32, 1))
                    .collect::<Vec<_>>();
                let spent = base + 2 * records.len() as u32;
                finalized(&r, id, spent, &records, &[first, "{2}"]);
                assert_eq!(
                    r.state().players[0].mana_pool.total(),
                    budget.len() - spent as usize
                );
            }
        }
    }
}

#[test]
fn mixed_suffix() {
    for i in [0, 1] {
        let (mut r, id) = granted(SQUAD, "CCCCCCCCB", P0);
        legacy_offspring(&r, id, "{2}", 0, 2);
        answer(&mut r, i);
        let check = if i == 0 {
            queued
        } else {
            super::repeatable::admitted
        };
        let key = check(&r, id, Origin::Squad, 0);
        assert_eq!(key.origin_ordinal, 0);
        assert_eq!(offer(&r, id).1.additional_cost_queue.len(), 1);
        answer(&mut r, 0);
        assert_eq!(key, check(&r, id, Origin::Squad, 1));
        answer(&mut r, 1);
        let records = [
            Payment::new(Origin::Offspring, 1),
            Payment::new(Origin::Squad, 1),
        ];
        let spent = if i == 0 { 7 } else { 5 };
        finalized(&r, id, spent, &records[i..], &["{2}"]);
        assert_eq!(r.state().players[0].mana_pool.total(), 9 - spent as usize);
    }
}

#[test]
fn controlled_and_hidden() {
    for delegated in [false, true] {
        for action in [
            GameAction::DecideOptionalCost { index: 0 },
            GameAction::DecideOptionalCost { index: 1 },
            GameAction::CancelCast,
        ] {
            let (mut r, id, actor) = kicker_with_controller(AGATE, delegated);
            assert_eq!(authorized_submitters(r.state()), [actor]);
            presented(&r, id, "{1}{R}");
            assert_eq!(r.state().active_interaction_slots[0].semantic_owner, P0.0);
            if delegated {
                let mut bad = r.state().clone();
                bad.active_interaction_slots[0].semantic_owner = P1.0;
                withheld(&bad);
            }
            let resources = |r: &GameRunner, player: PlayerId| {
                let mountains = r
                    .state()
                    .objects
                    .values()
                    .filter(|o| {
                        o.zone == Zone::Battlefield
                            && o.controller == player
                            && o.name == "Mountain"
                    })
                    .collect::<Vec<_>>();
                (
                    r.state().players[player.0 as usize].mana_pool.total(),
                    mountains.len(),
                    mountains.iter().filter(|o| o.tapped).count(),
                )
            };
            assert_eq!(resources(&r, P0), (0, 5, 0));
            let controller = (if delegated { 0 } else { 4 }, 1, 0);
            assert_eq!(resources(&r, P1), controller);
            let before = checkpoint(r.state());
            assert!(apply(
                r.state_mut(),
                if delegated { P0 } else { P1 },
                action.clone()
            )
            .is_err());
            assert_eq!(before, checkpoint(r.state()));
            apply(r.state_mut(), actor, action.clone()).unwrap();
            assert_eq!(resources(&r, P1), controller);
            if let GameAction::DecideOptionalCost { index } = action {
                let spent = if index == 0 { 4 } else { 2 };
                assert_eq!(resources(&r, P0), (0, 5, spent as usize));
                finalized(
                    &r,
                    id,
                    spent,
                    &[Payment::new(Origin::Offspring, 1)][..1 - index],
                    &["{1}{R}"],
                );
            } else {
                assert_eq!(resources(&r, P0), (0, 5, 0));
                assert_eq!(zone(&r, id), Zone::Hand);
                assert!(r.state().stack.is_empty() && r.state().pending_cast.is_none());
            }
        }
    }
    for i in [0, 1] {
        let (mut r, id) = hidden_offer(AGATE);
        assert!(r.state().objects[&id].face_down);
        assert_eq!(offer(&r, id).1.origin_zone, Zone::Exile);
        legacy_offspring(&r, id, "{1}{R}", 0, 1);
        complete(&mut r, id, "{1}{R}", i, if i == 0 { 4 } else { 2 });
    }
}

#[test]
fn local_and_binding() {
    use engine::types::interaction::InteractionSlotKind;
    let (r, id) = spell(AGATE, "CCRR");
    presented(&r, id, "{1}{R}");
    for i in [0, 1] {
        let (s, id) = board(AGATE, "CCRR");
        let mut local = build(s);
        cast(&mut local, id);
        assert!(
            local.state().interaction_session_id.is_none()
                && local.state().active_interaction_slots.is_empty()
        );
        assert!(presented(&local, id, "{1}{R}").is_null());
        let mut bad = local.state().clone();
        bad.active_interaction_slots
            .clone_from(&r.state().active_interaction_slots);
        withheld(&bad);
        complete(&mut local, id, "{1}{R}", i, if i == 0 { 4 } else { 2 });
    }
    for change in 0..11 {
        let mut bad = r.state().clone();
        let slots = &mut bad.active_interaction_slots;
        match change {
            0 => slots.clear(),
            1 => slots.push(slots[0].clone()),
            2 => slots[0].slot_kind = InteractionSlotKind::Mulligan,
            3 => bad.interaction_session_id = Some(InteractionSessionId(String::new())),
            4 => bad.interaction_session_id = Some(InteractionSessionId("s".repeat(129))),
            5 => bad.next_interaction_serial = "0".into(),
            6 => bad.next_interaction_serial = "x".into(),
            7 => bad.next_interaction_serial = "1".repeat(33),
            8 => slots[0].interaction_id.0.clear(),
            9 => slots[0].interaction_id.0 = " ".into(),
            _ => slots[0].interaction_id.0 = "é".repeat(129),
        }
        withheld(&bad);
    }
}

#[test]
fn transaction_and_election() {
    let (mut s, id) = board(AGATE, "CCRR");
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    let second = card(&mut s, P0, AGATE, Zone::Hand);
    let r = start(s, id);
    presented(&r, id, "{1}{R}");
    super::buyback::check_announcement(&r, id, bears);
    for change in 0..15 {
        let mut bad = r.state().clone();
        let WaitingFor::OptionalCostChoice {
            player,
            pending_cast: p,
            cost,
            ..
        } = &mut bad.waiting_for
        else {
            panic!()
        };
        match change {
            0 => *player = P1,
            1 => p.object_id = second,
            2 => p.card_id.0 ^= 1,
            3 => p.ability.controller = P1,
            4 => p.ability.source_id = bears,
            5 => p.origin_zone = Zone::Library,
            6 => p.activation_ability_index = Some(0),
            7 => p.alternative_cost_election = Election::Offered,
            8 => p.alternative_cost_election = Election::Legacy,
            9 => {
                assert_eq!(p.alternative_cost_election, Election::Undecided);
                p.casting_permission_index = Some(CastingPermissionIndex(0));
            }
            10 => p.additional_cost_flow = Some(cost.clone()),
            11 => p.deferred_target_selection = true,
            12 => p.additional_cost_source = SpellCostSource::Offering,
            13 => p.additional_cost_source = SpellCostSource::Emerge,
            _ => p.additional_cost_source = SpellCostSource::Additional(Origin::Printed),
        }
        assert_ne!(bad.waiting_for, r.state().waiting_for);
        withheld(&bad);
    }
}

#[test]
fn kicker_scope() {
    let (r, id) = spell("Pouncing Kavu", "CCCRR");
    typed(&r, id, "{2}{R}", single());
    for change in 0..4 {
        let mut state = r.state().clone();
        let StackEntryKind::Spell {
            casting_variant,
            actual_mana_spent,
            ..
        } = &mut state.stack[0].kind
        else {
            panic!()
        };
        match change {
            0 => state.stack.push_back(state.stack[0].clone()),
            1 => *casting_variant = CastingVariant::Adventure,
            2 => *actual_mana_spent = 1,
            _ => {
                state.stack.clear();
                withheld(&state);
                continue;
            }
        }
        typed(&GameRunner::from_state(state), id, "{2}{R}", single());
    }
}

#[test]
fn filtered_binding() {
    let (mut s, id) = board(VINE, "CCB");
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    let r = start(s, id);
    presented(&r, id, "{2}");
    super::buyback::check_filtered(&r, id, Keyword::Offspring(price("{4}")));
    let state = r.state();
    let expected = choice(&r, P0);
    for change in 0..9 {
        let mut filtered = filter_state_for_viewer(state, P0);
        assert_eq!(project(state, &filtered, P0), expected);
        let p = pending(&mut filtered);
        let key = p.additional_cost_prompt.as_mut().unwrap();
        let queue = &mut p.additional_cost_queue;
        match change {
            0 => p.additional_cost_prompt = None,
            1 => key.origin = Origin::Other,
            2 => key.origin_ordinal = 1,
            3 => key.grant_source = Some(bears),
            4 => queue.clear(),
            5 => queue[0].origin = Origin::Squad,
            6 => queue[0].origin_ordinal = 1,
            7 => queue[0].grant_source = Some(bears),
            _ => queue[0].cost = optional("{1}"),
        }
        let before = checkpoint(&filtered);
        let frame = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            state,
            &filtered,
            Some(P0),
        ))
        .unwrap();
        assert!(frame["derived"].get("choice_presentation").is_none());
        assert_eq!(before, checkpoint(&filtered));
        assert_eq!(choice(&r, P0), expected);
    }
}

pub(super) fn face(state: &GameState, id: ObjectId) -> &engine::types::card::CardFace {
    state
        .card_db
        .as_ref()
        .unwrap()
        .get_face_by_printed_ref(state.objects[&id].printed_ref.as_ref().unwrap())
        .unwrap()
}

#[test]
fn object_and_definition() {
    use crate::support::install_synthetic_card_db;
    let (r, id) = spell(VINE, "CCB");
    presented(&r, id, "{2}");
    for change in 0..19 {
        let mut bad = r.state().clone();
        let mut f = face(&bad, id).clone();
        let o = bad.objects.get_mut(&id).unwrap();
        match change {
            0 => {
                bad.objects.remove(&id);
            }
            1 => o.id = ObjectId(0),
            2 => o.card_id.0 ^= 1,
            3 => o.zone = Zone::Library,
            4 => o.name.clear(),
            5 => o.face_down = true,
            6 => o.is_copy = true,
            7 => o.is_token = true,
            8 => {
                o.layer1_copy_effect = Some(engine::types::ability::CopyEffectInstanceRef {
                    continuous_effect_id: 1,
                    modification_index: 0,
                })
            }
            9 => o.printed_ref = None,
            10 => o.base_printed_ref = None,
            11 => o.printed_ref.as_mut().unwrap().face_name.clear(),
            12 => o.base_printed_ref.as_mut().unwrap().face_name.clear(),
            13 => bad.card_db = None,
            14 => {
                install_synthetic_card_db(&mut bad, &[]);
            }
            15 => o.additional_cost = None,
            16 => o.additional_cost = Some(optional("{1}")),
            _ => {
                f.additional_cost = (change == 18).then(|| optional("{1}"));
                install_synthetic_card_db(&mut bad, &[f.clone()]);
                assert_eq!(face(&bad, id).additional_cost, f.additional_cost);
            }
        }
        withheld(&bad);
    }
    for tier in ["face", "base", "live"] {
        for amounts in [vec![], vec!["{1}"], vec!["{2}", "{2}"], vec!["{2}", "{1}"]] {
            let mut bad = r.state().clone();
            let mut f = face(&bad, id).clone();
            let o = bad.objects.get_mut(&id).unwrap();
            let ks = match tier {
                "face" => &mut f.keywords,
                "base" => &mut o.base_keywords,
                _ => &mut o.keywords,
            };
            ks.retain(|k| !matches!(k, Keyword::Offspring(_)));
            ks.extend(amounts.iter().map(|c| Keyword::Offspring(price(c))));
            if tier == "face" {
                install_synthetic_card_db(&mut bad, &[f]);
            }
            let o = &bad.objects[&id];
            for (site, ks) in [
                ("face", &face(&bad, id).keywords),
                ("base", &o.base_keywords),
                ("live", &o.keywords),
            ] {
                assert_eq!(
                    prices(ks),
                    if site == tier {
                        amounts.iter().map(|c| price(c)).collect()
                    } else {
                        vec![price("{2}")]
                    }
                );
            }
            withheld(&bad);
        }
    }
}

fn synchronized(
    r: &GameRunner,
    id: ObjectId,
    mana: &ManaCost,
    extra: AdditionalCost,
) -> GameRunner {
    let mut bad = r.state().clone();
    let mut f = face(&bad, id).clone();
    let WaitingFor::OptionalCostChoice {
        cost,
        pending_cast: p,
        ..
    } = &mut bad.waiting_for
    else {
        panic!()
    };
    *cost = extra.clone();
    p.additional_cost_queue[0].cost = extra.clone();
    let o = bad.objects.get_mut(&id).unwrap();
    o.additional_cost = Some(extra.clone());
    f.additional_cost = Some(extra.clone());
    for ks in [&mut f.keywords, &mut o.base_keywords, &mut o.keywords] {
        for k in ks {
            if let Keyword::Offspring(c) = k {
                c.clone_from(mana);
            }
        }
    }
    crate::support::install_synthetic_card_db(&mut bad, &[f]);
    let twin = GameRunner::from_state(bad);
    let (cost, p) = offer(&twin, id);
    let f = face(twin.state(), id);
    let o = &twin.state().objects[&id];
    assert_eq!(cost, &extra);
    assert_eq!(p.additional_cost_queue[0].cost, extra);
    assert_eq!(f.additional_cost.as_ref(), Some(cost));
    assert_eq!(o.additional_cost.as_ref(), Some(cost));
    for ks in [&f.keywords, &o.keywords, &o.base_keywords] {
        assert_eq!(prices(ks), std::slice::from_ref(mana));
    }
    twin
}

#[test]
fn whole_operand_and_matched_shape() {
    let (r, id) = spell(AGATE, "CCRR");
    presented(&r, id, "{1}{R}");
    let shape = |cost, repeatability, printed_additional_cost_ordinal| AdditionalCost::Optional {
        cost,
        repeatability,
        printed_additional_cost_ordinal,
    };
    let once = |mana: ManaCost| shape(AbilityCost::Mana { cost: mana }, Repeat::Once, None);
    // Control: the edit helper alone, at the printed price, keeps the typed offer.
    let printed = synchronized(&r, id, &price("{1}{R}"), optional("{1}{R}"));
    presented(&printed, id, "{1}{R}");
    // No printed Offspring has an X, symbolic, repeatable or ordinal cost. The
    // nearest printed cards are Agate Instigator ({1}{R}) and Iridescent
    // Vinelasher ({2}), edited below so every mirror agrees on the bad shape.
    let mut changes = vec![
        optional("{R}"),
        optional("{1}{U}"),
        shape(
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            Repeat::Once,
            None,
        ),
    ];
    for mana in [
        price("{X}"),
        ManaCost::NoCost,
        ManaCost::SelfManaCost,
        ManaCost::SelfManaValue,
        ManaCost::SelfManaCostReduced { reduction: 1 },
    ] {
        let cost = once(mana.clone());
        withheld(synchronized(&r, id, &mana, cost.clone()).state());
        changes.push(cost);
    }
    let (vine, vid) = spell(VINE, "CCB");
    presented(&vine, vid, "{2}");
    for (repeat, ordinal) in [(Repeat::Repeatable, None), (Repeat::Once, Some(0))] {
        let cost = |c: &str| shape(AbilityCost::Mana { cost: price(c) }, repeat, ordinal);
        changes.push(cost("{1}{R}"));
        withheld(synchronized(&vine, vid, &price("{2}"), cost("{2}")).state());
    }
    for edit in changes {
        for head in [true, false] {
            let mut bad = r.state().clone();
            let WaitingFor::OptionalCostChoice {
                cost,
                pending_cast: p,
                ..
            } = &mut bad.waiting_for
            else {
                panic!()
            };
            if head {
                p.additional_cost_queue[0].cost = edit.clone();
            } else {
                *cost = edit.clone();
            }
            assert_ne!(*cost, p.additional_cost_queue[0].cost);
            withheld(&bad);
        }
    }
}

pub(super) fn behold() -> (GameRunner, ObjectId, ObjectId) {
    let (mut s, id) = board("Dragon's Fire", "CR");
    card(&mut s, P0, "Shivan Dragon", Zone::Battlefield);
    card(&mut s, P0, "Shivan Dragon", Zone::Hand);
    let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
    let r = start(s, id);
    queued(&r, id, Origin::Printed, 0);
    let (cost, p) = offer(&r, id);
    assert!(p.ability.targets.is_empty());
    assert!(matches!(
        cost,
        AdditionalCost::Optional {
            cost: AbilityCost::Behold {
                count: 1,
                action: engine::types::ability::BeholdCostAction::ChooseOrReveal,
                ..
            },
            printed_additional_cost_ordinal: Some(0),
            ..
        }
    ));
    (r, id, bears)
}

#[test]
fn behold_decline() {
    let (mut r, id, bears) = behold();
    let decline = r.act(GameAction::DecideOptionalCost { index: 1 }).unwrap();
    assert!(matches!(
        decline.waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    let target = r
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bears)],
        })
        .unwrap();
    for event in decline.events.iter().chain(&target.events) {
        assert!(
            !matches!(event, GameEvent::CardsRevealed { .. }),
            "unexpected reveal: {event:?}"
        );
    }
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(
        finished(&r, id, &[], 2).unwrap().targets,
        [TargetRef::Object(bears)]
    );
    assert!(r.state().objects[&id].additional_cost_payments.is_empty());
}

#[test]
fn kicker_reference() {
    for i in [0, 1] {
        let (s, id) = board("Burst Lightning", "CCCCR");
        let mut r = start(s, id);
        select(&mut r, vec![TargetRef::Player(P1)]);
        super::kicker::expected_offer(&r, id, "{4}", single(), Some([4, 2]));
        answer(&mut r, i);
        finished(
            &r,
            id,
            &[engine::types::ability::KickerVariant::First][..1 - i],
            if i == 0 { 5 } else { 1 },
        );
        r.resolve_top();
        assert_eq!(r.state().players[1].life, if i == 0 { 16 } else { 18 });
    }
}

fn live_frames() -> Value {
    let mut frames = json!({});
    let mut record = |name: &str, r: &GameRunner, id: ObjectId, c: Option<&str>| {
        if let Some(c) = c {
            presented(r, id, c);
        } else {
            withheld(r.state());
        }
        let seat = authorized_submitters(r.state())[0];
        frames[name] = capture(r, seat);
    };
    for (label, name, budget, c) in [
        ("Agate", AGATE, "CCRR", "{1}{R}"),
        ("Finch", FINCH, "CCCCCU", "{3}"),
        ("Vine", VINE, "CCB", "{2}"),
        ("Augur", "Darkstar Augur", "CCBB", "{B}"),
    ] {
        let (r, id) = spell(name, budget);
        record(label, &r, id, Some(c));
    }
    let (r, id) = citadel();
    record("AgateCitadel", &r, id, Some("{1}{R}"));
    let (r, id, _) = kicker_with_controller(AGATE, true);
    record("AgateDelegated", &r, id, Some("{1}{R}"));
    let (r, id, _) = kicker_with_controller(AGATE, false);
    record("AgateOwner", &r, id, Some("{1}{R}"));
    let (r, id) = hidden_offer(AGATE);
    record("AgateHidden", &r, id, None);
    let (s, id) = board(AGATE, "CCRR");
    let mut r = build(s);
    cast(&mut r, id);
    record("AgateLocal", &r, id, Some("{1}{R}"));
    let (mut r, id) = spell(AGATE, "CCRR");
    r.act(GameAction::CancelCast).unwrap();
    cast(&mut r, id);
    record("AgateRecast", &r, id, Some("{1}{R}"));
    let (mut r, id) = granted(VINE, "CCCCB", P0);
    record("MultipleFirst", &r, id, None);
    let first = r.state().active_interaction_slots[0].interaction_id.clone();
    answer(&mut r, 1);
    assert_ne!(first, r.state().active_interaction_slots[0].interaction_id);
    record("MultipleSecond", &r, id, None);
    record_legacy_frames(&mut frames);
    super::casting_cost::record_frames(&mut frames);
    super::repeatable::record_frames(&mut frames);
    super::bargain::record_frames(&mut frames);
    super::casualty::record_frames(&mut frames);
    super::teamwork::record_frames(&mut frames);
    frames
}

fn record_legacy_frames(frames: &mut Value) {
    let mut record = |name: &str, r: &GameRunner| {
        if !matches!(
            name,
            "Squad" | "SquadAgain" | "Replicate" | "ReplicateAgain"
        ) {
            withheld(r.state());
        }
        frames[name] = capture(r, authorized_submitters(r.state())[0]);
    };
    for (label, name, budget, fodder, player) in [
        ("Squad", SQUAD, "CCCCCCB", BEARS, P0),
        ("Replicate", "Shattering Spree", "RRR", "Memnite", P1),
        ("Linked", "Plumb the Forbidden", "CB", BEARS, P0),
        (
            "Offering",
            "Patron of the Akki",
            "CCCCRR",
            "Raging Goblin",
            P0,
        ),
        ("Unkeyed", "Undergrowth", "CCRG", BEARS, P0),
    ] {
        let (mut s, id) = board(name, budget);
        card(&mut s, player, fodder, Zone::Battlefield);
        let mut r = start(s, id);
        record(label, &r);
        if matches!(label, "Squad" | "Replicate") {
            let o = if label == "Squad" {
                Origin::Squad
            } else {
                Origin::Replicate
            };
            super::repeatable::admitted(&r, id, o, 0);
            answer(&mut r, 0);
            super::repeatable::admitted(&r, id, o, 1);
            record(&format!("{label}Again"), &r);
        }
    }
    record("GiftTreasure", &response("Bilbo's Gambit", "CW").0);
    record("Mandatory", &super::kicker::mandatory_offer().0);
    record("Behold", &behold().0);
}

fn frame_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../client/src/adapter/__tests__/offspring-choices.json")
}
#[test]
#[ignore = "refresh Offspring adapter fixtures from live decisions"]
fn capture_offspring_frames() {
    let frames = live_frames();
    std::fs::write(
        frame_path(),
        format!("{}\n", serde_json::to_string_pretty(&frames).unwrap()),
    )
    .unwrap();
}

#[test]
fn offspring_serde() {
    let recorded: Value =
        serde_json::from_str(&std::fs::read_to_string(frame_path()).unwrap()).unwrap();
    assert_eq!(recorded, live_frames());
    for (name, frame) in recorded.as_object().unwrap() {
        let actor = frame["chooser"].as_u64().unwrap() as usize;
        assert!(frame["viewers"][1 - actor]
            .get("choice_presentation")
            .is_none());
        let election = name == "Force" || name.starts_with("Cast");
        if election {
            assert_eq!(
                frame["viewers"][actor]["choice_presentation"]["question"]["type"],
                "ChooseCastingCost",
                "{name}"
            );
        }
        if let Some(view) = frame["viewers"][actor].get("choice_presentation") {
            let decoded: engine::game::derived_views::ChoicePresentation =
                serde_json::from_value(view.clone()).unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), *view);
            if election {
                continue;
            }
            let cost = &frame["wait"]["data"]["cost"]["data"]["cost"]["cost"];
            let family = match name.as_str() {
                "TeamworkBeast" => super::teamwork::question(Some(1)),
                "TeamworkCrossover" | "TeamworkDelegated" | "TeamworkOwner" | "TeamworkRecast" => {
                    super::teamwork::question(Some(2))
                }
                "TeamworkHeroic" => super::teamwork::question(Some(3)),
                "Teamwork" => super::teamwork::question(Some(4)),
                "TeamworkHeroes" => super::teamwork::question(Some(5)),
                "Conspire" | "ConspireDiscovery" | "ConspireOwner" | "ConspireDelegated"
                | "ConspireRecast" => super::teamwork::question(None),
                "Casualty" | "CasualtyChat" | "CasualtyOwner" | "CasualtyDelegated" => {
                    super::casualty::question(1)
                }
                "CasualtyJoin" | "CasualtyLight" | "CasualtySwap" | "CasualtyRecast" => {
                    super::casualty::question(2)
                }
                "CasualtyProfits" | "CasualtyShipment" => super::casualty::question(3),
                "Bargain" | "BargainTorch" | "BargainIce" | "BargainNegotiator"
                | "BargainDelegated" | "BargainRecast" => {
                    json!({"type":"Once","cost":{"type":"Bargain"}})
                }
                "Squad" | "SquadAgain" | "Replicate" | "ReplicateAgain" => {
                    let declared = u32::from(name.ends_with("Again"));
                    json!({"type":"Repeatable","cost":cost,"keyword":name.trim_end_matches("Again"),"declared":declared,"next_total":declared+1})
                }
                "Arco0" | "Pyro0" | "Spree0" | "Leap0" | "Arco1" | "Pyro1" | "Spree1" | "Leap1"
                | "Arco2" | "Pyro2" | "Spree2" | "Leap2" => {
                    let keyword = if name.starts_with("Arco") {
                        "Squad"
                    } else {
                        "Replicate"
                    };
                    let n = name.chars().last().unwrap().to_digit(10).unwrap();
                    json!({"type":"Repeatable","cost":cost,"keyword":keyword,"declared":n,"next_total":n+1})
                }
                _ => json!({"type":"Once","cost":{"type":"Offspring","cost":cost}}),
            };
            assert_eq!(
                view["question"],
                json!({"type":"PayKeywordCost","family":family})
            );
        }
    }
}

#[test]
fn persisted_keyword_cost() {
    for (name, budget, c) in [
        (VINE, "CCB", "{2}"),
        (super::buyback::DRAW, "CCCCCU", "{5}"),
        ("Pouncing Kavu", "CCCRR", "{2}{R}"),
    ] {
        let (r, id) = spell(name, budget);
        let raw = checkpoint(r.state())["state"].take();
        assert!(!raw.to_string().contains("choice_presentation"));
        let wait = raw["waiting_for"].clone();
        let mut loaded = restore(raw);
        bind_interaction_authority(loaded.state_mut(), InteractionSessionId("fresh".into()))
            .unwrap();
        assert_eq!(checkpoint(loaded.state())["state"]["waiting_for"], wait);
        assert_binary_answers(&loaded);
        match name {
            VINE => presented(&loaded, id, c),
            super::buyback::DRAW => super::buyback::presented(&loaded, id, c),
            _ => typed(&loaded, id, c, single()),
        };
    }
}
