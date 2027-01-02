//! phase-rs/phase#12791: "Whenever you tap an untapped creature an opponent
//! controls" triggers for the player who taps, not for whoever controls the
//! source of the tap. "Becomes tapped" triggers ignore who tapped.
//!
//! Hylda's, Icewrought Sentry's, Solitary Sanctuary's and Sharae's rulings: the
//! ability "won't trigger if a spell or ability you control instructs an
//! opponent to tap a creature they control", with Tangle Wire as the example.

use std::collections::HashSet;

use engine::ai_support::legal_actions_full;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

const HYLDA: &str = "Whenever you tap an untapped creature an opponent controls, you may pay {1}. When you do, choose one —\n• Create a 4/4 white and blue Elemental creature token.\n• Put a +1/+1 counter on each creature you control.\n• Scry 2, then draw a card.";
const SENTRY: &str = "Vigilance\nWhenever this creature attacks, you may pay {1}{U}. When you do, tap target creature an opponent controls.\nWhenever you tap an untapped creature an opponent controls, this creature gets +2/+1 until end of turn.";
const SANCTUARY: &str = "When this enchantment enters, tap target creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)\nWhenever you tap an untapped creature an opponent controls, put a +1/+1 counter on target creature you control.";
const SHARAE: &str = "When Sharae enters, tap target creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)\nWhenever you tap one or more untapped creatures your opponents control, draw a card. This ability triggers only once each turn.";

const TANGLE_WIRE: &str = "Fading 4 (This artifact enters with four fade counters on it. At the beginning of your upkeep, remove a fade counter from it. If you can't, sacrifice it.)\nAt the beginning of each player's upkeep, that player taps an untapped artifact, creature, or land they control for each fade counter on this artifact.";
const ICY_MANIPULATOR: &str = "{1}, {T}: Tap target artifact, creature, or land.";
const WORD_OF_SEIZING: &str = "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nUntap target permanent and gain control of it until end of turn. It gains haste until end of turn.";
const SLEEP: &str = "Tap all creatures target player controls. Those creatures don't untap during that player's next untap step.";
const FROST_BREATH: &str = "Tap up to two target creatures. Those creatures don't untap during their controller's next untap step.";
const GIDEONS_AVENGER: &str =
    "Whenever a creature an opponent controls becomes tapped, put a +1/+1 counter on this creature.";
const LIFETAP: &str = "Whenever a Forest an opponent controls becomes tapped, you gain 1 life.";
const SMUGGLERS_COPTER: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";
const SPRINGLEAF_DRUM: &str =
    "{T}, Tap an untapped creature you control: Add one mana of any color.";
