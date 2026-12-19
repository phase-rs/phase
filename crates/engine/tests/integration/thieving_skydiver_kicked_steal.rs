//! Thieving Skydiver — formerly census row `"thieving skydiver"` (`wrong_object`,
//! retired by this module's fixes), clauses "X can't be 0." and "If that artifact is an Equipment, attach it to
//! this creature.".
//!
//! Thieving Skydiver prints "Kicker {X}. X can't be 0.". CR 702.33a makes the
//! kicker an optional additional cost; CR 601.2b + CR 107.3a have the caster
//! announce its X while casting, and the printed annotation forbids X = 0. A
//! creature spell has no spell ability to carry the floor, so before the fix the
//! floor reached no carrier and a kicked Skydiver was offered (and accepted)
//! X = 0. The floor now rides the object as `CastingRestriction::MinimumX` and
//! the announcement reads it through `casting::announced_x_floor`.
//!
//! Every row drives the real cast pipeline (`GameAction::CastSpell` →
//! `DecideOptionalCost` → `ChooseX`) or the real activation pipeline
//! (`GameAction::ActivateAbility`), with verbatim MTGJSON Oracle text:
//!
//!   * `thieving_skydiver_kicked_x_cannot_be_zero` — PRIMARY REVERT
//!     DISCRIMINATOR: `min == 1` and `ChooseX { value: 0 }` is refused (before
//!     the fix: `min == 0`, accepted).
//!   * `verdeloth_kicked_x_may_be_zero` — negative sibling: "Kicker {X}" with no
//!     annotation may announce 0.
//!   * `thieving_skydiver_unkicked_announces_no_x` — CR 702.33d: an unkicked
//!     Skydiver announces no X, so the floor never blocks the cast.
//!   * `mind_grind_keeps_its_spell_floor` — the spell ability's own floor still
//!     reaches the announcement through the new authority.
//!   * `thieving_skydiver_kicked_without_mana_for_x_is_reversed` — no legal X:
//!     the kicker declaration is refused and the kicker choice stays open.
//!   * `activated_x_ignores_the_objects_spell_floor` — CR 602.2b + CR 107.3k:
//!     an activated ability's X is independent of the object's spell floor.
//!
//! The attach rider "If that artifact is an Equipment, attach it to this
//! creature." attaches the gained artifact to Skydiver itself: CR 201.5 + CR
//! 700.7 make "this creature" the source, CR 701.3a moves the Equipment from
//! wherever it is, CR 301.5c forbids an Equipment from equipping itself (this
//! attachment does not), and CR 400.7 + CR
//! 701.3b leave the Equipment where it is if Skydiver has left the battlefield.
//! Before the fix the host collapsed onto the gained artifact, so the attach was
//! a self-attachment no-op. Each kicked row casts with X = 1 and drives the
//! enters trigger to an empty stack:
//!
//!   * `thieving_skydiver_attaches_stolen_equipment_to_itself` — PRIMARY REVERT
//!     DISCRIMINATOR: an opponent's equipped Bonesplitter ends attached to
//!     Skydiver (before the fix: still on its prior host).
//!   * `thieving_skydiver_steals_a_non_equipment_without_attaching` — "If that
//!     artifact is an Equipment" is false for Sol Ring: stolen, nothing attaches.
//!   * `thieving_skydiver_moves_its_own_equipment_onto_itself` — ruling: an
//!     artifact you already control may be targeted and is moved onto Skydiver.
//!   * `thieving_skydiver_gone_before_resolution_leaves_the_equipment_in_place` —
//!     ruling: Skydiver gone, the control change still happens but the
//!     Equipment stays on its current host.

