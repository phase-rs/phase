//! Integration tests for Springheart Nantuko's bestow landfall trigger
//! (GitHub issue #437).
//!
//! Oracle text:
//!   Bestow {1}{G}
//!   Enchanted creature gets +1/+1.
//!   Landfall — Whenever a land you control enters, you may pay {1}{G} if this
//!   permanent is attached to a creature you control. If you do, create a token
//!   that's a copy of that creature. If you didn't create a token this way,
//!   create a 1/1 green Insect creature token.
//!
//! Three defects were fixed:
//!   (a) the parser emitted `CopyTokenOf { target: ParentTarget }` — "that
//!       creature" is the enchanted host, so it must be `AttachedTo`
//!       (CR 303.4 + CR 702.103);
//!   (c) the Insect fallback depends on who actually created a token,
//!       including when Nantuko’s controller declines the cost (CR 608.2c);
//!   plus an empty-host `CopyTokenOf` no-op (CR 609.3) so an unattached
//!   Springheart does not error.
//!
//! These tests drive the real `apply` pipeline — land drop, trigger
//! resolution, and the optional-effect decision are all submitted as
//! `GameAction`s.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SPRINGHEART_ORACLE: &str = "Bestow {1}{G}\n\
Enchanted creature gets +1/+1.\n\
Landfall — Whenever a land you control enters, you may pay {1}{G} if this \
permanent is attached to a creature you control. If you do, create a token \
that's a copy of that creature. If you didn't create a token this way, create \
a 1/1 green Insect creature token.";

const HALVING_SEASON: &str = "If an opponent would create one or more tokens, they create half that many of each of those kinds of tokens instead, rounded down.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";

/// Count battlefield Insect creature tokens controlled by P0.
fn insect_token_count(runner: &engine::game::scenario::GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| {
            o.is_token
                && o.zone == Zone::Battlefield
                && o.controller == P0
                && o.card_types.subtypes.iter().any(|s| s == "Insect")
        })
        .count()
}

fn landfall_source(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Springheart Nantuko", 1, 1)
        .as_enchantment()
        .from_oracle_text_with_keywords(&["Bestow"], SPRINGHEART_ORACLE)
        .id()
}

fn fund_landfall(scenario: &mut GameScenario) {
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
}

fn start_landfall(runner: &mut GameRunner, forest: ObjectId, nantuko: ObjectId) {
    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("P0 plays Forest");
    assert_eq!(runner.state().stack.len(), 1, "landfall triggers");
    assert_eq!(runner.state().stack[0].source_id, nantuko);
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner
            .act(GameAction::PassPriority)
            .expect("pass on landfall");
    }
}

fn decide_payment(runner: &mut GameRunner, nantuko: ObjectId, accept: bool) -> Vec<GameEvent> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == nantuko
        ),
        "expected Nantuko's optional payment, got {:?}",
        runner.state().waiting_for
    );
    let result = runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("decide on Nantuko's payment");
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        if accept { 0 } else { 2 }
    );
    result.events
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution left {:?}",
        runner.state().waiting_for
    );
}

fn add_sprout(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Sprout",
            true,
            "Create a 1/1 green Saproling creature token.",
        )
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn prior_token(runner: &GameRunner, subtype: &str) -> ObjectId {
    let [token] = runner.state().last_created_token_ids.as_slice() else {
        panic!("the prior creation must publish its single token");
    };
    assert_prior_token(runner, *token, subtype);
    *token
}

fn assert_prior_token(runner: &GameRunner, token: ObjectId, subtype: &str) {
    let object = &runner.state().objects[&token];
    assert!(object.is_token && object.zone == Zone::Battlefield);
    assert_eq!((object.owner, object.controller), (P0, P0));
    assert!(object
        .card_types
        .subtypes
        .iter()
        .any(|actual| actual == subtype));
}

fn landfall_births(runner: &GameRunner, skip: usize) -> Vec<(&str, PlayerId, Zone)> {
    runner
        .state()
        .created_tokens_this_turn
        .iter()
        .skip(skip)
        .map(|record| (record.name.as_str(), record.owner, record.to_zone))
        .collect()
}

