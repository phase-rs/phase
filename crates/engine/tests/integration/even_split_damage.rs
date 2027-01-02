//! Damage "divided evenly, rounded down" (Fireball, Dwarven Catapult) asks for no
//! division as the spell is cast. Each recipient still there as it resolves is dealt the
//! same share (CR 608.2h).
//!
//! Verbatim Oracle text (Scryfall).

use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, DistributionScope, DistributionUnit, GameState, PersistedGameState,
    PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const FIREBALL: &str = "This spell costs {1} more to cast for each target beyond the first.\nFireball deals X damage divided evenly, rounded down, among any number of targets.";
const DWARVEN_CATAPULT: &str = "Dwarven Catapult deals X damage divided evenly, rounded down, among all creatures target opponent controls.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const RANGERS_GUILE: &str = "Target creature you control gets +1/+1 and gains hexproof until end of turn. (It can't be the target of spells or abilities your opponents control.)";
const CAROM: &str = "The next 1 damage that would be dealt to target creature this turn is dealt to another target creature instead.\nDraw a card.";
const MANA: usize = 20;

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    unsummon: ObjectId,
    guile: ObjectId,
    caroms: [ObjectId; 2],
    /// Three creatures of one opponent, then the caster's and the other opponent's.
    creatures: Vec<ObjectId>,
}

fn board(name: &str, is_instant: bool, text: &str) -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..MANA)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let creatures = [P1, P1, P1, P0, PlayerId(2)]
        .map(|player| {
            scenario
                .add_creature(player, "Indomitable Ancients", 2, 10)
                .id()
        })
        .to_vec();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, text)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_library_top(P0, &["Mountain"; 2]);
    let mut in_hand = |player, name: &str, text: &str, cost| {
        scenario
            .add_spell_to_hand_from_oracle(player, name, true, text)
            .with_mana_cost(cost)
            .id()
    };
    let unsummon = in_hand(P0, "Unsummon", UNSUMMON, ManaCost::generic(0));
    let guile = in_hand(P1, "Ranger's Guile", RANGERS_GUILE, ManaCost::generic(0));
    let caroms = [(); 2].map(|()| in_hand(P0, "Carom", CAROM, ManaCost::generic(0)));
    Board {
        runner: scenario.build(),
        spell,
        unsummon,
        guile,
        caroms,
        creatures,
    }
}

/// Announces `spell`, up to the choice of X.
fn announce(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is legal");
    // CR 601.2b, then CR 601.2c: X is announced before the targets.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "X comes first, got {:?}",
        runner.state().waiting_for
    );
}

fn choose_x(runner: &mut GameRunner, x: u32) {
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("X can be paid");
}

/// Announces `spell` for `x` with `targets`. No prompt follows the last of them.
fn cast(runner: &mut GameRunner, spell: ObjectId, x: u32, targets: &[TargetRef]) {
    announce(runner, spell);
    choose_x(runner, x);
    choose_targets(runner, targets);
}

/// Chooses `targets` and no more. The spell then goes on the stack without a prompt.
fn choose_targets(runner: &mut GameRunner, targets: &[TargetRef]) {
    let mut chosen = targets.iter().cloned();
    while let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for {
        assert!(target_slots.iter().all(|slot| slot.legal_targets.len() > 1));
        runner
            .act(GameAction::ChooseTarget {
                target: chosen.next(),
            })
            .expect("the target is legal");
    }
    assert_eq!(chosen.next(), None, "every target is chosen");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no division is asked for, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
}

fn fireball(x: u32, targets: usize) -> Board {
    let mut board = board("Fireball", false, FIREBALL);
    let targets: Vec<_> = board.creatures[..targets]
        .iter()
        .map(|&id| TargetRef::Object(id))
        .collect();
    cast(&mut board.runner, board.spell, x, &targets);
    board
}

