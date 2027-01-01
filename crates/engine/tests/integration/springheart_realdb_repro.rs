//! PRODUCTION-PATH repro for Springheart Nantuko: loads the real card-data.json
//! ability structure via `add_real_card` + `rehydrate_game_from_card_db`, rather
//! than re-parsing the Oracle text. This exercises the exact typed structure the
//! deployed app uses (serialization → deserialization round-trip).

use super::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCondition, ContinuousModification, Effect, EffectOutcomeSignal, ResolvedAbility,
    TargetFilter, TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, ReplacementChoiceKind, ShardChoice, StackEntryKind,
    TriggerSourceContext, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::{CopiedFaceUp, ProposedEvent};
use engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION;
use engine::types::resolved_commands::{
    ResolvedContinuousEffectEdit, ResolvedRulesCommand, ResolvedRulesJournal,
};
use engine::types::zones::Zone;
use serde_json::Value;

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
                copy.counters(Reader::Outside)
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

fn bestow_nantuko(
    runner: &mut GameRunner,
    nantuko: ObjectId,
    bears: ObjectId,
) -> ObjectIncarnationRef {
    // CR 702.103a + CR 702.103b: announce the printed bestow cost and target.
    fund(runner, P0, &[ManaType::Colorless, ManaType::Green]);
    runner
        .cast(nantuko)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Bestow)
        .target_object(bears)
        .commit();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, nantuko);
    pass_from(runner, P0);
    pass_from(runner, P1);
    assert_priority(runner, P0);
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
    current_ref(runner, nantuko)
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

        let nantuko = bestow_nantuko(&mut runner, nantuko, bears);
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
fn springheart_realdb_restores_gated_landfall_after_both_departures() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let delver = scenario.add_real_card(P0, "Delver of Secrets", Zone::Battlefield, db);
    let nantuko = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let naturalize = scenario.add_real_card(P1, "Naturalize", Zone::Hand, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    scenario.add_real_card(P0, "Opt", Zone::Library, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let nantuko = bestow_nantuko(&mut runner, nantuko, delver);
    let delver = current_ref(&runner, delver);
    transform_delver_at_next_upkeep(&mut runner, delver);
    runner.advance_to_phase(Phase::PreCombatMain);
    fund(&mut runner, P0, &[ManaType::Colorless, ManaType::Green]);
    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .unwrap();
    let trigger = assert_pending_trigger(&runner, nantuko);
    let naturalize = resolve_response(
        &mut runner,
        nantuko,
        naturalize,
        nantuko.object_id,
        &[ManaType::Colorless, ManaType::Green],
    );
    assert_eq!(
        departure(&naturalize, nantuko, Zone::Graveyard).attached_to,
        Some(delver.object_id.into())
    );
    let murder = resolve_response(
        &mut runner,
        nantuko,
        murder,
        delver.object_id,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    assert!(departure(&murder, delver, Zone::Graveyard).transformed_permanent);
    assert_eq!(assert_pending_trigger(&runner, nantuko), trigger);
    let mut save = capture_save(&mut runner);
    assert_eq!(
        save["state"]["resolution_state_version"],
        RESOLUTION_STATE_WIRE_VERSION
    );
    set_departure_observation(&mut save["state"], delver, None);
    let mut runner = checked_restore(save).expect("restore gated landfall");
    assert_eq!(assert_pending_trigger(&runner, nantuko), trigger);
    let donor = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .find(|row| {
            row.trigger_source_context()
                .is_some_and(|context| context.identity.reference == delver)
        })
        .expect("exact transformed donor departure");
    assert!(donor.departure_copy.is_none());
    assert!(
        donor
            .trigger_source_context()
            .unwrap()
            .transformed_permanent
    );
    let pay = runner.state().stack[0].ability().unwrap();
    assert!(matches!(pay.effect, Effect::PayCost { .. }));
    assert_eq!(
        pay.condition,
        Some(AbilityCondition::SourceAttachedToCreature)
    );
    let copy = pay.sub_ability.as_ref().expect("paid copy instruction");
    assert!(matches!(
        copy.effect,
        Effect::CopyTokenOf {
            target: TargetFilter::AttachedTo,
            ..
        }
    ));
    assert!(matches!(
        copy.condition,
        Some(AbilityCondition::EffectOutcome {
            signal: EffectOutcomeSignal::OptionalEffectPerformed,
            ..
        })
    ));
    assert_eq!(
        copy.trigger_source.as_ref().unwrap().identity.reference,
        nantuko
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);
    pass_into_trigger(&mut runner, nantuko);
    assert_priority(&runner, P0);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);
    assert_eq!(only_battlefield_token(&runner).name, "Insect Token");
    assert_eq!(insect_tokens(&runner), 1);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MirrorResponse {
    Murder,
    UnrelatedMurder,
    NaturalizeThenMurder,
    Condemn,
}

#[derive(Clone, Copy)]
enum MirrorAnswer {
    Copy,
    Decline,
    RestoreLegacy,
    RestoreLegacyOptional,
    RefuseMissingObservation { legacy: bool, parked: bool },
    RestoreCaptured,
    RestoreUnavailable,
    RestoreReplacement,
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
fn mirror_mockery_v0140_shaped_front_delver_condemn_requires_observation() {
    mirror_mockery_checked_front_departure("Delver of Secrets", "Condemn", Zone::Library, false);
}

#[test]
fn mirror_mockery_v0140_shaped_parked_delver_condemn_requires_observation() {
    mirror_mockery_checked_front_departure("Delver of Secrets", "Condemn", Zone::Library, true);
}

#[test]
fn mirror_mockery_v0140_shaped_bears_condemn_resumes_copy() {
    mirror_mockery_checked_front_departure("Grizzly Bears", "Condemn", Zone::Library, false);
}

#[test]
fn mirror_mockery_v0140_shaped_front_delver_unsummon_requires_observation() {
    mirror_mockery_checked_front_departure("Delver of Secrets", "Unsummon", Zone::Hand, false);
}

#[test]
fn mirror_mockery_legacy_save_resumes_with_both_front_up_faces() {
    mirror_mockery_copies_delver(false, MirrorResponse::Murder, MirrorAnswer::RestoreLegacy);
}

#[test]
fn mirror_mockery_released_back_up_save_requires_observation() {
    mirror_mockery_copies_delver(
        true,
        MirrorResponse::Murder,
        MirrorAnswer::RefuseMissingObservation {
            legacy: true,
            parked: false,
        },
    );
}

#[test]
fn mirror_mockery_released_optional_owner_requires_observation() {
    mirror_mockery_copies_delver(
        true,
        MirrorResponse::Murder,
        MirrorAnswer::RefuseMissingObservation {
            legacy: true,
            parked: true,
        },
    );
}

#[test]
fn mirror_mockery_current_wire_requires_missing_observation() {
    mirror_mockery_copies_delver(
        true,
        MirrorResponse::Murder,
        MirrorAnswer::RefuseMissingObservation {
            legacy: false,
            parked: false,
        },
    );
}

#[test]
fn mirror_mockery_released_save_resumes_parked_front_up_copy() {
    mirror_mockery_copies_delver(
        false,
        MirrorResponse::Murder,
        MirrorAnswer::RestoreLegacyOptional,
    );
}

#[test]
fn mirror_mockery_released_save_ignores_unrelated_departure() {
    mirror_mockery_copies_delver(
        true,
        MirrorResponse::UnrelatedMurder,
        MirrorAnswer::RestoreLegacy,
    );
}

#[test]
fn mirror_mockery_restores_captured_back_up_copy() {
    mirror_mockery_copies_delver(true, MirrorResponse::Murder, MirrorAnswer::RestoreCaptured);
}

#[test]
fn mirror_mockery_restores_copy_already_parked_at_replacement() {
    mirror_mockery_copies_delver(
        true,
        MirrorResponse::Murder,
        MirrorAnswer::RestoreReplacement,
    );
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
    let prove_plain_front = !transform
        && matches!(
            answer,
            MirrorAnswer::RestoreLegacy | MirrorAnswer::RestoreLegacyOptional
        );
    let delver_zone = if prove_plain_front {
        Zone::Hand
    } else {
        Zone::Battlefield
    };
    let delver = scenario.add_real_card(P0, "Delver of Secrets", delver_zone, db);
    let fervor = prove_plain_front.then(|| scenario.add_real_card(P0, "Fervor", Zone::Hand, db));
    let host = if response == MirrorResponse::UnrelatedMurder {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db)
    } else {
        delver
    };
    let (spell, destination, mana): (_, _, &[_]) = match response {
        MirrorResponse::Murder
        | MirrorResponse::NaturalizeThenMurder
        | MirrorResponse::UnrelatedMurder => (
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
    if matches!(answer, MirrorAnswer::RestoreReplacement) {
        const NAME: &str = "Jinnie Fay, Jetmir's Second";
        if db.get_face_by_name(NAME).is_some() {
            scenario.add_real_card(P0, NAME, Zone::Battlefield, db);
        } else {
            assert!(std::env::var_os("FORGE_TEST_FULL_DB").is_none());
            scenario.add_creature_from_oracle(
                P0, NAME, 3, 4,
                "If you would create one or more tokens, you may instead create that many 2/2 green Cat creature tokens with haste or that many 3/1 green Dog creature tokens with vigilance.",
            );
        }
    }
    if transform {
        scenario.add_real_card(P0, "Opt", Zone::Library, db);
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    if let Some(fervor) = fervor {
        cast_fervor_and_delver(&mut runner, fervor, delver);
    }
    let mirror = cast_mirror_mockery(&mut runner, mirror, host);
    let host = current_ref(&runner, host);
    let delver = current_ref(&runner, delver);
    if transform {
        transform_delver_at_next_upkeep(&mut runner, delver);
        assert_eq!(
            runner.state().objects[&mirror.object_id].attached_to,
            Some(host.object_id.into())
        );
    }
    let face_up = if transform {
        "Insectile Aberration"
    } else {
        "Delver of Secrets"
    };

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(host.object_id, AttackTarget::Player(P1))])
        .expect("the enchanted permanent attacks");
    assert_pending_trigger(&runner, mirror);
    assert!(matches!(
        &runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::AttackersDeclared { attacks, .. }), ..
        } if attacks.as_slice() == [(host.object_id, AttackTarget::Player(P1))]
    ));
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
    assert_eq!(previous.transformed_permanent, transform);
    assert_eq!(
        runner.state().lki_copiable_values_by_incarnation[&delver.object_id][&delver.incarnation]
            .name,
        face_up
    );
    assert_eq!(
        previous
            .attachments
            .iter()
            .any(|aura| aura.identity == Some(mirror)),
        naturalize.is_none() && host == delver
    );
    assert_eq!(
        runner.state().objects[&mirror.object_id].zone,
        if host == delver {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        }
    );
    if host != delver {
        assert_eq!(current_ref(&runner, host.object_id), host);
        assert_eq!(
            runner.state().objects[&host.object_id].zone,
            Zone::Battlefield
        );
        assert_eq!(
            runner.state().objects[&mirror.object_id].attached_to,
            Some(host.object_id.into())
        );
    }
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
    if transform && host == delver {
        verify_copy_observation(&runner, &events, delver, destination);
    }
    let parked = matches!(
        answer,
        MirrorAnswer::RestoreLegacyOptional
            | MirrorAnswer::RefuseMissingObservation { parked: true, .. }
    );
    let replacement = matches!(answer, MirrorAnswer::RestoreReplacement);
    let entry = assert_pending_trigger(&runner, mirror);
    if parked || replacement {
        pass_into_trigger(&mut runner, mirror);
        let ability = expect_optional_offer(&runner, mirror);
        assert!(matches!(ability.effect, Effect::CopyTokenOf { .. }));
        if replacement {
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap();
            assert_parked_copy(&runner, entry, mirror, delver);
        }
    }
    if prove_plain_front {
        assert_complete_murder_history(&runner, delver, true);
        assert!(journal_copy_installs(&runner).is_empty());
    }
    let accept = !matches!(answer, MirrorAnswer::Decline);
    if !matches!(answer, MirrorAnswer::Copy | MirrorAnswer::Decline) {
        let mut save = capture_save(&mut runner);
        let wire = &mut save["state"];
        let legacy = matches!(
            answer,
            MirrorAnswer::RestoreLegacy
                | MirrorAnswer::RestoreLegacyOptional
                | MirrorAnswer::RefuseMissingObservation { legacy: true, .. }
        );
        if legacy {
            project_v0140(wire, delver, face_up, transform, parked);
        } else if let MirrorAnswer::RefuseMissingObservation { .. }
        | MirrorAnswer::RestoreUnavailable
        | MirrorAnswer::RestoreReplacement = answer
        {
            assert_eq!(
                wire["resolution_state_version"],
                RESOLUTION_STATE_WIRE_VERSION
            );
            let unavailable = matches!(answer, MirrorAnswer::RestoreUnavailable);
            set_departure_observation(wire, delver, unavailable.then(|| serde_json::json!({})));
        }
        if let MirrorAnswer::RefuseMissingObservation { .. } = answer {
            let raw = legacy.then(|| save["state"].clone());
            assert_missing_donor_refused(save, mirror, parked, transform);
            if let Some(raw) = raw {
                assert_missing_donor_refused(raw, mirror, parked, transform);
            }
            return;
        }
        let raw_front = matches!(answer, MirrorAnswer::RestoreLegacy) && !transform;
        if raw_front {
            let mut raw = checked_restore(save["state"].clone()).expect("restore raw v21 front");
            answer_mirror_copy(&mut raw, mirror, true);
            let token = assert_delver_token(&raw, false);
            assert_exile_at_end_combat(&mut raw, mirror, token);
        }
        runner = checked_restore(save).expect("checked Mirror Mockery restore");
    }
    if replacement {
        assert_parked_copy(&runner, entry, mirror, delver);
        runner
            .act(GameAction::ChooseReplacement { index: 1 })
            .unwrap();
        assert_priority(&runner, P0);
        assert!(runner.state().stack.is_empty());
    } else {
        if !parked {
            pass_into_trigger(&mut runner, mirror);
        }
        decide_mirror_copy(&mut runner, mirror, accept);
    }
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
    assert_mirror_copy_exiled(&mut runner, mirror, (host == delver).then_some(transform));
}

fn assert_mirror_copy_exiled(
    runner: &mut GameRunner,
    mirror: ObjectIncarnationRef,
    delver_back_up: Option<bool>,
) {
    let token_id = if let Some(back_up) = delver_back_up {
        assert_delver_token(runner, back_up)
    } else {
        let token = only_battlefield_token(runner);
        assert_eq!(
            (token.owner, token.controller, token.name.as_str()),
            (P0, P0, "Grizzly Bears")
        );
        assert!(token.back_face.is_none());
        token.id
    };
    assert!(!runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .any(|attacker| attacker.object_id == token_id));
    assert_exile_at_end_combat(runner, mirror, token_id);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GraveyardHistory {
    MirrorweaveCopiesHost,
    SameTurnPolymorphCopiesTwin,
    PriorTurnPolymorph,
    JournalGap,
}

#[test]
fn mirror_mockery_legacy_grave_history_requires_observation_after_mirrorweave() {
    mirror_mockery_legacy_grave_history(GraveyardHistory::MirrorweaveCopiesHost);
}

#[test]
fn mirror_mockery_legacy_grave_history_allows_a_copy_install_on_the_other_creature() {
    mirror_mockery_legacy_grave_history(GraveyardHistory::SameTurnPolymorphCopiesTwin);
}

#[test]
fn mirror_mockery_legacy_grave_history_requires_observation_after_prior_turn_polymorph() {
    mirror_mockery_legacy_grave_history(GraveyardHistory::PriorTurnPolymorph);
}

#[test]
fn mirror_mockery_legacy_grave_history_requires_observation_when_journal_has_a_gap() {
    mirror_mockery_legacy_grave_history(GraveyardHistory::JournalGap);
}

fn cast_fervor_and_delver(runner: &mut GameRunner, fervor: ObjectId, delver: ObjectId) {
    for (card, mana) in [
        (
            fervor,
            &[ManaType::Colorless, ManaType::Colorless, ManaType::Red][..],
        ),
        (delver, &[ManaType::Blue][..]),
    ] {
        assert_eq!(runner.state().objects[&card].zone, Zone::Hand);
        fund(runner, P0, mana);
        runner.cast(card).commit();
        pass_from(runner, P0);
        pass_from(runner, P1);
        assert_eq!(runner.state().objects[&card].zone, Zone::Battlefield);
    }
    assert!(runner.state().objects[&delver]
        .keywords
        .contains(&engine::types::Keyword::Haste));
}

fn advance_to_delver_upkeep(
    runner: &mut GameRunner,
    player: PlayerId,
    delver: ObjectIncarnationRef,
) {
    for _ in 0..32 {
        if (runner.state().phase, runner.state().active_player) == (Phase::Upkeep, player) {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { player } => {
                pass_from(runner, player);
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .declare_attackers(&[])
                    .expect("no attackers this turn");
            }
            ref waiting => panic!("unexpected wait while reaching upkeep: {waiting:?}"),
        }
    }
    assert_eq!(
        (runner.state().phase, runner.state().active_player),
        (Phase::Upkeep, player)
    );
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        let stack = &runner.state().stack;
        assert_eq!(stack.len(), 1);
        assert_eq!(
            (stack[0].controller, stack[0].source_id),
            (player, delver.object_id)
        );
        pass_from(runner, player);
        pass_from(runner, if player == P0 { P1 } else { P0 });
    }
    assert!(matches!(runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: chooser, source_id, .. }
            if chooser == player && source_id == delver.object_id));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("leave Opt unrevealed");
    assert!(runner.state().stack.is_empty());
    assert_eq!(current_ref(runner, delver.object_id), delver);
    assert!(!runner.state().objects[&delver.object_id].transformed);
}

