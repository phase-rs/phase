//! "Whenever a creature an opponent controls becomes tapped, if it isn't being
//! declared as an attacker" (Verity Circle; Rhoda, Geist Avenger).
//!
//! CR 508.1f: declaring an attacker taps it. That tap, and no other, is being
//! declared as an attacker. CR 603.4: the condition is checked when the trigger
//! event occurs and again as the ability resolves.

use std::collections::HashSet;

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, TapOrigin};
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const VERITY: &str = "Whenever a creature an opponent controls becomes tapped, if it isn't being declared as an attacker, you may draw a card.\n{4}{U}: Tap target creature without flying.";
const RHODA: &str = "Partner with Timin, Youthful Geist (When this creature enters, target player may put Timin into their hand from their library, then shuffle.)\nVigilance\nWhenever a creature an opponent controls becomes tapped, if it isn't being declared as an attacker, put a +1/+1 counter on Rhoda.";
const AVENGER: &str = "Whenever a creature an opponent controls becomes tapped, put a +1/+1 counter on this creature.";
const ICY_MANIPULATOR: &str = "{1}, {T}: Tap target artifact, creature, or land.";
const SKYKNIGHT: &str = "Flying\nEnlist (As this creature attacks, you may tap a nonattacking creature you control without summoning sickness. When you do, add its power to this creature's until end of turn.)";
const HERO: &str = "Battle cry (Whenever this creature attacks, each other attacking creature gets +1/+0 until end of turn.)\nWhenever this creature attacks, create two 1/1 white Soldier creature tokens that are tapped and attacking.";
const PRISON: &str = "Creatures can't attack you unless their controller pays {2} for each creature they control that's attacking you.";
const ELVES: &str = "{T}: Add {G}.";
const MURDER: &str = "Destroy target creature.";
const SMUGGLERS_COPTER: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";
const SIEGE_WURM: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nTrample";

/// A running game that keeps every event its actions emit, and every stack
/// object seen with its source.
struct Table {
    runner: GameRunner,
    events: Vec<GameEvent>,
    stacked: HashSet<(ObjectId, ObjectId)>,
}

impl Table {
    /// The game in `active`'s precombat main phase, with priority.
    fn new(scenario: GameScenario, active: PlayerId) -> Self {
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = active;
        state.priority_player = active;
        state.waiting_for = WaitingFor::Priority { player: active };
        Table {
            runner,
            events: Vec::new(),
            stacked: HashSet::new(),
        }
    }

    fn act(&mut self, action: GameAction) {
        let label = format!("{action:?}");
        let result = self
            .runner
            .act(action)
            .unwrap_or_else(|error| panic!("{label}: {error:?}"));
        self.events.extend(result.events);
        let stack = &self.runner.state().stack;
        self.stacked
            .extend(stack.iter().map(|entry| (entry.id, entry.source_id)));
    }

    fn waiting_for(&self) -> &WaitingFor {
        &self.runner.state().waiting_for
    }

