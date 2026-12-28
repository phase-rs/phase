//! Voluntary alternatives at announcement and at the payment boundary.
use super::buyback::{binary_view, pending, project, withheld};
use super::kicker::{
    answer, board, cast, finished, legacy, offer, payment, pool, select, start, target_if_needed,
    zone, BEARS,
};
use super::repeatable::transport::{elections, exact_choice};
use super::*;
use engine::game::ability_utils::flatten_targets_in_chain;
use engine::types::ability::{
    AdditionalCost, AdditionalCostInstanceKey, AdditionalCostOrigin as Origin,
};
use engine::types::counter::CounterType;
use engine::types::game_state::{
    SpellAlternativeCostElection as Election, TrustedGameStateEnvelope,
};
use engine::types::keywords::GiftKind;
use engine::types::mana::{parse_mtgjson_mana_cost as price, ManaColor};

const FORCE: &str = "Force of Will";
const FIERCE: &str = "Fierce Guardianship";

fn mana_base(cost: &str) -> Value {
    json!({"type":"Mana","cost":price(cost)})
}
fn exile(color: ManaColor, count: usize, life: Option<u32>) -> Value {
    json!({"type":"ExileFromHand","color":color,"count":count,"life":life})
}
fn question(r: &GameRunner, id: ObjectId, alternative: Value, otherwise: &str) -> Value {
    let WaitingFor::OptionalCostChoice {
        player,
        cost: AdditionalCost::Choice(rows),
        pending_cast,
        ..
    } = &r.state().waiting_for
    else {
        panic!("missing election")
    };
    assert_eq!(pending_cast.object_id, id);
    assert_eq!(pending_cast.alternative_cost_election, Election::Offered);
    assert!(matches!(rows.as_slice(), [_, AbilityCost::Mana { .. }]));
    let caster = if authorized_submitters(r.state()).as_slice() == [*player] {
        json!({"type":"You"})
    } else {
        json!({"type":"Player","id":player})
    };
    binary_view(
        r,
        id,
        json!({"type":"ChooseCastingCost","caster":caster,"alternative":alternative,"otherwise":{"type":otherwise}}),
    )
}
fn last(r: &GameRunner, id: ObjectId, alternative: Value) -> Value {
    question(r, id, alternative, "ManaCost")
}
pub(super) fn zero(r: &GameRunner, id: ObjectId) -> Value {
    last(r, id, mana_base("{0}"))
}
pub(super) fn force(r: &GameRunner, id: ObjectId) -> Value {
    last(r, id, exile(ManaColor::Blue, 1, Some(1)))
}
fn local(grant: bool) -> (GameRunner, ObjectId) {
    elections::board(shared_card_db().unwrap(), FORCE, grant, P0)
}
fn find(r: &GameRunner, name: &str) -> ObjectId {
    r.state()
        .objects
        .values()
        .find(|o| o.name == name)
        .unwrap()
        .id
}
fn resume(r: &GameRunner) -> GameRunner {
    let save = checkpoint(r.state());
    assert!(!save.to_string().contains("choice_presentation"));
    let mut restored = restore(save);
    bind_interaction_authority(
        restored.state_mut(),
        InteractionSessionId("restored".into()),
    )
    .unwrap();
    assert_ne!(
        restored.state().active_interaction_slots,
        r.state().active_interaction_slots
    );
    restored
}

#[test]
fn decline_outcome_and_payment() {
    for grant in [false, true] {
        let (mut initial, id) = local(grant);
        elections::bind(&mut initial);
        let first = if grant { "NextAlternative" } else { "ManaCost" };
        let current = question(&initial, id, exile(ManaColor::Blue, 1, Some(1)), first);
        question(
            &resume(&initial),
            id,
            exile(ManaColor::Blue, 1, Some(1)),
            first,
        );
        for branch in 0..=if grant { 2 } else { 1 } {
            let mut r = GameRunner::from_state(initial.state().clone());
            let opt = find(&r, "Opt");
            let shock = find(&r, "Shock");
            let old = exact_choice(r.state(), P0, &GameAction::DecideOptionalCost { index: 1 });
            answer(&mut r, usize::from(branch != 0));
            if grant && branch != 0 {
                let next = zero(&r, id);
                assert_ne!(current, next);
                assert!(
                    engine::game::interaction::submit_interaction(r.state_mut(), P0, old).is_err()
                );
                assert_eq!(zero(&r, id), next);
                zero(&resume(&r), id);
                answer(&mut r, branch - 1);
            }
            payment(&mut r, &[opt]);
            let used = grant && branch == 1;
            let spent = if branch == 0 || used { 0 } else { 5 };
            let a = finished(&r, id, &[], spent).unwrap();
            assert!(flatten_targets_in_chain(a).contains(&TargetRef::Object(shock)));
            assert_eq!(r.life(P0), if branch == 0 { 19 } else { 20 });
            assert_eq!(
                zone(&r, opt),
                if branch == 0 { Zone::Exile } else { Zone::Hand }
            );
            assert_eq!(r.state().players[0].mana_pool.total(), 5 - spent as usize);
            if grant {
                let source = find(&r, "As Foretold");
                assert_eq!(a.context.alt_cost_grant_source, used.then_some(source));
                assert_eq!(
                    r.state().alt_cost_grant_permissions_used.contains(&source),
                    used
                );
            }
        }
    }
}

fn active_board(s: GameScenario, player: PlayerId) -> GameRunner {
    let mut r = build(s);
    let state = r.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
    r
}

fn response(
    name: &str,
    budget: &str,
    (fodder, count): (&str, usize),
    commander: bool,
    active: PlayerId,
    caster: PlayerId,
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let opponent = if caster == P0 { P1 } else { P0 };
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for p in [P0, P1] {
        card(&mut s, p, "Forest", Zone::Library);
    }
    let id = card(&mut s, caster, name, Zone::Hand);
    let shock = card(&mut s, opponent, "Shock", Zone::Hand);
    let cards = (0..count)
        .map(|_| card(&mut s, caster, fodder, Zone::Hand))
        .collect();
    card(&mut s, caster, "Forest", Zone::Hand);
    let leader =
        commander.then(|| card(&mut s, caster, "Talrand, Sky Summoner", Zone::Battlefield));
    pool(&mut s, caster, budget);
    pool(&mut s, opponent, "R");
    let mut r = active_board(s, active);
    if let Some(id) = leader {
        r.state_mut().objects.get_mut(&id).unwrap().is_commander = true;
    }
    if active == caster {
        r.act(GameAction::PassPriority).unwrap();
    }
    cast(&mut r, shock);
    select(&mut r, vec![TargetRef::Player(caster)]);
    if matches!(r.state().waiting_for,WaitingFor::Priority {player,..} if player==opponent) {
        r.act(GameAction::PassPriority).unwrap();
    }
    cast(&mut r, id);
    if matches!(r.state().waiting_for, WaitingFor::ChooseXValue { .. }) {
        r.act(GameAction::ChooseX { value: 1 }).unwrap();
    }
    target_if_needed(&mut r, shock);
    (r, id, cards)
}

