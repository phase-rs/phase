//! CR 400.2 + CR 401.2 + CR 405.1: an ability on the stack is public, and so is
//! the name its source had as it was put there. Once that source is a card a
//! viewer can't identify, in a hand or a library, the viewer's projection names
//! the ability by that public name and pairs it with no hidden card: no stack,
//! resolving or departed entry, retained trigger event, prompt, parked
//! resolution or stack row in the projection carries the card's id.

use engine::game::combat::AttackTarget;
use engine::game::derived_views::{derive_views, StackEntryDisplay};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::{resolving_stack_source_name, StackSourceName};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{ChosenAttribute, CostPaidObjectRecord, KeywordAction, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, DistributionScope, GameState, ManaAbilityResume, ManaChoiceContext,
    MayTriggerOrigin, StackEntryKind, WaitingFor, YieldScope, YieldTarget,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const UNSUMMON: &str = "Return target creature to its owner's hand.";
const DISPERSE: &str = "Return target nonland permanent to its owner's hand.";
const MURDER: &str = "Destroy target creature.";
const MEMORYS_JOURNEY: &str = "Target player shuffles up to three target cards from their \
    graveyard into their library.\nFlashback {G} (You may cast this card from your graveyard \
    for its flashback cost. Then exile it.)";

/// The stack row `viewer` sees for `entry_id`, as the engine derives it from
/// that seat's projection.
fn viewer_stack_row(state: &GameState, viewer: PlayerId, entry_id: ObjectId) -> StackEntryDisplay {
    let visible = filter_state_for_viewer(state, viewer);
    derive_views(&visible, Some(viewer))
        .stack_entry_details
        .remove(&entry_id)
        .unwrap_or_else(|| panic!("no stack row for {entry_id:?}"))
}

/// The paths at which `value` names object `id`: under a key that carries
/// object ids (`id`, `source`, `object`, `*_id`, `*_ids`, a
/// `TargetRef::Object`) or as a map key. A card's `card_id` counts too: it is
/// numbered with the card's object id as the card is loaded.
fn object_id_links(value: &serde_json::Value, id: ObjectId) -> Vec<String> {
    fn walk(value: &serde_json::Value, id: u64, key: &str, path: &str, links: &mut Vec<String>) {
        use serde_json::Value;
        match value {
            Value::Number(number) => {
                let names_object = matches!(key, "id" | "Object" | "source" | "object")
                    || key.ends_with("_id")
                    || key.ends_with("_ids");
                if names_object && number.as_u64() == Some(id) {
                    links.push(path.to_string());
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    walk(item, id, key, &format!("{path}[{index}]"), links);
                }
            }
            Value::Object(fields) => {
                for (field, item) in fields {
                    let path = format!("{path}.{field}");
                    if field.parse::<u64>() == Ok(id) {
                        links.push(path.clone());
                    }
                    walk(item, id, field, &path, links);
                }
            }
            Value::Null | Value::Bool(_) | Value::String(_) => {}
        }
    }
    let mut links = Vec::new();
    walk(value, id.0, "", "", &mut links);
    links
}

/// Every serialized zone-change record (an object with journal coordinates)
/// inside `value`.
fn zone_change_records(value: &serde_json::Value) -> Vec<&serde_json::Value> {
    use serde_json::Value;
    match value {
        Value::Object(fields) => {
            let own = fields
                .contains_key("turn_zone_change_index")
                .then_some(value);
            own.into_iter()
                .chain(fields.values().flat_map(zone_change_records))
                .collect()
        }
        Value::Array(items) => items.iter().flat_map(zone_change_records).collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Vec::new(),
    }
}

/// CR 400.2 + CR 401.2: none of the stack entries (their retained trigger
/// events included), event batches, retained departed entries, prompts,
/// parked resolutions, resolution state or stack rows in `viewer`'s
/// projection names the hidden card `hidden`.
fn assert_no_stack_link_to(state: &GameState, viewer: PlayerId, hidden: ObjectId) {
    // A `card_id` link is an id link only while the card id carries the
    // object's number.
    assert_eq!(
        state.objects[&hidden].card_id,
        CardId(hidden.0),
        "reach guard: {hidden:?}'s card id is numbered with its object id"
    );
    let projected = filter_state_for_viewer(state, viewer);
    let rows = derive_views(&projected, Some(viewer)).stack_entry_details;
    let game = serde_json::to_value(&projected).expect("the projection serializes");
    let carriers = [
        "stack",
        "resolving_stack_entry",
        "stack_trigger_event_batches",
        "departed_activated_abilities",
        "departed_triggered_abilities",
        "waiting_for",
        "pending_trigger",
        "pending_trigger_event_batch",
        "current_trigger_event",
        "current_trigger_events",
        "pending_player_scope_sacrifice_choice",
        "pending_player_scope_choice",
        "pending_player_scope_unless_payment",
        "pending_player_scope_reveal",
        "pending_simultaneous_unless",
        "pending_player_scope_unless_punishment",
        "pending_scoped_library_search",
        "pending_library_search_delivery",
        "pending_die_roll_instruction",
        "pending_resolution_completion",
        "pending_token_battlefield_entry",
        "resolution_source_relatch",
    ]
    .map(|carrier| (carrier, game.get(carrier).cloned().unwrap_or_default()));
    // The projected journal keeps the hidden card's entries under its id, so a
    // retained record must not carry the coordinates that locate one of them.
    let hidden_journal_entries: Vec<(u64, u64)> = projected
        .zone_changes_this_turn
        .iter()
        .filter(|record| record.object_id == hidden)
        .map(|record| {
            (
                u64::from(record.recorded_turn_number),
                record.turn_zone_change_index as u64,
            )
        })
        .collect();
    assert!(
        !hidden_journal_entries.is_empty(),
        "reach guard: the journal records {hidden:?}'s zone changes"
    );
    for (carrier, value) in carriers.into_iter().chain([(
        "stack rows",
        serde_json::to_value(&rows).expect("the stack rows serialize"),
    )]) {
        let links = object_id_links(&value, hidden);
        assert!(
            links.is_empty(),
            "{viewer:?}: {carrier} names {hidden:?} at {links:?}"
        );
        for record in zone_change_records(&value) {
            let coordinates = (
                record["recorded_turn_number"].as_u64().unwrap_or_default(),
                record["turn_zone_change_index"]
                    .as_u64()
                    .unwrap_or_default(),
            );
            assert!(
                !hidden_journal_entries.contains(&coordinates),
                "{viewer:?}: {carrier} locates {hidden:?}'s journal entry {coordinates:?}"
            );
            if record["object_id"].as_u64() == Some(0) {
                assert!(
                    record["entered_incarnation"].is_null(),
                    "{viewer:?}: {carrier} keeps a redacted record's entered incarnation"
                );
            }
        }
    }
    assert!(
        projected
            .announced_source_x
            .is_none_or(|(source, _)| source != hidden),
        "{viewer:?}: announced_source_x names {hidden:?}"
    );
    assert!(
        projected
            .turn_up_paid_cost_source
            .is_none_or(|(source, _)| source != hidden),
        "{viewer:?}: turn_up_paid_cost_source names {hidden:?}"
    );
}

/// Passes priority until `prompt` matches, at most `limit` times.
fn pass_until(runner: &mut GameRunner, limit: usize, prompt: fn(&WaitingFor) -> bool) {
    for _ in 0..limit {
        if prompt(&runner.state().waiting_for) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the stack resolves");
    }
    assert!(
        prompt(&runner.state().waiting_for),
        "reach guard: the expected prompt, got {:?}",
        runner.state().waiting_for
    );
}

/// Answers an activation's announcement prompts (X, targets in order, a
/// sacrifice) and pays its mana, until the ability is on the stack.
fn finish_activation(
    runner: &mut GameRunner,
    x: Option<u32>,
    targets: &[TargetRef],
    sacrifice: &[ObjectId],
) {
    let mut targets = targets.iter();
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => return,
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX {
                value: x.expect("the activation announces X"),
            },
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: targets.next().cloned(),
            },
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: sacrifice.to_vec(),
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            other => panic!("reach guard: an activation prompt, got {other:?}"),
        };
        runner.act(action).expect("the activation proceeds");
    }
    panic!(
        "reach guard: the activation reaches the stack, got {:?}",
        runner.state().waiting_for
    );
}

/// The top stack entry, checked to come from `source`.
fn top_entry_from(state: &GameState, source: ObjectId) -> ObjectId {
    state
        .stack
        .back()
        .filter(|entry| entry.source_id == source)
        .map(|entry| entry.id)
        .unwrap_or_else(|| {
            panic!(
                "reach guard: {source:?}'s ability is on top of the stack, {:?}",
                state.waiting_for
            )
        })
}

/// Gravedigger, Fleshbag Marauder and Conundrum Sphinx, verbatim Oracle text.
const GRAVEDIGGER: &str = "When this creature enters, you may return target creature card \
    from your graveyard to your hand.";
const FLESHBAG_MARAUDER: &str =
    "When this creature enters, each player sacrifices a creature of their choice.";
const CONUNDRUM_SPHINX: &str = "Flying\nWhenever this creature attacks, each player chooses \
    a card name. Then each player reveals the top card of their library. If the card a \
    player revealed has the name they chose, that player puts it into their hand. If it \
    doesn't, that player puts it on the bottom of their library.";

/// Casts `creature` with an enters trigger and lets the trigger reach the
/// stack, then returns the creature to its owner's hand with Unsummon.
fn bounce_creature_over_its_enters_trigger(
    runner: &mut GameRunner,
    creature: ObjectId,
    unsummon: ObjectId,
) {
    runner.cast(creature).commit();
    for seat in ["Player 0", "Player 1"] {
        runner
            .act(GameAction::PassPriority)
            .unwrap_or_else(|error| panic!("{seat} passes on the creature: {error:?}"));
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the enters trigger is on the stack, {:?}",
        runner.state().waiting_for
    );
    runner.cast(unsummon).target_object(creature).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Hand,
        "reach guard: the creature is in its owner's hand"
    );
}

/// [`bounce_creature_over_its_enters_trigger`], then passes until the trigger
/// raises its first prompt.
fn bounce_creature_with_its_enters_trigger_on_the_stack(
    runner: &mut GameRunner,
    creature: ObjectId,
    unsummon: ObjectId,
    resolution_prompt: fn(&WaitingFor) -> bool,
) {
    bounce_creature_over_its_enters_trigger(runner, creature, unsummon);
    pass_until(runner, 4, resolution_prompt);
}

fn gravedigger_scenario() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gravedigger = scenario
        .add_creature_to_hand_from_oracle(P0, "Gravedigger", 2, 2, GRAVEDIGGER)
        .with_subtypes(vec!["Zombie"])
        .with_mana_cost(ManaCost::generic(0))
        .id();
    scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    (scenario, gravedigger, unsummon)
}

