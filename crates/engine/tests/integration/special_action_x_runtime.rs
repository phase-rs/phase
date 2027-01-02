//! t104 — RUNTIME WITNESSES for the SPECIAL-ACTION X channel (CR 107.3d / CR 702.37f).
//!
//! Turning a face-down permanent face up is a SPECIAL ACTION (CR 116.2b): it uses no stack and
//! never passes through `push_ability_entry`. So neither pre-existing X channel could reach it,
//! BY CONSTRUCTION:
//!   * `GameObject::cost_x_paid` is the CR 107.3m *cast* channel — and a face-down permanent was
//!     cast for {3} (CR 702.37c), so its `cost_x_paid` is 0.
//!   * t97's source-keyed carrier published only for an *activated ability*.
//!
//! CR 107.3d: "If a cost associated with a special action, such as a suspend cost or a morph
//! cost, has an {X} or an X in it, the value of X is chosen by the player taking the special
//! action immediately before they pay that cost."
//! CR 702.37f (morph) / CR 702.168e (disguise): "If a permanent's morph cost includes X, other
//! abilities of that permanent may also refer to X. The value of X in those abilities is equal to
//! the value of X chosen as the morph special action was taken."
//!
//! The three live faces put X in three DIFFERENT AST slots, consumed at three different times —
//! and all three bind through the SAME field, `ResolvedAbility::chosen_x`, stamped at trigger
//! INSTANTIATION by `triggers::build_triggered_ability`:
//!
//!   | face                | slot                                  | consumed at      |
//!   |---------------------|---------------------------------------|------------------|
//!   | Warbreak Trumpeter  | `Token.count`                         | resolution       |
//!   | Aurelia's Vindicator| `multi_target.max`                    | TARGET SELECTION |
//!   | Bane of the Living  | `PumpAll.power/toughness = Var("-X")` | resolution       |
//!
//! MEASURED ON PRISTINE MAIN, through this same path (before the channel existed): flipping
//! Warbreak Trumpeter (Morph {X}{X}{R}) cost **1 mana** — the {X} shards were dropped entirely,
//! not merely unbound — and created **0 goblins**. Both halves are fixed here and pinned below.
//!
//! HARNESS NOTE (inherited from t96/t97, learned the hard way): `add_card_to_hand` builds a
//! name-only object "without rules text" — a probe built on it is VACUOUS and reads 0 for
//! everything, which looks exactly like a fabrication. Every card below is therefore synthesized
//! from its VERBATIM Oracle text (pool export), and the Hooded Hydra control exists precisely to
//! catch a regression back into that vacuum.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::resolved_commands::{ResolvedPromptTransition, ResolvedRulesCommand};
use engine::types::zones::Zone;

// ─────────────────────────────────────────────────────────────────────────────
// VERBATIM Oracle text (pool export — NOT paraphrased, NOT from memory).
//
// NOTE: Warbreak Trumpeter's trigger is bare "create X 1/1 red Goblin creature tokens". There is
// NO "where X is the amount of mana spent" clause on the card — the X binds implicitly via
// CR 702.37f. This matters: the morph cost is {X}{X}{R}, so "the amount of mana spent" would be
// 2X+1, not X. A fix built to that (mis)quote would be wrong by a factor of two.
// ─────────────────────────────────────────────────────────────────────────────

const WARBREAK_TRUMPETER: &str = "Morph {X}{X}{R} (You may cast this card face down as a 2/2 \
                                  creature for {3}. Turn it face up any time for its morph \
                                  cost.)\nWhen this creature is turned face up, create X 1/1 red \
                                  Goblin creature tokens.";

const BANE_OF_THE_LIVING: &str = "Morph {X}{B}{B} (You may cast this card face down as a 2/2 \
                                  creature for {3}. Turn it face up any time for its morph \
                                  cost.)\nWhen this creature is turned face up, all creatures get \
                                  -X/-X until end of turn.";

const AURELIAS_VINDICATOR: &str = "Flying, lifelink, ward {2}\nDisguise {X}{3}{W}\nWhen this \
                                   creature is turned face up, exile up to X other target \
                                   creatures from the battlefield and/or creature cards from \
                                   graveyards.\nWhen this creature leaves the battlefield, return \
                                   the exiled cards to their owners' hands.";

/// CONTROL card — its morph cost has NO X ({3}{G}{G}). Its X is the CAST-X channel (CR 107.3m),
/// and its turn-face-up rider is a REPLACEMENT, not a trigger.
const HOODED_HYDRA: &str = "This creature enters with X +1/+1 counters on it.\nWhen this creature \
                            dies, create a 1/1 green Snake creature token for each +1/+1 counter \
                            on it.\nMorph {3}{G}{G}\nAs this creature is turned face up, put five \
                            +1/+1 counters on it.";

fn add_mana(runner: &mut engine::game::scenario::GameRunner, ty: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(ty, ObjectId(0), false, vec![]);
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

fn pool_total(runner: &engine::game::scenario::GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

/// Battlefield objects whose name contains `needle`, as (name, power, toughness).
fn named_on_battlefield(
    runner: &engine::game::scenario::GameRunner,
    needle: &str,
) -> Vec<(String, i32, i32)> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.name.contains(needle))
        .map(|o| {
            (
                o.name.clone(),
                o.power(Reader::Outside).unwrap_or(0),
                o.toughness(Reader::Outside).unwrap_or(0),
            )
        })
        .collect()
}

fn zone_size(runner: &engine::game::scenario::GameRunner, zone: Zone) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| o.zone == zone)
        .count()
}

/// CR 702.37c: cast `card` face down as a 2/2, landing it on the battlefield.
fn play_face_down(runner: &mut engine::game::scenario::GameRunner, card: ObjectId) {
    let card_id = runner.state().objects[&card].card_id;
    add_mana(runner, ManaType::Colorless, 3);
    runner
        .act(GameAction::PlayFaceDown {
            object_id: card,
            card_id,
        })
        .expect("play face down");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&card].face_down,
        "reach-guard: the card must actually be FACE DOWN on the battlefield, or nothing below \
         is a test of the turn-face-up path"
    );
}

