//! "Enchanted creature fights" / "equipped creature fights" names the creature the
//! Aura or Equipment is attached to, read as the instruction resolves.
//!
//! CR 701.14a: each fighting creature deals damage equal to its power to the
//! other. CR 303.4b / CR 301.5f: "enchanted creature" / "equipped creature" is the
//! object the source is attached to. CR 608.2h: when the source has left the
//! battlefield, its last known information answers that question, so the creature
//! the Aura last enchanted fights (Warbriar Blessing and Cartouche of Strength
//! rulings). CR 400.7 + CR 701.14b: a last-enchanted creature that itself left the
//! battlefield since is gone, and nothing fights.
//!
//! The cards whose text matters are the printed cards, loaded from the card
//! database through `add_real_card`, with their Oracle text asserted verbatim
//! (MTGJSON `AtomicCards.json`). The fighting creatures are textless vanilla
//! creatures with chosen power and toughness, so who fought is readable from the
//! damage they took. Foe-Razer Regent ("Whenever a creature you control fights")
//! observes whether a fight happened.

use std::collections::HashSet;

use engine::database::card_db::CardDatabase;
use engine::game::coverage::analyze_coverage;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::zones::move_to_zone;
use engine::types::ability::{Effect, EffectKind, ResolvedAbility, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{Map, Value};

use crate::support::shared_card_db;

const WARBRIAR_BLESSING: &str = "Enchant creature you control\nWhen this Aura enters, enchanted creature fights up to one target creature you don't control. (Each deals damage equal to its power to the other.)\nEnchanted creature gets +0/+2.";
const PITILESS_FISTS: &str = "Enchant creature you control\nWhen this Aura enters, enchanted creature fights up to one target creature an opponent controls. (Each deals damage equal to its power to the other.)\nEnchanted creature gets +2/+2.";
const MELTSTRIDERS_RESOLVE: &str = "Enchant creature you control\nWhen this Aura enters, enchanted creature fights up to one target creature an opponent controls. (Each deals damage equal to its power to the other.)\nEnchanted creature gets +0/+2 and can't be blocked by more than one creature.";
const CARTOUCHE_OF_STRENGTH: &str = "Enchant creature you control\nWhen this Aura enters, you may have enchanted creature fight target creature an opponent controls. (Each deals damage equal to its power to the other.)\nEnchanted creature gets +1/+1 and has trample.";
const NOVEL_NUNCHAKU: &str = "When this Equipment enters, attach it to target creature you control. When you do, equipped creature fights up to one target creature an opponent controls. (Each deals damage equal to its power to the other.)\nEquipped creature gets +1/+1 and has trample.\nEquip {3} ({3}: Attach to target creature you control. Equip only as a sorcery.)";
const FOE_RAZER_REGENT: &str = "Flying\nWhen this creature enters, you may have it fight target creature you don't control.\nWhenever a creature you control fights, put two +1/+1 counters on it at the beginning of the next end step.";
const NATURALIZE: &str = "Destroy target artifact or enchantment.";
const AURA_FINESSE: &str = "Attach target Aura you control to target creature.\nDraw a card.";
const BOOMERANG: &str = "Return target permanent to its owner's hand.";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";
const MURDER: &str = "Destroy target creature.";
const FLICKER_OF_FATE: &str = "Exile target creature or enchantment, then return it to the battlefield under its owner's control.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

/// The printed card `name`, after asserting its Oracle text is `oracle` verbatim.
fn real(sc: &mut GameScenario, player: PlayerId, name: &str, oracle: &str, zone: Zone) -> ObjectId {
    let face = db()
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("{name} is in the card fixture"));
    assert_eq!(
        face.oracle_text.as_deref(),
        Some(oracle),
        "{name}: Oracle text is verbatim"
    );
    sc.add_real_card(player, name, zone, db())
}

/// Mana for every printed cost used below (CR 106.4: mana in the pool pays costs).
fn pool() -> Vec<ManaUnit> {
    [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| std::iter::repeat_n(kind, 8))
    .enumerate()
    .map(|(i, kind)| ManaUnit::new(kind, ObjectId(9900 + i as u64), false, vec![]))
    .collect()
}

/// Two players in P0's precombat main phase, both with mana and a few draws.
fn table() -> GameScenario {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, pool());
    sc.with_mana_pool(P1, pool());
    sc.with_library_top(P0, &["P0 Draw 1", "P0 Draw 2", "P0 Draw 3"]);
    sc.with_library_top(P1, &["P1 Draw 1", "P1 Draw 2", "P1 Draw 3"]);
    sc
}

/// Everything observed while driving the game.
#[derive(Debug, Default)]
struct Watch {
    /// `EffectResolved { kind: Fight }` events.
    fights: usize,
    /// Every distinct stack entry the observer (Foe-Razer Regent) put on the stack.
    observer_triggers: HashSet<ObjectId>,
    /// Target prompts answered, and the legal targets each one offered.
    offered: Vec<Vec<TargetRef>>,
    /// "You may" prompts answered.
    may_prompts: usize,
}