    /// Pass priority, ordering simultaneous triggers as offered, until the stack
    /// is empty or a player has to make another choice.
    fn resolve_stack(&mut self) {
        for _ in 0..200 {
            match self.waiting_for() {
                WaitingFor::Priority { .. } if !self.runner.state().stack.is_empty() => {
                    self.act(GameAction::PassPriority);
                }
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let order = (0..triggers.len()).collect();
                    self.act(GameAction::OrderTriggers { order });
                }
                _ => return,
            }
        }
        panic!("the stack never settled");
    }

    /// Advance to `active`'s declare attackers step and declare `attacks`.
    fn attack(&mut self, attacks: Vec<(ObjectId, AttackTarget)>) {
        for _ in 0..50 {
            if matches!(self.waiting_for(), WaitingFor::DeclareAttackers { .. }) {
                self.act(GameAction::DeclareAttackers {
                    attacks,
                    bands: vec![],
                });
                return;
            }
            self.act(GameAction::PassPriority);
        }
        panic!("never reached the declare attackers step");
    }

    fn pass_priority_to(&mut self, player: PlayerId) {
        for _ in 0..10 {
            match self.waiting_for() {
                WaitingFor::Priority { player: holder } if *holder == player => return,
                WaitingFor::Priority { .. } => self.act(GameAction::PassPriority),
                other => panic!("expected priority, got {other:?}"),
            }
        }
        panic!("{player:?} never got priority");
    }

    fn assert_settled(&self) {
        assert!(self.runner.state().stack.is_empty());
        assert!(
            matches!(self.waiting_for(), WaitingFor::Priority { .. }),
            "{:?}",
            self.waiting_for()
        );
    }

    fn give_mana(&mut self, player: PlayerId, count: usize) {
        for _ in 0..count {
            self.runner.state_mut().add_mana_to_pool(
                player,
                ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            );
        }
    }

    fn target(&mut self, target: TargetRef) {
        assert!(
            matches!(
                self.waiting_for(),
                WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
            ),
            "{:?}",
            self.waiting_for()
        );
        self.act(GameAction::ChooseTarget {
            target: Some(target),
        });
    }

    fn cast(&mut self, spell: ObjectId, targets: &[TargetRef]) {
        let card_id = self.runner.state().objects[&spell].card_id;
        self.act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
        for target in targets {
            self.target(target.clone());
        }
    }

    /// Pay {1} and activate an Icy Manipulator on `target`.
    fn activate_icy(&mut self, icy: ObjectId, target: ObjectId) {
        let player = self.runner.state().objects[&icy].controller;
        self.give_mana(player, 1);
        self.act(GameAction::ActivateAbility {
            source_id: icy,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        });
        self.target(TargetRef::Object(target));
    }

    /// Answer the "you may draw a card" prompt of a resolving Verity Circle.
    fn answer_verity(&mut self, accept: bool) {
        assert!(
            matches!(
                self.waiting_for(),
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "{:?}",
            self.waiting_for()
        );
        self.act(GameAction::DecideOptionalEffect { accept });
    }

    fn tapped(&self, id: ObjectId) -> bool {
        self.runner.state().objects[&id].tapped
    }

    fn is_attacking(&self, id: ObjectId) -> bool {
        self.runner
            .state()
            .combat
            .as_ref()
            .is_some_and(|combat| combat.attackers.iter().any(|a| a.object_id == id))
    }

    /// The origin recorded by each tap event of `id`, in order.
    fn origins(&self, id: ObjectId) -> Vec<Option<TapOrigin>> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PermanentTapped {
                    object_id, origin, ..
                } if *object_id == id => Some(*origin),
                _ => None,
            })
            .collect()
    }

    /// How many abilities of `source` have gone on the stack.
    fn trigger_count(&self, source: ObjectId) -> usize {
        self.stacked
            .iter()
            .filter(|(_, from)| *from == source)
            .count()
    }

    fn plus_counters(&self, id: ObjectId) -> u32 {
        self.runner.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    }

    fn hand(&self, player: PlayerId) -> usize {
        self.runner
            .state()
            .objects
            .values()
            .filter(|obj| obj.zone == Zone::Hand && obj.controller == player)
            .count()
    }
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Island"; 5]);
    }
    scenario
}

fn bear(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Bear", 2, 2).id()
}

fn verity(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Verity Circle", VERITY)
        .id()
}

fn rhoda(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Rhoda, Geist Avenger", 3, 3)
        .from_oracle_text_with_keywords(&["Partner with", "Vigilance"], RHODA)
        .id()
}

fn avenger(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Gideon's Avenger", 2, 2, AVENGER)
        .id()
}

fn icy(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(player, "Icy Manipulator", ICY_MANIPULATOR)
        .id()
}

fn elves(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Llanowar Elves", 1, 1, ELVES)
        .id()
}

