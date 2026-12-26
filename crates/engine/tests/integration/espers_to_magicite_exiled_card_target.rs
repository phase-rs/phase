//! Issue #12526, Espers to Magicite: the reflexive "When you do, choose up to one
//! target creature card exiled this way" announces its target from the cards the
//! spell exiled. The linked-exile filter used to be read as a context reference
//! on this "choose target" instruction too, so the trigger went on the stack
//! without a target slot and the token was never created.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text (MTGJSON).
const ESPERS: &str = "Exile each opponent's graveyard. When you do, choose up to one target creature card exiled this way. Create a token that's a copy of that card, except it's an artifact and it loses all other card types.";

/// Verbatim Oracle text (MTGJSON), without its reminder text.
const SNAPCASTER: &str = "Flash\nWhen this creature enters, target instant or sorcery card in your graveyard gains flashback until end of turn. The flashback cost is equal to its mana cost.";

/// A game at P0's main phase with Espers to Magicite free to cast in hand.
fn espers_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Espers to Magicite", true, ESPERS)
        .with_mana_cost(ManaCost::zero())
        .id();
    (scenario, spell)
}

/// Cast a spell and let the spell itself resolve, stopping where the trigger it
/// causes (Espers' reflexive) is put on the stack.
fn cast_and_resolve_spell(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
    runner.pass_both_players();
}

/// The single "up to one" slot the reflexive trigger offers its controller.
fn offered_cards(runner: &GameRunner) -> Vec<TargetRef> {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the exiled-creature choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "the trigger's controller chooses");
    let [slot] = target_slots.as_slice() else {
        panic!("expected exactly one target slot, got {target_slots:?}");
    };
    assert!(slot.optional, "\"up to one\" may choose no target");
    slot.legal_targets.clone()
}

fn choose(runner: &mut GameRunner, target: Option<ObjectId>) {
    runner
        .act(GameAction::ChooseTarget {
            target: target.map(TargetRef::Object),
        })
        .expect("answer the exiled-creature choice");
}

fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect()
}

/// CR 603.12 + CR 115.1: the choice is offered over exactly the creature cards
/// this spell exiled, and the token copies the chosen one as an artifact only.
#[test]
fn espers_offers_the_creature_cards_it_exiled_and_copies_the_chosen_one() {
    let (mut scenario, spell) = espers_scenario();
    let kirol = scenario.add_creature_to_graveyard(P1, "Kirol", 2, 2).id();
    let warsinger = scenario
        .add_creature_to_graveyard(P1, "Warsinger", 3, 3)
        .id();
    let shock = scenario.add_spell_to_graveyard(P1, "Shock", true).id();
    // None of these was exiled this way.
    let own_dead = scenario
        .add_creature_to_graveyard(P0, "Own Dead", 1, 1)
        .id();
    scenario.add_creature_to_exile(P1, "Long Gone", 4, 4);
    scenario.add_creature(P1, "Bystander", 5, 5);
    let mut runner = scenario.build();

    cast_and_resolve_spell(&mut runner, spell);
    for id in [kirol, warsinger, shock] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert_eq!(runner.state().objects[&own_dead].zone, Zone::Graveyard);

    let offered = offered_cards(&runner);
    assert_eq!(offered.len(), 2, "each card is offered once: {offered:?}");
    for id in [kirol, warsinger] {
        assert!(offered.contains(&TargetRef::Object(id)), "{offered:?}");
    }

    choose(&mut runner, Some(warsinger));
    assert!(
        tokens(&runner).is_empty(),
        "the trigger still has to resolve"
    );
    runner.advance_until_stack_empty();

    let tokens = tokens(&runner);
    let [token] = tokens.as_slice() else {
        panic!("expected exactly one token, got {tokens:?}");
    };
    let token = &runner.state().objects[token];
    assert_eq!(token.name, "Warsinger");
    assert_eq!(token.controller, P0);
    assert_eq!(token.card_types.core_types, vec![CoreType::Artifact]);
    assert_eq!(runner.state().objects[&warsinger].zone, Zone::Exile);
}

/// CR 115.6: choosing no target is legal, and then no card is copied.
#[test]
fn espers_declined_choice_creates_no_token() {
    let (mut scenario, spell) = espers_scenario();
    scenario.add_creature_to_graveyard(P1, "Kirol", 2, 2);
    let mut runner = scenario.build();

    cast_and_resolve_spell(&mut runner, spell);
    assert_eq!(offered_cards(&runner).len(), 1);
    choose(&mut runner, None);
    runner.advance_until_stack_empty();

    assert!(tokens(&runner).is_empty());
}

