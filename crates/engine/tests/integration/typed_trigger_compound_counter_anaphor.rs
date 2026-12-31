//! "Tap target creature … and put a stun counter on it" under a typed trigger
//! subject: the counter goes on the announced target, not on the ability's
//! source or on the object the trigger event names.
//!
//! Grappling Kraken:
//!   Landfall — Whenever a land you control enters, tap target creature an
//!   opponent controls and put a stun counter on it.
//! Fear of Sleep Paralysis:
//!   Eerie — Whenever this creature or another enchantment you control enters
//!   and whenever you fully unlock a Room, tap up to one target creature and put
//!   a stun counter on it.
//! Mjölnir, Storm Hammer:
//!   Whenever equipped creature attacks, tap target creature defending player
//!   controls and put a stun counter on it. Then Mjölnir deals damage to each
//!   opponent equal to the number of tapped creatures that opponent controls.
//!
//! CR 608.2c: read the whole instruction — the only object named before "it" is
//! the announced target. CR 115.1d: "target creature …" makes the triggered
//! ability targeted; CR 603.3d: its target is chosen as it goes on the stack.
//! CR 122.1d: the stun counter is the replacement that stops untapping.
//!
//! Red at base: the typed trigger subject skipped the continuation's anaphor
//! rewrite, so the stun counter landed on the ability's source.
//!
//! The same sentence as a LATER instruction (Snaremaster Sprite, Stunning Shot): the
//! head keeps the target it announces instead of taking an earlier instruction's. Mind
//! Spiral's, which needs a promised gift, is held back.

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{CastPaymentMode, GameState, TargetSelectionSlot, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const GRAPPLING_KRAKEN: &str = "Landfall — Whenever a land you control enters, tap target creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)";
const FEAR_OF_SLEEP_PARALYSIS: &str = "Flying\nEerie — Whenever this creature or another enchantment you control enters and whenever you fully unlock a Room, tap up to one target creature and put a stun counter on it.\nStun counters can't be removed from permanents your opponents control. (They won't untap if they have stun counters.)";
const MJOLNIR_STORM_HAMMER: &str = "When Mjölnir enters, attach it to target legendary creature you control.\nWhenever equipped creature attacks, tap target creature defending player controls and put a stun counter on it. Then Mjölnir deals damage to each opponent equal to the number of tapped creatures that opponent controls.\nEquip {4}";
const SNAREMASTER_SPRITE: &str = "Flying\nWhen this creature enters, you may pay {2}. When you do, tap target creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)";
const STUNNING_SHOT: &str = "Put two +1/+1 counters on up to one target creature you control. Tap up to one target creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)";
const MIND_SPIRAL: &str = "Gift a tapped Fish (You may promise an opponent a gift as you cast this spell. If you do, they create a tapped 1/1 blue Fish creature token before its other effects.)\nTarget player draws three cards. If the gift was promised, tap target creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)";

fn counters(state: &GameState, id: ObjectId, kind: CounterType) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn stun(state: &GameState, id: ObjectId) -> u32 {
    counters(state, id, CounterType::Stun)
}

fn tapped(state: &GameState, id: ObjectId) -> bool {
    state.objects[&id].tapped
}

/// Completion boundary: priority returned with nothing left on the stack.
fn settled(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty()
}

/// The pending trigger's single target slot. Panics unless the engine is
/// waiting on `TriggerTargetSelection` — the prompt is asserted unconditionally.
fn trigger_target_slot(runner: &GameRunner) -> TargetSelectionSlot {
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected TriggerTargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1, "one target slot: {target_slots:?}");
    target_slots[0].clone()
}

fn legal_objects(slot: &TargetSelectionSlot) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = slot
        .legal_targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

/// Answer the pending trigger target prompt with `target`, then pass priority
/// until the stack is empty. Any other prompt fails the test. Returns every
/// event emitted from the answer through completion.
fn choose_and_settle(runner: &mut GameRunner, target: Option<ObjectId>) -> Vec<GameEvent> {
    let mut events = choose(runner, target);
    events.extend(settle(runner));
    events
}

fn choose(runner: &mut GameRunner, target: Option<ObjectId>) -> Vec<GameEvent> {
    runner
        .act(GameAction::ChooseTarget {
            target: target.map(TargetRef::Object),
        })
        .expect("target choice accepted")
        .events
}