#[test]
fn responses_and_controls() {
    for (name, budget, blue, commander, active, operand, printed) in [
        (
            FORCE,
            "",
            1,
            false,
            P0,
            Some(exile(ManaColor::Blue, 1, Some(1))),
            5,
        ),
        (FORCE, "CCCUU", 0, false, P0, None, 5),
        (
            "Force of Negation",
            "CUU",
            1,
            false,
            P1,
            Some(exile(ManaColor::Blue, 1, None)),
            3,
        ),
        ("Force of Negation", "CUU", 1, false, P0, None, 3),
        (
            "Commandeer",
            "CCCCCUU",
            2,
            false,
            P0,
            Some(exile(ManaColor::Blue, 2, None)),
            7,
        ),
        ("Commandeer", "CCCCCUU", 1, false, P0, None, 7),
        (
            FIERCE,
            "CUU",
            0,
            true,
            P0,
            Some(json!({"type":"WithoutPayingManaCost"})),
            3,
        ),
        (FIERCE, "CUU", 0, false, P0, None, 3),
    ] {
        for i in 0..=usize::from(operand.is_some() && !budget.is_empty()) {
            let (mut r, id, cards) = response(name, budget, ("Opt", blue), commander, active, P0);
            if let Some(a) = &operand {
                last(&r, id, a.clone());
                answer(&mut r, i);
                payment(&mut r, &cards);
            }
            let shock = find(&r, "Shock");
            target_if_needed(&mut r, shock);
            let accepted = operand.is_some() && i == 0;
            let a = finished(&r, id, &[], if accepted { 0 } else { printed }).unwrap();
            assert!(flatten_targets_in_chain(a).contains(&TargetRef::Object(shock)));
            assert_eq!(r.life(P0), if accepted && name == FORCE { 19 } else { 20 });
            for card in cards {
                assert_eq!(
                    zone(&r, card),
                    if accepted { Zone::Exile } else { Zone::Hand }
                );
            }
        }
    }
}

// The same pre-payment elections feed both the runtime checks and the client captures.
fn hand_exile_offers(
    mut visit: impl FnMut(&str, GameRunner, ObjectId, Vec<ObjectId>, Option<u32>, Option<TargetRef>),
) {
    use ManaColor::{Black, Green, Red, White};
    for (key, spell, fodder, color, count, life) in [
        (
            "CastMantra",
            "Reverent Mantra",
            super::kicker::LION,
            White,
            1,
            None,
        ),
        (
            "CastSunscour",
            "Sunscour",
            super::kicker::LION,
            White,
            2,
            None,
        ),
        ("CastUnmask", "Unmask", "Duress", Black, 1, None),
        ("CastSpike", "Soul Spike", "Duress", Black, 2, None),
        (
            "CastRowan",
            "Force of Rowan",
            "Lightning Bolt",
            Red,
            1,
            Some(1),
        ),
        ("CastFury", "Fury of the Horde", "Shock", Red, 2, None),
        ("CastDryad", "Vine Dryad", BEARS, Green, 1, None),
        ("CastRider", "Allosaurus Rider", BEARS, Green, 2, None),
    ] {
        let (mut r, id, cards, target) = if spell == "Force of Rowan" {
            let (r, id, cards) = response(spell, "", (fodder, count), false, P0, P0);
            let shock = find(&r, "Shock");
            (r, id, cards, Some(TargetRef::Object(shock)))
        } else {
            let (mut s, id) = board(spell, "");
            let cards = (0..count)
                .map(|_| card(&mut s, P0, fodder, Zone::Hand))
                .collect();
            let mut r = build(s);
            cast(&mut r, id);
            let target = matches!(spell, "Unmask" | "Soul Spike").then_some(TargetRef::Player(P1));
            if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                select(&mut r, vec![target.clone().unwrap()]);
            }
            (r, id, cards, target)
        };
        elections::bind(&mut r);
        last(&r, id, exile(color, count, life));
        visit(key, r, id, cards, life, target);
    }
}

#[test]
fn hand_exile_payments() {
    hand_exile_offers(|key, mut r, id, cards, life, target| {
        answer(&mut r, 0);
        payment(&mut r, &cards);
        if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            select(&mut r, vec![target.clone().unwrap()]);
        }
        let ability = finished(&r, id, &[], 0);
        if let Some(target) = target {
            assert!(
                flatten_targets_in_chain(ability.unwrap()).contains(&target),
                "{key}"
            );
        }
        assert_eq!(r.life(P0), 20 - life.unwrap_or_default() as i32, "{key}");
        for card in cards {
            assert_eq!(zone(&r, card), Zone::Exile, "{key}");
        }
    });
}

#[test]
fn seat_and_delegation() {
    for (caster, actor) in [(P1, P1), (P0, P1)] {
        for index in [0, 1] {
            let (mut r, id, cards) = if caster == actor {
                response(FORCE, "CCCUU", ("Opt", 1), false, P0, caster)
            } else {
                let (r, id) = elections::board(shared_card_db().unwrap(), FORCE, false, actor);
                let opt = find(&r, "Opt");
                (r, id, vec![opt])
            };
            assert_eq!(authorized_submitters(r.state()).as_slice(), [actor]);
            force(&r, id);
            answer(&mut r, index);
            if index == 0 {
                assert_eq!(authorized_submitters(r.state()).as_slice(), [actor]);
                super::kicker::pay_cards(&mut r, &cards);
            }
            let ability = finished(&r, id, &[], 5 * index as u32).unwrap();
            assert_eq!(ability.controller, caster);
            assert!(
                flatten_targets_in_chain(ability).contains(&TargetRef::Object(find(&r, "Shock")))
            );
            if caster != actor {
                // CR 723.5a: P1 makes the decision for P0, who pays.
                assert_eq!(r.life(actor), 20);
                assert_eq!(zone(&r, find(&r, "Counterspell")), Zone::Hand);
            }
            assert_eq!(r.life(caster), 19 + index as i32);
            assert_eq!(
                zone(&r, cards[0]),
                if index == 0 { Zone::Exile } else { Zone::Hand }
            );
        }
    }
}

