//! PRODUCTION-PATH repro for Springheart Nantuko: loads the real card-data.json
//! ability structure via `add_real_card` + `rehydrate_game_from_card_db`, rather
//! than re-parsing the Oracle text. This exercises the exact typed structure the
//! deployed app uses (serialization → deserialization round-trip).

use super::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, ResolvedAbility};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastingVariant, StackEntryKind, TriggerSourceContext, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn insect_tokens(runner: &engine::game::scenario::GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| {
            o.is_token
                && o.zone == Zone::Battlefield
                && o.controller == P0
                && o.card_types.subtypes.iter().any(|s| s == "Insect")
        })
        .count()
}

fn grizzly_copies(runner: &engine::game::scenario::GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.name == "Grizzly Bears")
        .count()
}

fn resolve_landfall(
    runner: &mut GameRunner,
    forest: ObjectId,
    nantuko: ObjectId,
    accept: Option<bool>,
) {
    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("play Forest");
    assert_eq!(runner.state().stack.len(), 1, "landfall triggers");
    assert_eq!(runner.state().stack[0].source_id, nantuko);
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner
            .act(GameAction::PassPriority)
            .expect("pass on landfall");
    }
    if let Some(accept) = accept {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == nantuko)
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .expect("decide on Nantuko's payment");
    }
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution left {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn springheart_realdb_attached_accept_makes_copy() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host_id = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let sh_id = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::Green);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // CR 702.103b: attach in the real bestowed-Aura form. A printed creature
    // hand-attached to a creature is exactly what CR 704.5p sentence 1 sweeps.
    runner.attach_as_bestowed_aura(sh_id, host_id);
    // Floating mana so the pay clearly succeeds.
    for ty in [ManaType::Green, ManaType::Green] {
        runner.state_mut().players[0]
            .mana_pool
            .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
    }

    resolve_landfall(&mut runner, forest, sh_id, Some(true));
    assert_eq!(grizzly_copies(&runner), 1, "accept → copy of host");
    assert_eq!(
        insect_tokens(&runner),
        0,
        "no insect fallback when copy made"
    );
}

#[test]
fn springheart_realdb_attached_decline_makes_insect() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host_id = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let sh_id = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // CR 702.103b: attach in the real bestowed-Aura form. A printed creature
    // hand-attached to a creature is exactly what CR 704.5p sentence 1 sweeps.
    runner.attach_as_bestowed_aura(sh_id, host_id);
    // CR 118.3 + CR 608.2d: fund the decliner with {1}{G} floating mana
    // (mirroring the accept test) so the pay prompt is reachable and the
    // decline runs the genuine decline branch instead of being suppressed.
    for ty in [ManaType::Green, ManaType::Green] {
        runner.state_mut().players[0]
            .mana_pool
            .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
    }

    resolve_landfall(&mut runner, forest, sh_id, Some(false));
    assert_eq!(insect_tokens(&runner), 1, "decline → insect fallback token");
    assert_eq!(grizzly_copies(&runner), 0, "no copy when declined");
}

#[test]
fn springheart_realdb_unattached_no_prompt_makes_insect() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let sh_id = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for ty in [ManaType::Green, ManaType::Green] {
        runner.state_mut().players[0]
            .mana_pool
            .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
    }

    resolve_landfall(&mut runner, forest, sh_id, None);
    assert_eq!(
        insect_tokens(&runner),
        1,
        "unattached → insect fallback token"
    );
    assert_eq!(grizzly_copies(&runner), 0, "no copy when unattached");
}