/// CR 116.2b + CR 107.3d: take the turn-face-up special action, announcing `x`, then drive any
/// resulting trigger (including its target selection) to resolution.
fn turn_face_up_for_x(runner: &mut engine::game::scenario::GameRunner, card: ObjectId, x: u32) {
    runner
        .act(GameAction::TurnFaceUp {
            object_id: card,
            x: Some(x),
        })
        .expect("turn face up for the announced X");
    drain_trigger_targets(runner);
    runner.advance_until_stack_empty();
}

/// CR 603.3d: a turn-face-up trigger picks its targets as it goes on the stack.
fn drain_trigger_targets(runner: &mut engine::game::scenario::GameRunner) {
    let mut chosen: Vec<engine::types::ability::TargetRef> = Vec::new();
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                // CR 601.2c: each slot takes a DISTINCT object, so track the picks.
                let slot = &target_slots[selection.current_slot];
                let pick = slot
                    .legal_targets
                    .iter()
                    .find(|t| !chosen.contains(t))
                    .cloned();
                if let Some(target) = pick.clone() {
                    chosen.push(target);
                }
                runner
                    .act(GameAction::ChooseTarget { target: pick })
                    .expect("choose a legal target for the turn-face-up trigger");
            }
            _ => break,
        }
    }
}

/// CR 107.3d: offer the choice even when only zero is payable. Each X
/// shard consumes the same announced value, including for disguise.
#[test]
fn offered_turn_up_bounds_repeated_x_and_disguise_and_pays_the_chosen_cost() {
    use engine::types::game_state::{ManaAmountComposition, PayableResource};

    for (name, text, power, toughness, color, mana, max) in [
        (
            "Warbreak Trumpeter",
            WARBREAK_TRUMPETER,
            1,
            1,
            ManaType::Red,
            1,
            0,
        ),
        (
            "Warbreak Trumpeter",
            WARBREAK_TRUMPETER,
            1,
            1,
            ManaType::Red,
            5,
            2,
        ),
        (
            "Aurelia's Vindicator",
            AURELIAS_VINDICATOR,
            4,
            2,
            ManaType::White,
            6,
            2,
        ),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let card = scenario
            .add_creature_to_hand_from_oracle(P0, name, power, toughness, text)
            .id();
        scenario.add_creature(P1, "Doomed Traveler", 1, 1);
        scenario.add_creature(P1, "Grizzly Bears", 2, 2);
        let mut runner = scenario.build();
        play_face_down(&mut runner, card);
        add_mana(&mut runner, color, mana);
        let (flat, _, grouped) = engine::ai_support::legal_actions_for_viewer(runner.state(), P0);
        let action = GameAction::TurnFaceUp {
            object_id: card,
            x: None,
        };
        assert!(flat.contains(&action) && grouped[&card].contains(&action));
        let wire = serde_json::to_value(&action).unwrap();
        assert_eq!(wire["data"].get("x"), Some(&serde_json::Value::Null));
        runner.act(serde_json::from_value(wire).unwrap()).unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::PayAmountChoice {
                resource: PayableResource::Mana {
                    composition: ManaAmountComposition::ConcretizeX,
                    ..
                },
                min: 0,
                max: bound,
                source_id,
                ..
            } if bound == max && source_id == card
        ));
        assert_eq!(pool_total(&runner), mana);
        runner
            .act(GameAction::SubmitPayAmount { amount: max })
            .unwrap();
        assert_eq!(pool_total(&runner), 0);
        assert!(!runner.state().objects[&card].face_down);
        drain_trigger_targets(&mut runner);
        runner.advance_until_stack_empty();
        if color == ManaType::Red {
            assert_eq!(
                named_on_battlefield(&runner, "Goblin Token").len(),
                max as usize
            );
        } else {
            assert_eq!(zone_size(&runner, Zone::Exile), max as usize);
        }
    }
}

