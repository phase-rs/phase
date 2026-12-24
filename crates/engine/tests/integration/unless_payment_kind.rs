//! CR 702.21a + CR 118.12a: every unless payment records whether the Ward keyword
//! or a printed "unless" cost asks for it. The paused payment is the one place
//! that stores the origin, so each stop of a payment is checked three ways: what
//! it records, what a save of it restores, and what a save written before the
//! origin was recorded restores.
//!
//! Oracle texts are verbatim (MTGJSON) unless marked synthetic.

use crate::support::shared_card_db;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::combat::AttackTarget;
use engine::game::effects::unless_payment_countered_stack_ids;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, CardSelectionMode, DiscardSelfScope, QuantityExpr, TargetRef,
};
use engine::types::actions::{GameAction, UnlessCostBranch};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, Targeter};
use engine::types::game_state::{
    GameState, PendingUnlessEffect, PersistedGameState, SpellAnnouncement, StackEntryKind,
    UnlessPaymentKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::Value;

const ARNA: &str = "Flying, lifelink\nWard—Discard a card.\nWhenever a modified creature you control attacks, double the number of each kind of counter on it. Then for each nontoken permanent attached to it, create a token that's a copy of that permanent attached to that creature.";
const ULAMOG: &str = "When you cast this spell, target opponent exiles the top half of their library, rounded up.\nWard—Sacrifice two permanents.\nUlamog enters with a number of +1/+1 counters on it equal to the greatest mana value among cards in exile.\nUlamog has annihilator X, where X is the number of +1/+1 counters on it.";
const REALITY_SMASHER: &str = "({C} represents colorless mana.)\nTrample, haste\nWhenever this creature becomes the target of a spell an opponent controls, counter that spell unless its controller discards a card.";
const VIPER: &str = "As an additional cost to cast this spell, you may sacrifice any number of nonland permanents. This spell costs {1} less to cast for each permanent sacrificed this way.\nWhenever this creature enters or attacks, put a blight counter on it. Then for each blight counter on it, each opponent loses 4 life unless that player sacrifices a nonland permanent of their choice or discards a card.";
const TORMENT: &str = "Repeat the following process X times. Each opponent loses 3 life unless that player sacrifices a nonland permanent of their choice or discards a card.";
const DREKAVAC: &str =
    "When this creature enters, sacrifice it unless you discard a noncreature card.";
const RATHI_DRAGON: &str = "Flying (This creature can't be blocked except by creatures with flying or reach.)\nWhen this creature enters, sacrifice it unless you sacrifice two Mountains.";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";
const DAUTHI_VOIDWALKER: &str = "Shadow (This creature can block or be blocked by only creatures with shadow.)\nIf a card would be put into an opponent's graveyard from anywhere, instead exile it with a void counter on it.\n{T}, Sacrifice this creature: Choose an exiled card an opponent owns with a void counter on it. You may play it this turn without paying its mana cost.";
// Synthetic: the clause `scoped_unless_sacrifice_token.rs` uses for the
// per-opponent token poll, as an activated ability so the poll outlives its stack
// entry. Acererak the Archlich's printed trigger doesn't reach this poll.
const SCOPED_ZOMBIE_ABILITY: &str = "{T}: For each opponent, you create a 2/2 black Zombie creature token unless they sacrifice a creature.";
const MURDER: &str = "Destroy target creature.";

fn new_board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1] {
        scenario.with_library_top(seat, &["Lib A", "Lib B", "Lib C", "Lib D"]);
    }
    scenario
}