fn dwarven_catapult(x: u32) -> Board {
    let mut board = board("Dwarven Catapult", true, DWARVEN_CATAPULT);
    cast(&mut board.runner, board.spell, x, &[TargetRef::Player(P1)]);
    board
}

fn mana_spent(runner: &GameRunner) -> usize {
    MANA - runner.state().players[0].mana_pool.total()
}

/// Resolves the stack, with no prompt on the way and nothing left to do.
fn resolve_all(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the spells resolve without a prompt, got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty());
}

/// Resolves the stack and returns the damage marked on each creature.
fn dealt(board: &mut Board) -> Vec<u32> {
    resolve_all(&mut board.runner);
    board
        .creatures
        .iter()
        .map(|id| board.runner.state().objects[id].damage_marked(Reader::Outside))
        .collect()
}

/// Ruling: "if X is 5 and you choose three target creatures, Fireball has a total cost of
/// {7}{R} [...] it deals 1 damage to each of them."
#[test]
fn fireball_divides_evenly_without_asking() {
    let mut board = fireball(5, 3);
    assert_eq!(mana_spent(&board.runner), 8);
    assert_eq!(dealt(&mut board), [1, 1, 1, 0, 0]);
}

/// Ruling: "The division involves only targets that are still legal as Fireball resolves."
#[test]
fn fireball_divides_among_the_targets_still_legal() {
    let mut board = fireball(6, 3);
    let (unsummon, creature) = (board.unsummon, board.creatures[0]);
    board.runner.cast(unsummon).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 3, 3, 0, 0]);

    // CR 608.2b: still on the battlefield, but no longer a legal target.
    let mut board = fireball(6, 3);
    let (guile, creature) = (board.guile, board.creatures[0]);
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("the opponent may respond");
    board.runner.cast(guile).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 3, 3, 0, 0]);
}

/// Ruling: "You can target more than X creatures. However, if the number of legal targets
/// at the time Fireball resolves is greater than X, none of them will be dealt any damage."
#[test]
fn fireball_may_have_more_targets_than_damage() {
    assert_eq!(dealt(&mut fireball(2, 3)), [0, 0, 0, 0, 0]);
    let mut board = fireball(2, 3);
    let (unsummon, creature) = (board.unsummon, board.creatures[0]);
    board.runner.cast(unsummon).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 1, 1, 0, 0]);
}

/// CR 608.2f + CR 608.2h + CR 614.9: Fireball divides the damage once and deals
/// the shares simultaneously. Carom redirects the first point assigned to its original
/// recipient.
#[test]
fn fireball_is_divided_once_when_damage_is_redirected() {
    let mut board = board("Fireball", false, FIREBALL);
    let creatures = board.creatures.clone();
    board
        .runner
        .cast(board.caroms[0])
        .target_objects(&[creatures[0], creatures[2]])
        .resolve();
    let targets = [creatures[0], creatures[1]].map(TargetRef::Object);
    cast(&mut board.runner, board.spell, 6, &targets);
    assert_eq!(dealt(&mut board), [2, 3, 1, 0, 0]);
}

/// The damage a Fireball on the stack will deal is known, so the AI does not spend
/// another removal spell on a creature it kills.
#[test]
fn fireball_on_the_stack_forecasts_each_share() {
    let board = fireball(6, 2);
    let state = board.runner.state();
    let entry = state.stack.last().expect("Fireball is on the stack");
    let reach = stack_entry_node_reach(state, entry);
    let shares: Vec<_> = board.creatures[..3]
        .iter()
        .map(|&id| reach[0].damage_to(&TargetRef::Object(id)))
        .collect();
    assert_eq!(shares, [Some(3), Some(3), None]);
}

