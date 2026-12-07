//! Solid Ground (Avatar: The Last Airbender) — audit-first witness for the
//! `confirmed-misparses.toml` row `{ key = "solid ground", class = "wrong_player" }`.
//!
//! Oracle text (verbatim, MTGJSON `AtomicCards.json`):
//!
//! ```text
//! When this enchantment enters, earthbend 3. (Target land you control becomes
//! a 0/0 creature with haste that's still a land. Put three +1/+1 counters on
//! it. When it dies or is exiled, return it to the battlefield tapped.)
//! If one or more +1/+1 counters would be put on a permanent you control, that
//! many plus one +1/+1 counters are put on it instead.
//! ```
//!
//! CR 701.66a: to earthbend 3, target land you control becomes a 0/0 creature
//! with haste that's still a land, three +1/+1 counters go on it, and when it
//! dies or is exiled it returns to the battlefield tapped under your control.
//! CR 614.1a: the enchantment's second ability is a replacement effect
//! ("instead"), and the land its earthbend animates is a permanent its
//! controller controls, so earthbend 3 places **four** +1/+1 counters while
//! Solid Ground is on the battlefield. Three is the count only without the
//! replacement, which is the discriminating control below.
//!
//! The `wrong_player` row claims the earthbend is resolved against the wrong
//! player. The assertions here pin the two player axes that claim can name: the
//! target is a land *the earthbending player* controls (asserted from the
//! offered target set), and the delayed return is under *the earthbending
//! player's* control (asserted after a source-controller change).

use engine::game::game_object::GameObject;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{BendingType, GameEvent};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// The printed card text, verbatim.
const SOLID_GROUND: &str = "When this enchantment enters, earthbend 3. (Target land you control becomes a 0/0 creature with haste that's still a land. Put three +1/+1 counters on it. When it dies or is exiled, return it to the battlefield tapped.)\nIf one or more +1/+1 counters would be put on a permanent you control, that many plus one +1/+1 counters are put on it instead.";

/// The same printed earthbend clause with only the replacement sentence
/// withheld: the control that separates "four" (replacement applies) from
/// "three" (no replacement).
const SOLID_GROUND_WITHOUT_REPLACEMENT: &str = "When this enchantment enters, earthbend 3. (Target land you control becomes a 0/0 creature with haste that's still a land. Put three +1/+1 counters on it. When it dies or is exiled, return it to the battlefield tapped.)";

fn mana_pool() -> Vec<ManaUnit> {
    let mut mana = Vec::new();
    for kind in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        mana.extend((0..6).map(|i| ManaUnit::new(kind, ObjectId(9000 + i), false, vec![])));
    }
    mana.extend(
        (0..6).map(|i| ManaUnit::new(ManaType::Colorless, ObjectId(9100 + i), false, vec![])),
    );
    mana
}

fn destroy_target_creature() -> ManaCost {
    ManaCost::Cost {
        generic: 1,
        shards: vec![ManaCostShard::Black, ManaCostShard::Black],
    }
}

struct Board {
    runner: GameRunner,
    ground: ObjectId,
    forest: ObjectId,
    their_island: ObjectId,
    /// P0's second land, so the earthbend target prompt has a real choice and
    /// the offered set is observable.
    other_land: ObjectId,
    /// An extra P0 instant staged in hand, used to remove the animated land.
    removal: Option<ObjectId>,
    events: Vec<GameEvent>,
}

/// P0 to act in the precombat main with Solid Ground in hand and one land each,
/// so the earthbend's "land you control" scope has a friendly and a hostile
/// candidate to choose between.
fn board(oracle: &str, removal: Option<(&str, &str, ManaCost)>) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana_pool());
    let ground = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Solid Ground", oracle)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let removal = removal.map(|(name, text, cost)| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(cost)
            .id()
    });
    let forest = scenario.add_land(P0, "Forest").id();
    let their_island = scenario.add_land(P1, "Island").id();
    let other_land = scenario.add_land(P0, "Swamp").id();
    Board {
        runner: scenario.build(),
        ground,
        forest,
        their_island,
        other_land,
        removal,
        events: Vec::new(),
    }
}

impl Board {
    fn act(&mut self, action: GameAction) {
        let result = self
            .runner
            .act(action)
            .expect("the engine must accept the action");
        self.events.extend(result.events);
    }

    fn pass(&mut self) {
        self.act(GameAction::PassPriority);
    }

