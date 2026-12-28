//! A bare "becomes blocked" trigger (CR 509.3c) is about the BLOCKED ATTACKER:
//! that creature is sacrificed and deals the damage (Ib Halfheart), its blockers
//! are "each creature blocking it" (Trailblazer's Torch), and its defending
//! player is "defending player" (Tormentor's Helm, Simian Sling). The same
//! identity answers for cards that act on it (Gift of the Woods, She-Hulk,
//! Gustcloak Savior, Cunning Evasion) and for "that's blocking it" (Labyrinth
//! Raptor, Arc Spitter).
//!
//! Every card is printed, built from its verbatim Oracle text (MTGJSON), and
//! every step after the board setup runs through public actions, except that mana
//! is added to the pool directly (`pay`).

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityCondition, AbilityDefinition, AttackRelationReading, BlockPairDirection, CombatRelation,
    CombatRelationSubject, ContinuousModification, ControllerRef, DamageSource, Effect,
    EffectOutcomeSignal, FilterProp, ObjectScope, QuantityExpr, QuantityRef, SacrificeSelection,
    SubAbilityLink, TargetFilter, TargetRef, TriggerDefinition, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const IB: &str = "Ib Halfheart, Goblin Tactician";
const IB_TEXT: &str = "Whenever another Goblin you control becomes blocked, sacrifice it. If you do, it deals 4 damage to each creature blocking it.\nSacrifice two Mountains: Create two 1/1 red Goblin creature tokens.";
const TORCH_TEXT: &str = "When this Equipment enters, you take the initiative.\nWhenever equipped creature becomes blocked, it deals 2 damage to each creature blocking it.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";
const HELM_TEXT: &str = "Equipped creature gets +1/+1.\nWhenever equipped creature becomes blocked, it deals 1 damage to defending player.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";
const SLING_TEXT: &str = "Equipped creature gets +1/+1.\nWhenever this creature or equipped creature becomes blocked, it deals 1 damage to defending player.\nReconfigure {2} ({2}: Attach to target creature you control; or unattach from a creature. Reconfigure only as a sorcery. While attached, this isn't a creature.)";
const RIG_TEXT: &str = "Enchant creature\nWhenever enchanted creature becomes blocked, you may have it deal damage equal to its power to target creature. If you do, the first creature assigns no combat damage this turn.";
const RAPTOR_TEXT: &str = "Menace\nWhenever a creature you control with menace becomes blocked, defending player sacrifices a creature of their choice that's blocking it.\n{B}{R}: Creatures you control with menace get +1/+0 until end of turn.";
const SPITTER_TEXT: &str = "Equipped creature has \"{1}: This creature deals 1 damage to target creature that's blocking it.\"\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";
const COLLAR_TEXT: &str = "Equipped creature has deathtouch and lifelink. (Any amount of damage it deals to a creature is enough to destroy it. Damage dealt by this creature also causes you to gain that much life.)\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)";
const FERVOR_TEXT: &str = "Creatures you control have haste. (They can attack and {T} as soon as they come under your control.)";
const GIFT_TEXT: &str = "Enchant creature\nWhenever enchanted creature blocks or becomes blocked, it gets +0/+3 until end of turn and you gain 1 life.";
const FEROCITY_TEXT: &str = "Enchant creature\nWhenever enchanted creature blocks or becomes blocked, you may put a +1/+1 counter on it.";
const CLAIM_TEXT: &str = "Enchant creature\nWhenever enchanted creature becomes blocked, tap all lands defending player controls.";
const SHE_HULK_TEXT: &str = "Trample\nOther Heroes you control have trample.\nWhenever a Hero you control becomes blocked, put a +1/+1 counter on that Hero for each creature blocking it.";
const SAVIOR_TEXT: &str = "Flying\nWhenever a creature you control becomes blocked, you may untap that creature and remove it from combat.";
const EVASION_TEXT: &str =
    "Whenever a creature you control becomes blocked, you may return it to its owner's hand.";
const REST_IN_PEACE_TEXT: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";
const LEYLINE_TEXT: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.";
const LABYRINTH_TEXT: &str =
    "{T}: Add {C}.\n{4}, {T}: Remove target attacking or blocking creature from combat.";
const UNSUMMON_TEXT: &str = "Return target creature to its owner's hand.";
const CLOUDSHIFT_TEXT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";
const MURDER_TEXT: &str = "Destroy target creature.";
const DISENCHANT_TEXT: &str = "Destroy target artifact or enchantment.";
const RAY_OF_COMMAND_TEXT: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const DAZZLING_BEAUTY_TEXT: &str = "Cast this spell only during the declare blockers step.\nTarget unblocked attacking creature becomes blocked. (This spell works on creatures that can't be blocked.)\nDraw a card at the beginning of the next turn's upkeep.";

// ── Board ───────────────────────────────────────────────────────────────

fn ib(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, IB, 3, 2)
        .as_legendary()
        .with_subtypes(vec!["Goblin", "Advisor"])
        .from_oracle_text(IB_TEXT)
        .id()
}

fn piker(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Goblin Piker", 2, 1)
        .with_subtypes(vec!["Goblin", "Warrior"])
        .with_color(vec![ManaColor::Red])
        .id()
}

fn mastodon(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Siege Mastodon", 3, 5)
        .with_subtypes(vec!["Elephant"])
        .id()
}

fn hill_giant(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Hill Giant", 3, 3)
        .with_subtypes(vec!["Giant"])
        .id()
}

fn bears(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id()
}

fn equipment(s: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    s.add_artifact_from_oracle(P0, name, text)
        .with_subtypes(vec!["Equipment"])
        .id()
}

fn aura(s: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    s.add_creature(P0, name, 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], text)
        .id()
}

fn attach(r: &mut GameRunner, attachment: ObjectId, host: ObjectId) {
    let _ = attach_to(r.state_mut(), attachment, host);
    assert!(
        r.state().objects[&host].attachments.contains(&attachment),
        "board setup: attached"
    );
    r.state_mut().layers_dirty.mark_full();
}

// ── Drivers ─────────────────────────────────────────────────────────────

fn pay(r: &mut GameRunner, player: PlayerId, count: usize) {
    for _ in 0..count {
        r.state_mut().add_mana_to_pool(
            player,
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        );
    }
}

/// Order simultaneous triggers as listed (CR 603.3b), or pass priority.
fn step(r: &mut GameRunner) -> Vec<GameEvent> {
    let action = match &r.state().waiting_for {
        WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        other => panic!("unexpected prompt {other:?}"),
    };
    r.act(action).expect("step accepted").events
}