/// Rulings: "Count the number of creatures on resolution of the spell"; "If the targeted
/// opponent controls more than X creatures, no damage will be dealt to any of them."
#[test]
fn dwarven_catapult_divides_among_the_targeted_opponents_creatures_as_it_resolves() {
    let mut board = dwarven_catapult(7);
    assert_eq!(mana_spent(&board.runner), 8);
    assert_eq!(dealt(&mut board), [2, 2, 2, 0, 0]);

    let mut board = dwarven_catapult(7);
    let (unsummon, creature) = (board.unsummon, board.creatures[0]);
    board.runner.cast(unsummon).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 3, 3, 0, 0]);

    assert_eq!(dealt(&mut dwarven_catapult(2)), [0, 0, 0, 0, 0]);
}

/// The game after a save, with `edit` applied to what is written, and a load.
fn reload(
    state: &GameState,
    edit: impl FnOnce(&mut serde_json::Value),
) -> Result<GameRunner, String> {
    let mut save = serde_json::to_value(PersistedGameState::capture(state.clone()))
        .expect("the game serializes");
    edit(&mut save["state"]);
    serde_json::from_value::<PersistedGameState>(save)
        .map_err(|error| error.to_string())?
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .map_err(|error| error.to_string())?
        .finalize_immediately()
        .map(GameRunner::from_state)
        .map_err(|error| error.to_string())
}

/// v0.153.0 asked how to divide Fireball's damage and saved the answer with the spell.
#[test]
fn a_fireball_saved_with_a_manual_split_is_divided_evenly() {
    let mut board = fireball(6, 2);
    let manual: Vec<_> = board.creatures[..2]
        .iter()
        .map(|&id| TargetRef::Object(id))
        .zip([1u32, 5])
        .collect();
    board.runner = reload(board.runner.state(), |state| {
        let ability = &mut state["stack"][0]["kind"]["data"]["ability"];
        assert_eq!(ability["distribute"]["type"], "EvenSplitDamage");
        ability["distribution"] = serde_json::to_value(manual).expect("the split serializes");
    })
    .expect("the save restores");
    assert_eq!(dealt(&mut board), [3, 3, 0, 0, 0]);
}

fn assert_refused(state: &GameState, edit: impl FnOnce(&mut serde_json::Value)) {
    let error = reload(state, edit).err().expect("the save is refused");
    assert!(error.contains("RESTORE_INCOMPATIBLE_EVEN_SPLIT"), "{error}");
}

/// A save v0.153.0 made while it asked for that division, or while it dealt the shares it
/// had asked for, can't be continued.
#[test]
fn a_manual_split_being_asked_for_or_dealt_is_refused() {
    let board = fireball(6, 2);
    let targets = [board.creatures[0], board.creatures[1]].map(TargetRef::Object);
    let asked = WaitingFor::DistributeAmong {
        player: P0,
        total: 6,
        targets: targets.to_vec(),
        unit: DistributionUnit::EvenSplitDamage,
        scope: DistributionScope::AnnouncedTargets,
    };
    assert_refused(board.runner.state(), |state| {
        state["waiting_for"] = serde_json::to_value(asked).expect("the prompt serializes");
    });

    // Two redirections of the same damage: its order is asked for as Fireball resolves.
    let mut board = self::board("Fireball", false, FIREBALL);
    let creatures = board.creatures.clone();
    for carom in board.caroms {
        board
            .runner
            .cast(carom)
            .target_objects(&[creatures[0], creatures[2]])
            .resolve();
    }
    cast(&mut board.runner, board.spell, 6, &targets);
    board.runner.advance_until_stack_empty();
    let state = board.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
        "reach guard: {:?}",
        state.waiting_for
    );
    assert!(reload(state, |_| {}).is_ok());
    let manual: Vec<_> = targets.into_iter().zip([1u32, 5]).collect();
    assert_refused(state, |state| {
        let ability = &mut state["resolving_stack_entry"]["kind"]["data"]["ability"];
        assert_eq!(ability["distribute"]["type"], "EvenSplitDamage");
        ability["distribution"] = serde_json::to_value(manual).expect("the split serializes");
    });
}

