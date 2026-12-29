//! CR 606.3: "A player may activate a loyalty ability of a permanent they
//! control..." The permanent need not be a planeswalker. Grand Master of Flowers
//! and Kaito, Bane of Nightmares stop being planeswalkers by their own text, and
//! Robaran Mercenaries copies their abilities. The Chain Veil's two abilities
//! name planeswalkers, so neither counts such a permanent as one.

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const GRAND_MASTER: &str = "As long as Grand Master of Flowers has seven or more loyalty \
counters on him, he's a 7/7 Dragon God creature with flying and indestructible.\n[+1]: Target \
creature without first strike, double strike, or vigilance can't attack or block until your \
next turn.\n[+1]: Search your library and/or graveyard for a card named Monk of the Open Hand, \
reveal it, and put it into your hand. If you search your library this way, shuffle.";

const KAITO: &str = "Ninjutsu {1}{U}{B} ({1}{U}{B}, Return an unblocked attacker you control to \
hand: Put this card onto the battlefield from your hand tapped and attacking.)\nDuring your turn, \
as long as Kaito has one or more loyalty counters on him, he's a 3/4 Ninja creature and has \
hexproof.\n[+1]: You get an emblem with \"Ninjas you control get +1/+1.\"\n[0]: Surveil 2. Then \
draw a card for each opponent who lost life this turn.\n[\u{2212}2]: Tap target creature. Put \
two stun counters on it.";

const OB_NIXILIS: &str = "[+1]: You draw a card and you lose 1 life.\n[\u{2212}3]: Destroy \
target creature.\n[\u{2212}8]: Target opponent gets an emblem with \"Whenever a player draws a \
card, you lose 2 life.\"";

const CHAIN_VEIL: &str = "At the beginning of your end step, if you didn't activate a loyalty \
ability of a planeswalker this turn, you lose 2 life.\n{4}, {T}: For each planeswalker you \
control, you may activate one of its loyalty abilities once this turn as though none of its \
loyalty abilities have been activated this turn.";

const IMMORTAL_SUN: &str = "Players can't activate planeswalkers' loyalty abilities.\nAt the \
beginning of your draw step, draw an additional card.\nSpells you cast cost {1} less to \
cast.\nCreatures you control get +1/+1.";

const OATH_OF_TEFERI: &str = "When Oath of Teferi enters, exile another target permanent you \
control. Return it to the battlefield under its owner's control at the beginning of the next end \
step.\nYou may activate the loyalty abilities of planeswalkers you control twice each turn rather \
than only once.";

const MERCENARIES: &str =
    "Vigilance\nThis creature has all activated abilities of all legendary creatures you control.";

const KIORA: &str = "Whenever you attack, if you've activated a loyalty ability this turn, untap \
target attacking creature. It can't be blocked this turn.\nPlaneswalkers you control have \
\"[\u{2212}8]: Create an 8/8 blue Leviathan creature token with hexproof.\"";

/// Three players in P0's precombat main phase.
fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for i in 0..4 {
        scenario.add_card_to_library_top(P0, &format!("Forest {i}"));
    }
    scenario
}

fn grand_master(scenario: &mut GameScenario, loyalty: u32) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(
            P0,
            "Grand Master of Flowers",
            "Bahamut",
            loyalty,
            GRAND_MASTER,
        )
        .as_legendary()
        .id()
}

fn kaito(scenario: &mut GameScenario, loyalty: u32) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "Kaito, Bane of Nightmares", "Kaito", loyalty, KAITO)
        .as_legendary()
        .id()
}

fn ob_nixilis(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(player, "Ob Nixilis Reignited", "Nixilis", 5, OB_NIXILIS)
        .id()
}

fn chain_veil(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "The Chain Veil", CHAIN_VEIL)
        .id()
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    layers::evaluate_layers(runner.state_mut());
    runner
}

fn add_colorless(runner: &mut GameRunner, count: usize) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .expect("P0 exists")
        .mana_pool;
    for _ in 0..count {
        pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            Vec::new(),
        ));
    }
}

/// Pay `{4}` and resolve The Chain Veil's last ability.
fn resolve_chain_veil(runner: &mut GameRunner, veil: ObjectId) {
    add_colorless(runner, 4);
    activate(runner, veil, 0, None);
    assert_eq!(
        runner.state().extra_loyalty_activations_this_turn.get(&P0),
        Some(&1),
        "The Chain Veil's grant resolved"
    );
}