#[test]
fn springheart_realdb_same_landfall_order_changes_champion_counters() {
    let db = shared_card_db().expect("integration card fixture");
    for (champion_first, expected_counters) in [(true, 1), (false, 0)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let champion = scenario.add_real_card(P0, "Champion of the Parish", Zone::Battlefield, db);
        let vanguard = scenario.add_real_card(P0, "Elite Vanguard", Zone::Battlefield, db);
        let champion_aura =
            scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
        let vanguard_aura =
            scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
        let forest = scenario.add_land_to_hand(P0, "Forest").id();
        let mana = [
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Colorless,
        ];
        scenario.with_mana_pool(
            P0,
            mana.into_iter()
                .map(|ty| ManaUnit::new(ty, ObjectId(0), false, vec![]))
                .collect(),
        );

        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        runner.attach_as_bestowed_aura(champion_aura, champion);
        runner.attach_as_bestowed_aura(vanguard_aura, vanguard);
        let card_id = runner.state().objects[&forest].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: forest,
                card_id,
            })
            .expect("P0 plays one Forest");

        let WaitingFor::OrderTriggers {
            player: P0,
            triggers,
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected P0 to order two Nantuko triggers, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(triggers.len(), 2);
        assert_eq!(
            runner.state().objects[&champion_aura].attached_to,
            Some(champion.into())
        );
        assert_eq!(
            runner.state().objects[&vanguard_aura].attached_to,
            Some(vanguard.into())
        );

        // CR 603.3b and CR 405.5: submit bottom to top, then resolve top first.
        let placement = if champion_first {
            [vanguard_aura, champion_aura]
        } else {
            [champion_aura, vanguard_aura]
        };
        let order = placement
            .iter()
            .map(|source| {
                triggers
                    .iter()
                    .position(|trigger| trigger.source_id == *source)
                    .expect("each Nantuko is listed in the prompt")
            })
            .collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("choose the Landfall order");

        let mut payments = placement.into_iter().rev();
        // At most five resolutions: two Landfall abilities and up to three Champion triggers.
        for _ in 0..12 {
            let waiting = &runner.state().waiting_for;
            let action = if matches!(waiting, WaitingFor::Priority { player: P0 | P1 })
                && !runner.state().stack.is_empty()
            {
                GameAction::PassPriority
            } else if matches!(waiting, WaitingFor::Priority { player: P0 }) {
                break;
            } else {
                let WaitingFor::OptionalEffectChoice {
                    player: P0,
                    source_id,
                    ..
                } = waiting
                else {
                    panic!("unexpected prompt during ordered Landfall: {waiting:?}");
                };
                assert_eq!(Some(*source_id), payments.next(), "pay in the chosen order");
                GameAction::DecideOptionalEffect { accept: true }
            };
            runner
                .act(action)
                .expect("resolve Landfall and Champion triggers");
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(payments.next(), None, "both optional payments were offered");
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            0,
            "both payments succeeded"
        );
        assert_eq!(insect_tokens(&runner), 0);

        for (name, counters) in [
            ("Champion of the Parish", expected_counters),
            ("Elite Vanguard", 0),
        ] {
            let mut copies = runner
                .state()
                .objects
                .values()
                .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.name == name);
            let copy = copies
                .next()
                .expect("each attachment produced a named token");
            assert!(copies.next().is_none(), "expected exactly one {name} token");
            assert_eq!((copy.owner, copy.controller), (P0, P0));
            assert_eq!(
                copy.counters
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                counters,
                "{name} copy, Champion resolves first: {champion_first}"
            );
        }
    }
}

fn assert_priority(runner: &GameRunner, expected: PlayerId) {
    let waiting = &runner.state().waiting_for;
    assert!(
        matches!(waiting, WaitingFor::Priority { player } if *player == expected),
        "expected priority for {expected:?}, got {waiting:?}"
    );
}

fn pass_from(runner: &mut GameRunner, player: PlayerId) -> Vec<GameEvent> {
    assert_priority(runner, player);
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority")
        .events
}

fn fund(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for &color in mana {
        runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn current_ref(runner: &GameRunner, object: ObjectId) -> ObjectIncarnationRef {
    ObjectIncarnationRef::of(object, runner.state().objects[&object].incarnation)
}

fn assert_pending_trigger(runner: &GameRunner, source: ObjectIncarnationRef) -> ObjectId {
    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        1,
        "expected one pending trigger, got {stack:?}"
    );
    let entry = &stack[0];
    assert_eq!((entry.source_id, entry.controller), (source.object_id, P0));
    assert!(matches!(
        entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    let stamp = entry.ability().unwrap().trigger_source.as_ref().unwrap();
    assert_eq!(stamp.identity.reference, source);
    entry.id
}

fn resolve_response(
    runner: &mut GameRunner,
    source: ObjectIncarnationRef,
    spell: ObjectId,
    target: ObjectId,
    mana: &[ManaType],
) -> Vec<GameEvent> {
    let pending = assert_pending_trigger(runner, source);
    pass_from(runner, P0);
    assert_priority(runner, P1);
    assert_eq!(assert_pending_trigger(runner, source), pending);
    fund(runner, P1, mana);
    runner.cast(spell).target_object(target).commit();
    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        2,
        "expected the trigger and response, got {stack:?}"
    );
    let (trigger, response) = (&stack[0], &stack[1]);
    assert_eq!(
        (trigger.id, response.source_id, response.controller),
        (pending, spell, P1)
    );
    assert!(matches!(response.kind, StackEntryKind::Spell { .. }));
    pass_from(runner, P1);
    assert_eq!(runner.state().stack.len(), 2);
    let events = pass_from(runner, P0);
    assert_priority(runner, P0);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(assert_pending_trigger(runner, source), pending);
    events
}

fn departure(events: &[GameEvent], from: ObjectIncarnationRef, to: Zone) -> &TriggerSourceContext {
    let observed = events
        .iter()
        .find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to: destination,
                record,
                ..
            } if *object_id == from.object_id && *destination == to => {
                record.trigger_source_context()
            }
            _ => None,
        })
        .expect("battlefield departure with its source context");
    assert_eq!(observed.identity.reference, from);
    observed
}

fn pass_into_trigger(runner: &mut GameRunner, source: ObjectIncarnationRef) {
    let pending = assert_pending_trigger(runner, source);
    pass_from(runner, P0);
    assert_eq!(assert_pending_trigger(runner, source), pending);
    pass_from(runner, P1);
    assert!(runner.state().stack.iter().all(|entry| entry.id != pending));
}

fn expect_optional_offer(runner: &GameRunner, source: ObjectIncarnationRef) -> &ResolvedAbility {
    let waiting = &runner.state().waiting_for;
    let WaitingFor::OptionalEffectChoice {
        player: P0,
        source_id,
        ..
    } = waiting
    else {
        panic!("expected optional offer for {source:?}, got {waiting:?}");
    };
    assert_eq!(*source_id, source.object_id);
    let frame = runner
        .state()
        .active_optional_effect_frame()
        .expect("parked optional ability");
    assert_eq!(
        frame
            .ability
            .trigger_source
            .as_ref()
            .unwrap()
            .identity
            .reference,
        source
    );
    &frame.ability
}