fn journal_copy_installs(runner: &GameRunner) -> Vec<(Option<ObjectIncarnationRef>, u64)> {
    runner
        .state()
        .resolved_rules_journal
        .entries()
        .iter()
        .filter_map(|entry| {
            let Some(ResolvedRulesCommand::ContinuousEffect(edit)) = &entry.command else {
                return None;
            };
            let ResolvedContinuousEffectEdit::Install(command) = edit.as_ref() else {
                return None;
            };
            command
                .effect
                .modifications
                .iter()
                .any(|modification| {
                    matches!(modification, ContinuousModification::CopyValues { .. })
                })
                .then_some((command.effect.affected_recipient, command.effect.id))
        })
        .collect()
}

fn assert_journal_copy_install(runner: &GameRunner, recipient: ObjectIncarnationRef) {
    let effect = runner.state().objects[&recipient.object_id]
        .layer1_copy_effect
        .expect("the real spell applies a copy layer");
    assert!(journal_copy_installs(runner).contains(&(Some(recipient), effect.continuous_effect_id)));
}

fn assert_complete_murder_history(
    runner: &GameRunner,
    donor: ObjectIncarnationRef,
    entered_this_turn: bool,
) -> usize {
    let state = runner.state();
    let (index, record) = state
        .zone_changes_this_turn
        .iter()
        .enumerate()
        .find(|(_, record)| {
            record
                .trigger_source_context()
                .is_some_and(|context| context.identity.reference == donor)
        })
        .expect("the exact battlefield departure");
    let entry = state.zone_changes_this_turn.iter().find(|row| {
        row.object_id == donor.object_id
            && row.to_zone == Zone::Battlefield
            && row.entered_incarnation == Some(donor.incarnation)
    });
    if entered_this_turn {
        let entry = entry.expect("the real cast records the exact battlefield entry");
        assert_eq!(entry.recorded_turn_number, state.turn_number);
        assert_eq!(entry.from_zone, Some(Zone::Stack));
        assert_eq!(entry.cast_from_zone, Some(Zone::Hand));
        assert!(entry.turn_zone_change_index < index);
    } else {
        assert!(
            entry.is_none(),
            "the existing incarnation entered in an earlier turn"
        );
    }
    assert_eq!(
        (record.recorded_turn_number, record.turn_zone_change_index),
        (state.turn_number, index)
    );
    assert_eq!(
        (record.from_zone, record.to_zone),
        (Some(Zone::Battlefield), Zone::Graveyard)
    );
    let journal = &state.resolved_rules_journal;
    assert_eq!(
        journal.entries().len() as u64,
        journal.next_command_ordinal().0
    );
    let command = journal
        .entries()
        .iter()
        .find_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::ZoneChange(command)) if command.object == donor => {
                Some(command)
            }
            _ => None,
        })
        .expect("ordinary Murder resolves the exact outward move command");
    let arrival = &state.objects[&donor.object_id];
    assert_eq!(
        (command.from, command.to),
        (Zone::Battlefield, Zone::Graveyard)
    );
    assert_eq!(
        (
            command.turn_zone_change_index,
            command.zone_change_record.recorded_turn_number
        ),
        (index, state.turn_number)
    );
    assert_eq!(
        (command.resulting_incarnation, command.owner),
        (arrival.incarnation, arrival.owner)
    );
    assert_eq!(
        command.zone_change_record.trigger_source_context(),
        record.trigger_source_context()
    );
    assert_eq!(
        command.zone_change_record.departure_copy,
        record.departure_copy
    );
    assert_eq!(record.arrival.owner, arrival.owner);
    assert_eq!(arrival.incarnation, donor.incarnation + 1);
    assert_eq!(arrival.zone, Zone::Graveyard);
    assert!(state.graveyard_of(arrival.owner).contains(&donor.object_id));
    index
}