impl Watch {
    fn see(&mut self, runner: &GameRunner, events: &[GameEvent], observer: Option<ObjectId>) {
        self.fights += events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Fight,
                        ..
                    }
                )
            })
            .count();
        if let Some(observer) = observer {
            self.observer_triggers
                .extend(runner.state().stack.iter().filter_map(|e| {
                    matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == observer)
                        .then_some(e.id)
                }));
        }
    }
}

fn current_slot_legal_targets(runner: &GameRunner) -> Vec<TargetRef> {
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        }
        | WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        } => target_slots
            .get(selection.current_slot)
            .map(|slot| slot.legal_targets.clone())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// True when the top of the stack is a fight triggered by `source`.
fn fight_trigger_on_top(runner: &GameRunner, source: ObjectId) -> bool {
    runner.state().stack.last().is_some_and(|e| {
        matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, ability, .. }
            if *source_id == source && matches!(ability.effect, Effect::Fight { .. }))
    })
}

fn act(runner: &mut GameRunner, watch: &mut Watch, observer: Option<ObjectId>, action: GameAction) {
    let result = runner
        .act(action.clone())
        .unwrap_or_else(|e| panic!("{action:?} is accepted: {e:?}"));
    watch.see(runner, &result.events, observer);
}

/// Cast `spell` (targeting `targets`) and resolve the game until `source`'s fight
/// trigger is on top of the stack with P0 holding priority. Each target prompt on
/// the way takes the first of `picks` it offers (none when it offers none of them).
fn cast_to_fight_trigger(
    runner: &mut GameRunner,
    watch: &mut Watch,
    observer: Option<ObjectId>,
    spell: ObjectId,
    targets: &[ObjectId],
    source: ObjectId,
    picks: &[ObjectId],
) {
    let commit = runner.cast(spell).target_objects(targets).commit();
    let events = commit.events().to_vec();
    drop(commit);
    watch.see(runner, &events, observer);
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { player } if fight_trigger_on_top(runner, source) => {
                assert_eq!(
                    player, P0,
                    "P0 holds priority with the fight trigger on the stack"
                );
                return;
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                let legal = current_slot_legal_targets(runner);
                let pick = picks
                    .iter()
                    .map(|id| TargetRef::Object(*id))
                    .find(|want| legal.contains(want));
                watch.offered.push(legal);
                act(
                    runner,
                    watch,
                    observer,
                    GameAction::ChooseTarget { target: pick },
                );
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                act(runner, watch, observer, GameAction::PassPriority);
            }
            other => panic!("no fight trigger from {source:?} reached the stack: {other:?}"),
        }
    }
    panic!("no fight trigger from {source:?} in 64 steps");
}

/// `caster` casts `spell` at `targets` in response, and the game resolves it (and
/// only it) with every player passing.
fn respond(
    runner: &mut GameRunner,
    watch: &mut Watch,
    observer: Option<ObjectId>,
    caster: PlayerId,
    spell: ObjectId,
    targets: &[ObjectId],
) {
    let depth = runner.state().stack.len();
    for _ in 0..4 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player } if player == caster => break,
            WaitingFor::Priority { .. } => act(runner, watch, observer, GameAction::PassPriority),
            ref other => panic!("{caster:?} can't get priority: {other:?}"),
        }
    }
    let commit = runner.cast(spell).target_objects(targets).commit();
    let events = commit.events().to_vec();
    drop(commit);
    watch.see(runner, &events, observer);
    for _ in 0..32 {
        if runner.state().stack.len() <= depth
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => act(runner, watch, observer, GameAction::PassPriority),
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("{spell:?} did not resolve cleanly: {other:?}"),
        }
    }
    panic!("{spell:?} did not resolve in 32 steps");
}

/// Resolve everything left, answering a "you may" with `accept`, until the stack is
/// empty and a player holds priority (CR 117.3b).
fn settle(runner: &mut GameRunner, watch: &mut Watch, observer: Option<ObjectId>, accept: bool) {
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => act(runner, watch, observer, GameAction::PassPriority),
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                watch.may_prompts += 1;
                act(
                    runner,
                    watch,
                    observer,
                    GameAction::DecideOptionalEffect { accept },
                );
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!(
        "the game did not settle: {:?} (stack depth {})",
        runner.state().waiting_for,
        runner.state().stack.len()
    );
}