/// CR 400.2 + CR 603.5 + CR 608.2n: Gravedigger's optional trigger resolves
/// after Unsummon returned Gravedigger to its owner's hand. The opponent still
/// reads the name the trigger was put on the stack with, and neither the
/// prompt, the key its answer is remembered by, nor the enters event the
/// trigger retained pairs that name with the card now in the hand.
#[test]
fn an_optional_trigger_of_a_bounced_source_names_no_hidden_card() {
    let (scenario, gravedigger, unsummon) = gravedigger_scenario();
    let mut runner = scenario.build();
    bounce_creature_with_its_enters_trigger_on_the_stack(
        &mut runner,
        gravedigger,
        unsummon,
        |waiting_for| matches!(waiting_for, WaitingFor::OptionalEffectChoice { .. }),
    );
    let state = runner.state();
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: P0,
                source_id,
                may_trigger_key: Some(key),
                ..
            } if *source_id == gravedigger && key.source_id == gravedigger
        ),
        "reach guard: Player 0 decides the remembered optional trigger, got {:?}",
        state.waiting_for
    );
    assert!(
        matches!(
            &state.resolving_stack_entry.as_ref().map(|entry| &entry.kind),
            Some(StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::ZoneChanged { object_id, .. }),
                ..
            }) if *object_id == gravedigger
        ),
        "reach guard: the trigger retained Gravedigger's enters event"
    );

    let projected = filter_state_for_viewer(state, P1);
    let WaitingFor::OptionalEffectChoice {
        source_id,
        source_display_name,
        may_trigger_key: Some(key),
        ..
    } = &projected.waiting_for
    else {
        panic!("the opponent sees the optional prompt");
    };
    assert_eq!(source_display_name.get().as_deref(), Some("Gravedigger"));
    assert_eq!((*source_id, key.source_id), (ObjectId(0), ObjectId(0)));
    assert!(
        matches!(
            &projected
                .resolving_stack_entry
                .as_ref()
                .map(|entry| &entry.kind),
            Some(StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::ZoneChanged {
                    object_id: ObjectId(0),
                    to: Zone::Battlefield,
                    ..
                }),
                ..
            })
        ),
        "the enters event stays public and names the source by no id"
    );
    assert_no_stack_link_to(state, P1, gravedigger);
}

/// CR 400.2 + CR 608.2n: Fleshbag Marauder's trigger resolves after Unsummon
/// returned the Marauder to its owner's hand, and parks itself while each
/// player chooses a creature to sacrifice. The parked ability is the one on the
/// stack, so it pairs nothing with the card in the hand.
#[test]
fn a_player_scoped_choice_of_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let marauder = scenario
        .add_creature_to_hand_from_oracle(P0, "Fleshbag Marauder", 3, 1, FLESHBAG_MARAUDER)
        .with_subtypes(vec!["Zombie", "Warrior"])
        .with_mana_cost(ManaCost::generic(0))
        .id();
    for player in [P0, P1] {
        scenario.add_vanilla(player, 2, 2);
        scenario.add_vanilla(player, 3, 3);
    }
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    bounce_creature_with_its_enters_trigger_on_the_stack(
        &mut runner,
        marauder,
        unsummon,
        |waiting_for| !matches!(waiting_for, WaitingFor::Priority { .. }),
    );
    let state = runner.state();
    assert!(
        state
            .pending_player_scope_sacrifice_choice
            .as_ref()
            .is_some_and(|choice| choice.ability.source_id == marauder),
        "reach guard: the trigger is parked across the sacrifice choices, got {:?}",
        state.waiting_for
    );
    assert_no_stack_link_to(state, P1, marauder);
}

/// CR 400.2 + CR 608.2d + CR 608.2n: Conundrum Sphinx attacks, and Unsummon
/// returns it to its owner's hand before its trigger resolves. Each player's
/// card-name choice still names Conundrum Sphinx, and neither the choice nor
/// the attack event the trigger retained pairs that name with the card in the
/// hand.
#[test]
fn a_named_choice_of_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.add_card_to_library_top(player, "Island");
    }
    let sphinx = scenario
        .add_creature_from_oracle(P0, "Conundrum Sphinx", 4, 4, CONUNDRUM_SPHINX)
        .with_subtypes(vec!["Sphinx"])
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(sphinx, AttackTarget::Player(P1))])
        .expect("Conundrum Sphinx attacks Player 1");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the attack trigger is on the stack, {:?}",
        runner.state().waiting_for
    );
    runner.cast(unsummon).target_object(sphinx).commit();
    runner.resolve_top();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::NamedChoice { .. })
    });
    let state = runner.state();
    assert_eq!(
        state.objects[&sphinx].zone,
        Zone::Hand,
        "reach guard: Conundrum Sphinx is in its owner's hand"
    );
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::NamedChoice { source: Some(source), .. }
                if source.prompt.identity.reference.object_id == sphinx
        ),
        "reach guard: a player names a card for the Sphinx, got {:?}",
        state.waiting_for
    );
    assert!(
        matches!(
            &state.resolving_stack_entry.as_ref().map(|entry| &entry.kind),
            Some(StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::AttackersDeclared { attacker_ids, .. }),
                ..
            }) if attacker_ids.contains(&sphinx)
        ),
        "reach guard: the trigger retained the Sphinx's attack"
    );

    let projected = filter_state_for_viewer(state, P1);
    let WaitingFor::NamedChoice {
        source: Some(source),
        ..
    } = &projected.waiting_for
    else {
        panic!("the opponent sees the card-name choice");
    };
    assert_eq!(
        (
            source.prompt.identity.reference.object_id,
            source.prompt.display_name.as_str()
        ),
        (ObjectId(0), "Conundrum Sphinx")
    );
    assert_no_stack_link_to(state, P1, sphinx);
}

/// Mother of Runes, verbatim Oracle text.
const MOTHER_OF_RUNES: &str = "{T}: Target creature you control gains protection from the \
    color of your choice until end of turn.";

/// CR 115.1 + CR 400.2: Mother of Runes targets itself, and Unsummon returns it
/// to its owner's hand while the ability is on the stack. The opponent's stack
/// row still names the ability by Mother of Runes, and reads its target, now a
/// card in that hand, as unknown.
#[test]
fn an_ability_targeting_its_bounced_source_reads_an_unknown_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mother = scenario
        .add_creature_from_oracle(P0, "Mother of Runes", 1, 1, MOTHER_OF_RUNES)
        .with_subtypes(vec!["Human", "Cleric"])
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: mother,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Mother of Runes activates");
    finish_activation(&mut runner, None, &[TargetRef::Object(mother)], &[]);
    runner.cast(unsummon).target_object(mother).commit();
    runner.resolve_top();
    let state = runner.state();
    assert_eq!(
        state.objects[&mother].zone,
        Zone::Hand,
        "reach guard: Mother of Runes is in its owner's hand"
    );
    let ability = state
        .stack
        .last()
        .filter(|entry| entry.source_id == mother)
        .expect("reach guard: Mother of Runes's ability is on the stack");
    assert_eq!(
        ability
            .ability()
            .map(engine::game::ability_utils::declared_targets_in_chain),
        Some(vec![TargetRef::Object(mother)]),
        "reach guard: the ability targets its source"
    );

    let row = viewer_stack_row(state, P1, ability.id);
    let labels: Vec<&str> = row
        .targets
        .iter()
        .map(|target| target.label.as_str())
        .collect();
    assert_eq!(
        (row.source_name.as_str(), labels),
        ("Mother of Runes", vec!["Unknown"])
    );
    assert_no_stack_link_to(state, P1, mother);
}

/// Swarming Goblins and Pixie Guide, verbatim Oracle text.
const SWARMING_GOBLINS: &str = "When this creature enters, roll a d20.\n\
    1—9 | Create a 1/1 red Goblin creature token.\n\
    10—19 | Create two of those tokens.\n\
    20 | Create three of those tokens.";
const PIXIE_GUIDE: &str = "Flying\nGrant an Advantage — If you would roll one or more dice, \
    instead roll that many dice plus one and ignore the lowest roll.";

/// CR 400.2 + CR 616.1 + CR 706.1: Swarming Goblins's trigger resolves after
/// Unsummon returned the Goblins to its owner's hand, and its d20 waits while
/// its controller orders two Pixie Guides' replacements. The parked roll is the
/// resolving ability's, so the opponent's projection carries none of it, and
/// nothing pairs the trigger with the card in the hand.
#[test]
fn a_die_roll_parked_for_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let goblins = scenario
        .add_creature_to_hand_from_oracle(P0, "Swarming Goblins", 4, 3, SWARMING_GOBLINS)
        .with_subtypes(vec!["Goblin"])
        .with_mana_cost(ManaCost::generic(0))
        .id();
    for _ in 0..2 {
        scenario
            .add_creature_from_oracle(P0, "Pixie Guide", 1, 3, PIXIE_GUIDE)
            .with_subtypes(vec!["Faerie"]);
    }
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    bounce_creature_with_its_enters_trigger_on_the_stack(
        &mut runner,
        goblins,
        unsummon,
        |waiting_for| matches!(waiting_for, WaitingFor::ReplacementChoice { .. }),
    );
    let state = runner.state();
    assert!(
        state
            .pending_die_roll_instruction
            .as_ref()
            .is_some_and(|parked| parked.source_id == goblins),
        "reach guard: the d20 is parked while the replacements are ordered, got {:?}",
        state.waiting_for
    );

    let projected = filter_state_for_viewer(state, P1);
    assert!(projected.pending_die_roll_instruction.is_none());
    assert_no_stack_link_to(state, P1, goblins);
}

/// Cavalier of Gales, verbatim Oracle text.
const CAVALIER_OF_GALES: &str = "Flying\nWhen this creature enters, draw three cards, then put \
    two cards from your hand on top of your library in any order.\nWhen this creature dies, \
    shuffle it into its owner's library, then scry 2. (Look at the top two cards of your \
    library, then put any number of them on the bottom and the rest on top in any order.)";

/// CR 400.2 + CR 400.7 + CR 701.22a: Murder destroys Cavalier of Gales, and its
/// dies trigger shuffles it into its owner's library, then asks for the scry.
/// The ability still resolves from the stack, but the card it shuffled away is
/// hidden from the opponent, so the opponent's projection pairs the ability
/// with no card in that library, neither directly nor through the turn's tally
/// of resolved abilities.
#[test]
fn a_source_its_resolving_ability_shuffled_away_is_paired_with_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "Island");
    }
    let cavalier = scenario
        .add_creature_from_oracle(P0, "Cavalier of Gales", 5, 5, CAVALIER_OF_GALES)
        .with_subtypes(vec!["Elemental", "Knight"])
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(murder).target_object(cavalier).commit();
    runner.resolve_top();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::ScryChoice { .. })
    });
    let state = runner.state();
    assert!(
        state.objects[&cavalier].zone == Zone::Library
            && state
                .resolution_source_relatch
                .as_ref()
                .is_some_and(|relatch| relatch.object_id == cavalier)
            && state
                .ability_resolutions_this_turn
                .keys()
                .any(|(source, _)| *source == cavalier),
        "reach guard: Cavalier of Gales was shuffled away before the scry, got {:?}",
        state.waiting_for
    );

    let projected = filter_state_for_viewer(state, P1);
    assert_eq!(projected.objects[&cavalier].name, "Hidden Card");
    assert!(projected.resolution_source_relatch.is_none());
    assert!(projected.ability_resolutions_this_turn.is_empty());
    assert_no_stack_link_to(state, P1, cavalier);
}

/// Metallic Mimic and Splinter Twin, verbatim Oracle text.
const METALLIC_MIMIC: &str = "As this creature enters, choose a creature type.\nThis creature \
    is the chosen type in addition to its other types.\nEach other creature you control of the \
    chosen type enters with an additional +1/+1 counter on it.";
const SPLINTER_TWIN: &str = "Enchant creature\nEnchanted creature has \"{T}: Create a token \
    that's a copy of this creature, except it has haste. Exile that token at the beginning of \
    the next end step.\"";

