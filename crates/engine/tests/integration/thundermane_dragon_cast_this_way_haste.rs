//! Thundermane Dragon — the top-of-library cast permission's "this way" gains
//! rider with a stated duration.
//!
//! Verbatim Oracle text (Scryfall / MTGJSON 5.3.0+20261201):
//! "Flying
//! You may look at the top card of your library any time.
//! You may cast creature spells with power 4 or greater from the top of your
//! library. If you cast a creature spell this way, it gains haste until end of
//! turn."
//!
//! Bolas's Citadel (multi-authority fixture, verbatim):
//! "You may look at the top card of your library any time.
//! You may play lands and cast spells from the top of your library. If you cast
//! a spell this way, pay life equal to its mana value rather than pay its mana
//! cost.
//! {T}, Sacrifice ten nonland permanents: Each opponent loses 10 life."
//!
//! CR 611.3d — a static ability that permits a permanent spell's cast and grants
//! it an ability that functions on the battlefield: the ability lasts as long as
//! the effect states, an exception to CR 611.3a–b (locked to the object, not
//! ended by the source leaving). CR 400.7b — the grant continues to apply to the
//! permanent the spell becomes. CR 514.2 — "until end of turn" effects end in
//! the cleanup step. CR 400.7 — the permanent that changes zones is a new object
//! without the grant. CR 400.7h — only a spell cast "this way" (through this
//! permission) gets the rider. CR 118.9 — Citadel's life payment is an
//! alternative cost, so the permission actually used is observable as the
//! payment.
//!
//! The library and hand creatures are textless vanilla bodies named after
//! printed vanilla creatures (Craw Wurm 6/4 {4}{G}{G}; Hill Giant 3/3 {3}{R});
//! the behaviour under test is entirely the verbatim Oracle text above.

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const THUNDERMANE: &str = "Flying\nYou may look at the top card of your library any time.\nYou may cast creature spells with power 4 or greater from the top of your library. If you cast a creature spell this way, it gains haste until end of turn.";

const BOLAS_CITADEL: &str = "You may look at the top card of your library any time.\nYou may play lands and cast spells from the top of your library. If you cast a spell this way, pay life equal to its mana value rather than pay its mana cost.\n{T}, Sacrifice ten nonland permanents: Each opponent loses 10 life.";

/// Craw Wurm's printed cost, {4}{G}{G} (mana value 6).
fn craw_wurm_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        generic: 4,
    }
}

/// Six green units — exactly Craw Wurm's {4}{G}{G}.
fn six_green() -> Vec<ManaUnit> {
    (0..6)
        .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
        .collect()
}

fn add_thundermane(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Thundermane Dragon", 4, 4, THUNDERMANE)
        .id()
}

fn add_citadel(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Bolas's Citadel", BOLAS_CITADEL)
        .id()
}

fn add_craw_wurm_to_library_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Craw Wurm", 6, 4)
        .with_mana_cost(craw_wurm_cost())
        .id()
}

/// Thundermane Dragon on P0's battlefield, Craw Wurm on top of P0's library,
/// six green mana in the pool, P0's precombat main phase.
fn build_thundermane_runner() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let thundermane = add_thundermane(&mut scenario);
    let top = add_craw_wurm_to_library_top(&mut scenario);
    scenario.with_mana_pool(P0, six_green());
    (scenario.build(), thundermane, top)
}

fn has_haste(runner: &GameRunner, id: ObjectId) -> bool {
    object_has_effective_keyword_kind(runner.state(), id, KeywordKind::Haste)
}

fn spell_cast_event_for(events: &[GameEvent], id: ObjectId) -> bool {
    events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == id))
}

/// Cast `top` through the production cast pipeline and resolve it; asserts
/// the completion boundary (cast event, battlefield, empty stack, priority).
fn cast_and_resolve(runner: &mut GameRunner, spell: ObjectId) {
    let outcome = runner.cast(spell).resolve();
    assert!(
        spell_cast_event_for(outcome.events(), spell),
        "reach guard: the spell must be cast, events {:?}",
        outcome.events()
    );
    assert_eq!(
        outcome.zone_of(spell),
        Zone::Battlefield,
        "the creature spell must resolve onto the battlefield"
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the cast must complete back to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority through the production turn structure until the next turn
/// begins (CR 500.1), declaring no attackers or blockers.
fn drive_to_next_turn(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..128 {
        if runner.state().turn_number > start {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                if runner.declare_attackers(&[]).is_err() {
                    runner.pass_both_players();
                }
            }
            WaitingFor::DeclareBlockers { .. } => {
                if runner.declare_blockers(&[]).is_err() {
                    runner.pass_both_players();
                }
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            _ => runner.pass_both_players(),
        }
    }
    panic!(
        "never reached the next turn; stuck in {:?} at {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

/// V1 — CR 400.7b + CR 611.3d + CR 702.10a: the creature cast from the top of
/// the library through Thundermane's permission has haste on the battlefield.
/// Reverting the static-route rider (or its latch/install) leaves it without
/// haste.
#[test]
fn creature_cast_from_top_gains_haste() {
    let (mut runner, _thundermane, top) = build_thundermane_runner();
    assert!(
        !has_haste(&runner, top),
        "the library card has no haste before the cast"
    );
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "the creature cast this way must have haste"
    );
}

/// V2 — CR 514.2 + CR 611.3d: the haste lasts until end of turn — it is gone
/// once this turn's cleanup step has passed. A permanent install of the rider
/// would keep it.
#[test]
fn haste_ends_at_cleanup() {
    let (mut runner, _thundermane, top) = build_thundermane_runner();
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "reach guard: haste is present this turn"
    );
    drive_to_next_turn(&mut runner);
    assert_eq!(
        runner.state().objects.get(&top).map(|obj| obj.zone),
        Some(Zone::Battlefield),
        "reach guard: the creature is still on the battlefield"
    );
    assert!(
        !has_haste(&runner, top),
        "the until-end-of-turn haste must end in the cleanup step"
    );
}

/// V3 — CR 611.3d (exception to CR 611.3b): the granted haste does not end when
/// Thundermane Dragon leaves the battlefield.
#[test]
fn haste_survives_thundermane_leaving() {
    let (mut runner, thundermane, top) = build_thundermane_runner();
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "reach guard: haste is present before Thundermane leaves"
    );
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        thundermane,
        Zone::Graveyard,
        &mut events,
    );
    engine::game::layers::flush_layers(runner.state_mut());
    assert_ne!(
        runner.state().objects.get(&thundermane).map(|obj| obj.zone),
        Some(Zone::Battlefield),
        "reach guard: Thundermane left the battlefield"
    );
    assert!(
        has_haste(&runner, top),
        "the haste is locked to the cast creature and survives its source leaving"
    );
}