fn removal(name: &str, modifier: Option<&str>, swamp: bool) -> (GameRunner, ObjectId, ObjectId) {
    let (mut s, id) = board(name, "CCCCB");
    if swamp {
        card(&mut s, P0, "Swamp", Zone::Battlefield);
    }
    if let Some(m) = modifier {
        card(&mut s, P0, m, Zone::Battlefield);
    }
    let target = card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = start(s, id);
    target_if_needed(&mut r, target);
    (r, id, target)
}
#[test]
fn base_and_total() {
    const TAX: &str = "Thalia, Guardian of Thraben";
    for (name, modifier, swamp, amounts) in [
        ("Snuff Out", Some(TAX), true, &[1, 5][..]),
        ("Snuff Out", None, false, &[4]),
        ("Baleful Mastery", None, false, &[2, 4]),
        ("Baleful Mastery", Some(TAX), false, &[3, 5]),
        (
            "Baleful Mastery",
            Some("Baral, Chief of Compliance"),
            false,
            &[1, 3],
        ),
    ] {
        for (index, spent) in amounts.iter().copied().enumerate() {
            let (mut r, id, target) = removal(name, modifier, swamp);
            let mastery = name == "Baleful Mastery";
            if mastery || swamp {
                last(
                    &r,
                    id,
                    if mastery {
                        mana_base("{1}{B}")
                    } else {
                        json!({"type":"Life","amount":4})
                    },
                );
                answer(&mut r, index);
            }
            target_if_needed(&mut r, target);
            let ability = finished(&r, id, &[], spent).unwrap();
            assert!(flatten_targets_in_chain(ability).contains(&TargetRef::Object(target)));
            assert_eq!(r.life(P0), if swamp && index == 0 { 16 } else { 20 });
            if mastery {
                r.resolve_top();
                if index == 0 {
                    assert!(matches!(
                        r.state().waiting_for,
                        WaitingFor::NamedChoice { .. }
                    ));
                    r.act(GameAction::ChooseOption {
                        choice: P1.0.to_string(),
                    })
                    .unwrap();
                }
                assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
                assert!(r.state().stack.is_empty());
                assert_eq!(zone(&r, target), Zone::Exile);
                assert_eq!(r.state().players[1].hand.len(), usize::from(index == 0));
            }
        }
    }
}

#[test]
fn additions_and_modes() {
    for mode in [0, 1] {
        let (mut s, id) = board("Abrade", "CR");
        let grant = card(&mut s, P0, "As Foretold", Zone::Battlefield);
        s.with_counter(grant, CounterType::Time, 2);
        let targets = [BEARS, "Sol Ring"].map(|n| card(&mut s, P1, n, Zone::Battlefield));
        let mut r = start(s, id);
        let modes = |r: &mut GameRunner| {
            r.act(GameAction::SelectModes {
                indices: vec![mode],
            })
            .unwrap();
        };
        let early = matches!(r.state().waiting_for, WaitingFor::ModeChoice { .. });
        if early {
            modes(&mut r);
        }
        target_if_needed(&mut r, targets[mode]);
        zero(&r, id);
        answer(&mut r, 0);
        if !early {
            modes(&mut r);
        }
        target_if_needed(&mut r, targets[mode]);
        finished(&r, id, &[], 0);
        r.resolve_top();
        assert_eq!(zone(&r, targets[mode]), Zone::Graveyard);
        assert_eq!(zone(&r, targets[1 - mode]), Zone::Battlefield);
    }
    let (mut s, id) = board("Dusk Mangler", "CCCCCBB");
    card(&mut s, P0, BEARS, Zone::Battlefield);
    card(&mut s, P0, "Forest", Zone::Hand);
    let mut r = start(s, id);
    assert!(matches!(offer(&r,id).0,AdditionalCost::Choice(rows) if rows.len()==3));
    legacy(&r);
    answer(&mut r, 2);
    assert_eq!(r.life(P0), 16);
    finished(&r, id, &[], 7);
}

#[test]
fn accepted_reduction() {
    for index in [0, 1] {
        let (mut s, id) = board("Bringer of the Black Dawn", "WURG");
        let defiler = card(&mut s, P0, "Defiler of Flesh", Zone::Battlefield);
        let grant = card(&mut s, P0, "As Foretold", Zone::Battlefield);
        s.with_counter(grant, CounterType::Time, 9);
        let mut r = start(s, id);
        assert_eq!(r.waiting_for_kind(), "DefilerPayment");
        answer(&mut r, 0);
        question(&r, id, mana_base("{W}{U}{B}{R}{G}"), "NextAlternative");
        answer(&mut r, index);
        if index == 1 {
            zero(&r, id);
            answer(&mut r, 0);
        }
        if matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(defiler)),
            })
            .unwrap();
        }
        finished(&r, id, &[], if index == 0 { 4 } else { 0 });
        assert_eq!(r.life(P0), 18);
        assert_eq!(
            r.state().players[0].mana_pool.total(),
            if index == 0 { 0 } else { 4 }
        );
        assert_eq!(
            r.state().alt_cost_grant_permissions_used.contains(&grant),
            index == 1
        );
    }
}

#[test]
fn whole_cost_only() {
    let (r, id) = elections::board(shared_card_db().unwrap(), "Fireblast", false, P0);
    last(&r, id, Value::Null);
    let (mut s, id) = board("Fieldmist Borderpost", "CWU");
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let r = start(s, id);
    last(&r, id, Value::Null);
    let (mut r, id, cards) = response("Disrupting Shoal", "CUU", ("Opt", 1), false, P0, P0);
    last(&r, id, Value::Null);
    answer(&mut r, 0);
    payment(&mut r, &cards);
    let shock = find(&r, "Shock");
    target_if_needed(&mut r, shock);
    assert_eq!(zone(&r, cards[0]), Zone::Exile);
    assert_eq!(finished(&r, id, &[], 0).unwrap().chosen_x, Some(1));
}