/// CR 400.2 + CR 608.2h + CR 614.12: Metallic Mimic, enchanted by Splinter
/// Twin, activates the ability the Aura grants it, and Unsummon returns Mimic
/// to its owner's hand in response. The ability still makes a token copy of
/// Mimic as it last existed, and the copy asks its controller to choose a
/// creature type as it enters. That choice is the token's own, and the
/// resolving ability it came from pairs nothing with the card in the hand for
/// the opponent; its owner, who can see that card, still reads the source.
#[test]
fn a_token_copys_as_enters_choice_names_no_hidden_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mimic = scenario
        .add_creature_from_oracle(P0, "Metallic Mimic", 2, 1, METALLIC_MIMIC)
        .as_artifact_creature()
        .with_subtypes(vec!["Shapeshifter"])
        .id();
    let twin = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Splinter Twin", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], SPLINTER_TWIN)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(twin).target_object(mimic).resolve();
    runner
        .act(GameAction::ActivateAbility {
            source_id: mimic,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Metallic Mimic activates the ability Splinter Twin grants it");
    finish_activation(&mut runner, None, &[], &[]);
    top_entry_from(runner.state(), mimic);
    runner.cast(unsummon).target_object(mimic).commit();
    runner.resolve_top();
    pass_until(&mut runner, 4, |waiting_for| {
        !matches!(waiting_for, WaitingFor::Priority { .. })
    });
    let state = runner.state();
    let (token, token_name) = match &state.waiting_for {
        WaitingFor::NamedChoice {
            source: Some(source),
            ..
        } => (
            source.prompt.identity.reference.object_id,
            source.prompt.display_name.as_str(),
        ),
        other => panic!("reach guard: the token copy chooses a creature type, got {other:?}"),
    };
    assert!(
        state.objects[&mimic].zone == Zone::Hand
            && token != mimic
            && token_name == "Metallic Mimic"
            && state
                .resolving_stack_entry
                .as_ref()
                .is_some_and(|entry| entry.source_id == mimic),
        "reach guard: Splinter Twin's ability, from the bounced Mimic, made the token"
    );

    let resolving_source = |viewer| {
        filter_state_for_viewer(state, viewer)
            .resolving_stack_entry
            .map(|entry| entry.source_id)
    };
    assert_eq!(resolving_source(P0), Some(mimic));
    assert_eq!(resolving_source(P1), Some(ObjectId(0)));
    assert_no_stack_link_to(state, P1, mimic);
}

/// Bonesplitter, verbatim Oracle text.
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";

/// CR 400.2 + CR 702.6a: Bonesplitter's equip is on the stack, targeting
/// Grizzly Bears, when Disperse returns Bonesplitter to its owner's hand. The
/// opponent still sees an equip that targets the Bears, and it names no card in
/// that hand.
#[test]
fn a_bounced_equipments_equip_keeps_its_target_and_drops_its_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let bonesplitter = scenario
        .add_artifact_from_oracle(P0, "Bonesplitter", "")
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], BONESPLITTER)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let disperse = scenario
        .add_spell_to_hand_from_oracle(P0, "Disperse", true, DISPERSE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let equip = GameAction::Equip {
        equipment_id: bonesplitter,
        target_id: bears,
    };
    runner.act(equip.clone()).expect("announce equip");
    if matches!(runner.state().waiting_for, WaitingFor::EquipTarget { .. }) {
        runner.act(equip).expect("choose the equip target");
    }
    finish_activation(&mut runner, None, &[], &[]);
    let entry = top_entry_from(runner.state(), bonesplitter);
    runner.cast(disperse).target_object(bonesplitter).commit();
    runner.resolve_top();
    let state = runner.state();
    assert!(
        state.objects[&bonesplitter].zone == Zone::Hand
            && state.stack.back().is_some_and(|top| top.id == entry),
        "reach guard: Bonesplitter is in its owner's hand with its equip on the stack"
    );

    let projected = filter_state_for_viewer(state, P1);
    let projected_entry = projected
        .stack
        .iter()
        .find(|stacked| stacked.id == entry)
        .expect("the equip stays on the opponent's stack");
    assert!(
        matches!(
            &projected_entry.kind,
            StackEntryKind::KeywordAction {
                action: KeywordAction::Equip { equipment, target_creature },
            } if equipment.object_id == ObjectId(0) && target_creature.object_id == bears
        ),
        "the equip and its declared target stay public, got {:?}",
        projected_entry.kind
    );
    let row = viewer_stack_row(state, P1, entry);
    let labels: Vec<&str> = row
        .targets
        .iter()
        .map(|target| target.label.as_str())
        .collect();
    assert_eq!(labels, vec!["Grizzly Bears"]);
    assert_no_stack_link_to(state, P1, bonesplitter);
}

/// Inferno Titan, verbatim Oracle text.
const INFERNO_TITAN: &str = "{R}: This creature gets +1/+0 until end of turn.\nWhenever this \
    creature enters or attacks, it deals 3 damage divided as you choose among one, two, or \
    three targets.";

/// CR 400.2 + CR 601.2d + CR 603.3d: Inferno Titan's enters trigger divides
/// its damage between the Titan itself and Grizzly Bears, and Unsummon returns
/// the Titan to its owner's hand before the trigger resolves. The opponent's
/// row still names Inferno Titan, and neither the trigger's targets, its
/// division nor its enters event names the card in the hand.
#[test]
fn a_divided_trigger_targeting_its_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let titan = scenario
        .add_creature_to_hand_from_oracle(P0, "Inferno Titan", 6, 6, INFERNO_TITAN)
        .with_subtypes(vec!["Giant"])
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(titan).commit();
    runner.resolve_top();
    for target in [titan, bears] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the Titan's trigger takes a target");
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("two targets are enough");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DistributeAmong {
                scope: DistributionScope::AnnouncedTargets,
                ..
            }
        ),
        "reach guard: the trigger divides its damage, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Object(titan), 1), (TargetRef::Object(bears), 2)],
        })
        .expect("the damage is divided");
    let entry = top_entry_from(runner.state(), titan);
    runner.cast(unsummon).target_object(titan).commit();
    runner.resolve_top();
    let state = runner.state();
    let ability = state
        .stack
        .iter()
        .find(|stacked| stacked.id == entry)
        .and_then(|stacked| stacked.ability())
        .expect("reach guard: the trigger is on the stack");
    assert!(
        state.objects[&titan].zone == Zone::Hand
            && ability
                .distribution
                .as_ref()
                .is_some_and(|split| split.contains(&(TargetRef::Object(titan), 1))),
        "reach guard: the Titan is in its owner's hand, and the trigger's division names it"
    );

    assert_eq!(
        viewer_stack_row(state, P1, entry).source_name,
        "Inferno Titan"
    );
    assert_no_stack_link_to(state, P1, titan);
}

/// Viscera Seer, verbatim Oracle text.
const VISCERA_SEER: &str = "Sacrifice a creature: Scry 1. (Look at the top card of your \
    library. You may put that card on the bottom.)";

/// CR 400.2 + CR 602.2a + CR 608.2h: Viscera Seer sacrifices itself to scry,
/// and Memory's Journey shuffles it from the graveyard into its owner's
/// library while the scry is on the stack. Neither player can see that
/// library, so both still read the ability as Viscera Seer's, and neither
/// projection pairs the ability, or the creature it records as sacrificed,
/// with the card in the library.
#[test]
fn a_sacrificed_source_shuffled_away_is_paired_with_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Island");
    }
    let seer = scenario
        .add_creature_from_oracle(P0, "Viscera Seer", 1, 1, VISCERA_SEER)
        .with_subtypes(vec!["Vampire", "Wizard"])
        .id();
    let journey = scenario
        .add_spell_to_hand_from_oracle(P0, "Memory's Journey", true, MEMORYS_JOURNEY)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Viscera Seer activates");
    finish_activation(&mut runner, None, &[], &[seer]);
    let entry = top_entry_from(runner.state(), seer);
    assert_eq!(
        runner.state().objects[&seer].zone,
        Zone::Graveyard,
        "reach guard: Viscera Seer sacrificed itself"
    );
    runner
        .cast(journey)
        .target_player(P0)
        .target_object(seer)
        .commit();
    runner.resolve_top();
    let state = runner.state();
    assert!(
        state.objects[&seer].zone == Zone::Library
            && state
                .stack
                .iter()
                .find(|stacked| stacked.id == entry)
                .and_then(|stacked| stacked.ability())
                .is_some_and(|ability| !ability.cost_paid_objects.is_empty()),
        "reach guard: the scry records the sacrificed Seer, now in a library"
    );

    for viewer in [P0, P1] {
        assert_eq!(
            viewer_stack_row(state, viewer, entry).source_name,
            "Viscera Seer",
            "{viewer:?}"
        );
        assert_no_stack_link_to(state, viewer, seer);
    }
}

/// Vodalian Hexcatcher and Opt, verbatim Oracle text.
const VODALIAN_HEXCATCHER: &str = "Flash\nOther Merfolk you control get +1/+1.\nSacrifice a \
    Merfolk: Counter target noncreature spell unless its controller pays {1}.";
const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on \
    the bottom.)\nDraw a card.";

/// CR 118.12a + CR 400.2 + CR 608.2h: Vodalian Hexcatcher sacrifices itself to
/// counter Opt unless Opt's controller pays {1}, and Memory's Journey shuffles
/// the Hexcatcher into its owner's library before the ability resolves. The
/// "unless" payment still reads as the Hexcatcher's for both players, and
/// neither projection pairs the payment, or the creature its ability records
/// as sacrificed, with the card in the library.
#[test]
fn an_unless_payment_of_a_sacrificed_source_shuffled_away_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Island");
    }
    scenario.add_basic_land(P0, ManaColor::Blue);
    let hexcatcher = scenario
        .add_creature_from_oracle(P0, "Vodalian Hexcatcher", 1, 1, VODALIAN_HEXCATCHER)
        .with_subtypes(vec!["Merfolk", "Wizard"])
        .id();
    let opt = scenario
        .add_spell_to_hand_from_oracle(P0, "Opt", true, OPT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let journey = scenario
        .add_spell_to_hand_from_oracle(P0, "Memory's Journey", true, MEMORYS_JOURNEY)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(opt).commit();
    runner
        .act(GameAction::ActivateAbility {
            source_id: hexcatcher,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Vodalian Hexcatcher activates");
    finish_activation(&mut runner, None, &[TargetRef::Object(opt)], &[hexcatcher]);
    top_entry_from(runner.state(), hexcatcher);
    runner
        .cast(journey)
        .target_player(P0)
        .target_object(hexcatcher)
        .commit();
    runner.resolve_top();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::UnlessPayment { .. })
    });
    let state = runner.state();
    assert!(
        state.objects[&hexcatcher].zone == Zone::Library
            && matches!(
                &state.waiting_for,
                WaitingFor::UnlessPayment { pending_effect, .. }
                    if pending_effect.ability.cost_paid_object.as_ref()
                        .is_some_and(|paid| paid.object_id == hexcatcher)
                        || !pending_effect.ability.cost_paid_objects.is_empty()
            ),
        "reach guard: Opt's controller decides whether to pay for a sacrificed Hexcatcher \
         now in a library, got {:?}",
        state.waiting_for
    );

    for viewer in [P0, P1] {
        let projected = filter_state_for_viewer(state, viewer);
        assert_eq!(
            resolving_stack_source_name(&projected, ObjectId(0)),
            StackSourceName::Named("Vodalian Hexcatcher"),
            "{viewer:?}"
        );
        assert_no_stack_link_to(state, viewer, hexcatcher);
    }
}

/// Proteus Staff, verbatim Oracle text.
const PROTEUS_STAFF: &str = "{2}{U}, {T}: Put target creature on the bottom of its owner's \
    library. That creature's controller reveals cards from the top of their library until \
    they reveal a creature card. The player puts that card onto the battlefield and the rest \
    on the bottom of their library in any order. Activate only as a sorcery.";