use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{CastingRestriction, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Thieving Skydiver `{1}{U}` Creature — Merfolk Rogue 2/1, keywords
/// `["Flying","Kicker"]` — verbatim MTGJSON Oracle text.
const THIEVING_SKYDIVER: &str = "Kicker {X}. X can't be 0. (You may pay an additional {X} as you cast this spell.)\nFlying\nWhen this creature enters, if it was kicked, gain control of target artifact with mana value X or less. If that artifact is an Equipment, attach it to this creature.";

/// Verdeloth the Ancient `{4}{G}{G}` Legendary Creature — Treefolk 4/7, keywords
/// `["Kicker"]` — verbatim MTGJSON Oracle text.
const VERDELOTH: &str = "Kicker {X} (You may pay an additional {X} as you cast this spell.)\nSaproling creatures and other Treefolk creatures get +1/+1.\nWhen Verdeloth enters, if it was kicked, create X 1/1 green Saproling creature tokens.";

/// Mind Grind `{X}{U}{B}` Sorcery — verbatim MTGJSON Oracle text.
const MIND_GRIND: &str = "Each opponent reveals cards from the top of their library until they reveal X land cards, then puts all cards revealed this way into their graveyard. X can't be 0.";

/// Chimeric Staff `{4}` Artifact — verbatim MTGJSON Oracle text.
const CHIMERIC_STAFF: &str =
    "{X}: This artifact becomes an X/X Construct artifact creature until end of turn.";

/// Bonesplitter `{1}` Artifact — Equipment — verbatim MTGJSON Oracle text.
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";

/// Short Sword `{1}` Artifact — Equipment — verbatim MTGJSON Oracle text.
const SHORT_SWORD: &str = "Equipped creature gets +1/+1.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";

/// Sol Ring `{1}` Artifact — verbatim MTGJSON Oracle text.
const SOL_RING: &str = "{T}: Add {C}{C}.";

/// Thieving Skydiver in P0's hand, built through the MTGJSON-keyword parser route
/// (the production card-data route), with `islands` Islands on the battlefield.
fn skydiver_with_islands(islands: usize) -> (GameRunner, ObjectId) {
    let (scenario, skydiver) = skydiver_scenario(islands);
    (scenario.build(), skydiver)
}

/// The unbuilt scenario behind [`skydiver_with_islands`], so a row can add its
/// own artifacts and creatures before `build()`.
fn skydiver_scenario(islands: usize) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skydiver = scenario
        .add_creature_to_hand(P0, "Thieving Skydiver", 2, 1)
        .from_oracle_text_with_keywords(&["flying", "kicker"], THIEVING_SKYDIVER)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    for _ in 0..islands {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    (scenario, skydiver)
}

/// CR 601.2b: cast `spell` and assert, unconditionally, that the kicker is
/// offered before any X is announced.
fn cast_to_kicker_choice(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 begins the cast");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the kicker must be offered first, got {:?}",
        runner.state().waiting_for
    );
}

/// The `(min, max)` of the pending X announcement, asserting it was reached.
fn x_bounds(runner: &GameRunner) -> (u32, u32) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseXValue {
            player, min, max, ..
        } => {
            assert_eq!(*player, P0, "P0 announces the X");
            (*min, *max)
        }
        other => panic!("expected the X announcement, got {other:?}"),
    }
}

/// PRIMARY REVERT DISCRIMINATOR. CR 601.2b + CR 107.3a: kicked, Thieving
/// Skydiver's "X can't be 0." makes 1 the lowest X the caster may announce.
#[test]
fn thieving_skydiver_kicked_x_cannot_be_zero() {
    let (mut runner, skydiver) = skydiver_with_islands(3);
    cast_to_kicker_choice(&mut runner, skydiver);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");

    let (min, max) = x_bounds(&runner);
    assert_eq!(min, 1, "\"X can't be 0.\" floors the kicker's X");
    assert_eq!(
        max, 1,
        "three Islands leave one mana for X after {{1}}{{U}}"
    );

    assert!(
        runner.act(GameAction::ChooseX { value: 0 }).is_err(),
        "X = 0 must be refused"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "the refused announcement leaves the X prompt open, got {:?}",
        runner.state().waiting_for
    );

    // Reach guard: the legal announcement completes the cast.
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 is legal");
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Stack);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the cast completes, got {:?}",
        runner.state().waiting_for
    );
}

