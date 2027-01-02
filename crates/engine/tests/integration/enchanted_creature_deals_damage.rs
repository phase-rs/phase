//! "Enchanted creature deals damage ..." in an Aura's own ability: Pain for All,
//! Dizzying Gaze and Enslave (issue #7346).
//!
//! CR 303.4b: the object an Aura is attached to is "enchanted". CR 608.2h: "If an
//! ability states that an object does something, it's the object as it exists, or as
//! it most recently existed, that does it, not the ability." So the enchanted creature
//! is the damage's source (CR 120.1), "its power" and "its owner" are that creature's,
//! and "any other target" excludes that creature.
//!
//! THE REPORTED DEFECT. The clause's subject was dropped, so the Aura dealt the damage
//! and "its power" read the Aura: Pain for All's enters trigger dealt 0.
//!
//! Every test casts or activates the printed card, asserts the prompt it answers, and
//! ends with an empty stack.

use engine::game::effects::deal_damage::CombatDamageForecast;
use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const PAIN_FOR_ALL_MANA: [ManaType; 3] = [ManaType::Red; 3];
const ENSLAVE_MANA: [ManaType; 6] = [ManaType::Black; 6];
const AURA_GRAFT_MANA: [ManaType; 2] = [ManaType::Blue; 2];
const NATURALIZE_MANA: [ManaType; 2] = [ManaType::Green; 2];
const BOLT_BEND_MANA: [ManaType; 4] = [ManaType::Red; 4];
const CLEVER_CONCEALMENT_MANA: [ManaType; 4] = [ManaType::White; 4];
const DOOM_BLADE_MANA: [ManaType; 2] = [ManaType::Black; 2];

const MARTYRS_CAUSE: &str = "Sacrifice a creature: The next time a source of your choice would deal damage to any target this turn, prevent that damage.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("integration card fixture must load");
    scenario.add_real_card(player, name, zone, db)
}

/// Cast `spell` at `target` for exactly `mana`, leaving it on the stack.
fn cast_at(
    runner: &mut GameRunner,
    player: PlayerId,
    spell: ObjectId,
    mana: &[ManaType],
    target: ObjectId,
) {
    let pool = &mut runner.state_mut().players[usize::from(player.0)].mana_pool;
    for &kind in mana {
        pool.add(ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
    runner.cast(spell).target_object(target).commit();
}

/// Pass priority until the object now on top of the stack has left it.
fn resolve_top(runner: &mut GameRunner) -> Vec<GameEvent> {
    let top = runner
        .state()
        .stack
        .last()
        .expect("something to resolve")
        .id;
    let mut events = Vec::new();
    for _ in 0..8 {
        if runner.state().stack.iter().all(|entry| entry.id != top) {
            return events;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt: {:?}",
            runner.state().waiting_for
        );
        events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
    }
    panic!("the top of the stack did not resolve");
}

/// Pass priority until something asks for another answer.
fn resolve_top_to_prompt(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return events;
        }
        events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
    }
    panic!("nothing asked for an answer");
}

/// Resolve everything on the stack, answering no prompt.
fn settle(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    while !runner.state().stack.is_empty() {
        events.extend(resolve_top(runner));
    }
    assert_settled(runner);
    events
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "{:?}",
        runner.stack_names()
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority with an empty stack, got {:?}",
        runner.state().waiting_for
    );
}

/// Cast Pain for All on `host` and resolve it, stopping at its enters trigger's
/// target prompt. Returns the targets the prompt offers.
fn pain_for_all_prompt(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) -> Vec<TargetRef> {
    cast_at(runner, P0, aura, &PAIN_FOR_ALL_MANA, host);
    resolve_top(runner);
    assert_eq!(attached_to(runner, aura), Some(AttachTarget::Object(host)));
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected the enters trigger's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    target_slots[0].legal_targets.clone()
}

/// Cast Pain for All on `host`, aim its enters trigger at `target`, and leave the
/// trigger on the stack with P0 holding priority.
fn pain_for_all_trigger(
    runner: &mut GameRunner,
    aura: ObjectId,
    host: ObjectId,
    target: TargetRef,
) {
    pain_for_all_prompt(runner, aura, host);
    runner
        .act(GameAction::SelectTargets {
            targets: vec![target],
        })
        .expect("the chosen target is legal");
    assert_eq!(runner.state().stack.len(), 1, "the enters trigger waits");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// Cast and resolve Aura Graft, moving `aura` onto `new_host`.
fn graft(runner: &mut GameRunner, graft: ObjectId, aura: ObjectId, new_host: ObjectId) {
    cast_at(runner, P0, graft, &AURA_GRAFT_MANA, aura);
    resolve_top(runner);
    if let WaitingFor::EffectZoneChoice {
        cards, effect_kind, ..
    } = &runner.state().waiting_for
    {
        assert_eq!(*effect_kind, EffectKind::Attach);
        assert!(cards.contains(&new_host), "{cards:?}");
        runner
            .act(GameAction::SelectCards {
                cards: vec![new_host],
            })
            .expect("the new host is offered");
    }
    assert_eq!(
        attached_to(runner, aura),
        Some(AttachTarget::Object(new_host)),
        "reach guard: Aura Graft moved the Aura"
    );
}

/// Cast and resolve a one-target spell of P0's while something else waits below it.
fn respond(runner: &mut GameRunner, spell: ObjectId, mana: &[ManaType], target: ObjectId) {
    let waiting = runner.state().stack.len();
    cast_at(runner, P0, spell, mana, target);
    resolve_top(runner);
    assert_eq!(runner.state().stack.len(), waiting);
}

/// P0 responds with Clever Concealment on `aura` alone, and its host stays: a permanent takes
/// what is attached to it along (CR 702.26g), not what it is attached to.
fn phase_out_aura(runner: &mut GameRunner, concealment: ObjectId, aura: ObjectId, host: ObjectId) {
    respond(runner, concealment, &CLEVER_CONCEALMENT_MANA, aura);
    assert!(!runner.state().objects[&aura].is_phased_in());
    assert!(runner.state().objects[&host].is_phased_in());
    assert_eq!(attached_to(runner, aura), Some(AttachTarget::Object(host)));
}

/// P0 passes, and P1 destroys `victim` with Doom Blade while something else waits below it.
fn p1_destroys(runner: &mut GameRunner, doom_blade: ObjectId, victim: ObjectId) {
    let waiting = runner.state().stack.len();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    cast_at(runner, P1, doom_blade, &DOOM_BLADE_MANA, victim);
    resolve_top(runner);
    assert_eq!(zone(runner, victim), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), waiting);
}