fn settle(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..32 {
        if settled(runner.state()) {
            return events;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt while resolving: {other:?}"),
        };
        events.extend(runner.act(action).expect("priority pass accepted").events);
    }
    panic!(
        "trigger did not resolve; waiting on {:?}",
        runner.state().waiting_for
    );
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("land play accepted");
}

struct KrakenBoard {
    runner: GameRunner,
    kraken: ObjectId,
    a: ObjectId,
    b: ObjectId,
    land: ObjectId,
}

fn kraken_board() -> KrakenBoard {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let kraken = s
        .add_creature(P0, "Grappling Kraken", 5, 6)
        .from_oracle_text_with_keywords(&["Landfall"], GRAPPLING_KRAKEN)
        .id();
    let a = s.add_creature(P1, "Opponent Bear", 2, 2).id();
    let b = s.add_creature(P1, "Opponent Ogre", 3, 3).id();
    let land = s.add_land_to_hand(P0, "Island").id();
    KrakenBoard {
        runner: s.build(),
        kraken,
        a,
        b,
        land,
    }
}

/// R-1: the land entering (the trigger event's object, CR 603.2), the Kraken
/// (the source) and the chosen creature are three different objects; only the
/// chosen one — the second of two candidates — receives the counter.
#[test]
fn grappling_kraken_landfall_stuns_the_chosen_target_not_itself() {
    let KrakenBoard {
        mut runner,
        kraken,
        a,
        b,
        land,
    } = kraken_board();
    play_land(&mut runner, land);
    let slot = trigger_target_slot(&runner);
    assert_eq!(
        legal_objects(&slot),
        sorted(vec![a, b]),
        "only creatures an opponent controls are legal"
    );
    choose_and_settle(&mut runner, Some(b));
    let state = runner.state();
    assert!(
        tapped(state, b),
        "the tap head resolved on the chosen target"
    );
    assert_eq!(
        stun(state, b),
        1,
        "the stun counter goes on the tapped target"
    );
    assert_eq!(stun(state, kraken), 0, "the source gets no stun counter");
    assert!(!tapped(state, a), "the other candidate is untouched");
    assert_eq!(stun(state, a), 0);
    assert_eq!(
        stun(state, land),
        0,
        "the entering land gets no stun counter"
    );
    assert!(settled(state));
}

/// R-2: Grappling Kraken ruling — "You may target a creature that's already
/// tapped with Grappling Kraken's ability. In that case, you'll just put a stun
/// counter on that creature." Tapping an already-tapped permanent does nothing
/// (CR 701.26a), and the continuation still resolves.
#[test]
fn grappling_kraken_stuns_an_already_tapped_target() {
    let KrakenBoard {
        mut runner,
        kraken,
        a,
        b,
        land,
    } = kraken_board();
    runner.state_mut().objects.get_mut(&b).unwrap().tapped = true;
    play_land(&mut runner, land);
    let slot = trigger_target_slot(&runner);
    assert_eq!(legal_objects(&slot), sorted(vec![a, b]));
    choose_and_settle(&mut runner, Some(b));
    let state = runner.state();
    assert!(tapped(state, b));
    assert_eq!(
        stun(state, b),
        1,
        "an already-tapped target still gets the counter"
    );
    assert_eq!(stun(state, kraken), 0, "the source gets no stun counter");
    assert!(settled(state));
}

struct FearBoard {
    runner: GameRunner,
    fear: ObjectId,
    a: ObjectId,
    c: ObjectId,
    filler: ObjectId,
}

/// A textless land that is also an enchantment (an object can have several
/// card types, CR 205.2b): playing it is "another enchantment you control"
/// entering, with no casting machinery between the entry and the trigger. One
/// entering enchantment, so exactly one eerie trigger goes on the stack.
fn fear_board() -> FearBoard {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let fear = s
        .add_creature(P0, "Fear of Sleep Paralysis", 6, 6)
        .from_oracle_text_with_keywords(&["Eerie", "Flying"], FEAR_OF_SLEEP_PARALYSIS)
        .id();
    let a = s.add_creature(P1, "Opponent Bear", 2, 2).id();
    let c = s.add_creature(P0, "Own Bear", 2, 2).id();
    let mut filler = s.add_land_to_hand(P0, "Filler Enchantment Land");
    filler.as_enchantment();
    let filler = filler.id();
    FearBoard {
        runner: s.build(),
        fear,
        a,
        c,
        filler,
    }
}

