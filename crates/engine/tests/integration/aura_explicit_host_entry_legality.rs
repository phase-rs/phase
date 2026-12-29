//! An Aura put onto the battlefield attached to a host the effect specifies.
//!
//! CR 303.4i: "If an effect attempts to put an Aura onto the battlefield
//! attached to either an object or player it can't legally enchant or an object
//! or player that is undefined, the Aura remains in its current zone, unless
//! that zone is the stack. In that case, the Aura is put into its owner's
//! graveyard instead of entering the battlefield. If the Aura is a token, it
//! isn't created." The entry never happens, so the Aura does not enter and then
//! die to CR 704.5m: there is no battlefield arrival and no departure event.
//!
//! Scope: these rows cover a specified host that is bound at the entry and that
//! the Aura can't legally enchant. The rule's undefined host (the named object
//! is gone, or is now a new object, CR 400.7) is not covered here: #11713. The
//! targeted "attached to that creature" / "attached to enchanted creature"
//! returns detect it; their rows are in `unfinished_business_attach_host.rs`.
//! The rows also pin that the Aura is judged as it would exist on the
//! battlefield (CR 614.12), with a specified host or with a chosen one.
//!
//! CR 303.4f: when the effect does NOT specify the object ("attached to
//! creatures you control", Storm Herald), the Aura's controller chooses a legal
//! one as it enters.
//!
//! Every card below is a real printed card loaded from the integration fixture
//! (verbatim Oracle text quoted beside each row). Grizzly Bears, Walking Corpse
//! and Forest are rules-text-free bodies used as hosts and fillers; Ornithopter
//! ("Flying") is a non-Equipment artifact.
//!
//! The `untargeted_pick_*` rows use a synthetic shape: an untargeted
//! resolution-time pick, outside any per-member iteration, whose
//! `forward_result` Attach sub names a context-reference host (`ParentTarget`
//! bound to an object). They are built from Storm Herald's parsed pick
//! ("return any number of Aura cards from your graveyard to the battlefield
//! attached to creatures you control") with the Attach host rewritten. Academy
//! Researchers ("When this creature enters, you may put an Aura card from your
//! hand onto the battlefield attached to this creature.") and Stormkeld
//! Curator ("When Stormkeld Curator enters, you may put any number of Aura
//! cards from your graveyard and/or hand onto the battlefield attached to
//! it.") print this shape, but their parse drops the host today, so no printed
//! card's parse reaches it outside an iteration. Liberated Livestock ("For
//! each of those tokens, you may put an Aura card from your hand and/or
//! graveyard onto the battlefield attached to it.") reaches the same seam
//! inside its per-token iteration; its end-to-end rows live in
//! `liberated_livestock_token_run.rs` and run on its parse.

use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::process_triggers;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::ability::{
    Effect, MultiTargetSpec, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, PendingContinuation, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::ResolutionFrame;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Pass priority until the stack is empty or a prompt other than priority is
/// open, collecting every event the passes emit.
fn pass_until_prompt(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is legal");
                events.extend(result.events);
            }
            _ => return,
        }
    }
    panic!(
        "priority never settled; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// Submit `action` through the public action path and keep its events.
fn act(runner: &mut GameRunner, action: GameAction, events: &mut Vec<GameEvent>) {
    let result = runner.act(action).expect("the prompt accepts the answer");
    events.extend(result.events);
}

/// Move `id` to `to` through the production zone-change pipeline (the request an
/// effect builds), collect triggers off its events, and keep the events.
fn move_and_trigger(runner: &mut GameRunner, id: ObjectId, to: Zone, events: &mut Vec<GameEvent>) {
    let mut moved = Vec::new();
    assert!(
        !move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::effect(id, to, id),
            &mut moved
        ),
        "the setup move must terminate"
    );
    assert_eq!(runner.state().objects[&id].zone, to, "the setup move lands");
    process_triggers(runner.state_mut(), &moved);
    events.extend(moved);
}

/// Answer the trigger's target prompt with `target`. The prompt is required,
/// so its presence is asserted, never assumed.
fn answer_target_prompt(runner: &mut GameRunner, target: TargetRef, events: &mut Vec<GameEvent>) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
        ),
        "the trigger asks for its target; waiting_for = {:?}",
        runner.state().waiting_for
    );
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(target),
        },
        events,
    );
    pass_until_prompt(runner, events);
}

/// Right after the trigger event: the trigger's target slot has exactly one
/// legal choice, so the trigger is put on the stack with it and no target
/// prompt opens.
fn assert_sole_target_chosen_without_prompt(runner: &GameRunner) {
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
        ),
        "a sole legal target opens no prompt; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert!(
        !runner.state().stack.is_empty(),
        "reach guard: the trigger is on the stack"
    );
}

/// Whether `events` hold a zone change of `id` into or out of the battlefield.
fn crossed_battlefield(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged { object_id, from, to, .. }
                if *object_id == id
                    && (*to == Zone::Battlefield || *from == Some(Zone::Battlefield))
        )
    })
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution must finish; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
}

fn mana(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect()
}

// ---------------------------------------------------------------------------
// The specified host is legality-checked before the Aura enters
// ---------------------------------------------------------------------------

/// Boonweaver Giant: "When this creature enters, you may search your graveyard,
/// hand, and/or library for an Aura card and put it onto the battlefield
/// attached to this creature. If you search your library this way, shuffle."
/// Wild Growth: "Enchant land / Whenever enchanted land is tapped for mana, its
/// controller adds an additional {G}." Pacifism: "Enchant creature / Enchanted
/// creature can't attack or block."
///
/// Returns the runner at the open search with the Giant's id and each named
/// Aura's id, in order.
fn boonweaver_search(
    auras: &[(&str, Zone)],
) -> (GameRunner, ObjectId, Vec<ObjectId>, Vec<GameEvent>) {
    let db = shared_card_db().expect("the Boonweaver rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_real_card(P0, "Boonweaver Giant", Zone::Hand, db);
    // A land on the battlefield, so Wild Growth has a legal host of its own:
    // the denial below is about the SPECIFIED host, not a missing one.
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let ids = auras
        .iter()
        .map(|(name, zone)| scenario.add_real_card(P0, name, *zone, db))
        .collect();
    let mut runner = scenario.build();
    let mut events = Vec::new();
    move_and_trigger(&mut runner, giant, Zone::Battlefield, &mut events);
    pass_until_prompt(&mut runner, &mut events);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "the Giant's ETB offers its \"you may\"; got {:?}",
        runner.state().waiting_for
    );
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
        &mut events,
    );
    search_every_zone(&mut runner, &mut events);
    (runner, giant, ids, events)
}

/// Chooses to search every listed zone (CR 608.2d).
fn search_every_zone(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseOneOfBranch { .. }
        ),
        "the zone choice must open; waiting_for = {:?}",
        runner.state().waiting_for
    );
    act(runner, GameAction::ChooseBranch { index: 0 }, events);
}

fn choose_search(runner: &mut GameRunner, pick: ObjectId, events: &mut Vec<GameEvent>) {
    let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "the search must open; waiting_for = {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        cards.contains(&pick),
        "the searched Aura must be offered; cards = {cards:?}"
    );
    act(
        runner,
        GameAction::SelectCards { cards: vec![pick] },
        events,
    );
    pass_until_prompt(runner, events);
}

/// CR 303.4i: Wild Growth can't enchant Boonweaver Giant (a creature), so the
/// Aura chosen from the hand stays in the hand. It never enters, so CR 704.5m
/// never sees it.
#[test]
fn boonweaver_wild_growth_stays_in_hand() {
    let (mut runner, giant, ids, mut events) = boonweaver_search(&[("Wild Growth", Zone::Hand)]);
    let wild_growth = ids[0];
    choose_search(&mut runner, wild_growth, &mut events);

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&wild_growth].zone,
        Zone::Hand,
        "CR 303.4i: the Aura remains in its current zone"
    );
    assert!(
        !crossed_battlefield(&events, wild_growth),
        "CR 303.4i: the entry does not happen at all"
    );
    assert!(
        runner.state().objects[&giant].attachments.is_empty(),
        "nothing is attached to the Giant"
    );
}

/// CR 303.4i: the same denial from the graveyard. The final zone equals the
/// zone CR 704.5m would also produce, so the discriminator is the event log: no
/// battlefield arrival and no departure.
#[test]
fn boonweaver_wild_growth_stays_in_graveyard() {
    let (mut runner, giant, ids, mut events) =
        boonweaver_search(&[("Wild Growth", Zone::Graveyard)]);
    let wild_growth = ids[0];
    choose_search(&mut runner, wild_growth, &mut events);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&wild_growth].zone, Zone::Graveyard);
    assert!(
        !crossed_battlefield(&events, wild_growth),
        "CR 303.4i: the Aura never enters, so it is never put into the graveyard from the battlefield"
    );
    assert!(runner.state().objects[&giant].attachments.is_empty());
}