fn mirror_mockery_legacy_grave_history(history: GraveyardHistory) {
    use engine::game::printed_cards::intrinsic_copiable_values;

    const DELVER: &str = "Delver of Secrets";
    const INSECTILE: &str = "Insectile Aberration";
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, DELVER, Zone::Hand, db);
    let twin = scenario.add_real_card(P1, DELVER, Zone::Battlefield, db);
    let fervor = scenario.add_real_card(P0, "Fervor", Zone::Hand, db);
    let mirror = add_mirror_mockery(&mut scenario, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    let weave = (history == GraveyardHistory::MirrorweaveCopiesHost)
        .then(|| scenario.add_real_card(P1, "Mirrorweave", Zone::Hand, db));
    let prior_turn = history == GraveyardHistory::PriorTurnPolymorph;
    let same_turn_copy = history == GraveyardHistory::SameTurnPolymorphCopiesTwin;
    let polymorph = (prior_turn || same_turn_copy)
        .then(|| scenario.add_real_card(P0, "True Polymorph", Zone::Hand, db));
    if prior_turn {
        for player in [P0, P1] {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
            scenario.add_real_card(player, "Opt", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    cast_fervor_and_delver(&mut runner, fervor, host);
    let mirror = cast_mirror_mockery(&mut runner, mirror, host);
    let donor = current_ref(&runner, host);
    let printed_front = intrinsic_copiable_values(&runner.state().objects[&host]);
    if let Some(polymorph) = polymorph {
        fund(
            &mut runner,
            P0,
            &[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Blue,
            ],
        );
        let twin_ref = current_ref(&runner, twin);
        let (recipient, template) = if prior_turn {
            (donor, twin)
        } else {
            (twin_ref, host)
        };
        runner
            .cast(polymorph)
            .target_objects(&[recipient.object_id, template])
            .commit();
        pass_from(&mut runner, P0);
        pass_from(&mut runner, P1);
        assert_eq!(runner.state().objects[&polymorph].zone, Zone::Graveyard);
        assert_journal_copy_install(&runner, recipient);
        assert_eq!(journal_copy_installs(&runner).len(), 1);
        if prior_turn {
            let installed_on_turn = runner.state().turn_number;
            advance_to_delver_upkeep(&mut runner, P1, twin_ref);
            advance_to_delver_upkeep(&mut runner, P0, donor);
            assert!(runner.state().turn_number > installed_on_turn);
            assert!(journal_copy_installs(&runner).is_empty());
        }
    }
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player } => {
                pass_from(&mut runner, player);
            }
            WaitingFor::DeclareAttackers { player: P0, .. } => break,
            ref waiting => panic!("unexpected wait while reaching attack: {waiting:?}"),
        }
    }
    assert_eq!(
        (runner.state().phase, runner.state().active_player),
        (Phase::DeclareAttackers, P0)
    );
    runner
        .declare_attackers(&[(host, AttackTarget::Player(P1))])
        .expect("the enchanted Delver attacks");
    let trigger = assert_pending_trigger(&runner, mirror);
    assert!(matches!(&runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { trigger_event: Some(GameEvent::AttackersDeclared { attacks, .. }), .. }
            if attacks.as_slice() == [(host, AttackTarget::Player(P1))]));
    if let Some(weave) = weave {
        resolve_response(
            &mut runner,
            mirror,
            weave,
            twin,
            &[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Blue,
            ],
        );
        assert_journal_copy_install(&runner, donor);
    }
    let copied_host = prior_turn || history == GraveyardHistory::MirrorweaveCopiesHost;
    let live = &runner.state().objects[&host];
    assert_eq!(live.name, DELVER);
    assert_eq!(live.layer1_copy_effect.is_some(), copied_host);
    assert!(!live.transformed);
    assert_eq!(live.attachments.as_slice(), [mirror.object_id]);

    let events = resolve_response(
        &mut runner,
        mirror,
        murder,
        host,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    assert_eq!(assert_pending_trigger(&runner, mirror), trigger);
    assert_eq!(
        runner.state().objects[&mirror.object_id].zone,
        Zone::Graveyard
    );
    assert_eq!(battlefield_tokens(&runner).count(), 0);
    let previous = departure(&events, donor, Zone::Graveyard);
    assert!(previous
        .attachments
        .iter()
        .any(|aura| aura.identity == Some(mirror)));
    assert!(
        !previous.is_token
            && !previous.transformed
            && !previous.transformed_permanent
            && !previous.face_down
    );
    let index = assert_complete_murder_history(&runner, donor, !prior_turn);
    let arrival = &runner.state().objects[&host];
    assert_eq!(
        (arrival.name.as_str(), arrival.owner, arrival.card_id),
        (DELVER, P0, previous.card_id)
    );
    assert!(arrival.printed_ref.is_some());
    assert_eq!(arrival.printed_ref, previous.printed_ref);
    assert_eq!(arrival.back_face.as_ref().unwrap().name, INSECTILE);
    assert_eq!(intrinsic_copiable_values(arrival), printed_front);
    assert_eq!(
        runner.state().lki_copiable_values_by_incarnation[&host][&donor.incarnation],
        printed_front
    );
    if prior_turn {
        assert!(
            journal_copy_installs(&runner).is_empty(),
            "the exact Murder save has no install from the previous turn"
        );
    }

    let mut save = capture_save(&mut runner);
    let expected_hidden = if copied_host { DELVER } else { INSECTILE };
    let observation = &save["state"]["zone_changes_this_turn"][index]["departure_copy"]["source"];
    assert_eq!(
        observation["values"],
        serde_json::to_value(&printed_front).unwrap()
    );
    assert_eq!(observation["double_faces"]["up"], "Front");
    assert_eq!(
        observation["double_faces"]["hidden"]["name"],
        expected_hidden
    );
    if copied_host {
        for characteristic in [
            "mana_cost",
            "card_types",
            "power",
            "toughness",
            "keywords",
            "color",
            "trigger_definitions",
        ] {
            assert_eq!(
                observation["double_faces"]["hidden"][characteristic],
                observation["values"][characteristic]
            );
        }
    }
    let mut current = checked_restore(save.clone()).expect("restore the current observation");
    assert_eq!(assert_pending_trigger(&current, mirror), trigger);
    answer_mirror_copy(&mut current, mirror, true);
    if copied_host {
        let token = only_battlefield_token(&current);
        let hidden = token
            .back_face
            .as_ref()
            .expect("CR 707.8a: the copy has two faces");
        assert_eq!(
            (
                token.owner,
                token.controller,
                token.name.as_str(),
                token.transformed
            ),
            (P0, P0, DELVER, false)
        );
        assert_eq!(
            (hidden.name.as_str(), hidden.power, hidden.toughness),
            (DELVER, Some(1), Some(1))
        );
        assert!(!hidden.keywords.contains(&engine::types::Keyword::Flying));
        let token = token.id;
        assert_exile_at_end_combat(&mut current, mirror, token);
    } else {
        assert_mirror_copy_exiled(&mut current, mirror, Some(false));
    }

    let wire = &mut save["state"];
    project_v0140(wire, donor, DELVER, false, false);
    if history == GraveyardHistory::JournalGap {
        let journal = &mut wire["resolved_rules_journal"];
        let ordinal = journal["next_command_ordinal"].as_u64().unwrap();
        // Shortcut retirement can leave a missing ordinal. Retain the exact receipt and entry.
        journal["next_command_ordinal"] = Value::from(ordinal + 1);
        let decoded: ResolvedRulesJournal = serde_json::from_value(journal.clone())
            .expect("a trailing ordinal gap is valid typed history");
        assert_eq!(
            decoded.entries().len() as u64 + 1,
            decoded.next_command_ordinal().0
        );
    }
    let mut admitted = Vec::new();
    for (format, legacy) in [("raw", wire.clone()), ("trusted envelope", save)] {
        match checked_restore(legacy) {
            Ok(mut restored) => {
                assert_eq!(assert_pending_trigger(&restored, mirror), trigger);
                answer_mirror_copy(&mut restored, mirror, true);
                let other_face = only_battlefield_token(&restored)
                    .back_face
                    .as_ref()
                    .map(|face| face.name.clone());
                assert_mirror_copy_exiled(&mut restored, mirror, Some(false));
                admitted.push((format, other_face));
            }
            Err(PersistedRestoreError::UnsupportedStackObject(reason)) => {
                assert!(
                    reason.starts_with("RESTORE_INCOMPATIBLE_DEPARTED_COPY:"),
                    "unexpected compatibility refusal: {reason}"
                );
            }
            Err(other) => panic!("unexpected {format} restore failure: {other}"),
        }
    }
    if history == GraveyardHistory::SameTurnPolymorphCopiesTwin {
        assert_eq!(
            admitted.len(),
            2,
            "an install bound to another creature leaves the printed pair recoverable"
        );
    } else {
        assert!(admitted.is_empty(), "restore admitted an unobserved historical copy and supplied these other faces: {admitted:?}");
    }
}

fn mirror_mockery_checked_front_departure(
    donor_name: &str,
    spell_name: &str,
    destination: Zone,
    parked: bool,
) {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let donor_id = scenario.add_real_card(P0, donor_name, Zone::Battlefield, db);
    let mirror_id = add_mirror_mockery(&mut scenario, db);
    let spell = scenario.add_real_card(P1, spell_name, Zone::Hand, db);
    let filler = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let mirror = cast_mirror_mockery(&mut runner, mirror_id, donor_id);
    let donor = current_ref(&runner, donor_id);
    let (power, toughness, other_face) = match donor_name {
        "Delver of Secrets" => (1, 1, Some("Insectile Aberration")),
        "Grizzly Bears" => (2, 2, None),
        _ => unreachable!("unexpected fixture donor"),
    };
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(donor_id, AttackTarget::Player(P1))])
        .expect("the enchanted permanent attacks");
    let entry = assert_pending_trigger(&runner, mirror);
    let attack = runner.state().stack[0].kind.clone();
    assert!(matches!(
        &attack,
        StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::AttackersDeclared { attacks, .. }), ..
        } if attacks.as_slice() == [(donor_id, AttackTarget::Player(P1))]
    ));

    let (mana, life_gain) = match destination {
        Zone::Library => (ManaType::White, toughness),
        Zone::Hand => (ManaType::Blue, 0),
        _ => unreachable!("unexpected fixture destination"),
    };
    let life_before = runner.life(P0);
    let events = resolve_response(&mut runner, mirror, spell, donor_id, &[mana]);
    assert_eq!(runner.life(P0), life_before + life_gain);
    assert_eq!(assert_pending_trigger(&runner, mirror), entry);
    assert_eq!(runner.state().stack[0].kind, attack);
    assert_eq!(runner.state().objects[&mirror_id].zone, Zone::Graveyard);
    assert_eq!(battlefield_tokens(&runner).count(), 0);

    let state = runner.state();
    let previous = departure(&events, donor, destination);
    assert_eq!(previous.identity.expected_zone, Zone::Battlefield);
    assert_eq!(
        (
            previous.lki.name.as_str(),
            previous.lki.power.read(Reader::Outside),
            previous.lki.toughness.read(Reader::Outside)
        ),
        (donor_name, Some(power), Some(toughness))
    );
    assert!(!previous.transformed && !previous.transformed_permanent && !previous.face_down);
    assert_eq!(previous.attachments.len(), 1);
    assert_eq!(previous.attachments[0].identity, Some(mirror));
    let lki = &state.lki_copiable_values_by_incarnation[&donor_id][&donor.incarnation];
    assert_eq!(
        (lki.name.as_str(), lki.power, lki.toughness),
        (donor_name, Some(power), Some(toughness))
    );
    let (record_index, record) = state
        .zone_changes_this_turn
        .iter()
        .enumerate()
        .find(|(_, record)| record.trigger_source_context() == Some(previous))
        .expect("the exact turn record holds the departure");
    assert_eq!(record.turn_zone_change_index, record_index);
    assert_eq!(
        (record.from_zone, record.to_zone),
        (Some(Zone::Battlefield), destination)
    );
    let arrival = &state.objects[&donor_id];
    assert_eq!(arrival.incarnation, donor.incarnation + 1);
    assert_eq!(
        (arrival.zone, arrival.owner, arrival.card_id),
        (destination, P0, previous.card_id)
    );
    assert!(arrival.printed_ref.is_some());
    assert_eq!(arrival.printed_ref, previous.printed_ref);
    assert_eq!(arrival.name, donor_name);
    assert_eq!(
        arrival.back_face.as_ref().map(|face| face.name.as_str()),
        other_face
    );
    let journal_move = state
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::ZoneChange(command)) if command.object == donor => {
                Some(command)
            }
            _ => None,
        });
    if destination == Zone::Library {
        assert_eq!(
            state.library_of(P0).iter().copied().collect::<Vec<_>>(),
            [filler, donor_id]
        );
    }
    let command = journal_move.expect("the zone authority records the exact outward move");
    assert_eq!(command.turn_zone_change_index, record_index);
    assert_eq!(command.resulting_incarnation, arrival.incarnation);
    assert_eq!(
        command.zone_change_record.trigger_source_context(),
        Some(previous)
    );
    assert_eq!(
        command.zone_change_record.departure_copy,
        record.departure_copy
    );

    if parked {
        pass_into_trigger(&mut runner, mirror);
        assert!(matches!(
            expect_optional_offer(&runner, mirror).effect,
            Effect::CopyTokenOf { .. }
        ));
    }
    let save = capture_save(&mut runner);
    let wire = &save["state"];
    let observation = &wire["zone_changes_this_turn"][record_index]["departure_copy"]["source"];
    assert_eq!(observation["values"]["name"], donor_name);
    assert_eq!(observation["values"]["power"], power);
    assert_eq!(observation["values"]["toughness"], toughness);
    if let Some(other_face) = other_face {
        assert_eq!(observation["double_faces"]["up"], "Front");
        assert_eq!(observation["double_faces"]["hidden"]["name"], other_face);
    } else {
        assert!(observation["double_faces"].is_null());
    }
    let saved_donor = &wire["objects"][donor_id.0.to_string()];
    assert_eq!(saved_donor["name"], donor_name);
    assert!(saved_donor["printed_ref"].is_object());
    assert_eq!(saved_donor["back_face"]["name"].as_str(), other_face);

    let mut current = checked_restore(save.clone()).expect("restore the current observation");
    if !parked {
        assert_eq!(assert_pending_trigger(&current, mirror), entry);
        pass_into_trigger(&mut current, mirror);
    }
    decide_mirror_copy(&mut current, mirror, true);
    assert_mirror_copy_exiled(&mut current, mirror, other_face.map(|_| false));

    let mut legacy = save;
    project_v0140(&mut legacy["state"], donor, donor_name, false, parked);
    if other_face.is_some() {
        assert_missing_donor_refused(legacy, mirror, parked, false);
    } else {
        let mut legacy = checked_restore(legacy).expect("restore the v0.140.0-shaped Bears save");
        assert_eq!(assert_pending_trigger(&legacy, mirror), entry);
        answer_mirror_copy(&mut legacy, mirror, true);
        assert_mirror_copy_exiled(&mut legacy, mirror, None);
    }
}