/// R-3: an `Or{SelfRef, Typed}` trigger subject; the counter goes on the chosen
/// creature, not on Fear (the source) or the entering enchantment.
#[test]
fn fear_of_sleep_paralysis_eerie_stuns_the_chosen_creature() {
    let FearBoard {
        mut runner,
        fear,
        a,
        c,
        filler,
    } = fear_board();
    play_land(&mut runner, filler);
    let slot = trigger_target_slot(&runner);
    assert!(slot.optional, "\"up to one target\" is an optional slot");
    let legal = legal_objects(&slot);
    assert!(
        legal.contains(&a) && legal.contains(&c),
        "any creature is legal, got {legal:?}"
    );
    choose_and_settle(&mut runner, Some(a));
    let state = runner.state();
    assert!(
        tapped(state, a),
        "the tap head resolved on the chosen target"
    );
    assert_eq!(
        stun(state, a),
        1,
        "the stun counter goes on the tapped target"
    );
    assert_eq!(stun(state, fear), 0, "the source gets no stun counter");
    assert_eq!(stun(state, filler), 0, "the entering enchantment gets none");
    assert!(!tapped(state, c));
    assert_eq!(stun(state, c), 0);
    assert!(settled(state));
}

/// R-4: CR 115.6 + CR 601.2c — "up to one" lets zero targets be chosen; the
/// number is announced before the targets. With no target there is nothing for
/// "it" to name, so no permanent gets a stun counter.
#[test]
fn fear_of_sleep_paralysis_with_no_target_places_no_stun_counter() {
    let FearBoard {
        mut runner,
        fear,
        a,
        c,
        filler,
    } = fear_board();
    play_land(&mut runner, filler);
    let slot = trigger_target_slot(&runner);
    assert!(slot.optional, "\"up to one target\" is an optional slot");
    let events = choose_and_settle(&mut runner, None);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Tap,
                source_id,
                ..
            } if *source_id == fear
        )),
        "reach guard: Fear's trigger resolved its tap head, got {events:?}"
    );
    let state = runner.state();
    for (name, id) in [("Fear", fear), ("filler", filler), ("A", a), ("C", c)] {
        assert_eq!(stun(state, id), 0, "{name} must get no stun counter");
    }
    assert!(settled(state));
}