#[test]
fn equal_prices() {
    for searched in [false, true] {
        let (mut s, id) = board("Archive Trap", "CCCUU");
        let tutor = card(&mut s, P1, "Demonic Tutor", Zone::Hand);
        card(&mut s, P1, "Island", Zone::Library);
        pool(&mut s, P1, "CB");
        let grant = searched.then(|| card(&mut s, P0, "As Foretold", Zone::Battlefield));
        if let Some(g) = grant {
            s.with_counter(g, CounterType::Time, 5);
        }
        let mut r = active_board(s, P1);
        elections::bind(&mut r);
        if searched {
            cast(&mut r, tutor);
            r.resolve_top();
            let WaitingFor::SearchChoice { cards, .. } = &r.state().waiting_for else {
                panic!("expected search")
            };
            let pick = cards[0];
            r.act(GameAction::SelectCards { cards: vec![pick] })
                .unwrap();
        }
        r.act(GameAction::PassPriority).unwrap();
        cast(&mut r, id);
        if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            select(&mut r, vec![TargetRef::Player(P1)]);
        }
        if let Some(g) = grant {
            let first = question(&r, id, mana_base("{0}"), "NextAlternative");
            assert_eq!(offer(&r, id).1.alt_cost_grant_source, None);
            answer(&mut r, 1);
            assert_ne!(zero(&r, id), first);
            assert_eq!(offer(&r, id).1.alt_cost_grant_source, Some(g));
            let mut bad = r.state().clone();
            pending(&mut bad).alt_cost_grant_source = Some(tutor);
            withheld(&bad);
            answer(&mut r, 0);
            assert!(r.state().alt_cost_grant_permissions_used.contains(&g));
        }
        finished(&r, id, &[], if searched { 0 } else { 5 });
    }
}

#[test]
fn nonowner_response() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::End);
    card(&mut s, P0, "Stolen Strategy", Zone::Battlefield);
    let id = card(&mut s, P1, FORCE, Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    let [mine, theirs] = [P0, P1].map(|p| card(&mut s, p, "Opt", Zone::Hand));
    let shock = card(&mut s, P1, "Shock", Zone::Hand);
    card(&mut s, P1, "Mountain", Zone::Battlefield);
    let mut r = active_board(s, P1);
    r.advance_to_upkeep();
    assert_eq!(r.state().active_player, P0);
    r.resolve_top();
    assert_eq!(zone(&r, id), Zone::Exile);
    assert!(!r.state().objects[&id].face_down);
    r.act(GameAction::PassPriority).unwrap();
    cast(&mut r, shock);
    select(&mut r, vec![TargetRef::Player(P0)]);
    if matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1, .. }
    ) {
        r.act(GameAction::PassPriority).unwrap();
    }
    cast(&mut r, id);
    target_if_needed(&mut r, shock);
    force(&r, id);
    answer(&mut r, 0);
    payment(&mut r, &[mine]);
    finished(&r, id, &[], 0);
    assert_eq!(
        (zone(&r, mine), zone(&r, theirs)),
        (Zone::Exile, Zone::Hand)
    );
    assert_eq!((r.life(P0), r.life(P1)), (19, 20));
}

#[test]
fn abort_and_recast() {
    let (mut r, id) = local(false);
    elections::bind(&mut r);
    let old = force(&r, id);
    let input = exact_choice(r.state(), P0, &GameAction::DecideOptionalCost { index: 0 });
    r.act(GameAction::CancelCast).unwrap();
    assert_eq!(zone(&r, id), Zone::Hand);
    cast(&mut r, id);
    let shock = find(&r, "Shock");
    target_if_needed(&mut r, shock);
    assert_ne!(old, force(&r, id));
    assert!(engine::game::interaction::submit_interaction(r.state_mut(), P0, input).is_err());
    force(&r, id);
}

fn omitted(state: &GameState, filtered: &GameState) {
    assert_eq!(
        project(state, filtered, P0),
        Value::Null,
        "expected omission"
    );
}
fn rejected(state: &GameState) {
    omitted(state, &filter_state_for_viewer(state, P0));
    withheld(state);
}

#[test]
fn declaration_guards() {
    // Corrupt one field of a real Force of Will offer at a time.
    let (r, id) = local(false);
    assert!(force(&r, id).is_null());
    let key = AdditionalCostInstanceKey {
        origin: Origin::Printed,
        origin_ordinal: 0,
        grant_source: None,
    };
    for change in 0..17 {
        let mut bad = r.state().clone();
        let WaitingFor::OptionalCostChoice {
            origin,
            gift_kind,
            times_kicked,
            pending_cast: p,
            cost: AdditionalCost::Choice(rows),
            ..
        } = &mut bad.waiting_for
        else {
            panic!()
        };
        match change {
            0 => *origin = Origin::Printed,
            1 => *gift_kind = Some(GiftKind::Card),
            2 => p.activation_ability_index = Some(0),
            3 => p.paying_additional_cost = Some(key),
            4 => p.ability.source_id = find(&r, "Opt"),
            5 => p.ability.controller = P1,
            // Keep Force of Will’s hand origin so the printed offer stays payable.
            // Only the object disagrees with the pending cast.
            6 => bad.objects.get_mut(&id).unwrap().zone = Zone::Graveyard,
            7 => p.additional_cost_prompt = Some(key),
            8 => *times_kicked = 1,
            9 => p.alternative_cost_election = Election::Legacy,
            10 => p.alternative_cost_election = Election::Undecided,
            11 => p.alternative_cost_election = Election::Accepted,
            12 => p.alternative_cost_election = Election::Declined,
            13 => rows.push(rows[1].clone()),
            14 => rows[1] = AbilityCost::Tap,
            15 => {
                rows.pop();
            }
            _ => bad.stack.back_mut().unwrap().controller = P1,
        }
        if change < 2 {
            omitted(&bad, &filter_state_for_viewer(r.state(), P0));
        }
        rejected(&bad);
        force(&r, id);
    }
    let mut duplicate = r.state().clone();
    let announcement = duplicate.stack.back().unwrap().clone();
    assert_eq!(announcement.id, id);
    duplicate.stack.push_back(announcement);
    rejected(&duplicate);
    let (plain, spell, _) = removal("Snuff Out", None, true);
    last(&plain, spell, json!({"type":"Life","amount":4}));
    super::buyback::check_announcement(&plain, spell, find(&plain, BEARS));
    for retained in [ManaCost::NoCost, price("{3}{U}{U}")] {
        let mut state = r.state().clone();
        pending(&mut state).cost = retained;
        force(&GameRunner::from_state(state), id);
    }
    let mut state = r.state().clone();
    let WaitingFor::OptionalCostChoice {
        cost: AdditionalCost::Choice(rows),
        ..
    } = &mut state.waiting_for
    else {
        panic!()
    };
    rows[1] = AbilityCost::Mana {
        cost: ManaCost::zero(),
    };
    force(&GameRunner::from_state(state), id);
}