    fn cast(&mut self, spell: ObjectId, targets: Vec<ObjectId>) {
        let card_id = self.runner.state().objects[&spell].card_id;
        self.act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets,
            payment_mode: CastPaymentMode::Auto,
        });
    }

    /// Drive until the earthbend target prompt, assert the offered set, and
    /// choose `land`.
    fn choose_earthbend_target(&mut self, land: ObjectId, expected: Vec<ObjectId>) {
        let mut expected = expected;
        expected.sort_by_key(|id| id.0);
        for _ in 0..40 {
            match self.runner.state().waiting_for.clone() {
                WaitingFor::TriggerTargetSelection {
                    player, selection, ..
                } => {
                    assert_eq!(player, P0, "the earthbending player chooses the land");
                    let mut offered: Vec<ObjectId> = selection
                        .current_legal_targets
                        .iter()
                        .map(|target| match target {
                            TargetRef::Object(id) => *id,
                            other => panic!("an object prompt offered {other:?}"),
                        })
                        .collect();
                    offered.sort_by_key(|id| id.0);
                    assert_eq!(
                        offered, expected,
                        "CR 701.66a: earthbend targets lands its controller controls"
                    );
                    // CR 701.66a: only lands this player controls are legal, so
                    // P1's Island is offered only when this player controls it.
                    assert!(
                        !offered.contains(&self.their_island)
                            || expected.contains(&self.their_island),
                        "CR 701.66a: an Island this player does not control must \
                         not be offered"
                    );
                    self.act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(land)),
                    });
                    return;
                }
                WaitingFor::Priority { .. } if !self.runner.state().stack.is_empty() => self.pass(),
                other => panic!("expected the earthbend target prompt, got {other:?}"),
            }
        }
        panic!("the earthbend target prompt never appeared");
    }

    /// The common case: both of P0's lands are offered and the Forest is chosen.
    fn answer_earthbend_target(&mut self) {
        self.choose_earthbend_target(self.forest, vec![self.forest, self.other_land]);
    }

    /// Answer a cast-time `TargetSelection` prompt with `target` (the Aura
    /// announcement path asks for its attach target this way).
    fn answer_target_selection(&mut self, target: ObjectId) {
        match self.runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                self.act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                });
            }
            WaitingFor::Priority { .. } => {}
            other => panic!("target selection: unexpected prompt {other:?}"),
        }
    }

    /// Pass priority until the stack and every pending prompt are gone.
    fn settle(&mut self) {
        for _ in 0..80 {
            match self.runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } if self.runner.state().stack.is_empty() => return,
                WaitingFor::Priority { .. } => self.pass(),
                WaitingFor::OrderTriggers { .. } => {
                    engine::game::triggers::drain_order_triggers_with_identity(
                        self.runner.state_mut(),
                    );
                }
                other => panic!("unexpected prompt while settling: {other:?}"),
            }
        }
        panic!("the board never settled");
    }

    /// Cast Solid Ground and resolve its ETB earthbend to completion.
    fn resolve_solid_ground(&mut self) {
        self.cast(self.ground, vec![]);
        self.answer_earthbend_target();
        self.settle();
    }

    fn object(&self, id: ObjectId) -> &GameObject {
        &self.runner.state().objects[&id]
    }

    fn assert_animated(&self, counters: u32) {
        let land = self.object(self.forest);
        assert!(
            land.card_types.core_types.contains(&CoreType::Creature),
            "CR 701.66a: the land becomes a creature"
        );
        assert!(
            land.card_types.core_types.contains(&CoreType::Land),
            "CR 701.66a: ... and it's still a land"
        );
        assert_eq!(land.controller, P0, "the land's controller is unchanged");
        assert!(
            land.keywords.contains(&Keyword::Haste),
            "CR 701.66a: the land becomes a 0/0 creature with haste"
        );
        assert_eq!(
            land.counters.get(&CounterType::Plus1Plus1).copied(),
            Some(counters),
            "+1/+1 counters on the animated land (CR 701.66a, CR 614.1a)"
        );
        assert_eq!(
            (land.power, land.toughness),
            (Some(counters as i32), Some(counters as i32)),
            "0/0 plus {counters} +1/+1 counters"
        );
    }

    fn assert_settled(&self) {
        assert!(
            matches!(self.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "the interaction settles at priority, got {:?}",
            self.runner.state().waiting_for
        );
        assert!(self.runner.state().stack.is_empty(), "the stack is empty");
    }
}