/// Positive reach guard for the two denials: with Wild Growth also present, the
/// chosen Pacifism (a legal Aura for the Giant) enters attached to it, and Wild
/// Growth is untouched.
#[test]
fn boonweaver_pacifism_enters_attached() {
    let (mut runner, giant, ids, mut events) =
        boonweaver_search(&[("Pacifism", Zone::Graveyard), ("Wild Growth", Zone::Hand)]);
    let (pacifism, wild_growth) = (ids[0], ids[1]);
    choose_search(&mut runner, pacifism, &mut events);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&pacifism].attached_to,
        Some(AttachTarget::Object(giant)),
        "CR 303.4i: a legal specified host is delivered"
    );
    assert_eq!(runner.state().objects[&wild_growth].zone, Zone::Hand);
}

/// Bitterheart Witch: "Deathtouch / When this creature dies, you may search your
/// library for a Curse card, put it onto the battlefield attached to target
/// player, then shuffle." Curse of Shallow Graves: "Enchant player / Whenever a
/// player attacks enchanted player with one or more creatures, that attacking
/// player may create a tapped 2/2 black Zombie creature token."
///
/// A legal player host is delivered: the denial does not refuse player hosts.
#[test]
fn bitterheart_witch_curse_enters_attached_to_target_player() {
    let db = shared_card_db().expect("the Witch row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let witch = scenario.add_real_card(P0, "Bitterheart Witch", Zone::Battlefield, db);
    let curse = scenario.add_real_card(P0, "Curse of Shallow Graves", Zone::Library, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    move_and_trigger(&mut runner, witch, Zone::Graveyard, &mut events);
    pass_until_prompt(&mut runner, &mut events);
    // Both players are legal targets, so the trigger asks.
    answer_target_prompt(&mut runner, TargetRef::Player(P1), &mut events);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "the Witch's dies trigger offers its \"you may\"; got {:?}",
        runner.state().waiting_for
    );
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
        &mut events,
    );
    choose_search(&mut runner, curse, &mut events);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&curse].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(P1)),
        "the Curse enters attached to the target player"
    );
}

/// Gift of Immortality: "Enchant creature / When enchanted creature dies, return
/// that card to the battlefield under its owner's control. Return this card to
/// the battlefield attached to that creature at the beginning of the next end
/// step." Mother of Runes: "{T}: Target creature you control gains protection
/// from the color of your choice until end of turn."
///
/// Returns the runner with the creature returned and the delayed reattach
/// installed; `protect` gives the returned creature protection from white
/// first (Gift is white, CR 702.16c).
fn gift_board(protect: bool) -> (GameRunner, ObjectId, ObjectId) {
    let db = shared_card_db().expect("the Gift rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let gift = scenario.add_real_card(P0, "Gift of Immortality", Zone::Battlefield, db);
    let mother = scenario.add_real_card(P0, "Mother of Runes", Zone::Battlefield, db);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), gift, bears);
    let mut events = Vec::new();
    move_and_trigger(&mut runner, bears, Zone::Graveyard, &mut events);
    pass_until_prompt(&mut runner, &mut events);
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "the dies trigger returns the enchanted creature"
    );
    assert_eq!(runner.state().objects[&gift].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "the end-step reattach is installed"
    );
    if protect {
        let outcome = runner.activate(mother, 0).target_object(bears).resolve();
        assert!(
            matches!(outcome.final_waiting_for(), WaitingFor::NamedChoice { .. }),
            "Mother of Runes asks for a color; got {:?}",
            outcome.final_waiting_for()
        );
        runner
            .act(GameAction::ChooseOption {
                choice: "White".into(),
            })
            .expect("choose white");
        assert_settled(&runner);
        assert!(
            runner.state().objects[&bears].has_keyword(
                &engine::types::keywords::Keyword::Protection(
                    engine::types::keywords::ProtectionTarget::Color(
                        engine::types::mana::ManaColor::White
                    )
                )
            ),
            "the returned creature has protection from white"
        );
    }
    (runner, gift, bears)
}

/// Advance into the end step and resolve what triggers there, collecting events.
fn run_end_step(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..8 {
        events.extend(runner.advance_to_phase_collecting_events(Phase::End));
        match &runner.state().waiting_for {
            // CR 508.1: no attack is declared on the way to the end step.
            WaitingFor::DeclareAttackers { .. } => act(
                runner,
                GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                &mut events,
            ),
            _ if runner.state().phase == Phase::End => break,
            other => panic!("advancing to the end step stalled at {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::End);
    pass_until_prompt(runner, &mut events);
    events
}

/// CR 303.4i + CR 702.16c: the returned creature has protection from white, so
/// it can't be enchanted by the white Gift: the reattach leaves Gift in the
/// graveyard without it ever entering (at no point is there an entry for
/// CR 704.5m to undo).
#[test]
fn gift_of_immortality_denied_entry_emits_no_zone_change_events() {
    let (mut runner, gift, _bears) = gift_board(true);
    let events = run_end_step(&mut runner);

    assert!(
        runner.state().delayed_triggers.is_empty(),
        "reach guard: the delayed reattach fired"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved { source_id, .. } if *source_id == gift
        )),
        "reach guard: the reattach resolved"
    );
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&gift].zone, Zone::Graveyard);
    assert!(
        !crossed_battlefield(&events, gift),
        "CR 303.4i: Gift never enters, so it never leaves the battlefield either"
    );
}

/// Paired positive: without protection the same reattach delivers Gift to the
/// returned creature.
#[test]
fn gift_of_immortality_reattaches_to_unprotected_host() {
    let (mut runner, gift, bears) = gift_board(false);
    let _ = run_end_step(&mut runner);

    assert!(runner.state().delayed_triggers.is_empty());
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&gift].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&gift].attached_to,
        Some(AttachTarget::Object(bears))
    );
}

/// Radiant Grace // Radiant Restraints, front: "Enchant creature / Enchanted
/// creature gets +1/+0 and has vigilance. / When enchanted creature dies, return
/// this card to the battlefield transformed under your control attached to
/// target opponent."; back: "Enchant player / Creatures enchanted player
/// controls enter tapped."
///
/// CR 614.12 + CR 712.11a: the host is judged against the permanent as it will
/// exist on the battlefield, Radiant Restraints' "Enchant player", not the face
/// it is leaving ("Enchant creature", which a player can't satisfy).
///
/// RESOLVER-level row: the card's own parsed return ability is resolved through
/// the production resolver, zone pipeline and delivery. Trigger collection is
/// bypassed only because the dies trigger is never collected at this commit
/// (a pre-existing defect, not claimed here), so this row is not end to end.
#[test]
fn radiant_grace_return_ability_resolves_attached_to_opponent() {
    let db = shared_card_db().expect("the Radiant Grace row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let grace = scenario.add_real_card(P0, "Radiant Grace", Zone::Graveyard, db);
    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&grace].back_face.is_some(),
        "the row must exercise the real double-faced card"
    );
    let face = db
        .get_face_by_name("Radiant Grace")
        .expect("Radiant Grace is in the fixture");
    let def = face.triggers[0]
        .execute
        .as_deref()
        .expect("the dies trigger executes the return");
    assert!(
        matches!(
            def.effect.as_ref(),
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                enter_transformed: true,
                ..
            }
        ),
        "reach guard: the parsed ability returns the card transformed"
    );
    let mut resolved = engine::game::ability_utils::build_resolved_from_def(def, grace, P0);
    let attach = resolved
        .sub_ability
        .as_deref_mut()
        .expect("the return forwards into its Attach sub");
    assert!(matches!(&attach.effect, Effect::Attach { .. }));
    // "attached to target opponent": the parser puts the host slot on the
    // Attach sub; the trigger would announce the only opponent.
    attach.targets = vec![TargetRef::Player(P1)];
    let mut events = resolve_pick(&mut runner, &resolved);
    pass_until_prompt(&mut runner, &mut events);

    assert_settled(&runner);
    assert!(
        crossed_battlefield(&events, grace),
        "reach guard: Radiant Grace entered the battlefield"
    );
    let returned = &runner.state().objects[&grace];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(returned.transformed, "CR 712.11a: it returns transformed");
    assert_eq!(returned.name, "Radiant Restraints");
    assert_eq!(
        returned.attached_to,
        Some(AttachTarget::Player(P1)),
        "CR 303.4i: the opponent is a legal host for Radiant Restraints"
    );
}