/// R-5: "Whenever equipped creature attacks" (an `AttachedTo` trigger subject).
/// The attacking equipped creature, the Equipment (the source) and the chosen
/// defending creature are distinct; only the chosen creature gets the counter.
/// The following damage instruction counts each opponent’s tapped creatures
/// after the tap instruction resolves.
#[test]
fn mjolnir_equipped_attack_stuns_the_target_and_counts_each_opponents_tapped_creatures() {
    const P2: PlayerId = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let hammer = s
        .add_artifact_from_oracle(P0, "Mjölnir, Storm Hammer", MJOLNIR_STORM_HAMMER)
        .as_legendary()
        .with_subtypes(vec!["Equipment"])
        .id();
    let host = s.add_creature(P0, "Hero", 3, 3).id();
    let a = s.add_creature(P1, "Opponent Bear", 2, 2).id();
    let b = s.add_creature(P1, "Opponent Ogre", 3, 3).id();
    let c = s.add_creature(P2, "Other Opponent Bear", 2, 2).id();
    let d = s.add_creature(P2, "Other Opponent Ogre", 3, 3).id();
    let mut runner = s.build();
    {
        let state = runner.state_mut();
        for id in [c, d] {
            state.objects.get_mut(&id).unwrap().tapped = true;
        }
        state.objects.get_mut(&hammer).unwrap().attached_to = Some(AttachTarget::Object(host));
        state
            .objects
            .get_mut(&host)
            .unwrap()
            .attachments
            .push(hammer);
        state.layers_dirty.mark_full();
    }
    runner.advance_to_phase(Phase::DeclareAttackers);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(host, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("attack declared");
    let slot = trigger_target_slot(&runner);
    assert_eq!(
        legal_objects(&slot),
        sorted(vec![a, b]),
        "only creatures the defending player controls are legal"
    );
    let life_before = (runner.life(P1), runner.life(P2));
    choose_and_settle(&mut runner, Some(b));
    assert_eq!(runner.life(P1), life_before.0 - 1, "newly tapped target");
    assert_eq!(runner.life(P2), life_before.1 - 2, "two tapped creatures");
    let state = runner.state();
    assert!(
        tapped(state, b),
        "the tap head resolved on the chosen target"
    );
    assert_eq!(
        stun(state, b),
        1,
        "the stun counter goes on the tapped target"
    );
    assert_eq!(stun(state, hammer), 0, "the Equipment gets no stun counter");
    assert_eq!(
        stun(state, host),
        0,
        "the attacking equipped creature gets none"
    );
    assert_eq!(stun(state, a), 0);
    assert!(settled(state));
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast accepted");
}

fn floating_mana(state: &GameState) -> usize {
    state.players[P0.0 as usize].mana_pool.total()
}

struct SpriteBoard {
    runner: GameRunner,
    sprite: ObjectId,
    own: ObjectId,
    /// The opponent's creatures.
    theirs: Vec<ObjectId>,
}

/// Cast the Sprite with exactly {2} floating, resolve it and answer its one "you may pay
/// {2}" with `pay`. `theirs` gives the tapped state of each creature the opponent controls.
/// Stops at the reflexive's target prompt, or settled when there is none.
fn sprite_board(pay: bool, theirs: &[bool]) -> SpriteBoard {
    sprite_board_in(GameScenario::new(), pay, theirs)
}

/// [`sprite_board`] in a scenario that already holds other cards.
fn sprite_board_in(mut s: GameScenario, pay: bool, theirs: &[bool]) -> SpriteBoard {
    s.at_phase(Phase::PreCombatMain);
    // No mana cost: the floating mana pays the trigger only.
    let sprite = s
        .add_creature_to_hand_from_oracle(P0, "Snaremaster Sprite", 1, 1, SNAREMASTER_SPRITE)
        .id();
    let own = s.add_creature(P0, "Own Bear", 2, 2).id();
    let opposing: Vec<ObjectId> = theirs
        .iter()
        .map(|_| s.add_creature(P1, "Opponent Bear", 2, 2).id())
        .collect();
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 2],
    );
    let mut runner = s.build();
    for (id, tapped) in opposing.iter().zip(theirs) {
        runner.state_mut().objects.get_mut(id).unwrap().tapped = *tapped;
    }

    cast(&mut runner, sprite);
    let mut payment_prompts = 0;
    for _ in 0..32 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => break,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                payment_prompts += 1;
                assert_eq!(floating_mana(runner.state()), 2, "the {{2}} is still there");
                GameAction::DecideOptionalEffect { accept: pay }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the Sprite's trigger advances");
    }
    assert_eq!(payment_prompts, 1, "\"you may pay {{2}}\" is asked once");
    assert_eq!(runner.state().objects[&sprite].zone, Zone::Battlefield);
    assert_eq!(
        floating_mana(runner.state()),
        if pay { 0 } else { 2 },
        "paying spends the {{2}}"
    );
    SpriteBoard {
        runner,
        sprite,
        own,
        theirs: opposing,
    }
}

/// Neither tapped nor stunned.
fn assert_untouched(state: &GameState, ids: &[ObjectId]) {
    for &id in ids {
        assert!(!tapped(state, id), "{id:?} is not tapped");
        assert_eq!(stun(state, id), 0, "{id:?} has no stun counter");
    }
}

/// CR 603.12 + CR 603.3d: "When you do" is a reflexive trigger, and it announces its own
/// target as it goes on the stack: a creature an opponent controls, not the Sprite.
#[test]
fn snaremaster_sprite_reflexive_stuns_the_chosen_target_not_itself() {
    let SpriteBoard {
        mut runner,
        sprite,
        own,
        theirs,
    } = sprite_board(true, &[false, false]);
    let slot = trigger_target_slot(&runner);
    assert_eq!(
        legal_objects(&slot),
        sorted(theirs.clone()),
        "only creatures an opponent controls are legal"
    );
    choose_and_settle(&mut runner, Some(theirs[1]));
    let state = runner.state();
    assert!(tapped(state, theirs[1]), "the chosen creature is tapped");
    assert_eq!(stun(state, theirs[1]), 1, "and gets the stun counter");
    assert_untouched(state, &[sprite, own, theirs[0]]);

    let committed = ConfirmedMisparses::committed();
    assert!(
        !committed.is_empty(),
        "reach guard: the committed misparse census loads"
    );
    for card in ["snaremaster sprite", "stunning shot"] {
        assert_eq!(committed.class_of(card), None, "{card}'s row is retired");
    }
}