/// P0 attacks with `attacks`; each defending player makes their `blocks`
/// (blocker, attacker). Returns at P0's priority in the declare blockers step.
fn attack_and_block(
    r: &mut GameRunner,
    attacks: &[(ObjectId, PlayerId)],
    blocks: &[(ObjectId, ObjectId)],
) {
    r.advance_to_combat();
    let attacks: Vec<_> = attacks
        .iter()
        .map(|(id, player)| (*id, AttackTarget::Player(*player)))
        .collect();
    r.declare_attackers(&attacks).expect("declare attackers");
    for _ in 0..32 {
        let waiting = r.state().waiting_for.clone();
        match waiting {
            WaitingFor::DeclareBlockers { player, .. } => {
                let mine: Vec<_> = blocks
                    .iter()
                    .copied()
                    .filter(|(blocker, _)| r.state().objects[blocker].controller == player)
                    .collect();
                r.declare_blockers(&mine).expect("declare blockers");
            }
            WaitingFor::Priority { player }
                if player == P0 && r.state().phase == Phase::DeclareBlockers =>
            {
                let combat = r.state().combat.as_ref().expect("combat is live");
                for (blocker, attacker) in blocks {
                    assert!(
                        combat.blocker_to_attacker[blocker].contains(attacker),
                        "reach guard: {blocker:?} blocks {attacker:?}"
                    );
                }
                return;
            }
            _ => {
                step(r);
            }
        }
    }
    panic!("never reached priority in the declare blockers step");
}

/// What happened while the stack resolved.
struct Settled {
    events: Vec<GameEvent>,
    /// How many "you may" options were offered (all are accepted).
    offers: usize,
}

impl Settled {
    /// Every (source, recipient, amount) of damage dealt.
    fn damage(&self) -> Vec<(ObjectId, TargetRef, u32)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    ..
                } => Some((*source_id, target.clone(), *amount)),
                _ => None,
            })
            .collect()
    }

    fn sacrificed(&self) -> Vec<ObjectId> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PermanentSacrificed { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect()
    }
}

/// Resolve the stack: `answer` handles the prompts a row is about, "you may" is
/// accepted, everything else is [`step`].
fn settle_with(
    r: &mut GameRunner,
    mut answer: impl FnMut(&WaitingFor) -> Option<GameAction>,
) -> Settled {
    let mut settled = Settled {
        events: Vec::new(),
        offers: 0,
    };
    for _ in 0..96 {
        let waiting = r.state().waiting_for.clone();
        if r.state().stack.is_empty() && matches!(waiting, WaitingFor::Priority { .. }) {
            return settled;
        }
        let events = if let Some(action) = answer(&waiting) {
            r.act(action).expect("answer accepted").events
        } else if matches!(waiting, WaitingFor::OptionalEffectChoice { .. }) {
            settled.offers += 1;
            r.act(GameAction::DecideOptionalEffect { accept: true })
                .expect("option accepted")
                .events
        } else {
            step(r)
        };
        settled.events.extend(events);
    }
    panic!("the stack never settled");
}

fn settle(r: &mut GameRunner) -> Settled {
    settle_with(r, |_| None)
}

/// `caster` casts `spell` at `target` in response, once they have priority.
fn respond(r: &mut GameRunner, caster: PlayerId, spell: ObjectId, target: ObjectId) {
    for _ in 0..3 {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == caster) {
            break;
        }
        step(r);
    }
    let _ = r.cast(spell).target_object(target).commit();
    assert_eq!(
        zone(r, spell),
        Zone::Stack,
        "reach guard: the spell is cast"
    );
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn marked(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id].damage_marked(Reader::Outside)
}

fn plus_counters(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn is_attacking(r: &GameRunner, id: ObjectId) -> bool {
    r.state()
        .combat
        .as_ref()
        .is_some_and(|combat| combat.attackers.iter().any(|a| a.object_id == id))
}

/// Triggered abilities of `source` on the stack.
fn stacked_triggers(r: &GameRunner, source: ObjectId) -> usize {
    r.state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(&entry.kind, StackEntryKind::TriggeredAbility { source_id, .. }
                if *source_id == source)
        })
        .count()
}

/// Reach guard: `source` has no parser gap in its triggers, and `count` of them
/// are on the stack.
fn assert_triggered(r: &GameRunner, source: ObjectId, count: usize) {
    let triggers = format!("{:?}", r.state().objects[&source].trigger_definitions);
    assert!(triggers.contains("BecomesBlocked"), "{triggers}");
    assert!(!triggers.contains("Unimplemented"), "{triggers}");
    assert_eq!(stacked_triggers(r, source), count, "triggers on the stack");
}

fn hit(source: ObjectId, target: ObjectId, amount: u32) -> (ObjectId, TargetRef, u32) {
    (source, TargetRef::Object(target), amount)
}

fn assert_same_damage(settled: &Settled, expected: &[(ObjectId, TargetRef, u32)], why: &str) {
    let dealt = settled.damage();
    assert_eq!(dealt.len(), expected.len(), "{why}: {dealt:?}");
    for entry in expected {
        assert!(dealt.contains(entry), "{why}: {entry:?} not in {dealt:?}");
    }
}

// ── Ib Halfheart, Goblin Tactician ──────────────────────────────────────

/// R1 + R2: CR 509.3c: one trigger for two blockers. CR 701.21a + CR 120.1: the
/// Goblin is sacrificed and is itself the source of the 4 damage. CR 509.1g:
/// only the creatures blocking IT are dealt damage: not another attacker's
/// blocker, nor a creature that isn't blocking.
#[test]
fn ib_blocked_goblin_is_sacrificed_and_hits_exactly_its_blockers() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ib = ib(&mut s, P0);
    let goblin = piker(&mut s, P0);
    let other = bears(&mut s, P0);
    let first = mastodon(&mut s, P1);
    let second = hill_giant(&mut s, P1);
    let elsewhere = mastodon(&mut s, P1);
    let bystander = mastodon(&mut s, P1);
    let mut r = s.build();

    attack_and_block(
        &mut r,
        &[(goblin, P1), (other, P1)],
        &[(first, goblin), (second, goblin), (elsewhere, other)],
    );
    assert_triggered(&r, ib, 1);
    let settled = settle(&mut r);

    assert_eq!(settled.sacrificed(), vec![goblin]);
    assert_eq!(zone(&r, goblin), Zone::Graveyard);
    assert_same_damage(
        &settled,
        &[hit(goblin, first, 4), hit(goblin, second, 4)],
        "the Goblin deals 4 to each of its blockers",
    );
    assert_eq!(marked(&r, first), 4);
    assert_eq!(zone(&r, second), Zone::Graveyard, "4 damage kills a 3/3");
    assert_eq!(marked(&r, elsewhere), 0, "blocks another attacker");
    assert_eq!(marked(&r, bystander), 0, "isn't blocking");
    assert_eq!(zone(&r, ib), Zone::Battlefield);
}