/// Vengeful Strangler // Strangling Grasp, front: "This creature can't block. /
/// When this creature dies, return it to the battlefield transformed under your
/// control attached to target creature or planeswalker an opponent controls.";
/// back: "Enchant creature or planeswalker an opponent controls / At the
/// beginning of your upkeep, enchanted permanent's controller sacrifices a
/// nonland permanent of their choice, then that player loses 1 life." Control
/// Magic: "Enchant creature / You control enchanted creature."
///
/// `stolen`: P1 owns the Strangler and P0 controls it through Control Magic, so
/// it returns "under your control" (P0) while its owner is P1.
fn strangler_returns(stolen: bool) {
    let db = shared_card_db().expect("the Strangler rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let owner = if stolen { P1 } else { P0 };
    let strangler = scenario.add_real_card(owner, "Vengeful Strangler", Zone::Battlefield, db);
    // Added while the Strangler is the only creature, so Control Magic's setup
    // entry has a single legal host (CR 303.4f) and never pauses.
    let control_magic =
        stolen.then(|| scenario.add_real_card(P0, "Control Magic", Zone::Battlefield, db));
    let victim = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    if let Some(control_magic) = control_magic {
        attach_to(runner.state_mut(), control_magic, strangler);
        engine::game::layers::flush_layers(runner.state_mut());
        assert_eq!(
            runner.state().objects[&strangler].controller,
            P0,
            "reach guard: Control Magic gives P0 the Strangler"
        );
    }
    let mut events = Vec::new();
    move_and_trigger(&mut runner, strangler, Zone::Graveyard, &mut events);
    // The opponent's Grizzly Bears is the only creature or planeswalker an
    // opponent controls.
    assert_sole_target_chosen_without_prompt(&runner);
    pass_until_prompt(&mut runner, &mut events);

    assert_settled(&runner);
    let grasp = &runner.state().objects[&strangler];
    assert_eq!(grasp.zone, Zone::Battlefield);
    assert!(grasp.transformed);
    assert_eq!(grasp.name, "Strangling Grasp");
    assert_eq!(
        grasp.controller, P0,
        "CR 110.2a: it returns under the trigger controller's control"
    );
    assert_eq!(
        grasp.attached_to,
        Some(AttachTarget::Object(victim)),
        "no-regression: the transformed return attaches to the targeted creature (Strangling Grasp's Enchant line is not parsed at this commit, pre-existing D3)"
    );
}

#[test]
fn vengeful_strangler_attaches_for_owner() {
    strangler_returns(false);
}

#[test]
fn vengeful_strangler_attaches_for_thief() {
    strangler_returns(true);
}

/// Craving of Yeenoghu: "Enchant creature you control / Enchanted creature gets
/// +3/+2, has haste, and attacks each combat if able. / {R}: Return Craving of
/// Yeenoghu from your graveyard to the battlefield attached to target creature
/// you control. Craving of Yeenoghu perpetually gains "Enchanted creature gets
/// -1/-1." Activate only as a sorcery."
///
/// The controller-relative enchant filter is read for the Aura's controller.
#[test]
fn craving_of_yeenoghu_returns_attached_to_own_creature() {
    let db = shared_card_db().expect("the Craving row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let craving = scenario.add_real_card(P0, "Craving of Yeenoghu", Zone::Graveyard, db);
    scenario.with_mana_pool(P0, mana(&[ManaType::Red]));
    let mut runner = scenario.build();
    runner.activate(craving, 0).target_object(bears).resolve();

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&craving].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&craving].attached_to,
        Some(AttachTarget::Object(bears))
    );
}

/// Magnetic Snuffler: "When this creature enters, return target Equipment card
/// from your graveyard to the battlefield attached to this creature. / Whenever
/// you sacrifice an artifact, put a +1/+1 counter on this creature."
/// Bonesplitter: "Equipped creature gets +2/+0. / Equip {1}"
///
/// A non-Aura entrant with a specified host is not an Aura entry at all.
#[test]
fn magnetic_snuffler_equipment_enters_attached() {
    let db = shared_card_db().expect("the Snuffler row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let snuffler = scenario.add_real_card(P0, "Magnetic Snuffler", Zone::Hand, db);
    let bonesplitter = scenario.add_real_card(P0, "Bonesplitter", Zone::Graveyard, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    move_and_trigger(&mut runner, snuffler, Zone::Battlefield, &mut events);
    // Bonesplitter is the only Equipment card in the graveyard.
    assert_sole_target_chosen_without_prompt(&runner);
    pass_until_prompt(&mut runner, &mut events);

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&bonesplitter].zone,
        Zone::Battlefield
    );
    assert_eq!(
        runner.state().objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(snuffler))
    );
}

/// Runed Crown: "When this Equipment enters, you may search your library, hand,
/// and/or graveyard for a Rune card and put it onto the battlefield attached to
/// this Equipment. If you search your library this way, shuffle. / Equipped
/// creature gets +1/+1. / Equip {2}". Rune of Might: "Enchant permanent / When
/// this Aura enters, draw a card. / As long as enchanted permanent is a
/// creature, it gets +1/+1 and has trample. / As long as enchanted permanent is
/// an Equipment, it has "Equipped creature gets +1/+1 and has trample.""
///
/// The enchant filter is evaluated against a non-creature host.
#[test]
fn runed_crown_rune_of_might_enters_attached_to_equipment() {
    let db = shared_card_db().expect("the Runed Crown row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crown = scenario.add_real_card(P0, "Runed Crown", Zone::Hand, db);
    let rune = scenario.add_real_card(P0, "Rune of Might", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    move_and_trigger(&mut runner, crown, Zone::Battlefield, &mut events);
    pass_until_prompt(&mut runner, &mut events);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "the Crown's ETB offers its \"you may\"; got {:?}",
        runner.state().waiting_for
    );
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
        &mut events,
    );
    search_every_zone(&mut runner, &mut events);
    choose_search(&mut runner, rune, &mut events);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&rune].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&rune].attached_to,
        Some(AttachTarget::Object(crown))
    );
}

// ---------------------------------------------------------------------------
// The untargeted resolution-time pick
// ---------------------------------------------------------------------------

/// Storm Herald: "Haste / When this creature enters, return any number of Aura
/// cards from your graveyard to the battlefield attached to creatures you
/// control. Exile those Auras at the beginning of your next end step. If those
/// Auras would leave the battlefield, exile them instead of putting them
/// anywhere else."
///
/// Plays the Herald with `bodies` on P0's battlefield and `aura` in P0's
/// graveyard, announces `bodies[0]` where the trigger asks for a creature, and
/// stops at the zone choice. Returns the runner, the body ids, the Aura id and
/// the events so far.
fn storm_herald_pick(
    bodies: &[(&str, bool)],
    aura: &str,
) -> (
    GameRunner,
    ObjectId,
    Vec<ObjectId>,
    ObjectId,
    Vec<GameEvent>,
) {
    let db = shared_card_db().expect("the Storm Herald rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ids: Vec<_> = bodies
        .iter()
        .map(|(name, _)| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let aura = scenario.add_real_card(P0, aura, Zone::Graveyard, db);
    let herald = scenario.add_real_card(P0, "Storm Herald", Zone::Hand, db);
    let mut runner = scenario.build();
    for (id, (_, tapped)) in ids.iter().zip(bodies) {
        runner.state_mut().objects.get_mut(id).expect("body").tapped = *tapped;
    }
    let bodies = ids;
    let mut events = Vec::new();
    move_and_trigger(&mut runner, herald, Zone::Battlefield, &mut events);
    pass_until_prompt(&mut runner, &mut events);
    // The parsed trigger announces one creature for its Attach host (the
    // pre-existing `storm herald` misparse); the Herald and `bodies` are all
    // legal, so it asks.
    answer_target_prompt(&mut runner, TargetRef::Object(bodies[0]), &mut events);
    let WaitingFor::EffectZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "Storm Herald's pick pauses for the zone choice; waiting_for = {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        cards.contains(&aura),
        "the Aura is offered; cards = {cards:?}"
    );
    (runner, herald, bodies, aura, events)
}

/// Every attach host a continuation frame on the resolution stack carries.
fn parked_hosts(runner: &GameRunner) -> Vec<AttachTarget> {
    runner
        .state()
        .resolution_stack
        .iter()
        .filter_map(|frame| match frame {
            ResolutionFrame::AbilityContinuation(frame) => frame.pending.search_attach_host,
            ResolutionFrame::RepeatFor(_)
            | ResolutionFrame::RepeatUntil(_)
            | ResolutionFrame::RepeatedOptionalPayment(_)
            | ResolutionFrame::ChangeZone(_)
            | ResolutionFrame::BatchDelivery(_)
            | ResolutionFrame::CounterMoves(_)
            | ResolutionFrame::CounterRemovals(_)
            | ResolutionFrame::CounterAdditions(_)
            | ResolutionFrame::CopyToken(_)
            | ResolutionFrame::DebugCardEntries(_)
            | ResolutionFrame::EachPlayerCopyChosen(_)
            | ResolutionFrame::ChooseOneOf(_)
            | ResolutionFrame::VoteBallot(_)
            | ResolutionFrame::PerPlayerZoneChoice(_)
            | ResolutionFrame::PerCategoryZoneChoice(_)
            | ResolutionFrame::OptionalEffect(_)
            | ResolutionFrame::CoinFlip(_)
            | ResolutionFrame::DieRoll(_)
            | ResolutionFrame::Proliferate(_)
            | ResolutionFrame::MultiDraw(_)
            | ResolutionFrame::Discard(_)
            | ResolutionFrame::ConniveReentry(_)
            | ResolutionFrame::LifeTotalAssignment(_)
            | ResolutionFrame::SpellResolution(_)
            | ResolutionFrame::MutateMerge(_)
            | ResolutionFrame::CipherEncode(_)
            | ResolutionFrame::EntryAttackSeat(_)
            | ResolutionFrame::UnlessCompletion(_)
            | ResolutionFrame::PostReplacement(_) => None,
        })
        .collect()
}

/// CR 303.4f: Storm Herald does not specify which creature, so no host is
/// delivered to its pick: the controller chooses one as the Aura enters, and the
/// returned Aura is exiled at the end step.
#[test]
fn storm_herald_returned_aura_attached_to_own_creature_and_exiled_at_end_step() {
    let (mut runner, herald, bodies, pacifism, mut events) =
        storm_herald_pick(&[("Grizzly Bears", false)], "Pacifism");
    assert!(
        parked_hosts(&runner).is_empty(),
        "a described host (\"creatures you control\") is never parked as a specified one"
    );
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![pacifism],
        },
        &mut events,
    );
    let WaitingFor::ReturnAsAuraTarget { legal_targets, .. } = &runner.state().waiting_for else {
        panic!(
            "CR 303.4f: the controller chooses the host; waiting_for = {:?}",
            runner.state().waiting_for
        );
    };
    assert!(legal_targets.contains(&TargetRef::Object(herald)));
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(herald)),
        },
        &mut events,
    );
    pass_until_prompt(&mut runner, &mut events);
    assert_settled(&runner);
    let aura = &runner.state().objects[&pacifism];
    assert_eq!(aura.zone, Zone::Battlefield);
    let Some(AttachTarget::Object(host)) = aura.attached_to else {
        panic!(
            "the Aura is attached to an object; got {:?}",
            aura.attached_to
        );
    };
    assert!(
        [herald, bodies[0]].contains(&host) && runner.state().objects[&host].controller == P0,
        "attached to a creature P0 controls"
    );

    let _ = run_end_step(&mut runner);
    assert_eq!(
        runner.state().objects[&pacifism].zone,
        Zone::Exile,
        "those Auras are exiled at the beginning of the next end step"
    );
}