/// CR 106.6 + CR 118.3: the turn-face-up X range excludes mana that can't pay
/// the morph cost, and both advertised endpoints are payable.
#[test]
fn turn_face_up_x_bounds_exclude_mana_restricted_to_activations() {
    use engine::types::ability::ChosenAttribute;
    use engine::types::game_state::{CastPaymentMode, ManaAmountComposition, PayableResource};
    use engine::types::mana::ManaColor;

    const SUNKEN_CITADEL: &str = "This land enters tapped. As it enters, choose a color.\n\
        {T}: Add one mana of the chosen color.\n\
        {T}: Add two mana of the chosen color. Spend this mana only to activate abilities of land sources.";

    for choose_max in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bane = scenario
            .add_creature_to_hand_from_oracle(P0, "Bane of the Living", 4, 3, BANE_OF_THE_LIVING)
            .id();
        let citadel = scenario
            .add_land_from_oracle(P0, "Sunken Citadel", SUNKEN_CITADEL)
            .id();
        let mut runner = scenario.build();
        play_face_down(&mut runner, bane);
        add_mana(&mut runner, ManaType::Black, 2);
        add_mana(&mut runner, ManaType::Colorless, 1);
        // Model an untapped Citadel that previously entered with black chosen.
        runner
            .state_mut()
            .objects
            .get_mut(&citadel)
            .unwrap()
            .chosen_attributes
            .push(ChosenAttribute::Color(ManaColor::Black));
        runner
            .act(GameAction::ActivateAbility {
                source_id: citadel,
                ability_index: 1,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("float the Citadel's two restricted mana");
        let restricted_from_citadel = |unit: &engine::types::mana::ManaShape| {
            unit.source_id == citadel && !unit.restrictions.is_empty()
        };
        let pool = &runner.state().players[0].mana_pool;
        assert_eq!(pool.count_where(restricted_from_citadel), 2);
        assert_eq!(pool.total(), 5);

        runner
            .act(GameAction::TurnFaceUp {
                object_id: bane,
                x: None,
            })
            .expect("open the morph X prompt");
        let WaitingFor::PayAmountChoice {
            player: P0,
            source_id,
            resource:
                PayableResource::Mana {
                    composition: ManaAmountComposition::ConcretizeX,
                    ..
                },
            min,
            max,
            ..
        } = runner.state().waiting_for
        else {
            panic!("expected a turn-face-up X prompt");
        };
        assert_eq!(source_id, bane);
        assert_eq!(
            (min, max),
            (0, 1),
            "only the three unrestricted pips can pay"
        );
        assert_eq!(pool_total(&runner), 5);

        let amount = if choose_max { max } else { min };
        runner
            .act(GameAction::SubmitPayAmount { amount })
            .expect("the advertised endpoint must pay and turn Bane face up");
        assert!(!runner.state().objects[&bane].face_down);
        let pool = &runner.state().players[0].mana_pool;
        assert_eq!(pool.count_where(restricted_from_citadel), 2);
        assert_eq!(pool.total(), 3 - amount as usize);
    }
}

/// CR 104.3a + CR 800.4a: concession removes the owner's Bane even when
/// another player controls it. An unanswered morph X prompt pays nothing.
#[test]
fn turn_face_up_x_prompt_returns_priority_when_the_permanent_leaves_with_its_owner() {
    use engine::game::engine::apply;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::{ManaAmountComposition, PayableResource};

    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PostCombatMain);
    let bane = scenario.add_real_card(P0, "Bane of the Living", Zone::Hand, db);
    let control_magic = scenario.add_real_card(P1, "Control Magic", Zone::Hand, db);
    let island = scenario.add_real_card(P1, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );

    for color in [
        ManaType::Blue,
        ManaType::Blue,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        runner.state_mut().players[1].mana_pool.add(ManaUnit::new(
            color,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    runner.cast(control_magic).target_object(bane).resolve();
    let permanent = &runner.state().objects[&bane];
    assert!(permanent.face_down);
    assert_eq!((permanent.owner, permanent.controller), (P0, P1));

    for _ in 0..3 {
        runner.state_mut().players[1].mana_pool.add(ManaUnit::new(
            ManaType::Black,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    runner
        .act(GameAction::TurnFaceUp {
            object_id: bane,
            x: None,
        })
        .expect("P1 opens the morph X prompt");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayAmountChoice {
            player: P1,
            source_id,
            resource: PayableResource::Mana {
                composition: ManaAmountComposition::ConcretizeX,
                ..
            },
            ..
        } if source_id == bane
    ));

    apply(
        runner.state_mut(),
        P0,
        GameAction::Concede { player_id: P0 },
    )
    .expect("the owner can concede while P1 is choosing X");
    assert!(!runner.state().battlefield.contains(&bane));
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    // CR 117.5 + CR 704.5m: the unattached Aura is gone before P1 has priority.
    assert_eq!(runner.state().objects[&control_magic].zone, Zone::Graveyard);
    assert_eq!(runner.state().players[1].mana_pool.total(), 3);

    let card_id = runner.state().objects[&island].card_id;
    apply(
        runner.state_mut(),
        P1,
        GameAction::PlayLand {
            object_id: island,
            card_id,
        },
    )
    .expect("P1 can take a normal priority action after the prompt is dropped");
    assert_eq!(runner.state().objects[&island].zone, Zone::Battlefield);
}

/// CR 800.4a + CR 613.1b: a third player's concession ends the control effect
/// that let the chooser turn the permanent up. The permanent itself stays, so
/// the prompt is withdrawn and the non-active chooser keeps priority.
#[test]
fn turn_face_up_x_prompt_is_withdrawn_when_the_chooser_loses_control() {
    use engine::game::engine::apply;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::player::PlayerId;

    let p2 = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PostCombatMain);
    let bane = scenario.add_real_card(P0, "Bane of the Living", Zone::Hand, db);
    let control_magic = scenario.add_real_card(P1, "Control Magic", Zone::Hand, db);
    let steal = scenario.add_real_card(p2, "Steal Enchantment", Zone::Hand, db);
    for seat in [P0, P1, p2] {
        scenario.with_library_top(seat, &["Library card", "Library card"]);
    }
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    let float = |runner: &mut engine::game::scenario::GameRunner,
                 seat: PlayerId,
                 color: ManaType,
                 count: usize| {
        for _ in 0..count {
            let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
            runner.state_mut().players[usize::from(seat.0)]
                .mana_pool
                .add(unit);
        }
    };

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    float(&mut runner, P1, ManaType::Blue, 4);
    runner.cast(control_magic).target_object(bane).resolve();
    runner.advance_to_phase(Phase::End);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, p2);
    float(&mut runner, p2, ManaType::Blue, 2);
    runner.cast(steal).target_object(control_magic).resolve();
    assert_eq!(runner.state().objects[&bane].controller, p2);

    runner.advance_to_phase(Phase::End);
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0);
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("pass to the Bane's controller");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: p2 }
    );
    float(&mut runner, p2, ManaType::Black, 3);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: bane,
            x: None,
        })
        .expect("the controller opens the morph X prompt");

    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("the Aura's owner concedes");

    assert_eq!(runner.state().objects[&bane].controller, P0);
    assert!(runner.state().objects[&bane].face_down);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: p2 }
    );
    // CR 117.5 + CR 704.5m: Steal Enchantment enchants nothing now.
    assert_eq!(runner.state().objects[&steal].zone, Zone::Graveyard);
    assert_eq!(runner.state().players[2].mana_pool.total(), 3);
}

/// The chooser and maximum of the pending turn-up X prompt for `source`.
fn turn_up_prompt(
    state: &engine::types::game_state::GameState,
    source: ObjectId,
) -> Option<(engine::types::player::PlayerId, u32)> {
    use engine::types::game_state::{ManaAmountComposition, PayableResource};

    match &state.waiting_for {
        WaitingFor::PayAmountChoice {
            player,
            max,
            source_id,
            resource:
                PayableResource::Mana {
                    composition: ManaAmountComposition::ConcretizeX,
                    turn_face_up: Some(_),
                    ..
                },
            ..
        } if *source_id == source => Some((*player, *max)),
        _ => None,
    }
}