fn damage(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn attached_to(runner: &GameRunner, id: ObjectId) -> Option<ObjectId> {
    match runner.state().objects[&id].attached_to {
        Some(AttachTarget::Object(host)) => Some(host),
        _ => None,
    }
}

fn incarnation(runner: &GameRunner, id: ObjectId) -> u64 {
    runner.state().objects[&id].incarnation
}

/// Direct attachment for a staged board (the resolver rows).
fn attach(runner: &mut GameRunner, attachment: ObjectId, host: ObjectId) {
    let state = runner.state_mut();
    state.objects.get_mut(&attachment).unwrap().attached_to = Some(AttachTarget::Object(host));
    let host_obj = state.objects.get_mut(&host).unwrap();
    if !host_obj.attachments.contains(&attachment) {
        host_obj.attachments.push(attachment);
    }
    state.layers_dirty.mark_full();
}

/// A Warbriar Blessing board: P0's host and Foe-Razer Regent, P1's creature.
struct Board {
    runner: GameRunner,
    watch: Watch,
    aura: ObjectId,
    host: ObjectId,
    theirs: ObjectId,
    foe_razer: ObjectId,
}

impl Board {
    fn observer(&self) -> Option<ObjectId> {
        Some(self.foe_razer)
    }
}

/// `aura_name` in P0's hand, P0's `host` (power/toughness given), P1's 2/`toughness`
/// creature, Foe-Razer Regent on P0's battlefield; `extra` adds cards before the build.
fn board(
    aura_name: &str,
    aura_oracle: &str,
    host_pt: (i32, i32),
    theirs_toughness: i32,
    extra: impl FnOnce(&mut GameScenario),
) -> Board {
    let mut sc = table();
    let host = sc.add_creature(P0, "Host", host_pt.0, host_pt.1).id();
    let theirs = sc.add_creature(P1, "Theirs", 2, theirs_toughness).id();
    let foe_razer = real(
        &mut sc,
        P0,
        "Foe-Razer Regent",
        FOE_RAZER_REGENT,
        Zone::Battlefield,
    );
    let aura = real(&mut sc, P0, aura_name, aura_oracle, Zone::Hand);
    extra(&mut sc);
    Board {
        runner: sc.build(),
        watch: Watch::default(),
        aura,
        host,
        theirs,
        foe_razer,
    }
}

impl Board {
    /// Cast the Aura on its host and choose `pick` for the fight slot; the trigger
    /// is left on the stack.
    fn cast_aura(&mut self, pick: Option<ObjectId>) {
        let observer = self.observer();
        let (aura, host) = (self.aura, self.host);
        let picks: Vec<ObjectId> = pick.into_iter().collect();
        cast_to_fight_trigger(
            &mut self.runner,
            &mut self.watch,
            observer,
            aura,
            &[host],
            aura,
            &picks,
        );
        assert_eq!(
            attached_to(&self.runner, aura),
            Some(host),
            "the Aura resolved onto its host"
        );
    }

    fn respond(&mut self, caster: PlayerId, spell: ObjectId, targets: &[ObjectId]) {
        let observer = self.observer();
        respond(
            &mut self.runner,
            &mut self.watch,
            observer,
            caster,
            spell,
            targets,
        );
    }

    fn settle(&mut self, accept: bool) {
        let observer = self.observer();
        settle(&mut self.runner, &mut self.watch, observer, accept);
    }

    fn assert_trigger_pending(&self) {
        assert!(
            fight_trigger_on_top(&self.runner, self.aura),
            "the fight trigger is still on the stack"
        );
    }

    /// A fight happened: one Fight event, the observer triggered, nothing pending.
    fn assert_fought(&self, what: &str) {
        assert_eq!(self.watch.fights, 1, "{what}: one fight resolved");
        assert_eq!(
            self.watch.observer_triggers.len(),
            1,
            "{what}: Foe-Razer Regent saw a creature P0 controls fight"
        );
        assert!(self.runner.state().stack.is_empty(), "{what}: stack empty");
    }

    /// No fight happened: no Fight event, no observer trigger, no fight damage.
    fn assert_no_fight(&self, what: &str, untouched: &[ObjectId]) {
        assert_eq!(self.watch.fights, 0, "{what}: no Fight event");
        assert!(
            self.watch.observer_triggers.is_empty(),
            "{what}: Foe-Razer Regent saw no fight"
        );
        for id in untouched {
            assert_eq!(
                damage(&self.runner, *id),
                0,
                "{what}: {id:?} took no damage"
            );
        }
        assert!(self.runner.state().stack.is_empty(), "{what}: stack empty");
        assert!(
            matches!(self.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{what}: settled at priority"
        );
    }
}

/// R1 + R1b: the enters trigger offers only creatures P0 doesn't control, and the
/// enchanted creature fights the chosen one; the Aura's +0/+2 applies.
#[test]
fn warbriar_blessing_enchanted_creature_fights_the_chosen_creature() {
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |_| {});
    let delayed_before = b.runner.state().delayed_triggers.len();
    b.cast_aura(Some(b.theirs));
    let offered = b.watch.offered.clone();
    assert_eq!(offered.len(), 1, "one fight-slot prompt");
    assert!(
        offered[0].contains(&TargetRef::Object(b.theirs)),
        "P1's creature is offered"
    );
    for mine in [b.host, b.foe_razer] {
        assert!(
            !offered[0].contains(&TargetRef::Object(mine)),
            "a creature P0 controls is not offered: {mine:?}"
        );
    }
    b.settle(true);
    assert_eq!(damage(&b.runner, b.theirs), 3, "the host dealt its power 3");
    assert_eq!(
        damage(&b.runner, b.host),
        2,
        "the host took the target's power 2"
    );
    assert_eq!(damage(&b.runner, b.aura), 0, "the Aura is not a fighter");
    assert_eq!(
        b.runner.state().objects[&b.host].toughness,
        Some(5),
        "+0/+2"
    );
    b.assert_fought("R1");
    assert!(
        b.runner.state().delayed_triggers.len() > delayed_before,
        "Foe-Razer Regent's trigger resolved into its end-step delayed trigger"
    );
}

/// R2: declining "up to one target" chooses zero targets (CR 115.6); nothing
/// fights, so there is no Fight event and the observer does not trigger.
#[test]
fn warbriar_blessing_declined_target_fights_nothing() {
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |_| {});
    b.cast_aura(None);
    assert_eq!(b.watch.offered.len(), 1, "the fight slot was offered");
    assert!(b.watch.offered[0].contains(&TargetRef::Object(b.theirs)));
    b.settle(true);
    let (host, theirs) = (b.host, b.theirs);
    b.assert_no_fight("R2", &[host, theirs]);
}