/// CR 303.4f + Storm Herald's ruling ("If an Aura can't be attached to a
/// creature you control, you can't return it to the battlefield."): Entangling
/// Vines ("Enchant tapped creature / Enchanted creature doesn't untap during its
/// controller's untap step.") can enchant only the tapped creature, not the
/// untapped one the trigger announced, and still returns attached to it.
#[test]
fn storm_herald_aura_fitting_only_another_creature_is_still_returned() {
    let (mut runner, _herald, bodies, vines, mut events) = storm_herald_pick(
        &[("Grizzly Bears", false), ("Walking Corpse", true)],
        "Entangling Vines",
    );
    let corpse = bodies[1];
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![vines] },
        &mut events,
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "the tapped creature is the Vines' only legal host"
    );
    pass_until_prompt(&mut runner, &mut events);
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&vines].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&vines].attached_to,
        Some(AttachTarget::Object(corpse))
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), .. }
                if *object_id == vines
        )),
        "the Vines stay on the battlefield"
    );
}

/// Last Voyage of the _____: "When this enchantment enters, you may put a name
/// sticker on it, then it becomes an Aura with enchant creature. Return a
/// creature card from your graveyard to the battlefield and attach this Aura to
/// it. / Enchanted creature gets +2/+0 for each name sticker on this Aura with
/// seven or fewer letters. / When this Aura leaves the battlefield, sacrifice
/// enchanted creature."
///
/// The returned creature card is not an Aura: it simply returns.
#[test]
fn last_voyage_returns_the_creature_card() {
    let db = shared_card_db().expect("the Last Voyage row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let voyage = scenario.add_real_card(P0, "Last Voyage of the _____", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    move_and_trigger(&mut runner, voyage, Zone::Battlefield, &mut events);
    for _ in 0..8 {
        pass_until_prompt(&mut runner, &mut events);
        match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => act(
                &mut runner,
                GameAction::DecideOptionalEffect { accept: false },
                &mut events,
            ),
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(cards.contains(&bears));
                act(
                    &mut runner,
                    GameAction::SelectCards { cards: vec![bears] },
                    &mut events,
                );
            }
            WaitingFor::ReturnAsAuraTarget { .. } => {
                panic!("a creature entrant has no Aura host question")
            }
            _ => break,
        }
    }
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "the creature card returns"
    );
}

/// The Invincible Iron Man (back face of Tony Stark // The Invincible Iron Man):
/// "Flying, haste / At the beginning of combat on your turn, you may put an
/// artifact card from your hand onto the battlefield. If it's an Equipment,
/// attach it to The Invincible Iron Man." Ornithopter: "Flying".
///
/// A non-Equipment artifact enters unattached.
#[test]
fn invincible_iron_man_put_artifact_enters_unattached() {
    let db = shared_card_db().expect("the Iron Man row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "The Invincible Iron Man", Zone::Battlefield, db);
    let ornithopter = scenario.add_real_card(P0, "Ornithopter", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut events = runner.advance_to_phase_collecting_events(Phase::BeginCombat);
    for _ in 0..8 {
        pass_until_prompt(&mut runner, &mut events);
        match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => act(
                &mut runner,
                GameAction::DecideOptionalEffect { accept: true },
                &mut events,
            ),
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(cards.contains(&ornithopter));
                act(
                    &mut runner,
                    GameAction::SelectCards {
                        cards: vec![ornithopter],
                    },
                    &mut events,
                );
            }
            _ => break,
        }
    }
    assert_eq!(runner.state().objects[&ornithopter].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&ornithopter].attached_to, None);
}

// ---------------------------------------------------------------------------
// Synthetic shape: a specified (context-reference) host on a standalone
// untargeted pick. Printed on Academy Researchers and Stormkeld Curator, whose
// parse drops the host today; Liberated Livestock reaches the same seam inside
// its per-token iteration (its rows live in `liberated_livestock_token_run.rs`
// and run on its parse).
// ---------------------------------------------------------------------------

/// How the synthetic pick's Attach sub names its host.
#[derive(Clone, Copy)]
enum PickHost {
    /// A context reference bound to `host` (the shape Livestock's "attached to
    /// it" lowers to): the effect specifies the host (CR 303.4i).
    Specified,
    /// Storm Herald's own described host ("creatures you control"), with the
    /// Attach sub's slot bound to `host` as its trigger announces it.
    Described,
}

/// The synthetic pick, built from Storm Herald's parsed pick. `max` is the
/// number of cards it may choose (`None`: exactly one).
fn synthetic_pick(
    source: ObjectId,
    host: ObjectId,
    kind: PickHost,
    max: Option<usize>,
) -> ResolvedAbility {
    let db = shared_card_db().expect("the synthetic pick needs the integration card fixture");
    let face = db
        .get_face_by_name("Storm Herald")
        .expect("Storm Herald is in the fixture");
    let mut def = face.triggers[0]
        .execute
        .as_deref()
        .expect("Storm Herald's ETB executes")
        .clone();
    def.multi_target =
        max.map(|max| MultiTargetSpec::up_to(QuantityExpr::Fixed { value: max as i32 }));
    let attach = def
        .sub_ability
        .as_deref_mut()
        .expect("the pick forwards into its Attach sub");
    assert!(matches!(attach.effect.as_ref(), Effect::Attach { .. }));
    attach.sub_ability = None;
    if let (PickHost::Specified, Effect::Attach { target, .. }) = (kind, attach.effect.as_mut()) {
        *target = TargetFilter::ParentTarget;
    }
    let mut resolved = engine::game::ability_utils::build_resolved_from_def(&def, source, P0);
    resolved
        .sub_ability
        .as_deref_mut()
        .expect("resolved Attach sub")
        .targets = vec![TargetRef::Object(host)];
    resolved
}

/// Board for the synthetic rows: Storm Herald (as the inert source object),
/// Grizzly Bears (the host) and Walking Corpse (a second legal creature host, so
/// an unspecified entry has to ask), plus `graveyard` Auras and a Forest.
struct PickBoard {
    runner: GameRunner,
    source: ObjectId,
    host: ObjectId,
    other: ObjectId,
    auras: Vec<ObjectId>,
}

fn pick_board(graveyard: &[&str]) -> PickBoard {
    let db = shared_card_db().expect("the synthetic rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Storm Herald", Zone::Exile, db);
    let host = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let other = scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let auras = graveyard
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db))
        .collect();
    PickBoard {
        runner: scenario.build(),
        source,
        host,
        other,
        auras,
    }
}