/// CR 400.2 + CR 701.20a: Proteus Staff puts Grizzly Bears on the bottom of
/// Player 1's library, and Disperse returns the Staff to its owner's hand while
/// the ability is on the stack. Player 1 reveals two Islands before a creature
/// and orders them on the bottom; neither that prompt's source nor the reveal's
/// completion marker names the card in Player 0's hand.
#[test]
fn a_reveal_order_for_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_to_library_top(P1, "Hill Giant", 3, 3);
    for _ in 0..2 {
        scenario.add_card_to_library_top(P1, "Island");
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let staff = scenario
        .add_artifact_from_oracle(P0, "Proteus Staff", PROTEUS_STAFF)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let disperse = scenario
        .add_spell_to_hand_from_oracle(P0, "Disperse", true, DISPERSE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: staff,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Proteus Staff activates");
    finish_activation(&mut runner, None, &[TargetRef::Object(bears)], &[]);
    top_entry_from(runner.state(), staff);
    runner.cast(disperse).target_object(staff).commit();
    runner.resolve_top();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::RevealUntilBottomOrder { .. })
    });
    let state = runner.state();
    assert!(
        state.objects[&staff].zone == Zone::Hand
            && matches!(
                &state.waiting_for,
                WaitingFor::RevealUntilBottomOrder {
                    player: P1,
                    source_id,
                    emit_reveal_until_resolved: Some(marker),
                    ..
                } if *source_id == staff && *marker == staff
            ),
        "reach guard: Player 1 orders the revealed Islands for the bounced Staff, got {:?}",
        state.waiting_for
    );

    let projected = filter_state_for_viewer(state, P1);
    assert!(
        matches!(
            &projected.waiting_for,
            WaitingFor::RevealUntilBottomOrder {
                source_id: ObjectId(0),
                emit_reveal_until_resolved: Some(ObjectId(0)),
                ..
            }
        ),
        "got {:?}",
        projected.waiting_for
    );
    assert_no_stack_link_to(state, P1, staff);
}

/// Oona, Queen of the Fae, verbatim Oracle text.
const OONA: &str = "Flying\n{X}{U/B}: Choose a color. Target opponent exiles the top X cards \
    of their library. For each card of the chosen color exiled this way, create a 1/1 blue \
    and black Faerie Rogue creature token with flying.";

/// CR 107.3 + CR 400.2 + CR 608.2d: Oona activates with X = 1, and Unsummon
/// returns Oona to its owner's hand before the ability resolves. As it
/// resolves, Oona's controller chooses a color; the announced X the engine
/// keeps for the resolving ability is server state, so the opponent's
/// projection carries no X keyed by the card in the hand.
#[test]
fn an_announced_x_of_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_card_to_library_top(P1, "Island");
    }
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let oona = scenario
        .add_creature_from_oracle(P0, "Oona, Queen of the Fae", 5, 5, OONA)
        .with_subtypes(vec!["Faerie", "Wizard"])
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: oona,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Oona activates");
    finish_activation(&mut runner, Some(1), &[TargetRef::Player(P1)], &[]);
    top_entry_from(runner.state(), oona);
    runner.cast(unsummon).target_object(oona).commit();
    runner.resolve_top();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::NamedChoice { .. })
    });
    let state = runner.state();
    assert!(
        state.objects[&oona].zone == Zone::Hand && state.announced_source_x == Some((oona, 1)),
        "reach guard: Oona's controller chooses a color for X = 1, got {:?}",
        state.waiting_for
    );

    let projected = filter_state_for_viewer(state, P1);
    assert_eq!(projected.announced_source_x, None);
    assert_no_stack_link_to(state, P1, oona);
}

/// CR 117.3d + CR 400.2: Gravedigger's enters trigger is on the stack after
/// Unsummon returned Gravedigger to its owner's hand. The opponent's row reads
/// the trigger's source as `ObjectId(0)` and its enters context links no
/// object. A priority yield is bound by source id on authoritative state, where
/// the trigger keeps Gravedigger's id, so a yield sent for that row's
/// `ObjectId(0)` binds no trigger of the hidden card.
#[test]
fn a_yield_for_a_hidden_sources_row_binds_no_trigger_of_that_card() {
    let (scenario, gravedigger, unsummon) = gravedigger_scenario();
    let mut runner = scenario.build();
    bounce_creature_over_its_enters_trigger(&mut runner, gravedigger, unsummon);
    let state = runner.state();
    let entry = top_entry_from(state, gravedigger);

    let projected = filter_state_for_viewer(state, P1);
    assert_eq!(
        projected
            .stack
            .iter()
            .find(|stacked| stacked.id == entry)
            .map(|stacked| stacked.source_id),
        Some(ObjectId(0))
    );
    let row = viewer_stack_row(state, P1, entry);
    assert_eq!(row.source_name, "Gravedigger");
    assert!(
        !row.trigger_context.is_empty()
            && row
                .trigger_context
                .iter()
                .all(|context| context.object_id.is_none()),
        "the enters context links no object: {:?}",
        row.trigger_context
    );
    assert_no_stack_link_to(state, P1, gravedigger);

    assert_eq!(
        state.resolve_yield_target_from_stack(ObjectId(0), YieldScope::ThisObject),
        None
    );
    assert!(matches!(
        state.resolve_yield_target_from_stack(gravedigger, YieldScope::ThisObject),
        Some(YieldTarget::ThisObject { source_id, .. }) if source_id == gravedigger
    ));
}

/// Soul Warden, verbatim Oracle text.
const SOUL_WARDEN: &str = "Whenever another creature enters, you gain 1 life.";

/// CR 400.2 + CR 603.2 + CR 603.6a: Gravedigger enters while Soul Warden is on
/// the battlefield, so both triggers fire on its enters event, and Unsummon
/// returns Gravedigger to its owner's hand while both wait on the stack. Each
/// trigger keeps its public name and the enters event it retained, but neither
/// entry, event batch or stack row pairs that event with the card in the hand:
/// Soul Warden's trigger names it by no id, though Soul Warden itself is still
/// on the battlefield.
#[test]
fn a_trigger_of_another_source_names_no_bounced_creature() {
    let (mut scenario, gravedigger, unsummon) = gravedigger_scenario();
    let soul_warden = scenario
        .add_creature_from_oracle(P0, "Soul Warden", 1, 1, SOUL_WARDEN)
        .with_subtypes(vec!["Human", "Cleric"])
        .id();
    let mut runner = scenario.build();
    runner.cast(gravedigger).commit();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::OrderTriggers { .. })
    });
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("Player 0 orders the enters triggers");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        runner
            .choose_first_legal_target()
            .expect("Gravedigger's trigger targets Grizzly Bears");
    }
    let state = runner.state();
    let entry_from = |source: ObjectId| {
        state
            .stack
            .iter()
            .find(|entry| entry.source_id == source)
            .map(|entry| entry.id)
            .unwrap_or_else(|| panic!("reach guard: {source:?}'s trigger is on the stack"))
    };
    let (warden_entry, gravedigger_entry) = (entry_from(soul_warden), entry_from(gravedigger));
    runner.cast(unsummon).target_object(gravedigger).commit();
    runner.resolve_top();
    let state = runner.state();
    assert_eq!(
        (state.objects[&gravedigger].zone, state.stack.len()),
        (Zone::Hand, 2),
        "reach guard: Gravedigger is in its owner's hand and both triggers wait"
    );
    assert!(
        state.stack.iter().any(|entry| entry.id == warden_entry
            && entry.source_id == soul_warden
            && matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility {
                    trigger_event: Some(GameEvent::ZoneChanged { object_id, .. }),
                    ..
                } if *object_id == gravedigger
            )),
        "reach guard: Soul Warden's trigger retained Gravedigger's enters event"
    );

    for (entry, name) in [
        (warden_entry, "Soul Warden"),
        (gravedigger_entry, "Gravedigger"),
    ] {
        let row = viewer_stack_row(state, P1, entry);
        assert_eq!(row.source_name, name);
        assert!(
            !row.trigger_context.is_empty()
                && row
                    .trigger_context
                    .iter()
                    .all(|context| context.object_id.is_none()),
            "{name}'s enters context stays public and links no object: {:?}",
            row.trigger_context
        );
    }
    let projected = filter_state_for_viewer(state, P1);
    assert!(
        projected.stack.iter().any(|entry| entry.id == warden_entry
            && entry.source_id == soul_warden
            && matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility {
                    trigger_event: Some(GameEvent::ZoneChanged {
                        object_id: ObjectId(0),
                        to: Zone::Battlefield,
                        ..
                    }),
                    ..
                }
            )),
        "Soul Warden's trigger keeps its source and an enters event that names no card"
    );
    assert_no_stack_link_to(state, P1, gravedigger);
}

/// Rottenmouth Viper, verbatim Oracle text.
const ROTTENMOUTH_VIPER: &str = "As an additional cost to cast this spell, you may sacrifice \
    any number of nonland permanents. This spell costs {1} less to cast for each permanent \
    sacrificed this way.\nWhenever this creature enters or attacks, put a blight counter on \
    it. Then for each blight counter on it, each opponent loses 4 life unless that player \
    sacrifices a nonland permanent of their choice or discards a card.";

/// CR 118.12a + CR 400.2 + CR 608.2h: Rottenmouth Viper attacks with a blight
/// counter on it, and Unsummon returns it to its owner's hand before its attack
/// trigger resolves. The trigger reads the counter from the Viper's last known
/// information and polls the opponent, parking itself and the attack event it
/// retained. The opponent's projection keeps that open choice, but neither the
/// parked poll nor its event pairs the Viper's public name with the card in the
/// hand.
#[test]
fn a_parked_unless_poll_of_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let viper = scenario
        .add_creature_from_oracle(P0, "Rottenmouth Viper", 6, 6, ROTTENMOUTH_VIPER)
        .with_subtypes(vec!["Elemental", "Snake"])
        .id();
    scenario.with_counter(viper, CounterType::Generic("blight".to_string()), 1);
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    scenario.with_cards_in_hand(P1, &["Island"]);
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(viper, AttackTarget::Player(P1))])
        .expect("Rottenmouth Viper attacks Player 1");
    top_entry_from(runner.state(), viper);
    runner.cast(unsummon).target_object(viper).commit();
    runner.resolve_top();
    for _ in 0..4 {
        if runner.state().pending_simultaneous_unless.is_some() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the attack trigger resolves");
    }
    let state = runner.state();
    assert_eq!(
        state.objects[&viper].zone,
        Zone::Hand,
        "reach guard: Rottenmouth Viper is in its owner's hand"
    );
    assert!(
        state
            .pending_simultaneous_unless
            .as_deref()
            .is_some_and(|poll| matches!(
                &poll.trigger_event,
                Some(GameEvent::AttackersDeclared { attacker_ids, .. })
                    if attacker_ids.contains(&viper)
            )),
        "reach guard: the poll parked the Viper's attack event, got {:?}",
        state.waiting_for
    );
    let prompt = |waiting_for: &WaitingFor| match waiting_for {
        WaitingFor::UnlessPaymentChooseCost { player, .. }
        | WaitingFor::UnlessPayment { player, .. } => Some(*player),
        _ => None,
    };
    assert_eq!(
        prompt(&state.waiting_for),
        Some(P1),
        "reach guard: Player 1 decides whether to pay, got {:?}",
        state.waiting_for
    );

    let projected = filter_state_for_viewer(state, P1);
    assert_eq!(
        prompt(&projected.waiting_for),
        Some(P1),
        "the opponent keeps the open payment choice"
    );
    assert!(
        projected
            .pending_simultaneous_unless
            .as_deref()
            .is_some_and(|poll| matches!(
                &poll.trigger_event,
                Some(GameEvent::AttackersDeclared { attacker_ids, .. })
                    if attacker_ids == &[ObjectId(0)]
            )),
        "the parked attack event stays public and names the Viper by no id"
    );
    assert_no_stack_link_to(state, P1, viper);
}

/// Sauron, the Dark Lord, verbatim Oracle text.
const SAURON_THE_DARK_LORD: &str = "Ward—Sacrifice a legendary artifact or legendary \
    creature.\nWhenever an opponent casts a spell, amass Orcs 1.\nWhenever an Army you \
    control deals combat damage to a player, the Ring tempts you.\nWhenever the Ring tempts \
    you, you may discard your hand. If you do, draw four cards.";