/// R3 (ruling 1): the Aura is destroyed with its trigger on the stack; the
/// creature it last enchanted still fights.
#[test]
fn warbriar_blessing_destroyed_in_response_last_enchanted_creature_fights() {
    let mut naturalize = ObjectId(0);
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |sc| {
        naturalize = real(sc, P0, "Naturalize", NATURALIZE, Zone::Hand);
    });
    b.cast_aura(Some(b.theirs));
    let aura = b.aura;
    b.respond(P0, naturalize, &[aura]);
    assert_eq!(
        zone(&b.runner, aura),
        Zone::Graveyard,
        "the Aura left first"
    );
    b.assert_trigger_pending();
    b.settle(true);
    assert_eq!(
        damage(&b.runner, b.theirs),
        3,
        "the last-enchanted host fought"
    );
    assert_eq!(damage(&b.runner, b.host), 2);
    b.assert_fought("R3");
}

/// R3d (ruling 1): the opponent destroys the Aura; the result is the same.
#[test]
fn warbriar_blessing_destroyed_by_opponent_last_enchanted_creature_fights() {
    let mut naturalize = ObjectId(0);
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |sc| {
        naturalize = real(sc, P1, "Naturalize", NATURALIZE, Zone::Hand);
    });
    b.cast_aura(Some(b.theirs));
    let aura = b.aura;
    b.respond(P1, naturalize, &[aura]);
    assert_eq!(zone(&b.runner, aura), Zone::Graveyard);
    b.assert_trigger_pending();
    b.settle(true);
    assert_eq!(damage(&b.runner, b.theirs), 3);
    assert_eq!(damage(&b.runner, b.host), 2);
    b.assert_fought("R3d");
}

/// R3b: the Aura moved to another creature and was then destroyed; the creature
/// it last enchanted (the second one) fights, not the one it entered on.
/// R3c: without the destroy, the creature it enchants as the trigger resolves fights.
#[test]
fn warbriar_blessing_reattached_creature_fights_whether_or_not_the_aura_left() {
    for destroy in [false, true] {
        let what = if destroy { "R3b" } else { "R3c" };
        let (mut finesse, mut naturalize, mut other) = (ObjectId(0), ObjectId(0), ObjectId(0));
        let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 6, |sc| {
            other = sc.add_creature(P0, "Other", 4, 4).id();
            finesse = real(sc, P0, "Aura Finesse", AURA_FINESSE, Zone::Hand);
            naturalize = real(sc, P0, "Naturalize", NATURALIZE, Zone::Hand);
        });
        b.cast_aura(Some(b.theirs));
        let aura = b.aura;
        b.respond(P0, finesse, &[aura, other]);
        assert_eq!(
            attached_to(&b.runner, aura),
            Some(other),
            "{what}: reattached"
        );
        if destroy {
            b.respond(P0, naturalize, &[aura]);
            assert_eq!(zone(&b.runner, aura), Zone::Graveyard, "{what}: Aura left");
        }
        b.assert_trigger_pending();
        b.settle(true);
        assert_eq!(
            damage(&b.runner, b.theirs),
            4,
            "{what}: the 4-power creature fought"
        );
        assert_eq!(
            damage(&b.runner, other),
            2,
            "{what}: the last-enchanted creature"
        );
        assert_eq!(
            damage(&b.runner, b.host),
            0,
            "{what}: the first host did not fight"
        );
        b.assert_fought(what);
    }
}

/// R3e (Cartouche ruling): the Aura is destroyed before its "you may" resolves;
/// the creature it last enchanted fights with its current power, without the
/// Aura's +1/+1.
#[test]
fn cartouche_of_strength_destroyed_in_response_fights_without_its_bonus() {
    let mut naturalize = ObjectId(0);
    let mut b = board(
        "Cartouche of Strength",
        CARTOUCHE_OF_STRENGTH,
        (3, 3),
        5,
        |sc| {
            naturalize = real(sc, P0, "Naturalize", NATURALIZE, Zone::Hand);
        },
    );
    b.cast_aura(Some(b.theirs));
    let aura = b.aura;
    b.respond(P0, naturalize, &[aura]);
    assert_eq!(zone(&b.runner, aura), Zone::Graveyard);
    b.assert_trigger_pending();
    assert_eq!(
        b.watch.may_prompts, 0,
        "the may prompt comes after the Aura left"
    );
    b.settle(true);
    assert_eq!(
        b.watch.may_prompts, 1,
        "the may prompt was reached and accepted"
    );
    assert_eq!(damage(&b.runner, b.theirs), 3, "power 3: the +1/+1 is gone");
    assert_eq!(damage(&b.runner, b.host), 2);
    b.assert_fought("R3e");
}