#[test]
fn unresolved_old_choice() {
    let (r, id) = local(false);
    force(&r, id);
    let mut raw = json!(r.state());
    serde_json::from_value::<GameState>(raw.clone()).unwrap();
    assert_eq!(
        raw["waiting_for"]["data"]["pending_cast"]
            .as_object_mut()
            .unwrap()
            .remove("alternative_cost_election"),
        Some(json!("Offered"))
    );
    let error = serde_json::from_value::<GameState>(raw).unwrap_err();
    assert!(error.to_string().contains("Legacy cost choice"), "{error}");
}

/// The price each permanent grants to a spell cast from hand, before any answer.
fn granted_offers(mut visit: impl FnMut(&str, GameRunner, ObjectId, u32)) {
    for (key, source, spell, budget, energy, alternative, printed) in [
        (
            "CastSuns",
            "Fist of Suns",
            BEARS,
            "WUBRG",
            0,
            mana_base("{W}{U}{B}{R}{G}"),
            2,
        ),
        (
            "CastEnergy",
            "Nissa, Worldsoul Speaker",
            BEARS,
            "CG",
            8,
            json!({"type":"Energy","amount":8}),
            2,
        ),
        (
            "CastPrayers",
            "Primal Prayers",
            BEARS,
            "CG",
            8,
            json!({"type":"Energy","amount":1}),
            2,
        ),
        (
            "CastEvidence",
            "Conspiracy Unraveler",
            BEARS,
            "CG",
            0,
            json!({"type":"CollectEvidence","amount":10}),
            2,
        ),
        // The Samurai's own mana value sets the price.
        (
            "CastKentaro",
            "Kentaro, the Smiling Cat",
            "Kitsune Blademaster",
            "CCW",
            0,
            mana_base("{3}"),
            3,
        ),
    ] {
        let (mut s, id) = board(spell, budget);
        card(&mut s, P0, source, Zone::Battlefield);
        for name in ["Commandeer", FORCE] {
            card(&mut s, P0, name, Zone::Graveyard);
        }
        let mut r = build(s);
        r.state_mut().players[0].energy = energy;
        elections::bind(&mut r);
        cast(&mut r, id);
        last(&r, id, alternative);
        visit(key, r, id, printed);
    }
}

#[test]
fn granted_prices_are_named_and_paid() {
    granted_offers(|key, initial, id, printed| {
        for index in [0, 1] {
            let mut r = GameRunner::from_state(initial.state().clone());
            let grave: Vec<_> = r.state().graveyard_of(P0).iter().copied().collect();
            answer(&mut r, index);
            if (key, index) == ("CastEvidence", 0) {
                // CR 701.59a: exile cards with total mana value 10 or greater.
                assert_eq!(r.waiting_for_kind(), "CollectEvidenceChoice");
                r.act(GameAction::SelectCards {
                    cards: grave.clone(),
                })
                .unwrap();
            }
            let mana = match (key, index) {
                ("CastSuns", 0) => 5,
                ("CastKentaro", 0) => 3,
                (_, 0) => 0,
                _ => printed,
            };
            finished(&r, id, &[], mana);
            let energy = match (key, index) {
                ("CastEnergy", 0) | ("CastSuns" | "CastEvidence" | "CastKentaro", _) => 0,
                ("CastPrayers", 0) => 7,
                _ => 8,
            };
            assert_eq!(r.state().players[0].energy, energy, "{key} {index}");
            let exiled = (key, index) == ("CastEvidence", 0);
            for card in grave {
                let expected = if exiled { Zone::Exile } else { Zone::Graveyard };
                assert_eq!(zone(&r, card), expected, "{key} {index}");
            }
        }
    });
}

#[test]
fn granted_generic_price_replaces_the_printed_cost() {
    // Kitsune Blademaster costs {2}{W}. Kentaro's {3} needs no white mana.
    let (mut s, id) = board("Kitsune Blademaster", "CCC");
    card(&mut s, P0, "Kentaro, the Smiling Cat", Zone::Battlefield);
    let mut r = start(s, id);
    last(&r, id, mana_base("{3}"));
    answer(&mut r, 0);
    finished(&r, id, &[], 3);
}

fn cast_through_maze(spell: &str) -> (GameRunner, ObjectId, ObjectId) {
    // Access Maze is the right half of this Room.
    let (mut s, maze) = board("Cramped Vents", "CCCCCBB");
    let id = card(&mut s, P0, spell, Zone::Hand);
    for land in ["Forest", "Forest", "Mountain"] {
        card(&mut s, P0, land, Zone::Battlefield);
    }
    let mut r = build(s);
    r.cast(maze).modal_back_face(true).resolve();
    assert_eq!(zone(&r, maze), Zone::Battlefield);
    elections::bind(&mut r);
    cast(&mut r, id);
    (r, id, maze)
}

fn maze_lists_its_price(r: &GameRunner, id: ObjectId, maze: ObjectId) {
    let (cost, pending) = offer(r, id);
    assert!(
        matches!(cost, AdditionalCost::Choice(rows) if matches!(rows[0], AbilityCost::PayLife { .. }))
    );
    assert_eq!(pending.alt_cost_grant_source, Some(maze));
    rejected(r.state());
}

#[test]
fn split_card_life_price_is_listed() {
    // CR 709.3a: only Assault is cast, for {R}. The card in hand still counts
    // both halves, so no amount is stated.
    let (mut r, id, maze) = cast_through_maze("Assault");
    if matches!(r.state().waiting_for, WaitingFor::ModalFaceChoice { .. }) {
        r.act(GameAction::ChooseModalFace { back_face: false })
            .unwrap();
    }
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        select(&mut r, vec![TargetRef::Player(P1)]);
    }
    assert_eq!(r.state().objects[&id].name, "Assault");
    maze_lists_its_price(&r, id, maze);
}

