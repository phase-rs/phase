//! CR 707.9a: a copy exception whose "has" grant list names "this ability" next
//! to other members — "except it has flying and this ability" — makes the
//! ability that contains the copy effect part of the copy's copiable values,
//! along with the granted keywords ("This ability becomes part of the copiable
//! values for the copy, along with any other abilities that were copied.").
//!
//! The class (verbatim Oracle text):
//!
//! - Likeness Looter: "{X}: This creature becomes a copy of target creature card
//!   in your graveyard with mana value X, except it has flying and this ability.
//!   Activate only as a sorcery."
//! - Hulkling, Young Avenger: "Whenever you cast a noncreature spell, Hulkling
//!   becomes a copy of up to one other target creature until end of turn, except
//!   his name is Hulkling, Young Avenger, he's 4/4, and he has flying and this
//!   ability."
//! - Kimahri, Valiant Guardian: "Ronso Rage — At the beginning of combat on your
//!   turn, put a +1/+1 counter on Kimahri and tap target creature an opponent
//!   controls. Then you may have Kimahri become a copy of that creature, except
//!   its name is Kimahri, Valiant Guardian and it has vigilance and this
//!   ability."
//! - Lazav, Dimir Mastermind: "Whenever a creature card is put into an
//!   opponent's graveyard from anywhere, you may have Lazav become a copy of that
//!   card, except its name is Lazav, Dimir Mastermind, it's legendary in addition
//!   to its other types, and it has hexproof and this ability."
//! - Dimir Doppelganger: "{1}{U}{B}: Exile target creature card from a
//!   graveyard. This creature becomes a copy of that card, except it has this
//!   ability." (the copy effect sits in a sub-ability of the activation)
//!
//! "This ability" is the resolving ability itself: the stack object "has the
//! text of the ability that created it" (CR 602.2a) and exists independently of
//! its source (CR 113.7a). So a copy of a copy keeps it — Clone of a
//! Looter-copy, Clone of a Hulkling-copy, Clone of a Lazav-copy, Clone of a
//! Doppelganger-copy, a token copy (CR 707.2: copiable values "as modified by
//! other copy effects") — and so does a permanent that has the ability through
//! a layer-6 grant (Experiment Kraj: "Experiment Kraj has all activated
//! abilities of each other creature with a +1/+1 counter on it."; Locus of
//! Enlightenment: "Locus of Enlightenment has each activated ability of the
//! exiled cards used to craft it. You may activate each of those abilities only
//! once each turn."). The copy keeps the ability's text, not the grant and not
//! a use restriction that applies "only to that ability as acquired from that
//! object" (CR 602.5c). Removing or stripping the granting donor in response
//! does not remove it either (CR 113.7a).
//!
//! CR 113.2c: "this ability" is an instance of its own even when the copied
//! values already hold an equal one — Hulkling copying another Hulkling has two
//! cast triggers, each with its own target; Likeness Looter copying a Likeness
//! Looter card has two {X} abilities.
//!
//! CR 707.2: the copy takes only the copiable values of the original plus the
//! listed exceptions — so Likeness Looter keeps its {X} ability but not its {T}
//! loot ability. CR 602.5d: the retained {X} ability keeps its "Activate only as
//! a sorcery" restriction. The class cards are built from their live Oracle text
//! (not the card-data fixture) so these tests read the parser under test; the
//! partner cards come from the card-data fixture. Every flow runs through public
//! actions: the scenario runner's cast / activation builders for ordinary flow,
//! and one explicit step for each prompt a test observes.

use engine::ai_support::legal_actions_for_viewer;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::game_object::{DisplaySource, ObjectIncarnationRefExt};
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::token_presets::known_token_preset_by_id;
use engine::types::ability::{
    AbilityDefinition, AbilityProvenance, ActivationRestriction, AnnouncedThisAbility,
    CharacteristicSetRef, ContinuousModification, ControllerRef, Effect, ResolvedAbility,
    StaticDefinition, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AbilityUsageKey, CastPaymentMode, ExileLink, ExileLinkKind, GameState, PersistedGameState,
    PersistedRestoreError, PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{ActivationExemption, CostModifyMode, StaticMode};
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::{install_synthetic_card_db, shared_card_db};

const LIKENESS_ORACLE: &str = "Flying\n{T}: Draw a card, then discard a card.\n{X}: This creature becomes a copy of target creature card in your graveyard with mana value X, except it has flying and this ability. Activate only as a sorcery.";

const HULKLING_ORACLE: &str = "Flying\nWhenever you cast a noncreature spell, Hulkling becomes a copy of up to one other target creature until end of turn, except his name is Hulkling, Young Avenger, he's 4/4, and he has flying and this ability.";

const KIMAHRI_ORACLE: &str = "Vigilance\nRonso Rage — At the beginning of combat on your turn, put a +1/+1 counter on Kimahri and tap target creature an opponent controls. Then you may have Kimahri become a copy of that creature, except its name is Kimahri, Valiant Guardian and it has vigilance and this ability.";

const LAZAV_ORACLE: &str = "Hexproof\nWhenever a creature card is put into an opponent's graveyard from anywhere, you may have Lazav become a copy of that card, except its name is Lazav, Dimir Mastermind, it's legendary in addition to its other types, and it has hexproof and this ability.";

const DOPPELGANGER_ORACLE: &str = "{1}{U}{B}: Exile target creature card from a graveyard. This creature becomes a copy of that card, except it has this ability.";

// ---------------------------------------------------------------------------
// Board helpers (setup and observation only — no prompt answering)
// ---------------------------------------------------------------------------

/// Place a printed card from the card-data fixture.
fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("the copy-exception class tests need the card-data fixture"),
    )
}

fn pool(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

/// Likeness Looter, built from its Oracle text, on `player`'s battlefield.
fn add_likeness_looter(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Likeness Looter", 1, 1)
        .with_subtypes(vec!["Faerie", "Shapeshifter"])
        .from_oracle_text_with_keywords(&["flying"], LIKENESS_ORACLE)
        .id()
}

/// Hulkling, Young Avenger, built from its Oracle text, on `player`'s battlefield.
fn add_hulkling(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Hulkling, Young Avenger", 4, 4)
        .as_legendary()
        .with_subtypes(vec!["Kree", "Skrull", "Hero"])
        .from_oracle_text_with_keywords(&["flying"], HULKLING_ORACLE)
        .id()
}

/// Lazav, Dimir Mastermind, built from its Oracle text, on P0's battlefield.
fn add_lazav(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Lazav, Dimir Mastermind", 3, 3)
        .as_legendary()
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text_with_keywords(&["hexproof"], LAZAV_ORACLE)
        .id()
}

/// Whether `definition` contains a copy effect, at its root or in its
/// sub-ability chain (Dimir Doppelganger's copy is the sub-ability).
fn has_become_copy(definition: &AbilityDefinition) -> bool {
    matches!(*definition.effect, Effect::BecomeCopy { .. })
        || definition
            .sub_ability
            .as_deref()
            .is_some_and(has_become_copy)
}

fn copy_ability_index(runner: &GameRunner, id: ObjectId) -> Option<usize> {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(has_become_copy)
}

fn copy_ability_count(runner: &GameRunner, id: ObjectId) -> usize {
    runner.state().objects[&id]
        .abilities
        .iter()
        .filter(|ability| has_become_copy(ability))
        .count()
}

fn has_loot_ability(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .abilities
        .iter()
        .any(|ability| matches!(*ability.effect, Effect::Draw { .. }))
}

fn subtypes(runner: &GameRunner, id: ObjectId) -> Vec<String> {
    runner.state().objects[&id].card_types.subtypes.clone()
}

fn trigger_count(runner: &GameRunner, id: ObjectId, mode: TriggerMode) -> usize {
    runner.state().objects[&id]
        .trigger_definitions
        .iter_all()
        .filter(|entry| entry.definition.mode == mode)
        .count()
}

fn stamp(runner: &GameRunner, id: ObjectId) -> ObjectIncarnationRef {
    ObjectIncarnationRef::from_object(&runner.state().objects[&id])
}

/// Completion: a player holds priority over an empty stack.
fn assert_completed(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "completion expects a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "completion expects an empty stack, got {:?}",
        runner.state().stack
    );
}

fn assert_priority(runner: &GameRunner, expected: PlayerId) {
    let WaitingFor::Priority { player } = runner.state().waiting_for else {
        panic!(
            "expected a priority window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, expected, "the wrong player holds priority");
}

/// The targets of each triggered ability `source` has on the stack.
fn stack_triggers_from(runner: &GameRunner, source: ObjectId) -> Vec<Vec<TargetRef>> {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .filter_map(|entry| {
            let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
                return None;
            };
            Some(ability.targets.clone())
        })
        .collect()
}

/// The announced usage key of `source`'s activated ability on the stack.
fn stacked_activation_key(runner: &GameRunner, source: ObjectId) -> AbilityUsageKey {
    runner
        .state()
        .stack
        .iter()
        .find_map(|entry| {
            let StackEntryKind::ActivatedAbility { ability, .. } = &entry.kind else {
                return None;
            };
            (entry.source_id == source)
                .then(|| ability.announced_usage_key.as_deref().cloned())
                .flatten()
        })
        .expect("the activated ability waits on the stack with its announced key")
}

/// CR 602.2a + CR 707.9a: the "this ability" text the announcement of
/// `source`'s activated ability bound, read off its stack entry.
fn stacked_this_ability(runner: &GameRunner, source: ObjectId) -> AbilityDefinition {
    runner
        .state()
        .stack
        .iter()
        .find_map(|entry| {
            let StackEntryKind::ActivatedAbility { ability, .. } = &entry.kind else {
                return None;
            };
            if entry.source_id != source {
                return None;
            }
            match ability.context.announced_this_ability.as_ref()? {
                AnnouncedThisAbility::Definition(definition) => Some((**definition).clone()),
                AnnouncedThisAbility::Unnamed => None,
            }
        })
        .expect("the activation waits on the stack with the \"this ability\" text it bound")
}

/// The index of a copy ability `holder` has as a characteristic of its copy
/// effect (CR 707.9a), as opposed to one a live grant gives it (CR 613.1f).
fn retained_copy_ability(runner: &GameRunner, holder: ObjectId) -> Option<usize> {
    let object = &runner.state().objects[&holder];
    object
        .abilities
        .iter()
        .enumerate()
        .find_map(|(index, ability)| {
            (has_become_copy(ability)
                && matches!(
                    object.activated_ability_provenance(index),
                    AbilityProvenance::Characteristic(CharacteristicSetRef::Copied(_))
                ))
            .then_some(index)
        })
}

/// The index of `holder`'s copy ability stamped with granter `stamp`.
fn stamped_copy_ability(
    runner: &GameRunner,
    holder: ObjectId,
    stamp: ObjectIncarnationRef,
) -> Option<usize> {
    runner.state().objects[&holder]
        .abilities
        .iter()
        .position(|ability| has_become_copy(ability) && ability.granting_object == Some(stamp))
}

/// Whether a resolving chain holds a copy effect at any node.
fn chain_has_become_copy(ability: &ResolvedAbility) -> bool {
    matches!(ability.effect, Effect::BecomeCopy { .. })
        || ability
            .child_links()
            .any(|(_, child)| chain_has_become_copy(child))
}

/// Whether the layer-1 copy effect of `aura` (Metamorphic Alteration's
/// "Enchanted creature is a copy of the chosen creature") is installed.
fn aura_copy_effect_installed(runner: &GameRunner, aura: ObjectId) -> bool {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| {
            effect.source_id == aura
                && effect.modifications.iter().any(|modification| {
                    matches!(modification, ContinuousModification::CopyValues { .. })
                })
        })
}

/// Whether some live grant gives an ability stamped with granter `stamp`.
fn a_live_grant_names(runner: &GameRunner, stamp: ObjectIncarnationRef) -> bool {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .flat_map(|effect| effect.modifications.iter())
        .any(|modification| {
            matches!(
                modification,
                ContinuousModification::GrantAbility { definition }
                    if definition.granting_object == Some(stamp)
            )
        })
}

/// Whether the last-known copiable values of `stamp` are recorded.
fn has_last_known_values(runner: &GameRunner, stamp: ObjectIncarnationRef) -> bool {
    runner
        .state()
        .lki_copiable_values_by_incarnation
        .get(&stamp.object_id)
        .is_some_and(|by_incarnation| by_incarnation.contains_key(&stamp.incarnation))
}

// ---------------------------------------------------------------------------
// Persistence helpers (house rule: an old save is refused, never rescued)
// ---------------------------------------------------------------------------

/// The trusted persisted form the production writer produces.
fn trusted_save(runner: &GameRunner) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the persisted state serializes")
}

/// The raw persisted form.
fn raw_save(runner: &GameRunner) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::Raw(Box::new(runner.state().clone())))
        .expect("the persisted state serializes")
}

/// Remove every object key named `field` below `value`; returns how many.
fn strip_field(value: &mut serde_json::Value, field: &str) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            let removed = usize::from(map.remove(field).is_some());
            removed
                + map
                    .values_mut()
                    .map(|child| strip_field(child, field))
                    .sum::<usize>()
        }
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(|child| strip_field(child, field))
            .sum(),
        _ => 0,
    }
}

/// Count every object key named `field` below `value`.
fn count_field(value: &serde_json::Value, field: &str) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            usize::from(map.contains_key(field))
                + map
                    .values()
                    .map(|child| count_field(child, field))
                    .sum::<usize>()
        }
        serde_json::Value::Array(items) => {
            items.iter().map(|child| count_field(child, field)).sum()
        }
        _ => 0,
    }
}

/// Remove `object`'s entry from the id-keyed map at `pointer`; returns how many
/// entries were removed.
fn strip_object_entry(value: &mut serde_json::Value, pointer: &str, object: ObjectId) -> usize {
    value
        .pointer_mut(pointer)
        .and_then(serde_json::Value::as_object_mut)
        .and_then(|map| map.remove(&object.0.to_string()))
        .map_or(0, |_| 1)
}

/// The production restore through the checked entry point: decode, prepare,
/// finalize.
fn restore_checked(value: serde_json::Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(value)
        .map_err(|error| error.to_string())?
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .map_err(|error| error.to_string())?
        .finalize_immediately()
        .map_err(|error| error.to_string())
}

/// Decode `value` (it must decode: the refusal belongs to the checked restore,
/// not to decoding) and return the error preparing it for restore raises.
fn restore_refusal(value: serde_json::Value) -> PersistedRestoreError {
    serde_json::from_value::<PersistedGameState>(value)
        .expect("decoding admits the save: the checked restore is what refuses it")
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .map(|_| ())
        .expect_err("the checked restore refuses the save")
}

// ---------------------------------------------------------------------------
// Explicit prompt steps (each answers exactly one expected prompt)
// ---------------------------------------------------------------------------

/// What one triggered-ability target prompt offered.
struct TriggerPrompt {
    source: Option<ObjectId>,
    legal: Vec<TargetRef>,
}

fn cast_spell_action(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting the spell must be accepted");
}