/// Snaremaster Sprite ruling: a creature that is already tapped may be chosen, and it still
/// gets the stun counter.
#[test]
fn snaremaster_sprite_stuns_an_already_tapped_target() {
    let SpriteBoard {
        mut runner,
        sprite,
        own,
        theirs,
    } = sprite_board(true, &[false, true]);
    assert_eq!(
        legal_objects(&trigger_target_slot(&runner)),
        sorted(theirs.clone())
    );
    choose_and_settle(&mut runner, Some(theirs[1]));
    let state = runner.state();
    assert!(tapped(state, theirs[1]));
    assert_eq!(stun(state, theirs[1]), 1);
    assert_untouched(state, &[sprite, own, theirs[0]]);
}

/// CR 603.12: without the payment there is no reflexive trigger, so nothing is targeted.
#[test]
fn snaremaster_sprite_declined_payment_does_nothing() {
    let SpriteBoard {
        runner,
        sprite,
        own,
        theirs,
    } = sprite_board(false, &[false, false]);
    let state = runner.state();
    assert!(settled(state), "no target prompt: {:?}", state.waiting_for);
    assert_untouched(state, &[sprite, own, theirs[0], theirs[1]]);
}

/// CR 603.3d: a triggered ability with no legal target is removed from the stack.
#[test]
fn snaremaster_sprite_without_a_legal_target_does_nothing() {
    let SpriteBoard {
        runner,
        sprite,
        own,
        ..
    } = sprite_board(true, &[]);
    let state = runner.state();
    assert!(settled(state), "no target prompt: {:?}", state.waiting_for);
    assert_untouched(state, &[sprite, own]);
}

/// CR 608.2b: the only target left, so the reflexive doesn't resolve. In particular
/// nothing falls back to the ability's source.
#[test]
fn snaremaster_sprite_target_gone_does_not_fall_back_to_the_source() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut s = GameScenario::new();
    let murder = s.add_real_card(P1, "Murder", Zone::Hand, db);
    s.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 3],
    );
    let SpriteBoard {
        mut runner,
        sprite,
        own,
        theirs,
    } = sprite_board_in(s, true, &[false, false]);
    choose(&mut runner, Some(theirs[1]));
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the reflexive is on the stack"
    );
    let reflexive = runner.state().stack[0].id;
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority with the reflexive on the stack");
    let outcome = runner.cast(murder).target_object(theirs[1]).resolve();
    assert_eq!(
        outcome.zone_of(theirs[1]),
        Zone::Graveyard,
        "reach guard: Murder destroyed the chosen creature"
    );
    assert!(
        outcome.events().contains(&GameEvent::StackResolved {
            object_id: reflexive,
            outcome: StackResolutionOutcome::AllTargetsIllegal,
        }),
        "the reflexive's only target is illegal, so it doesn't resolve"
    );
    assert_untouched(outcome.state(), &[sprite, own, theirs[0]]);
}

/// The prompts a spell raised on its way from hand to resolution.
struct CastPrompts {
    /// The target slots of the announcement, in order.
    slots: Vec<TargetSelectionSlot>,
    gift_prompts: usize,
}

/// Cast `spell`, give `answers` to its target slots in order (`None` declines an "up to one"
/// slot), promise no gift, and resolve it.
fn cast_and_settle(
    runner: &mut GameRunner,
    spell: ObjectId,
    answers: &[Option<TargetRef>],
) -> CastPrompts {
    cast(runner, spell);
    let mut prompts = CastPrompts {
        slots: vec![],
        gift_prompts: 0,
    };
    for _ in 0..32 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return prompts,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalCostChoice { .. } => {
                prompts.gift_prompts += 1;
                GameAction::DecideOptionalCost { index: 1 }
            }
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                prompts.slots.clone_from(target_slots);
                let target = answers
                    .get(selection.current_slot)
                    .unwrap_or_else(|| panic!("unexpected target slot: {target_slots:?}"))
                    .clone();
                GameAction::ChooseTarget { target }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the cast advances");
    }
    panic!(
        "the spell did not resolve: {:?}",
        runner.state().waiting_for
    );
}

struct ShotBoard {
    runner: GameRunner,
    ours: ObjectId,
    theirs: ObjectId,
}