/// R3: CR 608.2h: the sacrificed Goblin's last known deathtouch and lifelink
/// (Basilisk Collar) apply to the damage it deals.
#[test]
fn ib_sacrificed_goblin_keeps_its_last_known_keywords() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ib = ib(&mut s, P0);
    let goblin = piker(&mut s, P0);
    let collar = equipment(&mut s, "Basilisk Collar", COLLAR_TEXT);
    let blocker = mastodon(&mut s, P1);
    let mut r = s.build();
    attach(&mut r, collar, goblin);

    let life = r.life(P0);
    attack_and_block(&mut r, &[(goblin, P1)], &[(blocker, goblin)]);
    assert_triggered(&r, ib, 1);
    let settled = settle(&mut r);

    assert_same_damage(&settled, &[hit(goblin, blocker, 4)], "from the Goblin");
    assert_eq!(
        zone(&r, blocker),
        Zone::Graveyard,
        "deathtouch: 4 kills a 3/5"
    );
    assert_eq!(r.life(P0) - life, 4, "lifelink");
}

/// R21: Ib's second ability. CR 602.2b: both Mountains are the cost.
#[test]
fn ib_two_mountains_make_two_goblins() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ib = ib(&mut s, P0);
    let mountains = [
        s.add_basic_land(P0, ManaColor::Red),
        s.add_basic_land(P0, ManaColor::Red),
    ];
    let mut r = s.build();

    let tokens = make_goblins(&mut r, ib, &mountains);
    assert_eq!(tokens.len(), 2);
    for mountain in mountains {
        assert_eq!(zone(&r, mountain), Zone::Graveyard);
    }
    for token in tokens {
        let token = &r.state().objects[&token];
        assert_eq!(
            (
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            (Some(1), Some(1))
        );
        assert_eq!(token.color, vec![ManaColor::Red]);
        assert_eq!(token.controller, P0);
    }
}

/// Activate Ib's second ability, returning the Goblin tokens it created.
fn make_goblins(r: &mut GameRunner, ib: ObjectId, mountains: &[ObjectId]) -> Vec<ObjectId> {
    let _ = r.activate(ib, 0).pay_with(mountains).resolve();
    assert!(r.state().stack.is_empty(), "the ability resolved");
    r.state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &r.state().objects[id];
            obj.is_token && obj.card_types.subtypes.iter().any(|t| t == "Goblin")
        })
        .collect()
}

/// R4: two blocked Goblins, one a token, are two triggers; each deals 4 to its
/// own blocker, once. CR 111.7: the token has ceased to exist afterwards.
#[test]
fn ib_two_goblins_blocked_one_a_token() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ib = ib(&mut s, P0);
    let goblin = piker(&mut s, P0);
    s.add_enchantment_from_oracle(P0, "Fervor", FERVOR_TEXT);
    let mountains = [
        s.add_basic_land(P0, ManaColor::Red),
        s.add_basic_land(P0, ManaColor::Red),
    ];
    let first = mastodon(&mut s, P1);
    let second = mastodon(&mut s, P1);
    let mut r = s.build();
    let token = make_goblins(&mut r, ib, &mountains)[0];

    attack_and_block(
        &mut r,
        &[(goblin, P1), (token, P1)],
        &[(first, goblin), (second, token)],
    );
    assert_triggered(&r, ib, 2);
    let settled = settle(&mut r);

    assert_same_damage(
        &settled,
        &[hit(goblin, first, 4), hit(token, second, 4)],
        "each Goblin hits its own blocker",
    );
    assert_eq!((marked(&r, first), marked(&r, second)), (4, 4));
    let state = r.state();
    assert!(
        !state.battlefield.contains(&token)
            && !state.exile.contains(&token)
            && state.players.iter().all(|p| !p.graveyard.contains(&token)),
        "the token is in no zone"
    );
}

/// The shared board of the response rows: Ib, an attacking Piker blocked by a
/// Mastodon, and an unblocked bystander Goblin, with one instant in hand.
struct Response {
    r: GameRunner,
    ib: ObjectId,
    goblin: ObjectId,
    bystander: ObjectId,
    blocker: ObjectId,
    settled: Settled,
}

/// `caster` responds to Ib's trigger with `name` on the blocked Piker.
fn ib_with_response(caster: PlayerId, name: &str, text: &str) -> Response {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ib = ib(&mut s, P0);
    let goblin = piker(&mut s, P0);
    let bystander = piker(&mut s, P0);
    let blocker = mastodon(&mut s, P1);
    let spell = s
        .add_spell_to_hand_from_oracle(caster, name, true, text)
        .id();
    let mut r = s.build();
    attack_and_block(&mut r, &[(goblin, P1)], &[(blocker, goblin)]);
    assert_triggered(&r, ib, 1);
    respond(&mut r, caster, spell, goblin);
    let settled = settle(&mut r);
    assert_eq!(
        zone(&r, spell),
        Zone::Graveyard,
        "reach guard: {name} resolved"
    );
    Response {
        r,
        ib,
        goblin,
        bystander,
        blocker,
        settled,
    }
}

impl Response {
    /// Ruling (2006-09-25): "If you don't actually sacrifice the Goblin (because
    /// it was removed from the battlefield before the ability resolved, for
    /// example), no damage is dealt."
    fn assert_nothing_sacrificed_or_damaged(&self, why: &str) {
        assert!(self.settled.sacrificed().is_empty(), "{why}: no sacrifice");
        assert!(self.settled.damage().is_empty(), "{why}: no damage");
        assert_eq!(marked(&self.r, self.blocker), 0, "{why}");
        for id in [self.ib, self.bystander] {
            assert_eq!(zone(&self.r, id), Zone::Battlefield, "{why}: {id:?}");
        }
    }
}