/// CR 118.12a + CR 400.2 + CR 702.21a: Player 1's Murder targets Sauron, the
/// Dark Lord, and Unsummon returns Sauron to its owner's hand in response to
/// its ward trigger. Player 1 chooses to pay the ward cost; the sacrifice prompt
/// keeps the targeting event the ward trigger fired on, and the opponent's
/// projection of that prompt pairs the public event, or Murder's target, with
/// no hidden card.
#[test]
fn a_ward_sacrifice_of_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sauron = scenario
        .add_creature_from_oracle(P0, "Sauron, the Dark Lord", 7, 6, SAURON_THE_DARK_LORD)
        .as_legendary()
        .with_subtypes(vec!["Avatar", "Horror"])
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    scenario
        .add_creature(P1, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary();
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("Player 0 passes priority");
    runner
        .act(GameAction::CastSpell {
            object_id: murder,
            card_id: runner.state().objects[&murder].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Player 1 casts Murder");
    for _ in 0..6 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(sauron)),
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { player: P1 } => GameAction::PassPriority,
            WaitingFor::Priority { player: P0 } => break,
            other => panic!("reach guard: the ward trigger goes on the stack, got {other:?}"),
        };
        runner.act(action).expect("Murder targets Sauron");
    }
    runner.cast(unsummon).target_object(sauron).commit();
    runner.resolve_top();
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::WardSacrificeChoice { .. } => break,
            WaitingFor::UnlessPayment { player: P1, .. } => GameAction::PayUnlessCost { pay: true },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("reach guard: the ward payment, got {other:?}"),
        };
        runner.act(action).expect("the ward trigger resolves");
    }
    let state = runner.state();
    assert_eq!(
        state.objects[&sauron].zone,
        Zone::Hand,
        "reach guard: Sauron is in its owner's hand"
    );
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::WardSacrificeChoice {
                player: P1,
                trigger_event: Some(GameEvent::BecomesTarget {
                    target: TargetRef::Object(target),
                    ..
                }),
                ..
            } if *target == sauron
        ),
        "reach guard: Player 1 sacrifices for the ward, which retained Murder targeting \
         Sauron, got {:?}",
        state.waiting_for
    );

    let projected = filter_state_for_viewer(state, P1);
    assert!(
        matches!(
            &projected.waiting_for,
            WaitingFor::WardSacrificeChoice {
                player: P1,
                trigger_event: Some(GameEvent::BecomesTarget {
                    target: TargetRef::Object(ObjectId(0)),
                    ..
                }),
                ..
            }
        ),
        "the opponent keeps the sacrifice choice and its targeting event, which names \
         Sauron by no id"
    );
    assert!(
        projected.stack.iter().any(|entry| entry.source_id == murder
            && matches!(
                entry.ability().map(|ability| ability.targets.as_slice()),
                Some([TargetRef::Object(ObjectId(0))])
            )),
        "Murder keeps its declared target, now a card no one but its owner can identify"
    );
    assert_no_stack_link_to(state, P1, sauron);
}

/// Reveillark, verbatim Oracle text.
const REVEILLARK: &str = "Flying\nWhen this creature leaves the battlefield, return up to two \
    target creature cards with power 2 or less from your graveyard to the battlefield.\nEvoke \
    {5}{W} (You may cast this spell for its evoke cost. If you do, it's sacrificed when it \
    enters.)";

/// CR 400.2 + CR 603.3d + CR 603.6c: Unsummon returns Reveillark to its
/// owner's hand, and its leaves-the-battlefield trigger is put on the stack
/// while its controller chooses targets among two creature cards in the
/// graveyard. The trigger being put on the stack keeps the definition it came
/// from, and the opponent's projection of it names Reveillark, now in the
/// hand, by no id.
#[test]
fn a_constructing_trigger_of_a_bounced_source_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let reveillark = scenario
        .add_creature_from_oracle(P0, "Reveillark", 4, 3, REVEILLARK)
        .with_subtypes(vec!["Elemental"])
        .id();
    scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    scenario.add_creature_to_graveyard(P0, "Elvish Visionary", 1, 1);
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(unsummon).target_object(reveillark).commit();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::TriggerTargetSelection { .. })
    });
    let state = runner.state();
    assert_eq!(
        state.objects[&reveillark].zone,
        Zone::Hand,
        "reach guard: Reveillark is in its owner's hand"
    );
    let origin_names = |state: &GameState, id: ObjectId| {
        state
            .pending_trigger
            .as_deref()
            .and_then(|pending| pending.may_trigger_origin.as_ref())
            .is_some_and(|origin| {
                matches!(
                    origin,
                    MayTriggerOrigin::Definition { definition_ref }
                        if definition_ref.source.object_id == id
                )
            })
    };
    assert!(
        origin_names(state, reveillark),
        "reach guard: the trigger being put on the stack keeps Reveillark's definition, \
         got {:?}",
        state.pending_trigger
    );

    let projected = filter_state_for_viewer(state, P1);
    assert!(
        origin_names(&projected, ObjectId(0)),
        "the opponent's copy keeps the definition and names its source by no id"
    );
    assert_no_stack_link_to(state, P1, reveillark);
}

/// Molting Harpy and Wild Cantor, verbatim Oracle text.
const MOLTING_HARPY: &str =
    "Flying\nAt the beginning of your upkeep, sacrifice this creature unless you pay {2}.";
const WILD_CANTOR: &str = "({R/G} can be paid with either {R} or {G}.)\nSacrifice this \
    creature: Add one mana of any color.";

/// CR 118.12a + CR 400.2 + CR 605.3a: Unsummon returns Molting Harpy to its
/// owner's hand before its upkeep trigger resolves, and the trigger still asks
/// its controller to pay {2} or sacrifice the Harpy. The resolving trigger
/// leaves its stack entry with that "unless" payment open, and paying with Wild Cantor's mana
/// ability parks the payment behind the Cantor's color choice. Both the open
/// and the parked payment hold the Harpy's ability, and the opponent's
/// projection of each names the Harpy, now in the hand, by no id.
#[test]
fn an_unless_payment_parked_behind_a_mana_ability_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let harpy = scenario
        .add_creature_from_oracle(P0, "Molting Harpy", 2, 1, MOLTING_HARPY)
        .with_subtypes(vec!["Harpy", "Mercenary"])
        .id();
    let cantor = scenario
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR)
        .with_subtypes(vec!["Human", "Druid"])
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    top_entry_from(runner.state(), harpy);
    runner.cast(unsummon).target_object(harpy).commit();
    runner.resolve_top();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::UnlessPayment { player: P0, .. })
    });
    assert!(
        runner.state().resolving_stack_entry.is_none(),
        "reach guard: the trigger left the stack with its payment still open"
    );
    assert_no_stack_link_to(runner.state(), P1, harpy);
    runner
        .act(GameAction::ActivateAbility {
            source_id: cantor,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Player 0 sacrifices Wild Cantor for mana");
    let state = runner.state();
    let parked_source = |waiting_for: &WaitingFor| match waiting_for {
        WaitingFor::ChooseManaColor {
            context: ManaChoiceContext::ManaAbility(pending),
            ..
        } => match &pending.resume {
            ManaAbilityResume::UnlessPayment { pending_effect, .. } => {
                Some(pending_effect.ability.source_id)
            }
            _ => None,
        },
        _ => None,
    };
    assert_eq!(
        (
            state.objects[&harpy].zone,
            parked_source(&state.waiting_for)
        ),
        (Zone::Hand, Some(harpy)),
        "reach guard: the Cantor's color choice parks the payment for the Harpy, now in \
         its owner's hand, got {:?}",
        state.waiting_for
    );

    let projected = filter_state_for_viewer(state, P1);
    assert_eq!(
        parked_source(&projected.waiting_for),
        Some(ObjectId(0)),
        "the opponent sees the parked payment, whose source it names by no id"
    );
    assert_no_stack_link_to(state, P1, harpy);
}

/// CR 400.2 + CR 702.6a: Bonesplitter's equip is on the stack, targeting
/// Grizzly Bears, when Unsummon returns the Bears to their owner's hand. The
/// equip and Bonesplitter stay public, but its declared target, now a card in
/// that hand, is linked by no id in the opponent's projection or stack row;
/// the Bears' owner still sees the target.
#[test]
fn an_equip_whose_target_was_bounced_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let bonesplitter = scenario
        .add_artifact_from_oracle(P0, "Bonesplitter", "")
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], BONESPLITTER)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let equip = GameAction::Equip {
        equipment_id: bonesplitter,
        target_id: bears,
    };
    runner.act(equip.clone()).expect("announce equip");
    if matches!(runner.state().waiting_for, WaitingFor::EquipTarget { .. }) {
        runner.act(equip).expect("choose the equip target");
    }
    finish_activation(&mut runner, None, &[], &[]);
    let entry = top_entry_from(runner.state(), bonesplitter);
    runner.cast(unsummon).target_object(bears).commit();
    runner.resolve_top();
    let state = runner.state();
    assert!(
        state.objects[&bears].zone == Zone::Hand
            && state.stack.back().is_some_and(|top| top.id == entry),
        "reach guard: the Bears are in their owner's hand with the equip on the stack"
    );

    let equip_ids = |viewer: PlayerId| {
        let projected = filter_state_for_viewer(state, viewer);
        let kind = projected
            .stack
            .iter()
            .find(|stacked| stacked.id == entry)
            .map(|stacked| stacked.kind.clone())
            .expect("the equip stays on the stack");
        match kind {
            StackEntryKind::KeywordAction {
                action:
                    KeywordAction::Equip {
                        equipment,
                        target_creature,
                    },
            } => (equipment.object_id, target_creature.object_id),
            other => panic!("reach guard: the equip, got {other:?}"),
        }
    };
    assert_eq!(equip_ids(P0), (bonesplitter, bears));
    assert_eq!(equip_ids(P1), (bonesplitter, ObjectId(0)));
    assert_no_stack_link_to(state, P1, bears);
}

/// Skullclamp and Llanowar Elves, verbatim Oracle text.
const SKULLCLAMP: &str =
    "Equipped creature gets +1/-1.\nWhenever equipped creature dies, draw two cards.\nEquip {1}";
const LLANOWAR_ELVES: &str = "{T}: Add {G}.";