/// CR 601.2c (+ CR 602.2b for an activation): answer the spell's or
/// activation's own target prompt.
fn choose_announced_target(runner: &mut GameRunner, target: ObjectId) {
    let WaitingFor::TargetSelection {
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the spell's or activation's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let legal = &target_slots[selection.current_slot].legal_targets;
    assert!(
        legal.contains(&TargetRef::Object(target)),
        "{target:?} must be a legal target, got {legal:?}"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the target must be accepted");
}

/// CR 603.3d: answer one triggered ability's target prompt.
fn choose_trigger_target(runner: &mut GameRunner, target: ObjectId) -> TriggerPrompt {
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        source_id,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a triggered ability's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let legal = target_slots[selection.current_slot].legal_targets.clone();
    assert!(
        legal.contains(&TargetRef::Object(target)),
        "{target:?} must be a legal trigger target, got {legal:?}"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the trigger target must be accepted");
    TriggerPrompt {
        source: source_id,
        legal,
    }
}

/// A noncreature spell whose cast triggers two targeted abilities of P0: the
/// spell's target, the CR 603.3b order of the two triggers, then each
/// trigger's own target (CR 603.3d), in prompt order.
fn cast_triggering_twice(
    runner: &mut GameRunner,
    spell: ObjectId,
    spell_target: ObjectId,
    trigger_targets: [ObjectId; 2],
) -> [TriggerPrompt; 2] {
    cast_spell_action(runner, spell);
    choose_announced_target(runner, spell_target);
    let WaitingFor::OrderTriggers { triggers, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "CR 603.3b: two targeted triggers ask for their order, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(triggers.len(), 2, "two triggers to order, got {triggers:?}");
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("the trigger order must be accepted");
    let prompts = trigger_targets.map(|target| choose_trigger_target(runner, target));
    assert_priority(runner, P0);
    prompts
}

/// CR 602.2b + CR 601.2b: announce an {X} activation with its X and stop with
/// the ability on the stack and its controller holding priority (the response
/// window). The target is the sole legal one for that X, so it is chosen
/// without a prompt.
fn announce_x_activation(runner: &mut GameRunner, source: ObjectId, index: usize, x: u32) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating the copy ability must be accepted");
    let WaitingFor::ChooseXValue { .. } = runner.state().waiting_for else {
        panic!(
            "CR 601.2b: the activation announces X, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("the announced X must be accepted");
    assert_priority(runner, P0);
}

/// CR 602.2a + CR 602.2b: announce `source`'s targeted activation through the
/// public action, answer its target prompt with `target`, and stop with the
/// ability on the stack and its controller holding priority (the response
/// window).
fn announce_targeted_activation(
    runner: &mut GameRunner,
    source: ObjectId,
    index: usize,
    target: ObjectId,
) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating the ability must be accepted");
    choose_announced_target(runner, target);
    assert_priority(runner, P0);
}

/// Cast Murder on `target`, resolve it, and stop at the one "you may" copy
/// decision of the triggered ability it causes (CR 603.5 + CR 608.2d).
fn murder_to_optional(runner: &mut GameRunner, murder: ObjectId, target: ObjectId) {
    let outcome = runner
        .cast(murder)
        .target_object(target)
        .commit()
        .stop_at_optional()
        .resolve();
    let WaitingFor::OptionalEffectChoice { .. } = outcome.final_waiting_for() else {
        panic!(
            "the graveyard trigger asks its \"you may\" copy decision, got {:?}",
            outcome.final_waiting_for()
        );
    };
}

// ---------------------------------------------------------------------------
// Printed holders (parser rows of run 1, now on the scenario runner)
// ---------------------------------------------------------------------------

fn activation_preview(state: &GameState, id: ObjectId, slots: &[usize]) -> serde_json::Value {
    let actions = legal_actions_for_viewer(state, P0).2;
    for &slot in slots {
        assert!(
            actions[&id].iter().any(|action| matches!(action,
                GameAction::ActivateAbility { source_id, ability_index, .. }
                    if *source_id == id && *ability_index == slot
            )),
            "expected an offered activation at {id:?} slot {slot}"
        );
    }
    let wire = serde_json::to_value(ClientGameStateRef::wrap(state, Some(P0))).unwrap();
    wire["derived"]["activation_preview_text"][id.0.to_string()].clone()
}

#[test]
fn activation_preview_follows_the_retained_looter_slot_and_current_face() {
    const COPY: &str = "{X}: ~ becomes a copy of target creature card in your graveyard with mana value X, except it has flying and this ability. Activate only as a sorcery.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 8));
    let looter = printed(&mut scenario, P0, "Likeness Looter", Zone::Battlefield);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let doll = printed(&mut scenario, P0, "Twitching Doll", Zone::Graveyard);
    let other = printed(&mut scenario, P0, "Likeness Looter", Zone::Graveyard);
    let mut runner = scenario.build();
    let db = shared_card_db().unwrap();
    let faces = ["Likeness Looter", "Grizzly Bears", "Twitching Doll"]
        .map(|name| db.get_face_by_name(name).unwrap().clone());
    install_synthetic_card_db(runner.state_mut(), &faces);

    let without_db = |runner: &GameRunner, index| {
        let mut state = runner.state().clone();
        state.card_db = None;
        activation_preview(&state, looter, &[index])
    };
    assert_eq!(copy_ability_index(&runner, looter), Some(1));
    assert!(activation_preview(runner.state(), looter, &[1]).is_null());
    assert!(without_db(&runner, 1).is_null());

    // CR 707.9a: flying and the announced activation survive each copy.
    // CR 602.5d: activate again in main phase with priority and an empty stack.
    for (index, target) in [(1, bears), (0, doll), (2, other)] {
        let image = runner.state().objects[&target].printed_ref.clone().unwrap();
        runner
            .activate(looter, index)
            .x(2)
            .target_object(target)
            .resolve();
        assert_completed(&runner);
        assert_priority(&runner, P0);
        let copy = &runner.state().objects[&looter];
        assert_eq!(copy.printed_ref.as_ref(), Some(&image));
        assert!(copy.has_keyword(&Keyword::Flying));
        if target == bears {
            assert_eq!(
                (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
                (Some(2), Some(2))
            );
            assert_eq!(retained_copy_ability(&runner, looter), Some(0));
            let expected = serde_json::json!({"0": COPY});
            assert_eq!(activation_preview(runner.state(), looter, &[0]), expected);
            assert_eq!(without_db(&runner, 0), expected);
        } else if target == doll {
            assert_eq!(retained_copy_ability(&runner, looter), Some(2));
            assert_eq!(&copy.abilities[..2], &faces[2].abilities[..]);
            assert_eq!(
                activation_preview(runner.state(), looter, &[0, 1, 2]),
                serde_json::json!({"2": COPY})
            );
        } else {
            // CR 113.2c: both instances work, but the image already explains both.
            assert_eq!(copy_ability_count(&runner, looter), 2);
            assert!(activation_preview(runner.state(), looter, &[1, 2]).is_null());
        }
    }
}

#[test]
fn activation_preview_keeps_volrath_text_on_a_soldier_image() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut mana = pool(ManaType::Colorless, 3);
    mana.extend(pool(ManaType::White, 1));
    mana.extend(pool(ManaType::Green, 1));
    scenario.with_mana_pool(P0, mana);
    let volrath = printed(
        &mut scenario,
        P0,
        "Volrath, the Shapestealer",
        Zone::Battlefield,
    );
    let alarm = printed(&mut scenario, P0, "Raise the Alarm", Zone::Hand);
    let growth = printed(&mut scenario, P0, "Battlegrowth", Zone::Hand);
    let mut runner = scenario.build();
    let db = shared_card_db().unwrap();
    let faces = [
        "Volrath, the Shapestealer",
        "Raise the Alarm",
        "Battlegrowth",
    ]
    .map(|name| db.get_face_by_name(name).unwrap().clone());
    install_synthetic_card_db(runner.state_mut(), &faces);

    runner.cast(alarm).resolve();
    assert_completed(&runner);
    assert_priority(&runner, P0);
    let soldiers: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect();
    assert_eq!(soldiers.len(), 2);
    let soldier = soldiers[0];
    let image = runner.state().objects[&soldier]
        .token_image_ref
        .clone()
        .unwrap();
    let preset = known_token_preset_by_id(&image.preset_id).unwrap();
    assert_eq!(preset.token_image_ref.as_ref(), Some(&image));
    assert_eq!(preset.rules_text, None);
    runner.cast(growth).target_object(soldier).resolve();
    assert_completed(&runner);
    assert_priority(&runner, P0);

    // CR 111.3 + CR 707.2 + CR 707.9a: the Soldier has no printed text.
    // Volrath keeps its activation and does not copy the target's counter.
    runner.activate(volrath, 0).target_object(soldier).resolve();
    assert_completed(&runner);
    assert_priority(&runner, P0);
    assert_eq!(
        runner.state().objects[&soldier]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    let copy = &runner.state().objects[&volrath];
    assert_eq!(
        (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
        (Some(7), Some(5))
    );
    assert_eq!(copy.card_types.subtypes, ["Soldier"]);
    assert_eq!(copy.display_source, DisplaySource::Token);
    assert_eq!(copy.token_image_ref.as_ref(), Some(&image));
    assert_eq!(retained_copy_ability(&runner, volrath), Some(0));
    let expected = serde_json::json!({"0": "{1}: Until your next turn, ~ becomes a copy of target creature with a counter on it, except it's 7/5 and it has this ability."});
    assert_eq!(activation_preview(runner.state(), volrath, &[0]), expected);
    let mut no_image = runner.state().clone();
    no_image.objects.get_mut(&volrath).unwrap().token_image_ref = None;
    assert_eq!(activation_preview(&no_image, volrath, &[0]), expected);
}

/// CR 707.9a + CR 707.2 + CR 602.5d: Likeness Looter becomes a copy of a
/// graveyard creature card, keeps flying and its {X} ability, loses the {T} loot
/// ability, and activates the retained {X} ability again to copy another card.
///
/// REVERT DISCRIMINATOR (parser): at the parser base the copy has no
/// `BecomeCopy` ability, so the "keeps this ability" assertion after
/// activation 1 fails.
#[test]
fn likeness_looter_keeps_its_copy_ability_and_copies_again() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Funds X = 2 and then X = 3 from the pool.
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 5));
    let looter = add_likeness_looter(&mut scenario, P0);
    // Mana value 2 and mana value 3 creature cards in the graveyard.
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();

    // Reach-guard: the printed card has both activated abilities.
    assert!(
        has_loot_ability(&runner, looter),
        "the printed Likeness Looter must have its {{T}} loot ability"
    );
    let index = copy_ability_index(&runner, looter).expect("the printed {X} ability");

    runner
        .activate(looter, index)
        .x(2)
        .target_object(bears)
        .resolve();
    assert_completed(&runner);
    {
        let obj = &runner.state().objects[&looter];
        assert_eq!(obj.name, "Grizzly Bears", "X = 2 copies Grizzly Bears");
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(2), Some(2))
        );
        assert_eq!(subtypes(&runner, looter), ["Bear"]);
        assert!(
            obj.has_keyword(&Keyword::Flying),
            "CR 707.9a: the copy has flying"
        );
    }
    let index = copy_ability_index(&runner, looter).unwrap_or_else(|| {
        panic!(
            "CR 707.9a: the copy keeps \"this ability\" (the {{X}} copy ability), got {:?}",
            runner.state().objects[&looter].abilities
        )
    });
    assert!(
        !has_loot_ability(&runner, looter),
        "CR 707.2: the {{T}} loot ability is not part of the copy"
    );

    // The retained ability is activated again from the copy (a fresh copy
    // effect), with its sorcery-speed restriction satisfied in the main phase.
    runner
        .activate(looter, index)
        .x(3)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    let obj = &runner.state().objects[&looter];
    assert_eq!(obj.name, "Centaur Courser", "X = 3 copies Centaur Courser");
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(3))
    );
    assert_eq!(subtypes(&runner, looter), ["Centaur", "Warrior"]);
    assert!(obj.has_keyword(&Keyword::Flying));
    assert!(
        copy_ability_index(&runner, looter).is_some(),
        "the second copy keeps the {{X}} ability too, got {:?}",
        obj.abilities
    );
}

/// CR 707.9a + CR 707.9b: Hulkling becomes a copy of another creature until end
/// of turn, keeps its name, 4/4, flying, and its cast trigger — so the next
/// noncreature spell triggers it again from the copy.
///
/// REVERT DISCRIMINATOR (parser): at the parser base the copy has no cast
/// trigger, so the second Giant Growth puts no Hulkling trigger on the stack.
#[test]
fn hulkling_retained_trigger_fires_again_from_the_copy() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Green, 2));
    let hulkling = add_hulkling(&mut scenario, P0);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let growth_1 = printed(&mut scenario, P0, "Giant Growth", Zone::Hand);
    let growth_2 = printed(&mut scenario, P0, "Giant Growth", Zone::Hand);
    let mut runner = scenario.build();

    // The first Giant Growth is driven step by step to observe the trigger's
    // legal targets. Giant Growth targets Grizzly Bears, never Hulkling, so
    // Hulkling's own P/T stays the copy exception's 4/4.
    cast_spell_action(&mut runner, growth_1);
    choose_announced_target(&mut runner, bears);
    let prompt = choose_trigger_target(&mut runner, bears);
    assert_eq!(
        prompt.source,
        Some(hulkling),
        "the printed Hulkling triggers"
    );
    assert!(
        prompt.legal.contains(&TargetRef::Object(bears))
            && prompt.legal.contains(&TargetRef::Object(courser)),
        "the other creatures are legal targets, got {:?}",
        prompt.legal
    );
    assert!(
        !prompt.legal.contains(&TargetRef::Object(hulkling)),
        "\"other target creature\" excludes Hulkling itself, got {:?}",
        prompt.legal
    );
    assert_priority(&runner, P0);
    runner.advance_until_stack_empty();
    assert_completed(&runner);
    {
        let obj = &runner.state().objects[&hulkling];
        assert_eq!(obj.name, "Hulkling, Young Avenger");
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(4), Some(4)),
            "CR 707.9b: the copy is 4/4, not Grizzly Bears' 2/2"
        );
        assert!(obj.has_keyword(&Keyword::Flying));
        assert_eq!(subtypes(&runner, hulkling), ["Bear"]);
        assert_eq!(
            trigger_count(&runner, hulkling, TriggerMode::SpellCast),
            1,
            "CR 707.9a: the copy keeps \"this ability\" (the cast trigger)"
        );
    }

    // Both the spell and the trigger choose Centaur Courser; the pump on the
    // original is not a copiable value.
    let commit = runner.cast(growth_2).target_objects(&[courser]).commit();
    let on_stack: Vec<_> = commit
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == hulkling)
        .filter(|entry| matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .collect();
    assert_eq!(
        on_stack.len(),
        1,
        "CR 707.9a: the retained cast trigger fires again from the copy"
    );
    commit.resolve();
    assert_completed(&runner);
    let obj = &runner.state().objects[&hulkling];
    assert_eq!(obj.name, "Hulkling, Young Avenger");
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(4), Some(4))
    );
    assert!(obj.has_keyword(&Keyword::Flying));
    assert_eq!(subtypes(&runner, hulkling), ["Centaur", "Warrior"]);
}

/// Kimahri on P0's battlefield; Hill Giant and Grizzly Bears on P1's (two legal
/// targets, so the trigger's target prompt is interactive). Advanced to the
/// beginning of combat, where Ronso Rage asks for its target.
fn kimahri_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kimahri = scenario
        .add_creature(P0, "Kimahri, Valiant Guardian", 3, 3)
        .as_legendary()
        .with_subtypes(vec!["Cat", "Warrior"])
        .from_oracle_text_with_keywords(&["ronso rage", "vigilance"], KIMAHRI_ORACLE)
        .id();
    let giant = printed(&mut scenario, P1, "Hill Giant", Zone::Battlefield);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);
    (runner, kimahri, giant, bears)
}