/// R5 + R7: the Goblin leaves in response (to the hand, or destroyed), so it is
/// not sacrificed, no other Goblin is, and no damage is dealt.
#[test]
fn ib_goblin_removed_in_response_deals_no_damage() {
    let bounced = ib_with_response(P0, "Unsummon", UNSUMMON_TEXT);
    assert_eq!(zone(&bounced.r, bounced.goblin), Zone::Hand);
    bounced.assert_nothing_sacrificed_or_damaged("Unsummon");

    let killed = ib_with_response(P0, "Murder", MURDER_TEXT);
    assert_eq!(zone(&killed.r, killed.goblin), Zone::Graveyard);
    killed.assert_nothing_sacrificed_or_damaged("Murder");
}

/// R6: CR 400.7: the Piker that comes back is a new object, not "it".
#[test]
fn ib_blinked_goblin_is_not_sacrificed() {
    let blinked = ib_with_response(P0, "Cloudshift", CLOUDSHIFT_TEXT);
    assert_eq!(zone(&blinked.r, blinked.goblin), Zone::Battlefield);
    assert!(
        !is_attacking(&blinked.r, blinked.goblin),
        "reach guard: the returned Piker is a new object"
    );
    blinked.assert_nothing_sacrificed_or_damaged("Cloudshift");
}

/// R8: CR 109.5 + CR 701.21a: "sacrifice it" instructs Ib's controller, who can't
/// sacrifice a Goblin an opponent now controls; that opponent doesn't either.
#[test]
fn ib_stolen_goblin_is_not_sacrificed_by_its_new_controller() {
    let stolen = ib_with_response(P1, "Ray of Command", RAY_OF_COMMAND_TEXT);
    let goblin = &stolen.r.state().objects[&stolen.goblin];
    assert_eq!(goblin.zone, Zone::Battlefield);
    assert_eq!(goblin.controller, P1, "reach guard: P1 took it");
    stolen.assert_nothing_sacrificed_or_damaged("Ray of Command");
}

/// R9: CR 506.4: a creature removed from combat is no longer blocking it.
#[test]
fn ib_blocker_removed_from_combat_is_spared() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ib = ib(&mut s, P0);
    let goblin = piker(&mut s, P0);
    let land = s
        .add_land_from_oracle(P0, "Labyrinth of Skophos", LABYRINTH_TEXT)
        .id();
    let removed = mastodon(&mut s, P1);
    let remaining = mastodon(&mut s, P1);
    let mut r = s.build();
    attack_and_block(
        &mut r,
        &[(goblin, P1)],
        &[(removed, goblin), (remaining, goblin)],
    );
    assert_triggered(&r, ib, 1);
    pay(&mut r, P0, 4);
    activate_at(&mut r, land, 1, removed);
    let settled = settle(&mut r);

    let combat = r.state().combat.as_ref().expect("still in combat");
    assert!(
        !combat.blocker_to_attacker.contains_key(&removed),
        "reach guard: removed from combat"
    );
    assert_same_damage(&settled, &[hit(goblin, remaining, 4)], "still blocking");
    assert_eq!(marked(&r, removed), 0);
}

/// Activate `source`'s ability `index` at `target`; it is on the stack after.
/// Returns the legal targets the prompt offered, or `None` when the engine chose
/// a sole legal target itself.
fn activate_at(
    r: &mut GameRunner,
    source: ObjectId,
    index: usize,
    target: ObjectId,
) -> Option<Vec<TargetRef>> {
    let depth = r.state().stack.len();
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index: index,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activation accepted");
    let offered = if let WaitingFor::TargetSelection { target_slots, .. } = &r.state().waiting_for {
        let offered = target_slots[0].legal_targets.clone();
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("target accepted");
        Some(offered)
    } else {
        None
    };
    assert_eq!(r.state().stack.len(), depth + 1, "the ability is stacked");
    let StackEntryKind::ActivatedAbility { ability, .. } =
        &r.state().stack.back().expect("stacked").kind
    else {
        panic!("expected an activated ability");
    };
    assert_eq!(ability.targets, vec![TargetRef::Object(target)]);
    offered
}

/// R10: CR 509.3c: an effect that makes the Goblin blocked triggers Ib too.
/// Nothing is blocking it, so nothing is dealt damage.
#[test]
fn ib_goblin_blocked_by_an_effect_is_sacrificed_without_damage() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ib = ib(&mut s, P0);
    let goblin = piker(&mut s, P0);
    let bystander = mastodon(&mut s, P1);
    let beauty = s
        .add_spell_to_hand_from_oracle(P1, "Dazzling Beauty", true, DAZZLING_BEAUTY_TEXT)
        .id();
    let mut r = s.build();
    attack_and_block(&mut r, &[(goblin, P1)], &[]);
    assert_triggered(&r, ib, 0);
    respond(&mut r, P1, beauty, goblin);
    let settled = settle(&mut r);

    assert_eq!(settled.sacrificed(), vec![goblin]);
    assert_eq!(zone(&r, goblin), Zone::Graveyard);
    assert!(settled.damage().is_empty(), "{:?}", settled.damage());
    assert_eq!(marked(&r, bystander), 0);
}

/// R11: "another Goblin you control": Ib himself being blocked triggers nothing,
/// nor does an opponent's Goblin. Each half has its positive in the same board.
#[test]
fn ib_ignores_himself_and_opponents_goblins() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let tactician = ib(&mut s, P0);
    let goblin = piker(&mut s, P0);
    let on_ib = mastodon(&mut s, P1);
    let on_goblin = mastodon(&mut s, P1);
    let mut r = s.build();
    attack_and_block(
        &mut r,
        &[(tactician, P1), (goblin, P1)],
        &[(on_ib, tactician), (on_goblin, goblin)],
    );
    assert_triggered(&r, tactician, 1);
    let settled = settle(&mut r);
    assert_eq!(settled.sacrificed(), vec![goblin], "the Piker, not Ib");
    assert_same_damage(&settled, &[hit(goblin, on_goblin, 4)], "the Piker's");

    // The same attack with Ib on the attacking, then on the defending side.
    for (controller, triggers) in [(P0, 1), (P1, 0)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let tactician = ib(&mut s, controller);
        let goblin = piker(&mut s, P0);
        let blocker = mastodon(&mut s, P1);
        let mut r = s.build();
        attack_and_block(&mut r, &[(goblin, P1)], &[(blocker, goblin)]);
        assert_triggered(&r, tactician, triggers);
        let settled = settle(&mut r);
        assert_eq!(
            settled.sacrificed().len(),
            triggers,
            "Ib under {controller:?}"
        );
        assert_eq!(settled.damage().len(), triggers, "Ib under {controller:?}");
    }
}