/// An opponent's creature tapped by P0's effect: both cards work, against each
/// opponent.
#[test]
fn a_creature_tapped_by_your_effect_triggers() {
    for victim in [P1, P2] {
        for accept in [true, false] {
            let mut board = scenario();
            let watcher = verity(&mut board);
            let tapper = icy(&mut board, P0);
            let creature = bear(&mut board, victim);
            let mut table = Table::new(board, P0);
            let hand = table.hand(P0);
            table.activate_icy(tapper, creature);
            table.resolve_stack();
            table.answer_verity(accept);
            table.resolve_stack();

            assert!(table.tapped(creature));
            assert_eq!(table.origins(creature), vec![Some(TapOrigin::CostOrEffect)]);
            assert_eq!(table.trigger_count(watcher), 1);
            assert_eq!(table.hand(P0), hand + usize::from(accept), "{victim:?}");
            table.assert_settled();
        }

        let mut board = scenario();
        let watcher = rhoda(&mut board);
        let tapper = icy(&mut board, P0);
        let creature = bear(&mut board, victim);
        let mut table = Table::new(board, P0);
        table.activate_icy(tapper, creature);
        table.resolve_stack();

        assert!(table.tapped(creature));
        assert_eq!(table.trigger_count(watcher), 1);
        assert_eq!(table.plus_counters(watcher), 1, "{victim:?}");
        table.assert_settled();
    }
}

/// "A creature an opponent controls": your own creature doesn't count.
#[test]
fn your_own_creature_becoming_tapped_does_not_trigger() {
    let mut board = scenario();
    let watchers = [verity(&mut board), rhoda(&mut board)];
    let tapper = icy(&mut board, P0);
    let creature = bear(&mut board, P0);
    let mut table = Table::new(board, P0);
    table.activate_icy(tapper, creature);
    table.resolve_stack();

    assert!(table.tapped(creature));
    assert_eq!(watchers.map(|id| table.trigger_count(id)), [0, 0]);
    table.assert_settled();
}

/// A creature an opponent taps to pay their own cost: crew, convoke, {T}.
#[test]
fn an_opponents_tap_cost_triggers() {
    #[derive(Clone, Copy, Debug)]
    enum Cost {
        Crew,
        Convoke,
        ManaAbility,
    }
    for cost in [Cost::Crew, Cost::Convoke, Cost::ManaAbility] {
        let mut board = scenario();
        let watcher = rhoda(&mut board);
        let creature = board
            .add_creature_from_oracle(P1, "Llanowar Elves", 1, 1, ELVES)
            .with_color(vec![ManaColor::Green])
            .id();
        let copter = board
            .add_creature(P1, "Smuggler's Copter", 3, 3)
            .as_artifact()
            .with_subtypes(vec!["Vehicle"])
            .from_oracle_text_with_keywords(&["Flying", "Crew"], SMUGGLERS_COPTER)
            .id();
        let wurm = board
            .add_creature_to_hand(P1, "Siege Wurm", 5, 5)
            .from_oracle_text_with_keywords(&["Convoke", "Trample"], SIEGE_WURM)
            .with_mana_cost(ManaCost::Cost {
                generic: 5,
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            })
            .id();
        let mut table = Table::new(board, P1);
        match cost {
            Cost::Crew => {
                for creature_ids in [vec![], vec![creature]] {
                    table.act(GameAction::CrewVehicle {
                        vehicle_id: copter,
                        creature_ids,
                    });
                }
            }
            Cost::Convoke => {
                table.give_mana(P1, 6);
                table.cast(wurm, &[]);
                assert!(
                    matches!(table.waiting_for(), WaitingFor::ManaPayment { .. }),
                    "{:?}",
                    table.waiting_for()
                );
                table.act(GameAction::TapForConvoke {
                    object_id: creature,
                    mana_type: ManaType::Green,
                });
                table.act(GameAction::PassPriority);
            }
            Cost::ManaAbility => {
                table.act(GameAction::ActivateAbility {
                    source_id: creature,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                });
                table.act(GameAction::PassPriority);
            }
        }
        table.resolve_stack();

        assert!(table.tapped(creature), "{cost:?}");
        assert_eq!(
            table.origins(creature),
            vec![Some(TapOrigin::CostOrEffect)],
            "{cost:?}"
        );
        assert_eq!(table.trigger_count(watcher), 1, "{cost:?}");
        assert_eq!(table.plus_counters(watcher), 1, "{cost:?}");
    }
}

