//! CR 400.7d + CR 702.51c: a permanent spell's abilities read the creatures that convoked it
//! after it resolves, though the spell itself left the stack.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreError, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ANCIENT_IMPERIOSAUR: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nTrample, ward {2}\nThis creature enters with two +1/+1 counters on it for each creature that convoked it.";

#[test]
fn venerated_loxodon_counters_go_to_its_convokers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [a, b, c] = ["Bear A", "Bear B", "Bear C"].map(|name| {
        scenario
            .add_creature(P0, name, 2, 2)
            .with_color(vec![ManaColor::White])
            .id()
    });
    let loxodon = scenario.add_real_card(P0, "Venerated Loxodon", Zone::Hand, db);
    let mut runner = scenario.build();
    // The printed {4}{W} becomes {1}{W}: the convoker pays {W} and a land pays the generic {1}.
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::White],
        generic: 1,
    };
    let object = runner.state_mut().objects.get_mut(&loxodon).unwrap();
    object.mana_cost = cost.clone();
    object.base_mana_cost = cost;
    runner.cast(loxodon).convoke_with(&[a, b]).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&loxodon].zone, Zone::Battlefield);
    let counters = |id| {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    assert_eq!([counters(a), counters(b), counters(c)], [1, 1, 0]);
}

#[test]
fn ancient_imperiosaur_enters_with_two_counters_per_convoker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let convoker = scenario
        .add_creature(P0, "Bear", 2, 2)
        .with_color(vec![ManaColor::Green])
        .id();
    let imperiosaur = {
        let mut builder = scenario.add_creature_to_hand(P0, "Ancient Imperiosaur", 6, 6);
        builder
            .from_oracle_text_with_keywords(&["Convoke", "Trample", "Ward"], ANCIENT_IMPERIOSAUR);
        // The printed {5}{G}{G} becomes {G} so the one convoker pays all of it.
        builder.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        builder.id()
    };
    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&imperiosaur]
            .keywords
            .contains(&Keyword::Convoke),
        "reach: the spell has convoke"
    );
    runner.cast(imperiosaur).convoke_with(&[convoker]).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&imperiosaur].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&imperiosaur]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(2)
    );
}

/// P0's Venerated Loxodon ({4}{W}) in hand, two Grizzly Bears to convoke it, Ephemerate, and
/// the Plains that pay for the rest of both spells.
struct LoxodonBoard {
    runner: GameRunner,
    loxodon: ObjectId,
    bears: [ObjectId; 2],
    ephemerate: ObjectId,
}