/// R19 + R20: CR 701.21a: a sacrifice whose destination is replaced (Rest in
/// Peace) is still a sacrifice, so the damage is dealt; also when the exile is a
/// CR 616.1 choice between Rest in Peace and an opponent's Leyline of the Void.
#[test]
fn ib_goblin_exiled_by_a_replacement_was_still_sacrificed() {
    for with_leyline in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let ib = ib(&mut s, P0);
        let goblin = piker(&mut s, P0);
        s.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE_TEXT);
        if with_leyline {
            s.add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_TEXT);
        }
        let blocker = mastodon(&mut s, P1);
        let mut r = s.build();
        attack_and_block(&mut r, &[(goblin, P1)], &[(blocker, goblin)]);
        assert_triggered(&r, ib, 1);
        let mut choices = 0;
        let settled = settle_with(&mut r, |waiting| {
            matches!(waiting, WaitingFor::ReplacementChoice { player: P0, .. }).then(|| {
                choices += 1;
                GameAction::ChooseReplacement { index: 0 }
            })
        });
        assert_eq!(
            choices,
            usize::from(with_leyline),
            "CR 616.1: P0 chooses only between two replacements"
        );
        assert_eq!(zone(&r, goblin), Zone::Exile, "leyline: {with_leyline}");
        assert_eq!(settled.sacrificed(), vec![goblin]);
        assert_same_damage(&settled, &[hit(goblin, blocker, 4)], "still sacrificed");
    }
}

// ── Equipment: the equipped creature deals the damage ───────────────────

/// R12: Tormentor's Helm. Ruling: "The triggered ability triggers only once if
/// the equipped creature becomes blocked, no matter how many creatures blocked
/// it." The equipped creature, not the Helm, deals the damage.
#[test]
fn tormentors_helm_wearer_hits_defending_player_once() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let helm = equipment(&mut s, "Tormentor's Helm", HELM_TEXT);
    let wearer = hill_giant(&mut s, P0);
    let blockers = [mastodon(&mut s, P1), mastodon(&mut s, P1)];
    let mut r = s.build();
    attach(&mut r, helm, wearer);
    let life = r.life(P1);
    attack_and_block(&mut r, &[(wearer, P1)], &blockers.map(|b| (b, wearer)));
    assert_triggered(&r, helm, 1);
    let settled = settle(&mut r);
    assert_same_damage(&settled, &[(wearer, TargetRef::Player(P1), 1)], "once");
    assert_eq!(r.life(P1) - life, -1);
}

/// R13: CR 508.5a: "defending player" is the one the WEARER is attacking.
#[test]
fn tormentors_helm_hits_the_wearers_own_defending_player() {
    let mut s = GameScenario::new_n_player(3, 7);
    s.at_phase(Phase::PreCombatMain);
    let helm = equipment(&mut s, "Tormentor's Helm", HELM_TEXT);
    let wearer = hill_giant(&mut s, P0);
    let other = bears(&mut s, P0);
    let blocker = mastodon(&mut s, P2);
    let mut r = s.build();
    attach(&mut r, helm, wearer);
    let life = [r.life(P1), r.life(P2)];
    attack_and_block(&mut r, &[(other, P1), (wearer, P2)], &[(blocker, wearer)]);
    assert_triggered(&r, helm, 1);
    let _ = settle(&mut r);
    assert_eq!([r.life(P1), r.life(P2)], [life[0], life[1] - 1]);
}

/// R14: CR 508.5 (last sentence) + CR 608.2h: a wearer destroyed in response
/// still deals the damage, to the player it was attacking; so does one whose
/// Helm left.
#[test]
fn tormentors_helm_answers_after_the_wearer_or_the_helm_left() {
    for (name, text, kill_wearer) in [
        ("Murder", MURDER_TEXT, true),
        ("Disenchant", DISENCHANT_TEXT, false),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let helm = equipment(&mut s, "Tormentor's Helm", HELM_TEXT);
        let wearer = hill_giant(&mut s, P0);
        let blocker = mastodon(&mut s, P1);
        let spell = s.add_spell_to_hand_from_oracle(P0, name, true, text).id();
        let mut r = s.build();
        attach(&mut r, helm, wearer);
        let life = r.life(P1);
        attack_and_block(&mut r, &[(wearer, P1)], &[(blocker, wearer)]);
        assert_triggered(&r, helm, 1);
        let removed = if kill_wearer { wearer } else { helm };
        respond(&mut r, P0, spell, removed);
        let settled = settle(&mut r);
        assert_eq!(zone(&r, removed), Zone::Graveyard, "reach guard: {name}");
        assert_same_damage(&settled, &[(wearer, TargetRef::Player(P1), 1)], name);
        assert_eq!(r.life(P1) - life, -1, "{name}");
    }
}

/// R15: Simian Sling. Ruling: "If Simian Sling becomes blocked, Simian Sling
/// deals the damage. If the equipped creature becomes blocked, that creature
/// deals the damage, not Simian Sling."
#[test]
fn simian_sling_or_its_wearer_deals_the_damage() {
    for attached in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let sling = s
            .add_creature(P0, "Simian Sling", 1, 1)
            .as_artifact_creature()
            .with_subtypes(vec!["Equipment", "Monkey"])
            .from_oracle_text_with_keywords(&["Reconfigure"], SLING_TEXT)
            .id();
        let giant = hill_giant(&mut s, P0);
        let blocker = mastodon(&mut s, P1);
        let mut r = s.build();
        let attacker = if attached {
            pay(&mut r, P0, 2);
            let index = r.state().objects[&sling]
                .abilities
                .iter()
                .position(|a| matches!(&*a.effect, Effect::Attach { .. }))
                .expect("Reconfigure's attach ability");
            let _ = r.activate(sling, index).target_object(giant).resolve();
            assert!(
                r.state().objects[&giant].attachments.contains(&sling),
                "reach guard: reconfigured onto the Giant"
            );
            giant
        } else {
            sling
        };
        attack_and_block(&mut r, &[(attacker, P1)], &[(blocker, attacker)]);
        assert_triggered(&r, sling, 1);
        let settled = settle(&mut r);
        assert_same_damage(
            &settled,
            &[(attacker, TargetRef::Player(P1), 1)],
            "the blocked creature is the source",
        );
    }
}