/// V4 — CR 400.7h: only a spell cast "this way" gets the rider. The same
/// creature cast from hand with Thundermane on the battlefield has no haste.
#[test]
fn hand_cast_gains_no_haste() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_thundermane(&mut scenario);
    let from_hand = scenario
        .add_creature_to_hand(P0, "Craw Wurm", 6, 4)
        .with_mana_cost(craw_wurm_cost())
        .id();
    scenario.with_mana_pool(P0, six_green());
    let mut runner = scenario.build();
    cast_and_resolve(&mut runner, from_hand);
    assert!(
        !has_haste(&runner, from_hand),
        "a creature cast from hand is not cast this way and gains no haste"
    );
}

/// V5 — CR 400.7h + CR 608.2c + CR 118.9: with Thundermane Dragon and Bolas's
/// Citadel both admitting the same top card, the rider follows the permission
/// actually used. Citadel's alternative cost makes the used permission
/// observable: a cast paid with mana (life unchanged) was Thundermane's and has
/// haste; a cast paid with life (mana unspent) was Citadel's and has none. The
/// test asserts this coupling on both battlefield orders, never which
/// permission is elected; at least one order must elect Thundermane.
#[test]
fn rider_follows_the_permission_used() {
    let mut boards_with_haste = 0;
    for thundermane_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        if thundermane_first {
            add_thundermane(&mut scenario);
            add_citadel(&mut scenario);
        } else {
            add_citadel(&mut scenario);
            add_thundermane(&mut scenario);
        }
        let top = add_craw_wurm_to_library_top(&mut scenario);
        scenario.with_mana_pool(P0, six_green());
        scenario.with_life(P0, 20);
        let mut runner = scenario.build();

        let outcome = runner.cast(top).resolve();
        assert!(
            spell_cast_event_for(outcome.events(), top),
            "reach guard (thundermane_first = {thundermane_first}): the top card must be cast"
        );
        assert_eq!(outcome.zone_of(top), Zone::Battlefield);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));

        let haste = has_haste(&runner, top);
        let life = runner.life(P0);
        let pool = outcome.mana_pool_total(P0);
        let paid_with_mana = life == 20 && pool == 0;
        let paid_with_life = life == 14 && pool == 6;
        assert!(
            paid_with_mana || paid_with_life,
            "the cast must be paid by exactly one permission's terms \
             (thundermane_first = {thundermane_first}): life {life}, pool {pool}"
        );
        assert_eq!(
            haste, paid_with_mana,
            "haste iff the cast used Thundermane's permission (mana paid, life unchanged) \
             (thundermane_first = {thundermane_first}): life {life}, pool {pool}"
        );
        assert_eq!(
            !haste, paid_with_life,
            "no haste iff the cast used Citadel's permission (life paid, mana unspent) \
             (thundermane_first = {thundermane_first}): life {life}, pool {pool}"
        );
        boards_with_haste += usize::from(haste);
    }
    assert!(
        boards_with_haste >= 1,
        "reach guard: at least one board order must elect Thundermane's permission"
    );
}

/// V12 — CR 400.7: the hasty permanent that leaves the battlefield and returns
/// is a new object without the granted haste.
#[test]
fn new_object_after_zone_change_has_no_haste() {
    let (mut runner, _thundermane, top) = build_thundermane_runner();
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "reach guard: haste is present before the bounce"
    );
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), top, Zone::Hand, &mut events);
    let in_hand = runner
        .state()
        .players
        .iter()
        .find(|player| player.id == P0)
        .and_then(|player| {
            player.hand.iter().copied().find(|id| {
                runner
                    .state()
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.name == "Craw Wurm")
            })
        })
        .expect("the bounced creature is in hand");
    engine::game::zones::move_to_zone(runner.state_mut(), in_hand, Zone::Battlefield, &mut events);
    engine::game::layers::flush_layers(runner.state_mut());
    let returned = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|obj| obj.name == "Craw Wurm")
        })
        .expect("reach guard: the creature returned to the battlefield");
    assert!(
        !has_haste(&runner, returned),
        "the returned permanent is a new object without the granted haste"
    );
}