#[test]
fn springheart_paid_copy_created_by_opponent_still_attempts_insect() {
    // CR 111.2 + CR 614.6: Cutpurse changes who creates both tokens.
    const CUTPURSE: &str = "Flash\nWhen this creature enters, each token that would be created under an opponent's control this turn is created under your control instead.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let cutpurse = scenario
        .add_creature_to_hand_from_oracle(P1, "Crafty Cutpurse", 2, 2, CUTPURSE)
        .with_mana_cost(ManaCost::zero())
        .id();
    fund_landfall(&mut scenario);
    let mut runner = scenario.build();
    runner.attach_as_bestowed_aura(nantuko, host);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.cast(cutpurse).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&cutpurse].zone, Zone::Battlefield);

    start_landfall(&mut runner, forest, nantuko);
    decide_payment(&mut runner, nantuko, true);
    assert_settled(&runner);
    let births = landfall_births(&runner, 0);
    assert_eq!(
        births.first(),
        Some(&("Grizzly Bears", P1, Zone::Battlefield)),
        "P1 creates the paid copy"
    );
    assert_eq!(
        births,
        [
            ("Grizzly Bears", P1, Zone::Battlefield),
            ("Insect Token", P1, Zone::Battlefield)
        ],
        "P0 created no copy, so P1 also creates the fallback Insect"
    );
    for birth in &runner.state().created_tokens_this_turn {
        let token = &runner.state().objects[&birth.object_id];
        assert_eq!((token.owner, token.controller), (P1, P1));
    }
}

fn choose_count_modifier(runner: &mut GameRunner, first: ObjectId, second: ObjectId) {
    let WaitingFor::ReplacementChoice {
        player: P0,
        kind: ReplacementChoiceKind::Order,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's replacement order choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|choice| choice.source_id == second));
    let index = candidates
        .iter()
        .position(|choice| choice.source_id == first)
        .expect("the first modifier is offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose count modifier");
}

fn paid_landfall_with_count_replacements(halve_copy_first: bool) {
    // CR 616.1e + CR 616.1f: halving one before doubling yields zero.
    const PARALLEL_LIVES: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    // Halving Season is already in play. The token for the stale-result
    // control comes from two Soldiers halved to one before Parallel Lives enters.
    let raise_the_alarm = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let doubling = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Parallel Lives", PARALLEL_LIVES)
        .with_mana_cost(ManaCost::zero())
        .id();
    let halving = scenario
        .add_enchantment_from_oracle(P1, "Halving Season", HALVING_SEASON)
        .id();
    fund_landfall(&mut scenario);
    let mut runner = scenario.build();
    runner.attach_as_bestowed_aura(nantuko, host);
    runner.cast(raise_the_alarm).resolve();
    assert_settled(&runner);
    let old = prior_token(&runner, "Soldier");
    runner.cast(doubling).resolve();
    assert_settled(&runner);
    for id in [doubling, halving] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }

    start_landfall(&mut runner, forest, nantuko);
    assert_eq!(runner.state().last_created_token_ids, [old]);
    decide_payment(&mut runner, nantuko, true);
    assert!(
        landfall_births(&runner, 1).is_empty(),
        "the copy decision pauses before any birth"
    );
    let expected = if halve_copy_first {
        choose_count_modifier(&mut runner, halving, doubling);
        assert!(
            landfall_births(&runner, 1).is_empty(),
            "the zero copy has settled and the Insect is awaiting its own decision"
        );
        choose_count_modifier(&mut runner, doubling, halving);
        "Insect Token"
    } else {
        choose_count_modifier(&mut runner, doubling, halving);
        "Grizzly Bears"
    };
    assert_settled(&runner);
    assert_eq!(
        landfall_births(&runner, 1),
        [(expected, P0, Zone::Battlefield)]
    );
    assert_prior_token(&runner, old, "Soldier");
}

#[test]
fn springheart_paid_copy_prevented_after_replacement_choice_creates_insect() {
    paid_landfall_with_count_replacements(true);
}

#[test]
fn springheart_paid_copy_created_after_replacement_choice_skips_insect() {
    paid_landfall_with_count_replacements(false);
}

#[test]
fn springheart_paid_copy_created_in_exile_skips_insect() {
    // CR 111.7 + CR 704.4: The copy exists in exile during the trigger's resolution.
    const MOONLIGHT: &str = "Until end of turn, if a creature would enter and it wasn't cast, exile it instead.\nDraw a card.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let moonlight = scenario
        .add_spell_to_hand_from_oracle(P0, "Hallowed Moonlight", true, MOONLIGHT)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_card_to_library_top(P0, "Plains");
    fund_landfall(&mut scenario);
    let mut runner = scenario.build();
    runner.attach_as_bestowed_aura(nantuko, host);
    runner.cast(moonlight).resolve().assert_hand_drawn(P0, 1);
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&moonlight].zone, Zone::Graveyard);

    start_landfall(&mut runner, forest, nantuko);
    let events = decide_payment(&mut runner, nantuko, true);
    assert_settled(&runner);
    let births = &runner.state().created_tokens_this_turn;
    let copy = births.front().expect("Nantuko's copy was created");
    assert!(events.iter().any(|event| matches!(event, GameEvent::TokenCreated { object_id, source_id, .. } if *object_id == copy.object_id && *source_id == nantuko)));
    assert_eq!(
        landfall_births(&runner, 0),
        [("Grizzly Bears", P0, Zone::Exile)],
        "the copy was created in exile and no Insect was created anywhere"
    );
}