/// R3f (CR 400.7 + CR 701.14b): the Aura is bounced, then the creature it last
/// enchanted is blinked. The returned creature is a new object, so nothing fights.
#[test]
fn warbriar_blessing_bounced_then_host_blinked_fights_nothing() {
    let (mut boomerang, mut cloudshift) = (ObjectId(0), ObjectId(0));
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |sc| {
        boomerang = real(sc, P1, "Boomerang", BOOMERANG, Zone::Hand);
        cloudshift = real(sc, P0, "Cloudshift", CLOUDSHIFT, Zone::Hand);
    });
    b.cast_aura(Some(b.theirs));
    let (aura, host, theirs) = (b.aura, b.host, b.theirs);
    let host_before = incarnation(&b.runner, host);
    b.respond(P1, boomerang, &[aura]);
    assert_eq!(zone(&b.runner, aura), Zone::Hand, "the Aura was bounced");
    b.respond(P0, cloudshift, &[host]);
    assert_eq!(
        zone(&b.runner, host),
        Zone::Battlefield,
        "the host returned"
    );
    assert_ne!(
        incarnation(&b.runner, host),
        host_before,
        "the returned host is a new object under the same id"
    );
    assert_eq!(
        zone(&b.runner, theirs),
        Zone::Battlefield,
        "the target is still legal"
    );
    b.assert_trigger_pending();
    b.settle(true);
    b.assert_no_fight("R3f", &[host, theirs]);
}

/// R3g (rulings 2 and 4): the Aura is destroyed, then the creature it last
/// enchanted dies; nothing fights.
#[test]
fn warbriar_blessing_destroyed_then_host_killed_fights_nothing() {
    let (mut naturalize, mut murder) = (ObjectId(0), ObjectId(0));
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |sc| {
        naturalize = real(sc, P0, "Naturalize", NATURALIZE, Zone::Hand);
        murder = real(sc, P0, "Murder", MURDER, Zone::Hand);
    });
    b.cast_aura(Some(b.theirs));
    let (aura, host, theirs) = (b.aura, b.host, b.theirs);
    b.respond(P0, naturalize, &[aura]);
    b.respond(P0, murder, &[host]);
    assert_eq!(zone(&b.runner, aura), Zone::Graveyard);
    assert_eq!(zone(&b.runner, host), Zone::Graveyard);
    assert_eq!(
        zone(&b.runner, theirs),
        Zone::Battlefield,
        "the target is still legal"
    );
    b.assert_trigger_pending();
    b.settle(true);
    b.assert_no_fight("R3g", &[theirs]);
}

