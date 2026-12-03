//! `engine::game::triggers::own_triggers_on_entry`: the triggered abilities of a
//! permanent spell on the stack that would trigger if it resolved and entered the
//! battlefield now, under its spell's controller.
//!
//! Every board is reached through real casts. The cards are built from the
//! integration fixture's Oracle texts:
//!
//! - Thassa's Oracle: "When this creature enters, look at the top X cards of your
//!   library, where X is your devotion to blue. Put up to one of them on top of your
//!   library and the rest on the bottom of your library in a random order. If X is
//!   greater than or equal to the number of cards in your library, you win the game."
//! - Dress Down: "Creatures lose all abilities." / Humility: "All creatures lose all
//!   abilities and have base power and toughness 1/1." (CR 611.3c + CR 613.1f)
//! - Torpor Orb: "Creatures entering don't cause abilities to trigger." (CR 603.6a)
//! - Elesh Norn, Mother of Machines: "Permanents entering don't cause abilities of
//!   permanents your opponents control to trigger."
//! - Praetor's Grasp: "Search target opponent's library for a card and exile it face
//!   down. Then that player shuffles. You may play that card for as long as it remains
//!   exiled." (an owner who is not the spell's controller, CR 608.3a + CR 110.2b)

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::own_triggers_on_entry;
use engine::types::ability::{Effect, ResolvedAbility};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, StackEntryKind};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const ORACLE: &str = "Thassa's Oracle";
const ELESH_NORN: &str = "Elesh Norn, Mother of Machines";

fn db() -> CardDatabase {
    CardDatabase::from_integration_fixture().expect("integration fixture should load")
}

fn mana(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

/// The ability or any ability in its sub-chain wins the game.
fn wins_the_game(ability: &ResolvedAbility) -> bool {
    matches!(ability.effect, Effect::WinTheGame { .. })
        || ability.sub_ability.as_deref().is_some_and(wins_the_game)
        || ability.else_ability.as_deref().is_some_and(wins_the_game)
}

/// P0 has cast its own Thassa's Oracle, which waits on the stack. `resident` is
/// put onto the battlefield first, under the given controller.
fn oracle_on_stack(resident: Option<(PlayerId, &str)>) -> (GameRunner, ObjectId) {
    let db = db();
    let mut scenario = GameScenario::new_n_player(2, 0x5e11);
    scenario.at_phase(Phase::PreCombatMain);
    let oracle = scenario.add_real_card(P0, ORACLE, Zone::Hand, &db);
    if let Some((controller, name)) = resident {
        scenario.add_real_card(controller, name, Zone::Battlefield, &db);
    }
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue, ManaType::Blue]));
    let mut runner = scenario.build();
    runner.cast(oracle).commit();
    let state = runner.state();
    assert_eq!(
        state.stack.len(),
        1,
        "reach: Thassa's Oracle waits on the stack"
    );
    assert_eq!(state.objects[&oracle].zone, Zone::Stack);
    (runner, oracle)
}

/// The read leaves the live game as it was: the entrant is where it was and the
/// stack is unchanged.
fn assert_read_only(state: &GameState, entrant: ObjectId, zone: Zone, stack_len: usize) {
    assert_eq!(
        (state.objects[&entrant].zone, state.stack.len()),
        (zone, stack_len),
        "the read must not move the live entrant or change the live stack"
    );
}

#[test]
fn e1_the_oracle_enters_and_triggers_its_own_win() {
    let (runner, oracle) = oracle_on_stack(None);
    let state = runner.state();
    let triggers = own_triggers_on_entry(state, oracle);
    assert_eq!(
        triggers.iter().filter(|ability| wins_the_game(ability)).count(),
        1,
        "CR 603.6a: with no suppressor, the Oracle's own enters trigger fires once, got {triggers:?}"
    );
    assert_read_only(state, oracle, Zone::Stack, 1);
}