fn loxodon_board() -> LoxodonBoard {
    let db = shared_card_db().expect("printed integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears =
        [(); 2].map(|()| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let loxodon = scenario.add_real_card(P0, "Venerated Loxodon", Zone::Hand, db);
    let ephemerate = scenario.add_real_card(P0, "Ephemerate", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    LoxodonBoard {
        runner: scenario.build(),
        loxodon,
        bears,
        ephemerate,
    }
}

/// Both players pass once, so only the top of the stack resolves.
/// (`GameRunner::resolve_top` passes until the stack shrinks, which would also resolve the
/// enters trigger that replaces the spell.)
fn resolve_one(runner: &mut GameRunner) {
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).unwrap();
    }
}

fn assert_only_loxodon_trigger_on_stack(state: &GameState, loxodon: ObjectId) {
    assert_eq!(state.objects[&loxodon].zone, Zone::Battlefield);
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].source_id, loxodon);
    assert!(matches!(
        state.stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
}

fn plus_ones(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// CR 702.51c + CR 400.7: the Grizzly Bears that Ephemerate returns is a new object that did
/// not convoke Venerated Loxodon, though it keeps its storage id.
#[test]
fn venerated_loxodon_gives_no_counter_to_a_blinked_convoker() {
    let LoxodonBoard {
        mut runner,
        loxodon,
        bears: [blinked, stayed],
        ephemerate,
    } = loxodon_board();
    runner
        .cast(loxodon)
        .convoke_with(&[blinked, stayed])
        .commit();
    resolve_one(&mut runner);
    assert_only_loxodon_trigger_on_stack(runner.state(), loxodon);

    let before = runner.state().objects[&blinked].incarnation;
    runner.cast(ephemerate).target_object(blinked).commit();
    resolve_one(&mut runner);
    assert_only_loxodon_trigger_on_stack(runner.state(), loxodon);
    assert_eq!(runner.state().objects[&blinked].zone, Zone::Battlefield);
    assert_ne!(runner.state().objects[&blinked].incarnation, before);

    resolve_one(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        [blinked, stayed].map(|id| plus_ones(runner.state(), id)),
        [0, 1]
    );
}

/// Rewrites every convoke record to the bare object ids that v0.151.0 and older wrote.
fn to_bare_convoke_ids(value: &mut serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(fields) => fields
            .iter_mut()
            .map(|(key, inner)| {
                if key != "convoked_creatures" {
                    return to_bare_convoke_ids(inner);
                }
                let record = inner.as_array_mut().expect("a convoke record is a list");
                for convoker in record.iter_mut() {
                    *convoker = convoker["object_id"].clone();
                }
                record.len()
            })
            .sum(),
        serde_json::Value::Array(items) => items.iter_mut().map(to_bare_convoke_ids).sum(),
        _ => 0,
    }
}

/// The state's raw and captured saves, each as this version and as an older one writes it.
fn saves(state: &GameState) -> Vec<(serde_json::Value, serde_json::Value)> {
    [
        serde_json::to_value(state).unwrap(),
        serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap(),
    ]
    .into_iter()
    .map(|current| {
        let mut older = current.clone();
        assert!(
            to_bare_convoke_ids(&mut older) > 0,
            "reach: the save holds a convoke record"
        );
        (current, older)
    })
    .collect()
}

fn restore(save: serde_json::Value) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the save decodes")
        .into_game_state()
}