fn attached_to(runner: &GameRunner, aura: ObjectId) -> Option<AttachTarget> {
    runner.state().objects[&aura].attached_to
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn incarnation(runner: &GameRunner, id: ObjectId) -> u64 {
    runner.state().objects[&id].incarnation
}

fn marked(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

/// Every damage event as (source, source incarnation, recipient, amount).
fn hits(events: &[GameEvent]) -> Vec<(ObjectId, Option<u64>, TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                source_incarnation,
                target,
                amount,
                ..
            } => Some((*source_id, *source_incarnation, target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

/// V1 + V16. CR 120.1 + CR 208.1: the enchanted creature deals damage equal to its own
/// power, and the pending trigger's preview already names it as the dealer.
#[test]
fn pain_for_all_host_deals_its_power_to_a_player() {
    let mut scenario = main_phase();
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let mut runner = scenario.build();
    pain_for_all_trigger(&mut runner, aura, giant, TargetRef::Player(P1));

    let entry = runner.state().stack.last().unwrap();
    let reach = stack_entry_node_reach(runner.state(), entry);
    assert_eq!(reach.len(), 1);
    assert_eq!(reach[0].acted_on, vec![TargetRef::Player(P1)]);
    assert_eq!(
        reach[0].damage_source.as_ref().map(|s| s.source_id),
        Some(giant),
        "the preview names the enchanted creature, not the Aura"
    );

    let giant_incarnation = incarnation(&runner, giant);
    let events = settle(&mut runner);
    assert_eq!(
        hits(&events),
        vec![(giant, Some(giant_incarnation), TargetRef::Player(P1), 3)]
    );
    assert_eq!(runner.life(P1), 17);
    assert_eq!(runner.life(P0), 20);
}

/// V2. CR 115.4: "any other target" is a creature, player, planeswalker or battle other
/// than the clause's subject, the enchanted creature.
#[test]
fn pain_for_all_other_target_excludes_the_host() {
    let mut scenario = main_phase();
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
    let slug = printed(&mut scenario, P1, "Catacomb Slug", Zone::Battlefield);
    let jace = printed(&mut scenario, P1, "Jace Beleren", Zone::Battlefield);
    let island = scenario.add_basic_land(P1, ManaColor::Blue);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let mut runner = scenario.build();

    let offered = pain_for_all_prompt(&mut runner, aura, giant);
    for legal in [
        TargetRef::Player(P0),
        TargetRef::Player(P1),
        TargetRef::Object(slug),
        TargetRef::Object(jace),
    ] {
        assert!(offered.contains(&legal), "{legal:?} missing: {offered:?}");
    }
    for illegal in [giant, aura, island] {
        assert!(
            !offered.contains(&TargetRef::Object(illegal)),
            "{illegal:?} offered: {offered:?}"
        );
    }

    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(slug)],
        })
        .expect("the opposing creature is legal");
    settle(&mut runner);
    assert_eq!(marked(&runner, slug), 3);
}

/// V3 + V4. CR 608.2h + CR 400.7 and the card's ruling: a host that left deals the
/// damage with the power it last had, also when a new object has its storage id.
#[test]
fn pain_for_all_departed_host_uses_its_last_known_power() {
    for (removal, mana, end_zone) in [
        ("Unsummon", ManaType::Blue, Zone::Hand),
        ("Cloudshift", ManaType::White, Zone::Battlefield),
    ] {
        let mut scenario = main_phase();
        let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
        let growth = printed(&mut scenario, P0, "Giant Growth", Zone::Hand);
        let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
        let removal_card = printed(&mut scenario, P0, removal, Zone::Hand);
        let mut runner = scenario.build();
        cast_at(&mut runner, P0, growth, &[ManaType::Green], giant);
        settle(&mut runner);
        pain_for_all_trigger(&mut runner, aura, giant, TargetRef::Player(P1));

        let first = incarnation(&runner, giant);
        respond(&mut runner, removal_card, &[mana], giant);
        assert_eq!(zone(&runner, giant), end_zone, "{removal}");
        assert_ne!(incarnation(&runner, giant), first, "{removal}");
        assert_eq!(zone(&runner, aura), Zone::Graveyard, "{removal}");

        let events = settle(&mut runner);
        assert_eq!(
            hits(&events),
            vec![(giant, Some(first), TargetRef::Player(P1), 6)],
            "{removal}"
        );
        assert_eq!(runner.life(P1), 14, "{removal}");
    }
}

/// V5. CR 608.2h: a live Aura's current host deals the damage.
#[test]
fn pain_for_all_moved_aura_uses_its_new_host() {
    let mut scenario = main_phase();
    let memnite = printed(&mut scenario, P0, "Memnite", Zone::Battlefield);
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let aura_graft = printed(&mut scenario, P0, "Aura Graft", Zone::Hand);
    let mut runner = scenario.build();
    pain_for_all_trigger(&mut runner, aura, memnite, TargetRef::Player(P1));
    graft(&mut runner, aura_graft, aura, giant);

    let giant_incarnation = incarnation(&runner, giant);
    let events = settle(&mut runner);
    assert_eq!(
        hits(&events),
        vec![(giant, Some(giant_incarnation), TargetRef::Player(P1), 3)]
    );
    assert_eq!(runner.life(P1), 17);
}

/// V6. CR 608.2h: with the Aura gone, the creature it was on still deals the damage.
/// CR 702.26b: a phased-out creature deals none, and the Aura doesn't deal it instead.
#[test]
fn pain_for_all_without_its_aura_and_with_a_phased_out_host() {
    for (response, mana, life) in [
        ("Naturalize", NATURALIZE_MANA, 17),
        ("Reality Ripple", [ManaType::Blue; 2], 20),
    ] {
        let mut scenario = main_phase();
        let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
        let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
        let answer = printed(&mut scenario, P0, response, Zone::Hand);
        let mut runner = scenario.build();
        pain_for_all_trigger(&mut runner, aura, giant, TargetRef::Player(P1));

        let host_leaves = response == "Reality Ripple";
        let target = if host_leaves { giant } else { aura };
        respond(&mut runner, answer, &mana, target);
        assert_eq!(
            runner.state().objects[&giant].is_phased_in(),
            !host_leaves,
            "{response}"
        );
        if !host_leaves {
            assert_eq!(zone(&runner, aura), Zone::Graveyard);
        }

        let entry = runner.state().stack.last().unwrap();
        let expected = if host_leaves {
            vec![]
        } else {
            vec![TargetRef::Player(P1)]
        };
        assert_eq!(
            stack_entry_node_reach(runner.state(), entry)[0].acted_on,
            expected,
            "{response}"
        );

        let events = settle(&mut runner);
        assert_eq!(runner.life(P1), life, "{response}");
        assert!(
            hits(&events).iter().all(|(source, ..)| *source == giant),
            "{response}: {events:?}"
        );
    }
}

/// What happens to Hill Giant after its Pain for All phased out.
#[derive(Clone, Copy, PartialEq)]
enum HostFate {
    Stays,
    Dies,
    IsBlinked,
}

/// CR 608.2h + CR 702.26b + CR 702.26i: with Pain for All phased out and its trigger waiting,
/// Hill Giant deals the damage as it is, or as it was when it left. CR 400.7: a Hill Giant that
/// returned is another object.
fn assert_host_of_a_phased_out_aura_deals_the_damage(fate: HostFate) {
    let mut scenario = main_phase();
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let concealment = printed(&mut scenario, P0, "Clever Concealment", Zone::Hand);
    let cloudshift = printed(&mut scenario, P0, "Cloudshift", Zone::Hand);
    let doom_blade = printed(&mut scenario, P1, "Doom Blade", Zone::Hand);
    let mut runner = scenario.build();
    pain_for_all_trigger(&mut runner, aura, giant, TargetRef::Player(P1));
    let first = incarnation(&runner, giant);

    phase_out_aura(&mut runner, concealment, aura, giant);
    match fate {
        HostFate::Stays => {}
        HostFate::Dies => p1_destroys(&mut runner, doom_blade, giant),
        HostFate::IsBlinked => {
            respond(&mut runner, cloudshift, &[ManaType::White], giant);
            assert_eq!(zone(&runner, giant), Zone::Battlefield);
        }
    }
    assert_eq!(
        incarnation(&runner, giant) == first,
        fate == HostFate::Stays
    );
    assert!(!runner.state().objects[&aura].is_phased_in());

    let entry = runner.state().stack.last().expect("the trigger waits");
    let reach = stack_entry_node_reach(runner.state(), entry);
    assert_eq!(reach[0].acted_on, vec![TargetRef::Player(P1)]);

    let events = settle(&mut runner);
    assert_eq!(
        hits(&events),
        vec![(giant, Some(first), TargetRef::Player(P1), 3)]
    );
    assert_eq!(runner.life(P1), 17);
}

#[test]
fn pain_for_all_phased_out_aura_keeps_its_live_host() {
    assert_host_of_a_phased_out_aura_deals_the_damage(HostFate::Stays);
}

#[test]
fn pain_for_all_phased_out_aura_keeps_a_host_that_died() {
    assert_host_of_a_phased_out_aura_deals_the_damage(HostFate::Dies);
}

#[test]
fn pain_for_all_phased_out_aura_keeps_the_host_that_left_not_the_one_that_returned() {
    assert_host_of_a_phased_out_aura_deals_the_damage(HostFate::IsBlinked);
}

/// V7. CR 608.2b: "other" is checked again on resolution against the current host.
#[test]
fn pain_for_all_target_that_became_the_host_is_illegal() {
    for grafted_onto_target in [true, false] {
        let mut scenario = main_phase();
        let memnite = printed(&mut scenario, P0, "Memnite", Zone::Battlefield);
        let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
        let drake = printed(&mut scenario, P0, "Wind Drake", Zone::Battlefield);
        let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
        let aura_graft = printed(&mut scenario, P0, "Aura Graft", Zone::Hand);
        let mut runner = scenario.build();
        pain_for_all_trigger(&mut runner, aura, memnite, TargetRef::Object(giant));
        let new_host = if grafted_onto_target { giant } else { drake };
        graft(&mut runner, aura_graft, aura, new_host);

        let events = settle(&mut runner);
        let expected = if grafted_onto_target { 0 } else { 2 };
        assert_eq!(marked(&runner, giant), expected, "{events:?}");
        assert_eq!(
            hits(&events).len(),
            usize::from(!grafted_onto_target),
            "{events:?}"
        );
    }
}

/// V7b. CR 608.2b + CR 608.2h: once the Aura has left, "other" and the dealer both read
/// the creature it was attached to as it left, not the one it entered on.
#[test]
fn pain_for_all_departed_aura_reads_one_host_for_target_and_dealer() {
    for grafted in [true, false] {
        let mut scenario = main_phase();
        let memnite = printed(&mut scenario, P0, "Memnite", Zone::Battlefield);
        let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
        let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
        let aura_graft = printed(&mut scenario, P0, "Aura Graft", Zone::Hand);
        let naturalize = printed(&mut scenario, P0, "Naturalize", Zone::Hand);
        let mut runner = scenario.build();
        pain_for_all_trigger(&mut runner, aura, memnite, TargetRef::Object(giant));
        if grafted {
            graft(&mut runner, aura_graft, aura, giant);
        }
        respond(&mut runner, naturalize, &NATURALIZE_MANA, aura);
        assert_eq!(zone(&runner, aura), Zone::Graveyard);

        let memnite_incarnation = incarnation(&runner, memnite);
        let events = settle(&mut runner);
        let expected = if grafted {
            vec![]
        } else {
            vec![(
                memnite,
                Some(memnite_incarnation),
                TargetRef::Object(giant),
                1,
            )]
        };
        assert_eq!(hits(&events), expected, "grafted: {grafted}");
        assert_eq!(marked(&runner, giant), u32::from(!grafted));
    }
}

/// Advance to P0's next upkeep, with its triggers on the stack or waiting to be ordered.
fn to_next_upkeep(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..64 {
        let state = runner.state();
        let ordering = matches!(state.waiting_for, WaitingFor::OrderTriggers { .. });
        if state.turn_number > turn
            && state.active_player == P0
            && state.phase == Phase::Upkeep
            && (ordering || !state.stack.is_empty())
        {
            return;
        }
        match state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attack");
            }
            ref other => panic!("unexpected prompt before the upkeep: {other:?}"),
        }
    }
    panic!("P0's next upkeep was not reached");
}