const SIEGE_WURM: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nTrample";
const RESERVOIR_KRAKEN: &str = "Trample, ward {2}\nAt the beginning of each combat, if this creature is untapped, any opponent may tap an untapped creature they control. If they do, tap this creature and create a 1/1 blue Fish creature token with \"This token can't be blocked.\"";
const CHARISMATIC_CONQUEROR: &str = "Vigilance\nWhenever an artifact or creature an opponent controls enters untapped, they may tap that permanent. If they don't, you create a 1/1 white Vampire creature token with lifelink.";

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

    /// Pass priority until the stack is empty or a player has to choose.
    fn resolve_stack(&mut self) {
        for _ in 0..200 {
            match self.waiting_for() {
                WaitingFor::Priority { .. } if !self.runner.state().stack.is_empty() => {
                    self.act(GameAction::PassPriority);
                }
                _ => return,
            }
        }
        panic!("the stack never settled");
    }

    fn pass_until(&mut self, active: PlayerId, phase: Phase) {
        for _ in 0..400 {
            let state = self.runner.state();
            if state.active_player == active && state.phase == phase {
                return;
            }
            match self.waiting_for() {
                WaitingFor::Priority { .. } => self.act(GameAction::PassPriority),
                WaitingFor::DeclareAttackers { .. } => self.act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                }),
                other => panic!("unexpected prompt while advancing: {other:?}"),
            }
        }
        panic!("never reached {phase:?} of {active:?}");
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

    fn tapped(&self, id: ObjectId) -> bool {
        self.runner.state().objects[&id].tapped
    }

    /// The player recorded by each tap event of `id`, in order.
    fn tappers(&self, id: ObjectId) -> Vec<Option<PlayerId>> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PermanentTapped {
                    object_id, player, ..
                } if *object_id == id => Some(*player),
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
            .filter(|obj| obj.zone == engine::types::zones::Zone::Hand && obj.controller == player)
            .count()
    }

    /// Hylda's trigger resolved and asks its controller for {1}; decline it.
    fn answer_hylda(&mut self) {
        assert!(
            matches!(
                self.waiting_for(),
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "{:?}",
            self.waiting_for()
        );
        self.act(GameAction::DecideOptionalEffect { accept: false });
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

fn icy(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(player, "Icy Manipulator", ICY_MANIPULATOR)
        .id()
}

fn hylda(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Hylda of the Icy Crown", 3, 4, HYLDA)
        .id()
}

fn sentry(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Icewrought Sentry", 2, 3, SENTRY)
        .id()
}

fn sanctuary(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Solitary Sanctuary", SANCTUARY)
        .id()
}

fn sharae(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Sharae of Numbing Depths", 2, 3, SHARAE)
        .id()
}

fn avenger(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Gideon's Avenger", 2, 2, GIDEONS_AVENGER)
        .id()
}

/// All four "whenever you tap" cards under P0: Hylda, Sentry, Sanctuary, Sharae.
fn four_watchers(scenario: &mut GameScenario) -> [ObjectId; 4] {
    [
        hylda(scenario),
        sentry(scenario),
        sanctuary(scenario),
        sharae(scenario),
    ]
}

/// The rulings' example. CR 608.2c + CR 608.2d: the upkeep player taps, so P0's
/// "whenever you tap" abilities don't trigger from P0's own Tangle Wire.
#[test]
fn an_opponent_tapping_for_your_tangle_wire_is_not_you_tapping() {
    let mut scenario = scenario();
    let watchers = four_watchers(&mut scenario);
    let wire = scenario
        .add_creature(P0, "Tangle Wire", 0, 0)
        .as_artifact()
        .from_oracle_text_with_keywords(&["Fading"], TANGLE_WIRE)
        .id();
    scenario.with_counter(wire, CounterType::Fade, 1);
    let creature = bear(&mut scenario, P1);
    let land = scenario.add_basic_land(P1, ManaColor::Green);
    let mut table = Table::new(scenario, P1);
    table.runner.state_mut().phase = Phase::Untap;
    table.pass_until(P1, Phase::Upkeep);
    table.resolve_stack();

    // Reach guard: P1 chooses among P1's permanents.
    match table.waiting_for() {
        WaitingFor::EffectZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P1);
            assert_eq!(cards.len(), 2);
            assert!(cards.contains(&creature) && cards.contains(&land));
        }
        other => panic!("expected Tangle Wire's choice, got {other:?}"),
    }
    table.act(GameAction::SelectCards {
        cards: vec![creature],
    });

    assert!(table.tapped(creature));
    assert_eq!(table.tappers(creature), vec![Some(P1)]);
    assert_eq!(watchers.map(|id| table.trigger_count(id)), [0, 0, 0, 0]);
    table.assert_settled();
}

/// CR 109.5: P0 controls the Icy Manipulator ability, so P0 taps.
#[test]
fn your_icy_manipulator_is_you_tapping() {
    // Hylda.
    let mut board = scenario();
    hylda(&mut board);
    let tapper = icy(&mut board, P0);
    let creature = bear(&mut board, P1);
    let mut table = Table::new(board, P0);
    table.activate_icy(tapper, creature);
    table.give_mana(P0, 1);
    table.resolve_stack();
    assert_eq!(table.tappers(creature), vec![Some(P0)]);
    table.answer_hylda();
    table.assert_settled();

    // Icewrought Sentry.
    let mut board = scenario();
    let watcher = sentry(&mut board);
    let tapper = icy(&mut board, P0);
    let creature = bear(&mut board, P1);
    let mut table = Table::new(board, P0);
    table.activate_icy(tapper, creature);
    table.resolve_stack();
    let object = &table.runner.state().objects[&watcher];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
    table.assert_settled();

    // Solitary Sanctuary.
    let mut board = scenario();
    sanctuary(&mut board);
    let tapper = icy(&mut board, P0);
    let mine = bear(&mut board, P0);
    let creature = bear(&mut board, P1);
    let mut table = Table::new(board, P0);
    table.activate_icy(tapper, creature);
    table.resolve_stack();
    if matches!(
        table.waiting_for(),
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        table.target(TargetRef::Object(mine));
        table.resolve_stack();
    }
    assert_eq!(table.plus_counters(mine), 1);
    table.assert_settled();
}