/// Ronso Rage's target prompt (Hill Giant chosen), then resolution up to its one
/// "you may" copy decision (CR 608.2d).
fn kimahri_to_optional(
    runner: &mut GameRunner,
    kimahri: ObjectId,
    giant: ObjectId,
    bears: ObjectId,
) {
    let prompt = choose_trigger_target(runner, giant);
    assert_eq!(prompt.source, Some(kimahri), "Ronso Rage triggers once");
    assert!(
        prompt.legal.contains(&TargetRef::Object(bears)),
        "the opponent's other creature is legal too, got {:?}",
        prompt.legal
    );
    assert!(
        !prompt.legal.contains(&TargetRef::Object(kimahri)),
        "\"target creature an opponent controls\" excludes Kimahri, got {:?}",
        prompt.legal
    );
    assert_priority(runner, P0);
    runner.resolve_top();
    let WaitingFor::OptionalEffectChoice { .. } = runner.state().waiting_for else {
        panic!(
            "Ronso Rage asks its \"you may\" copy decision, got {:?}",
            runner.state().waiting_for
        );
    };
}

/// CR 707.9a + CR 707.9b + CR 707.2 + CR 122.1a: Kimahri taps Hill Giant, gets
/// a +1/+1 counter, and becomes a copy of Hill Giant named Kimahri with
/// vigilance and the Ronso Rage trigger. The counter is not a copiable value and
/// stays. Exactly one optional decision: after it the game is complete.
///
/// REVERT DISCRIMINATOR (parser): at the parser base the copy has no
/// beginning-of-combat trigger.
#[test]
fn kimahri_copy_keeps_vigilance_and_ronso_rage() {
    let (mut runner, kimahri, giant, bears) = kimahri_board();
    kimahri_to_optional(&mut runner, kimahri, giant, bears);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the copy must be accepted");
    assert_completed(&runner);
    assert!(
        runner.state().objects[&giant].tapped,
        "Hill Giant is tapped"
    );
    let obj = &runner.state().objects[&kimahri];
    assert_eq!(obj.name, "Kimahri, Valiant Guardian");
    assert_eq!(subtypes(&runner, kimahri), ["Giant"]);
    assert!(obj.has_keyword(&Keyword::Vigilance));
    assert_eq!(
        obj.counters(Reader::Outside).get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(4), Some(4)),
        "Hill Giant's 3/3 plus the +1/+1 counter"
    );
    assert_eq!(
        trigger_count(&runner, kimahri, TriggerMode::Phase),
        1,
        "CR 707.9a: the copy keeps \"this ability\" (Ronso Rage)"
    );
}

/// Decline sibling: declining the optional copy leaves Kimahri un-copied, with
/// the counter and the tapped Hill Giant from the earlier instructions.
#[test]
fn kimahri_declined_copy_leaves_it_uncopied() {
    let (mut runner, kimahri, giant, bears) = kimahri_board();
    kimahri_to_optional(&mut runner, kimahri, giant, bears);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the copy must be accepted");
    assert_completed(&runner);
    assert!(runner.state().objects[&giant].tapped);
    let obj = &runner.state().objects[&kimahri];
    assert_eq!(subtypes(&runner, kimahri), ["Cat", "Warrior"]);
    assert_eq!(
        obj.counters(Reader::Outside).get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(4), Some(4))
    );
}

/// Lazav on P0's battlefield, two Murders in P0's hand, Grizzly Bears and
/// Centaur Courser on P1's battlefield.
fn lazav_board() -> (GameRunner, ObjectId, [ObjectId; 2], [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Black, 6));
    let lazav = add_lazav(&mut scenario);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let murder_1 = printed(&mut scenario, P0, "Murder", Zone::Hand);
    let murder_2 = printed(&mut scenario, P0, "Murder", Zone::Hand);
    (
        scenario.build(),
        lazav,
        [bears, courser],
        [murder_1, murder_2],
    )
}

/// CR 707.9a + CR 707.9b + CR 603.5 + CR 608.2d: each creature card put into
/// an opponent's graveyard triggers Lazav; accepting makes Lazav a copy of that
/// card named Lazav, legendary, with hexproof and the trigger itself — so the
/// next creature card triggers it again from the copy. The trigger has one
/// "you may", so each resolution asks exactly once: after the one answer the
/// game is complete.
///
/// REVERT DISCRIMINATOR (parser): at the parser base the copy has no trigger,
/// so the second Murder produces no optional prompt.
#[test]
fn lazav_dimir_mastermind_retained_trigger_fires_again_from_the_copy() {
    let (mut runner, lazav, [bears, courser], [murder_1, murder_2]) = lazav_board();

    murder_to_optional(&mut runner, murder_1, bears);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the copy must be accepted");
    assert_completed(&runner);
    {
        let obj = &runner.state().objects[&lazav];
        assert_eq!(obj.name, "Lazav, Dimir Mastermind");
        assert!(obj.card_types.supertypes.contains(&Supertype::Legendary));
        assert!(obj.has_keyword(&Keyword::Hexproof));
        assert_eq!(subtypes(&runner, lazav), ["Bear"]);
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(2), Some(2))
        );
        assert_eq!(
            trigger_count(&runner, lazav, TriggerMode::ChangesZone),
            1,
            "CR 707.9a: the copy keeps \"this ability\" (the graveyard trigger)"
        );
    }

    murder_to_optional(&mut runner, murder_2, courser);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the copy must be accepted");
    assert_completed(&runner);
    let obj = &runner.state().objects[&lazav];
    assert_eq!(obj.name, "Lazav, Dimir Mastermind");
    assert!(obj.card_types.supertypes.contains(&Supertype::Legendary));
    assert!(obj.has_keyword(&Keyword::Hexproof));
    assert_eq!(subtypes(&runner, lazav), ["Centaur", "Warrior"]);
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(3))
    );
}

/// Decline sibling: declining the first trigger leaves Lazav un-copied; the
/// trigger still asks exactly once.
#[test]
fn lazav_dimir_mastermind_declined_copy_leaves_it_uncopied() {
    let (mut runner, lazav, [bears, _], [murder_1, _]) = lazav_board();

    murder_to_optional(&mut runner, murder_1, bears);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the copy must be accepted");
    assert_completed(&runner);
    let obj = &runner.state().objects[&lazav];
    assert_eq!(obj.name, "Lazav, Dimir Mastermind");
    assert_eq!(subtypes(&runner, lazav), ["Shapeshifter"]);
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(3))
    );
}

// ---------------------------------------------------------------------------
// "This ability" on a holder that did not print it (F1 class)
// ---------------------------------------------------------------------------

/// Likeness Looter, Grizzly Bears and Centaur Courser in P0's graveyard; the
/// Looter has already copied Grizzly Bears (X = 2).
fn looter_copying_bears(scenario: GameScenario, looter: ObjectId, bears: ObjectId) -> GameRunner {
    let mut runner = scenario.build();
    let index = copy_ability_index(&runner, looter).expect("the printed {X} ability");
    runner
        .activate(looter, index)
        .x(2)
        .target_object(bears)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&looter].name, "Grizzly Bears");
    runner
}

/// F1: Likeness Looter copies Grizzly Bears; Clone enters as a copy of that
/// Looter (CR 707.2: "as modified by other copy effects", so it has flying and
/// the {X} ability, CR 707.9a); Clone activates the inherited {X} (X = 3,
/// Centaur Courser) and keeps it, then activates it again (X = 2, Grizzly
/// Bears) and keeps it (CR 602.2a + CR 113.7a: "this ability" is the resolving
/// ability).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Clone's own printed
/// slot 1 (Clone prints no activated ability), so after Clone's first
/// activation `copy_ability_index(clone).is_some()` fails.
#[test]
fn clone_of_a_looter_copy_keeps_the_x_ability_and_uses_it_again() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [pool(ManaType::Colorless, 10), pool(ManaType::Blue, 4)].concat(),
    );
    let looter = add_likeness_looter(&mut scenario, P0);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let clone = printed(&mut scenario, P0, "Clone", Zone::Hand);
    let mut runner = looter_copying_bears(scenario, looter, bears);

    runner
        .cast(clone)
        .replacement_choice(0)
        .accept_optional()
        .copy_target(looter)
        .resolve();
    assert_completed(&runner);
    // Reach-guard: Clone is the Looter-copy, with flying and the {X} ability.
    assert_eq!(runner.state().objects[&clone].name, "Grizzly Bears");
    assert!(runner.state().objects[&clone].has_keyword(&Keyword::Flying));
    let index = copy_ability_index(&runner, clone)
        .expect("CR 707.2 + CR 707.9a: Clone copies the Looter-copy's {X} ability");

    runner
        .activate(clone, index)
        .x(3)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    {
        let obj = &runner.state().objects[&clone];
        assert_eq!(obj.name, "Centaur Courser");
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(3), Some(3))
        );
        assert_eq!(subtypes(&runner, clone), ["Centaur", "Warrior"]);
        assert!(obj.has_keyword(&Keyword::Flying));
    }
    let index = copy_ability_index(&runner, clone).unwrap_or_else(|| {
        panic!(
            "CR 707.9a: Clone keeps \"this ability\" after using it, got {:?}",
            runner.state().objects[&clone].abilities
        )
    });
    assert!(
        !has_loot_ability(&runner, clone),
        "CR 707.2: the {{T}} loot ability is not part of the copy"
    );

    runner
        .activate(clone, index)
        .x(2)
        .target_object(bears)
        .resolve();
    assert_completed(&runner);
    let obj = &runner.state().objects[&clone];
    assert_eq!(obj.name, "Grizzly Bears");
    assert!(obj.has_keyword(&Keyword::Flying));
    assert!(
        copy_ability_index(&runner, clone).is_some(),
        "the third copy keeps the {{X}} ability too, got {:?}",
        obj.abilities
    );
}

/// Hostile: as above, Clone activates the inherited {X} (X = 3, Centaur
/// Courser); in response Turn to Frog ("Until end of turn, target creature
/// loses all abilities and becomes a blue Frog with base power and toughness
/// 1/1.") strips Clone in layer 6. "This ability" was bound at announcement
/// from Clone's copiable values (CR 613.1a), not from its live abilities
/// (CR 613.1f): a second Clone
/// that enters as a copy of the first afterwards has the {X} ability
/// (CR 707.9a; Unstable Shapeshifter ruling: the gained ability is removed by
/// ability-removing effects, but stays a copiable value).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the first Clone's new copy effect
/// carries no {X} (printed slot 1 is empty), so `copy_ability_index(clone_2)`
/// is `None`; an implementation that reads the live ability list fails here
/// too.
#[test]
fn clone_of_a_looter_copy_keeps_the_x_ability_through_turn_to_frog_in_response() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [pool(ManaType::Colorless, 12), pool(ManaType::Blue, 5)].concat(),
    );
    let looter = add_likeness_looter(&mut scenario, P0);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let clone_1 = printed(&mut scenario, P0, "Clone", Zone::Hand);
    let clone_2 = printed(&mut scenario, P0, "Clone", Zone::Hand);
    let frog = printed(&mut scenario, P0, "Turn to Frog", Zone::Hand);
    let mut runner = looter_copying_bears(scenario, looter, bears);

    runner
        .cast(clone_1)
        .replacement_choice(0)
        .accept_optional()
        .copy_target(looter)
        .resolve();
    assert_completed(&runner);
    let index = copy_ability_index(&runner, clone_1).expect("Clone has the {X} ability");

    // X = 3: Centaur Courser is the sole legal target.
    announce_x_activation(&mut runner, clone_1, index, 3);
    runner.cast(frog).target_object(clone_1).commit();
    runner.resolve_top();
    // Reach-guard: Turn to Frog resolved, the {X} ability is still on the stack.
    {
        let obj = &runner.state().objects[&clone_1];
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(1), Some(1))
        );
        assert!(!obj.has_keyword(&Keyword::Flying), "it lost all abilities");
        assert!(
            copy_ability_index(&runner, clone_1).is_none(),
            "Turn to Frog removed the {{X}} ability from the live list"
        );
    }
    assert_eq!(runner.state().stack.len(), 1, "the {{X}} ability waits");
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&clone_1].name, "Centaur Courser");

    runner
        .cast(clone_2)
        .replacement_choice(0)
        .accept_optional()
        .copy_target(clone_1)
        .resolve();
    assert_completed(&runner);
    let obj = &runner.state().objects[&clone_2];
    assert_eq!(obj.name, "Centaur Courser");
    assert!(obj.has_keyword(&Keyword::Flying));
    assert!(
        copy_ability_index(&runner, clone_2).is_some(),
        "CR 707.9a: the {{X}} ability is a copiable value of the first Clone, got {:?}",
        obj.abilities
    );
}

/// Sibling (token copy, materialized base): Likeness Looter copies Grizzly
/// Bears; Cackling Counterpart ("Create a token that's a copy of target creature
/// you control.") makes a token copy of it; the token activates the {X} ability
/// (X = 3, Centaur Courser) and keeps it (CR 707.2, CR 707.9a).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the token's printed slot 1 is empty
/// (its materialized base holds only the {X} ability, at slot 0), so after the
/// token's activation `copy_ability_index(token).is_some()` fails.
#[test]
fn token_copy_of_a_looter_copy_keeps_the_x_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [pool(ManaType::Colorless, 6), pool(ManaType::Blue, 5)].concat(),
    );
    let looter = add_likeness_looter(&mut scenario, P0);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let counterpart = printed(&mut scenario, P0, "Cackling Counterpart", Zone::Hand);
    let mut runner = looter_copying_bears(scenario, looter, bears);

    let outcome = runner.cast(counterpart).target_object(looter).resolve();
    assert_completed(&runner);
    let token = outcome
        .find_object(|obj| obj.is_token && obj.zone == Zone::Battlefield)
        .expect("Cackling Counterpart creates the token copy");
    // Reach-guard: the token is the Looter-copy, with flying and {X}.
    assert_eq!(runner.state().objects[&token].name, "Grizzly Bears");
    assert!(runner.state().objects[&token].has_keyword(&Keyword::Flying));
    let index = copy_ability_index(&runner, token).expect("the token has the {X} ability");

    runner
        .activate(token, index)
        .x(3)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    let obj = &runner.state().objects[&token];
    assert_eq!(obj.name, "Centaur Courser");
    assert!(obj.has_keyword(&Keyword::Flying));
    assert!(
        copy_ability_index(&runner, token).is_some(),
        "CR 707.9a: the token keeps \"this ability\", got {:?}",
        obj.abilities
    );
}