/// Verity Circle's ruling: a vigilant attacker that becomes tapped while it is
/// attacking is not being declared as an attacker.
#[test]
fn an_attacking_creature_tapped_later_triggers() {
    let mut board = scenario();
    let watcher = verity(&mut board);
    let tapper = icy(&mut board, P0);
    let attacker = board
        .add_creature(P1, "Vigilant Bear", 2, 2)
        .vigilance()
        .id();
    let mut table = Table::new(board, P1);
    table.attack(vec![(attacker, AttackTarget::Player(P2))]);
    table.resolve_stack();

    assert!(table.is_attacking(attacker));
    assert_eq!(table.origins(attacker), vec![]);
    assert_eq!(table.trigger_count(watcher), 0);

    table.pass_priority_to(P0);
    let hand = table.hand(P0);
    table.activate_icy(tapper, attacker);
    table.resolve_stack();
    assert!(
        table.is_attacking(attacker),
        "still attacking on resolution"
    );
    table.answer_verity(true);
    table.resolve_stack();

    assert_eq!(table.trigger_count(watcher), 1);
    assert_eq!(table.hand(P0), hand + 1);
}

/// The enlist board with its choice open: P1's Coalition Skyknight has been
/// declared attacking P0.
fn enlist_prompt() -> (Table, ObjectId, ObjectId, ObjectId) {
    let mut board = scenario();
    let watcher = rhoda(&mut board);
    let attacker = board
        .add_creature(P1, "Coalition Skyknight", 2, 2)
        .from_oracle_text_with_keywords(&["Flying", "Enlist"], SKYKNIGHT)
        .id();
    let helper = bear(&mut board, P1);
    let mut table = Table::new(board, P1);
    table.attack(vec![(attacker, AttackTarget::Player(P0))]);
    assert!(
        matches!(table.waiting_for(), WaitingFor::EnlistChoice { .. }),
        "{:?}",
        table.waiting_for()
    );
    (table, watcher, attacker, helper)
}

fn enlist(table: &mut Table, helper: ObjectId) {
    table.act(GameAction::ChooseEnlist {
        target: Some(helper),
    });
    table.resolve_stack();
}

/// Replace the running game with one restored through the persisted path after
/// `edit` has rewritten its serialized state.
fn restore(table: &mut Table, edit: impl FnOnce(&mut serde_json::Value)) {
    let mut json =
        serde_json::to_value(PersistedGameState::capture(table.runner.state().clone())).unwrap();
    edit(if json.get("state").is_some() {
        &mut json["state"]
    } else {
        &mut json
    });
    let restored = serde_json::from_value::<PersistedGameState>(json)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    table.runner = GameRunner::from_state(restored);
}

/// CR 508.1j + CR 702.154a: an enlisted creature is tapped to pay a cost as
/// another creature attacks; it is not being declared as an attacker.
#[test]
fn an_enlisted_creature_triggers_and_the_declared_attacker_does_not() {
    let (mut table, watcher, attacker, helper) = enlist_prompt();
    enlist(&mut table, helper);

    assert!(table.tapped(attacker) && table.tapped(helper));
    assert_eq!(
        table.origins(attacker),
        vec![Some(TapOrigin::AttackDeclaration)]
    );
    assert_eq!(table.origins(helper), vec![Some(TapOrigin::CostOrEffect)]);
    assert_eq!(table.trigger_count(watcher), 1);
    assert_eq!(table.plus_counters(watcher), 1);
    table.assert_settled();
}