/// Another player's effect taps a third player's creature: not you, but it still
/// becomes tapped.
#[test]
fn another_players_icy_manipulator_is_not_you_tapping() {
    let mut scenario = scenario();
    let watchers = four_watchers(&mut scenario);
    let avenger = avenger(&mut scenario);
    let icy = icy(&mut scenario, P1);
    let creature = bear(&mut scenario, P2);
    let mut table = Table::new(scenario, P1);
    table.activate_icy(icy, creature);
    table.resolve_stack();

    assert!(table.tapped(creature));
    assert_eq!(table.tappers(creature), vec![Some(P1)]);
    assert_eq!(watchers.map(|id| table.trigger_count(id)), [0, 0, 0, 0]);
    assert_eq!(table.plus_counters(avenger), 1);
    table.assert_settled();
}

/// CR 113.7a + CR 109.5: the ability keeps its controller after P1 takes the
/// Icy Manipulator in response, so P0 still taps.
#[test]
fn losing_the_icy_manipulator_in_response_leaves_you_tapping() {
    let mut scenario = scenario();
    hylda(&mut scenario);
    let icy = icy(&mut scenario, P0);
    let creature = bear(&mut scenario, P1);
    let seizing = scenario
        .add_spell_to_hand(P1, "Word of Seizing", true)
        .from_oracle_text_with_keywords(&["Split second"], WORD_OF_SEIZING)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut table = Table::new(scenario, P0);
    table.activate_icy(icy, creature);
    table.give_mana(P0, 1);
    table.act(GameAction::PassPriority);
    table.cast(seizing, &[TargetRef::Object(icy)]);
    table.resolve_stack();

    assert_eq!(table.runner.state().objects[&icy].controller, P1);
    assert_eq!(table.tappers(creature), vec![Some(P0)]);
    table.answer_hylda();
    table.assert_settled();
}

/// CR 508.1f: the attacking player taps the attacker.
#[test]
fn an_attack_tap_becomes_tapped_but_is_not_you_tapping() {
    let mut scenario = scenario();
    let hylda = hylda(&mut scenario);
    let avenger = avenger(&mut scenario);
    let attacker = bear(&mut scenario, P1);
    let vigilant = scenario
        .add_creature(P1, "Vigilant Bear", 2, 2)
        .vigilance()
        .id();
    let mut table = Table::new(scenario, P1);
    table.pass_until(P1, Phase::DeclareAttackers);
    table.act(GameAction::DeclareAttackers {
        attacks: vec![
            (attacker, AttackTarget::Player(P0)),
            (vigilant, AttackTarget::Player(P0)),
        ],
        bands: vec![],
    });
    table.resolve_stack();

    assert_eq!(table.tappers(attacker), vec![Some(P1)]);
    assert_eq!(table.tappers(vigilant), vec![]);
    assert_eq!(table.trigger_count(hylda), 0);
    assert_eq!(table.plus_counters(avenger), 1);
}

/// Lifetap: "Whenever a Forest an opponent controls becomes tapped", through a
/// land tapped by hand and one tapped by automatic payment.
#[test]
fn lifetap_sees_an_opponents_forest_tapped_for_mana() {
    for by_hand in [true, false] {
        let mut scenario = scenario();
        scenario.add_enchantment_from_oracle(P0, "Lifetap", LIFETAP);
        let forest = scenario.add_basic_land(P1, ManaColor::Green);
        let elf = scenario
            .add_creature_to_hand(P1, "Bear", 1, 1)
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Green],
            })
            .id();
        let mut table = Table::new(scenario, P1);
        let life = table.runner.life(P0);
        if by_hand {
            let (_, _, grouped) = legal_actions_full(table.runner.state());
            let action = grouped
                .get(&forest)
                .into_iter()
                .flatten()
                .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
                .cloned()
                .expect("the Forest can be tapped for mana");
            table.act(action);
        } else {
            table.cast(elf, &[]);
        }
        table.resolve_stack();

        assert!(table.tapped(forest));
        assert_eq!(table.tappers(forest), vec![Some(P1)], "by hand: {by_hand}");
        assert_eq!(table.runner.life(P0), life + 1, "by hand: {by_hand}");
        table.assert_settled();
    }
}