/// The `(expected_old, resulting)` prompt transitions journaled since `start`.
fn prompt_transitions_since(
    state: &engine::types::game_state::GameState,
    start: usize,
) -> Vec<(WaitingFor, WaitingFor)> {
    state
        .resolved_rules_journal
        .entries_since(start)
        .iter()
        .filter_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::PromptTransition(command)) => match &command.transition {
                ResolvedPromptTransition::Prompt {
                    expected_old,
                    resulting,
                } => Some((expected_old.clone(), resulting.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// CR 800.4a + CR 118.3: the stolen Swamp leaves with its owner while another
/// player is choosing X. The turn-up is still payable, so the prompt stays with
/// the maximum the surviving mana allows.
#[test]
fn turn_face_up_x_prompt_lowers_its_maximum_when_a_departure_takes_a_land() {
    use engine::game::engine::apply;
    use engine::game::scenario_db::GameScenarioDbExt;

    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario.add_real_card(P0, "Bane of the Living", Zone::Hand, db);
    let confiscate = scenario.add_real_card(P0, "Confiscate", Zone::Hand, db);
    let swamp = scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    add_mana(&mut runner, ManaType::Blue, 6);
    runner.cast(confiscate).target_object(swamp).resolve();
    assert_eq!(runner.state().objects[&swamp].controller, P0);
    add_mana(&mut runner, ManaType::Black, 2);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: bane,
            x: None,
        })
        .expect("open the morph X prompt");
    assert_eq!(turn_up_prompt(runner.state(), bane), Some((P0, 1)));
    let x_prompt = runner.state().waiting_for.clone();
    let start = runner.state().resolved_rules_journal.entries().len();

    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("the Swamp's owner concedes");

    assert_eq!(turn_up_prompt(runner.state(), bane), Some((P0, 0)));
    let rederived = runner.state().waiting_for.clone();
    let transitions = prompt_transitions_since(runner.state(), start);
    runner
        .act(GameAction::SubmitPayAmount { amount: 0 })
        .expect("the offered amount is payable");
    assert!(!runner.state().objects[&bane].face_down);
    assert!(
        transitions.contains(&(x_prompt, rederived)),
        "the concession journals the X prompt's re-derivation"
    );
}

/// CR 800.4a + CR 118.3: Urborg leaves with its owner, so the Islands stop making
/// black mana while another player is choosing X. Not even X = 0 is payable, so
/// the prompt is withdrawn.
#[test]
fn turn_face_up_x_prompt_is_withdrawn_when_a_departure_takes_the_black_mana() {
    use engine::game::engine::apply;
    use engine::game::scenario_db::GameScenarioDbExt;

    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario.add_real_card(P0, "Bane of the Living", Zone::Hand, db);
    scenario.add_real_card(P1, "Urborg, Tomb of Yawgmoth", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    runner
        .act(GameAction::TurnFaceUp {
            object_id: bane,
            x: None,
        })
        .expect("open the morph X prompt");
    assert_eq!(turn_up_prompt(runner.state(), bane), Some((P0, 0)));
    let x_prompt = runner.state().waiting_for.clone();
    let start = runner.state().resolved_rules_journal.entries().len();

    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("Urborg's owner concedes");

    let priority = WaitingFor::Priority { player: P0 };
    assert_eq!(runner.state().waiting_for, priority);
    assert!(runner.state().objects[&bane].face_down);
    assert!(
        prompt_transitions_since(runner.state(), start).contains(&(x_prompt, priority)),
        "the concession journals the X prompt's withdrawal"
    );
}

/// CR 107.3d: opening the prompt tries the turn-up once, at X = 0; publishing the
/// range and issuing the AI's decision read the prompt's bounds and try it not at all.
#[test]
fn turn_face_up_x_prompt_lists_a_wide_range_without_simulating_each_amount() {
    use engine::game::perf_counters;
    use engine::game::scenario_db::GameScenarioDbExt;

    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario.add_real_card(P0, "Bane of the Living", Zone::Hand, db);
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    // CR 702.37e: "Morph {X}{B}{B}", so thirty-two black mana pays up to X = 30.
    add_mana(&mut runner, ManaType::Black, 32);
    perf_counters::reset();
    runner
        .act(GameAction::TurnFaceUp {
            object_id: bane,
            x: None,
        })
        .expect("open the morph X prompt");
    let opened = perf_counters::snapshot().state_clone_for_legality;
    assert_eq!(turn_up_prompt(runner.state(), bane), Some((P0, 30)));
    let amounts: Vec<GameAction> = (0..=30)
        .map(|amount| GameAction::SubmitPayAmount { amount })
        .collect();

    perf_counters::reset();
    let (flat, _, _) = engine::ai_support::legal_actions_for_viewer(runner.state(), P0);
    let contract = engine::ai_support::AiDecisionContract::issue(runner.state(), P0);
    let simulated = perf_counters::snapshot().state_clone_for_legality;

    assert!(amounts.iter().all(|action| flat.contains(action)));
    assert!(!flat.contains(&GameAction::SubmitPayAmount { amount: 31 }));
    assert!(amounts
        .iter()
        .all(|action| contract.permits(runner.state(), P0, action)));
    assert_eq!(simulated, 0);
    assert_eq!(opened, 1);
    assert!(
        runner
            .act(GameAction::SubmitPayAmount { amount: 31 })
            .is_err(),
        "the reducer still refuses an unpayable amount"
    );
    runner
        .act(GameAction::SubmitPayAmount { amount: 30 })
        .expect("the published maximum is payable");
    assert!(!runner.state().objects[&bane].face_down);
    assert_eq!(pool_total(&runner), 0);
}

/// CR 609.4b + CR 116.2b: Vizier of the Menagerie lets its controller spend any
/// mana to cast creature spells. Turning a morph face up casts nothing, so blue
/// mana does not pay Bane's {B}{B} and no X turn-up is offered.
#[test]
fn a_creature_spell_spend_permission_does_not_offer_an_unpayable_turn_up() {
    use engine::game::scenario_db::GameScenarioDbExt;

    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario.add_real_card(P0, "Bane of the Living", Zone::Hand, db);
    scenario
        .add_creature(P0, "Vizier of the Menagerie", 3, 4)
        .with_subtypes(vec!["Snake", "Cleric"])
        .from_oracle_text(
            "You may look at the top card of your library any time.\n\
             You may cast creature spells from the top of your library.\n\
             You can spend mana of any type to cast creature spells.",
        )
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Green],
            generic: 3,
        });
    let swamps = [
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black),
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black),
    ];
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    let turn_up = GameAction::TurnFaceUp {
        object_id: bane,
        x: None,
    };
    add_mana(&mut runner, ManaType::Blue, 3);
    let set_tapped = |runner: &mut engine::game::scenario::GameRunner, tapped: bool| {
        for swamp in swamps {
            runner.state_mut().objects.get_mut(&swamp).unwrap().tapped = tapped;
        }
    };

    set_tapped(&mut runner, true);
    assert!(!engine::ai_support::legal_actions(runner.state()).contains(&turn_up));
    assert!(runner.act(turn_up.clone()).is_err());

    // Reach: with the Swamps untapped, they pay {B}{B} beside the floating blue mana.
    set_tapped(&mut runner, false);
    assert!(engine::ai_support::legal_actions(runner.state()).contains(&turn_up));
    runner.act(turn_up).expect("open the morph X prompt");
    runner
        .act(GameAction::SubmitPayAmount { amount: 0 })
        .expect("the Swamps pay both black pips");
    assert!(!runner.state().objects[&bane].face_down);
    assert!(swamps
        .iter()
        .all(|swamp| runner.state().objects[swamp].tapped));
    assert_eq!(pool_total(&runner), 3);
}