/// The declaration's events wait in the saved state while the enlist choice is
/// open, and keep what they recorded.
#[test]
fn the_waiting_attack_tap_keeps_its_origin_across_a_save() {
    let (mut table, watcher, attacker, helper) = enlist_prompt();
    restore(&mut table, |_| {});
    let waiting: Vec<_> = table
        .runner
        .state()
        .pending_attack_trigger_events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PermanentTapped {
                object_id, origin, ..
            } => Some((*object_id, *origin)),
            _ => None,
        })
        .collect();
    assert_eq!(
        waiting,
        vec![(attacker, Some(TapOrigin::AttackDeclaration))]
    );
    enlist(&mut table, helper);

    assert!(table.tapped(attacker) && table.tapped(helper));
    assert_eq!(table.trigger_count(watcher), 1);
    assert_eq!(table.plus_counters(watcher), 1);
    table.assert_settled();
}

/// A save from before the origin was recorded can't say why the attacker was
/// tapped, so that tap triggers nothing. The later enlist tap is recorded.
#[test]
fn an_unrecorded_attack_tap_does_not_trigger() {
    let (mut table, watcher, attacker, helper) = enlist_prompt();
    restore(&mut table, |state| {
        let events = state["pending_attack_trigger_events"]
            .as_array_mut()
            .expect("the declaration's events are waiting");
        let removed = events
            .iter_mut()
            .filter(|event| event["type"] == "PermanentTapped")
            .filter_map(|event| event["data"].as_object_mut()?.remove("origin"))
            .count();
        assert_eq!(removed, 1, "the waiting attack tap");
    });
    enlist(&mut table, helper);

    assert!(table.tapped(attacker) && table.tapped(helper));
    assert_eq!(table.trigger_count(watcher), 1, "the helper's tap only");
    assert_eq!(table.plus_counters(watcher), 1);
    table.assert_settled();
}

/// CR 508.4: a creature put onto the battlefield tapped and attacking never
/// became tapped, and the declared attacker is being declared.
#[test]
fn a_declared_attacker_and_tokens_entering_tapped_do_not_trigger() {
    let mut board = scenario();
    let watchers = [verity(&mut board), rhoda(&mut board)];
    let avenger = avenger(&mut board);
    let hero = board
        .add_creature(P1, "Hero of Bladehold", 3, 4)
        .from_oracle_text_with_keywords(&["Battle cry"], HERO)
        .id();
    let mut table = Table::new(board, P1);
    table.attack(vec![(hero, AttackTarget::Player(P0))]);
    table.resolve_stack();
    // CR 508.4: P1 chooses whom each token is attacking.
    for _ in 0..2 {
        if matches!(
            table.waiting_for(),
            WaitingFor::EntryAttackTargetChoice { .. }
        ) {
            table.act(GameAction::ChooseEntryAttackTarget {
                target: AttackTarget::Player(P0),
            });
            table.resolve_stack();
        }
    }

    let tokens: Vec<ObjectId> = table
        .runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield)
        .map(|obj| obj.id)
        .collect();
    assert_eq!(tokens.len(), 2);
    for token in tokens {
        assert!(table.tapped(token) && table.is_attacking(token));
    }
    assert!(table.tapped(hero));
    assert_eq!(watchers.map(|id| table.trigger_count(id)), [0, 0]);
    assert_eq!(table.plus_counters(avenger), 1);
    table.assert_settled();
}

/// CR 508.1f: every creature the declaration taps is being declared, whichever
/// player it attacks.
#[test]
fn several_declared_attackers_do_not_trigger() {
    let mut board = scenario();
    let watchers = [verity(&mut board), rhoda(&mut board)];
    let avenger = avenger(&mut board);
    let attackers = [(); 3].map(|()| bear(&mut board, P1));
    let mut table = Table::new(board, P1);
    table.attack(vec![
        (attackers[0], AttackTarget::Player(P0)),
        (attackers[1], AttackTarget::Player(P0)),
        (attackers[2], AttackTarget::Player(P2)),
    ]);
    table.resolve_stack();

    assert_eq!(attackers.map(|id| table.tapped(id)), [true; 3]);
    assert_eq!(watchers.map(|id| table.trigger_count(id)), [0, 0]);
    assert_eq!(table.plus_counters(avenger), 3);
    table.assert_settled();
}