/// CR 115.6: with no creature card exiled there is nothing to choose, and the
/// noncreature cards are not copied instead.
#[test]
fn espers_without_an_exiled_creature_card_creates_no_token() {
    let (mut scenario, spell) = espers_scenario();
    let shock = scenario.add_spell_to_graveyard(P1, "Shock", true).id();
    let mut runner = scenario.build();

    cast_and_resolve_spell(&mut runner, spell);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Exile);
    runner.advance_until_stack_empty();

    assert!(tokens(&runner).is_empty());
}

/// CR 608.2b: the chosen card is a target, so if it has left exile when the
/// trigger would resolve, the trigger does nothing.
#[test]
fn espers_target_that_left_exile_is_not_copied() {
    let (mut scenario, spell) = espers_scenario();
    let kirol = scenario.add_creature_to_graveyard(P1, "Kirol", 2, 2).id();
    let mut runner = scenario.build();

    cast_and_resolve_spell(&mut runner, spell);
    choose(&mut runner, Some(kirol));
    move_to_zone(runner.state_mut(), kirol, Zone::Graveyard, &mut Vec::new());
    runner.advance_until_stack_empty();

    assert!(tokens(&runner).is_empty());
}

/// CR 400.7: a recast Espers is a new object, so "exiled this way" names only the
/// cards the current spell exiled.
#[test]
fn recast_espers_offers_only_the_cards_it_exiled_itself() {
    let (mut scenario, spell) = espers_scenario();
    let first = scenario.add_creature_to_graveyard(P1, "Kirol", 2, 2).id();
    let second = scenario.add_creature(P1, "Warsinger", 3, 3).id();
    let mut runner = scenario.build();

    cast_and_resolve_spell(&mut runner, spell);
    assert_eq!(offered_cards(&runner), vec![TargetRef::Object(first)]);
    choose(&mut runner, None);
    runner.advance_until_stack_empty();

    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), second, Zone::Graveyard, &mut events);
    move_to_zone(runner.state_mut(), spell, Zone::Hand, &mut events);
    cast_and_resolve_spell(&mut runner, spell);

    assert_eq!(offered_cards(&runner), vec![TargetRef::Object(second)]);
}

/// CR 113.7a + CR 608.2b: Espers is cast again with Snapcaster Mage's flashback
/// while its first reflexive trigger is still on the stack. That trigger's target
/// never left exile and was exiled by the spell that created it, so it is copied;
/// the second cast's trigger offers only what the second cast exiled (CR 400.7).
#[test]
fn recast_espers_keeps_the_pending_first_trigger_target() {
    let (mut scenario, spell) = espers_scenario();
    let first = scenario.add_creature_to_graveyard(P1, "Kirol", 2, 2).id();
    let second = scenario.add_creature(P1, "Warsinger", 3, 3).id();
    let snapcaster = scenario
        .add_creature_to_hand_from_oracle(P0, "Snapcaster Mage", 2, 1, SNAPCASTER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    cast_and_resolve_spell(&mut runner, spell);
    choose(&mut runner, Some(first));
    let first_trigger = runner.state().stack.back().expect("first trigger").id;

    // Espers is the only instant or sorcery card in P0's graveyard, so the enters
    // trigger targets it without a prompt.
    cast_and_resolve_spell(&mut runner, snapcaster);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    move_to_zone(runner.state_mut(), second, Zone::Graveyard, &mut Vec::new());

    cast_and_resolve_spell(&mut runner, spell);
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Exile,
        "the second cast was a flashback cast"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == first_trigger),
        "the first trigger is still on the stack"
    );
    assert_eq!(offered_cards(&runner), vec![TargetRef::Object(second)]);
    choose(&mut runner, Some(second));

    let token_names = |runner: &GameRunner| -> Vec<String> {
        tokens(runner)
            .iter()
            .map(|id| runner.state().objects[id].name.clone())
            .collect()
    };
    runner.resolve_top();
    assert_eq!(token_names(&runner), ["Warsinger"]);
    runner.resolve_top();
    assert_eq!(token_names(&runner), ["Warsinger", "Kirol"]);
    assert!(runner.state().stack.is_empty());
}