/// CR 702.51c + CR 400.7: an older save names Venerated Loxodon's convokers by bare id. While
/// the spell is being cast, is on the stack, or has its enters trigger pending, that record is
/// still to be read, so the save is refused; the current form restores and gives both counters.
#[test]
fn a_pending_loxodon_with_a_bare_convoke_record_is_refused() {
    let LoxodonBoard {
        mut runner,
        loxodon,
        bears,
        ..
    } = loxodon_board();
    let refused = |state: &GameState, stage: &str| {
        for (current, older) in saves(state) {
            restore(current).unwrap_or_else(|error| panic!("{stage}: {error}"));
            assert_eq!(
                restore(older).err(),
                Some(PersistedRestoreError::LegacyConvokeRecordNotRestorable {
                    object_id: loxodon
                }),
                "{stage}"
            );
        }
    };

    let card_id = runner.state().objects[&loxodon].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: loxodon,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .unwrap();
    for bear in bears {
        runner
            .act(GameAction::TapForConvoke {
                object_id: bear,
                mana_type: ManaType::Colorless,
            })
            .unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    refused(runner.state(), "paying for the spell");

    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(runner.state().objects[&loxodon].zone, Zone::Stack);
    refused(runner.state(), "spell on the stack");

    resolve_one(&mut runner);
    assert_only_loxodon_trigger_on_stack(runner.state(), loxodon);
    refused(runner.state(), "enters trigger on the stack");
    for (current, _) in saves(runner.state()) {
        let mut restored = GameRunner::from_state(restore(current).unwrap());
        resolve_one(&mut restored);
        assert_eq!(bears.map(|id| plus_ones(restored.state(), id)), [1, 1]);
    }

    // Once the trigger has resolved, nothing reads the record again.
    resolve_one(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(bears.map(|id| plus_ones(runner.state(), id)), [1, 1]);
    for (_, older) in saves(runner.state()) {
        let restored = restore(older).expect("a record nothing will read does not block the save");
        assert_eq!(bears.map(|id| plus_ones(&restored, id)), [1, 1]);
    }
}

/// Clever Concealment never asks which creatures convoked it, so an older save made while it
/// waits on the stack still loads and it still resolves.
#[test]
fn a_pending_spell_that_ignores_its_convokers_restores_with_a_bare_record() {
    let db = shared_card_db().expect("printed integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears =
        [(); 2].map(|()| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let spell = scenario.add_real_card(P0, "Clever Concealment", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let mut runner = scenario.build();
    runner
        .cast(spell)
        .target_objects(&[bears[0]])
        .convoke_with(&bears)
        .commit();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    for (_, older) in saves(runner.state()) {
        let mut restored = GameRunner::from_state(restore(older).expect("the save loads"));
        resolve_one(&mut restored);
        assert!(restored.state().objects[&bears[0]].is_phased_out());
        assert!(!restored.state().objects[&bears[1]].is_phased_out());
    }
}

/// CR 608.2h + CR 616.1 + CR 702.51c: a counter replacement choice that pauses a
/// resolving *triggered* ability (not the spell-resolution frame) has already bound
/// its recipients, so an old-format save with bare convoke ids loads and the choice
/// still completes. Before recipient selection the same save still refuses.
const WINDING_CONSTRICTOR: &str =
    "If one or more counters would be put on an artifact or creature you control, that many plus one of each of those kinds of counters are put on that permanent instead.";
const BRANCHING_EVOLUTION: &str =
    "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on that creature instead.";

#[test]
fn a_paused_counter_replacement_on_a_resolving_trigger_restores_with_bare_records() {
    let db = shared_card_db().expect("printed integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears =
        [(); 2].map(|()| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    scenario.add_creature_from_oracle(P0, "Winding Constrictor", 2, 3, WINDING_CONSTRICTOR);
    scenario.add_enchantment_from_oracle(P0, "Branching Evolution", BRANCHING_EVOLUTION);
    let loxodon = scenario.add_real_card(P0, "Venerated Loxodon", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let mut runner = scenario.build();

    // The printed {4}{W} becomes {1}{W}: the convoker pays {W} and a land pays the generic {1}.
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::White],
        generic: 1,
    };
    {
        let object = runner.state_mut().objects.get_mut(&loxodon).unwrap();
        object.mana_cost = cost.clone();
        object.base_mana_cost = cost;
    }
    runner.cast(loxodon).convoke_with(&[bears[0]]).commit();
    resolve_one(&mut runner); // the spell resolves; its enters trigger is on the stack

    // Before recipient selection the bare record still cannot be trusted.
    for (_, older) in saves(runner.state()) {
        assert!(
            restore(older).is_err(),
            "a save with the pending trigger still refuses"
        );
    }

    resolve_one(&mut runner); // resolving the trigger pauses on the first counter placement
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "reach: the resolving trigger paused on the replacement-order choice"
    );

    let current = serde_json::to_value(runner.state()).unwrap();
    let mut older = current.clone();
    to_bare_convoke_ids(&mut older);
    let restored_state = restore(older).expect("the paused replacement restores with bare ids");
    let mut restored = GameRunner::from_state(restored_state);
    assert!(matches!(
        restored.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));

    // Choosing Constrictor first (the "+1" replacement) then doubling yields four
    // counters on the convoker and none on the non-convoker; the consumed
    // recipients still drive the continuation.
    for _ in 0..16 {
        if matches!(
            restored.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            restored
                .act(GameAction::ChooseReplacement { index: 0 })
                .unwrap();
        } else if restored.state().stack.is_empty() {
            break;
        } else {
            restored.act(GameAction::PassPriority).unwrap();
        }
    }
    assert_eq!(
        bears.map(|id| plus_ones(restored.state(), id)),
        [4, 0],
        "the latched continuation still owns the counter recipients"
    );
}

/// CR 608.2h + CR 616.1 + CR 702.51c: a counter replacement on an unrelated
/// resolving spell must not exempt a different pending triggered ability's bare
/// convoke record from restore refusal. Battlegrowth pauses on its own
/// `CounterAdditions` frame while the Loxodon trigger below it still needs its
/// record; the save must refuse instead of loading and dropping the Loxodon
/// counters. The same bare record is trusted only when the Loxodon trigger itself
/// owns the paused counter continuation (the test above).
#[test]
fn an_unrelated_counter_replacement_does_not_exempt_a_pending_bare_convoke_record() {
    let db = shared_card_db().expect("printed integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let convoker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Winding Constrictor", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Branching Evolution", Zone::Battlefield, db);
    let loxodon = scenario.add_real_card(P0, "Venerated Loxodon", Zone::Hand, db);
    let battlegrowth = scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();

    // The printed {4}{W} becomes {1}{W}: the Constrictor pays the generic {1}
    // and a white land pays the colored {W}.
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::White],
        generic: 1,
    };
    {
        let object = runner.state_mut().objects.get_mut(&loxodon).unwrap();
        object.mana_cost = cost.clone();
        object.base_mana_cost = cost;
    }
    runner.cast(loxodon).convoke_with(&[convoker]).commit();
    resolve_one(&mut runner); // the spell resolves; its enters trigger is on the stack
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, loxodon);

    // Cast Battlegrowth on the Constrictor while the Loxodon trigger is still
    // pending, and pause on Battlegrowth's own counter-replacement order.
    runner.cast(battlegrowth).target_object(convoker).commit();
    resolve_one(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "reach: Battlegrowth paused on its counter-replacement order"
    );

    let current = serde_json::to_value(runner.state()).unwrap();
    let mut older = current.clone();
    to_bare_convoke_ids(&mut older);

    // The bare Loxodon record belongs to a different pending ability than the
    // paused counter continuation, so the save must be refused explicitly.
    assert_eq!(
        restore(older),
        Err(PersistedRestoreError::LegacyConvokeRecordNotRestorable {
            object_id: loxodon
        }),
        "the old-format save must be refused because the Loxodon trigger is not the active counter continuation"
    );

    // The current-format save restores and both counter events resolve for four
    // each: Battlegrowth on the Constrictor and the latched Loxodon trigger.
    let mut restored = GameRunner::from_state(restore(current).expect("the current save restores"));
    eprintln!(
        "DBG after restore stack={} lox rec={:?}",
        restored.state().stack.len(),
        restored
            .state()
            .objects
            .get(&loxodon)
            .map(|o| o.convoked_creatures.clone())
    );
    for _ in 0..16 {
        if matches!(
            restored.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            restored
                .act(GameAction::ChooseReplacement { index: 0 })
                .unwrap();
        } else if restored.state().stack.is_empty() {
            break;
        } else {
            restored.act(GameAction::PassPriority).unwrap();
        }
        if restored.state().stack.is_empty() {
            break;
        }
    }
    eprintln!("DBG final conv={}", plus_ones(restored.state(), convoker));
    assert_eq!(
        plus_ones(restored.state(), convoker),
        8,
        "both counter events must apply: Battlegrowth and the latched Loxodon trigger"
    );
}

/// CR 113.7a + CR 702.51c + CR 400.7: a pending trigger outlives its source
/// blinking. The trigger's latched source carries the convoke snapshot the live
/// re-entered object no longer has, so the checked-restore guard must read the
/// latched record to refuse a bare-id save; dropping that lookup would let the
/// old-format save through via the live fallback.
#[test]
fn a_pending_trigger_after_its_source_blinks_refuses_bare_via_the_latched_source() {
    let LoxodonBoard {
        mut runner,
        loxodon,
        bears,
        ephemerate,
    } = loxodon_board();
    runner.cast(loxodon).convoke_with(&bears).commit();
    resolve_one(&mut runner); // the spell resolves; its enters trigger is on the stack

    // Blink the source while its trigger is still pending (CR 113.7a).
    runner.cast(ephemerate).target_object(loxodon).commit();
    resolve_one(&mut runner); // resolve Ephemerate only; the Loxodon trigger stays pending
    assert_eq!(runner.state().objects[&loxodon].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the original trigger stays pending and the re-entry adds its own"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == loxodon),
        "the original trigger must still be pending"
    );

    let current = serde_json::to_value(runner.state()).unwrap();
    let mut older = current.clone();
    to_bare_convoke_ids(&mut older);

    // The re-entered Loxodon is a new incarnation with no convoke record of its own.
    assert!(
        runner.state().objects[&loxodon]
            .convoked_creatures
            .is_empty(),
        "the re-entered Loxodon has no convoke record"
    );

    // The current (typed) save restores, keeping the pending trigger intact.
    let mut restored = GameRunner::from_state(restore(current).expect("the current save restores"));
    assert_eq!(restored.state().stack.len(), 2);
    assert!(
        restored
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == loxodon),
        "the current save keeps the original trigger pending"
    );

    // Resolve the re-entry trigger first: its source has no convoke record, so it
    // adds nothing, while the latched original still credits the convokers.
    let mut passes = 0;
    while restored.state().stack.len() == 2 && passes < 4 {
        restored.act(GameAction::PassPriority).unwrap();
        passes += 1;
    }
    assert_eq!(
        restored.state().stack.len(),
        1,
        "the re-entry trigger resolves first"
    );
    assert_eq!(
        bears.map(|id| plus_ones(restored.state(), id)),
        [0, 0],
        "the re-entry trigger must not credit the returned Loxodon's convoke record"
    );
    let mut passes = 0;
    while !restored.state().stack.is_empty() && passes < 4 {
        restored.act(GameAction::PassPriority).unwrap();
        passes += 1;
    }
    assert!(restored.state().stack.is_empty());
    assert_eq!(
        bears.map(|id| plus_ones(restored.state(), id)),
        [1, 1],
        "the latched original trigger credits the convokers"
    );

    // The old-format save is refused exactly: the latched source is the only
    // record and it is unreadable in bare form.
    assert_eq!(
        restore(older),
        Err(PersistedRestoreError::LegacyConvokeRecordNotRestorable { object_id: loxodon }),
        "the old-format save refuses when the latched source is the sole record"
    );
}

#[test]
fn zz_debug_stack_frames() {
    let db = shared_card_db().expect("printed integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears =
        [(); 2].map(|()| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    scenario.add_creature_from_oracle(P0, "Winding Constrictor", 2, 3, WINDING_CONSTRICTOR);
    scenario.add_enchantment_from_oracle(P0, "Branching Evolution", BRANCHING_EVOLUTION);
    let loxodon = scenario.add_real_card(P0, "Venerated Loxodon", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let mut runner = scenario.build();
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::White],
        generic: 1,
    };
    {
        let object = runner.state_mut().objects.get_mut(&loxodon).unwrap();
        object.mana_cost = cost.clone();
        object.base_mana_cost = cost;
    }
    runner.cast(loxodon).convoke_with(&[bears[0]]).commit();
    resolve_one(&mut runner);
    resolve_one(&mut runner);
    eprintln!(
        "STACK: {}",
        runner
            .state()
            .resolution_stack
            .iter()
            .map(|f| match f {
                engine::types::resolution::ResolutionFrame::CounterAdditions(_) =>
                    "CounterAdditions".to_string(),
                engine::types::resolution::ResolutionFrame::AbilityContinuation(_) =>
                    "AbilityContinuation".to_string(),
                engine::types::resolution::ResolutionFrame::SpellResolution(_) =>
                    "SpellResolution".to_string(),
                other => format!("{:?}", std::mem::discriminant(other)),
            })
            .collect::<Vec<_>>()
            .join(" | ")
    );
}