#[test]
fn granted_life_follows_the_spell() {
    // Access Maze's price is the spell's mana value. A price of 0 life has no
    // description, so the prompt that lists the rows stays.
    for (spell, life) in [(BEARS, 2), ("Memnite", 0)] {
        for index in [0, 1] {
            let (mut r, id, maze) = cast_through_maze(spell);
            if life == 0 {
                maze_lists_its_price(&r, id, maze);
            } else {
                last(&r, id, json!({"type":"Life","amount":life}));
            }
            answer(&mut r, index);
            let accepted = index == 0;
            finished(&r, id, &[], if accepted { 0 } else { life });
            assert_eq!(r.life(P0), 20 - if accepted { life as i32 } else { 0 });
            assert_eq!(
                r.state().alt_cost_grant_permissions_used.contains(&maze),
                accepted
            );
        }
    }
}

#[test]
fn misread_price_is_not_described() {
    // Security Rhox: "Spend only mana produced by Treasures to cast it this
    // way." The census marks its cost as read without that restriction.
    let (s, id) = board("Security Rhox", "CCRG");
    let mut r = start(s, id);
    assert!(
        matches!(offer(&r, id).0, AdditionalCost::Choice(rows) if rows[0] == AbilityCost::Mana { cost: price("{R}{G}") })
    );
    last(&r, id, Value::Null);
    let without_cards = |r: &GameRunner| {
        let mut state = r.state().clone();
        state.card_db = None;
        state.card_face_registry = Default::default();
        GameRunner::from_state(state)
    };
    last(&without_cards(&r), id, Value::Null);
    // A price another permanent grants to it is read from that permanent.
    let (mut s, id) = board("Security Rhox", "WUBRG");
    card(&mut s, P0, "Fist of Suns", Zone::Battlefield);
    r = start(s, id);
    question(&r, id, Value::Null, "NextAlternative");
    answer(&mut r, 1);
    last(&r, id, mana_base("{W}{U}{B}{R}{G}"));
    last(&without_cards(&r), id, mana_base("{W}{U}{B}{R}{G}"));
}

#[test]
fn compulsory() {
    let (r, id, _) = super::kicker::required_price_offer();
    assert_eq!(offer(&r, id).1.alternative_cost_election, Election::Offered);
    rejected(r.state());
}

fn foyer_board(name: &str, modifier: Option<&str>) -> (GameRunner, ObjectId, ObjectId) {
    use engine::game::game_object::{RoomDoor, RoomUnlockState};

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let room = card(&mut s, P0, "Charred Foyer", Zone::Hand);
    mana(&mut s, ManaType::Red, 11);
    if let Some(modifier) = modifier {
        card(&mut s, P1, modifier, Zone::Battlefield);
    }
    let id = card(&mut s, P0, name, Zone::Library);
    for player in [P0, P1] {
        card(&mut s, player, "Forest", Zone::Library);
    }
    for _ in 0..3 {
        card(&mut s, P0, "Forest", Zone::Battlefield);
    }
    // CR 709.5d + CR 709.5e: Cast Warped Space, then pay to unlock Charred Foyer.
    let mut r = build(s);
    r.cast(room).modal_back_face(true).resolve();
    assert_eq!(zone(&r, room), Zone::Battlefield);
    r.act(GameAction::UnlockRoomDoor {
        object_id: room,
        door: RoomDoor::Left,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(
        r.state().objects[&room].room_unlocks,
        Some(RoomUnlockState {
            left_unlocked: true,
            right_unlocked: true,
        })
    );
    (r, id, room)
}

fn foyer_offer(
    name: &str,
    modifier: Option<&str>,
    total: ManaCost,
) -> (GameRunner, ObjectId, ObjectId) {
    let (mut r, id, room) = foyer_board(name, modifier);
    let turn = r.state().turn_number;
    // Pass priority through the opponent's turn to P0's next main phase.
    // Charred Foyer's upkeep trigger resolves on the way.
    for _ in 0..80 {
        let state = r.state();
        if state.turn_number > turn
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            break;
        }
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            r.declare_attackers(&[]).unwrap();
        } else {
            r.pass_holding_team().unwrap();
        }
    }
    assert_eq!(
        (r.state().active_player, r.state().phase),
        (P0, Phase::PreCombatMain),
        "{:?}",
        r.state().waiting_for
    );
    // The trigger exiled the top card once, and the draw step drew the Forest under it.
    assert_eq!(zone(&r, id), Zone::Exile);
    assert_eq!(r.state().exile.len(), 1);
    assert_eq!(r.state().players[0].hand.len(), 1);
    assert!(r.state().stack.is_empty());
    cast(&mut r, id);
    let (cost, pending) = offer(&r, id);
    assert_eq!(pending.alternative_cost_election, Election::Offered);
    assert_eq!(pending.alt_cost_grant_source, Some(room));
    assert_eq!(
        cost,
        &AdditionalCost::Choice(vec![
            AbilityCost::Mana {
                cost: ManaCost::zero()
            },
            AbilityCost::Mana { cost: total },
        ])
    );
    (r, id, room)
}

#[test]
fn no_mana_cost_keeps_generic_prompt() {
    // CR 118.6a + CR 118.9d: only the alternative can be paid, with the increase or floor.
    for (modifier, total, spent) in [
        (Some("Sphere of Resistance"), price("{1}"), 1),
        (Some("Trinisphere"), price("{3}"), 3),
        (None, ManaCost::NoCost, 0),
    ] {
        let (mut r, id, room) = foyer_offer("Asmoranomardicadaistinaculdacar", modifier, total);
        rejected(r.state());
        answer(&mut r, 0);
        finished(&r, id, &[], spent);
        assert!(r.state().alt_cost_grant_permissions_used.contains(&room));
    }
}