struct PendingLandfall {
    runner: GameRunner,
    nantuko: ObjectIncarnationRef,
    bears: ObjectIncarnationRef,
    naturalize: ObjectId,
    slip_out_the_back: ObjectId,
    flicker: ObjectId,
}

impl PendingLandfall {
    fn new(host_controller: PlayerId) -> Self {
        let db = shared_card_db().expect("integration card database");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario.add_real_card(host_controller, "Grizzly Bears", Zone::Battlefield, db);
        let nantuko = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Hand, db);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
        let naturalize = scenario.add_real_card(P1, "Naturalize", Zone::Hand, db);
        let slip_out_the_back = scenario.add_real_card(P1, "Slip Out the Back", Zone::Hand, db);
        let flicker = scenario.add_real_card(P1, "Flicker of Fate", Zone::Hand, db);
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

        // CR 702.103a + CR 702.103b: announce the printed bestow cost and target.
        fund(&mut runner, P0, &[ManaType::Colorless, ManaType::Green]);
        runner
            .cast(nantuko)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .casting_variant(CastingVariant::Bestow)
            .target_object(bears)
            .commit();
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, nantuko);
        pass_from(&mut runner, P0);
        pass_from(&mut runner, P1);
        assert_priority(&runner, P0);
        assert!(runner.state().stack.is_empty());
        let aura = &runner.state().objects[&nantuko];
        assert_eq!(
            (aura.zone, aura.attached_to),
            (Zone::Battlefield, Some(bears.into()))
        );
        assert!(aura
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Aura"));
        let nantuko = current_ref(&runner, nantuko);
        let bears = current_ref(&runner, bears);
        assert_eq!(runner.state().players[0].mana_pool.total(), 0);
        fund(&mut runner, P0, &[ManaType::Colorless, ManaType::Green]);
        let card_id = runner.state().objects[&forest].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: forest,
                card_id,
            })
            .expect("P0 plays Forest");
        assert_pending_trigger(&runner, nantuko);
        Self {
            runner,
            nantuko,
            bears,
            naturalize,
            slip_out_the_back,
            flicker,
        }
    }

    fn naturalize(&mut self, linked_host: Option<ObjectId>) {
        let events = resolve_response(
            &mut self.runner,
            self.nantuko,
            self.naturalize,
            self.nantuko.object_id,
            &[ManaType::Colorless, ManaType::Green],
        );
        let previous = departure(&events, self.nantuko, Zone::Graveyard);
        assert_eq!(previous.attached_to, linked_host.map(Into::into));
        assert_eq!(
            previous
                .lki
                .subtypes
                .iter()
                .any(|subtype| subtype == "Aura"),
            linked_host.is_some()
        );
        let graveyard = &self.runner.state().objects[&self.nantuko.object_id];
        assert_eq!(
            (graveyard.zone, graveyard.attached_to),
            (Zone::Graveyard, None)
        );
    }

    fn assert_same_host(&self, controller: PlayerId) {
        let host = &self.runner.state().objects[&self.bears.object_id];
        assert_eq!(current_ref(&self.runner, host.id), self.bears);
        assert_eq!(
            (host.zone, host.controller),
            (Zone::Battlefield, controller)
        );
        assert!(host.card_types.core_types.contains(&CoreType::Creature));
    }

    fn resolve(self, payment: Option<bool>) -> GameRunner {
        let Self {
            mut runner,
            nantuko,
            ..
        } = self;
        assert_eq!(runner.state().players[0].mana_pool.total(), 2);
        assert!(runner.state().players[0]
            .mana_pool
            .units()
            .any(|unit| unit.color == ManaType::Green));
        pass_into_trigger(&mut runner, nantuko);
        if let Some(accept) = payment {
            let pay = expect_optional_offer(&runner, nantuko);
            assert!(matches!(pay.effect, Effect::PayCost { .. }));
            let copy = pay
                .sub_ability
                .as_ref()
                .expect("payment's copy instruction");
            assert!(matches!(copy.effect, Effect::CopyTokenOf { .. }));
            assert_eq!(
                copy.trigger_source.as_ref().unwrap().identity.reference,
                nantuko
            );
            runner
                .act(GameAction::DecideOptionalEffect { accept })
                .expect("answer Nantuko's payment offer");
        }
        assert_priority(&runner, P0);
        assert!(runner.state().stack.is_empty());
        let paid = payment == Some(true);
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            if paid { 0 } else { 2 }
        );
        assert_eq!(
            grizzly_copies(&runner),
            usize::from(paid),
            "Bears copies after Landfall"
        );
        assert_eq!(insect_tokens(&runner), usize::from(!paid));
        if paid {
            let token = runner
                .state()
                .objects
                .values()
                .find(|obj| {
                    obj.is_token && obj.zone == Zone::Battlefield && obj.name == "Grizzly Bears"
                })
                .unwrap();
            assert_eq!((token.owner, token.controller), (P0, P0));
        }
        runner
    }
}