fn mana(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

/// The payment the current prompt asks about.
fn prompted_payment(state: &GameState) -> &PendingUnlessEffect {
    match &state.waiting_for {
        WaitingFor::UnlessPayment { pending_effect, .. }
        | WaitingFor::UnlessPaymentChooseCost { pending_effect, .. }
        | WaitingFor::WardDiscardChoice { pending_effect, .. }
        | WaitingFor::WardSacrificeChoice { pending_effect, .. } => pending_effect,
        other => panic!("expected an unless-payment prompt, got {other:?}"),
    }
}

/// Removes every recorded payment origin, which is what a save written before
/// the origin existed looks like. Returns how many were removed.
fn strip_recorded_origins(value: &mut Value) -> usize {
    match value {
        Value::Object(fields) => {
            let mut removed = usize::from(fields.remove("payment_kind").is_some());
            if let Some(Value::Object(modifier)) = fields.get_mut("unless_pay") {
                removed += usize::from(modifier.remove("kind").is_some());
            }
            removed
                + fields
                    .iter_mut()
                    .map(|(_, field)| strip_recorded_origins(field))
                    .sum::<usize>()
        }
        Value::Array(items) => items.iter_mut().map(strip_recorded_origins).sum(),
        _ => 0,
    }
}

fn restore(save: Value) -> GameState {
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the save decodes")
        .into_game_state()
        .expect("the save restores")
}

/// A save of `state`, and the same save without its recorded origins, both
/// restore every carrier of the payment unchanged. Equality covers the origin
/// and the flattened ability's own `kind`.
fn assert_saves_keep_the_payment(state: &GameState) {
    let save = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    let mut older = save.clone();
    strip_recorded_origins(&mut older);
    for (name, save) in [("current", save), ("older", older)] {
        let restored = restore(save);
        assert_eq!(restored.waiting_for, state.waiting_for, "{name} save");
        assert_eq!(restored.stack, state.stack, "{name} save");
        assert_eq!(
            restored.pending_cost_move_resume, state.pending_cost_move_resume,
            "{name} save"
        );
    }
}

/// The current prompt asks for a payment of origin `kind`, live and from a save.
fn assert_prompt(runner: &GameRunner, kind: UnlessPaymentKind) {
    let state = runner.state();
    assert_eq!(
        prompted_payment(state).payment_kind,
        kind,
        "{:?}",
        state.waiting_for
    );
    let mut save = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    assert!(
        strip_recorded_origins(&mut save) > 0,
        "reach guard: the save records the origin"
    );
    assert_saves_keep_the_payment(state);
}

/// The objects a selection prompt offers.
fn offered(runner: &GameRunner) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::WardDiscardChoice { cards, .. } => cards.clone(),
        WaitingFor::WardSacrificeChoice { permanents, .. } => permanents.clone(),
        other => panic!("expected a selection prompt, got {other:?}"),
    }
}

fn pick_first(runner: &mut GameRunner) {
    let first = offered(runner)[0];
    runner
        .act(GameAction::SelectCards { cards: vec![first] })
        .expect("the pick is accepted");
}

fn pay(runner: &mut GameRunner) {
    runner
        .act(GameAction::PayUnlessCost { pay: true })
        .expect("the player chooses to pay");
}

/// P0 casts Murder on P1's `creature`, whose ability asks P0 for a payment.
/// Returned with that ability on the stack above Murder.
fn murder_targets(
    name: &str,
    keywords: &[&str],
    oracle: &str,
    stage: impl FnOnce(&mut GameScenario),
) -> GameRunner {
    let mut scenario = new_board();
    let creature = scenario
        .add_creature(P1, name, 5, 5)
        .from_oracle_text_with_keywords(keywords, oracle)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    stage(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(murder).target_objects(&[creature]).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "reach guard: the ability is on the stack above Murder"
    );
    runner
}

/// CR 702.21a: Arna Kennerüd's "Ward—Discard a card", from the trigger on the
/// stack to the discard.
#[test]
fn a_ward_discard_is_a_ward_payment_at_every_stop() {
    let mut runner = murder_targets(
        "Arna Kennerüd, Skycaptain",
        &["Double", "Flying", "Lifelink", "Ward"],
        ARNA,
        |s| {
            s.add_card_to_hand(P0, "Filler Card");
        },
    );
    assert_saves_keep_the_payment(runner.state());
    runner.advance_until_stack_empty();
    assert_prompt(&runner, UnlessPaymentKind::Ward);
    pay(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::WardDiscardChoice { .. }
    ));
    assert_prompt(&runner, UnlessPaymentKind::Ward);
}