#[test]
fn foyer_printed_cost_including_zero() {
    // CR 118.5 + CR 118.9b: Even at {0}, paying the mana cost leaves the grant unused.
    for (name, modifier, total, payments) in [
        (BEARS, None, "{1}{G}", [0, 2]),
        ("Memnite", None, "{0}", [0, 0]),
        ("Memnite", Some("Sphere of Resistance"), "{1}", [1, 1]),
    ] {
        let (initial, id, room) = foyer_offer(name, modifier, price(total));
        zero(&initial, id);
        for (index, spent) in payments.into_iter().enumerate() {
            let mut r = GameRunner::from_state(initial.state().clone());
            answer(&mut r, index);
            finished(&r, id, &[], spent);
            assert_eq!(
                r.state().alt_cost_grant_permissions_used.contains(&room),
                index == 0
            );
        }
    }
}

#[test]
fn exact_key() {
    let (mut r, id) = local(true);
    let grant = find(&r, "As Foretold");
    question(
        &r,
        id,
        exile(ManaColor::Blue, 1, Some(1)),
        "NextAlternative",
    );
    for change in 0..2 {
        let mut bad = r.state().clone();
        let WaitingFor::OptionalCostChoice {
            cost: AdditionalCost::Choice(rows),
            pending_cast: p,
            ..
        } = &mut bad.waiting_for
        else {
            panic!()
        };
        if change == 0 {
            rows[0] = AbilityCost::Mana {
                cost: ManaCost::zero(),
            };
        } else {
            p.alt_cost_grant_source = Some(grant);
        }
        rejected(&bad);
    }
    answer(&mut r, 1);
    zero(&r, id);
    let mut bad = r.state().clone();
    bad.alt_cost_grant_permissions_used.insert(grant);
    rejected(&bad);
    zero(&r, id);
}

#[test]
fn filtered_guards() {
    // Keep the trusted Force of Will offer intact while changing the viewer copy.
    let (mut r, id) = local(false);
    let state = r.state();
    let clean = filter_state_for_viewer(state, P0);
    let expected = choice(&r, P0);
    for change in 0..16 {
        let mut shown = clean.clone();
        let WaitingFor::OptionalCostChoice {
            player,
            cost: AdditionalCost::Choice(rows),
            origin,
            gift_kind,
            times_kicked,
            pending_cast: p,
        } = &mut shown.waiting_for
        else {
            panic!()
        };
        let obj = shown.objects.get_mut(&id).unwrap();
        match change {
            0 => *player = P1,
            1 => rows[0] = AbilityCost::Tap,
            2 => *times_kicked = 1,
            3 => *origin = Origin::Printed,
            4 => *gift_kind = Some(GiftKind::Card),
            5 => p.alternative_cost_election = Election::Accepted,
            6 => p.alt_cost_grant_source = Some(id),
            7 => obj.incarnation += 1,
            8 => obj.printed_ref = None,
            9 => obj.base_printed_ref = None,
            10 => obj.display_visible_to_viewer = false,
            11 => obj.is_copy = true,
            12 => obj.face_down = true,
            13 => obj.name.push('!'),
            14 => p.object_id = find(&r, "Opt"),
            _ => obj.id = find(&r, "Shock"),
        }
        omitted(state, &shown);
        assert_eq!(project(state, &clean, P0), expected);
    }
    let (mut s, first) = board("Snuff Out", "CCCB");
    let namesake = card(&mut s, P0, "Snuff Out", Zone::Hand);
    let target = card(&mut s, P1, BEARS, Zone::Battlefield);
    card(&mut s, P0, "Swamp", Zone::Battlefield);
    let mut twins = start(s, first);
    target_if_needed(&mut twins, target);
    last(&twins, first, json!({"type":"Life","amount":4}));
    let mut visible = filter_state_for_viewer(twins.state(), P0);
    pending(&mut visible).object_id = namesake;
    omitted(twins.state(), &visible);

    // Isolate malformed bindings on a real Force of Will offer.
    let mut orphan = state.clone();
    elections::bind(&mut r);
    force(&r, id);
    orphan
        .active_interaction_slots
        .clone_from(&r.state().active_interaction_slots);
    rejected(&orphan);
    for i in 0..3 {
        let mut bad = r.state().clone();
        if i == 0 {
            let slots = &mut bad.active_interaction_slots;
            slots.push(slots[0].clone());
        } else if i == 1 {
            bad.active_interaction_slots[0].semantic_owner = P1.0;
        } else {
            bad.interaction_session_id = Some(InteractionSessionId(String::new()));
        }
        rejected(&bad);
        force(&r, id);
    }
}