/// CR 400.2 + CR 603.10a: Skullclamp equips Llanowar Elves, which die, and
/// Skullclamp's trigger waits on the stack when Disperse returns Skullclamp to
/// its owner's hand. The trigger keeps the public record of the Elves' death,
/// but neither the Elves' attachments nor their last known information names
/// Skullclamp, now a card in that hand, by id in the opponent's projection.
#[test]
fn a_death_record_names_no_bounced_equipment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.with_library_top(P0, &["Island"; 5]);
    let skullclamp = scenario
        .add_artifact_from_oracle(P0, "Skullclamp", "")
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], SKULLCLAMP)
        .id();
    let elves = scenario
        .add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES)
        .with_subtypes(vec!["Elf", "Druid"])
        .id();
    let disperse = scenario
        .add_spell_to_hand_from_oracle(P0, "Disperse", true, DISPERSE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let equip = GameAction::Equip {
        equipment_id: skullclamp,
        target_id: elves,
    };
    runner.act(equip.clone()).expect("announce equip");
    if matches!(runner.state().waiting_for, WaitingFor::EquipTarget { .. }) {
        runner.act(equip).expect("choose the equip target");
    }
    finish_activation(&mut runner, None, &[], &[]);
    for _ in 0..4 {
        if runner.state().stack.back().is_some_and(|entry| {
            entry.source_id == skullclamp
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the equip resolves");
    }
    let entry = top_entry_from(runner.state(), skullclamp);
    let death_names_skullclamp = |state: &GameState| {
        state.stack.iter().any(|stacked| {
            stacked.id == entry
                && matches!(
                    &stacked.kind,
                    StackEntryKind::TriggeredAbility {
                        trigger_event: Some(GameEvent::ZoneChanged { object_id, record, .. }),
                        ..
                    } if *object_id == elves
                        && record.attachments.iter().any(|a| a.object_id == skullclamp)
                )
        })
    };
    assert!(
        runner.state().objects[&elves].zone == Zone::Graveyard
            && death_names_skullclamp(runner.state()),
        "reach guard: Skullclamp's trigger retains the Elves' death with Skullclamp attached"
    );
    runner.cast(disperse).target_object(skullclamp).commit();
    runner.resolve_top();
    let state = runner.state();
    assert!(
        state.objects[&skullclamp].zone == Zone::Hand && death_names_skullclamp(state),
        "reach guard: Skullclamp is in its owner's hand with its trigger waiting"
    );

    assert!(death_names_skullclamp(&filter_state_for_viewer(state, P0)));
    assert!(!death_names_skullclamp(&filter_state_for_viewer(state, P1)));
    assert_no_stack_link_to(state, P1, skullclamp);
}

/// Narci, Fable Singer and The Eldest Reborn, verbatim Oracle text.
const NARCI_FABLE_SINGER: &str = "Lifelink\nWhenever you sacrifice an enchantment, draw a \
    card.\nWhenever the final chapter ability of a Saga you control resolves, each opponent \
    loses X life and you gain X life, where X is that Saga's mana value.";
const THE_ELDEST_REBORN: &str = "(As this Saga enters and after your draw step, add a lore \
    counter. Sacrifice after III.)\nI \u{2014} Each opponent sacrifices a creature or \
    planeswalker of their choice.\nII \u{2014} Each opponent discards a card.\nIII \u{2014} Put \
    target creature or planeswalker card from a graveyard onto the battlefield under your \
    control.";

/// CR 400.2 + CR 714.4: The Eldest Reborn's final chapter resolves, Narci's
/// trigger waits on the stack, and the Saga is sacrificed. Memory's Journey
/// then shuffles the Saga into its owner's library. Narci's trigger keeps the
/// chapter's public record, but names the Saga, now a library card, by no id in
/// the opponent's projection.
#[test]
fn a_saga_chapter_record_names_no_shuffled_saga() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 6]);
    scenario.with_library_top(P1, &["Forest"; 6]);
    let narci = scenario
        .add_creature(P0, "Narci, Fable Singer", 3, 3)
        .as_legendary()
        .with_subtypes(vec!["Human", "Bard"])
        .from_oracle_text(NARCI_FABLE_SINGER)
        .id();
    let saga = scenario
        .add_enchantment_from_oracle(P0, "The Eldest Reborn", "")
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(THE_ELDEST_REBORN)
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let journey = scenario
        .add_spell_to_hand_from_oracle(P0, "Memory's Journey", true, MEMORYS_JOURNEY)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&saga)
        .expect("the Saga is on the battlefield")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Lore, 2);
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    runner.advance_to_phase(Phase::PreCombatMain);
    let narci_chapter_entry = |state: &GameState| {
        state
            .stack
            .iter()
            .find(|stacked| {
                stacked.source_id == narci
                    && matches!(
                        &stacked.kind,
                        StackEntryKind::TriggeredAbility {
                            trigger_event: Some(GameEvent::SagaChapterAbilityResolved {
                                saga: context,
                                ..
                            }),
                            ..
                        } if context.identity.reference.object_id == saga
                    )
            })
            .map(|stacked| stacked.id)
    };
    let mut entry = None;
    for _ in 0..16 {
        let state = runner.state();
        if state.objects[&saga].zone == Zone::Graveyard
            && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
        {
            entry = narci_chapter_entry(state);
            if entry.is_some() {
                break;
            }
        }
        match state.waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(bears)),
                    })
                    .expect("chapter III targets the Bears");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the chapter resolves");
            }
            other => panic!("reach guard: the final chapter resolves, got {other:?}"),
        }
    }
    let entry = entry.expect("reach guard: Narci's trigger waits with the Saga sacrificed");
    runner
        .cast(journey)
        .target_player(P0)
        .target_object(saga)
        .commit();
    runner.resolve_top();
    let state = runner.state();
    assert!(
        state.objects[&saga].zone == Zone::Library && narci_chapter_entry(state) == Some(entry),
        "reach guard: the Saga is in its owner's library with Narci's trigger waiting"
    );

    assert_eq!(
        narci_chapter_entry(&filter_state_for_viewer(state, P1)),
        None,
        "the opponent's chapter record names no Saga"
    );
    assert!(
        filter_state_for_viewer(state, P1)
            .stack
            .iter()
            .any(|stacked| stacked.id == entry
                && matches!(
                    &stacked.kind,
                    StackEntryKind::TriggeredAbility {
                        trigger_event: Some(GameEvent::SagaChapterAbilityResolved {
                            saga: context,
                            ..
                        }),
                        ..
                    } if context.identity.reference.object_id == ObjectId(0)
                        && context.card_id == CardId(0)
                )),
        "the opponent's trigger keeps the public chapter record"
    );
    assert_no_stack_link_to(state, P1, saga);
}

/// Young Pyromancer and Remand, verbatim Oracle text.
const YOUNG_PYROMANCER: &str =
    "Whenever you cast an instant or sorcery spell, create a 1/1 red Elemental creature token.";
const REMAND: &str = "Counter target spell. If that spell is countered this way, put it into \
    its owner's hand instead of into that player's graveyard.\nDraw a card.";

/// CR 400.2 + CR 601.2i: Young Pyromancer's trigger for Opt waits on the stack
/// when Remand returns Opt to its owner's hand. The trigger keeps the public
/// record of the cast, but names Opt, now a card in that hand, neither by its
/// object id nor by the card id numbered with it in the opponent's projection.
#[test]
fn a_cast_record_names_no_remanded_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 4]);
    let pyromancer = scenario
        .add_creature_from_oracle(P0, "Young Pyromancer", 2, 1, YOUNG_PYROMANCER)
        .with_subtypes(vec!["Human", "Shaman"])
        .id();
    let opt = scenario
        .add_spell_to_hand_from_oracle(P0, "Opt", true, OPT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let remand = scenario
        .add_spell_to_hand_from_oracle(P0, "Remand", true, REMAND)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let opt_card = runner.state().objects[&opt].card_id;
    runner.cast(opt).commit();
    let entry = top_entry_from(runner.state(), pyromancer);
    let cast_names_opt = |state: &GameState| {
        state.stack.iter().any(|stacked| {
            stacked.id == entry
                && matches!(
                    &stacked.kind,
                    StackEntryKind::TriggeredAbility {
                        trigger_event: Some(GameEvent::SpellCast { card_id, .. }),
                        ..
                    } if *card_id == opt_card
                )
        })
    };
    assert!(
        cast_names_opt(runner.state()),
        "reach guard: Young Pyromancer's trigger retains Opt's cast"
    );
    // Remand is an instant too: its own Young Pyromancer trigger resolves
    // first, then Remand.
    runner.cast(remand).target_object(opt).commit();
    runner.resolve_top();
    runner.resolve_top();
    let state = runner.state();
    assert!(
        state.objects[&opt].zone == Zone::Hand && cast_names_opt(state),
        "reach guard: Opt is in its owner's hand with the trigger waiting"
    );

    assert!(cast_names_opt(&filter_state_for_viewer(state, P0)));
    let opponent = filter_state_for_viewer(state, P1);
    assert!(!cast_names_opt(&opponent));
    assert!(
        opponent.stack.iter().any(|stacked| stacked.id == entry
            && matches!(
                &stacked.kind,
                StackEntryKind::TriggeredAbility {
                    trigger_event: Some(GameEvent::SpellCast { card_id, object_id, .. }),
                    ..
                } if *card_id == CardId(0) && *object_id == ObjectId(0)
            )),
        "the opponent's trigger keeps the public cast record"
    );
    assert_no_stack_link_to(state, P1, opt);
}

/// Archmage Emeritus, Twincast and Counterspell, verbatim Oracle text.
const ARCHMAGE_EMERITUS: &str =
    "Magecraft \u{2014} Whenever you cast or copy an instant or sorcery spell, draw a card.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const COUNTERSPELL: &str = "Counter target spell.";

/// Passes priority until `entry` has left the stack.
fn resolve_entry(runner: &mut GameRunner, entry: ObjectId) {
    for _ in 0..8 {
        if !runner
            .state()
            .stack
            .iter()
            .any(|stacked| stacked.id == entry)
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the stack resolves");
    }
    panic!(
        "reach guard: {entry:?} resolves, got {:?}",
        runner.state().waiting_for
    );
}

/// Resolves the top of the stack.
fn resolve_top_entry(runner: &mut GameRunner) {
    let top = runner
        .state()
        .stack
        .back()
        .map(|stacked| stacked.id)
        .expect("reach guard: the stack holds an entry");
    resolve_entry(runner, top);
}

/// CR 400.2 + CR 707.10: Twincast copies Opt and a second Twincast copies that
/// copy. Archmage Emeritus's trigger for the second copy waits on the stack
/// while two Counterspells counter both copies and Remand returns Opt to its
/// owner's hand. The second copy carries Opt's card id though it copied the
/// first copy; the trigger keeps the public record of the copy, but names Opt,
/// now a card in that hand, by no card id in the opponent's projection.
#[test]
fn a_copy_of_a_copy_record_names_no_remanded_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 20]);
    let emeritus = scenario
        .add_creature_from_oracle(P0, "Archmage Emeritus", 2, 2, ARCHMAGE_EMERITUS)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let mut instant = |name: &str, text: &str| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(ManaCost::generic(0))
            .id()
    };
    let opt = instant("Opt", OPT);
    let first_twincast = instant("Twincast", TWINCAST);
    let second_twincast = instant("Twincast", TWINCAST);
    let first_counterspell = instant("Counterspell", COUNTERSPELL);
    let second_counterspell = instant("Counterspell", COUNTERSPELL);
    let remand = instant("Remand", REMAND);
    let mut runner = scenario.build();
    let opt_card = runner.state().objects[&opt].card_id;
    // Each instant cast or copied puts a Magecraft trigger on top of it.
    runner.cast(opt).commit();
    resolve_top_entry(&mut runner);
    runner.cast(first_twincast).target_object(opt).commit();
    resolve_top_entry(&mut runner);
    resolve_entry(&mut runner, first_twincast);
    resolve_top_entry(&mut runner);
    let first_copy = runner
        .state()
        .stack
        .back()
        .map(|stacked| stacked.id)
        .expect("reach guard: the first copy is on the stack");
    runner
        .cast(second_twincast)
        .target_object(first_copy)
        .commit();
    resolve_top_entry(&mut runner);
    resolve_entry(&mut runner, second_twincast);
    let entry = top_entry_from(runner.state(), emeritus);
    let copy_record = |state: &GameState| {
        state.stack.iter().find_map(|stacked| match &stacked.kind {
            StackEntryKind::TriggeredAbility {
                trigger_event:
                    Some(GameEvent::SpellCopied {
                        card_id,
                        original_id,
                        ..
                    }),
                ..
            } if stacked.id == entry => Some((*card_id, *original_id)),
            _ => None,
        })
    };
    assert_eq!(
        copy_record(runner.state()),
        Some((opt_card, first_copy)),
        "reach guard: the trigger retains the copy of the first copy, with Opt's card id"
    );
    let second_copy = runner.state().stack[runner.state().stack.len() - 2].id;
    for (counterspell, copy) in [
        (first_counterspell, second_copy),
        (second_counterspell, first_copy),
    ] {
        runner.cast(counterspell).target_object(copy).commit();
        resolve_top_entry(&mut runner);
        resolve_entry(&mut runner, counterspell);
    }
    runner.cast(remand).target_object(opt).commit();
    resolve_top_entry(&mut runner);
    resolve_entry(&mut runner, remand);
    let state = runner.state();
    assert!(
        state.objects[&opt].zone == Zone::Hand
            && copy_record(state) == Some((opt_card, first_copy)),
        "reach guard: Opt is in its owner's hand with the trigger waiting"
    );

    assert_eq!(
        copy_record(&filter_state_for_viewer(state, P0)),
        Some((opt_card, first_copy))
    );
    assert_eq!(
        copy_record(&filter_state_for_viewer(state, P1)),
        Some((CardId(0), first_copy)),
        "the opponent keeps the public copy record, naming Opt by no card id"
    );
    assert_no_stack_link_to(state, P1, opt);
}