/// CR 118.3 + CR 614.1a: K'rrik lets P0 pay 2 life for each {B}, and Bloodletter
/// of Aclazotz doubles that loss on P1's turn. At 4 life the payment preview
/// counts enough for Bane's {B}{B} but the payment does not go through, so the
/// turn-up is not offered and no prompt opens that nothing could answer.
#[test]
fn a_turn_up_whose_payment_would_fail_is_not_offered() {
    use engine::game::scenario_db::GameScenarioDbExt;

    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario.add_real_card(P0, "Bane of the Living", Zone::Hand, db);
    scenario.add_real_card(P0, "K'rrik, Son of Yawgmoth", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Bloodletter of Aclazotz", Zone::Battlefield, db);
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    add_mana(&mut runner, ManaType::Colorless, 3);
    // P1's turn, with P0 holding priority after P1 passed.
    runner.state_mut().active_player = P1;
    runner.state_mut().players[0].life = 4;
    let turn_up = GameAction::TurnFaceUp {
        object_id: bane,
        x: None,
    };

    assert!(!engine::ai_support::legal_actions(runner.state()).contains(&turn_up));
    assert!(
        !engine::ai_support::validated_candidate_actions(runner.state())
            .iter()
            .any(|candidate| candidate.action == turn_up)
    );
    let contract = engine::ai_support::AiDecisionContract::issue(runner.state(), P0);
    assert!(!contract.permits(runner.state(), P0, &turn_up));
    assert!(runner.act(turn_up.clone()).is_err());

    // Reach: the same board offers it once both life payments are affordable.
    runner.state_mut().players[0].life = 20;
    assert!(engine::ai_support::legal_actions(runner.state()).contains(&turn_up));
    let contract = engine::ai_support::AiDecisionContract::issue(runner.state(), P0);
    assert!(contract.permits(runner.state(), P0, &turn_up));
    runner.act(turn_up).expect("open the morph X prompt");
    runner
        .act(GameAction::SubmitPayAmount { amount: 0 })
        .expect("life pays both black pips");
    assert!(!runner.state().objects[&bane].face_down);
}

/// CR 708.5: the non-controller's interaction view must not advertise a
/// private turn-face-up announcement, even when given an unfiltered state.
#[test]
fn turn_face_up_x_prompt_looks_like_priority_to_the_non_chooser_from_raw_state() {
    use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
    use engine::types::interaction::InteractionSessionId;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario
        .add_creature_to_hand_from_oracle(P0, "Bane of the Living", 4, 3, BANE_OF_THE_LIVING)
        .id();
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    add_mana(&mut runner, ManaType::Black, 2);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("private-turn-up-x".into()),
    )
    .unwrap();
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    let priority_kind = derive_viewer_interaction(state, state, P1).waiting_for_kind;

    runner
        .act(GameAction::TurnFaceUp {
            object_id: bane,
            x: None,
        })
        .expect("open the private morph X prompt");
    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::PayAmountChoice { player: P0, .. }
    ));
    let chooser = derive_viewer_interaction(state, state, P0);
    assert!(chooser.can_submit);
    assert_ne!(chooser.waiting_for_kind, priority_kind);

    let other = derive_viewer_interaction(state, state, P1);
    assert!(!other.can_submit);
    assert_eq!(other.waiting_for_kind, priority_kind);

    let delivered = |viewer| {
        let filtered = engine::game::filter_state_for_viewer(state, viewer);
        engine::game::derived_views::derive_filtered_views(state, &filtered, Some(viewer))
            .priority_window_identity
    };
    assert_eq!(delivered(P1), Some(state.priority_windows_opened));
    assert_eq!(delivered(P0), None);
}