/// CR 702.21a: Ulamog, the Defiler's "Ward—Sacrifice two permanents" asks for
/// one permanent at a time, and both prompts belong to the same ward payment.
#[test]
fn a_two_permanent_ward_sacrifice_is_a_ward_payment_at_every_stop() {
    let mut runner = murder_targets(
        "Ulamog, the Defiler",
        &["Ward", "Annihilator"],
        ULAMOG,
        |s| {
            s.add_creature(P0, "Grizzly Bears", 2, 2);
            s.add_creature(P0, "Runeclaw Bear", 2, 2);
        },
    );
    assert_saves_keep_the_payment(runner.state());
    runner.advance_until_stack_empty();
    assert_prompt(&runner, UnlessPaymentKind::Ward);
    pay(&mut runner);
    for owed in [2, 1] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::WardSacrificeChoice { remaining, .. } if remaining == owed
        ));
        assert_prompt(&runner, UnlessPaymentKind::Ward);
        pick_first(&mut runner);
    }
}

/// CR 118.12a: Reality Smasher prints the same effect and cost as "Ward—Discard
/// a card" without having ward, so it is the closest printed text to a ward
/// payment in an older save.
#[test]
fn a_printed_counter_unless_is_not_a_ward_payment() {
    let mut runner = murder_targets(
        "Reality Smasher",
        &["Haste", "Trample"],
        REALITY_SMASHER,
        |s| {
            s.add_card_to_hand(P0, "Keep");
            s.add_card_to_hand(P0, "Discard");
        },
    );
    let murder = runner.state().stack[0].id;
    let creature = runner.state().stack[1].source_id;
    let event = smasher_event(runner.state(), murder, creature);
    let hand: Vec<_> = runner.state().players[0].hand.iter().copied().collect();
    assert_eq!(hand.len(), 2);
    assert_saves_keep_the_payment(runner.state());
    resolve_to_discard(&mut runner, P0, &event, &[murder]);
    assert_prompt(&runner, UnlessPaymentKind::Unless);
    discard_for_spell(&mut runner, &hand, hand[1], murder);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
    runner.resolve_top();
    // CR 701.8a + CR 608.2n: Murder destroys Smasher and finishes resolving.
    assert_priority(runner.state(), &[]);
    assert!(runner.state().players[1].graveyard.contains(&creature));
    assert!(runner.state().players[0].graveyard.contains(&murder));
}

fn smasher(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Reality Smasher", 5, 5)
        .from_oracle_text_with_keywords(&["Haste", "Trample"], REALITY_SMASHER)
        .id()
}

fn assert_priority(state: &GameState, stack: &[ObjectId]) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    assert_eq!(
        state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        stack
    );
}

// CR 601.2c + CR 603.3a: P0's targeting spell caused P1's trigger.
// CR 115.10a: the trigger refers to that spell without targeting it.
fn smasher_event(state: &GameState, spell: ObjectId, creature: ObjectId) -> GameEvent {
    assert!(matches!(state.stack[0].kind, StackEntryKind::Spell { .. }));
    assert_eq!((state.stack[0].id, state.stack[0].controller), (spell, P0));
    let trigger = state.stack.back().unwrap();
    assert_eq!((trigger.source_id, trigger.controller), (creature, P1));
    let StackEntryKind::TriggeredAbility {
        ability,
        trigger_event,
        ..
    } = &trigger.kind
    else {
        panic!("expected Reality Smasher's trigger");
    };
    assert!(declared_targets_in_chain(ability).is_empty());
    let event = GameEvent::BecomesTarget {
        source_id: spell,
        source_controller: P0,
        target: TargetRef::Object(creature),
        targeter: Some(Targeter::Spell(
            state.objects[&spell].spell_announcement.unwrap(),
        )),
    };
    assert_eq!(trigger_event.as_ref(), Some(&event));
    event
}

