//! A trigger condition checked while another trigger resolves reads its own event, and a
//! post-effect "if its power is ..." is checked only as the ability resolves.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn card(s: &mut GameScenario, p: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(p, name, zone, shared_card_db().unwrap())
}

fn fund(r: &mut GameRunner, color: ManaType, n: usize) {
    for _ in 0..n {
        r.state_mut().players[0]
            .mana_pool
            .add(ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn pass_both(r: &mut GameRunner) {
    for _ in 0..2 {
        r.act(GameAction::PassPriority).unwrap();
    }
}

fn decide(r: &mut GameRunner, accept: bool) {
    let waiting_for = &r.state().waiting_for;
    assert!(
        matches!(
            waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "{waiting_for:?}"
    );
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
}

/// A priority window whose stack holds exactly these sources, bottom first.
fn assert_stack(r: &GameRunner, sources: &[ObjectId]) {
    let state = r.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    let on_stack: Vec<_> = state.stack.iter().map(|entry| entry.source_id).collect();
    assert_eq!(on_stack, sources);
}

struct NestedEntry {
    r: GameRunner,
    knight: ObjectId,
    selvala: ObjectId,
    unsummon: ObjectId,
    top_card: ObjectId,
}

/// Sun Titan's enter trigger returns Knight of the Ebon Legion (1/2) while the
/// opponent controls Selvala. Her trigger on the Knight is left on the stack.
fn titan_returns_knight() -> NestedEntry {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Island"]);
    let selvala = card(&mut s, P1, "Selvala, Heart of the Wilds", Zone::Battlefield);
    let titan = card(&mut s, P0, "Sun Titan", Zone::Hand);
    let unsummon = card(&mut s, P0, "Unsummon", Zone::Hand);
    let knight = card(&mut s, P0, "Knight of the Ebon Legion", Zone::Graveyard);
    let mut r = s.build();
    let top_card = r.state().library_of(P0)[0];
    fund(&mut r, ManaType::White, 6);
    r.cast(titan).commit();
    pass_both(&mut r);
    assert_stack(&r, &[titan, selvala]);
    pass_both(&mut r);
    decide(&mut r, false);
    assert_stack(&r, &[titan]);
    pass_both(&mut r);
    decide(&mut r, true);
    assert_eq!(r.state().objects[&knight].zone, Zone::Battlefield);
    // CR 603.5: her trigger goes on the stack whatever the Knight's power is.
    assert_stack(&r, &[selvala]);
    NestedEntry {
        r,
        knight,
        selvala,
        unsummon,
        top_card,
    }
}

/// +3/+3 twice: 7 power beats Sun Titan's 6.
fn pump_knight_twice(n: &mut NestedEntry) {
    for _ in 0..2 {
        fund(&mut n.r, ManaType::Black, 3);
        n.r.act(GameAction::ActivateAbility {
            source_id: n.knight,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        assert_stack(&n.r, &[n.selvala, n.knight]);
        pass_both(&mut n.r);
    }
    assert_eq!(
        n.r.state().objects[&n.knight].power(Reader::Outside),
        Some(7)
    );
    assert_stack(&n.r, &[n.selvala]);
}

fn assert_draw_taken(n: &mut NestedEntry) {
    decide(&mut n.r, true);
    assert_stack(&n.r, &[]);
    assert!(n.r.state().players[0].hand.contains(&n.top_card));
}

#[test]
fn selvala_triggers_on_a_nested_entry_and_offers_no_draw_to_a_smaller_creature() {
    let mut n = titan_returns_knight();
    let hand = n.r.state().players[0].hand.clone();
    pass_both(&mut n.r);
    assert_stack(&n.r, &[]);
    assert_eq!(n.r.state().players[0].hand, hand);
}

/// CR 608.2h: power is read as Selvala's trigger resolves.
#[test]
fn selvala_offers_the_draw_when_the_nested_entrant_is_pumped_in_response() {
    let mut n = titan_returns_knight();
    pump_knight_twice(&mut n);
    pass_both(&mut n.r);
    assert_draw_taken(&mut n);
}

/// CR 608.2h: an entrant that left is read as it last existed.
#[test]
fn selvala_reads_the_last_known_power_of_a_departed_entrant() {
    let mut n = titan_returns_knight();
    pump_knight_twice(&mut n);
    fund(&mut n.r, ManaType::Blue, 1);
    n.r.cast(n.unsummon).target_object(n.knight).commit();
    pass_both(&mut n.r);
    assert_eq!(n.r.state().objects[&n.knight].zone, Zone::Hand);
    assert_stack(&n.r, &[n.selvala]);
    pass_both(&mut n.r);
    assert_draw_taken(&mut n);
}

/// CR 702.100a: evolve compares the returned creature, not the attacking Sun Titan.
#[test]
fn evolve_compares_the_creature_returned_during_an_attack_trigger() {
    for (returned, evolves) in [("Llanowar Elves", false), ("Grizzly Bears", true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let experiment = card(&mut s, P0, "Experiment One", Zone::Battlefield);
        let titan = card(&mut s, P0, "Sun Titan", Zone::Battlefield);
        let entrant = card(&mut s, P0, returned, Zone::Graveyard);
        let mut r = s.build();
        r.advance_to_combat();
        r.declare_attackers(&[(titan, AttackTarget::Player(P1))])
            .unwrap();
        assert_stack(&r, &[titan]);
        pass_both(&mut r);
        decide(&mut r, true);
        assert_eq!(r.state().objects[&entrant].zone, Zone::Battlefield);
        if evolves {
            assert_stack(&r, &[experiment]);
            pass_both(&mut r);
        }
        assert_stack(&r, &[]);
        let counters = r.state().objects[&experiment]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1);
        assert_eq!(counters.copied().unwrap_or(0), u32::from(evolves));
    }
}

/// CR 608.2h: Witch-Maw Nephilim's own power is read as the attack trigger
/// resolves, not that of the creature attacking beside it.
#[test]
fn witch_maw_nephilim_checks_its_power_on_resolution() {
    for pumped in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let nephilim = card(&mut s, P0, "Witch-Maw Nephilim", Zone::Battlefield);
        let growths = [(); 3].map(|()| card(&mut s, P0, "Giant Growth", Zone::Hand));
        let mut r = s.build();
        r.advance_to_combat();
        r.declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (nephilim, AttackTarget::Player(P1)),
        ])
        .unwrap();
        assert_stack(&r, &[nephilim]);
        if pumped {
            for growth in growths {
                fund(&mut r, ManaType::Green, 1);
                r.cast(growth).target_object(nephilim).commit();
                // Its own cast trigger resolves first; the counters are declined.
                pass_both(&mut r);
                decide(&mut r, false);
                pass_both(&mut r);
            }
            assert_eq!(
                r.state().objects[&nephilim].power(Reader::Outside),
                Some(10)
            );
            assert_stack(&r, &[nephilim]);
        }
        pass_both(&mut r);
        assert_stack(&r, &[]);
        assert_eq!(
            r.state().objects[&nephilim].has_keyword(&Keyword::Trample),
            pumped
        );
    }
}