/// R16: Trailblazer's Torch: each creature blocking the wearer takes 2 from it,
/// also when the wearer is destroyed in response (CR 608.2h).
#[test]
fn trailblazers_torch_hits_each_blocker_live_and_departed() {
    for murdered in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let torch = equipment(&mut s, "Trailblazer's Torch", TORCH_TEXT);
        let wearer = hill_giant(&mut s, P0);
        let blockers = [mastodon(&mut s, P1), hill_giant(&mut s, P1)];
        let bystander = mastodon(&mut s, P1);
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_TEXT)
            .id();
        let mut r = s.build();
        attach(&mut r, torch, wearer);
        attack_and_block(&mut r, &[(wearer, P1)], &blockers.map(|b| (b, wearer)));
        assert_triggered(&r, torch, 1);
        if murdered {
            respond(&mut r, P0, murder, wearer);
        }
        let settled = settle(&mut r);
        let expected = if murdered {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        };
        assert_eq!(zone(&r, wearer), expected, "reach guard");
        assert_same_damage(
            &settled,
            &blockers.map(|b| hit(wearer, b, 2)),
            "each blocker, once",
        );
        assert_eq!(marked(&r, bystander), 0);
    }
}

// ── Cards that act on the blocked attacker ──────────────────────────────

/// R17: "Whenever enchanted creature blocks or becomes blocked, it ...": "it" is
/// the enchanted creature on both halves, never the creature opposite it.
#[test]
fn gift_of_the_woods_and_ferocity_affect_the_enchanted_creature() {
    for host_attacks in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let gift = aura(&mut s, "Gift of the Woods", GIFT_TEXT);
        let attacker = hill_giant(&mut s, P0);
        let blocker = hill_giant(&mut s, P1);
        let mut r = s.build();
        let (host, opposite) = if host_attacks {
            (attacker, blocker)
        } else {
            (blocker, attacker)
        };
        attach(&mut r, gift, host);
        let life = r.life(P0);
        attack_and_block(&mut r, &[(attacker, P1)], &[(blocker, attacker)]);
        assert_eq!(stacked_triggers(&r, gift), 1);
        let _ = settle(&mut r);
        let toughness = |id: ObjectId| r.state().objects[&id].toughness(Reader::Outside);
        assert_eq!(toughness(host), Some(6), "host attacks: {host_attacks}");
        assert_eq!(toughness(opposite), Some(3), "host attacks: {host_attacks}");
        assert_eq!(r.life(P0) - life, 1);

        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let ferocity = aura(&mut s, "Ferocity", FEROCITY_TEXT);
        let attacker = hill_giant(&mut s, P0);
        let blocker = hill_giant(&mut s, P1);
        let mut r = s.build();
        let (host, opposite) = if host_attacks {
            (attacker, blocker)
        } else {
            (blocker, attacker)
        };
        attach(&mut r, ferocity, host);
        attack_and_block(&mut r, &[(attacker, P1)], &[(blocker, attacker)]);
        assert_eq!(stacked_triggers(&r, ferocity), 1);
        assert_eq!(settle(&mut r).offers, 1, "you may");
        assert_eq!(
            (plus_counters(&r, host), plus_counters(&r, opposite)),
            (1, 0),
            "host attacks: {host_attacks}"
        );
    }
}

/// R18: Pretender's Claim: CR 508.5: the lands of the player the enchanted
/// creature is attacking are tapped; its controller's aren't.
#[test]
fn pretenders_claim_taps_the_defending_players_lands() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let claim = aura(&mut s, "Pretender's Claim", CLAIM_TEXT);
    let attacker = hill_giant(&mut s, P0);
    let mine = s.add_basic_land(P0, ManaColor::Black);
    let blocker = mastodon(&mut s, P1);
    let theirs = [
        s.add_basic_land(P1, ManaColor::Green),
        s.add_basic_land(P1, ManaColor::White),
    ];
    let mut r = s.build();
    attach(&mut r, claim, attacker);
    attack_and_block(&mut r, &[(attacker, P1)], &[(blocker, attacker)]);
    assert_triggered(&r, claim, 1);
    let _ = settle(&mut r);
    for land in theirs {
        assert!(r.state().objects[&land].tapped, "defending player's land");
    }
    assert!(
        !r.state().objects[&mine].tapped,
        "the attacker's controller's"
    );
}

/// R22: She-Hulk, Wallbreaker: "that Hero" is the blocked one. CR 400.7: a Hero
/// that left, or left and returned, before the trigger resolved gets nothing.
#[test]
fn she_hulk_puts_no_counters_on_a_departed_or_returned_hero() {
    for (response, expected) in [
        (Some(("Cloudshift", CLOUDSHIFT_TEXT)), 0),
        (Some(("Murder", MURDER_TEXT)), 0),
        (None, 2),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let she_hulk = s
            .add_creature(P0, "She-Hulk, Wallbreaker", 5, 5)
            .as_legendary()
            .with_subtypes(vec!["Gamma", "Hero"])
            .from_oracle_text_with_keywords(&["Trample"], SHE_HULK_TEXT)
            .id();
        let hero = s
            .add_creature(P0, "Black Widow, Natasha Romanoff", 2, 2)
            .as_legendary()
            .with_subtypes(vec!["Human", "Assassin", "Hero"])
            .id();
        let blockers = [mastodon(&mut s, P1), mastodon(&mut s, P1)];
        let spell =
            response.map(|(name, text)| s.add_spell_to_hand_from_oracle(P0, name, true, text).id());
        let mut r = s.build();
        attack_and_block(&mut r, &[(hero, P1)], &blockers.map(|b| (b, hero)));
        assert_triggered(&r, she_hulk, 1);
        if let Some(spell) = spell {
            respond(&mut r, P0, spell, hero);
        }
        let settled = settle(&mut r);
        assert!(
            is_attacking(&r, hero) == response.is_none(),
            "reach guard: {response:?}"
        );
        let added = settled
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::CounterAdded { .. }))
            .count();
        assert_eq!(added > 0, expected > 0, "{response:?}");
        assert_eq!(plus_counters(&r, hero), expected, "{response:?}");
        let total: u32 = r
            .state()
            .objects
            .keys()
            .map(|id| plus_counters(&r, *id))
            .sum();
        assert_eq!(total, expected, "nothing else: {response:?}");
    }
}