/// (a) + (b) + (c) + (e target axis): the ETB earthbend animates the land its
/// controller controls, and Solid Ground's own replacement makes earthbend 3
/// place four +1/+1 counters (CR 614.1a).
#[test]
fn solid_ground_earthbend_places_four_counters_through_its_replacement() {
    let mut board = board(SOLID_GROUND, None);
    board.resolve_solid_ground();

    board.assert_animated(4);

    // The opponent's land is untouched: the earthbend never reached it.
    let island = board.object(board.their_island);
    assert_eq!(island.controller, P1);
    assert!(
        !island.card_types.core_types.contains(&CoreType::Creature),
        "P1's Island was not earthbent"
    );
    assert!(island.counters.is_empty());

    // (c) CR 701.66b: the bend is registered, observable as an Earthbend event
    // for its controller plus the turn's bending tracking.
    assert!(
        board.events.iter().any(|event| matches!(
            event,
            GameEvent::Earthbend { controller, .. } if *controller == P0
        )),
        "expected a GameEvent::Earthbend for P0; events = {:?}",
        board.events
    );
    let player = board
        .runner
        .state()
        .players
        .iter()
        .find(|player| player.id == P0)
        .expect("P0 exists");
    assert!(
        player.bending_types_this_turn.contains(&BendingType::Earth),
        "P0 earthbent this turn"
    );

    board.assert_settled();
}

/// (b) control: the same printed earthbend 3 without the replacement sentence
/// places exactly three +1/+1 counters. This is what proves the fourth counter
/// above comes from Solid Ground's replacement, not from the earthbend count.
#[test]
fn solid_ground_earthbend_without_the_replacement_places_three_counters() {
    let mut board = board(SOLID_GROUND_WITHOUT_REPLACEMENT, None);
    board.resolve_solid_ground();

    board.assert_animated(3);
    board.assert_settled();
}

/// (d) dies: CR 701.66a's delayed return puts the animated land back tapped as
/// an ordinary land under the earthbending player's control (CR 701.66a's
/// "under your control", fixed by CR 603.7e). Owner and earthbender coincide in
/// this case, which is why the owner-agnostic reading is pinned separately by
/// `solid_ground_earthbend_returns_the_land_under_the_earthbenders_control`.
#[test]
fn solid_ground_earthbent_land_returns_tapped_when_it_dies() {
    let mut board = board(
        SOLID_GROUND,
        Some((
            "Murder",
            "Destroy target creature.",
            destroy_target_creature(),
        )),
    );
    board.resolve_solid_ground();
    board.assert_animated(4);

    let murder = board.removal.expect("Murder is in hand");
    board.cast(murder, vec![board.forest]);
    board.settle();

    let returned = board.object(board.forest);
    assert_eq!(
        returned.zone,
        Zone::Battlefield,
        "CR 701.66a: the dead land returns to the battlefield"
    );
    assert!(returned.tapped, "CR 701.66a: it returns tapped");
    assert_eq!(
        returned.controller, P0,
        "CR 701.66a + CR 603.7e: it returns under the earthbending player's control"
    );
    assert!(
        !returned.card_types.core_types.contains(&CoreType::Creature),
        "the returned card is an ordinary land again (a new object)"
    );
    assert!(returned.counters.is_empty());
    board.assert_settled();
}

/// (d) exile: the same delayed return binds the land's exile.
#[test]
fn solid_ground_earthbent_land_returns_tapped_when_exiled() {
    let mut board = board(
        SOLID_GROUND,
        Some((
            "Exile spell",
            "Exile target creature.",
            ManaCost::generic(1),
        )),
    );
    board.resolve_solid_ground();
    board.assert_animated(4);

    let exile = board.removal.expect("the exile spell is in hand");
    board.cast(exile, vec![board.forest]);
    board.settle();

    let returned = board.object(board.forest);
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(returned.tapped, "CR 701.66a: it returns tapped");
    assert_eq!(
        returned.controller, P0,
        "under the earthbending player's control"
    );
    board.assert_settled();
}