/// The index of `id`'s first loyalty ability with cost `amount`.
fn loyalty_index(runner: &GameRunner, id: ObjectId, amount: i32) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(|ability| {
            matches!(ability.cost, Some(AbilityCost::Loyalty { amount: a }) if a == amount)
        })
        .expect("the permanent has that loyalty ability")
}

fn action(source_id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn offered(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|candidate| {
        matches!(candidate, GameAction::ActivateAbility { source_id, ability_index, .. }
            if *source_id == source && *ability_index == index)
    })
}

/// The prompts an activation stopped at before it reached the stack.
#[derive(Debug, Default, PartialEq)]
struct Prompts {
    mana: bool,
    replacement_order: bool,
}

/// Activate, answer the payment prompts, choose `target` if asked, and resolve.
fn activate_with(
    runner: &mut GameRunner,
    source: ObjectId,
    index: usize,
    target: Option<ObjectId>,
    payment_mode: CastPaymentMode,
) -> Prompts {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode,
        })
        .expect("the ability is activated");
    let mut prompts = Prompts::default();
    loop {
        let answer = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Object(target.expect("a target was asked for"))],
            },
            WaitingFor::ManaPayment { .. } => {
                prompts.mana = true;
                GameAction::PassPriority
            }
            WaitingFor::ReplacementChoice { .. } => {
                prompts.replacement_order = true;
                GameAction::ChooseReplacement { index: 0 }
            }
            _ => break,
        };
        runner.act(answer).expect("the prompt is answered");
    }
    runner.advance_until_stack_empty();
    if let WaitingFor::SurveilChoice { cards, .. } = &runner.state().waiting_for {
        let cards = cards.clone();
        runner
            .act(GameAction::SelectCards { cards })
            .expect("the surveilled cards stay on top");
        runner.advance_until_stack_empty();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the ability resolved: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    prompts
}

fn activate(runner: &mut GameRunner, source: ObjectId, index: usize, target: Option<ObjectId>) {
    activate_with(runner, source, index, target, CastPaymentMode::Auto);
}

fn refused(runner: &mut GameRunner, source: ObjectId, index: usize) -> bool {
    !offered(runner, source, index) && runner.act(action(source, index)).is_err()
}

fn loyalty_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Loyalty)
        .copied()
        .unwrap_or(0)
}

fn assert_creature_not_planeswalker(runner: &GameRunner, id: ObjectId) {
    let types = &runner.state().objects[&id].card_types.core_types;
    assert!(
        types.contains(&CoreType::Creature) && !types.contains(&CoreType::Planeswalker),
        "expected a creature that isn't a planeswalker, got {types:?}"
    );
}

/// P0 activated one loyalty ability this turn, of `source`: the permanent, the
/// player and the journal each counted it once.
fn assert_recorded_once(runner: &GameRunner, source: ObjectId) {
    let state = runner.state();
    assert_eq!(state.objects[&source].loyalty_activations_this_turn, 1);
    assert_eq!(
        state.loyalty_abilities_activated_this_turn.get(&P0),
        Some(&1)
    );
    let rows = state
        .abilities_activated_this_turn_by_player
        .get(&P0)
        .into_iter()
        .flatten()
        .filter(|record| record.is_loyalty_ability)
        .count();
    assert_eq!(rows, 1, "the activation has a journal row");
}

fn life_change_through_end_step(runner: &mut GameRunner) -> [i32; 3] {
    let players = [P0, P1, PlayerId(2)];
    let before = players.map(|p| runner.life(p));
    runner.advance_to_end_step();
    // A creature that could attack stops the walk at the declaration.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner
            .declare_attackers(&[])
            .expect("P0 attacks with nothing");
        runner.advance_to_end_step();
    }
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().active_player, P0);
    assert!(runner.state().stack.is_empty());
    let after = players.map(|p| runner.life(p));
    [0, 1, 2].map(|i| after[i] - before[i])
}