// CR 118.12a + CR 608.2k: the pending unpaid instruction identifies
// the very spell which targeted Smasher, if it is still on the stack.
fn resolve_to_discard(
    runner: &mut GameRunner,
    payer: PlayerId,
    event: &GameEvent,
    victims: &[ObjectId],
) {
    runner.resolve_top();
    let state = runner.state();
    let WaitingFor::UnlessPayment {
        player,
        cost,
        pending_effect,
        trigger_event,
        ..
    } = &state.waiting_for
    else {
        panic!("expected printed unless: {:?}", state.waiting_for);
    };
    assert_eq!(*player, payer);
    assert_eq!(pending_effect.payment_kind, UnlessPaymentKind::Unless);
    assert_eq!(
        cost,
        &AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        }
    );
    assert_eq!(trigger_event.as_ref(), Some(event));
    assert_eq!(
        unless_payment_countered_stack_ids(state, &pending_effect.ability, trigger_event.as_ref()),
        victims
    );
}

// CR 701.9a + CR 701.9b: P0 chooses exactly one card from hand.
fn discard_for_spell(
    runner: &mut GameRunner,
    eligible: &[ObjectId],
    chosen: ObjectId,
    spell: ObjectId,
) {
    pay(runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::WardDiscardChoice {
            player: P0,
            remaining: 1,
            ..
        }
    ));
    assert_prompt(runner, UnlessPaymentKind::Unless);
    let cards = offered(runner);
    assert_eq!(cards.len(), eligible.len());
    assert!(eligible.iter().all(|id| cards.contains(id)));
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("discard");
    for &id in eligible {
        assert_eq!(
            runner.state().objects[&id].zone,
            if id == chosen {
                Zone::Graveyard
            } else {
                Zone::Hand
            }
        );
    }
    // CR 117.3b: priority before the surviving spell resolves.
    assert_priority(runner.state(), &[spell]);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::Spell { .. }
    ));
}