/// F1 trigger variant: Hulkling copies Grizzly Bears; Clone enters as a copy of
/// that Hulkling (one cast trigger, copied). The next Giant Growth triggers both;
/// Clone's trigger makes Clone a copy of Centaur Courser named Hulkling with
/// exactly one cast trigger; the Giant Growth after that puts exactly one
/// Clone-sourced trigger on the stack (CR 707.9a, CR 603.3d).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Clone's own printed
/// trigger slot 0 (Clone prints none), so after the second Giant Growth
/// `trigger_count(clone, SpellCast) == 1` fails (0).
#[test]
fn clone_of_a_hulkling_copy_keeps_its_cast_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Green, 6),
            pool(ManaType::Colorless, 3),
            pool(ManaType::Blue, 2),
        ]
        .concat(),
    );
    let hulkling = add_hulkling(&mut scenario, P0);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let clone = printed(&mut scenario, P0, "Clone", Zone::Hand);
    let growths = [
        printed(&mut scenario, P0, "Giant Growth", Zone::Hand),
        printed(&mut scenario, P0, "Giant Growth", Zone::Hand),
        printed(&mut scenario, P0, "Giant Growth", Zone::Hand),
    ];
    let mut runner = scenario.build();

    runner.cast(growths[0]).target_objects(&[bears]).resolve();
    assert_completed(&runner);
    assert_eq!(subtypes(&runner, hulkling), ["Bear"]);

    runner
        .cast(clone)
        .replacement_choice(0)
        .accept_optional()
        .copy_target(hulkling)
        .resolve();
    assert_completed(&runner);
    // Reach-guard: Clone is the Hulkling-copy with one (copied) cast trigger.
    assert_eq!(
        runner.state().objects[&clone].name,
        "Hulkling, Young Avenger"
    );
    assert_eq!(subtypes(&runner, clone), ["Bear"]);
    assert_eq!(trigger_count(&runner, clone, TriggerMode::SpellCast), 1);

    // Both triggers choose Centaur Courser ("up to one other target creature").
    let prompts = cast_triggering_twice(&mut runner, growths[1], bears, [courser, courser]);
    let mut sources: Vec<_> = prompts.iter().map(|prompt| prompt.source).collect();
    sources.sort();
    let mut expected = vec![Some(hulkling), Some(clone)];
    expected.sort();
    assert_eq!(
        sources, expected,
        "one trigger each from Hulkling and Clone"
    );
    runner.advance_until_stack_empty();
    assert_completed(&runner);
    {
        let obj = &runner.state().objects[&clone];
        assert_eq!(obj.name, "Hulkling, Young Avenger");
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(4), Some(4))
        );
        assert!(obj.has_keyword(&Keyword::Flying));
        assert_eq!(subtypes(&runner, clone), ["Centaur", "Warrior"]);
    }
    assert_eq!(
        trigger_count(&runner, clone, TriggerMode::SpellCast),
        1,
        "CR 707.9a: Clone keeps \"this ability\" after using it"
    );

    cast_triggering_twice(&mut runner, growths[2], bears, [courser, courser]);
    assert_eq!(
        stack_triggers_from(&runner, clone).len(),
        1,
        "the retained trigger fires again from Clone"
    );
    runner.advance_until_stack_empty();
    assert_completed(&runner);
}

// ---------------------------------------------------------------------------
// "This ability" stays a distinct instance (F2 class)
// ---------------------------------------------------------------------------

/// F2: one Hulkling per player. P0's Giant Growth makes P0's Hulkling a copy of
/// P1's Hulkling: it has P1's Hulkling's cast trigger (copied) and its own
/// (gained, CR 707.9a "along with any other abilities that were copied") — two
/// instances that function independently (CR 113.2c; Vesuvan Doppelganger and
/// Unstable Shapeshifter rulings). The next Giant Growth puts two of its
/// triggers on the stack, each with its own target (CR 603.3d). After both
/// resolve it has exactly one again (the later copy replaces the earlier one).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the fold's equality guard drops the
/// gained trigger, so `trigger_count(hulkling_a, SpellCast) == 2` after the
/// first Giant Growth fails (1).
#[test]
fn hulkling_copying_the_opposing_hulkling_has_two_independent_cast_triggers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Green, 2));
    let hulkling_a = add_hulkling(&mut scenario, P0);
    let hulkling_b = add_hulkling(&mut scenario, P1);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let growth_1 = printed(&mut scenario, P0, "Giant Growth", Zone::Hand);
    let growth_2 = printed(&mut scenario, P0, "Giant Growth", Zone::Hand);
    let mut runner = scenario.build();

    runner
        .cast(growth_1)
        .target_objects(&[hulkling_b])
        .resolve();
    assert_completed(&runner);
    {
        // Reach-guard: P0's Hulkling is the copy (different controllers, so no
        // legend rule).
        let obj = &runner.state().objects[&hulkling_a];
        assert_eq!(obj.name, "Hulkling, Young Avenger");
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(4), Some(4))
        );
        assert!(obj.has_keyword(&Keyword::Flying));
        assert_eq!(obj.zone, Zone::Battlefield);
    }
    assert_eq!(
        trigger_count(&runner, hulkling_a, TriggerMode::SpellCast),
        2,
        "CR 707.9a + CR 113.2c: the copied trigger and the gained one are two instances"
    );

    let prompts = cast_triggering_twice(&mut runner, growth_2, bears, [bears, courser]);
    assert!(
        prompts
            .iter()
            .all(|prompt| prompt.source == Some(hulkling_a)),
        "both triggers are P0's Hulkling's"
    );
    let mut targets = stack_triggers_from(&runner, hulkling_a);
    targets.sort();
    let mut expected = vec![
        vec![TargetRef::Object(bears)],
        vec![TargetRef::Object(courser)],
    ];
    expected.sort();
    assert_eq!(
        targets, expected,
        "CR 113.2c + CR 603.3d: two independent triggers, each with its own target"
    );

    runner.advance_until_stack_empty();
    assert_completed(&runner);
    assert_eq!(
        trigger_count(&runner, hulkling_a, TriggerMode::SpellCast),
        1,
        "the later copy has its own instance only"
    );
}

/// F2 activated sibling: Likeness Looter becomes a copy of a Likeness Looter
/// card in the graveyard (X = 2). It has the copied {X} ability and the gained
/// one — two instances (CR 707.2, CR 707.9a, CR 113.2c; Mizzium Transreliquat
/// ruling: "unless it copied itself or another Mizzium Transreliquat") — and
/// the copied {T} loot ability. Both class cards come from the fixture, so the
/// two definitions are equal.
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the fold's equality guard drops the
/// gained ability, so `copy_ability_count(looter) == 2` fails (1).
#[test]
fn likeness_looter_copying_a_likeness_looter_card_has_two_x_abilities() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 2));
    let looter = printed(&mut scenario, P0, "Likeness Looter", Zone::Battlefield);
    let looter_card = printed(&mut scenario, P0, "Likeness Looter", Zone::Graveyard);
    let mut runner = scenario.build();
    let index = copy_ability_index(&runner, looter).expect("the printed {X} ability");

    runner
        .activate(looter, index)
        .x(2)
        .target_object(looter_card)
        .resolve();
    assert_completed(&runner);
    let obj = &runner.state().objects[&looter];
    // Reach-guard: the copy resolved and took the card's copiable values.
    assert_eq!(obj.name, "Likeness Looter");
    assert!(obj.has_keyword(&Keyword::Flying));
    assert!(has_loot_ability(&runner, looter), "the copied loot ability");
    assert_eq!(
        copy_ability_count(&runner, looter),
        2,
        "CR 113.2c: the copied {{X}} ability and \"this ability\" are two instances, got {:?}",
        obj.abilities
    );
}

// ---------------------------------------------------------------------------
// Optional continuation and sub-ability nodes on a copy holder
// ---------------------------------------------------------------------------

/// Lazav, Dimir Mastermind copies Grizzly Bears (Murder 1); Clone enters as a
/// copy of that Lazav and the legend rule keeps Clone (CR 704.5j). Murder 2 on
/// Hill Giant triggers Clone, which asks once and becomes Hill Giant named
/// Lazav with the trigger; Murder 3 on Centaur Courser asks exactly once again
/// (CR 707.9a, CR 608.2d, CR 113.7a).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Clone's own printed
/// trigger slot 0 (none), so after Murder 2 `trigger_count(clone,
/// ChangesZone) == 1` fails (0).
#[test]
fn clone_of_a_lazav_copy_keeps_its_graveyard_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Black, 9),
            pool(ManaType::Colorless, 3),
            pool(ManaType::Blue, 2),
        ]
        .concat(),
    );
    let lazav = add_lazav(&mut scenario);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let giant = printed(&mut scenario, P1, "Hill Giant", Zone::Battlefield);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let clone = printed(&mut scenario, P0, "Clone", Zone::Hand);
    let murders = [
        printed(&mut scenario, P0, "Murder", Zone::Hand),
        printed(&mut scenario, P0, "Murder", Zone::Hand),
        printed(&mut scenario, P0, "Murder", Zone::Hand),
    ];
    let mut runner = scenario.build();

    murder_to_optional(&mut runner, murders[0], bears);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the copy must be accepted");
    assert_completed(&runner);
    assert_eq!(subtypes(&runner, lazav), ["Bear"]);

    let outcome = runner
        .cast(clone)
        .replacement_choice(0)
        .accept_optional()
        .copy_target(lazav)
        .resolve();
    let WaitingFor::ChooseLegend { candidates, .. } = outcome.final_waiting_for() else {
        panic!(
            "CR 704.5j: two legendary Lazavs ask which to keep, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert!(
        candidates.contains(&lazav) && candidates.contains(&clone),
        "both Lazavs are candidates, got {candidates:?}"
    );
    runner
        .act(GameAction::ChooseLegend { keep: clone })
        .expect("keeping Clone must be accepted");
    assert_completed(&runner);
    {
        // Reach-guard: Clone is the Lazav-copy with the copied trigger.
        let obj = &runner.state().objects[&clone];
        assert_eq!(obj.name, "Lazav, Dimir Mastermind");
        assert!(obj.card_types.supertypes.contains(&Supertype::Legendary));
        assert!(obj.has_keyword(&Keyword::Hexproof));
        assert_eq!(runner.state().objects[&lazav].zone, Zone::Graveyard);
    }
    assert_eq!(trigger_count(&runner, clone, TriggerMode::ChangesZone), 1);

    murder_to_optional(&mut runner, murders[1], giant);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the copy must be accepted");
    assert_completed(&runner);
    assert_eq!(subtypes(&runner, clone), ["Giant"]);
    assert_eq!(
        trigger_count(&runner, clone, TriggerMode::ChangesZone),
        1,
        "CR 707.9a: Clone keeps \"this ability\" after using it"
    );

    murder_to_optional(&mut runner, murders[2], courser);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the copy must be accepted");
    assert_completed(&runner);
    let obj = &runner.state().objects[&clone];
    assert_eq!(obj.name, "Lazav, Dimir Mastermind");
    assert_eq!(subtypes(&runner, clone), ["Centaur", "Warrior"]);
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(3))
    );
}

/// Dimir Doppelganger exiles Grizzly Bears and becomes a copy of it with its
/// ability (the copy effect is the activation's sub-ability). Clone enters as a
/// copy of it, then uses the ability on Centaur Courser and on Hill Giant,
/// keeping it each time (CR 707.9a, CR 602.2a, CR 608.2c).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Clone's own printed
/// slot 0 (Clone prints no activated ability), so after Clone's first
/// activation `copy_ability_index(clone).is_some()` fails.
#[test]
fn clone_of_a_dimir_doppelganger_copy_keeps_the_exile_and_copy_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Colorless, 6),
            pool(ManaType::Blue, 6),
            pool(ManaType::Black, 5),
        ]
        .concat(),
    );
    let doppelganger = scenario
        .add_creature(P0, "Dimir Doppelganger", 0, 2)
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text(DOPPELGANGER_ORACLE)
        .id();
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let giant = printed(&mut scenario, P0, "Hill Giant", Zone::Graveyard);
    let clone = printed(&mut scenario, P0, "Clone", Zone::Hand);
    let mut runner = scenario.build();

    let index = copy_ability_index(&runner, doppelganger).expect("the printed ability");
    runner
        .activate(doppelganger, index)
        .target_object(bears)
        .resolve();
    assert_completed(&runner);
    // Reach-guard (printed holder, resolving-entry root key): the printed
    // Doppelganger keeps its ability.
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&doppelganger].name, "Grizzly Bears");
    assert!(
        copy_ability_index(&runner, doppelganger).is_some(),
        "the printed Doppelganger keeps \"this ability\""
    );

    runner
        .cast(clone)
        .replacement_choice(0)
        .accept_optional()
        .copy_target(doppelganger)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&clone].name, "Grizzly Bears");
    let index = copy_ability_index(&runner, clone).expect("Clone copies the ability");

    runner
        .activate(clone, index)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&courser].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&clone].name, "Centaur Courser");
    let index = copy_ability_index(&runner, clone).unwrap_or_else(|| {
        panic!(
            "CR 707.9a: Clone keeps \"this ability\" after using it, got {:?}",
            runner.state().objects[&clone].abilities
        )
    });

    runner.activate(clone, index).target_object(giant).resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&giant].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&clone].name, "Hill Giant");
    assert!(copy_ability_index(&runner, clone).is_some());
}

// ---------------------------------------------------------------------------
// "This ability" acquired through a layer-6 grant
// ---------------------------------------------------------------------------

/// Experiment Kraj and a Likeness Looter with a +1/+1 counter on P0's
/// battlefield; Grizzly Bears and Centaur Courser in P0's graveyard.
fn kraj_board(scenario: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId, ObjectId) {
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 5));
    let kraj = printed(scenario, P0, "Experiment Kraj", Zone::Battlefield);
    let looter = add_likeness_looter(scenario, P0);
    scenario.with_counter(looter, CounterType::Plus1Plus1, 1);
    let bears = printed(scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(scenario, P0, "Centaur Courser", Zone::Graveyard);
    (kraj, looter, bears, courser)
}

/// The granted {X} on `holder` (CR 613.1f), asserted to be a layer-6 grant.
fn granted_copy_ability(runner: &GameRunner, holder: ObjectId) -> usize {
    let index = copy_ability_index(runner, holder).expect("the granted {X} ability");
    assert_eq!(
        runner.state().objects[&holder].activated_ability_provenance(index),
        AbilityProvenance::Granted,
        "the {{X}} ability is acquired in layer 6"
    );
    index
}

/// After the granted {X} resolved: the holder is Grizzly Bears with flying and
/// the {X} ability as a characteristic (no granter stamp, no lineage), without
/// the loot ability; then it uses that {X} on Centaur Courser and keeps it.
fn assert_kept_granted_x_and_reuse(runner: &mut GameRunner, holder: ObjectId, courser: ObjectId) {
    {
        let obj = &runner.state().objects[&holder];
        assert_eq!(obj.name, "Grizzly Bears");
        assert!(obj.has_keyword(&Keyword::Flying));
    }
    let index = copy_ability_index(runner, holder).unwrap_or_else(|| {
        panic!(
            "CR 707.9a: the copy keeps \"this ability\", got {:?}",
            runner.state().objects[&holder].abilities
        )
    });
    {
        let retained = &runner.state().objects[&holder].abilities[index];
        assert_eq!(
            retained.granting_object, None,
            "CR 707.9a: the copy keeps the ability's text, not the grant"
        );
        assert!(retained.grant_chain.is_empty());
    }
    assert!(
        !has_loot_ability(runner, holder),
        "the loot ability is gone with the grant"
    );

    runner
        .activate(holder, index)
        .x(3)
        .target_object(courser)
        .resolve();
    assert_completed(runner);
    let obj = &runner.state().objects[&holder];
    assert_eq!(obj.name, "Centaur Courser");
    assert!(obj.has_keyword(&Keyword::Flying));
    assert!(copy_ability_index(runner, holder).is_some());
}