/// P0's Enslave on P1's `creature`, with Enslave's trigger on the stack at P0's next
/// upkeep. `extra` is put onto P0's battlefield and `responses` into P0's hand.
fn enslave_at_upkeep<const N: usize>(
    creature: &str,
    extra: Option<&str>,
    responses: [&str; N],
) -> (
    GameRunner,
    ObjectId,
    ObjectId,
    Option<ObjectId>,
    [ObjectId; N],
) {
    let mut scenario = main_phase();
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island", "Island", "Island"]);
    }
    let host = printed(&mut scenario, P1, creature, Zone::Battlefield);
    let extra = extra.map(|name| printed(&mut scenario, P0, name, Zone::Battlefield));
    let responses = responses.map(|name| printed(&mut scenario, P0, name, Zone::Hand));
    let enslave = printed(&mut scenario, P0, "Enslave", Zone::Hand);
    let mut runner = scenario.build();
    cast_at(&mut runner, P0, enslave, &ENSLAVE_MANA, host);
    settle(&mut runner);
    assert_eq!(
        attached_to(&runner, enslave),
        Some(AttachTarget::Object(host))
    );
    assert_eq!(runner.state().objects[&host].controller, P0);

    to_next_upkeep(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 20));
    (runner, enslave, host, extra, responses)
}