fn countered(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::SpellCountered { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect()
}

// CR 701.6a: the spell doesn't resolve and goes to its owner's graveyard.
fn assert_unpaid(runner: &mut GameRunner, pay: bool, spell: ObjectId, creature: ObjectId) {
    let result = runner
        .act(GameAction::PayUnlessCost { pay })
        .expect("answer unless");
    assert_eq!(countered(&result.events), [spell]);
    assert_priority(runner.state(), &[]);
    assert!(runner.state().players[0].graveyard.contains(&spell));
    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
}

#[test]
fn reality_smasher_ignores_its_controllers_spell() {
    let mut scenario = new_board();
    let creature = smasher(&mut scenario, P0);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let spare = scenario.add_card_to_hand(P0, "Keep");
    let mut runner = scenario.build();
    let cast = runner.cast(murder).target_object(creature).commit();
    // CR 109.5 + CR 601.2c: targeted, but not by an opponent's spell.
    assert!(cast.events().iter().any(|e| matches!(e,
        GameEvent::BecomesTarget { source_id, source_controller: P0, target: TargetRef::Object(id), targeter: Some(Targeter::Spell(_)) }
        if *source_id == murder && *id == creature)));
    assert_priority(cast.state(), &[murder]);
    assert!(matches!(
        cast.state().stack[0].kind,
        StackEntryKind::Spell { .. }
    ));
    runner.resolve_top();
    assert_priority(runner.state(), &[]);
    // CR 701.8a: no discard required to destroy Smasher.
    assert_eq!(runner.state().objects[&spare].zone, Zone::Hand);
    assert!(runner.state().players[0].graveyard.contains(&creature));
    assert!(runner.state().players[0].graveyard.contains(&murder));
}

#[test]
fn reality_smasher_counters_the_announced_murder_on_decline() {
    let mut runner = murder_targets(
        "Reality Smasher",
        &["Haste", "Trample"],
        REALITY_SMASHER,
        |s| {
            s.add_card_to_hand(P0, "Keep");
        },
    );
    let murder = runner.state().stack[0].id;
    let creature = runner.state().stack[1].source_id;
    let spare = runner.state().players[0].hand[0];
    let event = smasher_event(runner.state(), murder, creature);
    resolve_to_discard(&mut runner, P0, &event, &[murder]);

    // CR 400.7: same object ID but a different announcement is not that
    // spell. Probe just the view; don't change the actual parked payment.
    let mut stale = event.clone();
    let GameEvent::BecomesTarget {
        targeter: Some(Targeter::Spell(stamp)),
        ..
    } = &mut stale
    else {
        unreachable!()
    };
    stamp.0 += 1;
    let pending = prompted_payment(runner.state());
    assert!(
        unless_payment_countered_stack_ids(runner.state(), &pending.ability, Some(&stale))
            .is_empty()
    );
    assert_unpaid(&mut runner, false, murder, creature);
    assert_eq!(runner.state().objects[&spare].zone, Zone::Hand);
}

#[test]
fn reality_smasher_counters_when_discard_is_impossible() {
    let mut runner = murder_targets(
        "Reality Smasher",
        &["Haste", "Trample"],
        REALITY_SMASHER,
        |_| {},
    );
    let murder = runner.state().stack[0].id;
    let creature = runner.state().stack[1].source_id;
    let event = smasher_event(runner.state(), murder, creature);
    resolve_to_discard(&mut runner, P0, &event, &[murder]);
    // CR 118.3: trying to pay with an empty hand cannot prevent the counter.
    assert!(runner.state().players[0].hand.is_empty());
    assert_unpaid(&mut runner, true, murder, creature);
}

#[test]
fn reality_smasher_counters_an_aura_spell() {
    let mut scenario = new_board();
    let creature = smasher(&mut scenario, P1);
    let db = shared_card_db().expect("integration card fixture");
    let aura = scenario.add_real_card(P0, "Pacifism", Zone::Hand, db);
    scenario.add_card_to_hand(P0, "Keep");
    scenario.with_mana_pool(P0, mana(&[ManaType::White; 2]));
    let mut runner = scenario.build();
    // CR 115.1b: the Aura spell targets via enchant.
    runner.cast(aura).target_object(creature).commit();
    assert_eq!(runner.state().stack.len(), 2);
    let event = smasher_event(runner.state(), aura, creature);
    resolve_to_discard(&mut runner, P0, &event, &[aura]);
    assert_unpaid(&mut runner, false, aura, creature);
    assert!(runner.state().objects[&aura].attached_to.is_none());
}

#[test]
fn reality_smasher_ignores_an_opposing_activated_ability() {
    let mut scenario = new_board();
    let creature = smasher(&mut scenario, P1);
    let pyromancer = scenario
        .add_creature_from_oracle(
            P0,
            "Prodigal Pyromancer",
            1,
            1,
            "{T}: This creature deals 1 damage to any target.",
        )
        .id();
    let spare = scenario.add_card_to_hand(P0, "Keep");
    let mut runner = scenario.build();
    // CR 115.1c + CR 120.3e: a targeted activation, not a spell.
    drop(
        runner
            .activate(pyromancer, 0)
            .target_object(creature)
            .resolve(),
    );
    assert_priority(runner.state(), &[]);
    assert!(runner.state().objects[&pyromancer].tapped);
    assert_eq!(
        runner.state().objects[&creature].damage_marked(Reader::Outside),
        1
    );
    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&spare].zone, Zone::Hand);
}

#[test]
fn reality_smasher_keeps_the_trigger_but_asks_murders_new_controller() {
    let mut scenario = new_board();
    let creature = smasher(&mut scenario, P1);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let db = shared_card_db().expect("integration card fixture");
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, db);
    scenario.with_mana_pool(P1, mana(&[ManaType::Blue; 7]));
    let spare = scenario.add_card_to_hand(P1, "Keep");
    let mut runner = scenario.build();
    runner.cast(murder).target_object(creature).commit();
    assert_eq!(runner.state().stack.len(), 2);
    let trigger = runner.state().stack[1].id;
    let event = smasher_event(runner.state(), murder, creature);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ) {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(commandeer).target_object(murder).commit();
    assert_priority(runner.state(), &[murder, trigger, commandeer]);
    runner.resolve_top();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == commandeer)
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("keep the target");
    // CR 112.2 + CR 608.2h: the spell's current controller pays, not its owner.
    assert_priority(runner.state(), &[murder, trigger]);
    let spell = &runner.state().objects[&murder];
    assert_eq!((spell.owner, spell.controller), (P0, P1));
    assert_eq!(runner.state().stack[1].controller, P1);
    resolve_to_discard(&mut runner, P1, &event, &[murder]);
    assert_unpaid(&mut runner, false, murder, creature);
    assert_eq!(runner.state().objects[&spare].zone, Zone::Hand);
}