/// Experiment Kraj has the {X} ability of the Likeness Looter with a +1/+1 counter
/// (layer 6) and activates it (X = 2): Kraj becomes Grizzly Bears with flying
/// and the {X} ability, then uses it again (X = 3) and keeps it (CR 707.9a,
/// CR 602.2a, CR 613.1f, CR 201.5a).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Kraj's printed slot 1
/// (Kraj prints one activated ability), so after the first activation
/// `copy_ability_index(kraj).is_some()` fails.
#[test]
fn experiment_kraj_keeps_a_granted_looter_ability_through_its_copy() {
    let mut scenario = GameScenario::new();
    let (kraj, _looter, bears, courser) = kraj_board(&mut scenario);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let index = granted_copy_ability(&runner, kraj);

    runner
        .activate(kraj, index)
        .x(2)
        .target_object(bears)
        .resolve();
    assert_completed(&runner);
    assert_kept_granted_x_and_reuse(&mut runner, kraj, courser);
}

/// Hostile: as above, but P1 casts Murder on the Likeness Looter in response to
/// Kraj's {X}. Murder resolves (the Looter dies, Kraj's grant ends), then the
/// {X} ability resolves and Kraj keeps it (CR 113.7a: "Destruction or removal
/// of the source after that time won't affect the ability"; CR 400.7;
/// CR 707.9a). "This ability" was bound at announcement, while the Looter
/// lived.
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Kraj's printed slot 1
/// (absent), so after the {X} ability resolves `copy_ability_index(kraj)` is
/// `None`; a read of the donor's live state fails here too.
#[test]
fn experiment_kraj_keeps_a_granted_looter_ability_when_the_looter_dies_in_response() {
    let mut scenario = GameScenario::new();
    let (kraj, looter, _bears, courser) = kraj_board(&mut scenario);
    scenario.with_mana_pool(
        P1,
        [pool(ManaType::Black, 3), pool(ManaType::Colorless, 1)].concat(),
    );
    let murder = printed(&mut scenario, P1, "Murder", Zone::Hand);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let index = granted_copy_ability(&runner, kraj);

    // X = 2: Grizzly Bears is the sole legal target.
    announce_x_activation(&mut runner, kraj, index, 2);
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority must be accepted");
    assert_priority(&runner, P1);
    runner.cast(murder).target_object(looter).commit();
    runner.resolve_top();

    // Reach-guard: the Looter is gone, Kraj lost the grant, {X} still waits.
    assert_eq!(runner.state().objects[&looter].zone, Zone::Graveyard);
    assert!(
        copy_ability_index(&runner, kraj).is_none(),
        "Kraj's grant ended with the Looter"
    );
    let key = stacked_activation_key(&runner, kraj);
    let donor = key.provenance.expect("a granted key names its donor");
    assert_eq!(donor.object_id, looter, "the key names the Looter");
    assert!(
        has_become_copy(&stacked_this_ability(&runner, kraj)),
        "CR 602.2a: the announcement bound the {{X}} text while the Looter lived"
    );

    runner.resolve_top();
    assert_completed(&runner);
    assert_kept_granted_x_and_reuse(&mut runner, kraj, courser);
}

/// Hostile: as above, but P1 casts Turn to Frog ("Until end of turn, target
/// creature loses all abilities and becomes a blue Frog with base power and
/// toughness 1/1.") on the Likeness Looter in response. The Looter stays on the
/// battlefield as a blue Frog with base power and toughness 1/1 and no
/// abilities — 2/2 with its +1/+1 counter, which keeps it a Kraj provider — so
/// Kraj gets nothing from it. The {X} ability resolves and Kraj keeps it: its
/// text was bound at announcement, before the loss (CR 613.1a, CR 613.1f);
/// Turn to Frog ruling: "Turn to Frog doesn't counter abilities
/// that have already triggered or been activated." (CR 113.7a, CR 707.9a).
///
/// REVERT DISCRIMINATOR: as for the Murder row; a read of the donor's live
/// abilities fails here too, and so does a last-known-only read.
#[test]
fn experiment_kraj_keeps_a_granted_looter_ability_when_the_looter_turns_into_a_frog_in_response() {
    let mut scenario = GameScenario::new();
    let (kraj, looter, _bears, courser) = kraj_board(&mut scenario);
    scenario.with_mana_pool(
        P1,
        [pool(ManaType::Blue, 2), pool(ManaType::Colorless, 1)].concat(),
    );
    let frog = printed(&mut scenario, P1, "Turn to Frog", Zone::Hand);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let index = granted_copy_ability(&runner, kraj);

    announce_x_activation(&mut runner, kraj, index, 2);
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority must be accepted");
    assert_priority(&runner, P1);
    runner.cast(frog).target_object(looter).commit();
    runner.resolve_top();

    // Reach-guard: the Looter is a 2/2 Frog with no abilities, on the
    // battlefield; Kraj lost the grant; {X} still waits.
    {
        let obj = &runner.state().objects[&looter];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(2), Some(2))
        );
        assert!(obj.abilities.is_empty(), "it lost all abilities");
    }
    assert!(
        copy_ability_index(&runner, kraj).is_none(),
        "Kraj gets nothing from the stripped Looter"
    );
    assert_eq!(runner.state().stack.len(), 1, "the {{X}} ability waits");

    runner.resolve_top();
    assert_completed(&runner);
    assert_kept_granted_x_and_reuse(&mut runner, kraj, courser);
}

/// Hostile (re-donation): Experiment Kraj A (P1's, with a +1/+1 counter) has
/// the {X} of the Likeness Looter with a +1/+1 counter; Experiment Kraj B (P0's) has every
/// activated ability of Kraj A, so it holds that {X} re-donated through Kraj A
/// (granter stamp Kraj A, lineage the Looter). The two Krajs have different
/// controllers, so the legend rule does not apply. Kraj B activates the
/// re-donated {X}; P1 casts Murder on Kraj A in response; the {X} ability
/// resolves and Kraj B keeps it — its text was bound at announcement through
/// the key's grant lineage (CR 113.7a, CR 602.5c, CR 707.9a).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Kraj B's printed slot
/// 1 (absent); a read of the stamped donor only (Kraj A's last-known copiable
/// values, then its live list) fails here too.
#[test]
fn experiment_kraj_keeps_a_redonated_looter_ability_when_the_carrier_dies_in_response() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 5));
    scenario.with_mana_pool(
        P1,
        [pool(ManaType::Black, 3), pool(ManaType::Colorless, 1)].concat(),
    );
    let looter = add_likeness_looter(&mut scenario, P0);
    scenario.with_counter(looter, CounterType::Plus1Plus1, 1);
    let kraj_a = printed(&mut scenario, P1, "Experiment Kraj", Zone::Battlefield);
    scenario.with_counter(kraj_a, CounterType::Plus1Plus1, 1);
    let kraj_b = printed(&mut scenario, P0, "Experiment Kraj", Zone::Battlefield);
    printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let murder = printed(&mut scenario, P1, "Murder", Zone::Hand);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());

    let carrier = stamp(&runner, kraj_a);
    let origin = stamp(&runner, looter);
    let index = runner.state().objects[&kraj_b]
        .abilities
        .iter()
        .position(|ability| has_become_copy(ability) && ability.granting_object == Some(carrier))
        .unwrap_or_else(|| {
            panic!(
                "Kraj B holds the {{X}} re-donated through Kraj A, got {:?}",
                runner.state().objects[&kraj_b].abilities
            )
        });
    // Reach-guard: the re-donated instance names its lineage.
    assert_eq!(
        runner.state().objects[&kraj_b].abilities[index].grant_chain,
        vec![origin],
        "the re-donated {{X}} names the Looter as its origin"
    );

    announce_x_activation(&mut runner, kraj_b, index, 2);
    let key = stacked_activation_key(&runner, kraj_b);
    assert_eq!(key.provenance, Some(carrier), "the key's stamp is Kraj A");
    assert_eq!(key.grant_chain, vec![origin], "the key carries the lineage");
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority must be accepted");
    assert_priority(&runner, P1);
    runner.cast(murder).target_object(kraj_a).commit();
    runner.resolve_top();

    // Reach-guard: the carrier is gone and with it the re-donated instance.
    assert_eq!(runner.state().objects[&kraj_a].zone, Zone::Graveyard);
    assert!(
        !runner.state().objects[&kraj_b]
            .abilities
            .iter()
            .any(|ability| ability.granting_object == Some(carrier)),
        "nothing on Kraj B comes from the dead Kraj A"
    );
    assert_eq!(runner.state().stack.len(), 1, "the {{X}} ability waits");

    runner.resolve_top();
    assert_completed(&runner);
    assert_kept_granted_x_and_reuse(&mut runner, kraj_b, courser);
}

/// Locus is Grizzly Bears with flying and exactly one {X}, without Locus's
/// once-each-turn cap (CR 707.9a, CR 602.5c); returns that {X}'s index.
fn assert_locus_keeps_one_uncapped_x(runner: &GameRunner, locus: ObjectId, when: &str) -> usize {
    {
        let obj = &runner.state().objects[&locus];
        assert_eq!(obj.name, "Grizzly Bears", "{when}");
        assert!(obj.has_keyword(&Keyword::Flying), "{when}");
    }
    assert_eq!(
        copy_ability_count(runner, locus),
        1,
        "CR 707.9a: exactly one {{X}} {when}, got {:?}",
        runner.state().objects[&locus].abilities
    );
    let index = copy_ability_index(runner, locus)
        .unwrap_or_else(|| panic!("Locus keeps \"this ability\" {when}"));
    assert!(
        !runner.state().objects[&locus].abilities[index]
            .activation_restrictions
            .contains(&ActivationRestriction::OnlyOnceEachTurn),
        "CR 602.5c: the cap applied only to the ability as acquired from Locus ({when})"
    );
    index
}

/// Hostile (grant with a use restriction that ends before resolution): Locus of
/// Enlightenment has the {X} ability of a Likeness Looter card exiled to craft
/// it, capped at "only once each turn". Locus activates it (X = 2); its own
/// trigger ("Whenever you activate an ability that isn't a mana ability, copy
/// it. You may choose new targets for the copy.") copies the activation
/// (CR 707.10). The copy resolves first and Locus becomes Grizzly Bears; then
/// the original resolves although Locus no longer has the grant (CR 113.7a).
/// Locus keeps exactly one {X}, without the cap (CR 602.5c: the restriction
/// "applies only to that ability as acquired from that object"), and uses it
/// twice more in the same turn (CR 707.9a). The copy's own resolution is
/// observed with the original still on the stack, so a copy that dropped "this
/// ability" fails before the original could restore it (maintainer review 2,
/// F3).
///
/// REVERT DISCRIMINATOR: at c4e5e69838 the retain reads Locus's printed slot 1
/// (Locus prints no activated ability), so after the first activation's
/// resolutions `copy_ability_index(locus).is_some()` fails; an implementation
/// that reads the holder's donated entry drops {X} at the original's resolution
/// or keeps the cap.
#[test]
fn locus_keeps_a_crafted_looter_ability_without_the_once_each_turn_cap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 7));
    let locus = printed(
        &mut scenario,
        P0,
        "Locus of Enlightenment",
        Zone::Battlefield,
    );
    let looter_card = scenario
        .add_creature_to_exile(P0, "Likeness Looter", 1, 1)
        .with_subtypes(vec!["Faerie", "Shapeshifter"])
        .from_oracle_text_with_keywords(&["flying"], LIKENESS_ORACLE)
        .id();
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();
    // CR 702.167c: the Looter card is one of the exiled cards used to craft Locus.
    runner.state_mut().exile_links.push(ExileLink {
        exiled_id: looter_card,
        source_id: locus,
        kind: ExileLinkKind::CraftMaterial,
        supplier: None,
    });
    evaluate_layers(runner.state_mut());

    let index = granted_copy_ability(&runner, locus);
    assert!(
        runner.state().objects[&locus].abilities[index]
            .activation_restrictions
            .contains(&ActivationRestriction::OnlyOnceEachTurn),
        "reach-guard: the donated {{X}} carries Locus's once-each-turn cap"
    );

    let outcome = runner
        .activate(locus, index)
        .x(2)
        .target_object(bears)
        .resolve();
    let WaitingFor::CopyRetarget { .. } = outcome.final_waiting_for() else {
        panic!(
            "CR 707.10c: Locus's copy may choose new targets, got {:?}",
            outcome.final_waiting_for()
        );
    };
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keeping the copy's targets must be accepted");
    // CR 707.10: the copy is put on the stack above the original activation, which is
    // the bottom-most Locus activation (stack index 0 is the bottom).
    let original = runner
        .state()
        .stack
        .iter()
        .find(|entry| {
            entry.source_id == locus
                && matches!(entry.kind, StackEntryKind::ActivatedAbility { .. })
        })
        .expect("Locus's original activation is on the stack")
        .id;
    // CR 707.10: the copy resolves first; the original activation still waits.
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the original waits, got {:?}",
        runner.state().stack
    );
    assert_eq!(
        runner.state().stack[0].id,
        original,
        "the waiting entry is Locus's original activation, not the copy"
    );
    assert_locus_keeps_one_uncapped_x(&runner, locus, "after the copied activation resolved");
    runner.resolve_top();
    assert_completed(&runner);
    let index =
        assert_locus_keeps_one_uncapped_x(&runner, locus, "after the original activation resolved");

    runner
        .activate(locus, index)
        .x(3)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&locus].name, "Centaur Courser");
    let index = copy_ability_index(&runner, locus).expect("Locus keeps \"this ability\"");

    runner
        .activate(locus, index)
        .x(2)
        .target_object(bears)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&locus].name, "Grizzly Bears");
    assert!(copy_ability_index(&runner, locus).is_some());
}

// ---------------------------------------------------------------------------
// "This ability" is bound at announcement (maintainer review 2, F1)
// ---------------------------------------------------------------------------

/// Dimir Doppelganger, built from its Oracle text, on P0's battlefield.
fn add_dimir_doppelganger(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Dimir Doppelganger", 0, 2)
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text(DOPPELGANGER_ORACLE)
        .id()
}

/// Dimir Doppelganger enchanted by Metamorphic Alteration with the Doppelganger
/// itself chosen, so its ability comes from the Aura's copy effect; Grizzly
/// Bears and Centaur Courser in P0's graveyard; Disenchant in P1's hand.
/// Returns `(runner, doppelganger, alteration, bears, courser, disenchant)`.
fn metamorphic_doppelganger_board() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId, ObjectId)
{
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Colorless, 4),
            pool(ManaType::Blue, 4),
            pool(ManaType::Black, 4),
        ]
        .concat(),
    );
    scenario.with_mana_pool(
        P1,
        [pool(ManaType::White, 1), pool(ManaType::Colorless, 1)].concat(),
    );
    let doppelganger = add_dimir_doppelganger(&mut scenario);
    let alteration = printed(&mut scenario, P0, "Metamorphic Alteration", Zone::Hand);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let disenchant = printed(&mut scenario, P1, "Disenchant", Zone::Hand);
    let mut runner = scenario.build();

    // Metamorphic Alteration ruling: it can make a creature a copy of itself.
    runner
        .cast(alteration)
        .target_object(doppelganger)
        .copy_target(doppelganger)
        .resolve();
    assert_completed(&runner);
    (runner, doppelganger, alteration, bears, courser, disenchant)
}