/// R3h (CR 400.7 + CR 608.2h): Flicker of Fate exiles the Aura and returns it as a
/// new object, which P0 attaches to another creature (CR 303.4f), before the first
/// trigger resolves. The returned Aura's own trigger fights nothing (zero targets,
/// CR 115.6). The first trigger's source is the Aura that left, so the creature
/// that Aura last enchanted fights.
#[test]
fn warbriar_blessing_returned_as_new_object_its_last_enchanted_creature_fights() {
    let (mut other, mut flicker) = (ObjectId(0), ObjectId(0));
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 6, |sc| {
        other = sc.add_creature(P0, "Other", 4, 4).id();
        flicker = real(sc, P0, "Flicker of Fate", FLICKER_OF_FATE, Zone::Hand);
    });
    b.cast_aura(Some(b.theirs));
    let (aura, host, theirs) = (b.aura, b.host, b.theirs);
    let observer = b.observer();
    let aura_before = incarnation(&b.runner, aura);
    let first_trigger = b.runner.state().stack.last().expect("the trigger").id;
    let depth = b.runner.state().stack.len();
    let offered_before = b.watch.offered.len();
    let commit = b.runner.cast(flicker).target_objects(&[aura]).commit();
    let events = commit.events().to_vec();
    drop(commit);
    b.watch.see(&b.runner, &events, observer);
    // Resolve Flicker of Fate, choose the returned Aura's host, and resolve the
    // returned Aura's own trigger, until only the first trigger is left.
    let mut host_prompts = 0;
    for _ in 0..64 {
        let state = b.runner.state();
        if matches!(state.waiting_for, WaitingFor::Priority { .. })
            && state.stack.len() == depth
            && state.stack.last().map(|e| e.id) == Some(first_trigger)
        {
            break;
        }
        match state.waiting_for.clone() {
            // CR 303.4f: the Aura returns without being cast, so its controller
            // chooses what it enchants as it enters.
            WaitingFor::ReturnAsAuraTarget {
                player,
                returned_id,
                legal_targets,
                ..
            } => {
                assert_eq!(player, P0, "the Aura's controller chooses its host");
                assert_eq!(returned_id, aura, "the returned Aura");
                for want in [host, other] {
                    assert!(
                        legal_targets.contains(&TargetRef::Object(want)),
                        "{want:?} can be enchanted"
                    );
                }
                host_prompts += 1;
                act(
                    &mut b.runner,
                    &mut b.watch,
                    observer,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(other)),
                    },
                );
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                let legal = current_slot_legal_targets(&b.runner);
                b.watch.offered.push(legal);
                act(
                    &mut b.runner,
                    &mut b.watch,
                    observer,
                    GameAction::ChooseTarget { target: None },
                );
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(b.runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                act(
                    &mut b.runner,
                    &mut b.watch,
                    observer,
                    GameAction::PassPriority,
                );
            }
            other => panic!("unexpected prompt while Flicker of Fate resolves: {other:?}"),
        }
    }
    assert_eq!(host_prompts, 1, "the returned Aura's host was chosen once");
    assert_eq!(
        b.watch.offered.len(),
        offered_before + 1,
        "the returned Aura's trigger offered its fight slot, and it was declined"
    );
    assert!(
        b.watch.offered[offered_before].contains(&TargetRef::Object(theirs)),
        "the returned Aura's fight slot offered P1's creature"
    );
    assert_eq!(
        zone(&b.runner, flicker),
        Zone::Graveyard,
        "Flicker of Fate resolved"
    );
    assert_eq!(
        b.watch.fights, 0,
        "the returned Aura's trigger fought nothing"
    );
    assert_eq!(damage(&b.runner, other), 0);
    assert_eq!(zone(&b.runner, aura), Zone::Battlefield);
    assert_eq!(
        attached_to(&b.runner, aura),
        Some(other),
        "the new Aura enchants Other"
    );
    assert_ne!(incarnation(&b.runner, aura), aura_before, "a new object");
    assert_eq!(
        zone(&b.runner, host),
        Zone::Battlefield,
        "the old host is unmoved"
    );
    b.assert_trigger_pending();
    b.settle(true);
    assert_eq!(damage(&b.runner, theirs), 3, "the 3-power old host fought");
    assert_eq!(damage(&b.runner, host), 2);
    assert_eq!(
        damage(&b.runner, other),
        0,
        "the new Aura's host did not fight"
    );
    b.assert_fought("R3h");
}

/// R4a (ruling 2, CR 608.2b): the fought creature left; the ability doesn't
/// resolve.
#[test]
fn warbriar_blessing_target_gone_fights_nothing() {
    let mut murder = ObjectId(0);
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |sc| {
        murder = real(sc, P0, "Murder", MURDER, Zone::Hand);
    });
    b.cast_aura(Some(b.theirs));
    let (aura, host, theirs) = (b.aura, b.host, b.theirs);
    b.respond(P0, murder, &[theirs]);
    assert_eq!(
        zone(&b.runner, theirs),
        Zone::Graveyard,
        "the target is gone"
    );
    b.assert_trigger_pending();
    b.settle(true);
    assert_eq!(
        attached_to(&b.runner, aura),
        Some(host),
        "the Aura is still attached"
    );
    b.assert_no_fight("R4a", &[host]);
}

/// R4b (ruling 2): the enchanted creature dies, and the Aura follows it as a
/// state-based action (CR 704.5m); nothing fights.
#[test]
fn warbriar_blessing_host_killed_first_fights_nothing() {
    let mut murder = ObjectId(0);
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 5, |sc| {
        murder = real(sc, P0, "Murder", MURDER, Zone::Hand);
    });
    b.cast_aura(Some(b.theirs));
    let (aura, host, theirs) = (b.aura, b.host, b.theirs);
    b.respond(P0, murder, &[host]);
    assert_eq!(zone(&b.runner, host), Zone::Graveyard);
    assert_eq!(
        zone(&b.runner, aura),
        Zone::Graveyard,
        "the Aura followed by SBA"
    );
    assert_eq!(
        zone(&b.runner, theirs),
        Zone::Battlefield,
        "the target is still legal"
    );
    b.assert_trigger_pending();
    b.settle(true);
    b.assert_no_fight("R4b", &[theirs]);
}