/// R23: Gustcloak Savior: "that creature" destroyed in response is not replaced
/// by the Savior, which stays in combat and deals its damage (CR 506.4).
#[test]
fn gustcloak_savior_does_not_remove_itself_for_a_departed_creature() {
    for murdered in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let savior = s
            .add_creature(P0, "Gustcloak Savior", 3, 4)
            .with_subtypes(vec!["Bird", "Soldier"])
            .from_oracle_text_with_keywords(&["Flying"], SAVIOR_TEXT)
            .id();
        let goblin = piker(&mut s, P0);
        let blocker = mastodon(&mut s, P1);
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_TEXT)
            .id();
        let mut r = s.build();
        attack_and_block(&mut r, &[(savior, P1), (goblin, P1)], &[(blocker, goblin)]);
        assert_triggered(&r, savior, 1);
        if murdered {
            respond(&mut r, P0, murder, goblin);
        }
        let settled = settle(&mut r);
        assert_eq!(settled.offers, 1, "you may; murdered: {murdered}");
        assert!(is_attacking(&r, savior), "murdered: {murdered}");
        assert!(!is_attacking(&r, goblin), "murdered: {murdered}");
        if !murdered {
            assert_eq!(zone(&r, goblin), Zone::Battlefield);
            assert!(!r.state().objects[&goblin].tapped, "untapped");
        }
        r.combat_damage().assert_life_delta(P1, -3);
    }
}

/// R24: Cunning Evasion returns the blocked creature, not the new object it
/// became (CR 400.7).
#[test]
fn cunning_evasion_does_not_return_a_blinked_attacker() {
    for blinked in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let evasion = s
            .add_enchantment_from_oracle(P0, "Cunning Evasion", EVASION_TEXT)
            .id();
        let attacker = hill_giant(&mut s, P0);
        let blocker = mastodon(&mut s, P1);
        let cloudshift = s
            .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT_TEXT)
            .id();
        let mut r = s.build();
        attack_and_block(&mut r, &[(attacker, P1)], &[(blocker, attacker)]);
        assert_triggered(&r, evasion, 1);
        if blinked {
            respond(&mut r, P0, cloudshift, attacker);
        }
        let _ = settle(&mut r);
        let expected = if blinked {
            Zone::Battlefield
        } else {
            Zone::Hand
        };
        assert_eq!(zone(&r, attacker), expected, "blinked: {blinked}");
        assert_eq!(zone(&r, blocker), Zone::Battlefield);
    }
}

// ── "that's blocking it" ────────────────────────────────────────────────

/// R25: Labyrinth Raptor: CR 508.5a: the player the blocked creature is
/// attacking sacrifices, though the Raptor itself attacks someone else; and only
/// a creature blocking it can be chosen. Ruling: "the blocking creature remains
/// blocking" and the attacker stays blocked.
#[test]
fn labyrinth_raptor_makes_the_blockers_controller_sacrifice_a_blocker() {
    let mut s = GameScenario::new_n_player(3, 7);
    s.at_phase(Phase::PreCombatMain);
    let raptor = s
        .add_creature(P0, "Labyrinth Raptor", 2, 2)
        .with_subtypes(vec!["Nightmare", "Dinosaur"])
        .from_oracle_text_with_keywords(&["Menace"], RAPTOR_TEXT)
        .id();
    let brute = s
        .add_creature(P0, "Boggart Brute", 3, 2)
        .with_subtypes(vec!["Goblin", "Warrior"])
        .from_oracle_text_with_keywords(
            &["Menace"],
            "Menace (This creature can't be blocked except by two or more creatures.)",
        )
        .id();
    let bystander_of_p1 = mastodon(&mut s, P1);
    let kept = mastodon(&mut s, P2);
    let chosen = hill_giant(&mut s, P2);
    let not_blocking = bears(&mut s, P2);
    let mut r = s.build();
    attack_and_block(
        &mut r,
        &[(raptor, P1), (brute, P2)],
        &[(kept, brute), (chosen, brute)],
    );
    assert_triggered(&r, raptor, 1);

    let mut asked = Vec::new();
    let settled = settle_with(&mut r, |waiting| match waiting {
        WaitingFor::EffectZoneChoice { player, cards, .. } => {
            asked.push((*player, cards.clone()));
            Some(GameAction::SelectCards {
                cards: vec![chosen],
            })
        }
        _ => None,
    });

    assert_eq!(asked.len(), 1, "{asked:?}");
    let (player, mut offered) = asked.remove(0);
    assert_eq!(player, P2, "the player the Brute is attacking");
    offered.sort();
    let mut blockers = vec![kept, chosen];
    blockers.sort();
    assert_eq!(offered, blockers, "exactly the Brute's blockers");
    assert_eq!(settled.sacrificed(), vec![chosen]);
    for id in [bystander_of_p1, kept, not_blocking] {
        assert_eq!(zone(&r, id), Zone::Battlefield);
    }
    let combat = r.state().combat.as_ref().expect("still in combat");
    assert!(combat
        .attackers
        .iter()
        .any(|a| a.object_id == brute && a.blocked));
}

/// R26: Arc Spitter grants the wearer an ability, so "it" is the wearer: only a
/// creature blocking the wearer is a legal target, and the wearer deals the
/// damage (CR 509.1g + CR 120.1).
#[test]
fn arc_spitter_wearer_targets_only_its_blockers() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spitter = equipment(&mut s, "Arc Spitter", SPITTER_TEXT);
    let wearer = hill_giant(&mut s, P0);
    let blocker = mastodon(&mut s, P1);
    let not_blocking = bears(&mut s, P1);
    let mut r = s.build();
    attach(&mut r, spitter, wearer);
    attack_and_block(&mut r, &[(wearer, P1)], &[(blocker, wearer)]);
    let index = r.state().objects[&wearer]
        .abilities
        .iter()
        .position(|a| matches!(&*a.effect, Effect::DealDamage { .. }))
        .expect("reach guard: the granted ability");
    pay(&mut r, P0, 1);
    if let Some(offered) = activate_at(&mut r, wearer, index, blocker) {
        assert_eq!(offered, vec![TargetRef::Object(blocker)]);
    }
    let settled = settle(&mut r);
    assert_same_damage(&settled, &[hit(wearer, blocker, 1)], "from the wearer");
    assert_eq!((marked(&r, blocker), marked(&r, not_blocking)), (1, 0));
}

// ── Parsed shapes ───────────────────────────────────────────────────────

fn becomes_blocked_trigger(
    name: &str,
    text: &str,
    keywords: &[&str],
    types: &[&str],
    subtypes: &[&str],
) -> TriggerDefinition {
    let owned = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    parse_oracle_text(
        text,
        name,
        &owned(keywords),
        &owned(types),
        &owned(subtypes),
    )
    .triggers
    .into_iter()
    .find(|t| t.mode == TriggerMode::BecomesBlocked)
    .unwrap_or_else(|| panic!("{name}: no becomes-blocked trigger"))
}