fn resolve_pick(runner: &mut GameRunner, ability: &ResolvedAbility) -> Vec<GameEvent> {
    let mut events = Vec::new();
    engine::game::effects::resolve_ability_chain(runner.state_mut(), ability, &mut events, 0)
        .expect("the pick resolves");
    events
}

/// The frame parked for the paused pick: the one whose head carries the pick's
/// forwarded-result marker.
fn pick_frame_host(runner: &GameRunner, source: ObjectId) -> Option<Option<AttachTarget>> {
    runner
        .state()
        .resolution_stack
        .iter()
        .find_map(|frame| match frame {
            ResolutionFrame::AbilityContinuation(frame)
                if frame
                    .pending
                    .chain
                    .context
                    .pending_forwarded_zone_result
                    .as_ref()
                    .is_some_and(|marker| marker.producer == source) =>
            {
                Some(frame.pending.search_attach_host)
            }
            ResolutionFrame::AbilityContinuation(_) => None,
            ResolutionFrame::RepeatFor(_)
            | ResolutionFrame::RepeatUntil(_)
            | ResolutionFrame::RepeatedOptionalPayment(_)
            | ResolutionFrame::ChangeZone(_)
            | ResolutionFrame::BatchDelivery(_)
            | ResolutionFrame::CounterMoves(_)
            | ResolutionFrame::CounterRemovals(_)
            | ResolutionFrame::CounterAdditions(_)
            | ResolutionFrame::CopyToken(_)
            | ResolutionFrame::DebugCardEntries(_)
            | ResolutionFrame::EachPlayerCopyChosen(_)
            | ResolutionFrame::ChooseOneOf(_)
            | ResolutionFrame::VoteBallot(_)
            | ResolutionFrame::PerPlayerZoneChoice(_)
            | ResolutionFrame::PerCategoryZoneChoice(_)
            | ResolutionFrame::OptionalEffect(_)
            | ResolutionFrame::CoinFlip(_)
            | ResolutionFrame::DieRoll(_)
            | ResolutionFrame::Proliferate(_)
            | ResolutionFrame::MultiDraw(_)
            | ResolutionFrame::Discard(_)
            | ResolutionFrame::ConniveReentry(_)
            | ResolutionFrame::LifeTotalAssignment(_)
            | ResolutionFrame::SpellResolution(_)
            | ResolutionFrame::MutateMerge(_)
            | ResolutionFrame::CipherEncode(_)
            | ResolutionFrame::EntryAttackSeat(_)
            | ResolutionFrame::UnlessCompletion(_)
            | ResolutionFrame::PostReplacement(_) => None,
        })
}

/// CR 303.4i: the single-eligible shortcut delivers the specified host, so
/// Pacifism enters attached to it with no host prompt, although a second legal
/// creature is present.
#[test]
fn untargeted_pick_shortcut_delivers_determined_host() {
    let PickBoard {
        mut runner,
        source,
        host,
        auras,
        ..
    } = pick_board(&["Pacifism"]);
    let pick = synthetic_pick(source, host, PickHost::Specified, None);
    let mut events = resolve_pick(&mut runner, &pick);
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. } | WaitingFor::EffectZoneChoice { .. }
        ),
        "the specified host leaves nothing to ask; waiting_for = {:?}",
        runner.state().waiting_for
    );
    pass_until_prompt(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&auras[0]].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&auras[0]].attached_to,
        Some(AttachTarget::Object(host))
    );
}

/// CR 303.4i: Wild Growth ("Enchant land") can't enchant the specified
/// creature, so it stays in the graveyard with no entry, although the Forest
/// would be a legal host for an unspecified entry.
#[test]
fn untargeted_pick_shortcut_denies_illegal_host() {
    let PickBoard {
        mut runner,
        source,
        host,
        auras,
        ..
    } = pick_board(&["Wild Growth"]);
    let pick = synthetic_pick(source, host, PickHost::Specified, None);
    let mut events = resolve_pick(&mut runner, &pick);
    pass_until_prompt(&mut runner, &mut events);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved { source_id, .. } if *source_id == source
        )),
        "reach guard: the pick resolved"
    );
    assert_eq!(runner.state().objects[&auras[0]].zone, Zone::Graveyard);
    assert!(
        !crossed_battlefield(&events, auras[0]),
        "CR 303.4i: the Aura never enters"
    );
}

/// CR 303.4f: a described host ("creatures you control") is not specified even
/// when the Attach sub's slot is bound, so the controller is asked.
#[test]
fn untargeted_pick_described_host_delivers_none() {
    let PickBoard {
        mut runner,
        source,
        host,
        auras,
        ..
    } = pick_board(&["Pacifism"]);
    let pick = synthetic_pick(source, host, PickHost::Described, None);
    let _ = resolve_pick(&mut runner, &pick);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "CR 303.4f: two legal hosts and none specified; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&auras[0]].zone, Zone::Battlefield);
}

/// The multi-candidate pause parks the specified host on the pick's own
/// continuation frame (a serialized field, so it survives a save), and the
/// answer consumes it: the chosen Aura enters attached with no host prompt.
#[test]
fn untargeted_pick_pause_owns_frame_and_answer_consumes_host() {
    let PickBoard {
        mut runner,
        source,
        host,
        auras,
        ..
    } = pick_board(&["Pacifism", "Pacifism"]);
    let pick = synthetic_pick(source, host, PickHost::Specified, None);
    let _ = resolve_pick(&mut runner, &pick);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "two candidates pause the pick; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        pick_frame_host(&runner, source),
        Some(Some(AttachTarget::Object(host))),
        "the pick's own frame carries the specified host"
    );

    // The host is state-held: it survives an actual encode/decode.
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the paused pick saves");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the paused pick decodes")
        .into_game_state()
        .expect("the paused pick restores");
    let mut runner = GameRunner::from_state(restored);
    assert_eq!(
        pick_frame_host(&runner, source),
        Some(Some(AttachTarget::Object(host)))
    );

    let mut events = Vec::new();
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![auras[0]],
        },
        &mut events,
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "the specified host leaves no host prompt"
    );
    pass_until_prompt(&mut runner, &mut events);
    assert_eq!(runner.state().objects[&auras[0]].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&auras[0]].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert_eq!(runner.state().objects[&auras[1]].zone, Zone::Graveyard);
    assert!(
        parked_hosts(&runner).is_empty(),
        "the answer consumed the carrier"
    );
}

/// Choosing two cards takes the staged batch delivery: both enter attached to
/// the specified host.
#[test]
fn untargeted_pick_pause_batch_attaches_every_chosen_aura() {
    let PickBoard {
        mut runner,
        source,
        host,
        auras,
        ..
    } = pick_board(&["Pacifism", "Pacifism"]);
    let pick = synthetic_pick(source, host, PickHost::Specified, Some(2));
    let _ = resolve_pick(&mut runner, &pick);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { .. }
    ));
    let mut events = Vec::new();
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: auras.clone(),
        },
        &mut events,
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ReturnAsAuraTarget { .. }
    ));
    pass_until_prompt(&mut runner, &mut events);
    for aura in &auras {
        assert_eq!(runner.state().objects[aura].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[aura].attached_to,
            Some(AttachTarget::Object(host))
        );
    }
    assert!(parked_hosts(&runner).is_empty());
}

/// Reach guard for the pause rows: a described host parks nothing and the
/// answer asks the controller (CR 303.4f).
#[test]
fn untargeted_pick_pause_described_host_parks_nothing() {
    let PickBoard {
        mut runner,
        source,
        host,
        auras,
        ..
    } = pick_board(&["Pacifism", "Pacifism"]);
    let pick = synthetic_pick(source, host, PickHost::Described, None);
    let _ = resolve_pick(&mut runner, &pick);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { .. }
    ));
    assert!(parked_hosts(&runner).is_empty());
    let mut events = Vec::new();
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![auras[0]],
        },
        &mut events,
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "CR 303.4f: no host was specified; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// Parks an outer continuation frame that carries `outer_host`, as another
/// authority's host (a search continuation) would, beneath the pick.
fn park_outer_host(runner: &mut GameRunner, source: ObjectId, outer_host: ObjectId) {
    let placeholder = ResolvedAbility::new(
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
        vec![],
        source,
        P0,
    );
    let mut outer = PendingContinuation::new(Box::new(placeholder), runner.state());
    outer.search_attach_host = Some(AttachTarget::Object(outer_host));
    runner.state_mut().park_ability_continuation(outer);
}