/// CR 400.2 + CR 707.10: Twincast copies Opt, and Remand returns Opt to its
/// owner's hand while the copy waits on the stack. The copy is a public spell
/// the opponent still reads in full, but it was numbered with Opt's card id;
/// in the opponent's projection neither the copy nor its stack entry carries
/// that card id, which would pair the copy's public characteristics with the
/// card in the hand.
#[test]
fn a_live_copy_of_a_remanded_spell_names_no_hidden_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 4]);
    let mut instant = |name: &str, text: &str| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(ManaCost::generic(0))
            .id()
    };
    let opt = instant("Opt", OPT);
    let twincast = instant("Twincast", TWINCAST);
    let remand = instant("Remand", REMAND);
    let mut runner = scenario.build();
    let opt_card = runner.state().objects[&opt].card_id;
    runner.cast(opt).commit();
    runner.cast(twincast).target_object(opt).commit();
    resolve_entry(&mut runner, twincast);
    let copy = runner
        .state()
        .stack
        .back()
        .map(|stacked| stacked.id)
        .filter(|id| *id != opt)
        .expect("reach guard: Twincast's copy of Opt is on the stack");
    runner.cast(remand).target_object(opt).commit();
    resolve_entry(&mut runner, remand);
    let copy_card_ids = |state: &GameState| {
        let entry_card = state
            .stack
            .iter()
            .find(|stacked| stacked.id == copy)
            .and_then(|stacked| match &stacked.kind {
                StackEntryKind::Spell { card_id, .. } => Some(*card_id),
                StackEntryKind::ActivatedAbility { .. }
                | StackEntryKind::TriggeredAbility { .. }
                | StackEntryKind::KeywordAction { .. }
                | StackEntryKind::CombatDamage { .. } => None,
            });
        (state.objects[&copy].card_id, entry_card)
    };
    let state = runner.state();
    assert!(
        state.objects[&opt].zone == Zone::Hand
            && state.stack.len() == 1
            && copy_card_ids(state) == (opt_card, Some(opt_card)),
        "reach guard: Opt is in its owner's hand and its copy, numbered with Opt's card id, \
         waits on the stack"
    );

    assert_eq!(
        copy_card_ids(&filter_state_for_viewer(state, P0)),
        (opt_card, Some(opt_card)),
        "Opt's owner still reads the copy's card id"
    );
    let opponent = filter_state_for_viewer(state, P1);
    assert_eq!(
        copy_card_ids(&opponent),
        (CardId(0), Some(CardId(0))),
        "the opponent's copy and its stack entry carry no card id"
    );
    let (copied, projected) = (&state.objects[&copy], &opponent.objects[&copy]);
    assert_eq!(projected.name, "Opt");
    assert_eq!(
        (
            &projected.name,
            &projected.mana_cost,
            &projected.abilities,
            &projected.printed_ref,
            projected.zone,
        ),
        (
            &copied.name,
            &copied.mana_cost,
            &copied.abilities,
            &copied.printed_ref,
            Zone::Stack,
        ),
        "the copy keeps its public characteristics"
    );
    let ability_of = |state: &GameState| {
        state
            .stack
            .iter()
            .find(|stacked| stacked.id == copy)
            .and_then(|stacked| stacked.ability().cloned())
    };
    assert!(
        ability_of(state).is_some() && ability_of(&opponent) == ability_of(state),
        "the copy's spell ability stays public"
    );
    assert_eq!(
        viewer_stack_row(state, P1, copy),
        viewer_stack_row(state, P0, copy),
        "both players read the same stack row for the copy"
    );
    assert_eq!(viewer_stack_row(state, P1, copy).source_name, "Opt");
    let copy_links = object_id_links(
        &serde_json::to_value(projected).expect("the copy serializes"),
        opt,
    );
    assert!(
        copy_links.is_empty(),
        "the opponent's copy names Opt at {copy_links:?}"
    );
    assert_no_stack_link_to(state, P1, opt);
}

/// Koh, the Face Stealer, Pull from Eternity and Reanimate, verbatim Oracle
/// text.
const KOH_THE_FACE_STEALER: &str = "When Koh enters, exile up to one other target creature.\n\
    Whenever another nontoken creature dies, you may exile it.\nPay 1 life: Choose a creature \
    card exiled with Koh.\nKoh has all activated and triggered abilities of the last chosen card.";
const PULL_FROM_ETERNITY: &str = "Put target face-up exiled card into its owner's graveyard.";
const REANIMATE: &str = "Put target creature card from a graveyard onto the battlefield under \
    your control. You lose life equal to that card's mana value.";

/// CR 400.2 + CR 602.2b + CR 607.2d: Koh, the Face Stealer exiles Viscera
/// Seer and chooses it. Pull from Eternity and Reanimate return the Seer to
/// the battlefield, the Seer sacrifices Koh to scry, and Unsummon returns the
/// Seer to its owner's hand while the scry waits on the stack. The scry
/// records Koh as the creature it sacrificed, with Koh's last known
/// information, which names the Seer as the card Koh chose. The opponent
/// keeps that public record of Koh, but no chosen card in it names the Seer
/// now in the hand.
#[test]
fn a_sacrificed_creatures_chosen_card_names_no_bounced_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 4]);
    let koh = scenario
        .add_creature_to_hand_from_oracle(P0, "Koh, the Face Stealer", 6, 6, KOH_THE_FACE_STEALER)
        .as_legendary()
        .with_subtypes(vec!["Shapeshifter", "Spirit"])
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let seer = scenario
        .add_creature_from_oracle(P0, "Viscera Seer", 1, 1, VISCERA_SEER)
        .with_subtypes(vec!["Vampire", "Wizard"])
        .id();
    let pull = scenario
        .add_spell_to_hand_from_oracle(P0, "Pull from Eternity", true, PULL_FROM_ETERNITY)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let reanimate = scenario
        .add_spell_to_hand_from_oracle(P0, "Reanimate", false, REANIMATE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(koh).commit();
    resolve_entry(&mut runner, koh);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "reach guard: Koh's enters trigger chooses its target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(seer)),
        })
        .expect("Koh's enters trigger targets Viscera Seer");
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&seer].zone,
        Zone::Exile,
        "reach guard: Koh exiled Viscera Seer"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: koh,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Koh activates its choice");
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "reach guard: Koh's ability chooses a card exiled with Koh, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![seer] })
        .expect("Koh chooses Viscera Seer");
    let chose_seer = |chosen: &[ChosenAttribute]| {
        chosen.iter().any(
            |attribute| matches!(attribute, ChosenAttribute::Card(card) if card.object_id == seer),
        )
    };
    assert!(
        chose_seer(&runner.state().objects[&koh].chosen_attributes),
        "reach guard: Koh chose Viscera Seer, {:?}",
        runner.state().waiting_for
    );
    runner.cast(pull).target_object(seer).commit();
    runner.resolve_top();
    runner.cast(reanimate).target_object(seer).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&seer].zone,
        Zone::Battlefield,
        "reach guard: Reanimate returned Viscera Seer"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Viscera Seer activates");
    finish_activation(&mut runner, None, &[], &[koh]);
    let entry = top_entry_from(runner.state(), seer);
    runner.cast(unsummon).target_object(seer).commit();
    runner.resolve_top();
    let koh_records = |state: &GameState| -> Vec<(ObjectId, String, Vec<ChosenAttribute>)> {
        let ability = state
            .stack
            .iter()
            .find(|stacked| stacked.id == entry)
            .and_then(|stacked| stacked.ability())
            .expect("the scry waits on the stack");
        ability
            .cost_paid_object
            .iter()
            .chain(
                ability
                    .cost_paid_objects
                    .iter()
                    .filter_map(|record| match record {
                        CostPaidObjectRecord::Captured(snapshot) => Some(snapshot),
                        CostPaidObjectRecord::MembershipOnly(_) => None,
                    }),
            )
            .filter(|snapshot| snapshot.lki.name == "Koh, the Face Stealer")
            .map(|snapshot| {
                (
                    snapshot.object_id,
                    snapshot.lki.name.clone(),
                    snapshot.lki.chosen_attributes.clone(),
                )
            })
            .collect()
    };
    let state = runner.state();
    let records = koh_records(state);
    assert!(
        state.objects[&seer].zone == Zone::Hand
            && state.objects[&koh].zone == Zone::Graveyard
            && !records.is_empty()
            && records
                .iter()
                .all(|(id, _, chosen)| *id == koh && chose_seer(chosen)),
        "reach guard: the Seer is in its owner's hand, and the scry records Koh's last known \
         information naming the Seer as its chosen card: {records:?}"
    );

    assert_eq!(koh_records(&filter_state_for_viewer(state, P0)), records);
    let opponent = koh_records(&filter_state_for_viewer(state, P1));
    assert_eq!(opponent.len(), records.len());
    for ((id, name, chosen), (_, _, authoritative)) in opponent.iter().zip(&records) {
        assert_eq!(
            (*id, name.as_str()),
            (koh, "Koh, the Face Stealer"),
            "the opponent keeps Koh's public record"
        );
        assert_eq!(chosen.len(), authoritative.len());
        assert!(
            chosen.iter().any(|attribute| matches!(
                attribute,
                ChosenAttribute::Card(card) if card.object_id == ObjectId(0)
            )) && !chose_seer(chosen),
            "Koh's chosen card names no card in the hand: {chosen:?}"
        );
    }
    assert_no_stack_link_to(state, P1, seer);
}

/// Welcoming Vampire and Eerie Ultimatum, verbatim Oracle text.
const WELCOMING_VAMPIRE: &str = "Flying\nWhenever one or more other creatures you control with \
    power 2 or less enter, draw a card. This ability triggers only once each turn.";
const EERIE_ULTIMATUM: &str = "Return any number of permanent cards with different names from \
    your graveyard to the battlefield.";

/// CR 400.2 + CR 603.6a: Eerie Ultimatum returns Gravedigger and Grizzly
/// Bears together, and Welcoming Vampire's trigger keeps both enters events
/// as one batch. Unsummon returns Gravedigger to its owner's hand while the
/// trigger waits. The opponent's batch keeps Grizzly Bears's enters event and
/// the Gravedigger's public record, but names Gravedigger by no id nor
/// locates its journal entry.
#[test]
fn a_trigger_event_batch_names_no_bounced_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 4]);
    let vampire = scenario
        .add_creature_from_oracle(P0, "Welcoming Vampire", 2, 3, WELCOMING_VAMPIRE)
        .with_subtypes(vec!["Vampire"])
        .id();
    let gravedigger = scenario
        .add_creature_to_graveyard(P0, "Gravedigger", 2, 2)
        .from_oracle_text(GRAVEDIGGER)
        .with_subtypes(vec!["Zombie"])
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let eerie = scenario
        .add_spell_to_hand_from_oracle(P0, "Eerie Ultimatum", false, EERIE_ULTIMATUM)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(eerie).commit();
    runner.resolve_top();
    runner
        .act(GameAction::SelectCards {
            cards: vec![gravedigger, bears],
        })
        .expect("Eerie Ultimatum returns Gravedigger and Grizzly Bears");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }),
        "reach guard: Welcoming Vampire's and Gravedigger's enters triggers wait to be \
         ordered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("Player 0 orders the enters triggers");
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|stacked| stacked.source_id == vampire)
        .map(|stacked| stacked.id)
        .expect("reach guard: Welcoming Vampire's trigger is on the stack");
    let entered = |events: &[GameEvent]| -> Vec<ObjectId> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Battlefield,
                    ..
                } => Some(*object_id),
                _ => None,
            })
            .collect()
    };
    let batch_entries = |state: &GameState| {
        state
            .stack_trigger_event_batches
            .get(&entry)
            .map(|events| entered(events))
    };
    let mut both = vec![gravedigger, bears];
    both.sort();
    let sorted = |mut ids: Vec<ObjectId>| {
        ids.sort();
        ids
    };
    assert_eq!(
        batch_entries(runner.state()).map(sorted),
        Some(both.clone()),
        "reach guard: the trigger's batch holds both enters events"
    );
    runner.cast(unsummon).target_object(gravedigger).commit();
    resolve_entry(&mut runner, unsummon);
    let state = runner.state();
    assert!(
        state.objects[&gravedigger].zone == Zone::Hand
            && batch_entries(state).map(sorted) == Some(both.clone()),
        "reach guard: Gravedigger is in its owner's hand and the batch still names it"
    );

    assert_eq!(
        batch_entries(&filter_state_for_viewer(state, P0)).map(sorted),
        Some(both)
    );
    assert_eq!(
        batch_entries(&filter_state_for_viewer(state, P1)).map(sorted),
        Some(sorted(vec![ObjectId(0), bears])),
        "the opponent's batch keeps both enters events, naming only Grizzly Bears"
    );
    let row = viewer_stack_row(state, P1, entry);
    assert_eq!(row.source_name, "Welcoming Vampire");
    assert_no_stack_link_to(state, P1, gravedigger);
}