/// CR 108.3 + CR 608.2h: the pending Enslave trigger's forecast names this incarnation of
/// the host as the dealer, and the host's owner as the recipient.
#[track_caller]
fn assert_enslave_forecast(runner: &GameRunner, host: ObjectId, host_incarnation: u64) {
    let entry = runner.state().stack.last().unwrap();
    let reach = stack_entry_node_reach(runner.state(), entry);
    assert_eq!(reach.len(), 1);
    assert_eq!(reach[0].acted_on, vec![TargetRef::Player(P1)]);
    assert_eq!(
        reach[0]
            .damage_source
            .as_ref()
            .map(|dealer| (dealer.source_id, dealer.source_incarnation)),
        Some((host, Some(host_incarnation)))
    );
}

/// V8. CR 108.3 + CR 120.1: the enchanted creature deals the damage to its owner, so its
/// controller, Enslave's player, gets its lifelink (CR 702.15b).
#[test]
fn enslave_host_deals_damage_to_its_owner() {
    for (creature, controller_life) in [("Hill Giant", 20), ("Gifted Aetherborn", 21)] {
        let (mut runner, _, host, _, _) = enslave_at_upkeep(creature, None, []);
        let host_incarnation = incarnation(&runner, host);
        assert_enslave_forecast(&runner, host, host_incarnation);
        let events = settle(&mut runner);
        assert_eq!(
            hits(&events),
            vec![(host, Some(host_incarnation), TargetRef::Player(P1), 1)]
        );
        assert_eq!(runner.life(P1), 19);
        assert_eq!(runner.life(P0), controller_life, "{creature}");
    }
}

/// V8c. CR 608.2h: the dealer and "its owner" are the host that left.
#[test]
fn enslave_departed_host_still_damages_its_owner() {
    let (mut runner, enslave, giant, _, [unsummon]) =
        enslave_at_upkeep("Hill Giant", None, ["Unsummon"]);
    let first = incarnation(&runner, giant);
    respond(&mut runner, unsummon, &[ManaType::Blue], giant);
    assert_eq!(zone(&runner, giant), Zone::Hand);
    assert!(runner.state().players[1].hand.contains(&giant));
    assert_eq!(zone(&runner, enslave), Zone::Graveyard);
    assert_enslave_forecast(&runner, giant, first);

    let events = settle(&mut runner);
    assert_eq!(
        hits(&events),
        vec![(giant, Some(first), TargetRef::Player(P1), 1)]
    );
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 19));
}