/// Multi-authority: an outer frame carrying another host is never merged with
/// the paused pick, so the answer delivers the pick's own host, never the outer
/// one.
#[test]
fn untargeted_pick_beside_outer_host_uses_its_own_host() {
    let PickBoard {
        mut runner,
        source,
        host,
        other,
        auras,
    } = pick_board(&["Pacifism", "Pacifism"]);
    park_outer_host(&mut runner, source, other);
    let pick = synthetic_pick(source, host, PickHost::Specified, None);
    let _ = resolve_pick(&mut runner, &pick);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { .. }
    ));
    assert_eq!(
        pick_frame_host(&runner, source),
        Some(Some(AttachTarget::Object(host))),
        "the pick's own frame holds the pick's host"
    );
    assert!(
        parked_hosts(&runner).contains(&AttachTarget::Object(other)),
        "the outer frame keeps its own host"
    );
    let mut events = Vec::new();
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![auras[0]],
        },
        &mut events,
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::ReturnAsAuraTarget { .. }
    ));
    pass_until_prompt(&mut runner, &mut events);
    assert_eq!(
        runner.state().objects[&auras[0]].attached_to,
        Some(AttachTarget::Object(host))
    );
}

/// Multi-authority, no host of its own: the paused pick does not inherit the
/// outer frame's host. CR 303.4f asks the controller.
#[test]
fn untargeted_pick_without_host_beside_outer_host_is_not_given_it() {
    let PickBoard {
        mut runner,
        source,
        host,
        other,
        auras,
    } = pick_board(&["Pacifism", "Pacifism"]);
    park_outer_host(&mut runner, source, other);
    let pick = synthetic_pick(source, host, PickHost::Described, None);
    let _ = resolve_pick(&mut runner, &pick);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { .. }
    ));
    assert_eq!(
        pick_frame_host(&runner, source),
        Some(None),
        "the pick parks its own host-free frame"
    );
    let mut events = Vec::new();
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![auras[0]],
        },
        &mut events,
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "CR 303.4f: the outer host is not this pick's; waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        parked_hosts(&runner),
        vec![AttachTarget::Object(other)],
        "the outer frame keeps its own host after the answer"
    );
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(host)),
        },
        &mut events,
    );
    pass_until_prompt(&mut runner, &mut events);
    assert_eq!(
        runner.state().objects[&auras[0]].attached_to,
        Some(AttachTarget::Object(host))
    );
}

// ---------------------------------------------------------------------------
// CR 614.12: the Aura is judged as it would exist on the battlefield
// ---------------------------------------------------------------------------
//
// Iridescent Drake: "Flying / When this creature enters, put target Aura card
// from a graveyard onto the battlefield under your control attached to this
// creature." Its parse drops "attached to this creature", so its entry reaches
// the CR 303.4f consult with no host; the Drake is the sole creature, so it is
// the only possible host.
//
// Encroaching Mycosynth: "Nonland permanents you control are artifacts in
// addition to their other types. The same is true for permanent spells you
// control and nonland permanent cards you own that aren't on the battlefield."
// Mycosynth Lattice: "All permanents are artifacts in addition to their other
// types. / All cards that aren't on the battlefield, spells, and permanents are
// colorless. / Players may spend mana as though it were mana of any color."
// March of the Machines: "Each noncreature artifact is an artifact creature
// with power and toughness each equal to its mana value. (Equipment that's a
// creature can't equip a creature.)"
// Tower of the Magistrate: "{T}: Add {C}. / {1}, {T}: Target creature gains
// protection from artifacts until end of turn."
// Pacifism: "Enchant creature / Enchanted creature can't attack or block."

/// The extra permanent a projection row puts on the battlefield under P0.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Extra {
    /// Nothing more.
    Nothing,
    /// Tower of the Magistrate, used on the host while the trigger is on the
    /// stack, and one mana to activate it.
    TowerOnTheHost,
    /// March of the Machines.
    March,
}

/// Tower of the Magistrate's protection ability (index 1, after its mana
/// ability).
const TOWER_PROTECTION: usize = 1;

/// Activate Tower of the Magistrate on `creature` through the public action
/// path and resolve only that ability, leaving anything below it on the stack.
/// The `{1}` comes from P0's pool.
fn tower_protects(
    runner: &mut GameRunner,
    tower: ObjectId,
    creature: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    let below = runner.state().stack.len();
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: tower,
            ability_index: TOWER_PROTECTION,
            payment_mode: CastPaymentMode::Auto,
        },
        events,
    );
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => act(
                runner,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(creature)),
                },
                events,
            ),
            WaitingFor::ManaPayment { .. } => act(runner, GameAction::PassPriority, events),
            WaitingFor::Priority { .. } => break,
            other => panic!("the Tower activation stalled at {other:?}"),
        }
    }
    assert_eq!(
        runner.state().stack.len(),
        below + 1,
        "reach guard: the Tower ability is on the stack above the trigger"
    );
    for _ in 0..8 {
        if runner.state().stack.len() == below {
            break;
        }
        act(runner, GameAction::PassPriority, events);
    }
    assert_eq!(
        runner.state().stack.len(),
        below,
        "the Tower ability resolved"
    );
    assert!(
        has_protection(runner, creature),
        "reach guard: the creature has protection from artifacts"
    );
}

/// Put `extra` on the battlefield under P0; the Tower's id when it is the Tower.
fn add_extra(scenario: &mut GameScenario, extra: Extra) -> Option<ObjectId> {
    let db = shared_card_db().expect("the projection rows need the integration card fixture");
    match extra {
        Extra::Nothing => None,
        Extra::TowerOnTheHost => {
            scenario.with_mana_pool(P0, mana(&[ManaType::Colorless]));
            Some(scenario.add_real_card(P0, "Tower of the Magistrate", Zone::Battlefield, db))
        }
        Extra::March => {
            scenario.add_real_card(P0, "March of the Machines", Zone::Battlefield, db);
            None
        }
    }
}

fn has_protection(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .keywords
        .iter()
        .any(|keyword| matches!(keyword, Keyword::Protection(_)))
}

fn has_core_type(runner: &GameRunner, id: ObjectId, core_type: CoreType) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&core_type)
}

/// Whether `events` hold a `GameEvent::Attached` for `id`.
fn attached_event(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::Attached { attachment_id, .. } if *attachment_id == id
        )
    })
}

fn resolved_from(events: &[GameEvent], source: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved { source_id, .. } if *source_id == source
        )
    })
}

/// Iridescent Drake enters (P0) with Pacifism in P1's graveyard, Encroaching
/// Mycosynth on the battlefield under `mycosynth_controller`, and `extra`. The
/// Drake's trigger is put on the stack with Pacifism as its target; with
/// [`Extra::TowerOnTheHost`], the Tower ability then resolves on the Drake.
struct DrakeBoard {
    runner: GameRunner,
    drake: ObjectId,
    pacifism: ObjectId,
    mycosynth: ObjectId,
    events: Vec<GameEvent>,
}

fn drake_board(mycosynth_controller: PlayerId, extra: Extra) -> DrakeBoard {
    let db = shared_card_db().expect("the Drake rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mycosynth = scenario.add_real_card(
        mycosynth_controller,
        "Encroaching Mycosynth",
        Zone::Battlefield,
        db,
    );
    let tower = add_extra(&mut scenario, extra);
    let drake = scenario.add_real_card(P0, "Iridescent Drake", Zone::Hand, db);
    let pacifism = scenario.add_real_card(P1, "Pacifism", Zone::Graveyard, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    move_and_trigger(&mut runner, drake, Zone::Battlefield, &mut events);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(pacifism)),
            },
            &mut events,
        );
    }
    assert!(
        !runner.state().stack.is_empty(),
        "reach guard: the Drake's trigger is on the stack"
    );
    if let Some(tower) = tower {
        tower_protects(&mut runner, tower, drake, &mut events);
    }
    DrakeBoard {
        runner,
        drake,
        pacifism,
        mycosynth,
        events,
    }
}

/// CR 614.12 + CR 303.4f: P1's Encroaching Mycosynth makes P1's graveyard
/// Pacifism an artifact, but not the Pacifism that enters under P0's control.
/// The Drake has protection from artifacts, yet Pacifism as it would exist on
/// the battlefield can enchant it, so it enters attached.
#[test]
fn drake_aura_judged_under_entering_controller_enters_attached() {
    let DrakeBoard {
        mut runner,
        drake,
        pacifism,
        mut events,
        ..
    } = drake_board(P1, Extra::TowerOnTheHost);
    assert!(
        has_core_type(&runner, pacifism, CoreType::Artifact),
        "reach guard: P1's Mycosynth makes P1's graveyard Pacifism an artifact"
    );
    pass_until_prompt(&mut runner, &mut events);

    assert_settled(&runner);
    let entered = &runner.state().objects[&pacifism];
    assert_eq!(entered.zone, Zone::Battlefield);
    assert_eq!(
        entered.attached_to,
        Some(AttachTarget::Object(drake)),
        "CR 614.12: Pacifism under P0 is not an artifact, so the protected Drake is a legal host"
    );
    assert_eq!(
        entered.controller, P0,
        "it enters under the Drake's controller"
    );
    assert!(
        attached_event(&events, pacifism),
        "CR 614.12: the entry's attach is judged on the entrant, not on the stored artifact card"
    );
}