// CR 113.7a + CR 608.2h: removal of the source does not remove its stacked
// trigger. Its departing Aura identifies the original, still-live Bears.
#[test]
fn springheart_realdb_naturalize_accepts_payment() {
    let mut landfall = PendingLandfall::new(P0);
    landfall.naturalize(Some(landfall.bears.object_id));
    landfall.assert_same_host(P0);
    landfall.resolve(Some(true));
}

#[test]
fn springheart_realdb_naturalize_declines_payment() {
    let mut landfall = PendingLandfall::new(P0);
    landfall.naturalize(Some(landfall.bears.object_id));
    landfall.assert_same_host(P0);
    landfall.resolve(Some(false));
}

#[test]
fn springheart_realdb_naturalize_then_phase_out_host_skips_payment() {
    let mut landfall = PendingLandfall::new(P0);
    let bears = landfall.bears.object_id;
    landfall.naturalize(Some(bears));
    landfall.assert_same_host(P0);
    assert!(landfall.runner.state().objects[&bears].is_phased_in());
    resolve_response(
        &mut landfall.runner,
        landfall.nantuko,
        landfall.slip_out_the_back,
        bears,
        &[ManaType::Blue],
    );
    // CR 702.26b + CR 702.26d: the same permanent is still stored on the
    // battlefield, but cannot count as a creature the ability's controller controls.
    landfall.assert_same_host(P0);
    assert!(landfall.runner.state().objects[&bears].is_phased_out());
    landfall.resolve(None);
}

#[test]
fn springheart_realdb_naturalize_on_opponents_host_skips_payment() {
    let mut landfall = PendingLandfall::new(P1);
    landfall.naturalize(Some(landfall.bears.object_id));
    landfall.assert_same_host(P1);
    landfall.resolve(None);
}