/// The Doppelganger announces its ability (slot from the Aura's copy effect)
/// targeting Grizzly Bears; P1 casts Disenchant on the Aura in response and it
/// resolves. Stops with the activation waiting on the stack. Returns the
/// activated slot.
fn destroy_the_alteration_in_response(
    runner: &mut GameRunner,
    doppelganger: ObjectId,
    alteration: ObjectId,
    bears: ObjectId,
    disenchant: ObjectId,
) -> usize {
    let index = copy_ability_index(runner, doppelganger).expect("the Doppelganger's ability");
    // Reach-guards: the slot is a characteristic of the Aura's copy effect.
    assert!(
        matches!(
            runner.state().objects[&doppelganger].activated_ability_provenance(index),
            AbilityProvenance::Characteristic(CharacteristicSetRef::Copied(_))
        ),
        "CR 613.1a: the ability comes from the Aura's layer-1 copy effect"
    );
    assert!(
        aura_copy_effect_installed(runner, alteration),
        "the Aura's copy effect is installed"
    );

    announce_targeted_activation(runner, doppelganger, index, bears);
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority must be accepted");
    assert_priority(runner, P1);
    runner.cast(disenchant).target_object(alteration).commit();
    runner.resolve_top();

    // Reach-guards: the Aura is gone and so is its copy effect; the activation
    // still waits.
    assert_eq!(runner.state().objects[&alteration].zone, Zone::Graveyard);
    assert!(
        !aura_copy_effect_installed(runner, alteration),
        "CR 611.3b: the Aura's copy effect ended with the Aura"
    );
    assert_eq!(runner.state().stack.len(), 1, "the activation waits");
    index
}

/// F1 (maintainer review 2): Metamorphic Alteration ("Enchant creature / As
/// this Aura enters, choose a creature. / Enchanted creature is a copy of the
/// chosen creature.") enchants Dimir Doppelganger ("{1}{U}{B}: Exile target
/// creature card from a graveyard. This creature becomes a copy of that card,
/// except it has this ability.") with the Doppelganger itself chosen. The
/// Doppelganger activates the ability on Grizzly Bears; in response Disenchant
/// ("Destroy target artifact or enchantment.") destroys the Aura. The ability
/// resolves and the Doppelganger becomes Grizzly Bears with the ability
/// (CR 602.2a: the stack object "has the text of the ability that created it";
/// CR 113.7a; CR 707.9a; CR 611.3b: the Aura's copy effect ended), then uses it
/// on Centaur Courser and keeps it (Dimir Doppelganger ruling).
///
/// REVERT DISCRIMINATOR: at b1e46f386f the activation binds Characteristic(Copied) and reads that copy effect at resolution; Disenchant removed it, so after the activation resolves copy_ability_index(dopp) is None (maintainer review 2, F1).
#[test]
fn dimir_doppelganger_keeps_its_ability_when_metamorphic_alteration_is_destroyed_in_response() {
    let (mut runner, doppelganger, alteration, bears, courser, disenchant) =
        metamorphic_doppelganger_board();
    destroy_the_alteration_in_response(&mut runner, doppelganger, alteration, bears, disenchant);

    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    {
        let obj = &runner.state().objects[&doppelganger];
        assert_eq!(obj.name, "Grizzly Bears");
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(2), Some(2))
        );
    }
    let index = copy_ability_index(&runner, doppelganger).unwrap_or_else(|| {
        panic!(
            "CR 602.2a + CR 707.9a: the copy keeps \"this ability\", got {:?}",
            runner.state().objects[&doppelganger].abilities
        )
    });

    // The Bears copy uses the retained ability (Dimir Doppelganger ruling).
    runner
        .activate(doppelganger, index)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&courser].zone, Zone::Exile);
    let obj = &runner.state().objects[&doppelganger];
    assert_eq!(obj.name, "Centaur Courser");
    assert!(
        copy_ability_index(&runner, doppelganger).is_some(),
        "the Courser copy keeps the ability too, got {:?}",
        obj.abilities
    );
}

/// House rule (an old save is refused, never rescued) + CR 602.2a: a trusted
/// save of the F1 board, with the activation waiting on the stack and both its
/// "this ability" text stripped, decodes and is refused by the stack owner, both
/// with its usage key kept (the shape the released writer produced) and with the
/// usage key stripped too (a save from before 2026-11-05 has no usage key).
/// The current save restores, and the activation resolves keeping the ability.
#[test]
fn a_trusted_save_from_before_the_usage_key_is_refused_by_the_stack_owner() {
    let (mut runner, doppelganger, alteration, bears, _courser, disenchant) =
        metamorphic_doppelganger_board();
    destroy_the_alteration_in_response(&mut runner, doppelganger, alteration, bears, disenchant);
    let save = trusted_save(&runner);

    // The released writer's shape: the usage key is present, the bound text absent.
    let mut text_stripped = save.clone();
    let stack = text_stripped
        .pointer_mut("/state/stack")
        .expect("the trusted save holds the stack under `state`");
    assert!(strip_field(stack, "announced_this_ability") > 0);
    assert!(
        count_field(stack, "announced_usage_key") > 0,
        "the activation keeps its usage key"
    );
    assert_eq!(
        restore_refusal(text_stripped),
        PersistedRestoreError::LegacyAnnouncedThisAbilityNotRestorable
    );

    let mut stripped = save.clone();
    let stack = stripped
        .pointer_mut("/state/stack")
        .expect("the trusted save holds the stack under `state`");
    assert!(strip_field(stack, "announced_this_ability") > 0);
    assert!(strip_field(stack, "announced_usage_key") > 0);
    let error = restore_refusal(stripped);
    assert_eq!(
        error,
        PersistedRestoreError::LegacyAnnouncedThisAbilityNotRestorable
    );
    assert!(
        error
            .to_string()
            .starts_with("RESTORE_INCOMPATIBLE_ANNOUNCED_THIS_ABILITY:"),
        "{error}"
    );

    // Positive pair: the current save restores and completes correctly.
    let mut runner =
        GameRunner::from_state(restore_checked(save).expect("a current save restores"));
    assert!(
        !aura_copy_effect_installed(&runner, alteration),
        "the restored board no longer holds the Aura's copy effect"
    );
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&doppelganger].name, "Grizzly Bears");
    assert!(
        copy_ability_index(&runner, doppelganger).is_some(),
        "CR 707.9a: the restored activation keeps \"this ability\""
    );
}

/// House rule + CR 602.2a: the same refusal through the raw form of the checked
/// entry point, both with the usage key kept (the shape the released writer
/// produced) and with it stripped (a save from before 2026-11-05 has none).
#[test]
fn a_raw_save_from_before_the_usage_key_is_refused_by_the_stack_owner() {
    let (mut runner, doppelganger, alteration, bears, _courser, disenchant) =
        metamorphic_doppelganger_board();
    destroy_the_alteration_in_response(&mut runner, doppelganger, alteration, bears, disenchant);
    let save = raw_save(&runner);

    // The released writer's shape: the usage key is present, the bound text absent.
    let mut text_stripped = save.clone();
    let stack = text_stripped
        .pointer_mut("/stack")
        .expect("the raw save holds the stack at its root");
    assert!(strip_field(stack, "announced_this_ability") > 0);
    assert!(
        count_field(stack, "announced_usage_key") > 0,
        "the activation keeps its usage key"
    );
    assert_eq!(
        restore_refusal(text_stripped),
        PersistedRestoreError::LegacyAnnouncedThisAbilityNotRestorable
    );

    let mut stripped = save.clone();
    let stack = stripped
        .pointer_mut("/stack")
        .expect("the raw save holds the stack at its root");
    assert!(strip_field(stack, "announced_this_ability") > 0);
    assert!(strip_field(stack, "announced_usage_key") > 0);
    assert_eq!(
        restore_refusal(stripped),
        PersistedRestoreError::LegacyAnnouncedThisAbilityNotRestorable
    );

    // Positive pair: the unstripped raw save restores.
    restore_checked(save).expect("a current raw save restores");
}

/// Plain Dimir Doppelganger (its printed ability), Grizzly Bears and Centaur
/// Courser in P0's graveyard; the ability announced and parked at its target
/// prompt (two legal targets). Returns `(runner, doppelganger, bears)`.
fn doppelganger_at_its_target_prompt() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Colorless, 1),
            pool(ManaType::Blue, 1),
            pool(ManaType::Black, 1),
        ]
        .concat(),
    );
    let doppelganger = add_dimir_doppelganger(&mut scenario);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();
    let index = copy_ability_index(&runner, doppelganger).expect("the printed ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: doppelganger,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating the ability must be accepted");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for else {
        panic!(
            "CR 602.2b + CR 601.2c: the activation asks for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    (runner, doppelganger, bears)
}

/// House rule + CR 602.2a + CR 602.2b: a trusted save parked at the
/// activation's target prompt, with its "this ability" text and usage key
/// stripped but its announcement record kept (a save from before 2026-11-05
/// has no usage key), is refused by the in-flight owner through the record.
/// The current save restores and completes.
#[test]
fn a_save_at_the_target_prompt_from_before_the_usage_key_is_refused_by_its_announcement_record() {
    let (runner, doppelganger, bears) = doppelganger_at_its_target_prompt();
    let save = trusted_save(&runner);

    let mut stripped = save.clone();
    let waiting_for = stripped
        .pointer_mut("/state/waiting_for")
        .expect("the trusted save holds the prompt under `state`");
    assert!(strip_field(waiting_for, "announced_this_ability") > 0);
    assert!(strip_field(waiting_for, "announced_usage_key") > 0);
    // Reach-guard: the announcement record is the marker that refuses.
    assert!(
        count_field(waiting_for, "activation_record") > 0,
        "the parked activation keeps its announcement record"
    );
    assert_eq!(
        restore_refusal(stripped),
        PersistedRestoreError::LegacyAnnouncedThisAbilityNotRestorable
    );

    // Positive pair: the current save restores and completes correctly.
    let mut runner =
        GameRunner::from_state(restore_checked(save).expect("a current save restores"));
    choose_announced_target(&mut runner, bears);
    assert_priority(&runner, P0);
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&doppelganger].name, "Grizzly Bears");
    assert!(
        copy_ability_index(&runner, doppelganger).is_some(),
        "CR 707.9a: the restored activation keeps \"this ability\""
    );
}

/// House rule + CR 602.2a + CR 601.2c: a trusted save parked at the
/// activation's target prompt, with its "this ability" text, usage key and
/// announcement record all stripped (a save from before 2026-09-27 has no
/// announcement record), is refused by the in-flight owner because the prompt
/// it is parked at is only ever raised after the announcement. The positive
/// pair is the unstripped restore of
/// `a_save_at_the_target_prompt_from_before_the_usage_key_is_refused_by_its_announcement_record`.
#[test]
fn a_save_at_the_target_prompt_from_before_the_activation_record_is_refused_by_its_prompt() {
    let (runner, _doppelganger, _bears) = doppelganger_at_its_target_prompt();
    let mut stripped = trusted_save(&runner);
    let waiting_for = stripped
        .pointer_mut("/state/waiting_for")
        .expect("the trusted save holds the prompt under `state`");
    assert!(strip_field(waiting_for, "announced_this_ability") > 0);
    assert!(strip_field(waiting_for, "announced_usage_key") > 0);
    assert!(strip_field(waiting_for, "activation_record") > 0);
    // Reach-guard: the classified prompt is the refusing fact.
    assert_eq!(waiting_for["type"], "TargetSelection");
    let error = restore_refusal(stripped);
    assert_eq!(
        error,
        PersistedRestoreError::LegacyAnnouncedThisAbilityNotRestorable
    );
    assert!(
        error
            .to_string()
            .starts_with("RESTORE_INCOMPATIBLE_ANNOUNCED_THIS_ABILITY:"),
        "{error}"
    );
}

/// Volrath, the Shapestealer (verbatim Oracle text).
const VOLRATH_ORACLE: &str = "At the beginning of combat on your turn, put a -1/-1 counter on up to one target creature.\n{1}: Until your next turn, Volrath becomes a copy of target creature with a counter on it, except it's 7/5 and it has this ability.";
/// Training Grounds (verbatim Oracle text).
const TRAINING_GROUNDS: &str = "Activated abilities of creatures you control cost {2} less to activate. This effect can't reduce the mana in that cost to less than one mana.";
/// Suppression Field (verbatim Oracle text).
const SUPPRESSION_FIELD: &str =
    "Activated abilities cost {2} more to activate unless they're mana abilities.";

/// Copied from `activation_cost_reduction_election.rs`: a −`amount` reducer of
/// activated abilities of creatures you control with an optional floor.
fn reducer(amount: u32, minimum_mana: Option<u32>) -> StaticDefinition {
    StaticDefinition::new(StaticMode::ReduceAbilityCost {
        mode: CostModifyMode::Reduce,
        keyword: "activated".to_string(),
        amount,
        minimum_mana,
        dynamic_count: None,
        exemption: ActivationExemption::None,
        activator: None,
        targets: None,
        frequency: None,
    })
    .affected(TargetFilter::Typed(
        TypedFilter::creature().controller(ControllerRef::You),
    ))
}

/// Copied from `activation_cost_reduction_election.rs`: an unfloored
/// "activated abilities of creatures you control cost {N} less" reducer — the
/// Professor Hojo shape, which no printed card on this tree carries yet, so it
/// is built directly (synthetic).
fn unfloored_reducer(amount: u32) -> StaticDefinition {
    reducer(amount, None)
}

/// Positive control for the in-flight refusal (CR 601.2f + CR 602.2b +
/// CR 602.2a + CR 707.9a): Volrath's "{1}: ... becomes a copy of target creature with a
/// counter on it, except it's 7/5 and it has this ability." under Suppression
/// Field (+2: `{3}`), Training Grounds (−2, floor one mana) and an unfloored −2
/// reducer raises the cost-reduction election before the announcement (the two
/// orders lock `{0}` and `{1}`). A current trusted save parked there holds a
/// root that keeps "this ability" with no record, key or text yet; it restores,
/// and answering the election announces and binds the text, so Volrath becomes a
/// 7/5 Grizzly Bears with the ability.
#[test]
fn a_save_parked_before_the_announcement_still_restores_and_keeps_this_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 3));
    let volrath = scenario
        .add_creature(P0, "Volrath, the Shapestealer", 7, 5)
        .as_legendary()
        .with_subtypes(vec!["Phyrexian", "Shapeshifter"])
        .from_oracle_text(VOLRATH_ORACLE)
        .id();
    scenario.add_enchantment_from_oracle(P0, "Training Grounds", TRAINING_GROUNDS);
    scenario.add_enchantment_from_oracle(P0, "Suppression Field", SUPPRESSION_FIELD);
    scenario
        .add_creature(P0, "Reducer", 1, 1)
        .with_static_definition(unfloored_reducer(2));
    // Two creatures with a counter, so the target is chosen at a prompt.
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    scenario.with_counter(bears, CounterType::Plus1Plus1, 1);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    scenario.with_counter(courser, CounterType::Plus1Plus1, 1);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let index = copy_ability_index(&runner, volrath).expect("Volrath's copy ability");

    runner
        .act(GameAction::ActivateAbility {
            source_id: volrath,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating the ability must be accepted");
    let WaitingFor::OrderCostReductions {
        pending_cast,
        outcomes,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "CR 601.2f: the two reductions lock different totals, got {:?}",
            runner.state().waiting_for
        );
    };
    // Reach-guards: this is the unstamped proposal that keeps "this ability".
    assert!(pending_cast.ability.ability_index.is_none());
    assert!(pending_cast.ability.activation_record.is_none());
    assert!(pending_cast.ability.announced_usage_key.is_none());
    assert!(pending_cast
        .ability
        .context
        .announced_this_ability
        .is_none());
    assert!(chain_has_become_copy(&pending_cast.ability));
    assert!(outcomes.len() > 1, "the election offers {outcomes:?}");
    let order = outcomes[0].order.clone();

    let mut runner = GameRunner::from_state(
        restore_checked(trusted_save(&runner)).expect("a current save restores"),
    );
    runner
        .act(GameAction::OrderCostReductions {
            order,
            hybrid_announcement: vec![],
        })
        .expect("the election must be accepted");
    choose_announced_target(&mut runner, bears);
    assert_priority(&runner, P0);
    runner.resolve_top();
    assert_completed(&runner);
    let obj = &runner.state().objects[&volrath];
    assert_eq!(obj.name, "Grizzly Bears");
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(7), Some(5)),
        "except it's 7/5"
    );
    assert!(
        retained_copy_ability(&runner, volrath).is_some(),
        "CR 707.9a: the copy keeps \"this ability\", got {:?}",
        obj.abilities
    );
}