/// CR 614.12 + CR 303.4g: P0's Encroaching Mycosynth does not touch P1's
/// graveyard Pacifism, but the Pacifism that would enter under P0 is an
/// artifact, and the Drake (the only creature) has protection from artifacts.
/// No legal host: Pacifism stays in P1's graveyard and never enters.
#[test]
fn drake_aura_artifact_as_it_enters_stays_in_graveyard() {
    let DrakeBoard {
        mut runner,
        drake,
        pacifism,
        mut events,
        ..
    } = drake_board(P0, Extra::TowerOnTheHost);
    assert!(
        !has_core_type(&runner, pacifism, CoreType::Artifact),
        "reach guard: P0's Mycosynth does not make P1's card an artifact"
    );
    pass_until_prompt(&mut runner, &mut events);

    assert!(
        resolved_from(&events, drake),
        "reach guard: the Drake's trigger resolved"
    );
    assert_settled(&runner);
    let stayed = &runner.state().objects[&pacifism];
    assert_eq!(stayed.zone, Zone::Graveyard);
    assert_eq!(stayed.owner, P1, "it stays in its owner's graveyard");
    assert!(
        !crossed_battlefield(&events, pacifism),
        "CR 303.4g: the entry does not happen"
    );
    assert!(runner.state().objects[&drake].attachments.is_empty());
}

/// CR 303.4d + CR 303.4g: with P0's Encroaching Mycosynth and March of the
/// Machines, the Pacifism that would enter under P0 is an artifact creature, and
/// an Aura that's also a creature can't enchant anything. It stays in P1's
/// graveyard, although several creatures are on the battlefield.
#[test]
fn drake_aura_creature_as_it_enters_stays_in_graveyard() {
    let DrakeBoard {
        mut runner,
        drake,
        pacifism,
        mycosynth,
        mut events,
        ..
    } = drake_board(P0, Extra::March);
    assert!(
        !has_core_type(&runner, pacifism, CoreType::Creature),
        "reach guard: the graveyard Pacifism is not a creature"
    );
    assert!(
        has_core_type(&runner, mycosynth, CoreType::Creature),
        "reach guard: March and Mycosynth both apply on the battlefield"
    );
    pass_until_prompt(&mut runner, &mut events);

    assert!(
        resolved_from(&events, drake),
        "reach guard: the Drake's trigger resolved"
    );
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Graveyard);
    assert!(
        !crossed_battlefield(&events, pacifism),
        "CR 303.4d: the creature Aura has no legal host, so the entry does not happen"
    );
    assert!(runner.state().objects[&drake].attachments.is_empty());
}

/// Boonweaver Giant (text above `boonweaver_search`) enters with Mycosynth
/// Lattice on the battlefield, Pacifism in P0's hand, and `extra`; there are no
/// lands (with March, the Lattice would make them 0/0 creatures). With
/// [`Extra::TowerOnTheHost`], the Giant has protection from artifacts by the
/// time its trigger resolves. Returns at the open search.
fn lattice_giant(extra: Extra) -> (GameRunner, ObjectId, ObjectId, Vec<GameEvent>) {
    let db = shared_card_db().expect("the Lattice rows need the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lattice = scenario.add_real_card(P0, "Mycosynth Lattice", Zone::Battlefield, db);
    let tower = add_extra(&mut scenario, extra);
    let giant = scenario.add_real_card(P0, "Boonweaver Giant", Zone::Hand, db);
    let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    move_and_trigger(&mut runner, giant, Zone::Battlefield, &mut events);
    assert!(
        !runner.state().stack.is_empty(),
        "reach guard: the Giant's trigger is on the stack"
    );
    if let Some(tower) = tower {
        tower_protects(&mut runner, tower, giant, &mut events);
    }
    assert!(
        !has_core_type(&runner, pacifism, CoreType::Artifact),
        "reach guard: the Lattice does not make a card in hand an artifact"
    );
    if extra == Extra::March {
        assert!(
            has_core_type(&runner, lattice, CoreType::Creature),
            "reach guard: March makes the Lattice a creature"
        );
    }
    pass_until_prompt(&mut runner, &mut events);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "the Giant's ETB offers its \"you may\"; got {:?}",
        runner.state().waiting_for
    );
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
        &mut events,
    );
    search_every_zone(&mut runner, &mut events);
    (runner, giant, pacifism, events)
}

/// CR 614.12 + CR 303.4i: the Lattice makes the Pacifism that would enter an
/// artifact, so it can't legally enchant the specified host, a Giant with
/// protection from artifacts. The Pacifism in hand is not an artifact, so a read
/// of the hand card would deliver it. It stays in the hand.
#[test]
fn boonweaver_aura_artifact_as_it_enters_stays_in_hand() {
    let (mut runner, giant, pacifism, mut events) = lattice_giant(Extra::TowerOnTheHost);
    choose_search(&mut runner, pacifism, &mut events);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Hand);
    assert!(
        !crossed_battlefield(&events, pacifism),
        "CR 303.4i: the entry does not happen"
    );
    assert!(runner.state().objects[&giant].attachments.is_empty());
}

/// Positive pair: without the protection, the projected (artifact) Pacifism is
/// a legal Aura for the Giant and enters attached.
#[test]
fn boonweaver_aura_artifact_as_it_enters_attaches_to_unprotected_giant() {
    let (mut runner, giant, pacifism, mut events) = lattice_giant(Extra::Nothing);
    choose_search(&mut runner, pacifism, &mut events);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&pacifism].attached_to,
        Some(AttachTarget::Object(giant))
    );
}

/// CR 303.4d + CR 303.4i: with the Lattice and March of the Machines, the
/// Pacifism that would enter is an artifact creature, which can't enchant
/// anything, so it can't legally enchant the specified host. It stays in hand.
#[test]
fn boonweaver_aura_creature_as_it_enters_stays_in_hand() {
    let (mut runner, giant, pacifism, mut events) = lattice_giant(Extra::March);
    assert!(
        !has_core_type(&runner, pacifism, CoreType::Creature),
        "reach guard: the Pacifism in hand is not a creature"
    );
    choose_search(&mut runner, pacifism, &mut events);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Hand);
    assert!(
        !crossed_battlefield(&events, pacifism),
        "CR 303.4d: the creature Aura can't enchant the Giant, so the entry does not happen"
    );
    assert!(runner.state().objects[&giant].attachments.is_empty());
}

/// Soul Summons: "Manifest the top card of your library. (Put it onto the
/// battlefield face down as a 2/2 creature. Turn it face up any time for its
/// mana cost if it's a creature card.)"
///
/// CR 701.40a + CR 708.2a + CR 614.12: a manifested Pacifism enters as a
/// face-down 2/2 creature with no subtypes. It is not an Aura as it would
/// enter, so it needs no host and enters although no creature is on the
/// battlefield.
#[test]
fn manifested_aura_card_enters_face_down_without_a_host() {
    let db = shared_card_db().expect("the Soul Summons row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::White, ManaType::Colorless]));
    let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db);
    let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Library, db);
    let mut runner = scenario.build();
    let outcome = runner.cast(summons).resolve();
    let mut events = outcome.events().to_vec();
    pass_until_prompt(&mut runner, &mut events);

    assert!(
        resolved_from(&events, summons),
        "reach guard: Soul Summons resolved"
    );
    assert_settled(&runner);
    let manifested = &runner.state().objects[&pacifism];
    assert_eq!(
        manifested.zone,
        Zone::Battlefield,
        "CR 708.2a: the face-down permanent is not an Aura, so it needs no host"
    );
    assert!(manifested.face_down, "it is manifested face down");
    assert_eq!(manifested.attached_to, None);
}

