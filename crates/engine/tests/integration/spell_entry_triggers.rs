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
//! - Phage the Untouchable: "When Phage enters, if you didn't cast it from your hand,
//!   you lose the game.\nWhenever Phage deals combat damage to a creature, destroy that
//!   creature. It can't be regenerated.\nWhenever Phage deals combat damage to a player,
//!   that player loses the game." (a trigger-level intervening-if, CR 603.4)
//! - Kathril, Aspect Warper: "When Kathril enters, put a flying counter on any creature
//!   you control if a creature card in your graveyard has flying." (effect-level condition)
//! - Josu Vess, Lich Knight: "Kicker {5}{B} (You may pay an additional {5}{B} as you
//!   cast this spell.)\nMenace\nWhen Josu Vess enters, if he was kicked, create eight 2/2
//!   black Zombie Knight creature tokens with menace."
//! - Kroxa, Titan of Death's Hunger: "When Kroxa enters, sacrifice it unless it
//!   escaped.\nWhenever Kroxa enters or attacks, each opponent discards a card, then each
//!   opponent who didn't discard a nonland card this way loses 3 life.\nEscape—{B}{B}{R}{R},
//!   Exile five other cards from your graveyard. (You may cast this card from your
//!   graveyard for its escape cost.)"
//! - Invasion of Zendikar: "(As a Siege enters, choose an opponent to protect it. You and
//!   others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen
//!   this Siege enters, search your library for up to two basic land cards, put them onto
//!   the battlefield tapped, then shuffle." // Awakened Skyclave: "Vigilance, haste\nAs
//!   long as this creature is on the battlefield, it's a land in addition to its other
//!   types.\n{T}: Add one mana of any color." (cast transformed, CR 712.8c + CR 712.13)
//! - Lightning Bolt: "Lightning Bolt deals 3 damage to any target."

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::own_triggers_on_entry;
use engine::types::ability::{
    AbilityCondition, AbilityDefinition, AdditionalCostPaymentSource, ChosenAttribute, Effect,
    TriggerCondition, TriggerDefinition,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastOfferKind, GameState, ReplacementChoiceKind, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

const ORACLE: &str = "Thassa's Oracle";
const ELESH_NORN: &str = "Elesh Norn, Mother of Machines";
const REFLECTION: &str = "Mystic Reflection";
const BEARS: &str = "Grizzly Bears";
const VISIONARY: &str = "Elvish Visionary";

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
fn wins_the_game(def: &AbilityDefinition) -> bool {
    matches!(*def.effect, Effect::WinTheGame { .. })
        || def.sub_ability.as_deref().is_some_and(wins_the_game)
        || def.else_ability.as_deref().is_some_and(wins_the_game)
}

/// The triggered ability's effect chain wins the game.
fn chain_wins(def: &TriggerDefinition) -> bool {
    def.execute.as_deref().is_some_and(wins_the_game)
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
        triggers.iter().filter(|def| chain_wins(def)).count(),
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
        triggers.iter().any(chain_wins),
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
        triggers.iter().any(chain_wins),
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

/// P0 casts `name` from its hand with `pool`; the spell waits on the stack.
fn own_spell_on_stack(name: &str, pool: &[ManaType], kicked: bool) -> (GameRunner, ObjectId) {
    let db = db();
    let mut scenario = GameScenario::new_n_player(2, 0x5e11);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, name, Zone::Hand, &db);
    scenario.with_mana_pool(P0, mana(pool));
    let mut runner = scenario.build();
    if kicked {
        runner.cast(spell).accept_optional().commit();
    } else {
        runner.cast(spell).commit();
    }
    let state = runner.state();
    assert!(
        state.stack.len() == 1
            && matches!(
                state.stack.last(),
                Some(entry) if entry.id == spell && matches!(entry.kind, StackEntryKind::Spell { .. })
            ),
        "reach: {name} waits alone on the stack as a spell, got {:?}",
        state.stack
    );
    (runner, spell)
}

#[test]
fn e7_an_intervening_if_on_a_cast_fact_is_not_answered_from_the_scratch() {
    // CR 603.4 + CR 400.7d: Phage was cast from its owner's hand, so its enters
    // trigger does not trigger. The scratch entry does not carry that cast fact, so
    // the read reports no definition with a trigger-level condition.
    let (runner, phage) = own_spell_on_stack("Phage the Untouchable", &[ManaType::Black; 7], false);
    let state = runner.state();
    assert_eq!(
        state.objects[&phage].cast_from_zone,
        Some(Zone::Hand),
        "reach: the live Phage spell records that it was cast from the hand"
    );
    let triggers = own_triggers_on_entry(state, phage);
    assert!(
        triggers.is_empty(),
        "Phage cast from hand: its \"you lose the game\" trigger does not trigger, got {triggers:?}"
    );
    assert_read_only(state, phage, Zone::Stack, 1);
}

#[test]
fn e8_an_effect_level_condition_is_returned_unevaluated() {
    // CR 603.4 + CR 608.2h: Kathril's enters ability triggers even with an
    // empty graveyard. Its flying condition is checked when the effect applies.
    let (runner, kathril) = own_spell_on_stack(
        "Kathril, Aspect Warper",
        &[
            ManaType::White,
            ManaType::Black,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
        ],
        false,
    );
    let state = runner.state();
    assert!(
        state.players[0].graveyard.is_empty(),
        "reach: the flying condition is false"
    );
    let printed_execute = state.objects[&kathril]
        .trigger_definitions
        .iter_unchecked()
        .next()
        .and_then(|entry| entry.definition.execute.as_deref())
        .expect("Kathril has an enters effect");
    assert!(matches!(
        printed_execute.condition,
        Some(AbilityCondition::QuantityCheck { .. })
    ));

    let triggers = own_triggers_on_entry(state, kathril);
    assert_eq!(triggers.len(), 1, "one enters trigger, got {triggers:?}");
    assert!(triggers[0].condition.is_none());
    let execute = triggers[0]
        .execute
        .as_deref()
        .expect("flying counter effect");
    assert!(matches!(
        *execute.effect,
        Effect::PutCounter {
            counter_type: CounterType::Keyword(KeywordKind::Flying),
            ..
        }
    ));
    assert_eq!(execute.condition, printed_execute.condition);
    assert_read_only(state, kathril, Zone::Stack, 1);
}

#[test]
fn e8_sibling_a_paid_kicker_intervening_if_is_excluded_from_the_forecast() {
    // CR 603.4 + CR 702.33d: Josu's condition belongs to the trigger. The
    // live spell was kicked, but the forecast excludes intervening-if clauses.
    let (runner, josu) = own_spell_on_stack("Josu Vess, Lich Knight", &[ManaType::Black; 10], true);
    let state = runner.state();
    // A creature spell carries no spell ability, so its kicker is read from the
    // finalized paid facts (resolution itself reads the spell object's kickers_paid).
    assert_eq!(
        state
            .stack_paid_facts
            .get(&josu)
            .map(|facts| facts.kickers_paid),
        Some(1),
        "reach: the Josu spell was kicked"
    );
    assert!(
        state.players[0].mana_pool.is_empty(),
        "reach: P0 paid all ten mana"
    );
    let trigger = &state.objects[&josu]
        .trigger_definitions
        .iter_unchecked()
        .next()
        .expect("Josu has an enters trigger")
        .definition;
    assert!(
        matches!(
            trigger.condition,
            Some(TriggerCondition::AdditionalCostPaid {
                source: AdditionalCostPaymentSource::Kicker,
                ..
            })
        ) && trigger.execute.as_deref().is_some_and(|execute| {
            matches!(*execute.effect, Effect::Token { .. }) && execute.condition.is_none()
        }),
        "the printed kicker gates the trigger, got {trigger:?}"
    );
    assert!(own_triggers_on_entry(state, josu).is_empty());
    assert_read_only(state, josu, Zone::Stack, 1);
}

#[test]
fn e9_the_intervening_if_exclusion_is_per_definition() {
    // Kroxa's second ability triggers whether or not it escaped and is returned. Its
    // sacrifice trigger carries a trigger-level condition, so by the documented rule it
    // is not reported (a labeled false negative: cast from hand, it does trigger).
    let (runner, kroxa) = own_spell_on_stack(
        "Kroxa, Titan of Death's Hunger",
        &[ManaType::Black, ManaType::Red],
        false,
    );
    let state = runner.state();
    let live: Vec<_> = state.objects[&kroxa]
        .trigger_definitions
        .iter_unchecked()
        .map(|entry| &entry.definition)
        .collect();
    assert!(
        live.iter().any(|def| def.condition.is_some())
            && live.iter().any(|def| def.condition.is_none()),
        "reach: Kroxa carries one conditioned and one unconditioned trigger, got {live:?}"
    );
    let triggers = own_triggers_on_entry(state, kroxa);
    assert!(
        triggers.len() == 1
            && triggers[0].mode == TriggerMode::EntersOrAttacks
            && triggers[0].condition.is_none(),
        "only the enters-or-attacks trigger is returned, got {triggers:?}"
    );
    assert_read_only(state, kroxa, Zone::Stack, 1);
}

#[test]
fn e10_a_spell_cast_transformed_is_read_back_face_up() {
    // CR 310.12b + CR 120.3h: Lightning Bolt removes the Siege's last defense counter,
    // and P0 casts it transformed. CR 712.8c + CR 712.13: it enters as Awakened
    // Skyclave, which has no triggered ability, so the front face's enters trigger
    // does not trigger.
    let db = db();
    let mut scenario = GameScenario::new_n_player(2, 0x5e11);
    scenario.at_phase(Phase::PreCombatMain);
    let siege = scenario.add_real_card(P0, "Invasion of Zendikar", Zone::Battlefield, &db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, &db);
    // Setup only: placing the Siege abandoned its as-enters choice; restore P0's window.
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Red]));
    let mut runner = scenario.build();
    {
        // Setup only: its as-enters choice named P1; it has its printed defense.
        let obj = runner.state_mut().objects.get_mut(&siege).unwrap();
        obj.chosen_attributes.push(ChosenAttribute::Player(P1));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Defense, 3);
    }
    {
        let state = runner.state();
        assert_eq!(state.objects[&siege].protector(), Some(P1));
        assert_eq!(
            state.objects[&siege].counters(Reader::Outside)[&CounterType::Defense],
            3
        );
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
    runner.cast(bolt).target_object(siege).commit();
    let mut reached = false;
    for _ in 0..32 {
        let state = runner.state();
        let siege_spell_on_top = matches!(
            state.stack.last(),
            Some(entry) if entry.id == siege && matches!(entry.kind, StackEntryKind::Spell { .. })
        );
        if siege_spell_on_top && state.waiting_for == (WaitingFor::Priority { player: P0 }) {
            reached = true;
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } if !state.stack.is_empty() => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::FreeCastWindow { .. },
            } => GameAction::FreeCastWindowChoice {
                selection: Some(siege),
            },
            other => panic!("unexpected prompt on the way to the victory cast: {other:?}"),
        };
        runner.act(action).expect("the driver's answer is legal");
    }
    assert!(
        reached,
        "reach: the Siege's victory cast put it on the stack"
    );
    let state = runner.state();
    assert!(
        state.stack.len() == 1
            && matches!(
                state.stack.last(),
                Some(entry) if entry.id == siege
                    && entry.controller == P0
                    && matches!(entry.kind, StackEntryKind::Spell { .. })
            ),
        "reach: only P0's Siege spell is on the stack, got {:?}",
        state.stack
    );
    assert!(
        state.stack_paid_facts[&siege].cast_transformed,
        "reach: the Siege was cast transformed"
    );
    let live = &state.objects[&siege];
    assert!(
        live.name == "Invasion of Zendikar" && live.back_face.is_some() && !live.transformed,
        "reach: the Siege spell is front face up on the stack, got {} (transformed {})",
        live.name,
        live.transformed
    );
    assert!(
        live.trigger_definitions.iter_unchecked().any(|entry| {
            let def = &entry.definition;
            def.mode == TriggerMode::ChangesZone
                && def.destination == Some(Zone::Battlefield)
                && def.condition.is_none()
                && def
                    .execute
                    .as_deref()
                    .is_some_and(|execute| matches!(*execute.effect, Effect::SearchLibrary { .. }))
        }),
        "reach: the stack object still carries the front face's enters trigger"
    );
    assert_eq!(
        state.objects[&bolt].zone,
        Zone::Graveyard,
        "reach: Lightning Bolt resolved"
    );
    let paid_before = state.stack_paid_facts[&siege].clone();
    let triggers = own_triggers_on_entry(state, siege);
    assert!(
        !triggers.iter().any(|def| def
            .execute
            .as_deref()
            .is_some_and(|execute| matches!(*execute.effect, Effect::SearchLibrary { .. }))),
        "the front face's enters trigger does not trigger, got {triggers:?}"
    );
    assert!(
        triggers.is_empty(),
        "Awakened Skyclave has no triggered ability, got {triggers:?}"
    );
    assert_read_only(state, siege, Zone::Stack, 1);
    assert!(
        matches!(state.stack.last(), Some(entry) if entry.id == siege)
            && state.stack_paid_facts[&siege] == paid_before,
        "the read leaves the Siege spell and its paid facts as they were"
    );
}