#[test]
fn springheart_realdb_naturalize_after_host_blink_skips_payment() {
    let mut landfall = PendingLandfall::new(P0);
    let events = resolve_response(
        &mut landfall.runner,
        landfall.nantuko,
        landfall.flicker,
        landfall.bears.object_id,
        &[ManaType::Colorless, ManaType::White],
    );
    let previous = departure(&events, landfall.bears, Zone::Exile);
    assert!(previous
        .attachments
        .iter()
        .any(|aura| aura.identity == Some(landfall.nantuko)));
    let host = &landfall.runner.state().objects[&landfall.bears.object_id];
    assert_eq!((host.zone, host.controller), (Zone::Battlefield, P0));
    assert_ne!(current_ref(&landfall.runner, host.id), landfall.bears);
    let nantuko = &landfall.runner.state().objects[&landfall.nantuko.object_id];
    assert_eq!(current_ref(&landfall.runner, nantuko.id), landfall.nantuko);
    assert_eq!(
        (nantuko.zone, nantuko.attached_to),
        (Zone::Battlefield, None)
    );
    // CR 702.103f: losing the host ends Bestow before the subsequent departure.
    assert!(nantuko.card_types.core_types.contains(&CoreType::Creature));
    assert!(!nantuko
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Aura"));
    landfall.naturalize(None);
    landfall.resolve(None);
}

#[test]
fn springheart_realdb_source_blink_keeps_payment_and_donor() {
    let mut landfall = PendingLandfall::new(P0);
    let events = resolve_response(
        &mut landfall.runner,
        landfall.nantuko,
        landfall.flicker,
        landfall.nantuko.object_id,
        &[ManaType::Colorless, ManaType::White],
    );
    let previous = departure(&events, landfall.nantuko, Zone::Exile);
    assert_eq!(previous.attached_to, Some(landfall.bears.object_id.into()));
    let returned = current_ref(&landfall.runner, landfall.nantuko.object_id);
    assert_ne!(returned, landfall.nantuko);
    landfall.assert_same_host(P0);
    let new_nantuko = &landfall.runner.state().objects[&returned.object_id];
    assert_eq!(
        (new_nantuko.zone, new_nantuko.attached_to),
        (Zone::Battlefield, None)
    );
    assert!(new_nantuko
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    let runner = landfall.resolve(Some(true));
    let new_nantuko = &runner.state().objects[&returned.object_id];
    assert_eq!(current_ref(&runner, returned.object_id), returned);
    assert_eq!(
        (new_nantuko.zone, new_nantuko.attached_to),
        (Zone::Battlefield, None)
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MirrorResponse {
    Murder,
    NaturalizeThenMurder,
    Condemn,
}

#[derive(Clone, Copy)]
enum MirrorAnswer {
    Copy,
    Decline,
    RestoreLegacy,
    RestoreUnavailable,
}

#[test]
fn mirror_mockery_copies_both_faces_after_delver_dies() {
    mirror_mockery_copies_delver(false, MirrorResponse::Murder, MirrorAnswer::Copy);
}

#[test]
fn mirror_mockery_copies_transformed_delver_after_murder() {
    mirror_mockery_copies_delver(true, MirrorResponse::Murder, MirrorAnswer::Copy);
}

#[test]
fn mirror_mockery_declined_copy_exiles_nothing() {
    mirror_mockery_copies_delver(false, MirrorResponse::Murder, MirrorAnswer::Decline);
}

#[test]
fn mirror_mockery_copies_after_aura_leaves_before_delver() {
    mirror_mockery_copies_delver(
        true,
        MirrorResponse::NaturalizeThenMurder,
        MirrorAnswer::Copy,
    );
}

#[test]
fn mirror_mockery_copies_transformed_delver_after_condemn() {
    mirror_mockery_copies_delver(true, MirrorResponse::Condemn, MirrorAnswer::Copy);
}

#[test]
fn mirror_mockery_legacy_save_resumes_with_both_front_up_faces() {
    mirror_mockery_copies_delver(false, MirrorResponse::Murder, MirrorAnswer::RestoreLegacy);
}

#[test]
fn mirror_mockery_unavailable_observation_cannot_copy_the_graveyard_card() {
    mirror_mockery_copies_delver(
        false,
        MirrorResponse::Murder,
        MirrorAnswer::RestoreUnavailable,
    );
}

fn add_mirror_mockery(
    scenario: &mut GameScenario,
    db: &engine::database::CardDatabase,
) -> ObjectId {
    const NAME: &str = "Mirror Mockery";
    if db.get_face_by_name(NAME).is_some() {
        return scenario.add_real_card(P0, NAME, Zone::Hand, db);
    }

    assert!(
        std::env::var_os("FORGE_TEST_FULL_DB").is_none(),
        "the full export must include Mirror Mockery"
    );
    // The committed test fixture omits Mirror Mockery. Use its printed Oracle text.
    const ORACLE: &str = "Enchant creature\nWhenever enchanted creature attacks, you may create a token that's a copy of that creature. Exile that token at end of combat.";
    scenario
        .add_enchantment_to_hand_from_oracle(P0, NAME, ORACLE)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .from_oracle_text_with_keywords(&["Enchant"], ORACLE)
        .id()
}

fn cast_mirror_mockery(
    runner: &mut GameRunner,
    mirror: ObjectId,
    host: ObjectId,
) -> ObjectIncarnationRef {
    fund(runner, P0, &[ManaType::Colorless, ManaType::Blue]);
    runner.cast(mirror).target_object(host).commit();
    pass_from(runner, P0);
    let events = pass_from(runner, P1);
    let aura = &runner.state().objects[&mirror];
    assert_eq!(
        (aura.zone, aura.attached_to),
        (Zone::Battlefield, Some(host.into())),
        "Mirror Mockery's cast and attachment: {events:?}"
    );
    current_ref(runner, mirror)
}

fn transform_delver_at_next_upkeep(runner: &mut GameRunner, delver: ObjectIncarnationRef) {
    runner.advance_to_combat();
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    runner
        .declare_attackers(&[])
        .expect("no attackers this turn");
    runner.advance_to_upkeep();
    assert_eq!(
        (runner.state().phase, runner.state().active_player),
        (Phase::Upkeep, P1)
    );
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(
        (runner.state().phase, runner.state().active_player),
        (Phase::PreCombatMain, P1)
    );
    // P1 has no creatures, so the turn driver skips the empty combat.
    runner.advance_to_upkeep();
    assert_eq!(
        (runner.state().phase, runner.state().active_player),
        (Phase::Upkeep, P0)
    );
    pass_into_trigger(runner, delver);
    expect_optional_offer(runner, delver);
    let reveal = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("reveal Opt");
    // CR 701.27a: Delver turns over on its upkeep without changing incarnation.
    assert!(reveal.events.iter().any(|event| matches!(
        event, GameEvent::Transformed { object_id } if *object_id == delver.object_id
    )));
    assert_eq!(current_ref(runner, delver.object_id), delver);
    let object = &runner.state().objects[&delver.object_id];
    assert_eq!(object.name, "Insectile Aberration");
    assert!(object.transformed);
    assert_eq!(object.back_face.as_ref().unwrap().name, "Delver of Secrets");
}

fn mirror_mockery_copies_delver(transform: bool, response: MirrorResponse, answer: MirrorAnswer) {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let delver = scenario.add_real_card(P0, "Delver of Secrets", Zone::Battlefield, db);
    let (spell, destination, mana): (_, _, &[_]) = match response {
        MirrorResponse::Murder | MirrorResponse::NaturalizeThenMurder => (
            scenario.add_real_card(P1, "Murder", Zone::Hand, db),
            Zone::Graveyard,
            &[ManaType::Colorless, ManaType::Black, ManaType::Black],
        ),
        MirrorResponse::Condemn => (
            scenario.add_real_card(P1, "Condemn", Zone::Hand, db),
            Zone::Library,
            &[ManaType::White],
        ),
    };
    let naturalize = (response == MirrorResponse::NaturalizeThenMurder)
        .then(|| scenario.add_real_card(P1, "Naturalize", Zone::Hand, db));
    let mirror = add_mirror_mockery(&mut scenario, db);
    if transform {
        scenario.add_real_card(P0, "Opt", Zone::Library, db);
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let mirror = cast_mirror_mockery(&mut runner, mirror, delver);
    let delver = current_ref(&runner, delver);
    if transform {
        transform_delver_at_next_upkeep(&mut runner, delver);
        assert_eq!(
            runner.state().objects[&mirror.object_id].attached_to,
            Some(delver.object_id.into())
        );
    }
    let (face_up, other_face) = if transform {
        ("Insectile Aberration", "Delver of Secrets")
    } else {
        ("Delver of Secrets", "Insectile Aberration")
    };

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(delver.object_id, AttackTarget::Player(P1))])
        .expect("the enchanted permanent attacks");
    if let Some(naturalize) = naturalize {
        let events = resolve_response(
            &mut runner,
            mirror,
            naturalize,
            mirror.object_id,
            &[ManaType::Colorless, ManaType::Green],
        );
        let departed_aura = departure(&events, mirror, Zone::Graveyard);
        assert_eq!(departed_aura.attached_to, Some(delver.object_id.into()));
        assert_eq!(runner.state().objects[&delver.object_id].name, face_up);
    }
    let life_before = runner.life(P0);
    let events = resolve_response(&mut runner, mirror, spell, delver.object_id, mana);
    let previous = departure(&events, delver, destination);
    assert_eq!(previous.lki.name, face_up);
    assert_eq!(
        previous
            .attachments
            .iter()
            .any(|aura| aura.identity == Some(mirror)),
        naturalize.is_none()
    );
    assert_eq!(
        runner.state().objects[&mirror.object_id].zone,
        Zone::Graveyard
    );
    let departed_card = &runner.state().objects[&delver.object_id];
    assert_eq!(
        (departed_card.zone, departed_card.name.as_str()),
        (destination, "Delver of Secrets")
    );
    assert_eq!(
        departed_card.back_face.as_ref().unwrap().name,
        "Insectile Aberration"
    );
    if response == MirrorResponse::Condemn {
        assert_eq!(
            runner.state().library_of(P0).last(),
            Some(&delver.object_id)
        );
        assert_eq!(runner.life(P0), life_before + 2);
    }
    if transform {
        verify_copy_observation(&runner, &events, delver, destination);
    }
    if matches!(
        answer,
        MirrorAnswer::RestoreLegacy | MirrorAnswer::RestoreUnavailable
    ) {
        runner = restore_delver_save(runner, delver, answer, db);
    }
    let accept = !matches!(answer, MirrorAnswer::Decline);
    answer_mirror_copy(&mut runner, mirror, accept);
    if !accept || matches!(answer, MirrorAnswer::RestoreUnavailable) {
        assert_eq!(battlefield_tokens(&runner).count(), 0);
        let mut events = reach_end_combat(&mut runner);
        // CR 603.7c + CR 609.3: the delayed instruction may trigger with no
        // "that token" to exile. Resolve only that instruction if present.
        if !runner.state().stack.is_empty() {
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().stack[0].source_id, mirror.object_id);
            events.extend(pass_from(&mut runner, P0));
            events.extend(pass_from(&mut runner, P1));
        }
        assert!(runner.state().stack.is_empty());
        assert_eq!(battlefield_tokens(&runner).count(), 0);
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                to: Zone::Exile,
                ..
            }
        )));
        return;
    }
    let token = only_battlefield_token(&runner);
    // CR 608.2h + CR 707.8a: use both faces and the last battlefield orientation.
    assert_eq!(
        (token.owner, token.controller, token.name.as_str()),
        (P0, P0, face_up),
        "copy uses the departed permanent's battlefield face"
    );
    assert_eq!(token.transformed, transform);
    assert_eq!(
        token.back_face.as_ref().expect("double-faced token").name,
        other_face
    );
    if transform {
        assert!(token.keywords.contains(&engine::types::Keyword::Flying));
    }
    assert!(!runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .any(|attacker| attacker.object_id == token.id));
    let token = token.id;
    assert_exile_at_end_combat(&mut runner, mirror, token);
}