/// R5: with two Warbriar Blessings out, only the triggering Aura's creature fights.
#[test]
fn warbriar_blessing_second_aura_only_its_own_creature_fights() {
    let (mut first, mut second_host) = (ObjectId(0), ObjectId(0));
    let mut b = board("Warbriar Blessing", WARBRIAR_BLESSING, (3, 3), 7, |sc| {
        second_host = sc.add_creature(P0, "Second Host", 4, 4).id();
        first = real(sc, P0, "Warbriar Blessing", WARBRIAR_BLESSING, Zone::Hand);
    });
    let observer = b.observer();
    // The first Blessing enchants the 4/4 and its fight is declined.
    cast_to_fight_trigger(
        &mut b.runner,
        &mut b.watch,
        observer,
        first,
        &[second_host],
        first,
        &[],
    );
    settle(&mut b.runner, &mut b.watch, observer, true);
    assert_eq!(b.watch.fights, 0, "the declined fight fought nothing");
    b.cast_aura(Some(b.theirs));
    assert_eq!(
        attached_to(&b.runner, first),
        Some(second_host),
        "both Auras live"
    );
    b.settle(true);
    assert_eq!(damage(&b.runner, b.theirs), 3, "the 3-power host fought");
    assert_eq!(damage(&b.runner, b.host), 2);
    assert_eq!(
        damage(&b.runner, second_host),
        0,
        "the other Aura's creature"
    );
    b.assert_fought("R5");
}

/// R6: Pitiless Fists and Meltstrider's Resolve share the clause: the enchanted
/// creature fights, with the Aura's bonus while it is attached (R1) and its own
/// power once the Aura left (R3).
#[test]
fn attached_subject_fight_siblings_fight_from_their_enchanted_creature() {
    for (name, oracle, attached_power) in [
        ("Pitiless Fists", PITILESS_FISTS, 5),
        ("Meltstrider's Resolve", MELTSTRIDERS_RESOLVE, 3),
    ] {
        for destroy in [false, true] {
            let what = format!("{name}, Aura destroyed in response: {destroy}");
            let mut naturalize = ObjectId(0);
            let mut b = board(name, oracle, (3, 3), 7, |sc| {
                naturalize = real(sc, P0, "Naturalize", NATURALIZE, Zone::Hand);
            });
            b.cast_aura(Some(b.theirs));
            let aura = b.aura;
            if destroy {
                b.respond(P0, naturalize, &[aura]);
                assert_eq!(zone(&b.runner, aura), Zone::Graveyard, "{what}");
            }
            b.assert_trigger_pending();
            b.settle(true);
            let expected = if destroy { 3 } else { attached_power };
            assert_eq!(damage(&b.runner, b.theirs), expected, "{what}");
            assert_eq!(damage(&b.runner, b.host), 2, "{what}");
            b.assert_fought(&what);
        }
    }
}

/// N2 (CR 608.2h + CR 301.5f): Novel Nunchaku is destroyed after it attached,
/// with its reflexive fight on the stack; the creature it was attached to fights.
#[test]
fn novel_nunchaku_destroyed_before_its_reflexive_fight_the_last_equipped_creature_fights() {
    let mut sc = table();
    let host = sc.add_creature(P0, "Host", 3, 3).id();
    let theirs = sc.add_creature(P1, "Theirs", 2, 5).id();
    let foe_razer = real(
        &mut sc,
        P0,
        "Foe-Razer Regent",
        FOE_RAZER_REGENT,
        Zone::Battlefield,
    );
    let nunchaku = real(&mut sc, P0, "Novel Nunchaku", NOVEL_NUNCHAKU, Zone::Hand);
    let naturalize = real(&mut sc, P0, "Naturalize", NATURALIZE, Zone::Hand);
    let mut runner = sc.build();
    let mut watch = Watch::default();
    let observer = Some(foe_razer);
    cast_to_fight_trigger(
        &mut runner,
        &mut watch,
        observer,
        nunchaku,
        &[],
        nunchaku,
        &[host, theirs],
    );
    assert_eq!(
        attached_to(&runner, nunchaku),
        Some(host),
        "the Equipment attached"
    );
    assert!(
        watch
            .offered
            .iter()
            .any(|legal| legal.contains(&TargetRef::Object(theirs))),
        "the reflexive fight slot offered P1's creature"
    );
    respond(
        &mut runner,
        &mut watch,
        observer,
        P0,
        naturalize,
        &[nunchaku],
    );
    assert_eq!(
        zone(&runner, nunchaku),
        Zone::Graveyard,
        "the Equipment left"
    );
    assert!(
        fight_trigger_on_top(&runner, nunchaku),
        "the reflexive fight is pending"
    );
    settle(&mut runner, &mut watch, observer, true);
    assert_eq!(
        damage(&runner, theirs),
        3,
        "the last-equipped host fought at power 3"
    );
    assert_eq!(damage(&runner, host), 2);
    assert_eq!(watch.fights, 1);
    assert_eq!(
        watch.observer_triggers.len(),
        1,
        "Foe-Razer Regent saw the fight"
    );
}

/// The result of resolving a Warbriar Blessing fight directly.
#[derive(Debug, PartialEq)]
struct Resolution {
    ok: bool,
    fight_events: usize,
    host_damage: u32,
    theirs_damage: u32,
}