#[test]
fn reality_smasher_never_counters_storm_even_after_grapeshot_leaves() {
    for depart in [false, true] {
        let mut scenario = new_board();
        let creature = smasher(&mut scenario, P1);
        let db = shared_card_db().expect("integration card fixture");
        let grapeshot = scenario.add_real_card(P0, "Grapeshot", Zone::Hand, db);
        let counterspell = scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
        let spare = scenario.add_card_to_hand(P0, "Keep");
        scenario.with_mana_pool(
            P0,
            mana(&[ManaType::Red, ManaType::Red, ManaType::Blue, ManaType::Blue]),
        );
        let mut runner = scenario.build();
        runner.cast(grapeshot).target_object(creature).commit();
        // CR 603.3b + CR 702.40a: APNAP puts Smasher above storm.
        assert_eq!(runner.state().stack.len(), 3);
        let event = smasher_event(runner.state(), grapeshot, creature);
        let storm = &runner.state().stack[1];
        assert!(matches!(
            storm.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        assert_eq!((storm.source_id, storm.controller), (grapeshot, P0));
        let storm = storm.id;
        assert_ne!(storm, grapeshot);
        let trigger = runner.state().stack[2].id;
        let mut victims = vec![grapeshot];
        if depart {
            // CR 113.7a: Counterspell removes only the spell, not either trigger.
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            runner.cast(counterspell).target_object(grapeshot).commit();
            assert_priority(runner.state(), &[grapeshot, storm, trigger, counterspell]);
            runner.act(GameAction::PassPriority).unwrap();
            let result = runner.act(GameAction::PassPriority).unwrap();
            assert_eq!(countered(&result.events), [grapeshot]);
            assert_priority(runner.state(), &[storm, trigger]);
            assert!(runner.state().players[0].graveyard.contains(&counterspell));
            assert!(runner.state().players[0].graveyard.contains(&grapeshot));
            victims.clear();
        }
        // CR 608.2h + CR 101.3: LKI supplies the payer, not a new victim.
        resolve_to_discard(&mut runner, P0, &event, &victims);
        let result = runner
            .act(GameAction::PayUnlessCost { pay: false })
            .unwrap();
        assert_eq!(countered(&result.events), victims);
        assert_priority(runner.state(), &[storm]);
        assert!(runner.state().players[0].graveyard.contains(&grapeshot));
        assert_eq!(runner.state().objects[&spare].zone, Zone::Hand);
        runner.resolve_top();
        assert_priority(runner.state(), &[]);
        assert_eq!(
            runner.state().objects[&creature].damage_marked(Reader::Outside),
            0
        );
    }
}

// CR 115.3 + CR 601.2c: keep each declared position. CR 603.2e:
// one transition per recipient, in order of first occurrence.
fn cast_seeds(
    runner: &mut GameRunner,
    spell: ObjectId,
    slots: [ObjectId; 3],
    recipients: &[ObjectId],
) -> SpellAnnouncement {
    let cast = runner.cast(spell).target_objects(&slots).commit();
    let state = cast.state();
    assert_eq!(
        declared_targets_in_chain(state.stack[0].ability().unwrap()),
        slots.map(TargetRef::Object)
    );
    let stamp = state.objects[&spell].spell_announcement.unwrap();
    let targets: Vec<_> = cast
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::BecomesTarget {
                source_id,
                source_controller,
                target,
                targeter,
            } if *source_id == spell => {
                assert_eq!(*source_controller, P0);
                assert_eq!(*targeter, Some(Targeter::Spell(stamp)));
                Some(target.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        targets,
        recipients
            .iter()
            .copied()
            .map(TargetRef::Object)
            .collect::<Vec<_>>()
    );
    assert_eq!(state.stack.len(), 2);
    stamp
}

#[test]
fn reality_smasher_triggers_once_per_recipient_not_per_target_slot() {
    const SEEDS: &str = "Target creature gets +1/+1 until end of turn.\nTarget creature gets +1/+1 until end of turn.\nTarget creature gets +1/+1 until end of turn.";
    let mut scenario = new_board();
    let a = smasher(&mut scenario, P1);
    let b = smasher(&mut scenario, P0);
    let [first, second] = [(); 2].map(|()| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Seeds of Strength", true, SEEDS)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green, ManaCostShard::White],
                generic: 0,
            })
            .id()
    });
    let keep = scenario.add_card_to_hand(P0, "Keep");
    let discard = scenario.add_card_to_hand(P0, "Discard");
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Green,
            ManaType::White,
            ManaType::Green,
            ManaType::White,
        ]),
    );
    let mut runner = scenario.build();
    let stamp = cast_seeds(&mut runner, first, [a, a, a], &[a]);
    let event = smasher_event(runner.state(), first, a);
    resolve_to_discard(&mut runner, P0, &event, &[first]);
    discard_for_spell(&mut runner, &[second, keep, discard], discard, first);
    runner.resolve_top();
    assert_priority(runner.state(), &[]);
    assert_eq!(runner.state().objects[&first].zone, Zone::Graveyard);
    // CR 608.2c + CR 613.4c: all three +1/+1 instructions apply.
    let assert_sizes = |state: &GameState| {
        for (id, expected) in [(a, 8), (b, 5)] {
            let object = &state.objects[&id];
            assert_eq!(
                (
                    object.power(Reader::Outside),
                    object.toughness(Reader::Outside)
                ),
                (Some(expected), Some(expected))
            );
        }
    };
    assert_sizes(runner.state());

    // CR 603.2c: a fresh announcement, including a nonadjacent repeat.
    assert_ne!(cast_seeds(&mut runner, second, [a, b, a], &[a, b]), stamp);
    let event = smasher_event(runner.state(), second, a);
    resolve_to_discard(&mut runner, P0, &event, &[second]);
    assert_unpaid(&mut runner, false, second, a);
    assert_sizes(runner.state());
}