/// CR 508.1i: mana abilities that pay an attack tax tap their creatures for a
/// cost, in the same declaration that taps the attacker.
#[test]
fn creatures_tapped_to_pay_an_attack_tax_trigger() {
    let mut board = scenario();
    let watcher = rhoda(&mut board);
    let avenger = avenger(&mut board);
    board.add_enchantment_from_oracle(P0, "Ghostly Prison", PRISON);
    let attacker = bear(&mut board, P1);
    let payers = [(); 2].map(|()| elves(&mut board, P1));
    let mut table = Table::new(board, P1);
    table.attack(vec![(attacker, AttackTarget::Player(P0))]);
    assert!(
        matches!(table.waiting_for(), WaitingFor::CombatTaxPayment { .. }),
        "{:?}",
        table.waiting_for()
    );
    table.act(GameAction::PayCombatTax { accept: true });
    table.resolve_stack();

    assert!(table.tapped(attacker) && table.is_attacking(attacker));
    assert_eq!(payers.map(|id| table.tapped(id)), [true; 2]);
    assert_eq!(table.trigger_count(watcher), 2);
    assert_eq!(table.plus_counters(watcher), 2);
    assert_eq!(table.plus_counters(avenger), 3);
    table.assert_settled();
}

/// CR 603.4: the condition is checked again on resolution. It reads why the tap
/// happened, so the creature leaving doesn't change it.
#[test]
fn the_condition_still_holds_after_the_tapped_creature_is_destroyed() {
    let mut board = scenario();
    let watcher = verity(&mut board);
    let tapper = icy(&mut board, P0);
    let creature = bear(&mut board, P1);
    let murder = board
        .add_spell_to_hand(P1, "Murder", true)
        .from_oracle_text(MURDER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut table = Table::new(board, P0);
    let hand = table.hand(P0);
    table.activate_icy(tapper, creature);
    // Resolve the Icy Manipulator ability alone.
    for _ in 0..3 {
        table.act(GameAction::PassPriority);
    }
    assert_eq!(table.trigger_count(watcher), 1);
    assert_eq!(table.runner.state().stack.len(), 1);
    table.pass_priority_to(P1);
    // The only creature is chosen as Murder's target.
    table.cast(murder, &[]);
    // Resolve Murder alone.
    for _ in 0..3 {
        table.act(GameAction::PassPriority);
    }
    assert_eq!(
        table.runner.state().objects[&creature].zone,
        Zone::Graveyard
    );
    assert_eq!(table.runner.state().stack.len(), 1);
    table.resolve_stack();
    table.answer_verity(true);
    table.resolve_stack();

    assert_eq!(table.hand(P0), hand + 1);
    table.assert_settled();
}

/// Verity Circle's ruling: a creature that is already tapped doesn't become
/// tapped.
#[test]
fn tapping_a_tapped_creature_does_not_trigger() {
    let mut board = scenario();
    let watchers = [verity(&mut board), rhoda(&mut board)];
    let tapper = icy(&mut board, P0);
    let creature = bear(&mut board, P1);
    let mut table = Table::new(board, P0);
    table
        .runner
        .state_mut()
        .objects
        .get_mut(&creature)
        .unwrap()
        .tapped = true;
    table.activate_icy(tapper, creature);
    table.resolve_stack();

    assert!(table.tapped(tapper), "the Icy Manipulator ability was used");
    assert_eq!(table.origins(creature), vec![]);
    assert_eq!(watchers.map(|id| table.trigger_count(id)), [0, 0]);
    table.assert_settled();
}