fn execute(trigger: &TriggerDefinition) -> &AbilityDefinition {
    trigger.execute.as_deref().expect("a trigger body")
}

fn assert_no_gap(name: &str, trigger: &TriggerDefinition) {
    let shape = format!("{trigger:?}");
    assert!(!shape.contains("Unimplemented"), "{name}: {shape}");
}

/// "creature blocking it", where "it" is the event's blocked attacker.
fn blocking_the_event_attacker() -> TypedFilter {
    TypedFilter::creature().properties(vec![FilterProp::CombatRelation {
        relation: CombatRelation::BlockPairing {
            direction: BlockPairDirection::CandidateIsBlocker,
            scope: None,
        },
        subject: CombatRelationSubject::EventParentTarget,
    }])
}

fn damage_to_each_blocker(value: i32) -> Effect {
    Effect::DamageAll {
        amount: QuantityExpr::Fixed { value },
        target: TargetFilter::Typed(blocking_the_event_attacker()),
        player_filter: None,
        damage_source: Some(DamageSource::TriggeringSource),
    }
}

/// A1 SHAPE: Ib's trigger.
#[test]
fn ib_parses_to_your_sacrifice_then_the_goblins_damage() {
    let trigger = becomes_blocked_trigger(IB, IB_TEXT, &[], &["Creature"], &["Goblin", "Advisor"]);
    assert_no_gap(IB, &trigger);
    let sacrifice = execute(&trigger);
    assert_eq!(
        *sacrifice.effect,
        Effect::Sacrifice {
            target: TargetFilter::TriggeringSource,
            count: SacrificeSelection::default(),
            min_count: 0,
        }
    );
    let damage = sacrifice.sub_ability.as_deref().expect("if you do");
    assert_eq!(damage.sub_link, SubAbilityLink::SequentialSibling);
    assert_eq!(
        damage.condition,
        Some(AbilityCondition::EffectOutcome {
            signal: EffectOutcomeSignal::OptionalEffectPerformed,
        })
    );
    assert_eq!(*damage.effect, damage_to_each_blocker(4));
    assert!(damage.sub_ability.is_none());
}

/// A2 SHAPE: Trailblazer's Torch.
#[test]
fn trailblazers_torch_parses_to_the_wearers_damage() {
    let name = "Trailblazer's Torch";
    let trigger =
        becomes_blocked_trigger(name, TORCH_TEXT, &["Equip"], &["Artifact"], &["Equipment"]);
    assert_no_gap(name, &trigger);
    assert_eq!(*execute(&trigger).effect, damage_to_each_blocker(2));
}

/// A3 + A4 SHAPE: Tormentor's Helm and Simian Sling.
#[test]
fn helm_and_sling_parse_to_the_blocked_creatures_damage() {
    for (name, text, keyword, types, subtypes) in [
        (
            "Tormentor's Helm",
            HELM_TEXT,
            "Equip",
            &["Artifact"][..],
            &["Equipment"][..],
        ),
        (
            "Simian Sling",
            SLING_TEXT,
            "Reconfigure",
            &["Artifact", "Creature"][..],
            &["Equipment", "Monkey"][..],
        ),
    ] {
        let trigger = becomes_blocked_trigger(name, text, &[keyword], types, subtypes);
        assert_no_gap(name, &trigger);
        assert_eq!(
            *execute(&trigger).effect,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                },
                damage_source: Some(DamageSource::TriggeringSource),
                excess: None,
            },
            "{name}"
        );
    }
}

/// A5 SHAPE: Laccolith Rig's damage half binds; "the first creature assigns no
/// combat damage" stays an honest gap.
#[test]
fn laccolith_rig_binds_its_damage_and_keeps_its_second_gap() {
    let trigger = becomes_blocked_trigger(
        "Laccolith Rig",
        RIG_TEXT,
        &["Enchant"],
        &["Enchantment"],
        &["Aura"],
    );
    let damage = execute(&trigger);
    assert!(trigger.optional || damage.optional, "you may: {trigger:?}");
    assert_eq!(
        *damage.effect,
        Effect::DealDamage {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::EventSource,
                    target_slot: Default::default(),
                },
            },
            target: TargetFilter::Typed(TypedFilter::creature()),
            damage_source: Some(DamageSource::TriggeringSource),
            excess: None,
        }
    );
    let rider = damage.sub_ability.as_deref().expect("the second clause");
    assert!(
        matches!(&*rider.effect, Effect::Unimplemented { name, .. } if name == "unrecognized_clause_head"),
        "{rider:?}"
    );
}

/// A6 SHAPE: Labyrinth Raptor's "that's blocking it" qualifier.
#[test]
fn labyrinth_raptor_parses_the_blocking_qualifier() {
    let name = "Labyrinth Raptor";
    let trigger = becomes_blocked_trigger(
        name,
        RAPTOR_TEXT,
        &["Menace"],
        &["Creature"],
        &["Nightmare", "Dinosaur"],
    );
    assert_no_gap(name, &trigger);
    assert_eq!(
        *execute(&trigger).effect,
        Effect::Sacrifice {
            target: TargetFilter::Typed(blocking_the_event_attacker().controller(
                ControllerRef::DefendingPlayer {
                    reading: AttackRelationReading::Current,
                }
            )),
            count: SacrificeSelection::default(),
            min_count: 0,
        }
    );
}

/// A7 SHAPE: in Arc Spitter's granted ability "it" is the ability's own source.
#[test]
fn arc_spitter_parses_the_granted_abilitys_blocking_target() {
    let parsed = parse_oracle_text(
        SPITTER_TEXT,
        "Arc Spitter",
        &["Equip".to_string()],
        &["Artifact".to_string()],
        &["Equipment".to_string()],
    );
    let granted: Vec<_> = parsed
        .statics
        .iter()
        .flat_map(|def| def.modifications.iter())
        .filter_map(|modification| match modification {
            ContinuousModification::GrantAbility { definition } => Some(definition),
            _ => None,
        })
        .collect();
    assert_eq!(granted.len(), 1, "{:?}", parsed.statics);
    let Effect::DealDamage { amount, target, .. } = &*granted[0].effect else {
        panic!("{:?}", granted[0]);
    };
    assert_eq!(*amount, QuantityExpr::Fixed { value: 1 });
    assert_eq!(
        *target,
        TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::BlockingSource]))
    );
}