/// CR 116.2b + CR 117.3c + CR 117.4: turning a permanent face up through the X
/// prompt is an action, so a pass made before it no longer counts. Withdrawing
/// the announcement is not an action and leaves that pass standing.
#[test]
fn turn_face_up_x_announced_through_the_prompt_discards_an_earlier_pass() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let bane = scenario
        .add_creature_to_hand_from_oracle(P0, "Bane of the Living", 4, 3, BANE_OF_THE_LIVING)
        .id();
    scenario.with_library_top(P1, &["Library card"]);
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    add_mana(&mut runner, ManaType::Black, 3);
    runner
        .act(GameAction::PassPriority)
        .expect("the active player passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().priority_passes.contains(&P1));

    let announce = GameAction::TurnFaceUp {
        object_id: bane,
        x: None,
    };
    runner.act(announce.clone()).expect("open the X prompt");
    runner.act(GameAction::CancelCast).expect("withdraw it");
    assert!(runner.state().priority_passes.contains(&P1));

    runner.act(announce).expect("open the X prompt again");
    runner
        .act(GameAction::SubmitPayAmount { amount: 1 })
        .expect("announce X = 1");
    assert!(!runner.state().objects[&bane].face_down);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Bane's turned-face-up trigger"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("the player who flipped passes");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the earlier pass must not resolve the trigger"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
}

/// CR 724.5 + CR 724.5a: the controller answers for the active player,
/// using only the active player's mana.
#[test]
fn controlled_turn_up_uses_the_controllers_answer_and_the_permanent_controllers_pool() {
    use engine::game::engine::apply;
    use engine::game::filter_state_for_viewer;
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, submit_interaction,
    };
    use engine::types::interaction::{
        InteractionResponse, InteractionSessionId, InteractionSubmission,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario
        .add_creature_to_hand_from_oracle(P0, "Bane of the Living", 4, 3, BANE_OF_THE_LIVING)
        .id();
    let mut runner = scenario.build();
    play_face_down(&mut runner, bane);
    add_mana(&mut runner, ManaType::Black, 3);
    let state = runner.state_mut();
    state.turn_decision_controller = Some(P1);
    state.priority_player = P1;
    bind_interaction_authority(state, InteractionSessionId("controlled-turn-up".into())).unwrap();
    let flip = GameAction::TurnFaceUp {
        object_id: bane,
        x: None,
    };
    assert!(engine::ai_support::legal_actions_for_viewer(state, P1)
        .0
        .contains(&flip));
    apply(state, P1, flip).unwrap();
    let filtered = filter_state_for_viewer(state, P1);
    let view = derive_viewer_interaction(state, &filtered, P1);
    let answer = InteractionSubmission {
        interaction_id: view.opportunities[0].interaction_id.clone(),
        response: InteractionResponse::Number { value: 1 },
    };
    assert!(submit_interaction(state, P0, answer.clone()).is_err());
    submit_interaction(state, P1, answer).expect("the controller announces X");
    assert!(!state.objects[&bane].face_down);
    assert_eq!(state.players[0].mana_pool.total(), 0);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.priority_player, P1);
}

// ═════════════════════════════════════════════════════════════════════════════
// THE THREE FACES — one per X slot.
// ═════════════════════════════════════════════════════════════════════════════

/// CR 107.3d + CR 702.37f — Warbreak Trumpeter, Morph `{X}{X}{R}`:
/// "When this creature is turned face up, create X 1/1 red Goblin creature tokens."
///
/// The X lives in `Token.count` (an *effect* slot, consumed at resolution). Turned face up for
/// X=3, it must create 3 Goblins. On pristine main this created **0** — the announced X had
/// nowhere to live.
#[test]
fn warbreak_trumpeter_turned_face_up_for_x_creates_x_goblins() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let trumpeter = scenario
        .add_creature_to_hand_from_oracle(P0, "Warbreak Trumpeter", 1, 1, WARBREAK_TRUMPETER)
        .id();
    let mut runner = scenario.build();

    play_face_down(&mut runner, trumpeter);
    add_mana(&mut runner, ManaType::Red, 12);

    turn_face_up_for_x(&mut runner, trumpeter, 3);

    assert!(
        !runner.state().objects[&trumpeter].face_down,
        "reach-guard: the permanent must actually be face up"
    );
    let goblins = named_on_battlefield(&runner, "Goblin Token");
    assert_eq!(
        goblins.len(),
        3,
        "CR 702.37f: turned face up for X=3, Warbreak Trumpeter creates X = 3 Goblins. 0 here \
         means the special action's announced X was DROPPED (the pre-t104 behaviour). \
         MEASURED: {goblins:?}"
    );
    assert!(
        goblins.iter().all(|(_, p, t)| (*p, *t) == (1, 1)),
        "the tokens are 1/1 red Goblins. MEASURED: {goblins:?}"
    );
}

/// CR 107.3d + CR 702.37f — Bane of the Living, Morph `{X}{B}{B}`:
/// "When this creature is turned face up, all creatures get -X/-X until end of turn."
///
/// The X lives in `PumpAll.power/toughness` as `PtValue::Variable("-X")` — a NEGATED placeholder
/// resolved by `pump::resolve_variable_pt`, which reads `ability.chosen_x` and negates it. With
/// `chosen_x` unset that helper returns `None` and the wrath is a silent 0/0 — the board does not
/// move at all. Turned face up for X=2 it must be a -2/-2 sweep.
#[test]
fn bane_of_the_living_turned_face_up_for_x_wraths_for_minus_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bane = scenario
        .add_creature_to_hand_from_oracle(P0, "Bane of the Living", 4, 3, BANE_OF_THE_LIVING)
        .id();
    let victim = scenario.add_creature(P1, "Grizzly Bears", 3, 3).id();
    let mut runner = scenario.build();

    play_face_down(&mut runner, bane);
    add_mana(&mut runner, ManaType::Black, 12);

    turn_face_up_for_x(&mut runner, bane, 2);

    let bears = runner.state().objects.get(&victim);
    assert_eq!(
        bears.map(|o| (
            o.power(Reader::Outside).unwrap_or(0),
            o.toughness(Reader::Outside).unwrap_or(0)
        )),
        Some((1, 1)),
        "CR 702.37f: turned face up for X=2, ALL creatures get -2/-2 — the 3/3 becomes a 1/1. \
         A 3/3 here means the negated X (`PtValue::Variable(\"-X\")`) resolved to 0 and the wrath \
         did nothing. MEASURED: {:?}",
        bears.map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
    );
    // The sweep hits Bane itself too (CR 611.2c — "all creatures", no exclusion): 4/3 -> 2/1.
    let self_pt = runner
        .state()
        .objects
        .get(&bane)
        .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)));
    assert_eq!(
        self_pt,
        Some((Some(2), Some(1))),
        "\"all creatures\" includes Bane of the Living itself: 4/3 - 2/2 = 2/1. MEASURED: \
         {self_pt:?}"
    );
}