#[test]
fn operand_boundaries() {
    // Vary individual restrictions of Force of Will outside the casting pipeline.
    use engine::game::derived_views::CastingCostOperand as Operand;
    use engine::types::ability::{FilterProp, PlayerScope, QuantityExpr, QuantityRef, TypeFilter};
    use engine::types::mana::ManaColor::*;
    let (r, id) = local(false);
    force(&r, id);
    let AdditionalCost::Choice(rows) = offer(&r, id).0 else {
        panic!()
    };
    let AbilityCost::Composite { costs } = &rows[0] else {
        panic!()
    };
    let [life, hand] = costs.as_slice() else {
        panic!()
    };
    let composite = |costs| AbilityCost::Composite { costs };
    let fixed = |value| AbilityCost::PayLife {
        amount: QuantityExpr::Fixed { value },
    };
    let other = |cost: &AbilityCost| {
        assert_eq!(
            Operand::describe(cost),
            None,
            "expected whole price refusal: {cost:?}"
        )
    };
    for c in [
        "{0}",
        "{3}",
        "{2}{U}{U}",
        "{W}{U}{B}{R}{G}",
        "{2}{B/G}{B/G}",
    ] {
        assert_eq!(
            Operand::describe(&AbilityCost::Mana { cost: price(c) }),
            Some(Operand::Mana { cost: price(c) })
        );
    }
    other(&AbilityCost::Mana { cost: price("{X}") });
    for value in [0, -1] {
        other(&AbilityCost::PayEnergy {
            amount: QuantityExpr::Fixed { value },
        });
    }
    other(&AbilityCost::CollectEvidence { amount: 0 });
    other(&AbilityCost::ManaDynamic {
        quantity: QuantityExpr::Fixed { value: 1 },
        printed: None,
    });
    other(&AbilityCost::Mana {
        cost: ManaCost::SelfManaCost,
    });
    assert_eq!(
        Operand::describe(&fixed(i32::MAX)),
        Some(Operand::Life {
            amount: i32::MAX as u32
        })
    );
    for invalid in [
        fixed(0),
        fixed(-1),
        AbilityCost::PayLife {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: PlayerScope::Controller,
                },
            },
        },
    ] {
        other(&invalid);
        other(&composite(vec![invalid, hand.clone()]));
    }
    for color in [White, Blue, Black, Red, Green] {
        for count in [1, 2] {
            let mut edited = hand.clone();
            let AbilityCost::Exile {
                count: n,
                filter: Some(TargetFilter::Typed(f)),
                ..
            } = &mut edited
            else {
                panic!()
            };
            *n = count;
            f.properties[0] = FilterProp::HasColor { color };
            assert_eq!(
                Operand::describe(&edited),
                Some(Operand::ExileFromHand {
                    color,
                    count,
                    life: None
                })
            );
            assert_eq!(
                Operand::describe(&composite(vec![fixed(4), edited])),
                Some(Operand::ExileFromHand {
                    color,
                    count,
                    life: Some(4)
                })
            );
        }
    }
    for i in 0..17 {
        let mut bad = hand.clone();
        let AbilityCost::Exile {
            count,
            zone,
            filter,
        } = &mut bad
        else {
            panic!()
        };
        let Some(TargetFilter::Typed(f)) = filter else {
            panic!()
        };
        match i {
            0 => *count = 0,
            1 => *count = 3,
            2 => *zone = None,
            3 => *zone = Some(Zone::Graveyard),
            4 => *filter = None,
            5 => *filter = Some(TargetFilter::Any),
            6 => f.controller = None,
            7 => f.controller = Some(ControllerRef::Opponent),
            8 => f.type_filters.clear(),
            9 => f.type_filters.push(TypeFilter::Creature),
            10 => f.type_filters[0] = TypeFilter::Creature,
            11 => {
                f.properties.pop();
            }
            12 => f.properties.push(f.properties[0].clone()),
            13 => f.properties.reverse(),
            14 => f.properties[0] = f.properties[1].clone(),
            15 => {
                f.properties[1] = FilterProp::InZone {
                    zone: Zone::Library,
                }
            }
            _ => f.properties[1] = f.properties[0].clone(),
        }
        other(&bad);
        other(&composite(vec![life.clone(), bad]));
    }
    for legs in [
        vec![life.clone()],
        vec![hand.clone(), life.clone()],
        vec![AbilityCost::Tap, hand.clone()],
        vec![life.clone(), AbilityCost::Tap],
        vec![life.clone(), rows[0].clone()],
        vec![life.clone(), hand.clone(), AbilityCost::Tap],
    ] {
        other(&composite(legs));
    }
}

pub(super) fn record_frames(frames: &mut Value) {
    use super::bargain::capture;

    hand_exile_offers(|key, r, _, _, _, _| frames[key] = capture(&r, P0));
    granted_offers(|key, r, _, _| {
        if matches!(key, "CastSuns" | "CastEnergy" | "CastEvidence") {
            frames[key] = capture(&r, P0);
        }
    });

    let (mut r, id) = local(false);
    force(&r, id);
    frames["CastLocal"] = super::kicker::capture(&r, P0);
    elections::bind(&mut r);
    force(&r, id);
    frames["Force"] = capture(&r, P0);
    let (r, id) = elections::board(shared_card_db().unwrap(), FORCE, false, P1);
    force(&r, id);
    frames["CastDelegated"] = capture(&r, P1);
    let (mut r, id, _) = response(FORCE, "CCCUU", ("Opt", 1), false, P0, P1);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("guest".into())).unwrap();
    force(&r, id);
    frames["CastGuest"] = capture(&r, P1);
    let (mut r, id) = local(true);
    elections::bind(&mut r);
    question(
        &r,
        id,
        exile(ManaColor::Blue, 1, Some(1)),
        "NextAlternative",
    );
    frames["CastFirst"] = capture(&r, P0);
    answer(&mut r, 1);
    zero(&r, id);
    frames["CastGrant"] = capture(&r, P0);
    for (key, name, blue, budget, operand) in [
        (
            "CastTwo",
            "Commandeer",
            2,
            "CCCCCUU",
            exile(ManaColor::Blue, 2, None),
        ),
        (
            "CastWaiver",
            FIERCE,
            0,
            "CUU",
            json!({"type":"WithoutPayingManaCost"}),
        ),
    ] {
        let (mut r, id, _) = response(name, budget, ("Opt", blue), name == FIERCE, P0, P0);
        elections::bind(&mut r);
        last(&r, id, operand);
        frames[key] = capture(&r, P0);
    }
    let (r, id, _) = removal("Snuff Out", None, true);
    last(&r, id, json!({"type":"Life","amount":4}));
    frames["CastLife"] = capture(&r, P0);
    let (mut r, id) = elections::board(shared_card_db().unwrap(), "Fireblast", false, P0);
    elections::bind(&mut r);
    last(&r, id, Value::Null);
    frames["CastOther"] = capture(&r, P0);
    let (r, _) = super::kicker::hidden_offer("Fireblast");
    withheld(r.state());
    frames["RedactedFireblast"] = capture(&r, P0);
}

fn browser_saves(refresh: bool) {
    let (fierce, id, _) = response(FIERCE, "CUU", ("Opt", 0), true, P0, P0);
    last(&fierce, id, json!({"type":"WithoutPayingManaCost"}));
    let (force_board, id) = local(false);
    force(&force_board, id);
    for (key, r) in [("Force", force_board), ("Fierce", fierce)] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../client/e2e/casting-{key}.state.json"));
        let mut state = r.state().clone();
        assert!(state.interaction_session_id.is_none());
        state.capture_rng_word_pos();
        let envelope = TrustedGameStateEnvelope::capture(state);
        if refresh {
            std::fs::write(path, serde_json::to_vec(&envelope).unwrap()).unwrap();
        } else {
            // Compare what the save shows, not its bytes, so an unrelated
            // change to the state format does not fail this test.
            let saved: TrustedGameStateEnvelope =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let mut state = saved.into_game_state();
            hydrate(&mut state);
            assert_eq!(choice(&GameRunner::from_state(state), P0), choice(&r, P0));
        }
    }
}
#[test]
#[ignore = "refresh election browser saves from unbound casts"]
fn capture_casting_cost_saves() {
    browser_saves(true);
}
#[test]
fn casting_cost_saves() {
    browser_saves(false);
}