/// CR 608.2h + CR 702.26i: the same when Enslave had phased out before its host left.
#[test]
fn enslave_phased_out_before_its_host_left_still_damages_its_owner() {
    let (mut runner, enslave, giant, _, [concealment, unsummon]) =
        enslave_at_upkeep("Hill Giant", None, ["Clever Concealment", "Unsummon"]);
    let first = incarnation(&runner, giant);
    phase_out_aura(&mut runner, concealment, enslave, giant);
    respond(&mut runner, unsummon, &[ManaType::Blue], giant);
    assert!(runner.state().players[1].hand.contains(&giant));
    assert!(!runner.state().objects[&enslave].is_phased_in());
    assert_enslave_forecast(&runner, giant, first);

    let events = settle(&mut runner);
    assert_eq!(
        hits(&events),
        vec![(giant, Some(first), TargetRef::Player(P1), 1)]
    );
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 19));
}

/// V8d. CR 608.2h: after Enslave moves, both are the new host's.
#[test]
fn enslave_moved_onto_another_creature_damages_that_creatures_owner() {
    let (mut runner, enslave, _, memnite, [aura_graft]) =
        enslave_at_upkeep("Hill Giant", Some("Memnite"), ["Aura Graft"]);
    let memnite = memnite.unwrap();
    graft(&mut runner, aura_graft, enslave, memnite);

    let memnite_incarnation = incarnation(&runner, memnite);
    let events = settle(&mut runner);
    assert_eq!(
        hits(&events),
        vec![(memnite, Some(memnite_incarnation), TargetRef::Player(P0), 1)]
    );
    assert_eq!((runner.life(P0), runner.life(P1)), (19, 20));
}

/// V8e. CR 603.3b: two Enslaves' triggers have the same text and different dealers, so
/// their controller chooses their order.
#[test]
fn enslave_triggers_with_different_hosts_are_ordered_by_their_controller() {
    let mut scenario = main_phase();
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island", "Island", "Island"]);
    }
    let hosts =
        ["Hill Giant", "Memnite"].map(|name| printed(&mut scenario, P1, name, Zone::Battlefield));
    let auras = [(); 2].map(|()| printed(&mut scenario, P0, "Enslave", Zone::Hand));
    let mut runner = scenario.build();
    for (aura, host) in auras.into_iter().zip(hosts) {
        cast_at(&mut runner, P0, aura, &ENSLAVE_MANA, host);
        settle(&mut runner);
        assert_eq!(attached_to(&runner, aura), Some(AttachTarget::Object(host)));
    }
    to_next_upkeep(&mut runner);
    let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for else {
        panic!(
            "expected the trigger order prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((*player, triggers.len()), (P0, 2));
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("the order is legal");
    let mut dealers: Vec<ObjectId> = hits(&settle(&mut runner))
        .into_iter()
        .map(|(source, ..)| source)
        .collect();
    dealers.sort();
    let mut expected = hosts.to_vec();
    expected.sort();
    assert_eq!(dealers, expected);
    assert_eq!(runner.life(P1), 18);
}

/// V9. CR 702.2b + CR 702.15b: Dizzying Gaze's damage has the enchanted creature's
/// deathtouch and lifelink.
#[test]
fn dizzying_gaze_host_deals_the_damage() {
    for (host_name, drake_zone, life) in [
        ("Gifted Aetherborn", Zone::Graveyard, 21),
        ("Memnite", Zone::Battlefield, 20),
    ] {
        let mut scenario = main_phase();
        let host = printed(&mut scenario, P0, host_name, Zone::Battlefield);
        let drake = printed(&mut scenario, P1, "Wind Drake", Zone::Battlefield);
        let gaze = printed(&mut scenario, P0, "Dizzying Gaze", Zone::Hand);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        cast_at(&mut runner, P0, gaze, &[ManaType::Red], host);
        settle(&mut runner);

        let host_incarnation = incarnation(&runner, host);
        let outcome = runner.activate(gaze, 0).target_object(drake).resolve();
        assert_eq!(
            hits(outcome.events()),
            vec![(host, Some(host_incarnation), TargetRef::Object(drake), 1)],
            "{host_name}"
        );
        assert_settled(&runner);
        assert_eq!(zone(&runner, drake), drake_zone, "{host_name}");
        assert_eq!(runner.life(P0), life, "{host_name}");
        if drake_zone == Zone::Battlefield {
            assert_eq!(marked(&runner, drake), 1);
        }
    }
}

/// Activate Dizzying Gaze at `target`, leaving the ability on the stack.
fn activate_gaze(runner: &mut GameRunner, gaze: ObjectId, target: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: gaze,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 activates Dizzying Gaze");
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the only flier is a legal target");
    }
    assert_eq!(runner.state().stack.len(), 1, "the ability waits");
}

/// What the ability on top of the stack is forecast to act on, the damage forecast for
/// `target`, and whether that damage kills it.
fn forecast(runner: &GameRunner, target: ObjectId) -> (Vec<TargetRef>, Option<u32>, bool) {
    let state = runner.state();
    let entry = state.stack.last().expect("a pending ability");
    let mut damage = CombatDamageForecast::new(state);
    let reach = damage.stack_reach(entry);
    assert_eq!(reach.len(), 1);
    let amount = reach[0].damage_to(&TargetRef::Object(target));
    let dies = amount
        .and_then(|amount| damage.stack_hit(entry.id, reach[0].damage_source, target, amount))
        .is_some_and(|hit| hit.kills(state, &state.objects[&target]));
    (reach[0].acted_on.clone(), amount, dies)
}