/// (e) player axis: the earthbend resolves for the player who controlled the
/// source when its ETB trigger fired (CR 109.5), and the delayed return's
/// "you" is that earthbending player (CR 603.7e), not whoever controls the
/// source by the time the land dies.
///
/// P1 takes Solid Ground with an activated "gain control" ability while the ETB
/// trigger is already on the stack — the engine's production control path
/// (a layer-2 `ChangeController` effect), not a state assignment, which the
/// layer system reverts.
#[test]
fn solid_ground_earthbend_resolves_for_the_player_who_triggered_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana_pool());
    let ground = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Solid Ground", SOLID_GROUND)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .with_mana_cost(destroy_target_creature())
        .id();
    let stealer = scenario
        .add_artifact_from_oracle(
            P1,
            "Enchantment stealer",
            "{0}: Gain control of target enchantment.",
        )
        .id();
    let forest = scenario.add_land(P0, "Forest").id();
    let other_land = scenario.add_land(P0, "Swamp").id();
    let their_island = scenario.add_land(P1, "Island").id();
    let mut board = Board {
        runner: scenario.build(),
        ground,
        forest,
        their_island,
        other_land,
        removal: Some(murder),
        events: Vec::new(),
    };

    board.cast(board.ground, vec![]);
    board.answer_earthbend_target();
    assert!(
        !board.runner.state().stack.is_empty(),
        "reach guard: the earthbend trigger is still on the stack"
    );

    // P0 passes; P1 answers with the control-change ability.
    board.pass();
    board.act(GameAction::ActivateAbility {
        source_id: stealer,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    });
    match board.runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection { .. } => {
            board.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(board.ground)),
            });
        }
        WaitingFor::Priority { .. } => {}
        other => panic!("stealer activation: unexpected prompt {other:?}"),
    }
    board.settle();

    assert_eq!(
        board.object(board.ground).controller,
        P1,
        "reach guard: the control change took (layer 2)"
    );
    assert!(
        board
            .object(board.forest)
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach guard: the earthbend still ran for P0"
    );

    let murder = board.removal.expect("Murder is in hand");
    board.cast(murder, vec![board.forest]);
    board.settle();

    let returned = board.object(board.forest);
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(returned.tapped);
    assert_eq!(
        returned.controller, P0,
        "CR 109.5 + CR 603.7e: the earthbend was P0's, so the land returns \
         under P0's control even though P1 now controls the source"
    );
    board.assert_settled();
}

/// (d)/(e) player axis, the discriminating case: the earthbent land is owned by
/// P1 but controlled by P0. CR 701.66a returns it "under your control" — the
/// earthbending player's control — not its owner's, so a return that fell back
/// to the zone move's owner default would put it under P1. Confiscate provides
/// the control change through the production Aura path.
#[test]
fn solid_ground_earthbend_returns_the_land_under_the_earthbenders_control() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana_pool());
    let ground = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Solid Ground", SOLID_GROUND)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .with_mana_cost(destroy_target_creature())
        .id();
    let confiscate = scenario.add_real_card(P0, "Confiscate", Zone::Hand, db);
    let forest = scenario.add_land(P0, "Forest").id();
    let other_land = scenario.add_land(P0, "Swamp").id();
    let their_island = scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
    let mut board = Board {
        runner: scenario.build(),
        ground,
        forest,
        their_island,
        other_land,
        removal: Some(murder),
        events: Vec::new(),
    };

    // P0 takes P1's Island; it stays owned by P1.
    board.cast(confiscate, vec![board.their_island]);
    board.answer_target_selection(board.their_island);
    board.settle();
    assert_eq!(
        board.object(board.their_island).controller,
        P0,
        "reach guard: Confiscate gives P0 control of the Island"
    );
    assert_eq!(board.object(board.their_island).owner, P1);

    board.cast(board.ground, vec![]);
    board.choose_earthbend_target(
        board.their_island,
        vec![board.forest, board.other_land, board.their_island],
    );
    board.settle();

    let animated = board.object(board.their_island);
    assert_eq!(animated.owner, P1, "reach guard: P1 owns the land");
    assert_eq!(animated.controller, P0, "reach guard: P0 earthbent it");
    assert!(
        animated.card_types.core_types.contains(&CoreType::Creature),
        "reach guard: the earthbend animated the Island"
    );

    let murder = board.removal.expect("Murder is in hand");
    board.cast(murder, vec![board.their_island]);
    board.settle();

    let returned = board.object(board.their_island);
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(returned.tapped);
    assert_eq!(returned.owner, P1);
    assert_eq!(
        returned.controller, P0,
        "CR 701.66a: \"under your control\" is the earthbending player's \
         control, not the owner's"
    );
    board.assert_settled();
}