/// v0.153.0 allowed no more targets than X. A save with that limit loads if X is still to
/// be chosen or the limit left no legal target out, and is refused if it did.
#[test]
fn a_fireball_save_made_while_targets_are_chosen_offers_them_all_or_is_refused() {
    fn cap_at_x(pending_cast: &mut serde_json::Value) {
        let ability = &mut pending_cast["ability"];
        assert_eq!(ability["distribute"]["type"], "EvenSplitDamage");
        assert!(ability["multi_target"]["max"].is_null());
        ability["multi_target"]["max"] = ability["effect"]["amount"].clone();
    }
    fn offer_no_more_than(x: usize) -> impl FnOnce(&mut serde_json::Value) {
        move |state| {
            let prompt = &mut state["waiting_for"]["data"];
            cap_at_x(&mut prompt["pending_cast"]);
            let slots = prompt["target_slots"].as_array_mut().expect("targets");
            slots.truncate(x);
        }
    }
    let finish = |mut runner: GameRunner, creatures: &[ObjectId]| {
        let targets = [
            TargetRef::Object(creatures[0]),
            TargetRef::Object(creatures[1]),
            TargetRef::Player(P1),
        ];
        choose_targets(&mut runner, &targets);
        assert_eq!(mana_spent(&runner), 2 + 1 + 2);
        resolve_all(&mut runner);
        assert_eq!(runner.life(P1), 20, "three targets share 2 damage");
    };

    let Board {
        mut runner,
        spell,
        creatures,
        ..
    } = board("Fireball", false, FIREBALL);
    announce(&mut runner, spell);
    let mut restored = reload(runner.state(), |state| {
        cap_at_x(&mut state["waiting_for"]["data"]["pending_cast"]);
    })
    .expect("X is still to be chosen");
    choose_x(&mut restored, 2);
    finish(restored, &creatures);

    let mut roomy = GameRunner::from_state(runner.state().clone());
    choose_x(&mut roomy, 8);
    choose_x(&mut runner, 2);
    for runner in [&roomy, &runner] {
        let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
            panic!("expected targets, got {:?}", runner.state().waiting_for);
        };
        assert_eq!(target_slots.len(), 8, "five creatures and three players");
    }
    assert!(reload(roomy.state(), offer_no_more_than(8)).is_ok());
    assert_refused(runner.state(), offer_no_more_than(2));
    let restored = reload(runner.state(), |_| {}).expect("a save of this version restores");
    finish(restored, &creatures);
}

/// v0.153.0 aimed Dwarven Catapult at the opponent and one creature. Such a save is
/// refused while the spell waits to resolve, and loads once it has resolved.
#[test]
fn a_dwarven_catapult_aimed_at_one_creature_is_refused_until_it_has_resolved() {
    fn misread(value: &mut serde_json::Value, targets: &serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(object) => {
                let is_catapult = object.contains_key("targets")
                    && object["effect"]["type"] == "DamageAll"
                    && object["distribute"]["type"] == "EvenSplitDamage";
                if is_catapult {
                    object["effect"]["type"] = "DealDamage".into();
                    object["targets"] = targets.clone();
                    object.remove("target_pins");
                    return 1;
                }
                object
                    .values_mut()
                    .map(|value| misread(value, targets))
                    .sum()
            }
            serde_json::Value::Array(values) => {
                values.iter_mut().map(|value| misread(value, targets)).sum()
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => 0,
        }
    }
    let mut board = dwarven_catapult(7);
    let targets = [TargetRef::Player(P1), TargetRef::Object(board.creatures[0])];
    let targets = serde_json::to_value(targets).expect("the targets serialize");
    assert_refused(board.runner.state(), |state| {
        assert_eq!(misread(&mut state["stack"], &targets), 1);
    });

    assert_eq!(dealt(&mut board), [2, 2, 2, 0, 0]);
    let resolved = reload(board.runner.state(), |state| {
        assert!(misread(&mut state["resolved_rules_journal"], &targets) > 0);
    });
    assert!(resolved.is_ok(), "{:?}", resolved.err());
}