/// CR 702.26b + CR 702.26g + CR 120.1: with Hill Giant and its Dizzying Gaze phased out,
/// nothing deals the damage: none is forecast and none is dealt.
#[test]
fn dizzying_gaze_phased_out_host_forecasts_and_deals_nothing() {
    for phased_out in [false, true] {
        let mut scenario = main_phase();
        let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
        let flier = printed(&mut scenario, P1, "Flying Men", Zone::Battlefield);
        let gaze = printed(&mut scenario, P0, "Dizzying Gaze", Zone::Hand);
        let ripple = printed(&mut scenario, P0, "Reality Ripple", Zone::Hand);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        cast_at(&mut runner, P0, gaze, &[ManaType::Red], giant);
        settle(&mut runner);
        activate_gaze(&mut runner, gaze, flier);
        let target = TargetRef::Object(flier);
        assert_eq!(
            forecast(&runner, flier),
            (vec![target.clone()], Some(1), true),
            "the enchanted creature is there to deal 1"
        );

        if phased_out {
            respond(&mut runner, ripple, &[ManaType::Blue; 2], giant);
            for id in [giant, gaze] {
                assert!(!runner.state().objects[&id].is_phased_in());
            }
            assert_eq!(forecast(&runner, flier), (vec![], None, false));
        }

        let giant_incarnation = incarnation(&runner, giant);
        let events = settle(&mut runner);
        let (expected, end_zone) = if phased_out {
            (vec![], Zone::Battlefield)
        } else {
            (
                vec![(giant, Some(giant_incarnation), target, 1)],
                Zone::Graveyard,
            )
        };
        assert_eq!(hits(&events), expected, "phased out: {phased_out}");
        assert_eq!(zone(&runner, flier), end_zone, "phased out: {phased_out}");
    }
}

/// CR 608.2h + CR 702.26i: an activated ability's dealer is also the creature that was
/// enchanted when it died with Dizzying Gaze phased out.
#[test]
fn dizzying_gaze_phased_out_before_its_host_died_keeps_the_dealer() {
    let mut scenario = main_phase();
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
    let flier = printed(&mut scenario, P1, "Flying Men", Zone::Battlefield);
    let gaze = printed(&mut scenario, P0, "Dizzying Gaze", Zone::Hand);
    let concealment = printed(&mut scenario, P0, "Clever Concealment", Zone::Hand);
    let doom_blade = printed(&mut scenario, P1, "Doom Blade", Zone::Hand);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    cast_at(&mut runner, P0, gaze, &[ManaType::Red], giant);
    settle(&mut runner);
    activate_gaze(&mut runner, gaze, flier);
    let first = incarnation(&runner, giant);
    phase_out_aura(&mut runner, concealment, gaze, giant);
    p1_destroys(&mut runner, doom_blade, giant);

    let target = TargetRef::Object(flier);
    assert_eq!(
        forecast(&runner, flier),
        (vec![target.clone()], Some(1), true)
    );
    let events = settle(&mut runner);
    assert_eq!(hits(&events), vec![(giant, Some(first), target, 1)]);
    assert_eq!(zone(&runner, flier), Zone::Graveyard);
}