/// CR 107.3d + CR 702.168e — Aurelia's Vindicator, Disguise `{X}{3}{W}`:
/// "When this creature is turned face up, exile up to X other target creatures ..."
///
/// THIS is the face that forces the stamp to land at trigger INSTANTIATION rather than at
/// resolution: its X lives in `multi_target.max`, which is consumed during TARGET SELECTION —
/// before the trigger ever resolves. With X unbound the trigger offers "up to 0" targets and
/// exiles nothing, the same silent zero this campaign exists to kill.
#[test]
fn aurelias_vindicator_turned_face_up_for_x_exiles_up_to_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vindicator = scenario
        .add_creature_to_hand_from_oracle(P0, "Aurelia's Vindicator", 4, 2, AURELIAS_VINDICATOR)
        .id();
    scenario.add_creature(P1, "Doomed Traveler", 1, 1);
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();

    play_face_down(&mut runner, vindicator);
    add_mana(&mut runner, ManaType::White, 12);

    let exiled_before = zone_size(&runner, Zone::Exile);
    turn_face_up_for_x(&mut runner, vindicator, 2);

    let exiled = zone_size(&runner, Zone::Exile) - exiled_before;
    assert_eq!(
        exiled, 2,
        "CR 702.168e: turned face up for X=2, the trigger exiles up to X = 2 other target \
         creatures. 0 here means `multi_target.max` read an unbound X and offered 'up to 0' \
         targets — the target-count slot is consumed at SELECTION, so a stamp applied at \
         resolution would arrive too late. MEASURED: {exiled}"
    );
}

// ═════════════════════════════════════════════════════════════════════════════
// DEFECT B — the COST. Announcing X must actually charge 2X + {R}.
// ═════════════════════════════════════════════════════════════════════════════

/// CR 107.1b + CR 601.2f + CR 702.37e: the morph cost's `{X}` shards must be CONCRETIZED before
/// payment. Warbreak Trumpeter is `{X}{X}{R}` — TWO X shards — so X=3 costs 2*3 + {R} = 7 mana.
///
/// MEASURED on pristine main: the flip cost **1 mana**. The unconcretized `ManaCostShard::X`
/// reached mana payment, where `ShardRequirement::X` is not payable and the shard was dropped, so
/// the permanent flipped for its non-X remainder ({R}) alone. That is a strictly worse bug than
/// the missing carrier: without this, binding X would let a player pay {R} and collect X goblins.
#[test]
fn turn_face_up_charges_the_announced_x_for_every_x_shard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let trumpeter = scenario
        .add_creature_to_hand_from_oracle(P0, "Warbreak Trumpeter", 1, 1, WARBREAK_TRUMPETER)
        .id();
    let mut runner = scenario.build();

    play_face_down(&mut runner, trumpeter);
    add_mana(&mut runner, ManaType::Red, 12);
    let before = pool_total(&runner);

    turn_face_up_for_x(&mut runner, trumpeter, 3);

    let spent = before - pool_total(&runner);
    assert_eq!(
        spent, 7,
        "CR 107.1b: EACH `{{X}}` shard costs the announced X, so Morph {{X}}{{X}}{{R}} at X=3 is \
         2*3 + {{R}} = 7 mana. A 1 here is the pre-t104 behaviour: both X shards silently dropped \
         at payment. MEASURED: {spent}"
    );
}

/// CR 118.3: a player can't announce an X they cannot pay for. With only 3 mana available, X=3 on
/// `{X}{X}{R}` (a 7-mana cost) must be REJECTED — and the permanent must stay face down.
#[test]
fn turn_face_up_rejects_an_unpayable_announced_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let trumpeter = scenario
        .add_creature_to_hand_from_oracle(P0, "Warbreak Trumpeter", 1, 1, WARBREAK_TRUMPETER)
        .id();
    let mut runner = scenario.build();

    play_face_down(&mut runner, trumpeter);
    add_mana(&mut runner, ManaType::Red, 3);

    let result = runner.act(GameAction::TurnFaceUp {
        object_id: trumpeter,
        x: Some(3),
    });
    assert!(
        result.is_err(),
        "X=3 on Morph {{X}}{{X}}{{R}} needs 7 mana; with 3 available the announcement is illegal \
         (CR 118.3). Accepting it would flip the permanent for free."
    );
    assert!(
        runner.state().objects[&trumpeter].face_down,
        "a rejected announcement must leave the permanent FACE DOWN"
    );
    assert!(
        named_on_battlefield(&runner, "Goblin Token").is_empty(),
        "a rejected announcement must create no tokens"
    );
}

// ═════════════════════════════════════════════════════════════════════════════
// CONTROLS — each must be able to FAIL, and each pins a different way to get this wrong.
// ═════════════════════════════════════════════════════════════════════════════