/// CR 606.3 + CR 606.6. Kaito's ruling: "While he's a creature, damage dealt to
/// him won't cause loyalty counters to be removed. You can still activate Kaito's
/// loyalty abilities."
#[test]
fn kaito_as_a_creature_activates_one_loyalty_ability() {
    let mut scenario = scenario();
    let kaito = kaito(&mut scenario, 1);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = build(scenario);
    assert_creature_not_planeswalker(&runner, kaito);
    let plus = loyalty_index(&runner, kaito, 1);
    let minus = loyalty_index(&runner, kaito, -2);

    assert!(
        refused(&mut runner, kaito, minus),
        "CR 606.6: one counter can't pay [-2]"
    );
    assert!(offered(&runner, kaito, plus));
    activate(&mut runner, kaito, plus, Some(bears));
    assert_eq!(loyalty_counters(&runner, kaito), 2);
    assert_eq!(runner.state().command_zone.len(), 1, "the emblem exists");
    assert_recorded_once(&runner, kaito);
    assert!(refused(&mut runner, kaito, plus), "once each turn");
    assert!(
        refused(&mut runner, kaito, minus),
        "once each turn, any ability"
    );
}

/// The Chain Veil: "For each planeswalker you control". A Kaito that is a
/// creature gets no extra activation; a planeswalker does.
#[test]
fn chain_veil_gives_a_creature_kaito_no_second_activation() {
    let mut scenario = scenario();
    let veil = chain_veil(&mut scenario);
    let kaito = kaito(&mut scenario, 4);
    let walker = ob_nixilis(&mut scenario, P0);
    let mut runner = build(scenario);
    assert_creature_not_planeswalker(&runner, kaito);
    resolve_chain_veil(&mut runner, veil);

    let plus = loyalty_index(&runner, kaito, 1);
    activate(&mut runner, kaito, plus, None);
    assert!(refused(&mut runner, kaito, plus));

    let walker_plus = loyalty_index(&runner, walker, 1);
    activate(&mut runner, walker, walker_plus, None);
    activate(&mut runner, walker, walker_plus, None);
    assert_eq!(loyalty_counters(&runner, walker), 7);
}

/// Grand Master's ruling: "While Grand Master of Flowers is a creature, he is not
/// a planeswalker... you may still activate his loyalty abilities as normal."
/// Activated at 6 he was a planeswalker, so The Chain Veil's end step is quiet;
/// at 7 the extra activation is gone.
#[test]
fn grand_master_that_becomes_a_creature_loses_the_chain_veils_extra_activation() {
    let mut scenario = scenario();
    let veil = chain_veil(&mut scenario);
    let master = grand_master(&mut scenario, 6);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = build(scenario);
    assert_eq!(
        runner.state().objects[&master].card_types.core_types,
        vec![CoreType::Planeswalker]
    );
    resolve_chain_veil(&mut runner, veil);

    let plus = loyalty_index(&runner, master, 1);
    activate(&mut runner, master, plus, Some(bears));
    assert_eq!(loyalty_counters(&runner, master), 7);
    assert_creature_not_planeswalker(&runner, master);
    assert!(refused(&mut runner, master, plus));
    assert_eq!(life_change_through_end_step(&mut runner), [0, 0, 0]);
}

/// Activated as a creature, Grand Master isn't "a planeswalker" for The Chain
/// Veil's end step. The activation is journaled, so the old-save term, which
/// assumes an unjournaled activation was a planeswalker's, doesn't count it.
#[test]
fn chain_veil_end_step_ignores_an_activation_by_a_creature_grand_master() {
    let mut scenario = scenario();
    chain_veil(&mut scenario);
    let master = grand_master(&mut scenario, 7);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = build(scenario);
    assert_creature_not_planeswalker(&runner, master);

    let plus = loyalty_index(&runner, master, 1);
    assert!(offered(&runner, master, plus));
    activate(&mut runner, master, plus, Some(bears));
    assert_eq!(loyalty_counters(&runner, master), 8);
    assert_recorded_once(&runner, master);
    assert_eq!(life_change_through_end_step(&mut runner), [-2, 0, 0]);
}

/// The Immortal Sun: "Players can't activate planeswalkers' loyalty abilities."
#[test]
fn immortal_sun_blocks_a_planeswalker_but_not_a_creature_grand_master() {
    let mut scenario = scenario();
    scenario
        .add_artifact_from_oracle(P1, "The Immortal Sun", IMMORTAL_SUN)
        .id();
    let master = grand_master(&mut scenario, 7);
    let walker = ob_nixilis(&mut scenario, P0);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = build(scenario);

    let walker_plus = loyalty_index(&runner, walker, 1);
    assert!(refused(&mut runner, walker, walker_plus));
    let plus = loyalty_index(&runner, master, 1);
    activate(&mut runner, master, plus, Some(bears));
    assert_eq!(loyalty_counters(&runner, master), 8);
}