fn assert_delver_token(runner: &GameRunner, back_up: bool) -> ObjectId {
    let token = only_battlefield_token(runner);
    let (up, hidden) = if back_up {
        ("Insectile Aberration", "Delver of Secrets")
    } else {
        ("Delver of Secrets", "Insectile Aberration")
    };
    // CR 608.2h + CR 707.8a: use both faces and the last battlefield orientation.
    assert_eq!(
        (token.owner, token.controller, token.name.as_str()),
        (P0, P0, up)
    );
    if back_up {
        assert!(token.keywords.contains(&engine::types::Keyword::Flying));
    }
    assert_eq!(
        token.back_face.as_ref().map(|face| face.name.as_str()),
        Some(hidden),
        "token {:?} (up: {}, Flying: {}) needs its other printed face",
        token.id,
        token.name,
        token.keywords.contains(&engine::types::Keyword::Flying)
    );
    assert_eq!(token.transformed, back_up);
    token.id
}

fn answer_mirror_copy(runner: &mut GameRunner, mirror: ObjectIncarnationRef, accept: bool) {
    pass_into_trigger(runner, mirror);
    decide_mirror_copy(runner, mirror, accept);
}

fn decide_mirror_copy(runner: &mut GameRunner, mirror: ObjectIncarnationRef, accept: bool) {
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
        "Mirror Mockery exiles the copied token at end of combat"
    );
}