/// Answers a "sacrifices a nonland permanent or discards a card" question with
/// the branch `wanted` accepts.
fn choose_branch(runner: &mut GameRunner, wanted: fn(&AbilityCost) -> bool) {
    let WaitingFor::UnlessPaymentChooseCost { costs, .. } = &runner.state().waiting_for else {
        panic!("expected both costs, got {:?}", runner.state().waiting_for);
    };
    let index = costs.iter().position(wanted).expect("the cost is offered");
    runner
        .act(GameAction::ChooseUnlessCostBranch {
            choice: UnlessCostBranch::Pay { index },
        })
        .expect("the player chooses the cost");
}

/// Both selection prompts of a two-cost question, each reached from its own copy
/// of `board`.
fn assert_both_costs_are_unless_payments(board: impl Fn() -> GameRunner) {
    let mut runner = board();
    assert_prompt(&runner, UnlessPaymentKind::Unless);
    choose_branch(&mut runner, |cost| {
        matches!(cost, AbilityCost::Discard { .. })
    });
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::WardDiscardChoice { .. }
    ));
    assert_prompt(&runner, UnlessPaymentKind::Unless);

    let mut runner = board();
    choose_branch(&mut runner, |cost| {
        matches!(cost, AbilityCost::Sacrifice(_))
    });
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::WardSacrificeChoice { .. }
    ));
    assert_prompt(&runner, UnlessPaymentKind::Unless);
}

/// CR 118.12a: Rottenmouth Viper attacks; P1 answers for one blight counter.
#[test]
fn rottenmouth_viper_asks_for_an_unless_payment() {
    assert_both_costs_are_unless_payments(|| {
        let mut scenario = new_board();
        let viper = scenario
            .add_creature_from_oracle(P0, "Rottenmouth Viper", 6, 6, VIPER)
            .id();
        scenario.with_counter(viper, CounterType::Generic("blight".to_string()), 1);
        scenario.add_creature(P1, "Grizzly Bears", 2, 2);
        scenario.add_card_to_hand(P1, "Filler Card");
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(viper, AttackTarget::Player(P1))])
            .expect("Viper attacks P1");
        runner.advance_until_stack_empty();
        runner
    });
}