/// Cast Stunning Shot and resolve it, choosing or declining each of its two targets.
fn stunning_shot(choose_ours: bool, choose_theirs: bool) -> ShotBoard {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let shot = s
        .add_spell_to_hand_from_oracle(P0, "Stunning Shot", false, STUNNING_SHOT)
        .id();
    let ours = s.add_creature(P0, "Own Bear", 2, 2).id();
    let theirs = s.add_creature(P1, "Opponent Bear", 2, 2).id();
    let mut runner = s.build();
    let prompts = cast_and_settle(
        &mut runner,
        shot,
        &[
            choose_ours.then_some(TargetRef::Object(ours)),
            choose_theirs.then_some(TargetRef::Object(theirs)),
        ],
    );
    // CR 601.2c: both targets are announced as the spell is cast.
    assert_eq!(
        prompts.slots.len(),
        2,
        "each instruction announces its own target: {:?}",
        prompts.slots
    );
    for (slot, id) in prompts.slots.iter().zip([ours, theirs]) {
        assert!(slot.optional, "\"up to one target\" is an optional slot");
        assert_eq!(legal_objects(slot), vec![id]);
    }
    ShotBoard {
        runner,
        ours,
        theirs,
    }
}

/// CR 608.2c: "it" is the opponent's creature the second instruction tapped, not the
/// creature the first one put +1/+1 counters on.
#[test]
fn stunning_shot_stuns_the_opponents_creature() {
    let ShotBoard {
        runner,
        ours,
        theirs,
    } = stunning_shot(true, true);
    let state = runner.state();
    assert_eq!(counters(state, ours, CounterType::Plus1Plus1), 2);
    assert_untouched(state, &[ours]);
    assert!(tapped(state, theirs), "the opponent's creature is tapped");
    assert_eq!(stun(state, theirs), 1, "and gets the stun counter");
}

/// CR 115.6: with no second target there is nothing to tap and nothing for "it" to name.
#[test]
fn stunning_shot_second_target_declined() {
    let ShotBoard {
        runner,
        ours,
        theirs,
    } = stunning_shot(true, false);
    let state = runner.state();
    assert_eq!(counters(state, ours, CounterType::Plus1Plus1), 2);
    assert_untouched(state, &[ours, theirs]);
}

/// CR 115.6: declining the first target leaves the second instruction whole.
#[test]
fn stunning_shot_first_target_declined() {
    let ShotBoard {
        runner,
        ours,
        theirs,
    } = stunning_shot(false, true);
    let state = runner.state();
    assert_eq!(counters(state, ours, CounterType::Plus1Plus1), 0);
    assert_untouched(state, &[ours]);
    assert!(tapped(state, theirs));
    assert_eq!(stun(state, theirs), 1);
}

/// Cast Mind Spiral without promising the gift, beside one creature `controller` controls.
/// Returns that creature.
fn mind_spiral_without_the_gift(controller: PlayerId) -> (GameRunner, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spiral = s
        .add_spell_to_hand(P0, "Mind Spiral", false)
        .from_oracle_text_with_keywords(&["Gift"], MIND_SPIRAL)
        .id();
    let creature = s.add_creature(controller, "Bear", 2, 2).id();
    s.with_library_top(P0, &["One", "Two", "Three", "Four"]);
    let mut runner = s.build();
    let prompts = cast_and_settle(&mut runner, spiral, &[Some(TargetRef::Player(P0))]);
    assert_eq!(prompts.gift_prompts, 1, "the gift is offered once");
    assert_eq!(
        prompts.slots.len(),
        1,
        "only the player is a target: {:?}",
        prompts.slots
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        3,
        "three cards drawn"
    );
    (runner, creature)
}

/// CR 702.174m + CR 601.2c: the creature is a target only if the gift was promised.
#[test]
fn mind_spiral_without_the_gift_asks_for_no_creature() {
    let (runner, theirs) = mind_spiral_without_the_gift(P1);
    assert_untouched(runner.state(), &[theirs]);
}

/// CR 702.174m + CR 601.2c: so the spell can be cast with no opposing creature.
#[test]
fn mind_spiral_without_the_gift_is_castable_with_no_opposing_creature() {
    let (runner, own) = mind_spiral_without_the_gift(P0);
    assert_untouched(runner.state(), &[own]);
}
