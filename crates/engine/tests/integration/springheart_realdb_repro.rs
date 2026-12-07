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

#[test]
fn mirror_mockery_copies_both_faces_after_delver_dies() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let delver = scenario.add_real_card(P0, "Delver of Secrets", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    // Mirror Mockery is absent from the committed fixture. Use its printed Oracle text.
    const MIRROR_MOCKERY: &str = "Enchant creature\nWhenever enchanted creature attacks, you may create a token that's a copy of that creature. Exile that token at end of combat.";
    let mirror = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Mirror Mockery", MIRROR_MOCKERY)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .from_oracle_text_with_keywords(&["Enchant"], MIRROR_MOCKERY)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    fund(&mut runner, P0, &[ManaType::Colorless, ManaType::Blue]);
    runner.cast(mirror).target_object(delver).commit();
    pass_from(&mut runner, P0);
    let cast_events = pass_from(&mut runner, P1);
    let aura = &runner.state().objects[&mirror];
    assert_eq!(
        (aura.zone, aura.attached_to),
        (Zone::Battlefield, Some(delver.into())),
        "Mirror Mockery's cast and attachment: {cast_events:?}"
    );
    let mirror = current_ref(&runner, mirror);
    let delver = current_ref(&runner, delver);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(delver.object_id, AttackTarget::Player(P1))])
        .expect("Delver attacks");
    let events = resolve_response(
        &mut runner,
        mirror,
        murder,
        delver.object_id,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    let previous = departure(&events, delver, Zone::Graveyard);
    assert!(previous
        .attachments
        .iter()
        .any(|aura| aura.identity == Some(mirror)));
    assert_eq!(
        runner.state().objects[&mirror.object_id].zone,
        Zone::Graveyard
    );
    let delver = &runner.state().objects[&delver.object_id];
    assert_eq!(
        (delver.zone, delver.name.as_str()),
        (Zone::Graveyard, "Delver of Secrets")
    );
    assert_eq!(
        delver.back_face.as_ref().unwrap().name,
        "Insectile Aberration"
    );
    pass_into_trigger(&mut runner, mirror);
    expect_optional_offer(&runner, mirror);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Mirror Mockery's copy");
    assert_priority(&runner, P0);
    assert!(runner.state().stack.is_empty());
    let mut tokens = runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.zone == Zone::Battlefield);
    let token = tokens.next().expect("Mirror Mockery creates a token");
    assert!(tokens.next().is_none());
    // CR 707.8a: the copy keeps the front face up and both faces available.
    assert_eq!(
        (token.owner, token.controller, token.name.as_str()),
        (P0, P0, "Delver of Secrets")
    );
    assert_eq!(
        token.back_face.as_ref().expect("double-faced token").name,
        "Insectile Aberration"
    );
    let token = token.id;

    // CR 511: finish this combat through the existing priority window. A
    // phase setup driver can reopen attacker declaration after Delver dies.
    let mut events = Vec::new();
    for _ in 0..8 {
        if runner.state().phase == Phase::EndCombat {
            break;
        }
        assert!(runner.state().stack.is_empty());
        let event_batch = match runner.state().waiting_for {
            WaitingFor::Priority { player: P0 } => pass_from(&mut runner, P0),
            WaitingFor::Priority { player: P1 } => pass_from(&mut runner, P1),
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
    assert_eq!(
        runner.state().stack.len(),
        1,
        "end of combat triggers Mirror Mockery's exile"
    );
    assert_eq!(runner.state().stack[0].source_id, mirror.object_id);
    events.extend(pass_from(&mut runner, P0));
    events.extend(pass_from(&mut runner, P1));
    assert!(runner.state().stack.is_empty());
    assert!(
        events.iter().any(|event| matches!(event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Exile, .. }
                if *object_id == token
        )),
        "Mirror Mockery exiles the copied Delver at end of combat"
    );
}