/// P1 responds to the one ability on the stack with Martyr's Cause, sacrificing `fodder` to
/// protect `protected` from `source`, and it resolves.
fn shield_from(
    runner: &mut GameRunner,
    cause: ObjectId,
    protected: ObjectId,
    fodder: ObjectId,
    source: ObjectId,
) {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner
        .act(GameAction::ActivateAbility {
            source_id: cause,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 activates Martyr's Cause");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(protected)),
        })
        .expect("any target includes a creature");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                player: P1,
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("P1 sacrifices the fodder");
    resolve_top_to_prompt(runner);
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the source choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert!(options.contains(&source), "{options:?}");
    runner
        .act(GameAction::ChooseDamageSource { source })
        .expect("the source is offered");
    assert_eq!(runner.state().stack.len(), 1, "the first ability waits");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 609.7a + CR 615.8 + CR 608.2h: Hill Giant, not Dizzying Gaze, is the damage's source,
/// so a shield for Hill Giant stops the forecast hit and the dealt one, and a shield for the
/// Aura stops neither. CR 400.7: a Hill Giant blinked after it was named still deals the
/// damage as the object that was named.
#[test]
fn dizzying_gaze_forecast_reads_a_shield_for_the_enchanted_creature() {
    for (label, shield, blinked, prevented) in [
        ("no shield", None, false, false),
        ("names Hill Giant", Some("Hill Giant"), false, true),
        (
            "names Hill Giant, then Hill Giant is blinked",
            Some("Hill Giant"),
            true,
            true,
        ),
        ("names Dizzying Gaze", Some("Dizzying Gaze"), false, false),
    ] {
        let mut scenario = main_phase();
        let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
        let gaze = printed(&mut scenario, P0, "Dizzying Gaze", Zone::Hand);
        let cloudshift = printed(&mut scenario, P0, "Cloudshift", Zone::Hand);
        let flier = printed(&mut scenario, P1, "Flying Men", Zone::Battlefield);
        let fodder = printed(&mut scenario, P1, "Memnite", Zone::Battlefield);
        let cause = scenario
            .add_enchantment_from_oracle(P1, "Martyr's Cause", MARTYRS_CAUSE)
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        cast_at(&mut runner, P0, gaze, &[ManaType::Red], giant);
        settle(&mut runner);
        activate_gaze(&mut runner, gaze, flier);
        let target = TargetRef::Object(flier);
        let lethal = (vec![target.clone()], Some(1), true);
        assert_eq!(forecast(&runner, flier), lethal, "{label}: before a shield");

        let giant_incarnation = incarnation(&runner, giant);
        if let Some(name) = shield {
            let source = [giant, gaze]
                .into_iter()
                .find(|id| runner.state().objects[id].name == name)
                .expect("the named source is on the battlefield");
            shield_from(&mut runner, cause, flier, fodder, source);
        }
        if blinked {
            respond(&mut runner, cloudshift, &[ManaType::White], giant);
            assert_eq!(zone(&runner, giant), Zone::Battlefield, "{label}");
            assert_ne!(incarnation(&runner, giant), giant_incarnation, "{label}");
        }

        let (expected_forecast, expected_hits, end_zone) = if prevented {
            ((vec![], None, false), vec![], Zone::Battlefield)
        } else {
            (
                lethal,
                vec![(giant, Some(giant_incarnation), target, 1)],
                Zone::Graveyard,
            )
        };
        assert_eq!(forecast(&runner, flier), expected_forecast, "{label}");

        let events = settle(&mut runner);
        assert_eq!(hits(&events), expected_hits, "{label}");
        assert_eq!(zone(&runner, flier), end_zone, "{label}");
        if prevented {
            assert_eq!(marked(&runner, flier), 0, "{label}");
        }
    }
}

/// V9b. CR 608.2h + CR 400.7: an activated ability's dealer is also the creature that
/// was enchanted, once it or the Aura has left.
#[test]
fn dizzying_gaze_departed_host_or_aura_keeps_the_dealer() {
    for (response, mana) in [
        ("Unsummon", &[ManaType::Blue][..]),
        ("Cloudshift", &[ManaType::White][..]),
        ("Naturalize", &NATURALIZE_MANA[..]),
    ] {
        let mut scenario = main_phase();
        let host = printed(&mut scenario, P0, "Gifted Aetherborn", Zone::Battlefield);
        let drake = printed(&mut scenario, P1, "Wind Drake", Zone::Battlefield);
        let gaze = printed(&mut scenario, P0, "Dizzying Gaze", Zone::Hand);
        let spell = printed(&mut scenario, P0, response, Zone::Hand);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        cast_at(&mut runner, P0, gaze, &[ManaType::Red], host);
        settle(&mut runner);
        let first = incarnation(&runner, host);
        activate_gaze(&mut runner, gaze, drake);
        let removed = if response == "Naturalize" { gaze } else { host };
        respond(&mut runner, spell, mana, removed);
        assert_eq!(zone(&runner, gaze), Zone::Graveyard, "{response}");
        assert_eq!(
            forecast(&runner, drake).0,
            vec![TargetRef::Object(drake)],
            "{response}"
        );

        let events = settle(&mut runner);
        assert_eq!(
            hits(&events),
            vec![(host, Some(first), TargetRef::Object(drake), 1)],
            "{response}"
        );
        assert_eq!(zone(&runner, drake), Zone::Graveyard, "{response}");
        assert_eq!(runner.life(P0), 21, "{response}");
    }
}

/// V10. CR 702.16b: the ability's source is the red Aura, so protection from red stops the
/// targeting and protection from black doesn't. CR 702.16e: the damage's source is the
/// creature, so protection from black prevents a black creature's damage only.
#[test]
fn pain_for_all_protection_reads_the_aura_for_targeting_and_the_host_for_damage() {
    for (host_name, damage) in [("Gifted Aetherborn", 0), ("Hill Giant", 3)] {
        let mut scenario = main_phase();
        let host = printed(&mut scenario, P0, host_name, Zone::Battlefield);
        let white_knight = printed(&mut scenario, P1, "White Knight", Zone::Battlefield);
        let silver_knight = printed(&mut scenario, P1, "Silver Knight", Zone::Battlefield);
        let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
        let mut runner = scenario.build();
        let offered = pain_for_all_prompt(&mut runner, aura, host);
        assert!(offered.contains(&TargetRef::Object(white_knight)));
        assert!(!offered.contains(&TargetRef::Object(silver_knight)));
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(white_knight)],
            })
            .expect("White Knight is a legal target");

        let events = settle(&mut runner);
        let dealt: u32 = hits(&events).iter().map(|(.., amount)| amount).sum();
        assert_eq!(dealt, damage, "{host_name}: {events:?}");
        let knight_zone = if damage == 0 {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(zone(&runner, white_knight), knight_zone, "{host_name}");
    }
}

/// V10. CR 702.90b: the host's infect turns the damage into poison.
#[test]
fn pain_for_all_infect_host_gives_poison() {
    let mut scenario = main_phase();
    let elf = printed(&mut scenario, P0, "Glistener Elf", Zone::Battlefield);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let mut runner = scenario.build();
    pain_for_all_trigger(&mut runner, aura, elf, TargetRef::Player(P1));
    settle(&mut runner);
    assert_eq!(runner.state().players[1].poison_counters, 1);
    assert_eq!(runner.life(P1), 20);
}

/// V11. The card's ruling: lethal damage to the enchanted creature still triggers the
/// last ability, which deals the damage it was dealt.
#[test]
fn pain_for_all_last_ability_triggers_on_lethal_damage() {
    let mut scenario = main_phase();
    let memnite = printed(&mut scenario, P0, "Memnite", Zone::Battlefield);
    let slug = printed(&mut scenario, P1, "Catacomb Slug", Zone::Battlefield);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let shock = printed(&mut scenario, P0, "Shock", Zone::Hand);
    let mut runner = scenario.build();
    pain_for_all_trigger(&mut runner, aura, memnite, TargetRef::Object(slug));
    settle(&mut runner);
    assert_eq!(runner.life(P1), 20);

    cast_at(&mut runner, P0, shock, &[ManaType::Red], memnite);
    let events = settle(&mut runner);
    assert_eq!(zone(&runner, memnite), Zone::Graveyard);
    assert!(
        hits(&events)
            .iter()
            .any(|(source, _, target, amount)| *source == memnite
                && *target == TargetRef::Player(P1)
                && *amount == 2),
        "{events:?}"
    );
    assert_eq!(runner.life(P1), 18);
}