fn verify_copy_observation(
    runner: &GameRunner,
    events: &[GameEvent],
    donor: ObjectIncarnationRef,
    destination: Zone,
) {
    use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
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
    let command = command.expect("the zone authority records the resolved outward move");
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

fn capture_save(runner: &mut GameRunner) -> Value {
    runner.state_mut().capture_rng_word_pos();
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    assert_eq!(save["block_history_format"], 1);
    assert!(save.get("precast_shortcut_runtime").is_some());
    save
}

fn checked_restore(save: Value) -> Result<GameRunner, PersistedRestoreError> {
    let save: PersistedGameState = serde_json::from_value(save).expect("decode saved game");
    let state = save
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|state| {
            // The browser also installs a runtime database handle. These continuations
            // use the objects and abilities rehydrated from the same borrowed database.
            engine::game::rehydrate_game_from_card_db_with_finalization(
                state,
                shared_card_db().unwrap(),
                engine::game::CardDbRehydrationFinalization::Defer,
            );
            engine::game::combat::refresh_combat_declaration_waiting_for(state);
            state.rehydrate_rng();
            Ok(())
        })?;
    Ok(GameRunner::from_state(state))
}

fn assert_missing_donor_refused(
    save: Value,
    mirror: ObjectIncarnationRef,
    parked: bool,
    back_up: bool,
) {
    match checked_restore(save) {
        Err(PersistedRestoreError::UnsupportedStackObject(reason)) => assert!(
            reason.starts_with("RESTORE_INCOMPATIBLE_DEPARTED_COPY:"),
            "unexpected compatibility refusal: {reason}"
        ),
        Err(other) => panic!("unexpected restore failure: {other}"),
        Ok(mut runner) => {
            if !parked {
                pass_into_trigger(&mut runner, mirror);
            }
            decide_mirror_copy(&mut runner, mirror, true);
            assert_delver_token(&runner, back_up);
            panic!("restore admitted an unobserved historical copy");
        }
    }
}