// ---------------------------------------------------------------------------
// A granted ability whose donor has left (Quicksilver Elemental through Kraj)
// ---------------------------------------------------------------------------

/// Quicksilver Elemental's own "{U}: This creature gains all activated
/// abilities of target creature until end of turn." slot.
fn quicksilver_gain_ability(runner: &GameRunner, quicksilver: ObjectId) -> usize {
    runner.state().objects[&quicksilver]
        .abilities
        .iter()
        .position(|ability| !has_become_copy(ability))
        .expect("Quicksilver Elemental's printed {U} ability")
}

/// CR 611.2c + CR 400.7 + CR 707.2: Experiment Kraj ("Experiment Kraj has all
/// activated abilities of each other creature with a +1/+1 counter on it.")
/// has the ability of Dimir Doppelganger (with a +1/+1 counter); Quicksilver
/// Elemental ("{U}: This creature gains all activated abilities of target
/// creature until end of turn.") gains it from Kraj; Murder ("Destroy target
/// creature.") destroys the Doppelganger. Quicksilver then announces the
/// Doppelganger ability, in the same step, on Grizzly Bears. Quicksilver
/// becomes Grizzly Bears with the selected ability (CR 602.2a, CR 707.9a) and
/// uses it again on Centaur Courser.
#[test]
fn quicksilver_elemental_keeps_a_doppelganger_ability_it_gained_through_kraj_after_the_doppelganger_died(
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Blue, 4),
            pool(ManaType::Black, 5),
            pool(ManaType::Colorless, 4),
        ]
        .concat(),
    );
    let kraj = printed(&mut scenario, P0, "Experiment Kraj", Zone::Battlefield);
    let quicksilver = printed(
        &mut scenario,
        P0,
        "Quicksilver Elemental",
        Zone::Battlefield,
    );
    let doppelganger = add_dimir_doppelganger(&mut scenario);
    scenario.with_counter(doppelganger, CounterType::Plus1Plus1, 1);
    let murder = printed(&mut scenario, P0, "Murder", Zone::Hand);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let old = stamp(&runner, doppelganger);

    // Reach-guard: Kraj's copy ability is a grant stamped with the Doppelganger.
    let kraj_index = granted_copy_ability(&runner, kraj);
    assert_eq!(
        runner.state().objects[&kraj].abilities[kraj_index].granting_object,
        Some(old)
    );
    let gain = quicksilver_gain_ability(&runner, quicksilver);
    runner
        .activate(quicksilver, gain)
        .target_object(kraj)
        .resolve();
    assert_completed(&runner);
    assert!(
        stamped_copy_ability(&runner, quicksilver, old).is_some(),
        "CR 611.2c: Quicksilver's grant snapshots the stamped Doppelganger ability, got {:?}",
        runner.state().objects[&quicksilver].abilities
    );

    runner.cast(murder).target_object(doppelganger).resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&doppelganger].zone, Zone::Graveyard);
    assert!(
        copy_ability_index(&runner, kraj).is_none(),
        "Kraj's grant ended with the Doppelganger"
    );
    let index = stamped_copy_ability(&runner, quicksilver, old)
        .expect("Quicksilver still has the ability until end of turn");

    announce_targeted_activation(&mut runner, quicksilver, index, bears);
    // The selected grant still names the departed incarnation.
    assert_eq!(
        stacked_activation_key(&runner, quicksilver).provenance,
        Some(old)
    );
    assert_ne!(
        runner.state().objects[&doppelganger].incarnation,
        old.incarnation
    );
    assert!(
        has_become_copy(&stacked_this_ability(&runner, quicksilver)),
        "CR 602.2a: the announcement bound the Doppelganger text"
    );
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&quicksilver].name, "Grizzly Bears");
    // The until-end-of-turn grant still gives a granted copy ability, so the
    // retained one is told apart by its provenance.
    let retained = retained_copy_ability(&runner, quicksilver).unwrap_or_else(|| {
        panic!(
            "CR 707.9a: the copy keeps \"this ability\", got {:?}",
            runner.state().objects[&quicksilver].abilities
        )
    });

    runner
        .activate(quicksilver, retained)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&courser].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&quicksilver].name, "Centaur Courser");
    assert!(retained_copy_ability(&runner, quicksilver).is_some());
}

/// The board of the cross-step rows, in main 2.
struct QuicksilverKrajBoard {
    runner: GameRunner,
    quicksilver: ObjectId,
    doppelganger: ObjectId,
    bears: ObjectId,
    courser: ObjectId,
    /// The Doppelganger's battlefield incarnation, which Kraj's grant stamps.
    old: ObjectIncarnationRef,
}

/// Experiment Kraj, Quicksilver Elemental and Dimir Doppelganger (with a +1/+1
/// counter) on P0's battlefield; Grizzly Bears and Centaur Courser in P0's
/// graveyard. Main 1: Quicksilver's {U} on Kraj, then Murder on the
/// Doppelganger. Then the game moves through combat to main 2, where P0's pool
/// is refilled (CR 500.5 emptied it). Only reach-guards that hold at
/// b1e46f386f too.
fn quicksilver_kraj_board_in_main_2() -> QuicksilverKrajBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Quicksilver's {U}, then Murder {1}{B}{B}.
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Blue, 1),
            pool(ManaType::Black, 2),
            pool(ManaType::Colorless, 1),
        ]
        .concat(),
    );
    let kraj = printed(&mut scenario, P0, "Experiment Kraj", Zone::Battlefield);
    let quicksilver = printed(
        &mut scenario,
        P0,
        "Quicksilver Elemental",
        Zone::Battlefield,
    );
    let doppelganger = add_dimir_doppelganger(&mut scenario);
    scenario.with_counter(doppelganger, CounterType::Plus1Plus1, 1);
    let murder = printed(&mut scenario, P0, "Murder", Zone::Hand);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let old = stamp(&runner, doppelganger);

    // Main 1. Reach-guard: Kraj's copy ability is a grant stamped `old`.
    let kraj_index = granted_copy_ability(&runner, kraj);
    assert_eq!(
        runner.state().objects[&kraj].abilities[kraj_index].granting_object,
        Some(old)
    );
    let gain = quicksilver_gain_ability(&runner, quicksilver);
    runner
        .activate(quicksilver, gain)
        .target_object(kraj)
        .resolve();
    assert_completed(&runner);
    assert!(
        stamped_copy_ability(&runner, quicksilver, old).is_some(),
        "CR 611.2c: Quicksilver's grant snapshots the stamped Doppelganger ability, got {:?}",
        runner.state().objects[&quicksilver].abilities
    );
    runner.cast(murder).target_object(doppelganger).resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&doppelganger].zone, Zone::Graveyard);
    assert!(
        copy_ability_index(&runner, kraj).is_none(),
        "Kraj's grant ended with the Doppelganger"
    );

    // Main 2.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[])
        .expect("declaring no attackers must be accepted");
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert_priority(&runner, P0);
    assert!(
        stamped_copy_ability(&runner, quicksilver, old).is_some(),
        "CR 611.2a: Quicksilver still has the ability until end of turn"
    );
    assert!(
        a_live_grant_names(&runner, old),
        "the live grant still names the departed Doppelganger"
    );
    // Board setup, not a prompt answer: two {1}{U}{B} activations.
    for kind in [ManaType::Blue, ManaType::Black, ManaType::Colorless] {
        for unit in pool(kind, 2) {
            runner.state_mut().players[0].mana_pool.add(unit);
        }
    }
    QuicksilverKrajBoard {
        runner,
        quicksilver,
        doppelganger,
        bears,
        courser,
        old,
    }
}

/// CR 611.2c + CR 611.2a + CR 514.2 + CR 400.7 + CR 707.2 + CR 608.2h +
/// CR 602.2a + CR 707.9a: Experiment Kraj ("Experiment Kraj has all activated
/// abilities of each other creature with a +1/+1 counter on it.") has the
/// ability of Dimir Doppelganger ("{1}{U}{B}: Exile target creature card from a
/// graveyard. This creature becomes a copy of that card, except it has this
/// ability."); in main 1 Quicksilver Elemental ("{U}: This creature gains all
/// activated abilities of target creature until end of turn.") gains it from
/// Kraj, and Murder ("Destroy target creature.") destroys the Doppelganger. The
/// grant is fixed in main 1 and lasts until cleanup, so in main 2 Quicksilver
/// still has and can announce the ability. Quicksilver becomes Grizzly Bears
/// with the ability and uses it again on Centaur Courser. The donor's last-known
/// values remain available while the grant names it and are dropped after the
/// grant ends.
#[test]
fn quicksilver_elemental_keeps_a_doppelganger_ability_from_kraj_in_main_2_after_the_doppelganger_died_in_main_1(
) {
    let QuicksilverKrajBoard {
        mut runner,
        quicksilver,
        doppelganger,
        bears,
        courser,
        old,
    } = quicksilver_kraj_board_in_main_2();
    // Positive half of the drop pair: the values are kept across the steps.
    assert!(
        has_last_known_values(&runner, old),
        "CR 608.2h: the departed Doppelganger's last-known copiable values are kept"
    );
    let index = stamped_copy_ability(&runner, quicksilver, old)
        .expect("Quicksilver still has the stamped ability");

    announce_targeted_activation(&mut runner, quicksilver, index, bears);
    assert_eq!(
        stacked_activation_key(&runner, quicksilver).provenance,
        Some(old)
    );
    assert_ne!(
        runner.state().objects[&doppelganger].incarnation,
        old.incarnation,
        "the live object is a different incarnation from the stamped donor"
    );
    assert!(
        has_become_copy(&stacked_this_ability(&runner, quicksilver)),
        "CR 602.2a: the announcement bound the Doppelganger text"
    );
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&quicksilver].name, "Grizzly Bears");
    let retained = retained_copy_ability(&runner, quicksilver).unwrap_or_else(|| {
        panic!(
            "CR 707.9a: the copy keeps \"this ability\", got {:?}",
            runner.state().objects[&quicksilver].abilities
        )
    });
    {
        let ability = &runner.state().objects[&quicksilver].abilities[retained];
        assert_eq!(
            ability.granting_object, None,
            "CR 707.9a: the copy keeps the ability's text, not the grant"
        );
        assert!(ability.grant_chain.is_empty());
    }

    runner
        .activate(quicksilver, retained)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&courser].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&quicksilver].name, "Centaur Courser");
    assert!(retained_copy_ability(&runner, quicksilver).is_some());

    // CR 514.2: the grant ends in cleanup; the next step transition drops the
    // values it kept (negative half, on the same key).
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert!(
        !a_live_grant_names(&runner, old),
        "the until-end-of-turn grant has ended"
    );
    assert!(
        !has_last_known_values(&runner, old),
        "the kept values go once no live grant names them"
    );
}

/// House rule (an old save is refused, never rescued) + CR 611.2c: a trusted
/// save in main 2 of the cross-step board, written before step transitions
/// kept the values a live grant names (the Doppelganger's last-known copiable
/// values already dropped), is refused. The current save restores and the
/// ability keeps "this ability".
#[test]
fn a_trusted_save_from_before_the_step_keep_is_refused_by_the_live_grant() {
    let board = quicksilver_kraj_board_in_main_2();
    let save = trusted_save(&board.runner);

    let mut stripped = save.clone();
    assert_eq!(
        strip_object_entry(
            &mut stripped,
            "/state/lki_copiable_values_by_incarnation",
            board.doppelganger,
        ),
        1,
        "the save holds the Doppelganger's last-known copiable values"
    );
    let error = restore_refusal(stripped);
    assert_eq!(
        error,
        PersistedRestoreError::LegacyGrantedAbilityDonorValuesNotRestorable
    );
    assert!(
        error
            .to_string()
            .starts_with("RESTORE_INCOMPATIBLE_GRANTED_ABILITY_DONOR_VALUES:"),
        "{error}"
    );

    // Positive pair: the current save (with the main-2 pool) restores and completes.
    let mut runner =
        GameRunner::from_state(restore_checked(save).expect("a current save restores"));
    let index = stamped_copy_ability(&runner, board.quicksilver, board.old)
        .expect("Quicksilver still has the stamped ability");
    announce_targeted_activation(&mut runner, board.quicksilver, index, board.bears);
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(
        runner.state().objects[&board.quicksilver].name,
        "Grizzly Bears"
    );
    assert!(
        retained_copy_ability(&runner, board.quicksilver).is_some(),
        "CR 707.9a: the restored activation keeps \"this ability\""
    );
}

/// House rule + CR 611.2c: the same refusal through the raw form of the checked
/// entry point (a save written before step transitions kept the values a live
/// grant names).
#[test]
fn a_raw_save_from_before_the_step_keep_is_refused_by_the_live_grant() {
    let board = quicksilver_kraj_board_in_main_2();
    let save = raw_save(&board.runner);

    let mut stripped = save.clone();
    assert_eq!(
        strip_object_entry(
            &mut stripped,
            "/lki_copiable_values_by_incarnation",
            board.doppelganger,
        ),
        1,
        "the save holds the Doppelganger's last-known copiable values"
    );
    assert_eq!(
        restore_refusal(stripped),
        PersistedRestoreError::LegacyGrantedAbilityDonorValuesNotRestorable
    );

    // Positive pair: the unstripped raw save restores.
    restore_checked(save).expect("a current raw save restores");
}

const GRELL: &str = "Aberrant Tinkering — When this creature enters and at the beginning of your upkeep, each Horror you control gains all activated abilities of target artifact an opponent controls until end of turn. You may spend blue mana as though it were mana of any color to activate those abilities.";
const MIZZIUM: &str = "{3}: This artifact becomes a copy of target artifact until end of turn.\n{1}{U}{R}: This artifact becomes a copy of target artifact, except it has this ability.";

fn add_grell(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    use engine::types::mana::{ManaCost, ManaCostShard};

    scenario
        .add_creature_to_hand_from_oracle(player, "Grell Philosopher", 1, 4, GRELL)
        .with_subtypes(vec!["Horror", "Wizard"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .id()
}

fn mizzium_permanent_copy_ability(runner: &GameRunner, holder: ObjectId) -> Option<usize> {
    use engine::types::ability::AbilityCost;
    use engine::types::mana::{ManaCost, ManaCostShard};

    runner.state().objects[&holder]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost.as_ref(),
                Some(AbilityCost::Mana {
                    cost: ManaCost::Cost { shards, generic: 1 },
                }) if shards.as_slice() == [ManaCostShard::Blue, ManaCostShard::Red]
            ) && has_become_copy(ability)
        })
}