fn answer_mirror_copy(runner: &mut GameRunner, mirror: ObjectIncarnationRef, accept: bool) {
    pass_into_trigger(runner, mirror);
    expect_optional_offer(runner, mirror);
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answer Mirror Mockery's copy offer");
    assert_priority(runner, P0);
    assert!(runner.state().stack.is_empty());
}

fn battlefield_tokens(
    runner: &GameRunner,
) -> impl Iterator<Item = &engine::game::game_object::GameObject> {
    runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.zone == Zone::Battlefield)
}

fn only_battlefield_token(runner: &GameRunner) -> &engine::game::game_object::GameObject {
    let mut tokens = battlefield_tokens(runner);
    let token = tokens.next().expect("Mirror Mockery creates a token");
    assert!(tokens.next().is_none());
    token
}

fn reach_end_combat(runner: &mut GameRunner) -> Vec<GameEvent> {
    // CR 511: finish this combat through the existing priority window. A
    // phase setup driver can reopen attacker declaration after Delver dies.
    let mut events = Vec::new();
    for _ in 0..8 {
        if runner.state().phase == Phase::EndCombat {
            break;
        }
        assert!(runner.state().stack.is_empty());
        let event_batch = match runner.state().waiting_for {
            WaitingFor::Priority { player: P0 } => pass_from(runner, P0),
            WaitingFor::Priority { player: P1 } => pass_from(runner, P1),
            WaitingFor::DeclareBlockers { player: P1, .. } => {
                runner
                    .declare_blockers(&[])
                    .expect("P1 declares no blockers")
                    .events
            }
            ref waiting => panic!("unexpected wait while finishing combat: {waiting:?}"),
        };
        events.extend(event_batch);
    }
    assert_eq!(runner.state().phase, Phase::EndCombat);
    events
}