/// Oath of Teferi: "the loyalty abilities of planeswalkers you control twice".
#[test]
fn oath_of_teferi_gives_a_creature_grand_master_no_second_activation() {
    let mut scenario = scenario();
    scenario
        .add_enchantment_from_oracle(P0, "Oath of Teferi", OATH_OF_TEFERI)
        .id();
    let master = grand_master(&mut scenario, 7);
    let walker = ob_nixilis(&mut scenario, P0);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = build(scenario);

    let plus = loyalty_index(&runner, master, 1);
    activate(&mut runner, master, plus, Some(bears));
    assert!(refused(&mut runner, master, plus));

    let walker_plus = loyalty_index(&runner, walker, 1);
    activate(&mut runner, walker, walker_plus, None);
    activate(&mut runner, walker, walker_plus, None);
    assert!(refused(&mut runner, walker, walker_plus));
}

/// CR 606.3: "a permanent they control". P1 can't use P0's Grand Master, even on
/// P1's own turn; P0 can on P0's.
#[test]
fn only_the_controller_activates_a_creature_grand_master() {
    let board = || {
        let mut scenario = scenario();
        let master = grand_master(&mut scenario, 7);
        let theirs = ob_nixilis(&mut scenario, P1);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        scenario.add_card_to_library_top(P1, "Forest");
        (build(scenario), master, theirs, bears)
    };

    let (mut runner, master, theirs, _) = board();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let plus = loyalty_index(&runner, master, 1);
    assert!(refused(&mut runner, master, plus));
    let their_plus = loyalty_index(&runner, theirs, 1);
    activate(&mut runner, theirs, their_plus, None);
    assert_eq!(loyalty_counters(&runner, theirs), 6);

    let (mut runner, master, _, bears) = board();
    activate(&mut runner, master, plus, Some(bears));
    assert_eq!(loyalty_counters(&runner, master), 8);
}

/// Robaran Mercenaries has Kaito's loyalty abilities while Kaito is a creature.
/// It is a different permanent with its own once-each-turn limit, and it has no
/// loyalty counters until it gains one.
#[test]
fn a_creature_with_copied_loyalty_abilities_activates_them() {
    let mut scenario = scenario();
    chain_veil(&mut scenario);
    let kaito = kaito(&mut scenario, 4);
    let mercenaries = scenario
        .add_creature_from_oracle(P0, "Robaran Mercenaries", 3, 4, MERCENARIES)
        .id();
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let mut runner = build(scenario);
    let plus = loyalty_index(&runner, mercenaries, 1);
    let minus = loyalty_index(&runner, mercenaries, -2);
    assert_eq!(loyalty_counters(&runner, mercenaries), 0);

    assert!(
        refused(&mut runner, mercenaries, minus),
        "CR 606.6: no counters to pay [-2]"
    );
    activate(&mut runner, mercenaries, plus, None);
    assert_eq!(loyalty_counters(&runner, mercenaries), 1);
    assert!(refused(&mut runner, mercenaries, plus), "once each turn");
    assert_recorded_once(&runner, mercenaries);
    let kaito_plus = loyalty_index(&runner, kaito, 1);
    assert!(
        offered(&runner, kaito, kaito_plus),
        "Kaito's own activation is unused"
    );
    assert_eq!(life_change_through_end_step(&mut runner), [-2, 0, 0]);
}

const PIR: &str = "Partner with Toothy, Imaginary Friend (When this creature enters, target \
player may put Toothy into their hand from their library, then shuffle.)\nIf one or more counters \
would be put on a permanent your team controls, that many plus one of each of those kinds of \
counters are put on that permanent instead.";

const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or \
player, put twice that many of each of those kinds of counters on that permanent or player \
instead.\nIf an opponent would put one or more counters on a permanent or player, they put half \
that many of each of those kinds of counters on that permanent or player instead, rounded down.";

const SUPPRESSION_FIELD: &str =
    "Activated abilities cost {2} more to activate unless they're mana abilities.";

fn mercenaries(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Robaran Mercenaries", 3, 4, MERCENARIES)
        .id()
}