fn assert_parked_copy(
    runner: &GameRunner,
    entry: ObjectId,
    mirror: ObjectIncarnationRef,
    donor: ObjectIncarnationRef,
) {
    let state = runner.state();
    let WaitingFor::ReplacementChoice {
        player: P0,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected Jinnie Fay's optional replacement, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].source_name, "Jinnie Fay, Jetmir's Second");
    assert_eq!(candidates[1].description, "Decline");
    assert!(state.active_copy_token().is_some());
    let enclosing = state
        .resolving_stack_entry
        .as_ref()
        .expect("enclosing Mirror trigger");
    assert_eq!(
        (enclosing.id, enclosing.source_id),
        (entry, mirror.object_id)
    );
    assert_eq!(
        enclosing
            .ability()
            .unwrap()
            .trigger_source
            .as_ref()
            .unwrap()
            .identity
            .reference,
        mirror
    );
    let pending = state.pending_replacement.as_ref().expect("parked creation");
    let ProposedEvent::CreateToken {
        owner: P0,
        count: 1,
        copy: Some(copy),
        ..
    } = &pending.proposed
    else {
        panic!("expected the parked copy, got {:?}", pending.proposed);
    };
    assert_eq!(
        (copy.donor, copy.values.name.as_str()),
        (Some(donor), "Insectile Aberration")
    );
    let faces = copy.double_faced.as_ref().expect("latched two-face copy");
    assert_eq!(
        (faces.up, faces.hidden.name.as_str()),
        (CopiedFaceUp::TransformedBack, "Delver of Secrets")
    );
    assert_eq!(battlefield_tokens(runner).count(), 0);
}

fn set_departure_observation(
    wire: &mut Value,
    donor: ObjectIncarnationRef,
    replacement: Option<Value>,
) {
    let reference = serde_json::to_value(donor).unwrap();
    let record = wire["zone_changes_this_turn"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| {
            row["from_zone"] == "Battlefield"
                && row["trigger_source_context"]["identity"]["reference"] == reference
        })
        .expect("the exact battlefield departure");
    let observation = record
        .as_object_mut()
        .unwrap()
        .remove("departure_copy")
        .expect("captured turn observation");
    if let Some(replacement) = &replacement {
        record["departure_copy"] = replacement.clone();
    }
    let commands = wire["resolved_rules_journal"]["entries"]
        .as_array_mut()
        .unwrap();
    let command = commands
        .iter_mut()
        .find(|entry| entry["command"]["ZoneChange"]["object"] == reference);
    let command = command.expect("the exact generic outward move command");
    let record = &mut command["command"]["ZoneChange"]["zone_change_record"];
    assert_eq!(
        record.as_object_mut().unwrap().remove("departure_copy"),
        Some(observation)
    );
    if let Some(replacement) = &replacement {
        record["departure_copy"] = replacement.clone();
    }
    // An older writer wrote the same observation into every copy of the record,
    // such as the departure event a pending trigger carries.
    rewrite_departure_copies(wire, &reference, replacement.as_ref());
}

fn rewrite_departure_copies(value: &mut Value, donor: &Value, replacement: Option<&Value>) {
    match value {
        Value::Object(map) => {
            let names_donor = map
                .get("trigger_source_context")
                .and_then(|context| context.pointer("/identity/reference"))
                == Some(donor);
            if names_donor && map.contains_key("departure_copy") {
                match replacement {
                    Some(replacement) => {
                        map.insert("departure_copy".into(), replacement.clone());
                    }
                    None => {
                        map.remove("departure_copy");
                    }
                }
            }
            for value in map.values_mut() {
                rewrite_departure_copies(value, donor, replacement);
            }
        }
        Value::Array(values) => {
            for value in values {
                rewrite_departure_copies(value, donor, replacement);
            }
        }
        _ => {}
    }
}

fn project_v0140(
    wire: &mut Value,
    donor: ObjectIncarnationRef,
    face_up: &str,
    back_up: bool,
    parked: bool,
) {
    // v0.140.0 exports the trusted envelope with ResolutionStateWire v21.
    // Its ZoneChangeRecordWire carries the exact context and per-incarnation
    // LKI cache, without a departure_copy on turn or journal records.
    assert_eq!(
        wire["resolution_state_version"],
        RESOLUTION_STATE_WIRE_VERSION
    );
    let reference = serde_json::to_value(donor).unwrap();
    let record = wire["zone_changes_this_turn"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["trigger_source_context"]["identity"]["reference"] == reference)
        .expect("exact v21 departure context");
    let context = &record["trigger_source_context"];
    assert_eq!(context["lki"]["name"], face_up);
    assert_eq!(context["face_down"], false);
    assert_eq!(
        context.get("transformed_permanent"),
        back_up.then_some(&Value::Bool(true))
    );
    assert_eq!(
        record["departure_copy"]["source"]["values"]["name"],
        face_up
    );
    assert!(context.get("created_outside_game").is_none());
    // The post-tag counter, layer grants and the touch receipt are runtime-only.
    // This board has no priority automation, cleanup, cast permission, or damage
    // pause.
    for field in [
        "priority_windows_opened",
        "priority_passing_interrupted",
        "touch_receipt",
        "pending_cleanup_discards",
        "current_trigger_damage_total",
    ] {
        assert!(
            wire.get(field).is_none(),
            "{field} was absent from the v21 writer"
        );
    }
    let frames = wire["resolution_frames"]["frames"].as_array().unwrap();
    if parked {
        let frame = frames.last().expect("released optional owner");
        assert_eq!(frame["type"], "OptionalEffect");
        assert_eq!(frame["data"]["ability"]["effect"]["type"], "CopyTokenOf");
        for field in ["damage_total", "prompt_owner"] {
            assert!(frame["data"].get(field).is_none());
        }
    } else {
        assert!(frames.is_empty());
    }
    set_departure_observation(wire, donor, None);
    // There may be another departure in the same move (the unattached Aura).
    // v21 also serializes consumed ZoneChanged events in TriggerCollection.
    for row in wire["zone_changes_this_turn"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("departure_copy");
    }
    for entry in wire["resolved_rules_journal"]["entries"]
        .as_array_mut()
        .unwrap()
    {
        if let Some(row) = entry.pointer_mut("/command/ZoneChange/zone_change_record") {
            row.as_object_mut().unwrap().remove("departure_copy");
        }
        for side in ["expected_old", "resulting"] {
            let path = format!("/command/ZoneRecord/edit/Rewrite/zone_change/{side}");
            if let Some(row) = entry.pointer_mut(&path) {
                row.as_object_mut().unwrap().remove("departure_copy");
            }
        }
        if let Some(occurrences) = entry
            .pointer_mut("/command/TriggerCollection/collection/ConsumeBeforePriority/occurrences")
            .and_then(Value::as_array_mut)
        {
            for occurrence in occurrences {
                let event = &mut occurrence["event"];
                if event["type"] == "ZoneChanged" {
                    event["data"]["record"]
                        .as_object_mut()
                        .expect("record in the consumed ZoneChanged event")
                        .remove("departure_copy");
                }
            }
        }
    }
    assert!(!wire.to_string().contains("\"departure_copy\""));
    wire["resolution_state_version"] = Value::from(21);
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

    // CR 702.140a + CR 731.2a: cast for mutate and put Octopus on top.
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

    // CR 608.2h + CR 707.2 + CR 731.2a: use the merged permanent's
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
        // CR 608.2h: the host's LKI keeps the values its departure observation read.
        let host = record.trigger_source_context().unwrap().identity.reference;
        let observed = serde_json::to_value(&record.departure_copy).unwrap();
        let lki = &runner.state().lki_copiable_values_by_incarnation[&bear][&host.incarnation];
        assert_eq!(
            (lki.name.as_str(), &observed["source"]["values"]["name"]),
            ("Serra Angel", &Value::from("Serra Angel"))
        );
        // CR 608.2h + CR 707.2: even if Alteration's cleanup ran first, the
        // host's copiable characteristics are from before the shared event.
        answer_mirror_copy(&mut runner, mirror, true);
        let token = only_battlefield_token(&runner);
        assert_eq!(
            (
                token.name.as_str(),
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            ("Serra Angel", Some(4), Some(4))
        );
        assert!(token.keywords.contains(&engine::types::Keyword::Flying));
        assert!(token.keywords.contains(&engine::types::Keyword::Vigilance));
        let token = token.id;
        assert_exile_at_end_combat(&mut runner, mirror, token);
    }
}

const RATADRABIK: &str = "Ratadrabik of Urborg";
const SHEPHERD: &str = "Nightmare Shepherd";
const ETALI: &str = "Etali, Primal Conqueror";
const BOROMIR: &str = "Boromir, Warden of the Tower";
const DELVER: &str = "Delver of Secrets";

/// P0 controls `copiers` and `donors`; P1 casts Murder at each donor in turn,
/// and P0 passes until it resolves.
fn murder_donors(copiers: &[&str], donors: &[&str]) -> (GameRunner, Vec<ObjectIncarnationRef>) {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for copier in copiers {
        scenario.add_real_card(P0, copier, Zone::Battlefield, db);
    }
    let donors: Vec<ObjectId> = donors
        .iter()
        .map(|donor| scenario.add_real_card(P0, donor, Zone::Battlefield, db))
        .collect();
    let murders: Vec<ObjectId> = donors
        .iter()
        .map(|_| scenario.add_real_card(P1, "Murder", Zone::Hand, db))
        .collect();
    for _ in 0..3 {
        for player in [P0, P1] {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let refs = donors
        .iter()
        .map(|&donor| current_ref(&runner, donor))
        .collect();
    for (&donor, &murder) in donors.iter().zip(&murders) {
        pass_from(&mut runner, P0);
        fund(
            &mut runner,
            P1,
            &[ManaType::Colorless, ManaType::Black, ManaType::Black],
        );
        runner.cast(murder).target_object(donor).commit();
        pass_from(&mut runner, P1);
        pass_from(&mut runner, P0);
        assert_eq!(runner.state().objects[&donor].zone, Zone::Graveyard);
    }
    (runner, refs)
}

fn assert_departed_copy_refused(save: Value) {
    match checked_restore(save) {
        Err(PersistedRestoreError::UnsupportedStackObject(reason)) => assert!(
            reason.starts_with("RESTORE_INCOMPATIBLE_DEPARTED_COPY:"),
            "unexpected compatibility refusal: {reason}"
        ),
        Err(other) => panic!("unexpected restore failure: {other}"),
        Ok(_) => panic!("restore admitted a copy whose donor's faces were not recorded"),
    }
}

/// Passes until the stack is empty, accepting every optional effect and
/// choosing the first offered cards.
fn settle_accepting(runner: &mut GameRunner) {
    for _ in 0..32 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } if state.stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::ChooseFromZoneChoice { cards, count, .. } => GameAction::SelectCards {
                cards: cards.iter().take(*count).copied().collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("legal action");
    }
    panic!("the stack did not empty");
}

fn restore_and_settle(save: Value) -> GameRunner {
    let mut runner = checked_restore(save).expect("restore the saved game");
    settle_accepting(&mut runner);
    runner
}

fn token_faces(runner: &GameRunner) -> (String, Option<String>) {
    let token = only_battlefield_token(runner);
    (
        token.name.clone(),
        token.back_face.as_ref().map(|face| face.name.clone()),
    )
}

#[test]
fn ratadrabik_v0149_save_of_a_destroyed_etali_is_refused() {
    let (mut runner, donors) = murder_donors(&[RATADRABIK], &[ETALI]);
    let save = capture_save(&mut runner);
    for observation in [Some(serde_json::json!({})), None] {
        let mut projected = save.clone();
        set_departure_observation(&mut projected["state"], donors[0], observation);
        assert_departed_copy_refused(projected);
    }
    // CR 707.8a: the same save with its observation copies both faces.
    let runner = restore_and_settle(save);
    assert_eq!(
        token_faces(&runner),
        (ETALI.to_owned(), Some("Etali, Primal Sickness".to_owned()))
    );
}

#[test]
fn ratadrabik_v0149_save_of_a_destroyed_single_faced_card_still_loads() {
    // CR 707.2: a single-faced card's last-known values are the whole copy.
    let (mut runner, donors) = murder_donors(&[RATADRABIK], &[BOROMIR]);
    let mut save = capture_save(&mut runner);
    set_departure_observation(&mut save["state"], donors[0], Some(serde_json::json!({})));
    let runner = restore_and_settle(save);
    assert_eq!(token_faces(&runner), (BOROMIR.to_owned(), None));
    assert!(!only_battlefield_token(&runner)
        .card_types
        .supertypes
        .contains(&Supertype::Legendary));
}

#[test]
fn ratadrabik_v0149_save_reads_only_the_departure_its_trigger_names() {
    // CR 603.2: Delver is not legendary, so only Boromir's death triggered Ratadrabik and "that creature" is Boromir.
    let (mut runner, donors) = murder_donors(&[RATADRABIK], &[DELVER, BOROMIR]);
    assert_eq!(runner.state().stack.len(), 1);
    let mut save = capture_save(&mut runner);
    for &donor in &donors {
        set_departure_observation(&mut save["state"], donor, Some(serde_json::json!({})));
    }
    let runner = restore_and_settle(save);
    assert_eq!(token_faces(&runner), (BOROMIR.to_owned(), None));
}

#[test]
fn ratadrabik_v0149_save_at_trigger_ordering_needs_the_donors_faces() {
    let (mut runner, donors) = murder_donors(&[RATADRABIK, SHEPHERD], &[ETALI]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OrderTriggers { player: P0, .. }
    ));
    assert!(runner.state().pending_trigger_order.is_some());
    assert!(runner.state().stack.is_empty());
    let save = capture_save(&mut runner);
    let mut projected = save.clone();
    set_departure_observation(
        &mut projected["state"],
        donors[0],
        Some(serde_json::json!({})),
    );
    assert_departed_copy_refused(projected);
    assert!(checked_restore(save).is_ok());
}

#[test]
fn nightmare_shepherd_v0149_save_copying_a_destroyed_card_needs_its_faces() {
    let (mut runner, donors) = murder_donors(&[SHEPHERD], &[DELVER]);
    let mut save = capture_save(&mut runner);
    set_departure_observation(&mut save["state"], donors[0], Some(serde_json::json!({})));
    assert_departed_copy_refused(save);

    let (mut runner, donors) = murder_donors(&[SHEPHERD], &["Grizzly Bears"]);
    let mut save = capture_save(&mut runner);
    set_departure_observation(&mut save["state"], donors[0], Some(serde_json::json!({})));
    let runner = restore_and_settle(save);
    assert_eq!(token_faces(&runner), ("Grizzly Bears".to_owned(), None));
}

#[test]
fn nightmare_shepherd_v0149_save_at_its_exile_prompt_needs_the_donors_faces() {
    let at_exile_prompt = |donor: &str| {
        let (mut runner, donors) = murder_donors(&[SHEPHERD], &[donor]);
        pass_from(&mut runner, P0);
        pass_from(&mut runner, P1);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        assert!(runner.state().stack.is_empty());
        (capture_save(&mut runner), donors[0])
    };

    let (save, donor) = at_exile_prompt(DELVER);
    let mut projected = save.clone();
    set_departure_observation(&mut projected["state"], donor, Some(serde_json::json!({})));
    assert_departed_copy_refused(projected);
    let runner = restore_and_settle(save);
    assert_eq!(
        token_faces(&runner),
        (DELVER.to_owned(), Some("Insectile Aberration".to_owned()))
    );

    let (mut save, donor) = at_exile_prompt("Grizzly Bears");
    set_departure_observation(&mut save["state"], donor, Some(serde_json::json!({})));
    let runner = restore_and_settle(save);
    assert_eq!(token_faces(&runner), ("Grizzly Bears".to_owned(), None));
}

#[test]
fn furnace_blessed_conqueror_v0149_save_copying_itself_after_murder_needs_its_faces() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let guardian = scenario.add_real_card(P0, "Sun-Blessed Guardian", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    for _ in 0..3 {
        scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
    }
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: guardian,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the transform ability");
    while !runner.state().stack.is_empty()
        || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    {
        let action = match &runner.state().waiting_for {
            WaitingFor::PhyrexianPayment { shards, .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana; shards.len()],
            },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("legal action");
    }
    assert_eq!(
        runner.state().objects[&guardian].name,
        "Furnace-Blessed Conqueror"
    );
    let conqueror = current_ref(&runner, guardian);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(guardian, AttackTarget::Player(P1))])
        .unwrap();
    pass_from(&mut runner, P0);
    runner.cast(murder).target_object(guardian).commit();
    pass_from(&mut runner, P1);
    pass_from(&mut runner, P0);
    assert_eq!(runner.state().objects[&guardian].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    let save = capture_save(&mut runner);

    let mut projected = save.clone();
    set_departure_observation(
        &mut projected["state"],
        conqueror,
        Some(serde_json::json!({})),
    );
    assert_departed_copy_refused(projected);
    // CR 707.8a: the same save with its observation copies both faces, back face up.
    let runner = restore_and_settle(save);
    assert_eq!(
        token_faces(&runner),
        (
            "Furnace-Blessed Conqueror".to_owned(),
            Some("Sun-Blessed Guardian".to_owned())
        )
    );
    assert!(only_battlefield_token(&runner).transformed);
}