/// CR 118.12a: Torment of Hailfire is cast with X=2; P1 answers its first round.
#[test]
fn torment_of_hailfire_asks_for_an_unless_payment() {
    assert_both_costs_are_unless_payments(|| {
        let mut scenario = new_board();
        let torment = scenario
            .add_spell_to_hand_from_oracle(P0, "Torment of Hailfire", false, TORMENT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Black, ManaCostShard::Black],
                generic: 0,
            })
            .id();
        scenario.add_creature(P1, "Grizzly Bears", 2, 2);
        scenario.add_card_to_hand(P1, "Filler Card");
        scenario.with_mana_pool(P0, mana(&[ManaType::Black; 4]));
        let mut runner = scenario.build();
        drop(runner.cast(torment).x(2).resolve());
        runner
    });
}

/// Casts `creature` from P0's hand and resolves it and its enters trigger up to
/// the payment question.
fn enters(mut scenario: GameScenario, name: &str, oracle: &str) -> GameRunner {
    let creature = scenario
        .add_creature_to_hand_from_oracle(P0, name, 3, 3, oracle)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless; 2]));
    let mut runner = scenario.build();
    runner.cast(creature).commit();
    runner.advance_until_stack_empty();
    runner
}

/// CR 118.12a: Drekavac's single-cost question and its discard prompt.
#[test]
fn drekavac_asks_for_an_unless_payment() {
    let mut scenario = new_board();
    scenario.add_card_to_hand(P0, "Filler Card");
    let mut runner = enters(scenario, "Drekavac", DREKAVAC);
    assert_prompt(&runner, UnlessPaymentKind::Unless);
    pay(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::WardDiscardChoice { .. }
    ));
    assert_prompt(&runner, UnlessPaymentKind::Unless);
}

/// CR 118.12a + CR 616.1: Rathi Dragon's first Mountain needs a choice between
/// Rest in Peace and Dauthi Voidwalker. The payment is paused under that choice,
/// a save made there keeps it, and the second Mountain belongs to it too.
#[test]
fn rathi_dragon_keeps_its_payment_across_a_replacement_choice() {
    let mut scenario = new_board();
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    scenario.add_creature_from_oracle(P1, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    let mut runner = enters(scenario, "Rathi Dragon", RATHI_DRAGON);
    assert_prompt(&runner, UnlessPaymentKind::Unless);
    pay(&mut runner);
    assert_prompt(&runner, UnlessPaymentKind::Unless);
    pick_first(&mut runner);

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) && runner.state().pending_cost_move_resume.is_some(),
        "reach guard: the payment is paused, got {:?}",
        runner.state().waiting_for
    );
    assert_saves_keep_the_payment(runner.state());
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("a replacement is chosen");

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::WardSacrificeChoice { remaining: 1, .. }
    ));
    assert_prompt(&runner, UnlessPaymentKind::Unless);
}

/// CR 118.12a: the token poll asks each opponent in turn, and one paused payment
/// serves all of them. Each seat's prompts carry its origin but not its
/// stack report, which a save accepts from one owner only.
#[test]
fn a_token_poll_asks_each_opponent_for_the_same_unless_payment() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Scoped Zombie Test", 5, 5, SCOPED_ZOMBIE_ABILITY)
        .id();
    let opponents = [P1, PlayerId(2)];
    for opponent in opponents {
        scenario.add_creature(opponent, "Grizzly Bears", 2, 2);
    }
    let mut runner = scenario.build();
    drop(runner.activate(source, 0).resolve());
    for opponent in opponents {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::UnlessPayment { player, .. } if player == opponent
            ),
            "{opponent:?} is asked, got {:?}",
            runner.state().waiting_for
        );
        assert_prompt(&runner, UnlessPaymentKind::Unless);
        pay(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::WardSacrificeChoice { player, .. } if player == opponent
        ));
        assert_prompt(&runner, UnlessPaymentKind::Unless);
        pick_first(&mut runner);
    }
}