fn cast_grell_and_grant(runner: &mut GameRunner, grell: ObjectId, donor: ObjectId) {
    cast_spell_action(runner, grell);
    runner.resolve_top();
    let prompt = choose_trigger_target(runner, donor);
    assert_eq!(prompt.source, Some(grell));
    runner.resolve_top();
    assert_completed(runner);
}

fn fund_mana_pool(runner: &mut GameRunner, player: PlayerId, kinds: [ManaType; 3]) {
    for kind in kinds {
        runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .expect("the test player receives mana");
    }
}

/// CR 602.2a + CR 611.2c + CR 707.9a: a snapshot still has the selected
/// ability's text when its original donor has different copiable values.
#[test]
fn quicksilver_keeps_the_snapshot_ability_after_the_doppelganger_changes() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            pool(ManaType::Blue, 3),
            pool(ManaType::Black, 1),
            pool(ManaType::Colorless, 2),
        ]
        .concat(),
    );
    let kraj = printed(&mut scenario, P0, "Experiment Kraj", Zone::Battlefield);
    let quicksilver = printed(
        &mut scenario,
        P0,
        "Quicksilver Elemental",
        Zone::Battlefield,
    );
    let doppelganger = add_dimir_doppelganger(&mut scenario);
    scenario.with_counter(doppelganger, CounterType::Plus1Plus1, 1);
    let alteration = printed(&mut scenario, P0, "Metamorphic Alteration", Zone::Hand);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();

    evaluate_layers(runner.state_mut());
    let donor = stamp(&runner, doppelganger);
    let gain = quicksilver_gain_ability(&runner, quicksilver);
    runner
        .activate(quicksilver, gain)
        .target_object(kraj)
        .resolve();
    assert_completed(&runner);
    assert!(stamped_copy_ability(&runner, quicksilver, donor).is_some());

    runner
        .cast(alteration)
        .target_object(doppelganger)
        .copy_target(quicksilver)
        .resolve();
    assert_completed(&runner);
    assert_eq!(stamp(&runner, doppelganger), donor);
    assert_eq!(
        runner.state().objects[&doppelganger].name,
        "Quicksilver Elemental"
    );
    assert_eq!(copy_ability_count(&runner, doppelganger), 0);

    let borrowed = stamped_copy_ability(&runner, quicksilver, donor)
        .expect("Quicksilver can still announce the selected snapshot");
    runner
        .activate(quicksilver, borrowed)
        .target_object(bears)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&quicksilver].name, "Grizzly Bears");

    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("no attackers");
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_priority(&runner, P1);
    assert!(stamped_copy_ability(&runner, quicksilver, donor).is_none());
    let retained = retained_copy_ability(&runner, quicksilver)
        .expect("the Grizzly Bears copy keeps the selected ability after the snapshot expires");

    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0");
    assert_priority(&runner, P0);
    fund_mana_pool(
        &mut runner,
        P0,
        [ManaType::Colorless, ManaType::Blue, ManaType::Black],
    );
    runner
        .activate(quicksilver, retained)
        .target_object(courser)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&courser].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&quicksilver].name, "Centaur Courser");
}

/// CR 609.4b + CR 707.9a: Grell's payment permission belongs to the loan,
/// while Mizzium's permanent copy retains its activated ability.
#[test]
fn grell_keeps_mizziums_copy_ability_without_its_blue_mana_permission() {
    use engine::ai_support::legal_actions_full;
    use engine::game::engine::EngineError;
    use engine::types::mana::ManaColor;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [pool(ManaType::Blue, 1), pool(ManaType::Colorless, 1)].concat(),
    );
    let grell = add_grell(&mut scenario, P0);
    let mizzium = scenario
        .add_artifact_from_oracle(P1, "Mizzium Transreliquat", MIZZIUM)
        .id();
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::White);
    let burst = printed(&mut scenario, P0, "Burst of Energy", Zone::Hand);
    let ring = printed(&mut scenario, P1, "Sol Ring", Zone::Battlefield);
    let ingot = printed(&mut scenario, P1, "Darksteel Ingot", Zone::Battlefield);
    let mut runner = scenario.build();

    let tap_mountain = |runner: &mut GameRunner| {
        let tap = legal_actions_full(runner.state())
            .2
            .get(&mountain)
            .into_iter()
            .flatten()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .cloned()
            .expect("Mountain offers red mana");
        runner.act(tap).expect("Mountain produces red mana");
    };
    // Mountain pays part of Grell's cost and stays tapped through P1's upkeep.
    tap_mountain(&mut runner);
    cast_grell_and_grant(&mut runner, grell, mizzium);
    let borrowed = mizzium_permanent_copy_ability(&runner, grell)
        .expect("Grell gains Mizzium's permanent copy ability");
    assert!(runner.state().objects[&grell].abilities[borrowed]
        .granted_activation_mana_spending(stamp(&runner, grell))
        .is_some());
    fund_mana_pool(
        &mut runner,
        P0,
        [ManaType::Colorless, ManaType::Blue, ManaType::Blue],
    );
    runner
        .activate(grell, borrowed)
        .target_object(ring)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&grell].name, "Sol Ring");
    assert!(
        runner.state().players[0].mana_pool.is_empty(),
        "the second blue paid for red"
    );

    // After Grell becomes an artifact, P0 has no creatures to attack with.
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_priority(&runner, P1);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0");
    assert_priority(&runner, P0);
    assert_eq!(
        copy_ability_count(&runner, grell),
        1,
        "the temporary grant expired"
    );
    let retained = retained_copy_ability(&runner, grell).expect("Sol Ring has the retained slot");

    fund_mana_pool(
        &mut runner,
        P0,
        [ManaType::Colorless, ManaType::Blue, ManaType::Blue],
    );
    assert!(runner.state().objects[&mountain].tapped);
    let activation = GameAction::ActivateAbility {
        source_id: grell,
        ability_index: retained,
        payment_mode: CastPaymentMode::Manual,
    };
    runner
        .act(activation.clone())
        .expect("the retained ability can be announced");
    choose_announced_target(&mut runner, ingot);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let blue_payment = runner.act(GameAction::PassPriority);
    assert!(
        matches!(blue_payment, Err(EngineError::ActionNotAllowed(ref reason))
        if reason == "Cannot pay mana cost"),
        "blue cannot pay for red: {:?}",
        blue_payment.err()
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    runner
        .act(GameAction::CancelCast)
        .expect("the unpaid activation can be cancelled");
    assert_completed(&runner);
    assert_priority(&runner, P0);

    runner.cast(burst).target_object(mountain).resolve();
    assert_completed(&runner);
    assert!(!runner.state().objects[&mountain].tapped);
    assert_priority(&runner, P1);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0 after Burst of Energy");
    assert_priority(&runner, P0);
    runner
        .act(activation)
        .expect("the retained ability can be announced again");
    choose_announced_target(&mut runner, ingot);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    tap_mountain(&mut runner);
    runner
        .act(GameAction::PassPriority)
        .expect("the same activation accepts the red payment");
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&grell].name, "Darksteel Ingot");
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    assert!(runner.state().players[0]
        .mana_pool
        .units()
        .all(|unit| unit.color != ManaType::Red));
}

/// CR 602.5c + CR 609.4b + CR 707.9a: a Grell loan of a Locus ability
/// has both a per-turn use limit and a mana concession. Making that ability
/// part of a copy leaves the use limit and payment permission with the grant.
#[test]
fn grell_retains_the_locus_copy_ability_without_the_acquisition_limit() {
    use engine::types::ability::AbilityCost;
    use engine::types::game_state::PayCostKind;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Island"]);
    scenario.with_mana_pool(
        P0,
        [pool(ManaType::Blue, 5), pool(ManaType::Colorless, 4)].concat(),
    );
    let jewel = printed(&mut scenario, P0, "The Enigma Jewel", Zone::Battlefield);
    let ensoul = printed(&mut scenario, P0, "Ensoul Artifact", Zone::Hand);
    let changeling = printed(&mut scenario, P0, "Amoeboid Changeling", Zone::Battlefield);
    let p0_grell = add_grell(&mut scenario, P0);
    let p1_grell = add_grell(&mut scenario, P1);
    let net = printed(&mut scenario, P1, "Braided Net", Zone::Battlefield);
    let mizzium = scenario
        .add_artifact_from_oracle(P0, "Mizzium Transreliquat", MIZZIUM)
        .id();
    let ring = printed(&mut scenario, P0, "Sol Ring", Zone::Battlefield);
    let ingot = printed(&mut scenario, P1, "Darksteel Ingot", Zone::Battlefield);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Horror", "Wizard"].map(str::to_owned).to_vec();

    runner.cast(ensoul).target_object(jewel).resolve();
    assert_completed(&runner);
    runner
        .activate(changeling, 0)
        .target_object(jewel)
        .resolve();
    assert_completed(&runner);
    assert!(runner.state().objects[&jewel]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Horror"));
    cast_grell_and_grant(&mut runner, p0_grell, net);
    let craft = runner.state().objects[&jewel].abilities.iter().position(|ability| {
        matches!(
            ability.cost.as_ref(),
            Some(AbilityCost::Composite { costs }) if costs.iter().any(|cost| matches!(cost, AbilityCost::ExileMaterials { .. }))
        )
    }).expect("the animated Horror borrows Braided Net's Craft");
    runner
        .act(GameAction::ActivateAbility {
            source_id: jewel,
            ability_index: craft,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Jewel can activate the borrowed Craft");
    let WaitingFor::PayCost {
        kind: PayCostKind::ExileMaterials { .. },
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Craft must ask for an artifact material");
    };
    assert!(choices.contains(&mizzium));
    runner
        .act(GameAction::SelectCards {
            cards: vec![mizzium],
        })
        .expect("Mizzium can be exiled as Craft material");
    runner.resolve_top();
    assert_completed(&runner);
    assert_eq!(
        runner.state().objects[&jewel].name,
        "Locus of Enlightenment"
    );
    assert_eq!(runner.state().objects[&mizzium].zone, Zone::Exile);

    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_priority(&runner, P1);

    fund_mana_pool(
        &mut runner,
        P1,
        [ManaType::Colorless, ManaType::Colorless, ManaType::Blue],
    );
    cast_grell_and_grant(&mut runner, p1_grell, jewel);
    let original = stamp(&runner, mizzium);
    let borrowed = mizzium_permanent_copy_ability(&runner, p1_grell)
        .expect("Grell borrows the Craft material's permanent copy ability");
    let borrowed_definition = &runner.state().objects[&p1_grell].abilities[borrowed];
    assert_eq!(borrowed_definition.granting_object, Some(original));
    assert!(borrowed_definition
        .activation_restrictions
        .contains(&ActivationRestriction::OnlyOnceEachTurn));
    assert!(borrowed_definition
        .granted_activation_mana_spending(stamp(&runner, p1_grell))
        .is_some());
    fund_mana_pool(
        &mut runner,
        P1,
        [ManaType::Colorless, ManaType::Blue, ManaType::Blue],
    );
    runner
        .activate(p1_grell, borrowed)
        .target_object(ring)
        .resolve();
    assert_completed(&runner);
    assert_eq!(runner.state().objects[&p1_grell].name, "Sol Ring");

    let retained =
        retained_copy_ability(&runner, p1_grell).expect("Sol Ring has the retained slot");
    assert!(
        !runner.state().objects[&p1_grell].abilities[retained]
            .activation_restrictions
            .contains(&ActivationRestriction::OnlyOnceEachTurn),
        "the retained slot must not carry Locus's once-per-turn limit"
    );
    for (target, name) in [(ingot, "Darksteel Ingot"), (net, "Braided Net")] {
        let retained =
            retained_copy_ability(&runner, p1_grell).expect("the copy keeps the ability");
        fund_mana_pool(
            &mut runner,
            P1,
            [ManaType::Colorless, ManaType::Blue, ManaType::Red],
        );
        runner
            .activate(p1_grell, retained)
            .target_object(target)
            .resolve();
        assert_completed(&runner);
        assert_eq!(runner.state().objects[&p1_grell].name, name);
    }
}

fn assert_legacy_unbound_cost_prompt_is_refused(runner: &GameRunner, root: &str) {
    let save = raw_save(runner);
    restore_checked(save.clone()).expect("the saved announcement with its bound text restores");
    let mut legacy = save;
    let pending = legacy
        .pointer_mut(root)
        .expect("the raw save holds the pending activation");

    for field in [
        "announced_this_ability",
        "announced_usage_key",
        "activation_record",
    ] {
        assert!(
            strip_field(pending, field) > 0,
            "the current root carries {field}"
        );
    }
    assert_eq!(
        restore_refusal(legacy),
        PersistedRestoreError::LegacyAnnouncedThisAbilityNotRestorable
    );
}

/// v0.94.0 wrote the selected slot before X was chosen. The cost-order
/// election after X therefore owns an already-announced retaining activation.
#[test]
fn legacy_lazav_cost_order_after_x_is_refused() {
    const TORTOISE: &str = "Whenever this creature enters or attacks, mill three cards, then return a land card from your graveyard to the battlefield tapped.\nActivated abilities of lands you control cost {1} less to activate.\nLand creatures you control get +1/+1.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 2));
    let lazav = printed(
        &mut scenario,
        P0,
        "Lazav, the Multifarious",
        Zone::Battlefield,
    );
    printed(
        &mut scenario,
        P0,
        "Ashaya, Soul of the Wild",
        Zone::Battlefield,
    );
    printed(&mut scenario, P0, "Training Grounds", Zone::Battlefield);
    scenario.add_creature_from_oracle(P0, "Blossoming Tortoise", 3, 3, TORTOISE);
    printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let index = copy_ability_index(&runner, lazav).expect("Lazav's copy ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: lazav,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Lazav can announce its ability");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { .. }
    ));
    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("X=2 reaches the cost-order election");
    let WaitingFor::OrderCostReductions { pending_cast, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the post-X cost-order election, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(pending_cast.ability.ability_index, Some(index));
    assert_legacy_unbound_cost_prompt_is_refused(&runner, "/waiting_for");
}

/// v0.94.0 offered K'rrik's payment choice after the Doppelganger's target
/// was chosen. This parked activation already had the released slot stamp.
#[test]
fn legacy_doppelganger_phyrexian_payment_is_refused() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [pool(ManaType::Colorless, 1), pool(ManaType::Blue, 1)].concat(),
    );
    let doppelganger = add_dimir_doppelganger(&mut scenario);
    printed(
        &mut scenario,
        P0,
        "K'rrik, Son of Yawgmoth",
        Zone::Battlefield,
    );
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let index = copy_ability_index(&runner, doppelganger).expect("the copy ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: doppelganger,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Doppelganger can announce its activation");
    choose_announced_target(&mut runner, bears);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PhyrexianPayment { .. }
        ),
        "expected the post-target payment prompt, got {:?}",
        runner.state().waiting_for
    );
    let pending = runner
        .state()
        .pending_cast
        .as_ref()
        .expect("the payment owns the pending activation");
    assert_eq!(pending.ability.ability_index, Some(index));
    assert_legacy_unbound_cost_prompt_is_refused(&runner, "/pending_cast");
}