/// The paths at which `viewer`'s projected zone-change journal names `hidden`
/// from a record of another object.
fn public_journal_links_to(state: &GameState, viewer: PlayerId, hidden: ObjectId) -> Vec<String> {
    let projected = filter_state_for_viewer(state, viewer);
    projected
        .zone_changes_this_turn
        .iter()
        .filter(|record| record.object_id != hidden)
        .flat_map(|record| {
            object_id_links(
                &serde_json::to_value(record).expect("a journal record serializes"),
                hidden,
            )
            .into_iter()
            .map(move |link| format!("{:?}{link}", record.object_id))
        })
        .collect()
}

/// The card ids the journal latched for `object` as the source context of
/// each of its zone changes.
fn journal_context_card_ids(state: &GameState, object: ObjectId) -> Vec<CardId> {
    state
        .zone_changes_this_turn
        .iter()
        .filter(|record| record.object_id == object)
        .filter_map(|record| record.trigger_source_context.as_ref())
        .map(|context| context.card_id)
        .collect()
}

/// Mizzix's Mastery, verbatim Oracle text.
const MIZZIXS_MASTERY: &str = "Exile target card that's an instant or sorcery from your \
    graveyard. For each card exiled this way, copy it, and you may cast the copy without paying \
    its mana cost. Exile Mizzix's Mastery.\nOverload {5}{R}{R}{R} (You may cast this spell for \
    its overload cost. If you do, change \"target\" in its text to \"each.\")";

/// CR 400.2 + CR 707.12 + CR 701.6a: Mizzix's Mastery exiles Opt from its
/// owner's graveyard and casts a copy of it, and Counterspell counters the
/// copy. The cast copy leaves the stack as a departed spell and a zone change
/// in the journal, each numbered with Opt's card id. Pull from Eternity and
/// Memory's Journey then shuffle Opt into its owner's library. The opponent
/// keeps both public records of the copy, but neither carries the card id of
/// Opt, now a card in the library.
#[test]
fn a_countered_cast_copy_names_no_card_shuffled_away() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 4]);
    let opt = scenario
        .add_spell_to_graveyard(P0, "Opt", true)
        .from_oracle_text(OPT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mizzix = scenario
        .add_spell_to_hand(P0, "Mizzix's Mastery", false)
        .from_oracle_text_with_keywords(&["Overload"], MIZZIXS_MASTERY)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut instant = |name: &str, text: &str| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(ManaCost::generic(0))
            .id()
    };
    let counterspell = instant("Counterspell", COUNTERSPELL);
    let pull = instant("Pull from Eternity", PULL_FROM_ETERNITY);
    let journey = instant("Memory's Journey", MEMORYS_JOURNEY);
    let mut runner = scenario.build();
    let opt_card = runner.state().objects[&opt].card_id;
    runner.cast(mizzix).target_object(opt).commit();
    pass_until(&mut runner, 4, |waiting_for| {
        matches!(waiting_for, WaitingFor::ChooseFromZoneChoice { .. })
    });
    runner
        .act(GameAction::SelectCards { cards: vec![opt] })
        .expect("Mizzix's Mastery casts the copy of Opt");
    let copy = runner
        .state()
        .stack
        .back()
        .filter(|stacked| stacked.id != opt && stacked.id != mizzix)
        .map(|stacked| stacked.id)
        .expect("reach guard: the cast copy of Opt is on the stack");
    runner.cast(counterspell).target_object(copy).commit();
    resolve_entry(&mut runner, counterspell);
    runner.cast(pull).target_object(opt).commit();
    resolve_entry(&mut runner, pull);
    runner
        .cast(journey)
        .target_player(P0)
        .target_object(opt)
        .commit();
    resolve_entry(&mut runner, journey);
    let departed_card_ids = |state: &GameState| -> Vec<(CardId, Option<CardId>, String)> {
        state
            .departed_stack_spells
            .get(&copy)
            .into_iter()
            .flat_map(|incarnations| incarnations.values())
            .map(|departed| {
                let entry_card = match &departed.entry.kind {
                    StackEntryKind::Spell { card_id, .. } => Some(*card_id),
                    StackEntryKind::ActivatedAbility { .. }
                    | StackEntryKind::TriggeredAbility { .. }
                    | StackEntryKind::KeywordAction { .. }
                    | StackEntryKind::CombatDamage { .. } => None,
                };
                (
                    departed.object.card_id,
                    entry_card,
                    departed.object.name.clone(),
                )
            })
            .collect()
    };
    let state = runner.state();
    let departed = departed_card_ids(state);
    let journal = journal_context_card_ids(state, copy);
    assert!(
        state.objects[&opt].zone == Zone::Library
            && state.stack.is_empty()
            && !departed.is_empty()
            && departed
                .iter()
                .all(|record| *record == (opt_card, Some(opt_card), "Opt".to_string()))
            && !journal.is_empty()
            && journal.iter().all(|card| *card == opt_card),
        "reach guard: Opt is in its owner's library, and the countered copy's departed spell \
         and journal records carry Opt's card id: {departed:?} {journal:?}"
    );

    let opponent = filter_state_for_viewer(state, P1);
    assert_eq!(
        departed_card_ids(&opponent),
        vec![(CardId(0), Some(CardId(0)), "Opt".to_string()); departed.len()],
        "the opponent keeps the departed copy, named Opt, with no card id"
    );
    assert_eq!(
        journal_context_card_ids(&opponent, copy),
        vec![CardId(0); journal.len()],
        "the opponent keeps the copy's journal records, with no card id"
    );
    let departed_links = object_id_links(
        &serde_json::to_value(&opponent.departed_stack_spells).expect("departed spells serialize"),
        opt,
    );
    assert!(
        departed_links.is_empty(),
        "the opponent's departed spells name Opt at {departed_links:?}"
    );
    let journal_links = public_journal_links_to(state, P1, opt);
    assert!(
        journal_links.is_empty(),
        "the opponent's journal names Opt at {journal_links:?}"
    );
}

/// Double Major, verbatim Oracle text.
const DOUBLE_MAJOR: &str = "Copy target creature spell you control, except it isn't legendary \
    if the spell is legendary. (A copy of a creature spell becomes a token.)";

/// CR 400.2 + CR 707.10 + CR 111.13 + CR 603.3d: Double Major copies
/// Gravedigger, Remand returns Gravedigger to its owner's hand, and the copy
/// resolves into a token numbered with Gravedigger's card id. The token's
/// enters trigger latches that card id as its source's while it chooses its
/// target and while it waits on the stack, and the token's entry latches it
/// in the journal. The opponent reads the token and its trigger as
/// Gravedigger's, but none of them carries the card id of the Gravedigger
/// now in the hand.
#[test]
fn a_copy_tokens_trigger_names_no_remanded_card() {
    let (mut scenario, gravedigger, _) = gravedigger_scenario();
    scenario.with_library_top(P0, &["Island"; 4]);
    // A second creature card, so the token's trigger stops to choose its target.
    scenario.add_creature_to_graveyard(P0, "Llanowar Elves", 1, 1);
    let double_major = scenario
        .add_spell_to_hand_from_oracle(P0, "Double Major", true, DOUBLE_MAJOR)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let remand = scenario
        .add_spell_to_hand_from_oracle(P0, "Remand", true, REMAND)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let gravedigger_card = runner.state().objects[&gravedigger].card_id;
    runner.cast(gravedigger).commit();
    runner
        .cast(double_major)
        .target_object(gravedigger)
        .commit();
    resolve_entry(&mut runner, double_major);
    let token = runner
        .state()
        .stack
        .back()
        .map(|stacked| stacked.id)
        .filter(|id| *id != gravedigger)
        .expect("reach guard: Double Major's copy of Gravedigger is on the stack");
    runner.cast(remand).target_object(gravedigger).commit();
    resolve_entry(&mut runner, remand);
    resolve_entry(&mut runner, token);
    let pending_card = |state: &GameState| {
        state
            .pending_trigger
            .as_ref()
            .and_then(|pending| pending.ability.trigger_source.as_ref())
            .map(|context| context.card_id)
    };
    let state = runner.state();
    assert!(
        state.objects[&gravedigger].zone == Zone::Hand
            && state.objects[&token].zone == Zone::Battlefield
            && state.objects[&token].card_id == gravedigger_card
            && matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. })
            && pending_card(state) == Some(gravedigger_card),
        "reach guard: Gravedigger is in its owner's hand, and the token's enters trigger, \
         latched with Gravedigger's card id, chooses its target: {:?}",
        state.waiting_for
    );
    assert_eq!(
        pending_card(&filter_state_for_viewer(state, P0)),
        Some(gravedigger_card)
    );
    let opponent = filter_state_for_viewer(state, P1);
    assert_eq!(
        (opponent.objects[&token].card_id, pending_card(&opponent)),
        (CardId(0), Some(CardId(0))),
        "the opponent's token and its choosing trigger carry no card id"
    );
    assert_eq!(opponent.objects[&token].name, "Gravedigger");
    assert_no_stack_link_to(state, P1, gravedigger);

    runner
        .choose_first_legal_target()
        .expect("the token's trigger targets a creature card");
    let entry = top_entry_from(runner.state(), token);
    let stacked_card = |state: &GameState| {
        state
            .stack
            .iter()
            .find(|stacked| stacked.id == entry)
            .and_then(|stacked| stacked.ability())
            .and_then(|ability| ability.trigger_source.as_ref())
            .map(|context| context.card_id)
    };
    let state = runner.state();
    let journal = journal_context_card_ids(state, token);
    assert!(
        stacked_card(state) == Some(gravedigger_card)
            && !journal.is_empty()
            && journal.iter().all(|card| *card == gravedigger_card),
        "reach guard: the waiting trigger and the token's journal records carry \
         Gravedigger's card id: {journal:?}"
    );
    let owner = filter_state_for_viewer(state, P0);
    assert_eq!(stacked_card(&owner), Some(gravedigger_card));
    assert_eq!(journal_context_card_ids(&owner, token), journal);
    let opponent = filter_state_for_viewer(state, P1);
    assert_eq!(stacked_card(&opponent), Some(CardId(0)));
    assert_eq!(
        journal_context_card_ids(&opponent, token),
        vec![CardId(0); journal.len()],
        "the opponent keeps the token's journal records, with no card id"
    );
    assert_eq!(
        viewer_stack_row(state, P1, entry).source_name,
        "Gravedigger"
    );
    let journal_links = public_journal_links_to(state, P1, gravedigger);
    assert!(
        journal_links.is_empty(),
        "the opponent's journal names Gravedigger at {journal_links:?}"
    );
    assert_no_stack_link_to(state, P1, gravedigger);
}