#[test]
fn e1_sibling_fblthp_has_no_enters_trigger() {
    // Fblthp's library-count win rides a combat-damage trigger, not an enters one.
    let db = db();
    let mut scenario = GameScenario::new_n_player(2, 0x5e11);
    scenario.at_phase(Phase::PreCombatMain);
    let fblthp = scenario.add_real_card(P0, "Fblthp, Impossibly Lost", Zone::Hand, &db);
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue, ManaType::Blue]));
    let mut runner = scenario.build();
    runner.cast(fblthp).commit();
    let state = runner.state();
    assert!(
        matches!(
            state.stack.last(),
            Some(entry) if entry.id == fblthp && matches!(entry.kind, StackEntryKind::Spell { .. })
        ),
        "reach: Fblthp waits on the stack as a spell"
    );
    assert!(
        own_triggers_on_entry(state, fblthp).is_empty(),
        "Fblthp has no enters trigger, so entering triggers nothing of its own"
    );
    assert_read_only(state, fblthp, Zone::Stack, 1);
}

#[test]
fn e2_an_ability_remover_strips_the_trigger_as_the_oracle_enters() {
    // CR 611.3c: the continuous effect applies as the Oracle enters, before the
    // engine determines whether it triggers.
    for remover in ["Dress Down", "Humility"] {
        let (runner, oracle) = oracle_on_stack(Some((P1, remover)));
        let state = runner.state();
        assert!(
            state
                .battlefield
                .iter()
                .any(|id| state.objects[id].name == remover),
            "reach: {remover} is on the battlefield"
        );
        let triggers = own_triggers_on_entry(state, oracle);
        assert!(
            triggers.is_empty(),
            "{remover}: the Oracle enters without its abilities, got {triggers:?}"
        );
        assert_read_only(state, oracle, Zone::Stack, 1);
    }
}

#[test]
fn e3_an_enters_suppressor_stops_the_trigger() {
    // Torpor Orb stops every creature's enters triggers; an opponent's Elesh Norn
    // stops the triggers of its controller's opponents' permanents.
    for suppressor in ["Torpor Orb", ELESH_NORN] {
        let (runner, oracle) = oracle_on_stack(Some((P1, suppressor)));
        let state = runner.state();
        let triggers = own_triggers_on_entry(state, oracle);
        assert!(
            triggers.is_empty(),
            "{suppressor} (P1): the Oracle's enters trigger must not trigger, got {triggers:?}"
        );
        assert_read_only(state, oracle, Zone::Stack, 1);
    }
}

#[test]
fn e4_its_controllers_own_elesh_norn_does_not_stop_the_trigger() {
    // Elesh Norn's abilities look only at who controls the permanent that has the
    // trigger: the Oracle is P0's, and so is Norn. Norn's other ability may make
    // it trigger an additional time, so at least one instance is asserted.
    let (runner, oracle) = oracle_on_stack(Some((P0, ELESH_NORN)));
    let state = runner.state();
    let triggers = own_triggers_on_entry(state, oracle);
    assert!(
        triggers.iter().any(wins_the_game),
        "the AI's own Elesh Norn does not stop its Oracle's trigger, got {triggers:?}"
    );
    assert_read_only(state, oracle, Zone::Stack, 1);
}