/// CR 107.3d — the ANNOUNCED ZERO. X=0 is a legal announcement, and it is the one value where the
/// correct board and the FABRICATED board coincide (an unbound X also resolves to 0). A
/// board-only assertion here would therefore be VACUOUS.
///
/// The discriminating observation is taken while the trigger is ON THE STACK: it must carry
/// `chosen_x == Some(0)` — an announcement of zero — and NOT `None`. That is what pins
/// `Option<u32>` as the right carrier type: a carrier that collapsed 0 into "nothing announced"
/// would leave `None` here and pass a board-only test by luck. The cost is checked too: at X=0,
/// `{X}{X}{R}` costs exactly {R} — 1 mana.
#[test]
fn turn_face_up_for_x_zero_announces_a_real_zero() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let trumpeter = scenario
        .add_creature_to_hand_from_oracle(P0, "Warbreak Trumpeter", 1, 1, WARBREAK_TRUMPETER)
        .id();
    let mut runner = scenario.build();

    play_face_down(&mut runner, trumpeter);
    add_mana(&mut runner, ManaType::Red, 12);
    let before = pool_total(&runner);

    let omitted: GameAction = serde_json::from_value(serde_json::json!({
        "type": "TurnFaceUp",
        "data": { "object_id": trumpeter },
    }))
    .unwrap();
    assert_eq!(
        omitted,
        GameAction::TurnFaceUp {
            object_id: trumpeter,
            x: Some(0),
        }
    );
    runner.act(omitted).expect("omitted X still commits X = 0");

    let spent = before - pool_total(&runner);
    assert_eq!(
        spent, 1,
        "at X=0, Morph {{X}}{{X}}{{R}} costs just {{R}} = 1 mana. MEASURED: {spent}"
    );

    let bound_x = runner
        .state()
        .stack
        .iter()
        .find_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id, ability, ..
            } if *source_id == trumpeter => Some(ability.chosen_x),
            _ => None,
        })
        .expect("the turn-face-up trigger must be on the stack (if not, nothing here is a test)");
    assert_eq!(
        bound_x,
        Some(0),
        "X=0 is an ANNOUNCED zero, not 'no X announced'. `None` here means the carrier collapsed \
         0 into absence — the board (0 goblins) would then be correct only by coincidence. \
         MEASURED: {bound_x:?}"
    );

    runner.advance_until_stack_empty();
    let goblins = named_on_battlefield(&runner, "Goblin Token");
    assert!(
        goblins.is_empty(),
        "announced X=0 creates zero Goblins. Any token here means a non-zero X was FABRICATED — a \
         value the player never announced. MEASURED: {goblins:?}"
    );
}

/// NON-VACUITY + NO-SPURIOUS-PUBLICATION control — Hooded Hydra, Morph `{3}{G}{G}` (**no X**).
///
/// Two jobs, and it can fail at either:
///  1. **The harness really flips permanents.** Hooded Hydra's "As this creature is turned face
///     up, put five +1/+1 counters on it" is a REPLACEMENT (CR 614.1e), independent of any X. If
///     this reads 0 counters, the harness is not turning anything face up and every verdict in
///     this file is void (the `add_card_to_hand` vacuum trap that bit t96).
///  2. **A no-X flip publishes NOTHING.** The carrier must stay `None`: publishing `Some((id, 0))`
///     for a cost with no `{X}` would assert an X that CR 107.3d never granted, and could clobber
///     an unrelated activated ability's in-flight X on another object.
#[test]
fn no_x_morph_flip_publishes_nothing_and_still_turns_face_up() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hydra = scenario
        .add_creature_to_hand_from_oracle(P0, "Hooded Hydra", 0, 0, HOODED_HYDRA)
        .id();
    let mut runner = scenario.build();

    play_face_down(&mut runner, hydra);
    add_mana(&mut runner, ManaType::Green, 12);

    runner
        .act(GameAction::TurnFaceUp {
            object_id: hydra,
            x: Some(0),
        })
        .expect("a no-X morph flips with X=0");
    runner.advance_until_stack_empty();

    // (1) NON-VACUITY: the flip really happened and its replacement really applied.
    assert!(
        !runner.state().objects[&hydra].face_down,
        "NON-VACUITY: the permanent must actually be face up"
    );
    let counters = runner.state().objects[&hydra]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0);
    assert_eq!(
        counters, 5,
        "NON-VACUITY (CR 614.1e): Hooded Hydra's 'As this creature is turned face up, put five \
         +1/+1 counters on it' must apply. A 0 here means the harness never really flipped it and \
         EVERY verdict in this file is void. MEASURED: {counters}"
    );

    // (2) NO SPURIOUS PUBLICATION: a cost with no {X} announces no X.
    assert_eq!(
        runner.state().announced_source_x,
        None,
        "CR 107.3d grants an X choice only 'if a cost ... has an {{X}} ... in it'. Hooded Hydra's \
         Morph {{3}}{{G}}{{G}} has none, so the carrier must stay None. A `Some((.., 0))` here \
         would assert an X the rules never granted and could clobber an unrelated activated \
         ability's in-flight X. MEASURED: {:?}",
        runner.state().announced_source_x
    );
}

/// CR 107.3d is scoped to costs that HAVE an {X}: "if a cost ... has an {X} ... in it". A client
/// announcing X != 0 on a no-X cost is a bug, and must be rejected rather than silently ignored —
/// silently ignoring it would let a malformed action look like a legal flip.
#[test]
fn turn_face_up_rejects_a_nonzero_x_on_a_cost_with_no_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hydra = scenario
        .add_creature_to_hand_from_oracle(P0, "Hooded Hydra", 0, 0, HOODED_HYDRA)
        .id();
    let mut runner = scenario.build();

    play_face_down(&mut runner, hydra);
    add_mana(&mut runner, ManaType::Green, 12);

    let result = runner.act(GameAction::TurnFaceUp {
        object_id: hydra,
        x: Some(4),
    });
    assert!(
        result.is_err(),
        "Morph {{3}}{{G}}{{G}} has no {{X}}, so CR 107.3d grants no choice — X=4 is not a legal \
         announcement and must be rejected, not ignored."
    );
    assert!(
        runner.state().objects[&hydra].face_down,
        "a rejected announcement must leave the permanent FACE DOWN"
    );
}