/// V12. CR 616.1 + CR 614.1a: the damage event keeps its dealer across a replacement
/// ordering pause. Torbran adds 2 because the red Hill Giant is the source.
#[test]
fn pain_for_all_keeps_its_dealer_across_a_replacement_pause() {
    let mut scenario = main_phase();
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
    let furnace = printed(&mut scenario, P0, "Furnace of Rath", Zone::Battlefield);
    printed(
        &mut scenario,
        P0,
        "Torbran, Thane of Red Fell",
        Zone::Battlefield,
    );
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let mut runner = scenario.build();
    pain_for_all_trigger(&mut runner, aura, giant, TargetRef::Player(P1));
    let giant_incarnation = incarnation(&runner, giant);
    resolve_top(&mut runner);

    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the replacement order prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == furnace)
        .expect("Furnace of Rath applies");
    let events = runner
        .act(GameAction::ChooseReplacement { index })
        .expect("Furnace of Rath first")
        .events;
    assert_settled(&runner);
    assert_eq!(
        hits(&events),
        vec![(giant, Some(giant_incarnation), TargetRef::Player(P1), 8)],
        "3 doubled is 6, plus 2 is 8"
    );
    assert_eq!(runner.life(P1), 12);
}

/// V12b. CR 616.1 + CR 608.2h + CR 400.7: with several recipients, the share dealt after
/// a pause still comes from the departed host, not from the object it returned as.
///
/// No printed card has this clause: Pain for All is the nearest, and its enters ability
/// has one recipient.
#[test]
fn departed_host_deals_every_share_across_a_replacement_pause() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Battlefield);
    let furnace = printed(&mut scenario, P0, "Furnace of Rath", Zone::Battlefield);
    printed(
        &mut scenario,
        P0,
        "Torbran, Thane of Red Fell",
        Zone::Battlefield,
    );
    let cloudshift = printed(&mut scenario, P0, "Cloudshift", Zone::Hand);
    let mut aura = scenario.add_creature_to_hand(P0, "Shared Pain", 0, 0);
    aura.as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text_with_keywords(
            &["Enchant creature"],
            "Enchant creature\nWhen this Aura enters, enchanted creature deals 1 damage to each opponent.",
        );
    let aura = aura.id();
    let mut runner = scenario.build();
    cast_at(&mut runner, P0, aura, &[], giant);
    resolve_top(&mut runner);
    assert_eq!(runner.state().stack.len(), 1, "the enters trigger waits");
    let first = incarnation(&runner, giant);
    respond(&mut runner, cloudshift, &[ManaType::White], giant);
    assert_eq!(zone(&runner, giant), Zone::Battlefield);
    assert_ne!(incarnation(&runner, giant), first);

    let mut events = resolve_top_to_prompt(&mut runner);
    let mut pauses = 0;
    while let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for {
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == furnace)
            .expect("Furnace of Rath applies");
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("Furnace of Rath first")
                .events,
        );
        pauses += 1;
        assert!(pauses <= 2, "one prompt for each opponent at most");
    }
    assert!(pauses > 0, "reach guard: the damage paused");
    assert_settled(&runner);
    assert_eq!(
        hits(&events),
        vec![
            (giant, Some(first), TargetRef::Player(P1), 4),
            (giant, Some(first), TargetRef::Player(p2), 4),
        ],
        "1 doubled is 2, plus 2 is 4"
    );
}

/// V13b. CR 400.7: a returned host is a new object, not the enchanted creature, so the
/// trigger's target can be changed to it, and the departed host deals it damage.
#[test]
fn pain_for_all_can_be_bent_onto_its_returned_host() {
    let mut scenario = main_phase();
    let memnite = printed(&mut scenario, P0, "Memnite", Zone::Battlefield);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let cloudshift = printed(&mut scenario, P0, "Cloudshift", Zone::Hand);
    let bolt_bend = printed(&mut scenario, P0, "Bolt Bend", Zone::Hand);
    let mut runner = scenario.build();
    pain_for_all_trigger(&mut runner, aura, memnite, TargetRef::Object(bears));
    let trigger = runner.state().stack.last().unwrap().id;
    let first = incarnation(&runner, memnite);
    respond(&mut runner, cloudshift, &[ManaType::White], memnite);
    assert_ne!(incarnation(&runner, memnite), first);
    assert_eq!(zone(&runner, memnite), Zone::Battlefield);
    assert_eq!(zone(&runner, aura), Zone::Graveyard);

    cast_at(&mut runner, P0, bolt_bend, &BOLT_BEND_MANA, trigger);
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    let WaitingFor::RetargetChoice {
        legal_new_targets, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the retarget prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        legal_new_targets.contains(&TargetRef::Object(memnite)),
        "the returned creature is not the enchanted one: {legal_new_targets:?}"
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Object(memnite))],
        })
        .expect("the returned creature is a legal new target");

    let events = settle(&mut runner);
    assert_eq!(
        hits(&events),
        vec![(memnite, Some(first), TargetRef::Object(memnite), 1)]
    );
    assert_eq!(zone(&runner, memnite), Zone::Graveyard);
    assert_eq!(marked(&runner, bears), 0);
}