/// Negative sibling. CR 107.3a: Verdeloth the Ancient prints "Kicker {X}" with no
/// floor, so a kicked Verdeloth may announce X = 0.
#[test]
fn verdeloth_kicked_x_may_be_zero() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let verdeloth = scenario
        .add_creature_to_hand(P0, "Verdeloth the Ancient", 4, 7)
        .from_oracle_text_with_keywords(&["kicker"], VERDELOTH)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        })
        .id();
    for _ in 0..8 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let mut runner = scenario.build();
    cast_to_kicker_choice(&mut runner, verdeloth);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");

    let (min, max) = x_bounds(&runner);
    assert_eq!(min, 0, "no printed floor: X may be 0");
    assert_eq!(max, 2);
    runner
        .act(GameAction::ChooseX { value: 0 })
        .expect("X = 0 is legal for Verdeloth");
}

/// CR 702.33d: only a spell whose kicker was declared is kicked. Declining the
/// kicker announces no X, so the floor never blocks the cast (CR 601.3: the
/// `MinimumX` restriction is not a timing gate either).
#[test]
fn thieving_skydiver_unkicked_announces_no_x() {
    let (mut runner, skydiver) = skydiver_with_islands(2);
    cast_to_kicker_choice(&mut runner, skydiver);
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("P0 declines the kicker");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "an unkicked Skydiver announces no X"
    );
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Stack);

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the unkicked Skydiver resolves, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Battlefield);
}

/// CR 601.2b + CR 107.3a: Mind Grind's floor is its spell ability's own
/// `min_x_value`; it must still reach the announcement through the authority
/// that also reads the object floor (no object floor here).
#[test]
fn mind_grind_keeps_its_spell_floor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mind_grind = scenario
        .add_spell_to_hand_from_oracle(P0, "Mind Grind", false, MIND_GRIND)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X, ManaCostShard::Blue, ManaCostShard::Black],
        })
        .id();
    for color in [
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Blue,
        ManaColor::Black,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&mind_grind].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mind_grind,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts Mind Grind");
    let (min, max) = x_bounds(&runner);
    assert_eq!(min, 1, "Mind Grind's \"X can't be 0.\" floors its X");
    assert!(max >= 1, "reach guard: a legal X exists (max {max})");
}

/// CR 601.2b + CR 107.3a: kicked, with no mana left for X, Skydiver has no legal
/// X (min 1 > max 0), so the engine refuses the kicker declaration: no X prompt
/// is offered, the caster is still at the kicker choice, and declining it
/// completes the cast unkicked.
#[test]
fn thieving_skydiver_kicked_without_mana_for_x_is_reversed() {
    let (mut runner, skydiver) = skydiver_with_islands(2);
    cast_to_kicker_choice(&mut runner, skydiver);
    let err = runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect_err("no legal X: the kicker declaration can't be completed");
    assert!(
        format!("{err:?}").contains("Minimum legal X value 1 exceeds maximum payable X value 0"),
        "unexpected error: {err:?}"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the reversed declaration offers no X prompt and leaves the kicker choice open, got {:?}",
        runner.state().waiting_for
    );

    // Reach guard: the reversed state is live — declining completes the cast.
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("P0 declines the kicker");
    assert_eq!(runner.state().objects[&skydiver].zone, Zone::Stack);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the unkicked cast completes, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 602.2b + CR 107.3k: an activated ability's X is its own. An object that
/// carries a spell floor (`MinimumX`) still announces its activation's X from 0.
/// No printed card has both a kicker "X can't be 0." and an X-cost activated
/// ability, but the object keeps `casting_restrictions` on the battlefield, so a
/// Skydiver that gains such an ability would reach this branch; Chimeric Staff
/// (verbatim) supplies the X activation and the fixture supplies the floor.
#[test]
fn activated_x_ignores_the_objects_spell_floor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let staff = scenario
        .add_artifact_from_oracle(P0, "Chimeric Staff", CHIMERIC_STAFF)
        .id();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&staff)
        .unwrap()
        .casting_restrictions
        .push(CastingRestriction::MinimumX { value: 1 });

    runner
        .act(GameAction::ActivateAbility {
            source_id: staff,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 activates Chimeric Staff");
    let (min, max) = x_bounds(&runner);
    assert_eq!(
        min, 0,
        "the object's spell floor doesn't bind an activation's X"
    );
    assert_eq!(max, 2, "reach guard: two Islands pay up to X = 2");
}

/// What [`drive_kicked_trigger`] observed while it drove the enters trigger.
#[derive(Default)]
struct TriggerDrive {
    /// The trigger's target prompt opened and was answered with the named id.
    target_prompt_answered: bool,
    events: Vec<GameEvent>,
}

impl TriggerDrive {
    fn attach_resolved(&self) -> bool {
        self.events.iter().any(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Attach,
                    ..
                }
            )
        })
    }
}