/// Kiki-Jiki copies The Flood of Mars; the token attacks targeting Kiki-Jiki,
/// and P1 destroys the token while its trigger waits.
fn flood_token_destroyed_with_its_trigger_waiting() -> (GameRunner, ObjectId, ObjectIncarnationRef)
{
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let flood = scenario.add_real_card(P0, "The Flood of Mars", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    for _ in 0..3 {
        for player in [P0, P1] {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
        .activate(kiki, 0)
        .target_object(flood)
        .try_resolve()
        .expect("Kiki-Jiki copies The Flood of Mars");
    let token = battlefield_tokens(&runner)
        .next()
        .expect("Kiki-Jiki creates a token")
        .id;
    let token_ref = current_ref(&runner, token);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(token, AttackTarget::Player(P1))])
        .expect("the token attacks");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(engine::types::ability::TargetRef::Object(kiki)),
        })
        .expect("target Kiki-Jiki");
    pass_from(&mut runner, P0);
    fund(
        &mut runner,
        P1,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    runner.cast(murder).target_object(token).commit();
    pass_from(&mut runner, P1);
    pass_from(&mut runner, P0);
    // CR 111.7: the destroyed token ceases to exist.
    assert!(runner
        .state()
        .objects
        .get(&token)
        .is_none_or(|object| object.zone != Zone::Battlefield));
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1);
    let trigger = stack[0].ability().expect("the attack trigger waits");
    assert!(matches!(
        trigger.sub_ability.as_deref().map(|sub| &sub.effect),
        Some(Effect::BecomeCopy {
            target: TargetFilter::SelfRef,
            ..
        })
    ));
    (runner, kiki, token_ref)
}

fn flood_copy_reading(runner: &GameRunner, kiki: ObjectId) -> (String, u32) {
    let kiki = &runner.state().objects[&kiki];
    (
        kiki.name.clone(),
        kiki.counters(Reader::Outside)
            .get(&CounterType::Generic("flood".to_owned()))
            .copied()
            .unwrap_or(0),
    )
}