/// P0 exiles the P1-owned Thassa's Oracle with Praetor's Grasp, then casts it from
/// exile. `norn_controller` controls Elesh Norn, Mother of Machines throughout.
fn stolen_oracle_on_stack(norn_controller: PlayerId) -> (GameRunner, ObjectId) {
    let db = db();
    let mut scenario = GameScenario::new_n_player(2, 0x6a5b);
    scenario.at_phase(Phase::PreCombatMain);
    let oracle = scenario.add_real_card(P1, ORACLE, Zone::Library, &db);
    let grasp = scenario.add_real_card(P0, "Praetor's Grasp", Zone::Hand, &db);
    scenario.add_real_card(norn_controller, ELESH_NORN, Zone::Battlefield, &db);
    // Exactly Grasp's {1}{B}{B}, so no blue is spent on its generic.
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Black, ManaType::Black, ManaType::Black]),
    );
    let mut runner = scenario.build();
    assert_eq!(
        runner
            .state()
            .library_of(P1)
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![oracle],
        "reach: P1's library holds only Thassa's Oracle"
    );

    runner
        .cast(grasp)
        .target_player(P1)
        .search_first_legal()
        .accept_optional()
        .resolve();
    {
        let exiled = &runner.state().objects[&oracle];
        assert!(
            exiled.zone == Zone::Exile
                && exiled.owner == P1
                && !exiled.casting_permissions.is_empty(),
            "reach: Praetor's Grasp exiled P1's Oracle with a permission to play it, got zone \
             {:?}, owner {:?}, permissions {:?}",
            exiled.zone,
            exiled.owner,
            exiled.casting_permissions
        );
    }
    {
        let state = runner.state_mut();
        for unit in mana(&[ManaType::Blue, ManaType::Blue]) {
            let _ = state.add_mana_to_pool(P0, unit);
        }
    }
    runner.cast(oracle).commit();
    let state = runner.state();
    assert_eq!(
        state.stack.len(),
        1,
        "reach: only the Oracle is on the stack"
    );
    assert!(
        matches!(
            state.stack.last(),
            Some(entry) if entry.id == oracle
                && entry.controller == P0
                && matches!(entry.kind, StackEntryKind::Spell { .. })
        ) && state.objects[&oracle].owner == P1,
        "reach: P0 controls the P1-owned Oracle spell, got {:?}",
        state.stack
    );
    (runner, oracle)
}

#[test]
fn e5_the_entrant_enters_under_its_spells_controller_not_its_owner() {
    // CR 608.3a + CR 110.2b: the Oracle enters under P0, P1's opponent, so P1's
    // Elesh Norn stops its enters trigger.
    let (runner, oracle) = stolen_oracle_on_stack(P1);
    let state = runner.state();
    let triggers = own_triggers_on_entry(state, oracle);
    assert!(
        triggers.is_empty(),
        "P1's Elesh Norn stops the trigger of the Oracle P0 controls, got {triggers:?}"
    );
    assert_read_only(state, oracle, Zone::Stack, 1);
}

#[test]
fn e5b_its_controllers_norn_does_not_stop_a_borrowed_entrant() {
    // The Oracle enters under P0 although P1 owns it, so P0's own Elesh Norn does
    // not stop its trigger.
    let (runner, oracle) = stolen_oracle_on_stack(P0);
    let state = runner.state();
    let triggers = own_triggers_on_entry(state, oracle);
    assert!(
        triggers.iter().any(wins_the_game),
        "P0's Elesh Norn does not stop the trigger of the Oracle P0 controls, got {triggers:?}"
    );
    assert_read_only(state, oracle, Zone::Stack, 1);
}

#[test]
fn e6_an_entrant_that_is_no_spell_on_the_stack_reads_empty() {
    let (mut runner, oracle) = oracle_on_stack(None);
    assert!(
        !own_triggers_on_entry(runner.state(), oracle).is_empty(),
        "reach: the same Oracle reads its trigger while it is a spell"
    );
    // Both players pass: the Oracle resolves and its trigger goes on the stack.
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let state = runner.state();
    assert!(
        state.objects[&oracle].zone == Zone::Battlefield
            && matches!(
                state.stack.last().map(|entry| &entry.kind),
                Some(StackEntryKind::TriggeredAbility { .. })
            ),
        "reach: the Oracle is on the battlefield and its trigger waits, got {:?}",
        state.stack
    );
    let stack_len = state.stack.len();
    assert!(
        own_triggers_on_entry(state, oracle).is_empty(),
        "an Oracle that is no longer a spell on the stack does not enter"
    );
    assert_read_only(state, oracle, Zone::Battlefield, stack_len);
}