/// Cast `skydiver` kicked with X = 1 (CR 702.33a + CR 601.2b), then drive the
/// enters trigger to an empty stack, choosing `target` by id whenever a target
/// prompt opens. With `leave_first`, Skydiver is put into the graveyard while
/// its trigger waits on the stack.
fn drive_kicked_trigger(
    runner: &mut GameRunner,
    skydiver: ObjectId,
    target: ObjectId,
    leave_first: bool,
) -> TriggerDrive {
    cast_to_kicker_choice(runner, skydiver);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");
    let (min, max) = x_bounds(runner);
    assert_eq!(min, 1, "\"X can't be 0.\" floors the kicker's X");
    assert!(max >= 1, "reach guard: X = 1 is payable (max {max})");
    let mut drive = TriggerDrive::default();
    let result = runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 is legal");
    drive.events.extend(result.events);

    let mut left = false;
    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return drive,
            WaitingFor::Priority { .. }
                if leave_first
                    && !left
                    && runner.state().objects[&skydiver].zone == Zone::Battlefield =>
            {
                assert_eq!(
                    runner.state().stack.len(),
                    1,
                    "only the enters trigger waits on the stack"
                );
                let mut events = Vec::new();
                engine::game::zones::move_to_zone(
                    runner.state_mut(),
                    skydiver,
                    Zone::Graveyard,
                    &mut events,
                );
                left = true;
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                let result = runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("the named artifact is a legal target");
                drive.target_prompt_answered = true;
                drive.events.extend(result.events);
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            other => {
                let other = format!("{other:?}");
                let result = runner
                    .act(GameAction::PassPriority)
                    .unwrap_or_else(|err| panic!("stuck at {other}: {err:?}"));
                drive.events.extend(result.events);
            }
        }
    }
    panic!(
        "the enters trigger did not finish; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// PRIMARY REVERT DISCRIMINATOR. CR 701.3a + CR 201.5 + CR 613.1b: kicked with
/// X = 1, Skydiver gains control of an opponent's Bonesplitter and attaches it to
/// itself, taking it from the opponent's creature. Before the fix the host
/// collapsed onto Bonesplitter itself (a CR 301.5c no-op), so it stayed on the
/// Bears. A second opponent Equipment (Short Sword) makes the target a real
/// choice and must be left alone.
#[test]
fn thieving_skydiver_attaches_stolen_equipment_to_itself() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let lions = scenario.add_creature(P1, "Savannah Lions", 2, 1).id();
    let bonesplitter = scenario
        .add_artifact_from_oracle(P1, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let short_sword = scenario
        .add_artifact_from_oracle(P1, "Short Sword", SHORT_SWORD)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), bonesplitter, bears);
    attach_to(runner.state_mut(), short_sword, lions);

    let drive = drive_kicked_trigger(&mut runner, skydiver, bonesplitter, false);

    // Reach guards: the target prompt opened (two legal artifacts) and the
    // GainControl half resolved.
    assert!(
        drive.target_prompt_answered,
        "the trigger's target prompt must open and be answered"
    );
    let state = runner.state();
    assert_eq!(state.objects[&skydiver].zone, Zone::Battlefield);
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(skydiver)),
        "\"attach it to this creature\" puts Bonesplitter on Skydiver, not back on \
         the Bears ({bears:?})"
    );
    assert!(state.objects[&skydiver].attachments.contains(&bonesplitter));
    assert!(!state.objects[&bears].attachments.contains(&bonesplitter));
    // CR 613.4c: Bonesplitter's +2/+0 now applies to Skydiver (printed 2/1).
    assert_eq!(state.objects[&skydiver].power(Reader::Outside), Some(4));

    // Hostile sibling: the untargeted Short Sword keeps its controller and host.
    assert_eq!(state.objects[&short_sword].controller, P1);
    assert_eq!(
        state.objects[&short_sword].attached_to,
        Some(AttachTarget::Object(lions))
    );
}