fn pass_to_resolve(runner: &mut GameRunner) {
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("each player passes priority");
    }
}

/// P1 resolves a printed Mystic Reflection for each donor before P0 casts Oracle.
fn reflected_oracle_on_stack(
    donors: &[&str],
    earlier_entrant: Option<&str>,
) -> (GameRunner, ObjectId) {
    let db = db();
    let mut scenario = GameScenario::new_n_player(2, 0x5e11);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"]);
    let oracle = scenario.add_real_card(P0, ORACLE, Zone::Hand, &db);
    let earlier = earlier_entrant.map(|name| scenario.add_real_card(P0, name, Zone::Hand, &db));
    let reflections: Vec<_> = donors
        .iter()
        .map(|donor| {
            (
                scenario.add_real_card(P1, REFLECTION, Zone::Hand, &db),
                scenario.add_real_card(P1, donor, Zone::Battlefield, &db),
            )
        })
        .collect();
    let mut p0_mana = mana(&[ManaType::Blue; 2]);
    if earlier.is_some() {
        p0_mana.extend(mana(&[ManaType::Green; 2]));
    }
    scenario.with_mana_pool(P0, p0_mana);
    scenario.with_mana_pool(P1, mana(&vec![ManaType::Blue; 2 * reflections.len()]));
    let mut runner = scenario.build();
    for (reflection, donor) in reflections {
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority to P1");
        runner.cast(reflection).target_object(donor).commit();
        pass_to_resolve(&mut runner);
        let state = runner.state();
        assert_eq!(state.objects[&reflection].zone, Zone::Graveyard);
        assert!(state.stack.is_empty());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
    assert_eq!(
        runner.state().pending_damage_replacements.len(),
        donors.len(),
        "each resolved Reflection left its one-shot replacement"
    );
    if let Some(earlier) = earlier {
        runner.cast(earlier).commit();
        pass_to_resolve(&mut runner);
        let state = runner.state();
        assert_eq!(state.objects[&earlier].zone, Zone::Battlefield);
        assert_eq!(state.objects[&earlier].name, BEARS);
        assert!(state.stack.is_empty());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
    runner.cast(oracle).commit();
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, oracle);
    assert!(
        state.objects[&oracle]
            .trigger_definitions
            .iter_unchecked()
            .any(|entry| chain_wins(&entry.definition)),
        "reach: the spell still carries the Oracle's printed win trigger"
    );
    (runner, oracle)
}

fn assert_entrant_trigger(state: &GameState, entrant: ObjectId) {
    assert_eq!(state.stack.len(), 1);
    let trigger = &state.stack[0];
    assert_eq!((trigger.source_id, trigger.controller), (entrant, P0));
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
}

#[test]
fn a_reflected_oracle_does_not_project_its_printed_win_trigger() {
    // CR 614.12 + CR 707.5: Mystic Reflection makes Oracle enter as Bears.
    for donors in [&[][..], &[BEARS][..]] {
        let (mut runner, oracle) = reflected_oracle_on_stack(donors, None);
        let had_reflection = !donors.is_empty();
        let before = runner.state();
        let replacements = before.pending_damage_replacements.clone();
        let waiting = before.waiting_for.clone();
        assert!(replacements.iter().all(|shield| !shield.is_consumed));
        for _ in 0..2 {
            let state = runner.state();
            let triggers = own_triggers_on_entry(state, oracle);
            assert_eq!(triggers.len(), usize::from(!had_reflection));
            assert!(triggers.iter().all(chain_wins));
            assert_eq!(state.pending_damage_replacements, replacements);
            assert_eq!(state.waiting_for, waiting);
            assert_read_only(state, oracle, Zone::Stack, 1);
        }

        pass_to_resolve(&mut runner);
        let state = runner.state();
        assert_eq!(state.objects[&oracle].zone, Zone::Battlefield);
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        if had_reflection {
            assert_eq!(state.objects[&oracle].name, BEARS);
            assert!(state.stack.is_empty(), "Bears have no enters trigger");
        } else {
            assert_eq!(state.objects[&oracle].name, ORACLE);
            assert_entrant_trigger(state, oracle);
        }
    }
}

#[test]
fn a_reflected_oracle_projects_the_copied_trigger_from_its_own_entry() {
    // CR 707.5 + CR 603.3a: the Visionary ability triggers from the entering copy.
    let (mut runner, oracle) = reflected_oracle_on_stack(&[VISIONARY], None);
    let state = runner.state();
    let draw = *state
        .library_of(P0)
        .iter()
        .next()
        .expect("one draw remains");
    let projected = own_triggers_on_entry(state, oracle);
    assert!(matches!(
        projected.as_slice(),
        [def] if def.condition.is_none()
            && def.execute.as_deref().is_some_and(|ability| matches!(*ability.effect, Effect::Draw { .. }))
    ));
    assert!(!projected.iter().any(chain_wins));

    pass_to_resolve(&mut runner);
    let state = runner.state();
    assert_eq!(state.objects[&oracle].zone, Zone::Battlefield);
    assert_eq!(state.objects[&oracle].name, VISIONARY);
    assert_entrant_trigger(state, oracle);
    pass_to_resolve(&mut runner);
    let state = runner.state();
    assert!(state.players[0].hand.contains(&draw));
    assert!(state.library_of(P0).is_empty());
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

#[test]
fn replacement_order_with_two_reflections_leaves_no_guaranteed_trigger() {
    // CR 616.1c + CR 616.1f: the controller orders the two copy replacements.
    for (first, expected_name, expected_draws) in [(0, VISIONARY, 1), (1, BEARS, 0)] {
        let (mut runner, oracle) = reflected_oracle_on_stack(&[BEARS, VISIONARY], None);
        assert!(own_triggers_on_entry(runner.state(), oracle).is_empty());
        pass_to_resolve(&mut runner);
        let state = runner.state();
        assert_eq!(state.objects[&oracle].zone, Zone::Stack);
        assert!(matches!(
            &state.waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0, kind: ReplacementChoiceKind::Order, candidates, ..
            } if candidates.len() == 2
        ));
        let candidates = &state
            .pending_replacement
            .as_ref()
            .expect("ordering prompt parks both candidates")
            .candidates;
        assert_eq!(candidates.len(), 2);
        for index in [0, 1] {
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source == ObjectId(0) && candidate.index == index));
        }
        let index = candidates
            .iter()
            .position(|candidate| candidate.index == first)
            .expect("the selected floating replacement is offered");
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("P0 orders the two Reflections");
        let state = runner.state();
        assert_eq!(state.objects[&oracle].name, expected_name);
        assert_eq!(state.objects[&oracle].zone, Zone::Battlefield);
        if expected_draws == 1 {
            assert_entrant_trigger(state, oracle);
            pass_to_resolve(&mut runner);
        }
        let state = runner.state();
        assert_eq!(state.players[0].hand.len(), expected_draws);
        assert!(state.stack.is_empty());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
}

#[test]
fn a_spent_reflection_allows_the_next_oracle_to_project_its_win() {
    // CR 614.3 + CR 614.5: the already-entered Llanowar Elves used the one-shot copy.
    let (mut runner, oracle) = reflected_oracle_on_stack(&[BEARS], Some("Llanowar Elves"));
    let projected = own_triggers_on_entry(runner.state(), oracle);
    assert_eq!(projected.len(), 1);
    assert!(chain_wins(&projected[0]));
    pass_to_resolve(&mut runner);
    let state = runner.state();
    assert_eq!(state.objects[&oracle].name, ORACLE);
    assert_eq!(state.objects[&oracle].zone, Zone::Battlefield);
    assert_entrant_trigger(state, oracle);
}