fn assert_exile_at_end_combat(
    runner: &mut GameRunner,
    mirror: ObjectIncarnationRef,
    token: ObjectId,
) {
    let mut events = reach_end_combat(runner);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "end of combat triggers Mirror Mockery's exile"
    );
    assert_eq!(runner.state().stack[0].source_id, mirror.object_id);
    events.extend(pass_from(runner, P0));
    events.extend(pass_from(runner, P1));
    assert!(runner.state().stack.is_empty());
    assert!(
        events.iter().any(|event| matches!(event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Exile, .. }
                if *object_id == token
        )),
        "Mirror Mockery exiles the copied Delver at end of combat"
    );
}

fn verify_copy_observation(
    runner: &GameRunner,
    events: &[GameEvent],
    donor: ObjectIncarnationRef,
    destination: Zone,
) {
    use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
    use engine::types::resolved_commands::ResolvedRulesCommand;
    let record_in = |event: &GameEvent| {
        matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to, .. }
                if *object_id == donor.object_id && *to == destination
        )
    };
    let Some(GameEvent::ZoneChanged { record, .. }) = events.iter().find(|event| record_in(event))
    else {
        panic!("recorded battlefield departure");
    };
    let wire = serde_json::to_value(record).unwrap();
    let observation = &wire["departure_copy"]["source"];
    assert_eq!(observation["values"]["name"], "Insectile Aberration");
    assert_eq!(observation["double_faces"]["up"], "TransformedBack");
    assert_eq!(
        observation["double_faces"]["hidden"]["name"],
        "Delver of Secrets"
    );

    let command = runner
        .state()
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::ZoneChange(command)) if command.object == donor => {
                Some(command)
            }
            _ => None,
        });
    if destination == Zone::Graveyard {
        let command = command.expect("Murder records the resolved outward move");
        assert_eq!(
            command.zone_change_record.departure_copy,
            record.departure_copy
        );
        let encoded = serde_json::to_value(command).unwrap();
        assert_eq!(
            encoded["zone_change_record"]["departure_copy"],
            wire["departure_copy"]
        );
        let restored: engine::types::resolved_commands::ResolvedZoneChangeCommand =
            serde_json::from_value(encoded).expect("round-trip the actual journal command");
        assert_eq!(&restored, command.as_ref());
    } else {
        assert!(
            command.is_none(),
            "indexed library move bypasses the generic command"
        );
    }

    let projected_events = filter_events_for_viewer(events, runner.state(), P1);
    let Some(GameEvent::ZoneChanged { record, .. }) =
        projected_events.iter().find(|event| record_in(event))
    else {
        panic!("viewer still receives the departure");
    };
    assert!(
        record.departure_copy.is_none(),
        "public event omits engine copy data"
    );
    let projected_state = filter_state_for_viewer(runner.state(), P1);
    let retained = projected_state
        .zone_changes_this_turn
        .iter()
        .find(|record| {
            record.object_id == donor.object_id && record.from_zone == Some(Zone::Battlefield)
        })
        .expect("viewer still receives the turn record");
    assert!(
        retained.departure_copy.is_none(),
        "viewer state omits engine copy data"
    );
}

fn restore_delver_save(
    mut runner: GameRunner,
    donor: ObjectIncarnationRef,
    answer: MirrorAnswer,
    db: &engine::database::CardDatabase,
) -> GameRunner {
    use serde_json::Value;
    fn rewrite_copy_observation(value: &mut Value, replacement: Option<&Value>) {
        match value {
            Value::Object(object) => {
                if let Some(field) = object.get_mut("departure_copy") {
                    if let Some(replacement) = replacement {
                        *field = replacement.clone();
                    } else {
                        object.remove("departure_copy");
                    }
                }
                for child in object.values_mut() {
                    rewrite_copy_observation(child, replacement);
                }
            }
            Value::Array(values) => {
                for child in values {
                    rewrite_copy_observation(child, replacement);
                }
            }
            _ => {}
        }
    }
    let index = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .position(|record| {
            record.object_id == donor.object_id && record.from_zone == Some(Zone::Battlefield)
        })
        .expect("Delver's original move is still recorded");
    runner.state_mut().capture_rng_word_pos();
    let mut wire = serde_json::to_value(runner.state()).unwrap();
    assert_eq!(
        wire["zone_changes_this_turn"][index]["departure_copy"]["source"]["values"]["name"],
        "Delver of Secrets"
    );
    let unavailable = serde_json::json!({});
    let replacement = matches!(answer, MirrorAnswer::RestoreUnavailable).then_some(&unavailable);
    rewrite_copy_observation(&mut wire, replacement);
    let mut restored: engine::types::game_state::GameState =
        serde_json::from_value(wire).expect("load the pending game");
    assert_eq!(
        restored.zone_changes_this_turn[index]
            .departure_copy
            .is_some(),
        replacement.is_some()
    );
    restored.rehydrate_rng();
    engine::game::rehydrate_game_from_card_db(&mut restored, db);
    GameRunner::from_state(restored)
}