/// Negative sibling. "If that artifact is an Equipment" is false for Sol Ring:
/// CR 701.3a never runs, so the steal happens and nothing is attached.
#[test]
fn thieving_skydiver_steals_a_non_equipment_without_attaching() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let sol_ring = scenario
        .add_artifact_from_oracle(P1, "Sol Ring", SOL_RING)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();

    let drive = drive_kicked_trigger(&mut runner, skydiver, sol_ring, false);

    // Reach guard: the GainControl half resolved.
    let state = runner.state();
    assert_eq!(state.objects[&sol_ring].controller, P0);
    assert!(state.objects[&skydiver].attachments.is_empty());
    assert_eq!(state.objects[&sol_ring].attached_to, None);
    assert!(
        !drive.attach_resolved(),
        "the Equipment condition gates the attach off for a non-Equipment"
    );
}

/// Ruling: "Thieving Skydiver's ability can target an artifact you already
/// control. You'll attach it to Thieving Skydiver if it's an Equipment." CR
/// 701.3a: the Equipment is taken from where it currently is (P0's
/// Ornithopter). Sol Ring makes the target a real choice.
#[test]
fn thieving_skydiver_moves_its_own_equipment_onto_itself() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let ornithopter = scenario.add_creature(P0, "Ornithopter", 0, 2).id();
    let bonesplitter = scenario
        .add_artifact_from_oracle(P0, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let sol_ring = scenario
        .add_artifact_from_oracle(P0, "Sol Ring", SOL_RING)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), bonesplitter, ornithopter);

    let drive = drive_kicked_trigger(&mut runner, skydiver, bonesplitter, false);

    assert!(
        drive.target_prompt_answered,
        "the trigger's target prompt must open and be answered"
    );
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(skydiver))
    );
    assert!(!state.objects[&ornithopter]
        .attachments
        .contains(&bonesplitter));
    assert_eq!(
        state.objects[&sol_ring].attached_to, None,
        "the untargeted Sol Ring is untouched"
    );
}

/// Ruling: "If the Equipment can't be attached to Thieving Skydiver, most likely
/// because Thieving Skydiver has left the battlefield before its triggered
/// ability resolves, the Equipment remains attached to whatever it's currently
/// attached to" and "The control-change effect … doesn't expire if Thieving
/// Skydiver leaves the battlefield." CR 400.7: the Skydiver in the graveyard is a
/// new object, so "this creature" names nothing and CR 701.3b leaves the
/// Equipment where it is.
#[test]
fn thieving_skydiver_gone_before_resolution_leaves_the_equipment_in_place() {
    let (mut scenario, skydiver) = skydiver_scenario(3);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bonesplitter = scenario
        .add_artifact_from_oracle(P1, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), bonesplitter, bears);

    drive_kicked_trigger(&mut runner, skydiver, bonesplitter, true);

    // Reach guards: Skydiver left first, and the GainControl half still resolved.
    let state = runner.state();
    assert_eq!(state.objects[&skydiver].zone, Zone::Graveyard);
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(bears)),
        "with Skydiver gone, Bonesplitter stays on the Bears"
    );
}