#[test]
fn springheart_attached_to_opponents_host_skips_optional_pay() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    fund_landfall(&mut scenario);
    let mut runner = scenario.build();
    runner.attach_as_bestowed_aura(nantuko, host);
    assert_eq!(
        runner.state().objects[&nantuko].attached_to,
        Some(host.into())
    );
    assert_eq!(runner.state().objects[&host].controller, P1);

    start_landfall(&mut runner, forest, nantuko);
    assert_settled(&runner);
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);
    assert_eq!(
        landfall_births(&runner, 0),
        [("Insect Token", P0, Zone::Battlefield)]
    );
}

#[test]
fn mandatory_token_result_is_based_on_the_completed_creation() {
    // Synthetic neighboring grammar: the printed Nantuko result after an
    // unconditional producer. No printed card combines those instructions.
    for (producer, copies) in [
        ("Create a 1/1 green Saproling creature token.", false),
        ("Create a token that's a copy of target creature.", true),
    ] {
        for halve in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
            if halve {
                scenario.add_enchantment_from_oracle(P1, "Halving Season", HALVING_SEASON);
            }
            let spell = scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Mandatory token result",
                    false,
                    &format!("{producer} If you didn't create a token this way, you gain 1 life."),
                )
                .with_mana_cost(ManaCost::zero())
                .id();
            let mut runner = scenario.build();
            let cast = runner.cast(spell);
            let outcome = if copies {
                cast.target_object(host).resolve()
            } else {
                cast.resolve()
            };
            outcome.assert_life_delta(P0, if halve { 1 } else { 0 });
            assert_settled(&runner);
            assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
            let births = landfall_births(&runner, 0);
            if halve {
                assert!(births.is_empty());
            } else {
                let expected = if copies {
                    "Grizzly Bears"
                } else {
                    "Saproling Token"
                };
                assert_eq!(births, [(expected, P0, Zone::Battlefield)]);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Parser: the copy target must be `AttachedTo`, not `ParentTarget`.
// ---------------------------------------------------------------------------

#[test]
fn springheart_landfall_copy_target_is_attached_to() {
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::{Effect, TargetFilter};
    use engine::types::triggers::TriggerMode;

    // Bestow keyword is supplied so `parse_oracle_ir` flags the card as an
    // attachment-capable permanent and sets the typed host self-reference.
    let parsed = parse_oracle_text(
        SPRINGHEART_ORACLE,
        "Springheart Nantuko",
        &["Bestow".to_string()],
        &["Enchantment".to_string(), "Creature".to_string()],
        &["Insect".to_string(), "Monk".to_string()],
    );

    let trigger = parsed
        .triggers
        .iter()
        .find(|t| matches!(t.mode, TriggerMode::ChangesZone))
        .expect("Springheart has a Landfall (ChangesZone) trigger");

    // Walk the execute chain to the `CopyTokenOf` link.
    let execute = trigger.execute.as_deref().expect("trigger has execute");
    let mut copy_target: Option<TargetFilter> = None;
    let mut node = Some(execute);
    while let Some(ability) = node {
        if let Effect::CopyTokenOf { target, .. } = ability.effect.as_ref() {
            copy_target = Some(target.clone());
            break;
        }
        node = ability.sub_ability.as_deref();
    }

    assert_eq!(
        copy_target,
        Some(TargetFilter::AttachedTo),
        "the copy-token target must be the enchanted host (AttachedTo), \
         not a chosen target (ParentTarget)"
    );
}

// ---------------------------------------------------------------------------
// Runtime: bestowed + accept → token copy of the enchanted creature.
// ---------------------------------------------------------------------------

#[test]
fn springheart_bestowed_accept_creates_copy_of_enchanted_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .controlled_by(P0)
        .id();
    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    fund_landfall(&mut scenario);
    let mut runner = scenario.build();
    runner.attach_as_bestowed_aura(nantuko, host);

    start_landfall(&mut runner, forest, nantuko);
    assert_eq!(
        (
            runner.state().objects[&host].owner,
            runner.state().objects[&host].controller
        ),
        (P1, P0)
    );
    decide_payment(&mut runner, nantuko, true);
    assert_settled(&runner);
    assert_eq!(
        landfall_births(&runner, 0),
        [("Grizzly Bears", P0, Zone::Battlefield)]
    );
    let birth = runner.state().created_tokens_this_turn.front().unwrap();
    let copy = &runner.state().objects[&birth.object_id];
    assert_eq!((copy.owner, copy.controller), (P0, P0));
    // CR 707.2: The copy receives the printed 2/2 characteristics.
    assert_eq!(
        (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
        (Some(2), Some(2))
    );
}

// ---------------------------------------------------------------------------
// Runtime: bestowed + decline → 1/1 green Insect token (core decline bug).
// ---------------------------------------------------------------------------

#[test]
fn springheart_bestowed_decline_creates_insect_token() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let sprout = add_sprout(&mut scenario);
    fund_landfall(&mut scenario);
    let mut runner = scenario.build();
    runner.attach_as_bestowed_aura(nantuko, host);
    runner.cast(sprout).resolve();
    assert_settled(&runner);
    let old = prior_token(&runner, "Saproling");

    start_landfall(&mut runner, forest, nantuko);
    assert_eq!(runner.state().last_created_token_ids, [old]);
    decide_payment(&mut runner, nantuko, false);
    assert_settled(&runner);
    assert_eq!(
        landfall_births(&runner, 1),
        [("Insect Token", P0, Zone::Battlefield)]
    );
    assert_prior_token(&runner, old, "Saproling");
}

// ---------------------------------------------------------------------------
// Parser: the landfall trigger condition must remain unset.
// ---------------------------------------------------------------------------

/// CR 603.4 + CR 303.4: The "if this permanent is attached to a creature you
/// control" gate is **not** an intervening-if on the landfall trigger — it
/// only gates the optional `{1}{G}` payment / copy-token sub-branch.
/// Hoisting the gate to `TriggerDefinition.condition` would block the trigger
/// itself when the Aura is unattached, and the fallback "create a 1/1 green
/// Insect creature token" branch would never reach the stack.
///
/// This is the structural anti-regression for PR #3439's first attempt, which
/// added `TriggerCondition::SourceAttachedToCreature` and the matching
/// `extract_if_condition` arm. The maintainer's review (matthewevans) asked
/// for the gate to live at the optional sub-ability seam instead.
#[test]
fn springheart_landfall_trigger_condition_is_none() {
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::triggers::TriggerMode;

    let parsed = parse_oracle_text(
        SPRINGHEART_ORACLE,
        "Springheart Nantuko",
        &["Bestow".to_string()],
        &["Enchantment".to_string(), "Creature".to_string()],
        &["Insect".to_string(), "Monk".to_string()],
    );

    let trigger = parsed
        .triggers
        .iter()
        .find(|t| matches!(t.mode, TriggerMode::ChangesZone))
        .expect("Springheart has a Landfall (ChangesZone) trigger");

    assert!(
        trigger.condition.is_none(),
        "the landfall trigger must NOT carry an intervening-if condition — \
         the attachment gate belongs on the optional pay sub-ability so the \
         fallback Insect branch resolves when unattached. Got: {:?}",
        trigger.condition,
    );
}

// ---------------------------------------------------------------------------
// Parser: the optional pay sub-ability must gate on the attachment condition.
// ---------------------------------------------------------------------------

/// CR 301.5 + CR 303.4 + CR 608.2c: The optional `{1}{G}` payment branch (the
/// outer `PayCost` clause of the trigger execute chain) must carry an
/// `AbilityCondition::SourceAttachedToCreature` so its resolution-time gate is
/// the attachment check — when the Aura is unattached the optional prompt is
/// silently skipped and resolution reaches the Insect
/// fallback sub-ability rather than offering a meaningless yes/no choice
/// (issue #3318).
#[test]
fn springheart_optional_pay_branch_gated_on_attachment() {
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::{
        AbilityCondition, Comparator, ControllerRef, Effect, FilterProp, QuantityExpr, QuantityRef,
        SubAbilityLink, TargetFilter,
    };

    let parsed = parse_oracle_text(
        SPRINGHEART_ORACLE,
        "Springheart Nantuko",
        &["Bestow".to_string()],
        &["Enchantment".to_string(), "Creature".to_string()],
        &["Insect".to_string(), "Monk".to_string()],
    );

    let trigger = parsed
        .triggers
        .first()
        .expect("Springheart has a landfall trigger");
    let execute = trigger.execute.as_deref().expect("trigger has execute");

    // The execute root is the optional PayCost branch — that's where the
    // attachment gate must live.
    assert!(
        matches!(execute.effect.as_ref(), Effect::PayCost { .. }),
        "trigger execute root must be the optional PayCost branch, got {:?}",
        execute.effect,
    );
    assert_eq!(
        execute.condition,
        Some(AbilityCondition::SourceAttachedToCreature),
        "the optional PayCost branch must carry SourceAttachedToCreature so \
         unattached Springheart skips the prompt and falls through to the \
         Insect token. Got: {:?}",
        execute.condition,
    );
    // SHAPE: the printed fallback reads the settled creation independently.
    assert!(execute.optional);
    let copy = execute.sub_ability.as_deref().expect("copy instruction");
    assert!(matches!(
        copy.effect.as_ref(),
        Effect::CopyTokenOf {
            target: TargetFilter::AttachedTo,
            ..
        }
    ));
    assert_eq!(copy.condition, Some(AbilityCondition::effect_performed()));
    let fallback = copy.sub_ability.as_deref().expect("Insect fallback");
    assert!(matches!(fallback.effect.as_ref(), Effect::Token { name, .. } if name == "Insect"));
    assert_eq!(fallback.sub_link, SubAbilityLink::SequentialSibling);
    let Some(AbilityCondition::Or { conditions }) = fallback.condition.as_ref() else {
        panic!(
            "the fallback must handle skipped and completed creation: {:?}",
            fallback.condition
        );
    };
    let [skipped, AbilityCondition::QuantityCheck {
        lhs:
            QuantityExpr::Ref {
                qty:
                    QuantityRef::ObjectCount {
                        filter: TargetFilter::And { filters },
                    },
            },
        comparator: Comparator::EQ,
        rhs: QuantityExpr::Fixed { value: 0 },
    }] = conditions.as_slice()
    else {
        panic!("expected a skipped payment or zero creations: {conditions:?}");
    };
    assert!(skipped.is_not_optional_effect_performed());
    let [TargetFilter::LastCreated, TargetFilter::Typed(own_token)] = filters.as_slice() else {
        panic!("expected a restriction to this instruction's tokens: {filters:?}");
    };
    assert!(own_token.properties.contains(&FilterProp::Owned {
        controller: ControllerRef::You
    }));
    assert!(own_token.properties.contains(&FilterProp::Token));
    assert!(own_token.properties.contains(&FilterProp::InAnyZone {
        zones: Zone::ALL.to_vec()
    }));
    assert!(fallback.sub_ability.is_none());
}

// ---------------------------------------------------------------------------
// Runtime: unattached → no OptionalEffectChoice prompt, Insect token created.
// ---------------------------------------------------------------------------

/// CR 608.2c + CR 117.3a + Issue #3318: When Springheart is unattached and a
/// land enters, the landfall trigger must:
///   1. Fire (not be gated out at the trigger level),
///   2. NEVER raise a `WaitingFor::OptionalEffectChoice` for the "you may pay
///      {1}{G}" prompt (the gate evaluates false before the prompt is
///      emitted — `resolve_ability_chain` short-circuits on condition-false
///      and descends into `sub_ability`),
///   3. Still create the 1/1 green Insect creature token via the paired
///      creation-result fallback.
///
/// This is the discriminating regression. Pre-fix on the original PR branch,
/// the trigger was blocked entirely by `TriggerCondition::SourceAttachedToCreature`
/// and no Insect token was created. Pre-fix on `main` (before #3439), the
/// trigger fired but the user was prompted for an optional payment they could
/// never benefit from — the misleading prompt of #3318.
#[test]
fn springheart_unattached_skips_optional_pay_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    fund_landfall(&mut scenario);
    let mut runner = scenario.build();

    start_landfall(&mut runner, forest, nantuko);
    assert_settled(&runner);
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);
    assert_eq!(
        landfall_births(&runner, 0),
        [("Insect Token", P0, Zone::Battlefield)]
    );
}

// ---------------------------------------------------------------------------
// Runtime: unattached → 1/1 green Insect token, no copy, no error.
// ---------------------------------------------------------------------------

#[test]
fn springheart_unattached_creates_insect_token_without_error() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let nantuko = landfall_source(&mut scenario);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let mut runner = scenario.build();

    start_landfall(&mut runner, forest, nantuko);
    assert_settled(&runner);
    assert_eq!(insect_token_count(&runner), 1);
}