/// Kaito's `[0]` copied: no counter is ever added, so only the record stops a
/// second activation.
#[test]
fn a_copied_zero_loyalty_ability_is_recorded() {
    let mut scenario = scenario();
    kaito(&mut scenario, 4);
    let mercenaries = mercenaries(&mut scenario);
    let mut runner = build(scenario);
    let zero = loyalty_index(&runner, mercenaries, 0);

    activate(&mut runner, mercenaries, zero, None);
    assert_eq!(loyalty_counters(&runner, mercenaries), 0);
    assert_recorded_once(&runner, mercenaries);
    assert!(refused(&mut runner, mercenaries, zero), "once each turn");
}

/// A copied ability with a target is paid after targets are chosen.
#[test]
fn a_copied_targeted_loyalty_ability_is_recorded() {
    let mut scenario = scenario();
    grand_master(&mut scenario, 7);
    let mercenaries = mercenaries(&mut scenario);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = build(scenario);
    let plus = loyalty_index(&runner, mercenaries, 1);

    activate(&mut runner, mercenaries, plus, Some(bears));
    assert_eq!(loyalty_counters(&runner, mercenaries), 1);
    assert_recorded_once(&runner, mercenaries);
    assert!(refused(&mut runner, mercenaries, plus), "once each turn");
}

/// CR 601.2f: Suppression Field adds mana to a copied loyalty ability.
#[test]
fn a_copied_loyalty_ability_with_a_mana_cost_is_recorded() {
    for payment_mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        let mut scenario = scenario();
        kaito(&mut scenario, 4);
        let mercenaries = mercenaries(&mut scenario);
        scenario
            .add_enchantment_from_oracle(P1, "Suppression Field", SUPPRESSION_FIELD)
            .id();
        let mut runner = build(scenario);
        let zero = loyalty_index(&runner, mercenaries, 0);
        add_colorless(&mut runner, 2);

        let prompts = activate_with(&mut runner, mercenaries, zero, None, payment_mode);
        assert_eq!(prompts.mana, payment_mode == CastPaymentMode::Manual);
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            0,
            "the tax was paid"
        );
        assert_recorded_once(&runner, mercenaries);
        add_colorless(&mut runner, 2);
        assert!(refused(&mut runner, mercenaries, zero), "once each turn");
    }
}

/// CR 616.1: two replacements apply to the loyalty counter paid as a cost, so
/// the payment stops for P0 to order them, with and without a target.
#[test]
fn a_copied_loyalty_ability_paid_through_a_replacement_choice_is_recorded() {
    for targeted in [false, true] {
        let mut scenario = scenario();
        if targeted {
            grand_master(&mut scenario, 7);
        } else {
            kaito(&mut scenario, 4);
        }
        let mercenaries = mercenaries(&mut scenario);
        scenario
            .add_creature_from_oracle(P0, "Pir, Imaginative Rascal", 1, 1, PIR)
            .as_legendary();
        scenario
            .add_creature_from_oracle(P0, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX)
            .as_legendary();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mut runner = build(scenario);
        let plus = loyalty_index(&runner, mercenaries, 1);

        let prompts = activate_with(
            &mut runner,
            mercenaries,
            plus,
            Some(bears),
            CastPaymentMode::Auto,
        );
        assert!(prompts.replacement_order, "targeted: {targeted}");
        assert!(loyalty_counters(&runner, mercenaries) > 1);
        assert_recorded_once(&runner, mercenaries);
        assert!(refused(&mut runner, mercenaries, plus), "once each turn");
    }
}

/// Kiora of Salt and Sand counts every loyalty ability, not only planeswalkers'.
#[test]
fn kiora_counts_a_loyalty_ability_of_a_creature() {
    for activated in [true, false] {
        let mut scenario = scenario();
        scenario
            .add_creature_from_oracle(P0, "Kiora of Salt and Sand", 2, 4, KIORA)
            .as_legendary();
        let master = grand_master(&mut scenario, 7);
        let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let theirs = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mut runner = build(scenario);
        if activated {
            let plus = loyalty_index(&runner, master, 1);
            activate(&mut runner, master, plus, Some(theirs));
        }
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .expect("the bears attack");
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            runner
                .act(GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(attacker)],
                })
                .expect("the attacker is a legal target");
        }
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&attacker].tapped,
            !activated,
            "activated: {activated}"
        );
    }
}