/// Open the Vaults: "Return all artifact and enchantment cards from all
/// graveyards to the battlefield under their owners' control. (Auras with
/// nothing to enchant remain in graveyards.)" Grizzly Bears has no rules text.
///
/// CR 614.12 + CR 303.4f: Encroaching Mycosynth and Pacifism return in one
/// event. Mycosynth's effect does not "already exist" as Pacifism enters, so
/// Pacifism is not an artifact then and the protected Bears (the only creature)
/// are a legal host: it enters attached, and the attach is judged as the consult
/// judged it, so a `GameEvent::Attached` is emitted. Once both are on the
/// battlefield, Pacifism is an artifact, so CR 704.5m + CR 702.16c put it into
/// P0's graveyard.
///
/// The members are delivered in `ObjectId` iteration order, not graveyard
/// order. The setup asserts Mycosynth comes first, and the event log shows
/// Mycosynth is on the battlefield when Pacifism's entry is judged.
#[test]
fn open_the_vaults_aura_judged_on_the_pre_event_board() {
    let db = shared_card_db().expect("the Open the Vaults row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless]));
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let tower = scenario.add_real_card(P0, "Tower of the Magistrate", Zone::Battlefield, db);
    let vaults = scenario.add_real_card(P0, "Open the Vaults", Zone::Hand, db);
    let mycosynth = scenario.add_real_card(P0, "Encroaching Mycosynth", Zone::Graveyard, db);
    let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Graveyard, db);
    let mut runner = scenario.build();
    let order: Vec<ObjectId> = runner
        .state()
        .objects
        .keys()
        .copied()
        .filter(|id| *id == mycosynth || *id == pacifism)
        .collect();
    assert_eq!(
        order,
        vec![mycosynth, pacifism],
        "precondition: Mycosynth is delivered before Pacifism"
    );
    let mut events = Vec::new();
    tower_protects(&mut runner, tower, bears, &mut events);
    for kind in [
        ManaType::White,
        ManaType::White,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
    let outcome = runner.cast(vaults).resolve();
    events.extend(outcome.events().iter().cloned());
    pass_until_prompt(&mut runner, &mut events);

    assert_settled(&runner);
    let entered_at = |id: ObjectId| {
        events.iter().position(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == id
            )
        })
    };
    let mycosynth_at = entered_at(mycosynth).expect("reach guard: Mycosynth returned");
    let pacifism_at = entered_at(pacifism)
        .expect("CR 614.12: Pacifism is judged before Mycosynth's effect exists, so it enters");
    assert!(
        mycosynth_at < pacifism_at,
        "reach guard: Mycosynth is on the battlefield before Pacifism's entry"
    );
    assert!(crossed_battlefield(&events, pacifism));
    assert!(
        attached_event(&events, pacifism),
        "CR 614.12: the entry attaches as the consult judged it, before Mycosynth's effect applies"
    );
    assert_eq!(
        runner.state().objects[&pacifism].zone,
        Zone::Graveyard,
        "CR 704.5m: the artifact Pacifism can't stay on a creature with protection from artifacts"
    );
    assert!(runner.state().objects[&bears].attachments.is_empty());
}

/// Nomad Mythmaker: "{W}, {T}: Put target Aura card from a graveyard onto the
/// battlefield under your control attached to a creature you control."
///
/// CR 614.12 + CR 303.4f: P1's Encroaching Mycosynth makes P1's graveyard
/// Pacifism an artifact, and P0's Grizzly Bears have protection from artifacts.
/// The Pacifism that enters under P0 is not an artifact, so both P0 creatures
/// are legal hosts: P0 is asked, chooses the Bears, and Pacifism enters
/// attached to them. P1 controls no creature, so the offer does not depend on
/// the "you control" restriction.
///
/// Revert-failing assertion (consult judged on the stored card): the
/// `ReturnAsAuraTarget` offer. Judged on the graveyard artifact, the Bears are
/// excluded and Mythmaker is attached as the sole host, with no prompt.
#[test]
fn nomad_mythmaker_offer_and_answer_agree_on_the_entrant() {
    let db = shared_card_db().expect("the Mythmaker row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless]));
    let mythmaker = scenario.add_real_card(P0, "Nomad Mythmaker", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let tower = scenario.add_real_card(P0, "Tower of the Magistrate", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Encroaching Mycosynth", Zone::Battlefield, db);
    let pacifism = scenario.add_real_card(P1, "Pacifism", Zone::Graveyard, db);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    tower_protects(&mut runner, tower, bears, &mut events);
    // The {W} is added only after the Tower's {1} is paid, so the Auto payment
    // cannot spend it there.
    let _ = runner.state_mut().add_mana_to_pool(
        P0,
        ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
    );
    assert!(
        has_core_type(&runner, pacifism, CoreType::Artifact),
        "reach guard: P1's Mycosynth makes P1's graveyard Pacifism an artifact"
    );

    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: mythmaker,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
        &mut events,
    );
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => act(
                &mut runner,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(pacifism)),
                },
                &mut events,
            ),
            WaitingFor::ManaPayment { .. } => {
                act(&mut runner, GameAction::PassPriority, &mut events)
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("the Mythmaker activation stalled at {other:?}"),
        }
    }
    assert!(
        !runner.state().stack.is_empty(),
        "reach guard: the Mythmaker ability is on the stack"
    );
    pass_until_prompt(&mut runner, &mut events);

    let WaitingFor::ReturnAsAuraTarget {
        returned_id,
        legal_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "CR 303.4f: two legal hosts, so P0 chooses; waiting_for = {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*returned_id, pacifism);
    assert!(
        legal_targets.len() == 2
            && legal_targets.contains(&TargetRef::Object(mythmaker))
            && legal_targets.contains(&TargetRef::Object(bears)),
        "CR 614.12: the entrant under P0 is not an artifact, so exactly Mythmaker and the \
         protected Bears are offered; got {legal_targets:?}"
    );

    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        },
        &mut events,
    );
    pass_until_prompt(&mut runner, &mut events);

    assert_settled(&runner);
    let entered = &runner.state().objects[&pacifism];
    assert_eq!(entered.zone, Zone::Battlefield);
    assert_eq!(
        entered.controller, P0,
        "it enters under Mythmaker's controller"
    );
    assert_eq!(
        entered.attached_to,
        Some(AttachTarget::Object(bears)),
        "the chosen host is attached"
    );
    assert!(
        attached_event(&events, pacifism),
        "the answer attaches Pacifism to the chosen host"
    );
}

// ---------------------------------------------------------------------------
// One CR 614.12 projection per Aura entry, across the host check and delivery
// ---------------------------------------------------------------------------

/// The `GameEvent::Attached` events for `id`, with their targets.
fn attached_targets(events: &[GameEvent], id: ObjectId) -> Vec<TargetRef> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Attached {
                attachment_id,
                target,
            } if *attachment_id == id => Some(target.clone()),
            _ => None,
        })
        .collect()
}

/// Replenish: "Return all enchantment cards from your graveyard to the
/// battlefield. (Auras with nothing to enchant remain in your graveyard.)"
/// Pacifism: "Enchant creature / Enchanted creature can't attack or block."
///
/// CR 614.12 + CR 303.4f: P1's Grizzly Bears are the only creature, so the host
/// check finds the sole legal host for Pacifism, judged on Pacifism as it would
/// exist on the battlefield. Delivery attaches on that same view: the entry
/// builds one battlefield projection, not one in the check and another in
/// delivery.
#[test]
fn replenish_pacifism_sole_host_projects_once() {
    use engine::game::filter::{
        battlefield_entry_projection_builds, reset_battlefield_entry_projection_builds,
    };

    let db = shared_card_db().expect("the Replenish row needs the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let replenish = scenario.add_real_card(P0, "Replenish", Zone::Hand, db);
    let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Graveyard, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();

    reset_battlefield_entry_projection_builds();
    let mut events = Vec::new();
    let outcome = runner.cast(replenish).resolve();
    events.extend(outcome.events().iter().cloned());
    pass_until_prompt(&mut runner, &mut events);

    assert_settled(&runner);
    let entered = &runner.state().objects[&pacifism];
    assert_eq!(entered.zone, Zone::Battlefield);
    assert_eq!(
        entered.attached_to,
        Some(AttachTarget::Object(bears)),
        "CR 303.4f: the sole legal host is attached as Pacifism enters"
    );
    assert_eq!(
        attached_targets(&events, pacifism),
        vec![TargetRef::Object(bears)],
        "exactly one Attached event, to the Bears"
    );
    assert_eq!(
        battlefield_entry_projection_builds(),
        1,
        "CR 614.12: the host check and delivery share one projection of the entering Pacifism"
    );
}

/// Boonweaver Giant (Oracle text above `boonweaver_search`) puts Pacifism onto
/// the battlefield attached to itself: an effect-specified host.
///
/// CR 614.12 + CR 303.4i: the host check judges the Giant against Pacifism as
/// it would exist on the battlefield, and delivery attaches on that same view:
/// one battlefield projection for the entry.
#[test]
fn boonweaver_pacifism_specified_host_projects_once() {
    use engine::game::filter::{
        battlefield_entry_projection_builds, reset_battlefield_entry_projection_builds,
    };

    let (mut runner, giant, ids, mut events) = boonweaver_search(&[("Pacifism", Zone::Graveyard)]);
    let pacifism = ids[0];
    reset_battlefield_entry_projection_builds();
    choose_search(&mut runner, pacifism, &mut events);

    assert_settled(&runner);
    let entered = &runner.state().objects[&pacifism];
    assert_eq!(entered.zone, Zone::Battlefield);
    assert_eq!(
        entered.attached_to,
        Some(AttachTarget::Object(giant)),
        "CR 303.4i: the legal specified host is attached"
    );
    assert_eq!(
        attached_targets(&events, pacifism),
        vec![TargetRef::Object(giant)],
        "exactly one Attached event, to the Giant"
    );
    assert_eq!(
        battlefield_entry_projection_builds(),
        1,
        "CR 614.12: the host check and delivery share one projection of the entering Pacifism"
    );
}