#[test]
fn flood_of_mars_v0149_save_after_its_token_is_destroyed_still_copies_it() {
    let (mut runner, kiki, token) = flood_token_destroyed_with_its_trigger_waiting();
    let save = capture_save(&mut runner);
    // CR 608.2h + CR 707.2: the copy takes the departed token's last-known copiable values.
    let expected = ("The Flood of Mars".to_owned(), 1);
    assert_eq!(
        flood_copy_reading(&restore_and_settle(save.clone()), kiki),
        expected
    );
    for observation in [Some(serde_json::json!({})), None] {
        let mut projected = save.clone();
        set_departure_observation(&mut projected["state"], token, observation);
        assert_eq!(
            flood_copy_reading(&restore_and_settle(projected), kiki),
            expected
        );
    }
}

/// P0 and P1 hold the named cards on the battlefield and in hand, in argument
/// order, over libraries of three Islands each.
fn real_board(
    p0: &[&str],
    p0_hand: &[&str],
    p1: &[&str],
    p1_hand: &[&str],
) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut ids = Vec::new();
    for (player, zone, names) in [
        (P0, Zone::Battlefield, p0),
        (P0, Zone::Hand, p0_hand),
        (P1, Zone::Battlefield, p1),
        (P1, Zone::Hand, p1_hand),
    ] {
        for name in names {
            ids.push(scenario.add_real_card(player, name, zone, db));
        }
    }
    for _ in 0..3 {
        for player in [P0, P1] {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    (runner, ids)
}

/// Activates `source`'s first ability, choosing `target` if it asks for one,
/// and returns once it is on the stack.
fn activate_onto_stack(runner: &mut GameRunner, source: ObjectId, target: Option<ObjectId>) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activation accepted");
    for _ in 0..4 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: target.map(TargetRef::Object),
                    })
                    .expect("target accepted");
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected activation prompt {other:?}"),
        }
    }
    panic!("the activation did not reach the stack");
}

/// The save, and the save with `donor`'s departure observation empty (v0.149.0)
/// or absent (v0.140), each load and settle to one token with `expected` faces.
fn assert_every_projection_copies(
    save: Value,
    donor: ObjectIncarnationRef,
    expected: (&str, Option<&str>),
) {
    let expected = (expected.0.to_owned(), expected.1.map(str::to_owned));
    assert_eq!(token_faces(&restore_and_settle(save.clone())), expected);
    for observation in [Some(serde_json::json!({})), None] {
        let mut projected = save.clone();
        set_departure_observation(&mut projected["state"], donor, observation);
        assert_eq!(token_faces(&restore_and_settle(projected)), expected);
    }
}

fn is_inferred_copy_of_parent(ability: &ResolvedAbility) -> bool {
    matches!(
        ability.effect,
        Effect::CopyTokenOf {
            target: TargetFilter::ParentTarget,
            ..
        }
    ) && ability.targets.is_empty()
}

#[test]
fn yenna_v0149_save_after_ephemerate_copies_glorious_anthem() {
    let (mut runner, ids) = real_board(
        &["Yenna, Redtooth Regent", "Glorious Anthem"],
        &["Ephemerate"],
        &[],
        &[],
    );
    let (yenna, anthem, ephemerate) = (ids[0], ids[1], ids[2]);
    let departed = current_ref(&runner, yenna);
    fund(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);
    activate_onto_stack(&mut runner, yenna, Some(anthem));
    fund(&mut runner, P0, &[ManaType::White]);
    runner.cast(ephemerate).target_object(yenna).commit();
    pass_from(&mut runner, P0);
    pass_from(&mut runner, P1);
    let state = runner.state();
    assert_eq!(state.objects[&yenna].zone, Zone::Battlefield);
    assert_ne!(state.objects[&yenna].incarnation, departed.incarnation);
    assert_eq!(state.stack.len(), 1);
    let root = state.stack[0].ability().expect("Yenna's ability");
    assert_eq!(root.targets, vec![TargetRef::Object(anthem)]);
    assert!(root
        .sub_ability
        .as_deref()
        .is_some_and(is_inferred_copy_of_parent));
    let save = capture_save(&mut runner);
    // CR 113.7a: the ability copies its target although Yenna left.
    assert_every_projection_copies(save, departed, ("Glorious Anthem", None));
}

#[test]
fn orvar_v0149_save_copies_the_spells_target_after_orvar_left() {
    let (mut runner, ids) = real_board(
        &["Orvar, the All-Form", "Grizzly Bears"],
        &["Giant Growth"],
        &["Scavenging Ooze"],
        &["Murder"],
    );
    let (orvar, bears, growth, ooze, murder) = (ids[0], ids[1], ids[2], ids[3], ids[4]);
    let departed = current_ref(&runner, orvar);
    fund(&mut runner, P0, &[ManaType::Green]);
    runner.cast(growth).target_object(bears).commit();
    pass_from(&mut runner, P0);
    fund(
        &mut runner,
        P1,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    runner.cast(murder).target_object(orvar).commit();
    pass_from(&mut runner, P1);
    pass_from(&mut runner, P0);
    pass_from(&mut runner, P0);
    fund(&mut runner, P1, &[ManaType::Green]);
    activate_onto_stack(&mut runner, ooze, Some(orvar));
    pass_from(&mut runner, P1);
    pass_from(&mut runner, P0);
    assert_eq!(runner.state().objects[&orvar].zone, Zone::Exile);
    assert_eq!(runner.state().stack.len(), 2);
    let save = capture_save(&mut runner);
    // CR 113.7a: the trigger copies its spell's target although Orvar left.
    assert_every_projection_copies(save, departed, ("Grizzly Bears", None));
}

/// P1 destroys Grizzly Bears and Mimic Vat exiles it; P0 activates the Vat,
/// which P1 destroys and Scavenging Ooze exiles while the ability waits.
fn mimic_vat_ability_waiting_after_the_vat_left() -> (GameRunner, ObjectIncarnationRef, ObjectId) {
    let (mut runner, ids) = real_board(
        &["Mimic Vat", "Grizzly Bears"],
        &[],
        &["Scavenging Ooze"],
        &["Murder", "Shatter"],
    );
    let (vat, bears, ooze, murder, shatter) = (ids[0], ids[1], ids[2], ids[3], ids[4]);
    let departed = current_ref(&runner, vat);
    pass_from(&mut runner, P0);
    fund(
        &mut runner,
        P1,
        &[ManaType::Colorless, ManaType::Black, ManaType::Black],
    );
    runner.cast(murder).target_object(bears).commit();
    pass_from(&mut runner, P1);
    pass_from(&mut runner, P0);
    settle_accepting(&mut runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    fund(
        &mut runner,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    activate_onto_stack(&mut runner, vat, None);
    pass_from(&mut runner, P0);
    fund(&mut runner, P1, &[ManaType::Colorless, ManaType::Red]);
    runner.cast(shatter).target_object(vat).commit();
    pass_from(&mut runner, P1);
    pass_from(&mut runner, P0);
    pass_from(&mut runner, P0);
    fund(&mut runner, P1, &[ManaType::Green]);
    activate_onto_stack(&mut runner, ooze, Some(vat));
    pass_from(&mut runner, P1);
    pass_from(&mut runner, P0);
    assert_eq!(runner.state().objects[&vat].zone, Zone::Exile);
    (runner, departed, bears)
}

#[test]
fn mimic_vat_v0149_save_copies_the_chosen_card_after_the_vat_left() {
    let (mut runner, departed, _) = mimic_vat_ability_waiting_after_the_vat_left();
    let state = runner.state();
    assert_eq!(state.stack.len(), 1);
    let root = state.stack[0].ability().expect("Mimic Vat's ability");
    assert!(matches!(root.effect, Effect::ChooseFromZone { .. }));
    assert!(root
        .sub_ability
        .as_deref()
        .is_some_and(is_inferred_copy_of_parent));
    let save = capture_save(&mut runner);
    // CR 608.2d: "a card exiled with this artifact" is chosen as the ability resolves.
    assert_every_projection_copies(save, departed, ("Grizzly Bears", None));
}

#[test]
fn mimic_vat_v0149_save_at_its_choice_copies_the_chosen_card() {
    let (mut runner, departed, bears) = mimic_vat_ability_waiting_after_the_vat_left();
    pass_from(&mut runner, P0);
    pass_from(&mut runner, P1);
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(
        &state.waiting_for,
        WaitingFor::ChooseFromZoneChoice { cards, .. } if *cards == [bears]
    ));
    let continuation = state
        .active_ability_continuation()
        .expect("the parked copy");
    assert!(is_inferred_copy_of_parent(&continuation.chain));
    let save = capture_save(&mut runner);
    // CR 608.2d: the card chosen at this prompt is what the copy names.
    assert_every_projection_copies(save, departed, ("Grizzly Bears", None));
}