/// R4c (CR 701.14b): the enchanted permanent is on the battlefield but is not a
/// creature. The fight resolver's ineligible arm decides, identically whether the
/// Aura is still on the battlefield (i) or has left it (ii).
#[test]
fn warbriar_blessing_noncreature_host_same_for_live_and_departed_aura() {
    let resolve = |aura_departs: bool| -> Resolution {
        let mut sc = table();
        let land = sc.add_land(P0, "Host Land").id();
        let theirs = sc.add_creature(P1, "Theirs", 2, 5).id();
        let aura = real(
            &mut sc,
            P0,
            "Warbriar Blessing",
            WARBRIAR_BLESSING,
            Zone::Hand,
        );
        let mut runner = sc.build();
        let mut events = Vec::new();
        move_to_zone(runner.state_mut(), aura, Zone::Battlefield, &mut events);
        attach(&mut runner, aura, land);
        let face = db().get_face_by_name("Warbriar Blessing").unwrap();
        let effect = face.triggers[0]
            .execute
            .as_ref()
            .expect("the enters trigger executes")
            .effect
            .as_ref()
            .clone();
        assert!(matches!(effect, Effect::Fight { .. }), "the trigger fights");
        let mut ability = ResolvedAbility::new(effect, vec![TargetRef::Object(theirs)], aura, P0);
        // CR 400.7: the ability's source is this battlefield incarnation of the Aura,
        // as a real trigger stamps it.
        let stamped = incarnation(&runner, aura);
        ability.source_incarnation = Some(stamped);
        if aura_departs {
            move_to_zone(runner.state_mut(), aura, Zone::Graveyard, &mut events);
            assert_eq!(zone(&runner, aura), Zone::Graveyard);
            assert_ne!(
                incarnation(&runner, aura),
                stamped,
                "the Aura is a new object"
            );
        }
        let host = &runner.state().objects[&land];
        assert_eq!(
            host.zone,
            Zone::Battlefield,
            "the host is on the battlefield"
        );
        assert!(
            !host.card_types.core_types.contains(&CoreType::Creature),
            "the host is not a creature"
        );
        assert_eq!(
            zone(&runner, theirs),
            Zone::Battlefield,
            "the target can fight"
        );
        let mut fight_events = Vec::new();
        let ok =
            engine::game::effects::fight::resolve(runner.state_mut(), &ability, &mut fight_events)
                .is_ok();
        Resolution {
            ok,
            fight_events: fight_events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        GameEvent::EffectResolved {
                            kind: EffectKind::Fight,
                            ..
                        }
                    )
                })
                .count(),
            host_damage: damage(&runner, land),
            theirs_damage: damage(&runner, theirs),
        }
    };
    let live = resolve(false);
    assert_eq!(
        live,
        Resolution {
            ok: true,
            fight_events: 1,
            host_damage: 0,
            theirs_damage: 0,
        },
        "(i) live Aura: no damage (CR 701.14b); the Fight event here is the ineligible arm's pre-existing emission (D1c follow-up), measured, not claimed correct, and this resolver-level board is one SBAs (CR 704.5m) would not leave standing"
    );
    assert_eq!(
        resolve(true),
        live,
        "(ii) departed Aura: the same arm decides"
    );
}

/// V-C: the `warbriar blessing` hold row is retired, and the printed card is
/// supported with no gap once the committed registry is stamped; a still-held row
/// keeps its hold.
#[test]
fn warbriar_blessing_coverage_supported_after_hold_row_retired() {
    let committed = ConfirmedMisparses::committed();
    assert!(
        committed.get("warbriar blessing").is_none(),
        "hold row retired"
    );
    let held = "armor of thorns";
    assert!(
        committed.get(held).is_some(),
        "positive control row is held"
    );

    let json = engine::database::integration_fixture::json().unwrap();
    let raw: Map<String, Value> = serde_json::from_str(&json).unwrap();
    let mut faces: Vec<(&str, CardFace)> = ["warbriar blessing", held]
        .into_iter()
        .map(|key| (key, serde_json::from_value(raw[key].clone()).unwrap()))
        .collect();
    committed.stamp_all(faces.iter_mut().map(|(key, face)| (*key, face)));
    let mut stamped = Map::new();
    for (key, face) in faces {
        let mut entry = raw[key].clone();
        let metadata = entry
            .as_object_mut()
            .unwrap()
            .entry("metadata")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        match face.metadata.confirmed_misparse {
            Some(class) => {
                metadata.insert(
                    "confirmed_misparse".to_string(),
                    serde_json::to_value(class).unwrap(),
                );
            }
            None => {
                metadata.remove("confirmed_misparse");
            }
        }
        stamped.insert(key.to_string(), entry);
    }
    let db = CardDatabase::from_json_str(&serde_json::to_string(&stamped).unwrap()).unwrap();
    let report = analyze_coverage(&db);
    let card = |key: &str| {
        report
            .cards
            .iter()
            .find(|c| c.card_face_key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} is in the report"))
    };
    let warbriar = card("warbriar blessing");
    assert!(warbriar.supported, "Warbriar Blessing is supported");
    assert_eq!(warbriar.gap_count, 0, "{:?}", warbriar.gap_details);
    let control = card(held);
    assert!(!control.supported, "the held row stays unsupported");
    assert!(
        control
            .gap_details
            .iter()
            .any(|gap| gap.handler.starts_with("Misparse:")),
        "the held row is reported as a confirmed misparse: {:?}",
        control.gap_details
    );
}