#[test]
fn mirror_mockery_copies_merged_donor_after_murder() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let octopus = scenario.add_real_card(P0, "Sea-Dasher Octopus", Zone::Hand, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    let mirror = add_mirror_mockery(&mut scenario, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // CR 702.140a + CR 730.2a: cast for mutate and put Octopus on top.
    fund(&mut runner, P0, &[ManaType::Colorless, ManaType::Blue]);
    let mutate = runner
        .cast(octopus)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(bears)
        .resolve();
    assert!(matches!(
        mutate.final_waiting_for(),
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: engine::game::merge::MergeSide::Top,
        })
        .expect("mutate Sea-Dasher Octopus over Grizzly Bears");
    let host = current_ref(&runner, bears);
    let permanent = &runner.state().objects[&bears];
    assert_eq!(permanent.name, "Sea-Dasher Octopus");
    assert_eq!(permanent.merged_components, [octopus, bears]);

    let mirror = cast_mirror_mockery(&mut runner, mirror, bears);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("the enchanted merged permanent attacks");
    let events = resolve_response(
        &mut runner,
        mirror,
        murder,
        bears,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    let observed = departure(&events, host, Zone::Graveyard);
    assert!(observed
        .attachments
        .iter()
        .any(|aura| aura.identity == Some(mirror)));
    for card in [bears, octopus, mirror.object_id] {
        assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
    }

    // CR 608.2h + CR 707.2 + CR 730.2a: use the merged permanent's
    // copiable values before it split into separate graveyard cards.
    answer_mirror_copy(&mut runner, mirror, true);
    let token = only_battlefield_token(&runner);
    assert_eq!(
        token.name, "Sea-Dasher Octopus",
        "copy uses the merged permanent's battlefield values"
    );
    assert!(token.keywords.contains(&engine::types::Keyword::Flash));
    assert!(token.trigger_definitions.iter_all().any(|entry| {
        let trigger = entry.definition();
        trigger.mode == engine::types::TriggerMode::DamageDone
            && trigger
                .execute
                .as_ref()
                .is_some_and(|ability| matches!(ability.effect.as_ref(), Effect::Draw { .. }))
    }));
    assert!(token.merged_components.is_empty());
    let token = token.id;
    assert_exile_at_end_combat(&mut runner, mirror, token);
}

#[test]
fn mirror_mockery_copies_simultaneous_donor_before_any_departure() {
    for aura_first in [false, true] {
        let db = shared_card_db().expect("integration card database");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let serra = scenario.add_real_card(P0, "Serra Angel", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Vedalken Orrery", Zone::Battlefield, db);
        let alteration = scenario.add_real_card(P0, "Metamorphic Alteration", Zone::Hand, db);
        let planar = scenario.add_real_card(P1, "Planar Cleansing", Zone::Hand, db);
        let mirror = add_mirror_mockery(&mut scenario, db);
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        fund(
            &mut runner,
            P0,
            &[ManaType::Colorless, ManaType::Colorless, ManaType::Blue],
        );
        runner
            .cast(alteration)
            .target_object(bear)
            .copy_target(serra)
            .resolve();
        assert_eq!(runner.state().objects[&bear].name, "Serra Angel");
        let mirror = cast_mirror_mockery(&mut runner, mirror, bear);
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(bear, AttackTarget::Player(P1))])
            .unwrap();
        let pending = assert_pending_trigger(&runner, mirror);
        if aura_first {
            // Exercise the alternate delivery order from the same legal battlefield.
            // The four objects, their attachments and the stack stay unchanged.
            let order = &mut runner.state_mut().battlefield;
            let old = order.iter().position(|id| *id == alteration).unwrap();
            let new = order.iter().position(|id| *id == bear).unwrap();
            order.remove(old);
            order.insert(new, alteration);
        }
        pass_from(&mut runner, P0);
        assert_priority(&runner, P1);
        assert_eq!(assert_pending_trigger(&runner, mirror), pending);
        fund(
            &mut runner,
            P1,
            &[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::White,
                ManaType::White,
                ManaType::White,
            ],
        );
        runner.cast(planar).commit();
        assert_eq!(runner.state().stack.len(), 2);
        assert_eq!(runner.state().stack[1].source_id, planar);
        pass_from(&mut runner, P1);
        let events = pass_from(&mut runner, P0);
        assert_eq!(assert_pending_trigger(&runner, mirror), pending);
        let departures: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Graveyard,
                    record,
                } => Some((*object_id, record)),
                _ => None,
            })
            .collect();
        let bear_index = departures.iter().position(|(id, _)| *id == bear).unwrap();
        let alteration_index = departures
            .iter()
            .position(|(id, _)| *id == alteration)
            .unwrap();
        assert_eq!(alteration_index < bear_index, aura_first);
        let record = departures[bear_index].1;
        for member in [alteration, serra, mirror.object_id] {
            assert!(record.co_departed.contains(&member));
        }
        // CR 608.2h + CR 707.2: even if Alteration's cleanup ran first, the
        // host's copiable characteristics are from before the shared event.
        answer_mirror_copy(&mut runner, mirror, true);
        let token = only_battlefield_token(&runner);
        assert_eq!(
            (token.name.as_str(), token.power, token.toughness),
            ("Serra Angel", Some(4), Some(4))
        );
        assert!(token.keywords.contains(&engine::types::Keyword::Flying));
        assert!(token.keywords.contains(&engine::types::Keyword::Vigilance));
        let token = token.id;
        assert_exile_at_end_combat(&mut runner, mirror, token);
    }
}