/// CR 118.1: the player who pays a tap cost taps. Crew, a mana ability's
/// tap-a-creature cost, and convoke.
#[test]
fn an_opponents_tap_cost_becomes_tapped_but_is_not_you_tapping() {
    #[derive(Clone, Copy, Debug)]
    enum Cost {
        Crew,
        ManaAbility,
        Convoke,
    }
    for cost in [Cost::Crew, Cost::ManaAbility, Cost::Convoke] {
        let mut scenario = scenario();
        let hylda = hylda(&mut scenario);
        let avenger = avenger(&mut scenario);
        let creature = scenario
            .add_creature(P1, "Bear", 2, 2)
            .with_color(vec![ManaColor::Green])
            .id();
        let copter = scenario
            .add_creature(P1, "Smuggler's Copter", 3, 3)
            .as_artifact()
            .with_subtypes(vec!["Vehicle"])
            .from_oracle_text_with_keywords(&["Flying", "Crew"], SMUGGLERS_COPTER)
            .id();
        let drum = scenario
            .add_artifact_from_oracle(P1, "Springleaf Drum", SPRINGLEAF_DRUM)
            .id();
        let wurm = scenario
            .add_creature_to_hand(P1, "Siege Wurm", 5, 5)
            .from_oracle_text_with_keywords(&["Convoke", "Trample"], SIEGE_WURM)
            .with_mana_cost(ManaCost::Cost {
                generic: 5,
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            })
            .id();
        let mut table = Table::new(scenario, P1);
        match cost {
            Cost::Crew => {
                for creature_ids in [vec![], vec![creature]] {
                    table.act(GameAction::CrewVehicle {
                        vehicle_id: copter,
                        creature_ids,
                    });
                }
            }
            Cost::ManaAbility => {
                table.act(GameAction::ActivateAbility {
                    source_id: drum,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                });
                table.act(GameAction::SelectCards {
                    cards: vec![creature],
                });
                table.act(GameAction::ChooseManaColor {
                    choice: engine::types::game_state::ManaChoice::SingleColor(ManaType::White),
                    count: 1,
                });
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
        }
        table.resolve_stack();

        assert!(table.tapped(creature), "{cost:?}");
        assert_eq!(table.tappers(creature), vec![Some(P1)], "{cost:?}");
        assert_eq!(table.trigger_count(hylda), 0, "{cost:?}");
        assert_eq!(table.plus_counters(avenger), 1, "{cost:?}");
        table.assert_settled();
    }
}

/// "Becomes tapped" still triggers when the trigger's own controller taps.
#[test]
fn becomes_tapped_still_triggers_when_you_tap() {
    let mut scenario = scenario();
    let avenger = avenger(&mut scenario);
    let icy = icy(&mut scenario, P0);
    let creature = bear(&mut scenario, P1);
    let mut table = Table::new(scenario, P0);
    table.activate_icy(icy, creature);
    table.resolve_stack();

    assert_eq!(table.tappers(creature), vec![Some(P0)]);
    assert_eq!(table.plus_counters(avenger), 1);
    table.assert_settled();
}

/// CR 608.2d: "any opponent may tap an untapped creature they control": the one
/// who accepts taps it. "If they do, tap this creature" is P0's instruction.
#[test]
fn the_accepting_opponent_taps_for_reservoir_kraken() {
    let mut scenario = scenario();
    let hylda = hylda(&mut scenario);
    let kraken = scenario
        .add_creature_from_oracle(P0, "Reservoir Kraken", 6, 6, RESERVOIR_KRAKEN)
        .id();
    bear(&mut scenario, P1);
    let creature = bear(&mut scenario, P2);
    let mut table = Table::new(scenario, P0);
    table.pass_until(P0, Phase::BeginCombat);
    table.resolve_stack();

    for (offered, accept) in [(P1, false), (P2, true)] {
        assert!(
            matches!(table.waiting_for(), WaitingFor::OpponentMayChoice { player, .. } if *player == offered),
            "{:?}",
            table.waiting_for()
        );
        table.act(GameAction::DecideOptionalEffect { accept });
    }
    assert!(
        matches!(
            table.waiting_for(),
            WaitingFor::MultiTargetSelection { player: P2, .. }
        ),
        "{:?}",
        table.waiting_for()
    );
    table.act(GameAction::SelectCards {
        cards: vec![creature],
    });
    table.resolve_stack();

    assert_eq!(table.tappers(creature), vec![Some(P2)]);
    assert!(table.tapped(kraken));
    assert_eq!(table.tappers(kraken), vec![Some(P0)]);
    assert_eq!(table.trigger_count(hylda), 0);
}

/// Charismatic Conqueror: "they may tap that permanent. If they don't, you
/// create ...".
#[test]
fn the_player_told_they_may_tap_is_the_one_tapping() {
    for accept in [true, false] {
        let mut scenario = scenario();
        let hylda = hylda(&mut scenario);
        scenario
            .add_creature(P0, "Charismatic Conqueror", 2, 2)
            .from_oracle_text_with_keywords(&["Vigilance"], CHARISMATIC_CONQUEROR);
        let entrant = scenario
            .add_creature_to_hand(P1, "Bear", 2, 2)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut table = Table::new(scenario, P1);
        table.cast(entrant, &[]);
        table.resolve_stack();
        assert!(
            matches!(
                table.waiting_for(),
                WaitingFor::OptionalEffectChoice { player: P1, .. }
            ),
            "{:?}",
            table.waiting_for()
        );
        table.act(GameAction::DecideOptionalEffect { accept });
        table.resolve_stack();

        let expected = if accept { vec![Some(P1)] } else { vec![] };
        assert_eq!(table.tappers(entrant), expected);
        assert_eq!(table.trigger_count(hylda), 0);
        let vampires = table
            .runner
            .state()
            .objects
            .values()
            .filter(|obj| obj.is_token && obj.name == "Vampire Token" && obj.controller == P0)
            .count();
        assert_eq!(vampires, usize::from(!accept));
        table.assert_settled();
    }
}

/// CR 603.2c: Sharae triggers once for creatures tapped together, and only once
/// each turn.
#[test]
fn sharae_draws_once_for_several_creatures_and_once_each_turn() {
    let mut scenario = scenario();
    let sharae = sharae(&mut scenario);
    let icys = [icy(&mut scenario, P0), icy(&mut scenario, P0)];
    let sleepers = [(); 3].map(|()| bear(&mut scenario, P1));
    let others = [bear(&mut scenario, P2), bear(&mut scenario, P2)];
    let sleep = scenario
        .add_spell_to_hand_from_oracle(P0, "Sleep", false, SLEEP)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut table = Table::new(scenario, P0);
    let hand = table.hand(P0) - 1;
    table.cast(sleep, &[TargetRef::Player(P1)]);
    table.resolve_stack();
    assert!(sleepers.iter().all(|id| table.tapped(*id)));
    assert_eq!(table.trigger_count(sharae), 1);
    assert_eq!(table.hand(P0), hand + 1);

    // The same turn: tapped, but no second draw.
    table.activate_icy(icys[0], others[0]);
    table.resolve_stack();
    assert!(table.tapped(others[0]));
    assert_eq!(table.trigger_count(sharae), 1);
    assert_eq!(table.hand(P0), hand + 1);
    table.assert_settled();

    // The next turn: it can trigger again.
    table.pass_until(P1, Phase::Upkeep);
    if !matches!(table.waiting_for(), WaitingFor::Priority { player: P0 }) {
        for _ in 0..2 {
            table.act(GameAction::PassPriority);
        }
    }
    table.activate_icy(icys[1], others[1]);
    table.resolve_stack();
    assert!(table.tapped(others[1]));
    assert_eq!(table.trigger_count(sharae), 2);
    assert_eq!(table.hand(P0), hand + 2);
}

/// "One or more untapped creatures your opponents control": one creature of each
/// opponent tapped by one spell is one trigger.
#[test]
fn sharae_draws_once_for_creatures_of_two_opponents() {
    let mut scenario = scenario();
    let sharae = sharae(&mut scenario);
    let creatures = [bear(&mut scenario, P1), bear(&mut scenario, P2)];
    let breath = scenario
        .add_spell_to_hand_from_oracle(P0, "Frost Breath", true, FROST_BREATH)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut table = Table::new(scenario, P0);
    let hand = table.hand(P0) - 1;
    table.cast(breath, &creatures.map(TargetRef::Object));
    table.resolve_stack();

    for creature in creatures {
        assert_eq!(table.tappers(creature), vec![Some(P0)]);
    }
    assert_eq!(table.trigger_count(sharae), 1);
    assert_eq!(table.hand(P0), hand + 1);
    table.assert_settled();
}

/// Sharae's ruling: its first ability may target a tapped creature and still puts
/// a stun counter on it. CR 701.26a: that creature isn't tapped again.
#[test]
fn sharae_entering_draws_only_if_its_target_was_untapped() {
    for already_tapped in [true, false] {
        let mut scenario = scenario();
        let creature = bear(&mut scenario, P1);
        bear(&mut scenario, P2);
        let sharae = scenario
            .add_creature_to_hand_from_oracle(P0, "Sharae of Numbing Depths", 2, 3, SHARAE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut table = Table::new(scenario, P0);
        table
            .runner
            .state_mut()
            .objects
            .get_mut(&creature)
            .unwrap()
            .tapped = already_tapped;
        let hand = table.hand(P0) - 1;
        table.cast(sharae, &[]);
        table.resolve_stack();
        table.target(TargetRef::Object(creature));
        table.resolve_stack();

        assert_eq!(
            table.runner.state().objects[&creature]
                .counters(Reader::Outside)
                .get(&CounterType::Stun),
            Some(&1)
        );
        let taps = usize::from(!already_tapped);
        assert_eq!(table.tappers(creature).len(), taps);
        assert_eq!(table.hand(P0), hand + taps);
        table.assert_settled();
    }
}
